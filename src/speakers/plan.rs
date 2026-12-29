//! Which speakers become AirPlay players and which may be borrowed. Decides only, no network.
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;

use crate::service::config::Config;
use crate::speakers::topology::{Member, Topology};
use crate::util::slugify;

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub slug: String,
    pub uuid: String,
    pub zone_name: String,
    pub airplay_name: String,
    pub ip: Option<Ipv4Addr>,
    pub with_sub: bool,
    /// of the speaker, e.g. "Play:1", announced as the AirPlay model; "" while unknown
    pub model: String,
}

impl Player {
    /// How the user knows it
    pub fn label(&self) -> String {
        if self.with_sub { format!("{} + Sub", self.zone_name) } else { self.zone_name.clone() }
    }
}

#[derive(Debug, Default)]
pub struct Plan {
    /// sorted by slug
    pub players: Vec<Player>,
    /// UUIDs, preferred first; those with AirPlay of their own are always last
    pub helpers: Vec<String>,
    /// UUID and reason
    pub skipped: Vec<(String, String)>,
    /// UUIDs of those with AirPlay of their own, also if they have a player
    pub native: HashSet<String>,
}

/// Without the characters that libconfig does not take inside a string.
pub fn clean_airplay_name(name: &str) -> String {
    name.chars().filter(|&c| c != '"' && c != '\\' && c >= ' ').collect::<String>().trim().into()
}

/// A part of the UUID counted from its end, to tell rooms with the same name apart.
fn uuid_part(uuid: &str, from: usize) -> &str {
    uuid.len().checked_sub(from).and_then(|start| uuid.get(start..uuid.len() - 5)).unwrap_or("")
}

fn skip_reason(m: &Member, config: &Config, native: &HashSet<String>) -> Option<&'static str> {
    let slug = slugify(&m.zone_name);
    let listed = |names: &[String]| names.iter().any(|n| slugify(n) == slug);
    if native.contains(&m.uuid) && !config.bridge_native {
        Some("native AirPlay (advertises _airplay._tcp)")
    } else if !config.include.is_empty() && !listed(&config.include) {
        Some("not in include list")
    } else if listed(&config.exclude) {
        Some("excluded by config")
    } else {
        None
    }
}

/// `native`: the speakers with AirPlay of their own.
pub fn make_plan(topo: &Topology, config: &Config, native: &HashSet<String>) -> Plan {
    let mut plan = Plan { native: native.clone(), ..Plan::default() };
    let mut visible: Vec<&Member> = topo.members().filter(|m| m.visible()).collect();
    visible.sort_by_key(|m| (m.zone_name.to_lowercase(), &m.uuid));
    let mut owner = HashMap::new();
    for v in &visible {
        for m in topo.bonded_with(&v.uuid) {
            owner.entry(&m.uuid).or_insert(&v.zone_name);
        }
    }
    for m in topo.members().filter(|m| !m.visible()) {
        let why = owner.get(&m.uuid).map_or("invisible member".into(), |zone| format!("bonded to {zone}"));
        plan.skipped.push((m.uuid.clone(), why));
    }
    let (mut slugs, mut names) = (HashSet::new(), HashSet::new());
    for m in visible {
        if m.is_zone_bridge {
            plan.skipped.push((m.uuid.clone(), "zone bridge / Boost".into()));
            continue;
        }
        if let Some(why) = skip_reason(m, config, native) {
            plan.skipped.push((m.uuid.clone(), why.into()));
            plan.helpers.push(m.uuid.clone());
            continue;
        }
        let mut slug = slugify(&m.zone_name);
        let mut name = clean_airplay_name(&match config.names.get(&slug) {
            Some(name) => name.clone(),
            None => format!("{} {}", m.zone_name, config.name_suffix),
        });
        if slugs.contains(&slug) {
            slug = format!("{slug}-{}", uuid_part(&m.uuid, 11).to_lowercase());
        }
        if names.contains(&name) {
            name = format!("{name} {}", uuid_part(&m.uuid, 9));
        }
        slugs.insert(slug.clone());
        names.insert(name.clone());
        plan.players.push(Player {
            slug,
            uuid: m.uuid.clone(),
            zone_name: m.zone_name.clone(),
            airplay_name: name,
            ip: m.ip,
            with_sub: topo.bonded_with(&m.uuid).iter().any(|b| b.model().to_lowercase().contains("sub")),
            // as Sonos announces its own AirPlay speakers: "Sonos One" -> "One"
            model: clean_airplay_name(m.model().strip_prefix("Sonos ").unwrap_or(m.model())),
        });
    }
    // Speakers without a player first. With the helper as the source, those with a line-in come before all others:
    // their UUID as the source makes the receiver report PLAYING. The sort is stable.
    plan.helpers.extend(plan.players.iter().map(|p| p.uuid.clone()));
    if config.helper_as_source {
        plan.helpers.sort_by_key(|uuid| !topo.member(uuid).is_some_and(Member::has_audio_in));
    }
    // AirPlay may be starting them at the same moment; registry.rs borrows them only if nothing else is left
    plan.helpers.sort_by_key(|uuid| native.contains(uuid));
    // never borrowed, whatever else is free: without another helper the room does not start
    let never = |uuid: &String| {
        topo.member(uuid).is_some_and(|m| config.helper_exclude.iter().any(|n| slugify(n) == slugify(&m.zone_name)))
    };
    plan.helpers.retain(|uuid| !never(uuid));
    plan.players.sort_by(|a, b| a.slug.cmp(&b.slug));
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speakers::topology::tests::{sample, KITCHEN, SUB, TV};
    use crate::speakers::topology::{parse_zone_group_state, Description};
    use serde_json::{json, Value};

    fn plan(settings: Value) -> Plan {
        make_plan(&sample(), &Config::from_json(&settings).unwrap(), &HashSet::from([KITCHEN.to_string()]))
    }

    fn slugs(p: &Plan) -> Vec<&str> {
        p.players.iter().map(|x| x.slug.as_str()).collect()
    }

    fn name<'a>(p: &'a Plan, slug: &str) -> &'a str {
        &p.players.iter().find(|x| x.slug == slug).unwrap().airplay_name
    }

    #[test]
    fn players() {
        let p = plan(json!({}));
        assert_eq!(slugs(&p), ["bath", "buero", "kid-s-den", "living-dining", "tv-room"]);
        assert_eq!(name(&p, "buero"), "Büro Sonos");
        assert_eq!(name(&p, "kid-s-den"), "Kid's Den Sonos");
        assert_eq!(name(&p, "living-dining"), "Living & Dining Sonos");
        assert!(p.players.iter().all(|x| x.uuid != SUB));
    }

    #[test]
    fn reasons() {
        let p = plan(json!({}));
        let why = |uuid: &str| p.skipped.iter().find(|s| s.0 == uuid).unwrap().1.as_str();
        assert_eq!(why(KITCHEN), "native AirPlay (advertises _airplay._tcp)");
        assert_eq!(why(SUB), "bonded to Büro");
        for expected in ["zone bridge / Boost", "bonded to TV Room", "bonded to Living & Dining"] {
            assert!(p.skipped.iter().any(|s| s.1 == expected), "{expected}");
        }
    }

    #[test]
    fn include_exclude_and_names() {
        assert_eq!(slugs(&plan(json!({"include": ["büro", "TV Room"]}))), ["buero", "tv-room"]);
        assert!(!slugs(&plan(json!({"exclude": ["Bath"]}))).contains(&"bath"));
        let p = plan(json!({"names": {"Büro": "Office Speaker"}, "name_suffix": "(Sonos)"}));
        assert_eq!((name(&p, "buero"), name(&p, "bath")), ("Office Speaker", "Bath (Sonos)"));
        assert_eq!(name(&plan(json!({"name_suffix": ""})), "bath"), "Bath");
    }

    #[test]
    fn native_airplay_with_a_player() {
        let p = plan(json!({"native_airplay": "bridge"}));
        assert!(slugs(&p).contains(&"kitchen") && p.native.contains(KITCHEN));
        assert_eq!(p.helpers.iter().filter(|uuid| *uuid == KITCHEN).count(), 1);
        assert_eq!(p.helpers.last().unwrap(), KITCHEN);
        assert!(!slugs(&plan(json!({"native_airplay": "bridge", "exclude": ["Kitchen"]}))).contains(&"kitchen"));
    }

    #[test]
    fn rooms_with_the_same_name() {
        let room = |id: &str| format!("<ZoneGroup><ZoneGroupMember UUID=\"RINCON_0000000{id}01400\" ZoneName=\"Bad\"/></ZoneGroup>");
        let xml = format!("<ZoneGroups>{}{}</ZoneGroups>", room("A1B2C"), room("D3E4F"));
        let p = make_plan(&parse_zone_group_state(&xml).unwrap(), &Config::default(), &HashSet::new());
        assert_eq!(slugs(&p), ["bad", "bad-0d3e4f"]);
        assert_eq!(name(&p, "bad-0d3e4f"), "Bad Sonos 3E4F");
    }

    #[test]
    fn helpers() {
        let mut topo = sample();
        let p = plan(json!({"exclude": ["Bath"]}));
        let zones: Vec<_> = p.helpers.iter().map(|u| topo.member(u).unwrap()).collect();
        assert_eq!((zones[0].zone_name.as_str(), zones.last().unwrap().zone_name.as_str()), ("Bath", "Kitchen"));
        assert_eq!(zones.len(), 2 + p.players.len());
        assert!(zones.iter().all(|m| m.visible() && !m.is_zone_bridge));

        let line_in = Description { has_audio_in: true, ..Description::default() };
        topo.members_mut().find(|m| m.uuid == TV).unwrap().description = Some(line_in);
        let native = HashSet::from([KITCHEN.to_string()]);
        let p = make_plan(&topo, &Config::default(), &native);
        assert_eq!((p.helpers[0].as_str(), p.helpers.last().unwrap().as_str()), (TV, KITCHEN));
        // any speaker with AirPlay, also one with a line-in; before them one that is only excluded
        let native = HashSet::from([KITCHEN.to_string(), TV.to_string()]);
        for settings in [json!({"exclude": ["Bath"]}), json!({"exclude": ["Bath"], "source_token": "empty"})] {
            let p = make_plan(&topo, &Config::from_json(&settings).unwrap(), &native);
            let (others, last) = p.helpers.split_at(p.helpers.len() - 2);
            assert_eq!(last.iter().cloned().collect::<HashSet<_>>(), native);
            assert!(others.len() == 1 + p.players.len() && others.iter().all(|uuid| !native.contains(uuid)));
        }
    }

    #[test]
    fn helper_exclude() {
        let topo = sample();
        let zone = |p: &Plan| -> Vec<String> { p.helpers.iter().map(|u| topo.member(u).unwrap().zone_name.clone()).collect() };
        let all = zone(&plan(json!({})));
        assert!(all.iter().any(|z| z == "Kitchen") && all.iter().any(|z| z == "TV Room"));
        // a skipped one, a player and one with AirPlay of its own; the players stay players
        let p = plan(json!({"helper_exclude": ["kitchen", "TV Room", "Bath"], "exclude": ["Bath"]}));
        assert!(zone(&p).iter().all(|z| !["Kitchen", "TV Room", "Bath"].contains(&z.as_str())));
        assert_eq!(zone(&p).len(), all.len() - 3);
        assert!(slugs(&p).contains(&"tv-room"));
        let settings = |h: Value| Config::from_json(&json!({"helper_exclude": h}));
        assert!(settings(json!(["TV Room"])).unwrap().changes_rooms(&Config::default()));
        assert!(settings(json!("TV Room")).is_err());
    }
}
