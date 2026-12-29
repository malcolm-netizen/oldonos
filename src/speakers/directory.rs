//! The speakers found: UUID -> what is known about them now.
//!
//! They are never configured. state/speakers.json keeps the last result, so that the next start can ask them directly if
//! the search stays without an answer.
use std::collections::BTreeMap;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::speakers::commands::Speakers;
use crate::speakers::topology::{Member, Topology};
use crate::time::lock;
use crate::util::atomic_write_json;

pub struct Directory {
    path: PathBuf,
    state: Mutex<State>,
}

struct State {
    members: BTreeMap<String, Member>,
    /// content of the file
    saved: BTreeMap<String, Saved>,
}

#[derive(Clone, PartialEq)]
struct Saved {
    name: String,
    ip: Ipv4Addr,
    model: String,
}

fn read(path: &Path) -> Result<BTreeMap<String, Saved>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e.to_string()),
    };
    let all: BTreeMap<String, Value> = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let entry = |(uuid, s): (String, Value)| {
        let text = |key| s.get(key).and_then(Value::as_str);
        let saved = Saved { name: text("name")?.into(), ip: text("ip")?.parse().ok()?, model: text("model")?.into() };
        Some((uuid, saved))
    };
    all.into_iter().map(entry).collect::<Option<_>>().ok_or_else(|| "unexpected content".into())
}

impl Directory {
    pub fn new(path: &Path) -> Self {
        let saved = read(path).unwrap_or_else(|e| {
            log!("directory: {} unreadable ({e}), starting fresh", path.display());
            BTreeMap::new()
        });
        Directory { path: path.into(), state: Mutex::new(State { members: BTreeMap::new(), saved }) }
    }

    pub fn update(&self, topo: &Topology) {
        let mut state = lock(&self.state);
        for m in topo.members() {
            let mut new = m.clone();
            if let Some(old) = state.members.get(&m.uuid) {
                if let (Some(before), Some(now)) = (old.ip, m.ip) {
                    if before != now {
                        log!("directory: {} ({}) moved {before} -> {now}", m.zone_name, m.uuid);
                    }
                }
                if 0 < old.boot_seq && old.boot_seq < m.boot_seq {
                    let (from, to) = (old.boot_seq, m.boot_seq);
                    log!("directory: {} restarted its software (BootSeq {from} -> {to})", m.zone_name);
                }
                if new.description.is_none() {
                    new.description = old.description.clone(); // topology only
                }
                new.ip = new.ip.or(old.ip);
            }
            state.members.insert(m.uuid.clone(), new);
        }
        self.save(&mut state, topo);
    }

    fn save(&self, state: &mut State, topo: &Topology) {
        let entry = |m: &Member| {
            let model = state.members.get(&m.uuid).map_or("", Member::model);
            Some((m.uuid.clone(), Saved { name: m.zone_name.clone(), ip: m.ip?, model: model.into() }))
        };
        let found: BTreeMap<String, Saved> = topo.members().filter_map(entry).collect();
        if found.is_empty() || found == state.saved {
            return;
        }
        let entries = found.iter().map(|(uuid, s)| {
            (uuid.clone(), json!({"ip": s.ip.to_string(), "model": s.model, "name": s.name}))
        });
        if let Err(e) = atomic_write_json(&self.path, &Value::Object(entries.collect())) {
            log!("directory: cannot save the speakers: {e}");
        }
        state.saved = found;
    }

    pub fn get(&self, uuid: &str) -> Option<Member> {
        lock(&self.state).members.get(uuid).cloned()
    }

    pub fn ip(&self, uuid: &str) -> Option<Ipv4Addr> {
        self.get(uuid)?.ip
    }

    pub fn name(&self, uuid: &str) -> String {
        self.get(uuid).map(|m| m.zone_name).filter(|n| !n.is_empty()).unwrap_or_else(|| uuid.into())
    }

    /// Visible speakers with a line-in.
    pub fn audio_in_uuids(&self) -> Vec<String> {
        let state = lock(&self.state);
        let usable = state.members.values().filter(|m| m.has_audio_in() && m.visible() && !m.is_zone_bridge);
        usable.map(|m| m.uuid.clone()).collect()
    }

    /// Of the speakers found since the start; until then those saved by the previous run.
    pub fn known_ips(&self) -> Vec<Ipv4Addr> {
        let state = lock(&self.state);
        let ips: Vec<_> = state.members.values().filter_map(|m| m.ip).collect();
        if ips.is_empty() { state.saved.values().map(|s| s.ip).collect() } else { ips }
    }

    /// The address of a speaker after asking it (or, if it does not answer, any other one) for the topology.
    pub fn resolve(&self, speakers: &dyn Speakers, uuid: &str) -> Option<Ipv4Addr> {
        let own = self.ip(uuid);
        let mut ips = self.known_ips();
        ips.sort_by_key(|&ip| Some(ip) != own);
        match speakers.topology_from_any(&ips, Duration::from_secs(3)) {
            Ok((topo, _)) => self.update(&topo),
            Err(e) => log!("directory: topology refresh failed ({e}), using cached addresses"),
        }
        self.ip(uuid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log;
    use crate::speakers::topology::Description;
    use crate::speakers::topology::tests::{sample, KITCHEN, SUB, TV};
    use crate::util::TempDir;

    #[test]
    fn remembers_the_speakers_for_the_next_start() {
        let dir = TempDir::new();
        let path = dir.0.join("state/speakers.json");
        let d = Directory::new(&path);
        assert!(d.known_ips().is_empty());
        d.update(&sample());
        let text = std::fs::read_to_string(&path).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved[KITCHEN], json!({"name": "Kitchen", "ip": "192.168.1.22", "model": ""}));
        let next = Directory::new(&path);
        assert_eq!(next.ip(KITCHEN), None);
        assert_eq!(next.known_ips().len(), d.known_ips().len());
        std::fs::write(&path, r#"{"A": {"name": "x"}}"#).unwrap();
        assert!(Directory::new(&path).known_ips().is_empty());
        assert!(log::capture::take()[0].contains("starting fresh"));
    }

    #[test]
    fn follows_changes_and_keeps_the_description() {
        let dir = TempDir::new();
        let d = Directory::new(&dir.0.join("speakers.json"));
        let mut topo = sample();
        for m in topo.members_mut().filter(|m| [KITCHEN, SUB, TV].contains(&m.uuid.as_str())) {
            m.description = Some(Description { model: "M".into(), has_audio_in: true, ..Description::default() });
            m.boot_seq = 5;
        }
        d.update(&topo);
        assert_eq!(d.audio_in_uuids(), [KITCHEN, TV]); // the Sub is invisible
        let mut topo = sample();
        let kitchen = topo.members_mut().find(|m| m.uuid == KITCHEN).unwrap();
        (kitchen.ip, kitchen.boot_seq) = (Some(Ipv4Addr::new(192, 168, 1, 99)), 6);
        log::capture::take();
        d.update(&topo);
        let lines = log::capture::take();
        assert!(lines[0].contains("moved 192.168.1.22 -> 192.168.1.99") && lines[1].contains("BootSeq 5 -> 6"));
        assert_eq!(d.get(KITCHEN).unwrap().model(), "M");
        assert_eq!((d.name(KITCHEN), d.name("X")), ("Kitchen".into(), "X".into()));
    }
}
