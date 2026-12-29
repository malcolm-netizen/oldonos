//! What the speakers know about each other: rooms, groups and bonded speakers.
use std::net::Ipv4Addr;
use std::time::Duration;

use roxmltree::{Document, Node};

use crate::speakers::soap::{self, between};

const AUDIO_IN_SERVICE: &str = "urn:schemas-upnp-org:service:AudioIn:1";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Member {
    pub uuid: String,
    pub ip: Option<Ipv4Addr>,
    pub zone_name: String,
    pub group_id: String,
    pub invisible: bool,
    pub is_zone_bridge: bool,
    /// home-theatre satellite nested in a ZoneGroupMember
    pub satellite: bool,
    /// ChannelMapSet (stereo pair, Sub) and HTSatChanMapSet (surrounds, Sub)
    pub channel_maps: String,
    /// shown only; who really has AirPlay is asked by mDNS
    pub airplay_enabled: bool,
    /// connected by cable (EthLink)
    pub wired: bool,
    /// counts the starts of the speaker's software
    pub boot_seq: u32,
    /// from device_description.xml; None until it was read
    pub description: Option<Description>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Description {
    pub model: String,
    /// "1" or "2": S1 or S2
    pub generation: String,
    /// the version the Sonos app shows, and the longer one behind it
    pub software: String,
    pub build: String,
    pub has_audio_in: bool,
}

impl Member {
    pub fn visible(&self) -> bool {
        !self.invisible && !self.satellite
    }
    pub fn has_audio_in(&self) -> bool {
        self.description.as_ref().is_some_and(|d| d.has_audio_in)
    }
    pub fn model(&self) -> &str {
        self.description.as_ref().map_or("", |d| &d.model)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Group {
    pub id: String,
    pub coordinator: String,
    /// including invisible ones
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, Default)]
pub struct Topology {
    pub groups: Vec<Group>,
}

/// A room is alone if it leads its own group and all others in it are invisible (its Sub, its surrounds).
#[derive(Debug, Default, PartialEq)]
pub struct GroupState {
    pub standalone: bool,
    pub id: String,
    pub members: Vec<String>,
}

impl Topology {
    pub fn members(&self) -> impl Iterator<Item = &Member> {
        self.groups.iter().flat_map(|g| &g.members)
    }

    pub fn members_mut(&mut self) -> impl Iterator<Item = &mut Member> {
        self.groups.iter_mut().flat_map(|g| &mut g.members)
    }

    pub fn member(&self, uuid: &str) -> Option<&Member> {
        self.members().find(|m| m.uuid == uuid)
    }

    /// Invisible members (Sub, surrounds, second of a stereo pair) that belong to a visible one.
    pub fn bonded_with(&self, uuid: &str) -> Vec<&Member> {
        let Some(main) = self.member(uuid) else { return Vec::new() };
        let belongs = |m: &&Member| {
            m.uuid != uuid
                && !m.visible()
                && (m.channel_maps.contains(uuid)
                    || main.channel_maps.contains(&m.uuid)
                    || (m.group_id == main.group_id && m.zone_name == main.zone_name))
        };
        self.members().filter(belongs).collect()
    }

    pub fn group_state(&self, ip: Ipv4Addr, uuid: &str) -> GroupState {
        let Some(group) = self.groups.iter().find(|g| g.coordinator == uuid) else { return GroupState::default() };
        let itself = group.members.iter().find(|m| m.uuid == uuid);
        let mut members: Vec<String> = group.members.iter().map(|m| m.uuid.clone()).collect();
        // a bonded speaker belongs to it, even while it is listed elsewhere: a Sub after a pause or a change of the group
        for bonded in itself.iter().flat_map(|m| m.channel_maps.split(';')).filter_map(|entry| entry.split(':').next()) {
            if !bonded.is_empty() && !members.iter().any(|m| m == bonded) {
                members.push(bonded.into());
            }
        }
        GroupState {
            standalone: itself.is_some_and(|m| m.ip == Some(ip)) && group.members.iter().all(|m| m.uuid == uuid || !m.visible()),
            id: group.id.clone(),
            members,
        }
    }
}

/// The address in "http://192.0.2.1:1400/...".
pub fn speaker_ip(url: &str) -> Option<Ipv4Addr> {
    between(url, "http://", ":1400")?.parse().ok()
}

fn member(node: Node, group_id: &str, satellite: bool) -> Member {
    let text = |name| node.attribute(name).unwrap_or("");
    let flag = |name| node.attribute(name) == Some("1");
    Member {
        uuid: text("UUID").into(),
        ip: speaker_ip(text("Location")),
        zone_name: text("ZoneName").into(),
        group_id: group_id.into(),
        invisible: flag("Invisible"),
        is_zone_bridge: flag("IsZoneBridge"),
        satellite,
        channel_maps: format!("{};{}", text("ChannelMapSet"), text("HTSatChanMapSet")),
        airplay_enabled: flag("AirPlayEnabled"),
        wired: flag("EthLink"),
        boot_seq: text("BootSeq").parse().unwrap_or(0),
        description: None,
    }
}

/// Reads the inner ZoneGroupState XML or a whole SOAP answer with it.
pub fn parse_zone_group_state(text: &str) -> soap::Result<Topology> {
    let inner = if text.contains(":Envelope") { soap::extract(text, "ZoneGroupState") } else { None };
    let text = inner.as_deref().unwrap_or(text).trim();
    let doc = Document::parse(text).map_err(|e| format!("ZoneGroupState: {e}"))?;
    let named = |name: &'static str| move |n: &Node| n.has_tag_name(name);
    let mut topo = Topology::default();
    let Some(groups) = doc.descendants().find(named("ZoneGroups")) else { return Ok(topo) };
    for g in groups.children().filter(named("ZoneGroup")) {
        let id = g.attribute("ID").unwrap_or("");
        let mut members = Vec::new();
        for m in g.children().filter(named("ZoneGroupMember")) {
            members.push(member(m, id, false));
            members.extend(m.children().filter(named("Satellite")).map(|s| member(s, id, true)));
        }
        topo.groups.push(Group { id: id.into(), coordinator: g.attribute("Coordinator").unwrap_or("").into(), members });
    }
    Ok(topo)
}

pub fn parse_description(text: &str) -> Description {
    let mut services = text.split("<serviceType>").skip(1).filter_map(|s| s.split('<').next());
    let value = |key: &str| soap::extract(text, key).unwrap_or_default().trim().to_string();
    Description {
        model: value("modelName"),
        generation: value("swGen"),
        software: value("displayVersion"),
        build: value("softwareVersion"),
        has_audio_in: services.any(|s| s.trim() == AUDIO_IN_SERVICE),
    }
}

pub fn fetch_description(ip: Ipv4Addr, timeout: Duration) -> soap::Result<Description> {
    soap::http_get((ip, soap::SONOS_PORT).into(), "/xml/device_description.xml", timeout).map(|text| parse_description(&text))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const RAW: &str = include_str!("../../tests/fixtures/zone_group_state_response.xml");
    pub const OFFICE: &str = "RINCON_000000000A0101400";
    pub const SUB: &str = "RINCON_000000000A0201400";
    pub const KITCHEN: &str = "RINCON_000000000B0101400";
    pub const TV: &str = "RINCON_000000000C0101400";
    const DEN: &str = "RINCON_000000000F0101400";
    const BATH: &str = "RINCON_000000001A0101400";

    pub fn sample() -> Topology {
        parse_zone_group_state(RAW).unwrap()
    }

    #[test]
    fn groups_and_members() {
        let t = sample();
        assert_eq!((t.groups.len(), t.members().count()), (6, 11));
        assert_eq!(t.member(DEN).unwrap().zone_name, "Kid's \"Den\"");
        assert!(t.members().any(|m| m.zone_name == "Living & Dining"));
        assert!(t.members().any(|m| m.is_zone_bridge));
        assert!(t.member(KITCHEN).unwrap().airplay_enabled);
    }

    #[test]
    fn bonded_speakers() {
        let t = sample();
        let sub = t.member(SUB).unwrap();
        assert!(sub.invisible && !sub.visible());
        assert_eq!((sub.ip, sub.zone_name.as_str()), (Some(Ipv4Addr::new(192, 168, 1, 60)), "Büro"));
        assert_eq!(t.bonded_with(OFFICE), [sub]);
        assert_eq!(t.members().filter(|m| m.satellite).count(), 2);
        assert_eq!(t.bonded_with(TV).len(), 2);
        assert!(t.bonded_with("RINCON_NONE").is_empty());
    }

    #[test]
    fn inner_xml_is_accepted_too() {
        assert_eq!(parse_zone_group_state(&soap::extract(RAW, "ZoneGroupState").unwrap()).unwrap().groups.len(), 6);
        assert_eq!(parse_zone_group_state("<ZoneGroups/>").unwrap().groups.len(), 0);
        assert!(parse_zone_group_state("not xml").is_err());
    }

    #[test]
    fn wired() {
        for (attribute, expected) in [("EthLink=\"1\"", true), ("EthLink=\"0\"", false), ("", false)] {
            let xml = format!(
                "<ZoneGroups><ZoneGroup><ZoneGroupMember UUID=\"A\" ZoneName=\"x\" {attribute}/></ZoneGroup></ZoneGroups>"
            );
            assert_eq!(parse_zone_group_state(&xml).unwrap().member("A").unwrap().wired, expected);
        }
    }

    #[test]
    fn boot_seq() {
        for (attribute, expected) in [("BootSeq=\"486\"", 486), ("", 0), ("BootSeq=\"?\"", 0)] {
            let xml = format!("<ZoneGroups><ZoneGroup><ZoneGroupMember UUID=\"A\" {attribute}/></ZoneGroup></ZoneGroups>");
            assert_eq!(parse_zone_group_state(&xml).unwrap().member("A").unwrap().boot_seq, expected);
        }
    }

    #[test]
    fn a_room_with_its_sub_is_alone_a_group_is_not() {
        let t = sample();
        let office = t.group_state(Ipv4Addr::new(192, 168, 1, 24), OFFICE);
        assert!(office.standalone);
        assert_eq!(office.id, format!("{OFFICE}:106"));
        assert_eq!(office.members.len(), 2);
        assert!(!t.group_state(Ipv4Addr::new(192, 168, 1, 99), OFFICE).standalone, "other address");
        assert!(!t.group_state(Ipv4Addr::new(192, 168, 1, 70), DEN).standalone, "leads a group");
        assert_eq!(t.group_state(Ipv4Addr::new(192, 168, 1, 71), BATH), GroupState::default(), "follows in it");
    }

    #[test]
    fn descriptions() {
        let with = parse_description(include_str!("../../tests/fixtures/device_description_audioin.xml"));
        assert_eq!((with.model.as_str(), with.has_audio_in), ("Sonos Play:5", true));
        let without = parse_description(include_str!("../../tests/fixtures/device_description_no_audioin.xml"));
        assert_eq!((without.model.as_str(), without.has_audio_in), ("Sonos Play:3", false));
        let d = parse_description("<softwareVersion>86.11-1</softwareVersion><swGen>2</swGen><displayVersion>27.3</displayVersion>");
        assert_eq!((d.generation.as_str(), d.software.as_str(), d.build.as_str()), ("2", "27.3", "86.11-1"));
    }

    #[test]
    fn addresses() {
        assert_eq!(speaker_ip("http://192.0.2.1:1400/xml"), Some(Ipv4Addr::new(192, 0, 2, 1)));
        assert_eq!(speaker_ip("http://192.0.2.1:80/xml"), None);
        assert_eq!(speaker_ip(""), None);
    }
}
