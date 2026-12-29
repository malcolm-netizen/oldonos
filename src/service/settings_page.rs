//! The settings page: which speakers are in the AirPlay list, their names, who helps, volume. It changes config.json, and only
//! the keys it shows; the rest of the file stays. Off until somebody sets a name and a password (login.rs).
//!
//! ```text
//! GET  /settings        the page
//! GET  /settings.js     its script
//! GET  /settings.json   the present settings and the speakers
//! POST /settings.json   the changed ones
//! GET  /settings/report the report to send to somebody who helps
//! ```
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};

use crate::service::config::Config;
use crate::service::login::{self, Login};
use crate::service::problem_report;
use crate::speakers::plan::clean_airplay_name;
use crate::time::lock;
use crate::util::{atomic_write_json, file_sig, slugify, FileSig};

/// bonjour allows 63 bytes, and shairport-sync puts an ID of 13 before the name
const LONGEST_NAME: usize = 50;
const AFTER_A_WRONG_PASSWORD: Duration = Duration::from_secs(1);

/// A speaker as the user knows it
#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub name: String,
    pub model: String,
    /// has AirPlay of its own
    pub native: bool,
}

pub type Zones = Arc<Mutex<Vec<Zone>>>;

#[derive(Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub host: String,
    pub authorization: String,
    pub origin: String,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Status, content type, body
pub type Reply = (&'static str, &'static str, Vec<u8>);

pub struct SettingsPage {
    data: PathBuf,
    zones: Zones,
    /// the header that was right, so that not every request takes the time of a check
    accepted: Mutex<Option<(FileSig, String)>>,
    /// one at a time: nobody can try many passwords at once
    checking: Mutex<()>,
    writing: Mutex<()>,
    reporting: Mutex<()>,
}

fn text(status: &'static str, body: &str) -> Reply {
    (status, "text/plain; charset=utf-8", format!("{body}\n").into_bytes())
}

fn listed(names: &[String], slug: &str) -> bool {
    names.iter().any(|n| slugify(n) == slug)
}

/// Adds the zone to a list of names or takes it out, in whatever spelling it is there.
fn set_listed(raw: &mut Map<String, Value>, key: &str, zone: &str, on: bool) {
    let slug = slugify(zone);
    if let Some(list) = raw.entry(key).or_insert_with(|| json!([])).as_array_mut() {
        list.retain(|n| n.as_str().is_none_or(|n| slugify(n) != slug));
        if on {
            list.push(zone.into());
        }
    }
}

/// The loudest volume of one room in `timing.rooms`, whatever else is set there; null: the same as all rooms.
fn set_volume(raw: &mut Map<String, Value>, zone: &str, volume: &Value) {
    let timing = raw.entry("timing").or_insert_with(|| json!({})).as_object_mut();
    let Some(rooms) = timing.and_then(|t| t.entry("rooms").or_insert_with(|| json!({})).as_object_mut()) else { return };
    let key = rooms.keys().rfind(|k| slugify(k) == slugify(zone)).cloned().unwrap_or(zone.into());
    if let Some(room) = rooms.entry(key.clone()).or_insert_with(|| json!({})).as_object_mut() {
        room.remove("volume_max");
        if !volume.is_null() {
            room.insert("volume_max".into(), volume.clone());
        } else if room.is_empty() {
            rooms.remove(&key);
        }
    }
}

/// config.json with the changes of the page. `raw` is valid.
fn changed(raw: &Value, zones: &[Zone], change: &Value) -> Result<Value, String> {
    let before = Config::from_json(raw)?;
    let mut raw = raw.as_object().cloned().unwrap_or_default();
    for key in ["volume_max", "follow_speaker"] {
        if let Some(value) = change.get(key) {
            raw.insert(key.into(), value.clone());
        }
    }
    for (slug, wanted) in change.get("speakers").and_then(Value::as_object).into_iter().flatten() {
        let zone = zones.iter().find(|z| slugify(&z.name) == *slug).ok_or(format!("{slug}: this speaker is no longer there"))?;
        let on = |key: &str| wanted.get(key).map(|v| v.as_bool().ok_or(format!("{}: {key}: not true or false", zone.name))).transpose();
        if let Some(shown) = on("shown")? {
            if listed(&before.exclude, slug) == shown {
                set_listed(&mut raw, "exclude", &zone.name, !shown);
            }
            if shown && !before.include.is_empty() && !listed(&before.include, slug) {
                set_listed(&mut raw, "include", &zone.name, true);
            }
        }
        if let Some(helps) = on("helps")? {
            if listed(&before.helper_exclude, slug) == helps {
                set_listed(&mut raw, "helper_exclude", &zone.name, !helps);
            }
        }
        if let Some(volume) = wanted.get("volume_max") {
            if json!(before.room_timing.get(slug).and_then(|t| t.volume_max)) != *volume {
                set_volume(&mut raw, &zone.name, volume);
            }
        }
        if let Some(name) = wanted.get("airplay_name") {
            let name = name.as_str().ok_or(format!("{}: the name is no text", zone.name))?.trim();
            if clean_airplay_name(name) != name || name.len() > LONGEST_NAME {
                return Err(format!("{}: the name in AirPlay is too long or contains a quotation mark or backslash", zone.name));
            }
            if before.names.get(slug).map_or("", String::as_str) != name {
                if let Some(names) = raw.entry("names").or_insert_with(|| json!({})).as_object_mut() {
                    names.retain(|n, _| slugify(n) != *slug);
                    if !name.is_empty() {
                        names.insert(zone.name.clone(), name.into());
                    }
                }
            }
        }
    }
    let raw = Value::Object(raw);
    Config::from_json(&raw)?;
    Ok(raw)
}

impl SettingsPage {
    pub fn new(data: PathBuf, zones: Zones) -> Self {
        SettingsPage { data, zones, accepted: Mutex::default(), checking: Mutex::default(), writing: Mutex::default(), reporting: Mutex::default() }
    }

    fn allows(&self, sig: FileSig, authorization: &str) -> bool {
        let known = |accepted: &Option<(FileSig, String)>| {
            accepted.as_ref().is_some_and(|(s, a)| *s == sig && login::same(a.as_bytes(), authorization.as_bytes()))
        };
        if authorization.is_empty() || known(&lock(&self.accepted)) {
            return !authorization.is_empty();
        }
        let _one_at_a_time = lock(&self.checking);
        let right = Login::load(&self.data).is_some_and(|login| login.allows(authorization));
        if right {
            *lock(&self.accepted) = Some((sig, authorization.into()));
        } else {
            log!("settings page: wrong name or password");
            thread::sleep(AFTER_A_WRONG_PASSWORD);
        }
        right
    }

    pub fn answer(&self, request: &Request) -> Reply {
        let sig = file_sig(&login::path(&self.data));
        if sig.is_none() {
            return text("404 Not Found", "The settings page is off. To switch it on, on the computer with oldonos: sudo oldonos --login");
        }
        if !self.allows(sig, &request.authorization) {
            return text("401 Unauthorized", "Name and password are needed. To set new ones: sudo oldonos --login");
        }
        match (request.method.as_str(), request.path.as_str()) {
            ("GET" | "HEAD", "/settings") => ("200 OK", "text/html; charset=utf-8", include_bytes!("settings.html").to_vec()),
            ("GET" | "HEAD", "/settings.js") => ("200 OK", "text/javascript; charset=utf-8", include_bytes!("settings.js").to_vec()),
            ("GET", "/settings.json") => self.present(),
            ("POST", "/settings.json") => self.save(request),
            ("GET", "/settings/report") => {
                let _one_at_a_time = lock(&self.reporting);
                text("200 OK", problem_report::create(&self.data).trim_end())
            }
            _ => text("404 Not Found", "not found"),
        }
    }

    /// config.json and what tells whether it is still the same
    fn read(&self) -> Result<(Value, String), String> {
        let text = match fs::read_to_string(self.data.join("config.json")) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((json!({}), "new".into())),
            Err(e) => return Err(format!("config.json: {e}")),
        };
        let raw = serde_json::from_str(&text).map_err(|e| format!("config.json has a mistake, correct it by hand first: {e}"))?;
        Config::from_json(&raw).map_err(|e| format!("config.json has a mistake, correct it by hand first: {e}"))?;
        Ok((raw, Sha1::digest(&text).iter().map(|b| format!("{b:02x}")).collect()))
    }

    fn present(&self) -> Reply {
        let (raw, version) = match self.read() {
            Ok(read) => read,
            Err(e) => return text("409 Conflict", &e),
        };
        let config = Config::from_json(&raw).unwrap_or_default();
        let mut speakers = Map::new();
        for zone in lock(&self.zones).iter() {
            let slug = slugify(&zone.name);
            let left_out = (!config.include.is_empty() && !listed(&config.include, &slug)) || listed(&config.exclude, &slug);
            let speaker = json!({
                "zone": zone.name, "model": zone.model, "native": zone.native && !config.bridge_native, "shown": !left_out,
                "helps": !listed(&config.helper_exclude, &slug), "airplay_name": config.names.get(&slug).cloned().unwrap_or_default(),
                "volume_max": config.room_timing.get(&slug).and_then(|t| t.volume_max),
                "usual_name": format!("{} {}", zone.name, config.name_suffix).trim(),
            });
            speakers.insert(slug, speaker);
        }
        let out = json!({"version": version, "volume_max": config.volume_max, "follow_speaker": config.follow_speaker, "speakers": speakers});
        ("200 OK", "application/json", out.to_string().into_bytes())
    }

    /// A page of somebody else cannot send this: a browser asks first whether JSON is welcome, and we do not answer that.
    fn save(&self, request: &Request) -> Reply {
        let own = request.origin.is_empty() || request.origin == format!("http://{}", request.host);
        if !own || !request.content_type.starts_with("application/json") {
            return text("403 Forbidden", "only from the settings page itself");
        }
        let Ok(change) = serde_json::from_slice::<Value>(&request.body) else { return text("400 Bad Request", "not understood") };
        let _one_at_a_time = lock(&self.writing);
        let (raw, version) = match self.read() {
            Ok(read) => read,
            Err(e) => return text("409 Conflict", &e),
        };
        if change.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            return text("409 Conflict", "The settings were changed somewhere else in the meantime. Load the page again.");
        }
        let new = match changed(&raw, &lock(&self.zones), &change) {
            Ok(new) => new,
            Err(e) => return text("400 Bad Request", &e),
        };
        if new != raw {
            let path = self.data.join("config.json");
            if let Err(e) = atomic_write_json(&path.canonicalize().unwrap_or(path), &new) {
                return text("500 Internal Server Error", &format!("config.json cannot be written: {e}"));
            }
            log!("settings page: config.json changed");
        }
        self.present()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::login::tests::basic;
    use crate::util::{atomic_write, TempDir};

    fn zones() -> Vec<Zone> {
        let zone = |name: &str, native| Zone { name: name.into(), model: "Sonos Play:1".into(), native };
        vec![zone("Büro", false), zone("Kitchen", true), zone("TV Room", false)]
    }

    #[test]
    fn only_what_was_changed() {
        let raw = json!({"exclude": ["Attic", "tv room"], "names": {"buero": "Old"}, "timing": {"default": {"lead_ms": 300}}});
        let all = |change: Value| changed(&raw, &zones(), &change);
        assert_eq!(all(json!({})).unwrap(), raw);
        let same = json!({"speakers": {"tv-room": {"shown": false, "helps": true, "airplay_name": ""}, "buero": {"shown": true, "airplay_name": "Old"}}});
        assert_eq!(all(same).unwrap(), raw);
        let new = all(json!({"volume_max": 60, "speakers": {
            "tv-room": {"shown": true, "helps": false}, "buero": {"shown": false, "airplay_name": "Office"}}})).unwrap();
        assert_eq!(new, json!({"exclude": ["Attic", "Büro"], "names": {"Büro": "Office"}, "timing": {"default": {"lead_ms": 300}},
            "volume_max": 60, "helper_exclude": ["TV Room"]}));
        assert_eq!(all(json!({"speakers": {"buero": {"airplay_name": ""}}})).unwrap()["names"], json!({}));
        let only = changed(&json!({"include": ["TV Room"]}), &zones(), &json!({"speakers": {"buero": {"shown": true}}})).unwrap();
        assert_eq!(only["include"], json!(["TV Room", "Büro"]));
        for bad in [
            json!({"volume_max": 0}), json!({"follow_speaker": "yes"}), json!({"speakers": {"cellar": {"shown": true}}}),
            json!({"speakers": {"buero": {"shown": 1}}}), json!({"speakers": {"buero": {"airplay_name": "a\"b"}}}),
            json!({"speakers": {"buero": {"airplay_name": "x".repeat(51)}}}),
        ] {
            assert!(all(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_volume_of_one_room() {
        let raw = json!({"volume_max": 80, "timing": {"rooms": {"buero": {"lead_ms": 300, "volume_max": 50}}}});
        let set = |raw: &Value, room: &str, volume: Value| changed(raw, &zones(), &json!({"speakers": {room: {"volume_max": volume}}}));
        let heard = |raw: &Value, room: &str| Config::from_json(raw).unwrap().room(room).volume_max;
        assert_eq!(set(&raw, "buero", json!(50)).unwrap(), raw);
        assert_eq!(set(&raw, "tv-room", json!(null)).unwrap(), raw, "nothing is added");
        let common = set(&raw, "buero", json!(null)).unwrap();
        assert_eq!(common["timing"]["rooms"], json!({"buero": {"lead_ms": 300}}));
        let two = set(&common, "tv-room", json!(30)).unwrap();
        assert_eq!((heard(&two, "buero"), heard(&two, "tv-room")), (80, 30));
        assert_eq!(two["timing"]["rooms"], json!({"buero": {"lead_ms": 300}, "TV Room": {"volume_max": 30}}));
        assert_eq!(set(&two, "tv-room", json!(null)).unwrap(), common);
        for bad in [json!(0), json!(101), json!("loud"), json!(true)] {
            assert!(set(&raw, "buero", bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn who_may_do_what() {
        let dir = TempDir::new();
        let page = SettingsPage::new(dir.0.clone(), Arc::new(Mutex::new(zones())));
        let ask = |method: &str, path: &str, set: &dyn Fn(&mut Request)| {
            let mut r = Request { method: method.into(), path: path.into(), host: "bridge:7099".into(), ..Request::default() };
            (r.authorization, r.content_type) = (basic("admin", "long enough"), "application/json".into());
            set(&mut r);
            let (status, _, body) = page.answer(&r);
            (status[..3].to_string(), String::from_utf8(body).unwrap())
        };
        assert_eq!(ask("GET", "/settings", &|_| ()).0, "404", "off without a password");
        Login::new("admin", "long enough").unwrap().save(&dir.0).unwrap();
        assert_eq!(ask("GET", "/settings", &|r| r.authorization.clear()).0, "401");
        assert_eq!(ask("GET", "/settings.json", &|r| r.authorization = basic("admin", "wrong one")).0, "401");
        assert!(ask("GET", "/settings", &|_| ()).1.contains("/settings.js"));
        assert_eq!(ask("GET", "/settings/x", &|_| ()).0, "404");
        let present = || serde_json::from_str::<Value>(&ask("GET", "/settings.json", &|_| ()).1).unwrap();
        let first = present();
        assert_eq!((&first["version"], &first["speakers"]["kitchen"]["native"]), (&json!("new"), &json!(true)));
        assert_eq!(first["speakers"]["buero"]["usual_name"], "Büro Sonos");

        let change = |version: &Value| json!({"version": version, "speakers": {"buero": {"shown": false}}}).to_string().into_bytes();
        let post = |set: &dyn Fn(&mut Request)| ask("POST", "/settings.json", &|r| { r.body = change(&first["version"]); set(r) }).0;
        assert_eq!(post(&|r| r.origin = "http://evil.example".into()), "403");
        assert_eq!(post(&|r| r.content_type = "text/plain".into()), "403");
        assert_eq!(post(&|r| r.authorization.clear()), "401");
        assert_eq!(post(&|r| r.body = b"{".to_vec()), "400");
        assert!(!dir.0.join("config.json").exists());
        assert_eq!(post(&|r| r.origin = "http://bridge:7099".into()), "200");
        assert_eq!(present()["speakers"]["buero"]["shown"], json!(false));
        assert_eq!(post(&|_| ()), "409", "changed meanwhile");
        atomic_write(&dir.0.join("config.json"), "{ broken").unwrap();
        assert_eq!(ask("GET", "/settings.json", &|_| ()).0, "409");
        assert_eq!(post(&|_| ()), "409");
        assert_eq!(fs::read_to_string(dir.0.join("config.json")).unwrap(), "{ broken", "never overwritten");
        // another password: the one that was right before no longer is
        Login::new("admin", "another one").unwrap().save(&dir.0).unwrap();
        assert_eq!(ask("GET", "/settings", &|_| ()).0, "401");
    }
}
