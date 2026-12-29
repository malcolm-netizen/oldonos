//! A report to send to somebody who helps: versions, speakers, settings and the last problems, always in the same order. It asks the
//! speakers and changes nothing. No names of rooms, addresses, serial numbers or songs: rooms have numbers instead.
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::log::local_time;
use crate::report::events::{self, Event, Kind};
use crate::service::config::Config;
use crate::speakers::directory::Directory;
use crate::speakers::discovery::{discover, Discovery};
use crate::speakers::native_airplay::Tracker;
use crate::speakers::topology::Member;
use crate::util::slugify;

const PROBLEMS: usize = 20;

/// What the names and addresses in a text are replaced with
#[derive(Default)]
struct Rooms {
    /// by room key
    numbers: BTreeMap<String, usize>,
    /// names as they are written, the longest first
    names: Vec<(String, usize)>,
}

impl Rooms {
    fn new(found: Option<&Discovery>) -> Self {
        let mut rooms = Rooms::default();
        let Some(found) = found else { return rooms };
        let mut zones: Vec<&str> = found.topology.members().filter(|m| m.visible()).map(|m| m.zone_name.as_str()).collect();
        zones.sort_by_key(|zone| slugify(zone));
        for zone in zones {
            let next = rooms.numbers.len() + 1;
            let number = *rooms.numbers.entry(slugify(zone)).or_insert(next);
            rooms.names.push((zone.into(), number));
        }
        for player in &found.plan.players {
            if let Some(&number) = rooms.numbers.get(&slugify(&player.zone_name)) {
                rooms.names.push((player.airplay_name.clone(), number));
            }
        }
        rooms.names.retain(|(name, _)| !name.is_empty());
        rooms.names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        rooms
    }

    fn room(&self, name: &str) -> String {
        self.numbers.get(&slugify(name)).map_or("a room that is not there".into(), |n| format!("room {n}"))
    }

    fn without_names(&self, text: &str) -> String {
        let mut text = text.to_string();
        for (name, number) in &self.names {
            text = text.replace(name, &format!("room {number}"));
        }
        let part_of_word = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '_';
        let hide = |word: &str| match word.trim_end_matches('.') {
            w if w.parse::<Ipv4Addr>().is_ok() => word.replace(w, "ADDRESS"),
            w if w.starts_with("RINCON_") => word.replace(w, "ID"),
            _ => word.into(),
        };
        let mut out = String::new();
        for piece in text.split_inclusive(|c| !part_of_word(c)) {
            let word = piece.trim_end_matches(|c| !part_of_word(c));
            out += &(hide(word) + &piece[word.len()..]);
        }
        out.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
    }
}

fn or_unknown(text: &str) -> &str {
    if text.is_empty() { "?" } else { text }
}

fn speaker(m: &Member, found: &Discovery, rooms: &Rooms) -> [String; 5] {
    let plan = &found.plan;
    let role = if !m.visible() {
        "bonded".into()
    } else if plan.players.iter().any(|p| p.uuid == m.uuid) {
        "bridged".into()
    } else if plan.native.contains(&m.uuid) {
        "AirPlay of its own".into()
    } else {
        plan.skipped.iter().find(|(uuid, _)| *uuid == m.uuid).map_or("?".into(), |(_, why)| rooms.without_names(why))
    };
    let d = m.description.clone().unwrap_or_default();
    let generation = if d.generation.is_empty() { "?".into() } else { format!("S{}", d.generation) };
    let software = if d.software.is_empty() { "?".into() } else { format!("{} ({})", d.software, or_unknown(&d.build)) };
    [rooms.room(&m.zone_name), or_unknown(&d.model).into(), generation, software, role]
}

fn speakers(found: &Discovery, rooms: &Rooms) -> String {
    let mut members: Vec<&Member> = found.topology.members().collect();
    members.sort_by_key(|m| (rooms.numbers.get(&slugify(&m.zone_name)), !m.visible(), m.model()));
    let mut rows = vec![["Room", "Model", "System", "Software", "Role"].map(String::from)];
    rows.extend(members.into_iter().map(|m| speaker(m, found, rooms)));
    let width = |i: usize| rows.iter().map(|row| row[i].chars().count()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..5).map(width).collect();
    let line = |row: &[String; 5]| {
        let cells: String = row.iter().zip(&widths).map(|(cell, width)| format!("{cell:<width$}  ")).collect();
        format!("  {}\n", cells.trim_end())
    };
    rows.iter().map(line).collect()
}

/// Numbers, switches and fixed words as they are, of everything else only that it is set.
fn settings(raw: &Value, rooms: &Rooms) -> String {
    let mut out = String::new();
    for (key, value) in raw.as_object().into_iter().flatten() {
        let shown = match (key.as_str(), value) {
            ("include" | "exclude" | "helper_exclude", Value::Array(names)) => {
                names.iter().filter_map(Value::as_str).map(|name| rooms.room(name)).collect::<Vec<_>>().join(", ")
            }
            ("timing", Value::Object(timing)) => {
                let default = timing.get("default").map(|t| format!("default {t}"));
                let of_rooms = timing.get("rooms").and_then(Value::as_object).into_iter().flatten();
                default.into_iter().chain(of_rooms.map(|(room, t)| format!("{} {t}", rooms.room(room)))).collect::<Vec<_>>().join(", ")
            }
            ("format" | "native_airplay" | "sonos_metadata" | "sonos_metadata_refresh" | "source_token", _) => value.to_string(),
            (_, Value::Bool(_) | Value::Number(_)) => value.to_string(),
            (_, Value::Array(list)) => format!("{} set", list.len()),
            (_, Value::Object(object)) => format!("{} set", object.len()),
            _ => "set".into(),
        };
        out += &format!("  {key}: {shown}\n");
    }
    if out.is_empty() { "  none, all as delivered\n".into() } else { out }
}

fn problems(events: &[Event], rooms: &Rooms) -> String {
    let bad: Vec<&Event> = events.iter().filter(|e| matches!(e.kind, Kind::Bad | Kind::Warning)).collect();
    let line = |e: &&Event| {
        let room = if e.room.is_empty() { "all".into() } else { rooms.room(e.room.trim_end_matches(" + Sub")) };
        format!("  {}  {room}: {}\n", local_time(e.at), rooms.without_names(&e.text))
    };
    let out: String = bad[bad.len().saturating_sub(PROBLEMS)..].iter().map(line).collect();
    if out.is_empty() { "  none\n".into() } else { out }
}

/// The first number with dots in what a program says about its version
fn version_in(text: &str) -> String {
    let digits = text.find(|c: char| c.is_ascii_digit()).map_or("", |start| &text[start..]);
    let end = digits.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(digits.len());
    or_unknown(digits[..end].trim_end_matches('.')).into()
}

fn version_of(program: &str) -> String {
    let said = Command::new(program).arg("-V").output();
    said.map_or("not found".into(), |out| version_in(&String::from_utf8_lossy(&[out.stdout, out.stderr].concat())))
}

fn system() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")).unwrap_or("Linux").trim_matches('"');
    let container = ["/run/.containerenv", "/.dockerenv"].iter().any(|file| Path::new(file).exists());
    format!("{name}, {}{}", std::env::consts::ARCH, if container { ", in a container" } else { "" })
}

fn write(head: &str, raw: &Result<Value, String>, found: &Result<Discovery, String>, events: &[Event]) -> String {
    let rooms = Rooms::new(found.as_ref().ok());
    let list = found.as_ref().map_or_else(|e| format!("  search failed: {}\n", rooms.without_names(e)), |found| speakers(found, &rooms));
    let unknown = found.as_ref().ok().and_then(|found| found.native_unknown.as_ref());
    let unknown = unknown.map_or(String::new(), |why| format!("  who has AirPlay is unknown: {}\n", rooms.without_names(why)));
    // what is wrong in it may quote anything
    let settings = raw.as_ref().map_or("  config.json has a mistake\n".into(), |raw| settings(raw, &rooms));
    format!("{head}\nSpeakers\n{list}{unknown}\nSettings\n{settings}\nLast problems\n{}", problems(events, &rooms))
}

fn read_settings(data: &Path) -> Result<Value, String> {
    let path = data.join("config.json");
    Config::load(&path)?;
    Ok(std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default())
}

/// Takes some seconds.
pub fn create(data: &Path) -> String {
    let raw = read_settings(data);
    let config = raw.as_ref().ok().and_then(|raw| Config::from_json(raw).ok()).unwrap_or_default();
    let known = Directory::new(&data.join("state/speakers.json")).known_ips();
    let found = discover(&config, &known, &mut Tracker::default()).map_err(|e| e.to_string());
    let (receiver, clock) = (version_of("shairport-sync"), version_of("nqptp"));
    let head = format!("oldonos {}, shairport-sync {receiver}, nqptp {clock}\nSystem: {}\n", env!("CARGO_PKG_VERSION"), system());
    write(&head, &raw, &found, &events::read(&events::path(data)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speakers::plan::make_plan;
    use crate::speakers::topology::tests::{sample, KITCHEN};
    use crate::speakers::topology::Description;
    use serde_json::json;
    use std::collections::HashSet;

    fn found(config: &Config) -> Discovery {
        let mut topology = sample();
        let d = Description { model: "Sonos Play:3".into(), generation: "2".into(), software: "27.3".into(), build: "86.11-1".into(), ..Description::default() };
        topology.members_mut().for_each(|m| m.description = (m.uuid != KITCHEN).then(|| d.clone()));
        let plan = make_plan(&topology, config, &HashSet::from([KITCHEN.to_string()]));
        Discovery { plan, topology, local_ip: Ipv4Addr::LOCALHOST, native_unknown: Some("no answer from 192.168.1.24".into()) }
    }

    #[test]
    fn nothing_private() {
        let raw = json!({"exclude": ["Büro", "Grandma's room"], "names": {"Büro": "Secret name"}, "local_ip": "192.168.1.5",
            "seed_ips": ["192.168.1.6"], "hooks_dir": "/opt/somebody", "name_suffix": "Smith", "volume_max": 60, "format": "auto",
            "timing": {"default": {"lead_ms": 300}, "rooms": {"Kitchen": {"volume_max": 40}, "Attic": {}}}});
        let found = found(&Config::from_json(&raw).unwrap());
        let event = |kind, room: &str, text: &str| Event { at: 0.0, kind, room: room.into(), ip: "192.168.1.24".into(), text: text.into() };
        let events = [
            event(Kind::Song, "Büro", "Some Song – Some Band"),
            event(Kind::Bad, "Büro + Sub", "Kitchen at 192.168.1.24, RINCON_000000000A0101400 stopped answering."),
            event(Kind::Warning, "", "radio busy"),
            event(Kind::Bad, "Gone", "x"),
        ];
        let names: Vec<String> = found.topology.members().map(|m| m.zone_name.clone()).filter(|name| !name.is_empty()).collect();
        let text = write("head\n", &Ok(raw), &Ok(found), &events);
        for private in names.iter().map(String::as_str).chain(["192.168", "RINCON", "Secret", "somebody", "Smith", "Grandma", "Attic", "Song", "Gone"]) {
            assert!(!text.contains(private), "{private} in\n{text}");
        }
        for part in ["S2      27.3 (86.11-1)", "bridged", "AirPlay of its own", "bonded", "excluded by config", "volume_max: 60", "format: \"auto\"",
            "names: 1 set", "local_ip: set", "seed_ips: 1 set", "default {\"lead_ms\":300}", "{\"volume_max\":40}", "a room that is not there",
            "at ADDRESS, ID stopped answering.", "all: radio busy", "no answer from ADDRESS"] {
            assert!(text.contains(part), "{part} not in\n{text}");
        }
    }

    #[test]
    fn also_when_little_is_known() {
        let text = write("head\n", &Err("invalid: Secret".into()), &Err("no answer from 192.168.1.24".into()), &[]);
        assert_eq!(text, "head\n\nSpeakers\n  search failed: no answer from ADDRESS\n\nSettings\n  config.json has a mistake\n\nLast problems\n  none\n");
        assert!(write("", &Ok(json!({})), &Err(String::new()), &[]).contains("all as delivered"));
    }

    #[test]
    fn versions() {
        assert_eq!(version_in("5.9-dirty-AirPlay2-smi11-OpenSSL"), "5.9");
        assert_eq!(version_in("Version: 1.2.9-dirty. Shared Memory Interface Version: smi11."), "1.2.9");
        assert_eq!(version_in("Version: 1.2.9. More"), "1.2.9");
        assert_eq!(version_in("none"), "?");
    }
}
