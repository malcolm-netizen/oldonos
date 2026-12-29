//! The AirPlay volume as the volume of the speaker itself; the audio is never scaled. And the way back: a change at the
//! speaker, by its buttons or the Sonos app, moves the slider of the device that plays.
//!
//! Pause at the speaker goes the same way: it pauses the sender, and with it all rooms.
//!
//! The speaker reports a change to the HTTP server (Knob::report). The session compares it with what it has set itself, and
//! hands a new volume to shairport-sync by the FIFO VOLUME_PIPE; that tells the sender and reports it as `pvol` like any
//! other volume of AirPlay. Only one is under way at a time, else an old `pvol` would look like a move of the slider.
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Mutex;

use crate::speakers::soap::{between, extract};
use crate::time::lock;

/// AirPlay dB (-30..0, at most -100: muted) -> 0..max, or None for muted.
pub fn map_volume(db: f64, max: i64) -> Option<i64> {
    let volume = (db.clamp(-30.0, 0.0) + 30.0) / 30.0 * max as f64;
    (db > -100.0).then_some(volume.round_ties_even() as i64)
}

/// The other way round. Above `max` it is full volume.
pub fn unmap_volume(volume: Option<i64>, max: i64) -> f64 {
    volume.map_or(-144.0, |v| v.clamp(0, max) as f64 / max as f64 * 30.0 - 30.0)
}

/// What the speaker says about its volume.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reported {
    volume: Option<i64>,
    mute: Option<bool>,
    /// from an earlier report
    before: Option<i64>,
}

impl Reported {
    /// None: muted. What it did not say is as we have set it; no longer muted, it has the volume of before.
    pub fn or(self, ours: Option<i64>) -> Option<i64> {
        if self.mute.unwrap_or(ours.is_none()) { None } else { self.volume.or(ours).or(self.before) }
    }
}

#[derive(Default)]
struct State {
    /// only this speaker may report
    ip: Option<Ipv4Addr>,
    reported: Option<Reported>,
    /// the last volume it reported
    volume: Option<i64>,
    /// it plays (true) or was paused
    plays: Option<bool>,
    /// it was paused since we last looked, whatever it says now
    paused: bool,
}

/// What is done at the speaker, between the HTTP server and the session.
#[derive(Default)]
pub struct Knob(Mutex<State>);

impl Knob {
    pub fn listen_to(&self, ip: Option<Ipv4Addr>) {
        *lock(&self.0) = State { ip, ..State::default() };
    }

    /// An event of the speaker. -> false if it is none for us
    pub fn report(&self, from: IpAddr, body: &str) -> bool {
        let mut state = lock(&self.0);
        if state.ip.map(IpAddr::V4) != Some(from) {
            return false;
        }
        let Some(change) = extract(body, "LastChange") else { return false };
        let value = |name: &str| between(&change, &format!("<{name} channel=\"Master\" val=\""), "\"");
        let (volume, mute) = (value("Volume").and_then(|v| v.parse().ok()), value("Mute").map(|v| v == "1"));
        match between(&change, "<TransportState val=\"", "\"") {
            Some("PLAYING") => state.plays = Some(true),
            Some("PAUSED_PLAYBACK") => (state.plays, state.paused) = (Some(false), true),
            _ => {} // STOPPED: somebody may have chosen something else for this room
        }
        if volume.is_some() || mute.is_some() {
            let last = state.reported.unwrap_or_default();
            state.reported = Some(Reported { volume: volume.or(last.volume), mute: mute.or(last.mute), before: state.volume });
            state.volume = volume.or(state.volume);
        }
        true
    }

    /// Whether it plays, if it has reported that since, and whether it was paused in between.
    pub fn take_plays(&self) -> Option<(bool, bool)> {
        let mut state = lock(&self.0);
        let paused = std::mem::take(&mut state.paused);
        state.plays.take().map(|plays| (plays, paused))
    }

    /// The latest report of the volume, once.
    pub fn take(&self) -> Option<Reported> {
        lock(&self.0).reported.take()
    }
}

/// Hand a volume or a command (`pause`, `play`, `leave`) to shairport-sync; an error if that does not listen.
pub fn tell_shairport(pipe: &Path, line: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(pipe)?;
    file.write_all(format!("{line}\n").as_bytes())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn event(volume: Option<i64>, mute: Option<bool>) -> String {
        let part = |name: &str, value: Option<i64>| {
            let line = |channel, v| format!("&lt;{name} channel=&quot;{channel}&quot; val=&quot;{v}&quot;/&gt;");
            value.map_or(String::new(), |v| line("Master", v) + &line("LF", 100))
        };
        let (volume, mute) = (part("Volume", volume), part("Mute", mute.map(i64::from)));
        format!("<e:propertyset><e:property><LastChange>&lt;Event&gt;{volume}{mute}&lt;/Event&gt;</LastChange></e:property></e:propertyset>")
    }

    pub fn transport(state: &str) -> String {
        format!("<LastChange>&lt;Event&gt;&lt;TransportState val=&quot;{state}&quot;/&gt;&lt;/Event&gt;</LastChange>")
    }

    #[test]
    fn same_as_the_python_version() {
        let known: serde_json::Value = serde_json::from_str(include_str!("../../tests/known.json")).unwrap();
        for case in known["volume"].as_array().unwrap() {
            assert_eq!(map_volume(case[0].as_f64().unwrap(), case[1].as_i64().unwrap()), case[2].as_i64(), "{case}");
        }
    }

    /// shairport-sync reports it with two decimals.
    #[test]
    fn there_and_back_is_the_same_volume() {
        for max in 1..=100 {
            for volume in (0..=max).map(Some).chain([None]) {
                let db: f64 = format!("{:.2}", unmap_volume(volume, max)).parse().unwrap();
                assert_eq!(map_volume(db, max), volume, "{volume:?} of {max}");
            }
        }
        assert_eq!(unmap_volume(Some(80), 60), 0.0);
    }

    #[test]
    fn events() {
        let (knob, ip, other) = (Knob::default(), Ipv4Addr::new(192, 0, 2, 1), Ipv4Addr::new(192, 0, 2, 2));
        assert!(!knob.report(ip.into(), &event(Some(5), None)));
        knob.listen_to(Some(ip));
        assert!(!knob.report(other.into(), &event(Some(5), None)));
        assert!(knob.report(ip.into(), &event(None, None)) && !knob.report(ip.into(), "junk"));
        assert_eq!(knob.take(), None);
        knob.report(ip.into(), &event(Some(20), None));
        knob.report(ip.into(), &event(None, Some(false)));
        knob.report(ip.into(), &event(Some(22), None));
        assert_eq!(knob.take().unwrap().or(Some(9)), Some(22));
        assert_eq!(knob.take(), None);
        knob.report(ip.into(), &event(None, Some(true)));
        assert_eq!(knob.take().unwrap().or(Some(9)), None);
        knob.report(ip.into(), &event(Some(7), None));
        assert_eq!(knob.take().unwrap().or(None), None, "still muted");
        knob.report(ip.into(), &event(None, Some(false)));
        assert_eq!(knob.take().unwrap().or(None), Some(7), "no longer");
    }
}
