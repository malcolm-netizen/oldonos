//! A borrowed speaker: what it was doing before, whether somebody else uses it by now, and giving it back.
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use crate::speakers::commands::Speakers;
use crate::speakers::directory::Directory;
use crate::speakers::soap::Result;
use crate::util::atomic_write_json;

/// The next session inherits the state of a speaker that could not be restored.
const UNRESTORED_VALID: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub uri: String,
    pub metadata: String,
    pub mute: bool,
    pub volume: i64,
    pub group: String,
    pub members: Vec<String>,
}

impl Snapshot {
    /// None if anything needed to restore the speaker is missing.
    fn from_json(v: &Value) -> Option<Self> {
        let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
        let members = v.get("members").and_then(Value::as_array).into_iter().flatten();
        Some(Snapshot {
            uri: text("uri")?,
            metadata: text("meta")?,
            mute: v.get("mute")?.as_i64()? != 0,
            volume: v.get("vol")?.as_i64()?,
            group: text("group").unwrap_or_default(),
            members: members.filter_map(Value::as_str).map(str::to_string).collect(),
        })
    }

    fn json(&self) -> Value {
        json!({"group": self.group, "members": self.members, "meta": self.metadata, "mute": i64::from(self.mute),
               "uri": self.uri, "vol": self.volume})
    }
}

/// Snapshots stay on disk (snap/<uuid>.json) until the speaker is restored: for the next session, or after a crash.
pub struct Snapshots(PathBuf);

impl Snapshots {
    pub fn new(data_dir: &Path) -> Self {
        Snapshots(data_dir.join("snap"))
    }

    fn path(&self, uuid: &str) -> PathBuf {
        self.0.join(format!("{uuid}.json"))
    }

    fn save(&self, uuid: &str, ip: Ipv4Addr, snapshot: &Snapshot) {
        let content = json!({"ip": ip.to_string(), "snap": snapshot.json(), "uuid": uuid});
        if let Err(e) = atomic_write_json(&self.path(uuid), &content) {
            log!("saving the snapshot of {ip}: {e}");
        }
    }

    pub fn forget(&self, uuid: &str) {
        match fs::remove_file(self.path(uuid)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => log!("removing the snapshot of {uuid}: {e}"),
            _ => {}
        }
    }

    /// Of a speaker that could not be restored a short time ago.
    fn unrestored(&self, uuid: &str) -> Option<Snapshot> {
        let path = self.path(uuid);
        let changed = fs::metadata(&path).ok()?.modified().ok()?;
        if SystemTime::now().duration_since(changed).unwrap_or_default() >= UNRESTORED_VALID {
            return None;
        }
        let content: Value = serde_json::from_str(&fs::read_to_string(&path).ok()?).ok()?;
        Snapshot::from_json(content.get("snap")?)
    }

    pub fn take(&self, speakers: &dyn Speakers, uuid: &str, ip: Ipv4Addr) -> Result<Snapshot> {
        let state = speakers.group_state(ip, uuid)?;
        if !state.standalone {
            return Err(format!("{ip} is not standalone (members {:?})", state.members));
        }
        let (uri, metadata) = speakers.media(ip)?;
        let (mute, volume) = (speakers.muted(ip)?, speakers.volume(ip)?);
        let found = Snapshot { uri, metadata, mute, volume, group: String::new(), members: Vec::new() };
        let before = self.unrestored(uuid).unwrap_or(found);
        let snapshot = Snapshot { group: state.id, members: state.members, ..before };
        self.save(uuid, ip, &snapshot);
        Ok(snapshot)
    }

    /// Alone, stopped, with its previous URI, volume and mute state. Tries every step, whatever fails, and all of them once
    /// more if the speaker accepted them but did not follow.
    pub fn restore(&self, speakers: &dyn Speakers, tag: &str, uuid: &str, ip: Ipv4Addr, before: &Snapshot) {
        for again in [false, true] {
            let steps = [
                ("SetMute1", speakers.set_mute(ip, true)),
                ("Standalone", speakers.leave_group(ip)),
                ("SetURI", speakers.set_uri(ip, &before.uri, &before.metadata)),
                ("Stop", speakers.stop(ip)),
                ("Volume", speakers.set_volume(ip, before.volume)),
                ("Mute", speakers.set_mute(ip, before.mute)),
            ];
            let errors: Vec<String> = steps.into_iter().filter_map(|(n, r)| r.err().map(|e| format!("{n}: {e}"))).collect();
            if !errors.is_empty() {
                log!("[{tag}] restore {ip}: ERROR {}", errors.join("; "));
                return self.save(uuid, ip, before);
            }
            match not_restored(speakers, ip, before) {
                Ok(None) => {
                    log!("[{tag}] restore {ip}: ok");
                    break;
                }
                Ok(Some(what)) => log!("[{tag}] restore {ip}: accepted, but {what}{}", if again { "" } else { " -> once more" }),
                Err(e) => {
                    log!("[{tag}] restore {ip}: accepted, not checked: {e}");
                    break;
                }
            }
        }
        self.forget(uuid); // also if it did not follow: later its user may have changed it
    }

    /// Give back what a crash or a hard stop left behind.
    pub fn restore_leftovers(&self, speakers: &dyn Speakers, directory: &Directory) {
        let Ok(files) = fs::read_dir(&self.0) else { return };
        let mut paths: Vec<PathBuf> = files.filter_map(|f| Some(f.ok()?.path())).collect();
        paths.retain(|p| p.extension().is_some_and(|e| e == "json"));
        paths.sort();
        for path in paths {
            let content = fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let entry = content.as_ref().and_then(|c| {
                let uuid = c.get("uuid")?.as_str()?;
                let ip = directory.ip(uuid).or_else(|| c.get("ip")?.as_str()?.parse().ok())?;
                Some((uuid, ip, Snapshot::from_json(c.get("snap")?)?))
            });
            let Some((uuid, ip, snapshot)) = entry else {
                log!("{}: unreadable snapshot", path.display());
                continue;
            };
            let name = directory.name(uuid);
            if leftover_in_use(speakers, ip, &snapshot) {
                // e.g. a soundbar that plays the TV by now: Stop and the former URI would cut it off
                log!("[{name}] snapshot from the previous run found, but the speaker is in use -> only its mute state");
                match speakers.set_mute(ip, snapshot.mute) {
                    Ok(()) => self.forget(uuid),
                    Err(e) => log!("[{name}] restore {ip}: ERROR SetMute: {e}"),
                }
                continue;
            }
            log!("[{name}] snapshot from the previous run found -> restoring");
            self.restore(speakers, &name, uuid, ip, &snapshot);
        }
    }
}

/// What is still wrong. A speaker may write its former URI in another way, so only one of a session counts.
fn not_restored(speakers: &dyn Speakers, ip: Ipv4Addr, before: &Snapshot) -> Result<Option<String>> {
    let (volume, mute, (uri, _)) = (speakers.volume(ip)?, speakers.muted(ip)?, speakers.media(ip)?);
    let ours = uri != before.uri && (uri.starts_with("x-rincon:") || uri.starts_with("x-rincon-stream:"));
    Ok(if ours {
        Some(format!("it still has {uri}"))
    } else if (volume, mute) != (before.volume, before.mute) {
        Some(format!("volume {volume}, muted {mute} instead of {}, {}", before.volume, before.mute))
    } else {
        None
    })
}

fn is_playing(state: &str) -> bool {
    matches!(state, "PLAYING" | "TRANSITIONING")
}

/// After a crash: somebody uses the speaker now. Still on our stream (a dead one by now) does not count.
fn leftover_in_use(speakers: &dyn Speakers, ip: Ipv4Addr, before: &Snapshot) -> bool {
    let ours = |uri: &str| uri.starts_with("x-rincon:") || uri.starts_with("x-rincon-stream:");
    !speakers.media(ip).is_ok_and(|(uri, _)| ours(&uri)) && helper_in_use(speakers, ip, before)
}

/// Somebody started using a helper after we had borrowed it (it was stopped then).
pub fn helper_in_use(speakers: &dyn Speakers, ip: Ipv4Addr, before: &Snapshot) -> bool {
    if speakers.transport_state(ip).is_ok_and(|state| is_playing(&state)) {
        return true;
    }
    // AirPlay, Spotify Connect
    speakers.media(ip).is_ok_and(|(uri, _)| uri.starts_with("x-sonos-vli:") && uri != before.uri)
}

/// Somebody started something else on a receiver, or grouped it, while it played our stream. `own`: source and helper
/// of the session; falling back to their group is not somebody else. Unreachable: nothing to spare.
pub fn receiver_in_use(speakers: &dyn Speakers, ip: Ipv4Addr, stream_uri: &str, own: &[&str]) -> bool {
    let (Ok((uri, _)), Ok(state)) = (speakers.media(ip), speakers.transport_state(ip)) else { return false };
    if uri.is_empty() || uri == stream_uri {
        return false;
    }
    match uri.strip_prefix("x-rincon:") {
        Some(coordinator) => !own.contains(&coordinator),
        None => is_playing(&state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log;
    use crate::speakers::household::{Household, KITCHEN, KITCHEN_IP, OFFICE, OFFICE_IP, TV};
    use crate::util::TempDir;

    fn set_up() -> (TempDir, Snapshots, Household) {
        let dir = TempDir::new();
        let snapshots = Snapshots::new(&dir.0);
        (dir, snapshots, Household::new())
    }

    #[test]
    fn snapshot_is_kept_until_the_speaker_is_restored() {
        let (dir, snapshots, home) = set_up();
        let taken = snapshots.take(&home, OFFICE, OFFICE_IP).unwrap();
        let file = dir.0.join("snap").join(format!("{OFFICE}.json"));
        let content: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        // the format in the file must not change: snapshots outlive an update
        let snap = json!({"uri": format!("x-rincon-queue:{OFFICE}#0"), "meta": "<meta/>", "mute": 0, "vol": 25,
                          "group": format!("{OFFICE}:1"), "members": [OFFICE]});
        assert_eq!(content, json!({"uuid": OFFICE, "ip": OFFICE_IP.to_string(), "snap": snap}));
        snapshots.restore(&home, "office", OFFICE, OFFICE_IP, &taken);
        assert_eq!(home.calls(), Household::give_back("office", OFFICE));
        assert!(!file.exists());
    }

    #[test]
    fn a_speaker_that_accepts_but_does_not_follow() {
        let (dir, snapshots, home) = set_up();
        let once = Household::give_back("office", OFFICE);
        let twice = [once.clone(), once.clone()].concat();
        let own_uri = format!("x-rincon-queue:{OFFICE}#0");
        for (command, key, value, calls, logged) in [
            ("SetVolume", "CurrentVolume", "60", &twice, "volume 60, muted false instead of 25, false"),
            ("SetMute", "CurrentMute", "1", &twice, "volume 25, muted true instead of 25, false"),
            ("Stop", "CurrentURI", "x-rincon:RINCON_OTHER", &twice, "it still has x-rincon:RINCON_OTHER"),
            ("Stop", "CurrentURI", "", &once, "ok"), // written another way
        ] {
            let taken = snapshots.take(&home, OFFICE, OFFICE_IP).unwrap();
            home.after(command, OFFICE_IP, &[(key, value)]);
            log::capture::take();
            snapshots.restore(&home, "office", OFFICE, OFFICE_IP, &taken);
            assert_eq!(&home.calls(), calls, "{key} {value}");
            assert!(log::capture::take().last().unwrap().ends_with(logged), "{key} {value}");
            assert!(!dir.0.join("snap").join(format!("{OFFICE}.json")).exists());
            home.after("", OFFICE_IP, &[]);
            home.set(OFFICE_IP, &[("CurrentVolume", "25"), ("CurrentMute", "0"), ("CurrentURI", &own_uri)]);
        }
        // changed during the session
        let taken = snapshots.take(&home, OFFICE, OFFICE_IP).unwrap();
        home.set(OFFICE_IP, &[("CurrentVolume", "60")]);
        snapshots.restore(&home, "office", OFFICE, OFFICE_IP, &taken);
        assert_eq!((home.calls(), home.get(OFFICE_IP, "CurrentVolume")), (once, "25".into()));
    }

    #[test]
    fn next_session_inherits_what_could_not_be_restored() {
        let (dir, snapshots, home) = set_up();
        let taken = snapshots.take(&home, OFFICE, OFFICE_IP).unwrap();
        home.refuse(|_, _| true);
        snapshots.restore(&home, "office", OFFICE, OFFICE_IP, &taken);
        home.refuse(|_, _| false);
        home.set(OFFICE_IP, &[("CurrentURI", ""), ("CurrentMute", "1"), ("CurrentVolume", "35")]);
        assert_eq!(snapshots.take(&home, OFFICE, OFFICE_IP).unwrap(), taken);
        let file = fs::File::options().write(true).open(dir.0.join("snap").join(format!("{OFFICE}.json"))).unwrap();
        file.set_modified(SystemTime::now() - UNRESTORED_VALID).unwrap();
        assert_eq!(snapshots.take(&home, OFFICE, OFFICE_IP).unwrap().volume, 35);
    }

    #[test]
    fn leftovers_of_a_crash() {
        let (dir, snapshots, home) = set_up();
        snapshots.take(&home, OFFICE, OFFICE_IP).unwrap();
        fs::write(dir.0.join("snap/broken.json"), "").unwrap(); // e.g. after a power failure
        log::capture::take();
        snapshots.restore_leftovers(&home, &Directory::new(&dir.0.join("speakers.json")));
        assert_eq!(home.calls(), Household::give_back("office", OFFICE));
        assert!(log::capture::take().iter().any(|l| l.contains("broken.json: unreadable")));
    }

    #[test]
    fn leftovers_of_a_crash_in_use_by_now() {
        let directory = |dir: &TempDir| Directory::new(&dir.0.join("speakers.json"));
        // the TV plays: only the mute state, no Stop
        let (dir, snapshots, home) = set_up();
        snapshots.take(&home, OFFICE, OFFICE_IP).unwrap();
        let tv = format!("x-sonos-htastream:{OFFICE}:spdif");
        home.set(OFFICE_IP, &[("CurrentTransportState", "PLAYING"), ("CurrentURI", &tv), ("CurrentMute", "1")]);
        snapshots.restore_leftovers(&home, &directory(&dir));
        assert_eq!(home.calls(), ["office SetMute 0"]);
        assert!(!dir.0.join("snap").join(format!("{OFFICE}.json")).exists());
        // still on our stream, which is gone after the crash: given back as before
        let (dir, snapshots, home) = set_up();
        snapshots.take(&home, OFFICE, OFFICE_IP).unwrap();
        home.set(OFFICE_IP, &[("CurrentTransportState", "PLAYING"), ("CurrentURI", &format!("x-rincon:{KITCHEN}"))]);
        snapshots.restore_leftovers(&home, &directory(&dir));
        assert_eq!(home.calls(), Household::give_back("office", OFFICE));
    }

    #[test]
    fn helper_used_by_somebody() {
        let (_dir, snapshots, home) = set_up();
        let before = snapshots.take(&home, KITCHEN, KITCHEN_IP).unwrap();
        for (state, uri, used) in [
            ("STOPPED", before.uri.as_str(), false),
            ("PLAYING", &before.uri, true),
            ("STOPPED", "x-sonos-vli:R:1,airplay:abc", true),
        ] {
            home.set(KITCHEN_IP, &[("CurrentTransportState", state), ("CurrentURI", uri)]);
            assert_eq!(helper_in_use(&home, KITCHEN_IP, &before), used, "{state} {uri}");
        }
    }

    #[test]
    fn receiver_used_by_somebody() {
        let (_dir, _, home) = set_up();
        let stream = "x-rincon-stream:RINCON_02000000000A01400:0";
        for (uri, state, used) in [
            (stream, "PLAYING", false),
            ("x-rincon-mp3radio://station", "PLAYING", true),
            ("x-rincon-mp3radio://station", "STOPPED", false), // e.g. after a restart
            (&format!("x-rincon:{KITCHEN}"), "PLAYING", false), // fell back to our source
            (&format!("x-rincon:{TV}"), "PLAYING", true),      // grouped in the Sonos app
            ("", "STOPPED", false),
        ] {
            home.set(OFFICE_IP, &[("CurrentTransportState", state), ("CurrentURI", uri)]);
            assert_eq!(receiver_in_use(&home, OFFICE_IP, stream, &["", KITCHEN]), used, "{state} {uri}");
        }
        home.set_reachable(OFFICE_IP, false);
        assert!(!receiver_in_use(&home, OFFICE_IP, stream, &["", KITCHEN]));
    }
}
