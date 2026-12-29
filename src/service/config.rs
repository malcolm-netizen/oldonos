//! The settings: config.json, checked, over the defaults, read again when it changes.
//!
//! Timing and volume take effect at once, what concerns the rooms at the next search, the rest after a restart.
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use crate::audio::encoder::Format;
use crate::audio::sender::{RoomSettings, Timing};
use crate::time::lock;
use crate::util::{file_sig, slugify, FileSig};

type Checked<T> = Result<T, String>;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// None: the address the speakers are reached from
    pub local_ip: Option<Ipv4Addr>,
    pub name_suffix: String,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// zone names that are never borrowed as a helper, e.g. a soundbar that plays the TV
    pub helper_exclude: Vec<String>,
    /// speakers with AirPlay of their own get a player, too
    pub bridge_native: bool,
    /// room key -> AirPlay name
    pub names: BTreeMap<String, String>,
    pub timing: RoomTiming,
    /// by room key
    pub room_timing: BTreeMap<String, RoomTiming>,
    pub volume_max: i64,
    /// a change at the speaker moves the slider of the sender
    pub follow_speaker: bool,
    /// the same for all rooms; None: by what comes in and what the radio can carry
    pub format: Option<Format>,
    pub discovery_interval_s: i64,
    pub helper_timeout_s: f64,
    pub max_rooms: i64,
    pub base_port: i64,
    pub shairport_verbose: bool,
    /// AirPlay announces the model of the speaker and oldonos as the maker, not "ShairportSync"
    pub speaker_model: bool,
    pub seed_ips: Vec<Ipv4Addr>,
    pub hooks_dir: String,
    /// 0: no server
    pub http_port: i64,
    pub promotion: bool,
    pub repromote: bool,
    /// the borrowed speaker as the source; else an empty one
    pub helper_as_source: bool,
    pub blame_window_s: f64,
}

/// What a room or the default sets; the rest comes from the next level.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoomTiming {
    pub lead_ms: Option<f64>,
    pub hold_ms: Option<f64>,
    pub volume_max: Option<i64>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            local_ip: None,
            name_suffix: "Sonos".into(),
            include: Vec::new(),
            exclude: Vec::new(),
            helper_exclude: Vec::new(),
            bridge_native: false,
            names: BTreeMap::new(),
            timing: RoomTiming::default(),
            room_timing: BTreeMap::new(),
            volume_max: 100,
            follow_speaker: false,
            format: None,
            discovery_interval_s: 300,
            helper_timeout_s: 60.0,
            max_rooms: 20,
            base_port: 7100,
            shairport_verbose: false,
            speaker_model: true,
            seed_ips: Vec::new(),
            hooks_dir: "/usr/lib/oldonos/hooks".into(),
            http_port: 7099,
            promotion: true,
            repromote: true,
            helper_as_source: true,
            blame_window_s: 30.0,
        }
    }
}

fn object(v: &Value) -> Checked<&Map<String, Value>> {
    v.as_object().ok_or_else(|| format!("expected an object, got {v}"))
}

fn string(v: &Value) -> Checked<String> {
    v.as_str().map(str::to_string).ok_or_else(|| format!("expected a string, got {v}"))
}

fn list<T>(v: &Value, item: impl Fn(&Value) -> Checked<T>) -> Checked<Vec<T>> {
    v.as_array().ok_or_else(|| format!("expected a list, got {v}"))?.iter().map(item).collect()
}

fn number(v: &Value, lo: f64, hi: f64) -> Checked<f64> {
    let n = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).ok_or_else(|| format!("not a number: {v}"))?;
    if (lo..=hi).contains(&n) { Ok(n) } else { Err(format!("{n} outside {lo}..{hi}")) }
}

fn integer(v: &Value, lo: i64, hi: i64) -> Checked<i64> {
    let text = |s: &str| s.trim().parse().ok();
    let n = v.as_f64().map(|n| n as i64).or_else(|| text(v.as_str()?)).ok_or_else(|| format!("not a number: {v}"))?;
    if (lo..=hi).contains(&n) { Ok(n) } else { Err(format!("{n} outside {lo}..{hi}")) }
}

fn boolean(v: &Value) -> Checked<bool> {
    v.as_bool().ok_or_else(|| format!("expected true or false, got {v}"))
}

fn address(v: &Value) -> Checked<Ipv4Addr> {
    v.as_str().and_then(|s| s.parse().ok()).ok_or_else(|| format!("expected an IPv4 address, got {v}"))
}

/// Which of the two words it is.
fn choice(v: &Value, yes: &str, no: &str) -> Checked<bool> {
    match v.as_str() {
        Some(s) if s == yes => Ok(true),
        Some(s) if s == no => Ok(false),
        _ => Err(format!("expected {yes:?} or {no:?}, got {v}")),
    }
}

fn format(v: &Value) -> Checked<Option<Format>> {
    match v.as_str() {
        Some("auto") => Ok(None),
        Some("pcm") => Ok(Some(Format::Pcm)),
        Some("alac") => Ok(Some(Format::Alac)),
        Some("aac") => Ok(Some(Format::Aac)),
        _ => Err(format!("expected \"auto\", \"pcm\", \"alac\" or \"aac\", got {v}")),
    }
}

/// Apply `set` to every entry and name the entry in its error.
fn each(v: &Value, mut set: impl FnMut(&str, &Value) -> Checked<()>) -> Checked<()> {
    object(v)?.iter().try_for_each(|(key, value)| set(key, value).map_err(|e| format!("{key}: {e}")))
}

fn room_timing(v: &Value) -> Checked<RoomTiming> {
    let mut t = RoomTiming::default();
    each(v, |key, v| {
        match key {
            "lead_ms" => t.lead_ms = Some(number(v, 0.0, 3000.0)?),
            "hold_ms" => t.hold_ms = Some(number(v, 0.0, 3000.0)?),
            "volume_max" => t.volume_max = Some(integer(v, 1, 100)?),
            _ => return Err("unknown key".into()),
        }
        Ok(())
    })?;
    Ok(t)
}

impl Config {
    pub fn from_json(raw: &Value) -> Checked<Config> {
        let mut c = Config::default();
        each(raw, |key, v| c.set(key, v))?;
        Ok(c)
    }

    fn set(&mut self, key: &str, v: &Value) -> Checked<()> {
        match key {
            "local_ip" => self.local_ip = if v == "auto" { None } else { Some(address(v)?) },
            "name_suffix" => self.name_suffix = string(v)?,
            "include" => self.include = list(v, string)?,
            "exclude" => self.exclude = list(v, string)?,
            "helper_exclude" => self.helper_exclude = list(v, string)?,
            "native_airplay" => self.bridge_native = choice(v, "bridge", "skip")?,
            "names" => each(v, |zone, v| {
                let name = string(v)?;
                if name.trim().is_empty() {
                    return Err("the name is empty".into());
                }
                self.names.insert(slugify(zone), name);
                Ok(())
            })?,
            "timing" => each(v, |key, v| {
                match key {
                    "default" => self.timing = room_timing(v)?,
                    "rooms" => each(v, |room, v| {
                        self.room_timing.insert(slugify(room), room_timing(v)?);
                        Ok(())
                    })?,
                    _ => return Err("unknown key".into()),
                }
                Ok(())
            })?,
            "volume_max" => self.volume_max = integer(v, 1, 100)?,
            "format" => self.format = format(v)?,
            "discovery_interval_s" => self.discovery_interval_s = integer(v, 30, 86400)?,
            "helper_timeout_s" => self.helper_timeout_s = number(v, 5.0, 600.0)?,
            "max_rooms" => self.max_rooms = integer(v, 1, 20)?,
            "base_port" => self.base_port = integer(v, 1024, 65000)?,
            "follow_speaker" => self.follow_speaker = boolean(v)?,
            "shairport_verbose" => self.shairport_verbose = boolean(v)?,
            "speaker_model" => self.speaker_model = boolean(v)?,
            "seed_ips" => self.seed_ips = list(v, address)?,
            "hooks_dir" => self.hooks_dir = string(v)?,
            "http_port" => self.http_port = if v == 0 { 0 } else { integer(v, 1024, 65535)? },
            "sonos_metadata" => self.promotion = choice(v, "promotion", "off")?,
            "sonos_metadata_refresh" => self.repromote = choice(v, "repromote", "off")?,
            "source_token" => self.helper_as_source = choice(v, "helper", "empty")?,
            "blame_window_s" => self.blame_window_s = number(v, 0.0, 3600.0)?,
            _ => return Err("unknown key".into()),
        }
        Ok(())
    }

    /// A missing file yields the defaults.
    pub fn load(path: &Path) -> Checked<Config> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Config::from_json(&serde_json::from_str(&text).map_err(|e| format!("{}: invalid JSON: {e}", path.display()))?)
    }

    pub fn room(&self, slug: &str) -> Timing {
        let unset = RoomTiming::default();
        let room = self.room_timing.get(slug).unwrap_or(&unset);
        Timing {
            lead_ms: room.lead_ms.or(self.timing.lead_ms).unwrap_or(400.0),
            hold_ms: room.hold_ms.or(self.timing.hold_ms).unwrap_or(420.0),
            volume_max: room.volume_max.or(self.timing.volume_max).unwrap_or(self.volume_max),
        }
    }

    /// Another search is needed for the new settings.
    pub fn changes_rooms(&self, new: &Config) -> bool {
        (&self.include, &self.exclude, &self.helper_exclude, self.bridge_native, &self.names, &self.name_suffix, &self.seed_ips)
            != (&new.include, &new.exclude, &new.helper_exclude, new.bridge_native, &new.names, &new.name_suffix, &new.seed_ips)
    }

    /// Changed settings that only a restart brings into effect.
    fn needs_restart(&self, new: &Config) -> Vec<&'static str> {
        [
            ("local_ip", self.local_ip != new.local_ip),
            ("base_port", self.base_port != new.base_port),
            ("max_rooms", self.max_rooms != new.max_rooms),
            ("hooks_dir", self.hooks_dir != new.hooks_dir),
            ("shairport_verbose", self.shairport_verbose != new.shairport_verbose),
            ("speaker_model", self.speaker_model != new.speaker_model),
            ("http_port", self.http_port != new.http_port),
        ]
        .into_iter()
        .filter_map(|(key, changed)| changed.then_some(key))
        .collect()
    }
}

/// The settings in use. A broken file keeps the previous ones.
pub struct LiveConfig {
    path: PathBuf,
    sig: Mutex<FileSig>,
    current: Mutex<Arc<Config>>,
    generation: AtomicU64,
    /// for the settings that need a restart
    pub at_start: Arc<Config>,
}

impl LiveConfig {
    pub fn new(path: &Path) -> Checked<Self> {
        let sig = file_sig(path);
        let config = Arc::new(Config::load(path)?);
        Ok(LiveConfig {
            path: path.into(),
            sig: Mutex::new(sig),
            current: Mutex::new(config.clone()),
            generation: AtomicU64::new(0),
            at_start: config,
        })
    }

    #[cfg(test)]
    pub fn fixed(config: Config) -> Self {
        let live = LiveConfig::new(Path::new("/nonexistent")).unwrap();
        live.set(config);
        live
    }

    #[cfg(test)]
    pub fn set(&self, config: Config) {
        *lock(&self.current) = Arc::new(config);
    }

    pub fn get(&self) -> Arc<Config> {
        lock(&self.current).clone()
    }

    pub fn reload_if_changed(&self) -> bool {
        let sig = file_sig(&self.path);
        if std::mem::replace(&mut *lock(&self.sig), sig) == sig {
            return false;
        }
        let new = match Config::load(&self.path) {
            Ok(new) => Arc::new(new),
            Err(e) => {
                log!("config: unreadable ({e}), keeping the previous configuration");
                return false;
            }
        };
        let old = std::mem::replace(&mut *lock(&self.current), new.clone());
        if old == new {
            return false;
        }
        self.generation.fetch_add(1, Ordering::Release); // after the new settings are in place
        let waiting = old.needs_restart(&new);
        if !waiting.is_empty() {
            log!("config: {} changed -- takes effect after a restart", waiting.join(", "));
        }
        log!("config: reloaded; default {:?}, {} room(s) with own timing", new.room(""), new.room_timing.len());
        true
    }
}

impl RoomSettings for LiveConfig {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    fn room(&self, slug: &str) -> Timing {
        self.get().room(slug)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log;
    use crate::util::{atomic_write, TempDir};
    use serde_json::json;

    fn timing(lead_ms: f64, hold_ms: f64, volume_max: i64) -> Timing {
        Timing { lead_ms, hold_ms, volume_max }
    }

    #[test]
    fn defaults_and_levels() {
        assert_eq!(Config::from_json(&json!({})).unwrap(), Config::default());
        let c = Config::from_json(&json!({"volume_max": 30, "timing": {"default": {"lead_ms": 100},
            "rooms": {"Dining Room 2": {"hold_ms": 500, "volume_max": "50"}}}}))
        .unwrap();
        assert_eq!(c.room("lounge"), timing(100.0, 420.0, 30));
        assert_eq!(c.room("dining-room-2"), timing(100.0, 500.0, 50));
        assert_eq!(Config::default().room("x"), timing(400.0, 420.0, 100));
    }

    #[test]
    fn values() {
        let c = Config::from_json(&json!({"local_ip": "192.168.1.10", "http_port": 0, "max_rooms": 7.9,
            "names": {"Büro": "Office"}, "sonos_metadata": "off", "source_token": "empty", "seed_ips": ["192.0.2.1"], "format": "aac"}))
        .unwrap();
        assert_eq!(c.local_ip, Some(Ipv4Addr::new(192, 168, 1, 10)));
        assert_eq!((c.http_port, c.max_rooms, c.promotion, c.helper_as_source), (0, 7, false, false));
        assert_eq!(c.names["buero"], "Office");
        assert_eq!((c.seed_ips.len(), c.format), (1, Some(Format::Aac)));
        assert_eq!(Config::from_json(&json!({"format": "auto"})).unwrap().format, None);
    }

    #[test]
    fn invalid() {
        for bad in [
            json!({"nope": 1}), json!({"volume_max": 0}), json!({"volume_max": "x"}), json!({"timing": {"other": {}}}),
            json!({"timing": {"default": {"foo": 1}}}), json!({"include": "Büro"}), json!({"names": {"Büro": ""}}),
            json!({"local_ip": "1.2.3"}), json!({"max_rooms": 21}), json!({"shairport_verbose": "yes"}),
            json!({"base_port": 80}), json!({"http_port": 80}), json!({"http_port": 70000}), json!({"names": []}),
            json!({"sonos_metadata": "always"}), json!({"sonos_metadata_refresh": "on"}), json!({"seed_ips": [1]}),
            json!({"source_token": "bogus"}), json!({"format": "mp3"}), json!({"blame_window_s": -1}), json!({"timing": {"rooms": []}}), json!([]),
        ] {
            assert!(Config::from_json(&bad).is_err(), "{bad}");
        }
        let error = Config::from_json(&json!({"timing": {"default": {"lead_ms": -1}}})).unwrap_err();
        assert_eq!(error, "timing: default: lead_ms: -1 outside 0..3000");
    }

    #[test]
    fn reload() {
        let dir = TempDir::new();
        let path = dir.0.join("config.json");
        let live = LiveConfig::new(&path).unwrap();
        assert!(!live.reload_if_changed());
        atomic_write(&path, r#"{"timing": {"default": {"lead_ms": 75}}, "base_port": 7200}"#).unwrap();
        assert!(live.reload_if_changed());
        assert_eq!((live.generation(), live.room("buero").lead_ms), (1, 75.0));
        assert_eq!(live.at_start.base_port, 7100);
        assert!(log::capture::take()[0].contains("base_port changed"));
        atomic_write(&path, "{ broken").unwrap();
        assert!(!live.reload_if_changed());
        assert_eq!((live.generation(), live.room("buero").lead_ms), (1, 75.0));
        assert!(LiveConfig::new(&path).is_err());
    }
}
