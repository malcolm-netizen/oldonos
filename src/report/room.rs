//! What one room does at the moment, in plain words. The room says so, the user sees it in `--status` and `--log`.
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};

use crate::audio::encoder::Format;
use crate::report::display::thousands;
use crate::report::events::{Events, Kind};
use crate::time::lock;
use crate::track::nowplaying::Source;

const WINDOW_S: f64 = 5.0; // so long the connection is judged at a time
const WEAK_SHARE: u64 = 3; // a third sent again, see docs/measured.md
const WEAK_PAUSE_S: f64 = 600.0; // a connection that stays weak is reported once
const FORMATS_SETTLE_S: f64 = 2.0; // at the beginning of a song they may change for a moment
const NO_SOUND_S: f64 = 2.0; // the buffer fills in less
const NO_SOUND_TOLD_S: f64 = 20.0; // a pause ends the session before that

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Doing {
    #[default]
    Ready,
    Connecting,
    Playing,
    /// something went wrong; the time of the next try, or none if there is none
    Trouble(&'static str, Option<f64>),
}

/// Of one session so far
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counters {
    pub packets: u64,
    pub bytes: u64,
    /// sent again, because the speaker missed them
    pub again: u64,
    /// asked for too late, it was not there any more
    pub lost: u64,
    /// lowest fill level within the last second
    pub buffer_ms: u64,
    /// silence is sent, because nothing comes from AirPlay
    pub no_sound: bool,
}

/// What a room receives from AirPlay and what it sends to the speaker
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Formats {
    /// None: not known yet
    pub received: Option<Source>,
    pub sent: Format,
    /// Apple's own frames, not packed anew
    pub unchanged: bool,
    /// the source would get a better one; also until the next song after that
    pub radio_busy: bool,
}

#[derive(Default)]
struct State {
    doing: Doing,
    /// first sound since AirPlay asked for the room
    since: Option<f64>,
    /// silent since: AirPlay has asked for the room, or it was lost
    silent_at: Option<f64>,
    count: Counters,
    /// beginning of the window: time and counters
    window: Option<(f64, Counters)>,
    mbit: Option<f64>,
    formats: Formats,
    formats_since: f64,
    /// as last written to the log
    formats_told: Option<Formats>,
    weak: bool,
    weak_at: Option<f64>,
    no_sound_since: Option<f64>,
    /// of the sessions before, since AirPlay asked for the room
    before: Counters,
    /// most packets sent again within a window
    worst: u64,
}

pub struct Report {
    events: Arc<Events>,
    room: String,
    state: Mutex<State>,
}

impl State {
    /// Packets and how many were sent again, since AirPlay asked for the room
    fn total(&self) -> (u64, u64) {
        (self.before.packets + self.count.packets, self.before.again + self.count.again)
    }
}

/// For `--status`
#[derive(Debug, PartialEq)]
pub struct Summary {
    pub kind: Kind,
    pub text: String,
    pub playing: bool,
    /// first sound since AirPlay asked for the room
    pub since: Option<f64>,
    pub mbit: Option<f64>,
    pub formats: Formats,
    pub count: Counters,
}

/// "870 ms", "4.9 s"
fn precise(seconds: f64) -> String {
    if seconds < 0.9995 { format!("{:.0} ms", seconds.max(0.0) * 1000.0) } else { format!("{seconds:.1} s") }
}

/// "35 s", "12 min", "2 h 5 min"
pub fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, s) => format!("{s} s"),
        (0, m, _) => format!("{m} min"),
        (h, 0, _) => format!("{h} h"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

fn next_try(why: &str, wait_s: Option<f64>) -> String {
    match wait_s {
        Some(s) if s >= 1.0 => format!("{why}, next try in {s:.0} s"),
        Some(_) => format!("{why}, trying again"),
        None => format!("{why}, gave up"),
    }
}

impl Report {
    pub fn new(events: Arc<Events>, room: &str) -> Self {
        Report { events, room: room.into(), state: Mutex::default() }
    }

    fn event(&self, kind: Kind, ip: Option<Ipv4Addr>, text: &str) {
        self.events.add(kind, &self.room, &ip.map_or(String::new(), |ip| ip.to_string()), text);
    }

    /// AirPlay wants the room.
    pub fn asked(&self, now: f64) {
        let mut state = lock(&self.state);
        if state.doing != Doing::Playing {
            (state.doing, state.silent_at) = (Doing::Connecting, Some(now));
        }
    }

    pub fn connecting(&self) {
        lock(&self.state).doing = Doing::Connecting;
    }

    pub fn playing(&self, ip: Option<Ipv4Addr>, now: f64) {
        let mut state = lock(&self.state);
        let took = precise(now - state.silent_at.unwrap_or(now));
        let text =
            if state.since.is_some() { format!("playing again after {took}") } else { format!("playing, started in {took}") };
        let (packets, again) = state.total();
        let before = Counters { packets, again, ..Counters::default() };
        let (since, worst, weak_at, formats_told) = (state.since.or(Some(now)), state.worst, state.weak_at, state.formats_told);
        *state = State { doing: Doing::Playing, since, before, worst, weak_at, formats_told, ..State::default() };
        drop(state);
        self.event(Kind::Good, ip, &text);
    }

    /// The stream or its start failed; `retry_at`: none if the room gives up.
    pub fn trouble(&self, why: &'static str, retry_at: Option<f64>, now: f64) {
        let mut state = lock(&self.state);
        state.doing = Doing::Trouble(why, retry_at);
        state.silent_at.get_or_insert(now);
        drop(state);
        self.event(Kind::Bad, None, &next_try(why, retry_at.map(|at| at - now)));
    }

    /// Sending pauses, because several rooms were lost.
    pub fn waiting(&self, until: f64) {
        lock(&self.state).doing = Doing::Trouble("waiting for the network to recover", Some(until));
    }

    /// Somebody else uses the speaker.
    pub fn taken(&self) {
        *lock(&self.state) = State::default();
        self.event(Kind::Quiet, None, "now playing something else, released");
    }

    /// May be called again and again.
    pub fn stopped(&self, now: f64) {
        let mut state = lock(&self.state);
        let ended = std::mem::take(&mut *state);
        drop(state);
        let ((packets, again), State { doing, since, worst, .. }) = (ended.total(), ended);
        match since {
            Some(since) => {
                let mut text = format!("stopped after {}, {} of {} packets sent again", duration(now - since), thousands(again), thousands(packets));
                if worst > 0 {
                    text += &format!(", at most {worst} within {WINDOW_S:.0} s");
                }
                self.event(Kind::Quiet, None, &text);
            }
            None if matches!(doing, Doing::Trouble(..)) => self.event(Kind::Quiet, None, "stopped"),
            None => {}
        }
    }

    /// May be called again and again. What the radio changes for all rooms is not told for each of them, nor the silence of a pause.
    pub fn formats(&self, formats: Formats, now: f64) {
        let mut state = lock(&self.state);
        if state.formats != formats {
            (state.formats, state.formats_since) = (formats, now);
        }
        let Some(received) = formats.received else { return };
        let settled = now - state.formats_since >= FORMATS_SETTLE_S;
        let heard = state.doing == Doing::Playing && state.no_sound_since.is_none();
        if heard && settled && !formats.radio_busy && state.formats_told != Some(formats) {
            state.formats_told = Some(formats);
            drop(state);
            let sends = if formats.unchanged { "passes it on unchanged".into() } else { format!("sends {}", formats.sent.name()) };
            self.event(Kind::Info, None, &format!("receives {received}, {sends}"));
        }
    }

    pub fn count(&self, count: Counters, now: f64) {
        let mut state = lock(&self.state);
        if state.doing != Doing::Playing {
            return;
        }
        state.count = count;
        if count.no_sound {
            if state.no_sound_since.is_none() {
                state.no_sound_since = Some(now);
                log!("[{}] audio: AirPlay delivers none", self.room);
            }
        } else if let Some(silent) = state.no_sound_since.take().map(|at| now - at) {
            log!("[{}] audio: AirPlay delivers again after {silent:.1}s", self.room);
            if silent >= NO_SOUND_TOLD_S {
                self.event(Kind::Warning, None, &format!("no sound from the sender for {}", duration(silent)));
            }
        }
        let (begin, before) = *state.window.get_or_insert((now, count));
        let lasted = now - begin;
        if lasted < WINDOW_S {
            return;
        }
        let sent = count.packets.saturating_sub(before.packets);
        state.mbit = Some(count.bytes.saturating_sub(before.bytes) as f64 * 8.0 / lasted / 1e6);
        state.window = Some((now, count));
        let (again, lost) = (count.again.saturating_sub(before.again), count.lost.saturating_sub(before.lost));
        state.worst = state.worst.max(again);
        state.weak = lost > 0 || again > 0 && again * WEAK_SHARE >= sent;
        if !state.weak {
            return;
        }
        let known = state.weak_at.replace(now).is_some_and(|at| now - at < WEAK_PAUSE_S);
        drop(state);
        if !known {
            let lost = if lost > 0 { format!(", {lost} lost") } else { String::new() };
            self.event(Kind::Warning, None, &format!("weak connection, {again} of {sent} packets sent again within {lasted:.0} s{lost}"));
        }
    }

    pub fn summary(&self, now: f64) -> Summary {
        let state = lock(&self.state);
        let (kind, text) = match (state.doing, state.since) {
            (Doing::Ready, _) => (Kind::Good, "ready".into()),
            (Doing::Connecting, _) => (Kind::Warning, "connecting".into()),
            (Doing::Playing, _) if state.no_sound_since.is_some_and(|at| now - at >= NO_SOUND_S) => {
                (Kind::Warning, "no sound from the sender".into())
            }
            (Doing::Playing, since) => {
                let text = format!("playing {}", duration(since.map_or(0.0, |since| now - since)));
                if state.weak { (Kind::Warning, text + ", weak connection") } else { (Kind::Good, text) }
            }
            (Doing::Trouble(why, at), _) => (Kind::Bad, next_try(why, at.map(|at| at - now))),
        };
        let playing = state.doing == Doing::Playing;
        Summary { kind, text, playing, since: state.since, mbit: state.mbit, formats: state.formats, count: state.count }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::tests::FakeTime;
    use std::path::Path;

    fn report() -> Report {
        Report::new(Arc::new(Events::new(Path::new("/does/not/exist"), Arc::new(FakeTime::at(5.0)))), "Office")
    }

    impl Report {
        fn told(&self) -> Vec<String> {
            self.events.tail.last(99).0.into_iter().map(|e| e.text).collect()
        }
    }

    #[test]
    fn a_session_with_trouble() {
        let r = report();
        let state = |now: f64| (r.summary(now).kind, r.summary(now).text);
        assert_eq!(state(0.0), (Kind::Good, "ready".into()));
        r.asked(9.13);
        r.connecting();
        assert_eq!(state(0.0), (Kind::Warning, "connecting".into()));
        r.playing(Some(Ipv4Addr::new(192, 0, 2, 1)), 10.0);
        r.count(Counters { packets: 1000, again: 7, ..Counters::default() }, 11.0);
        assert_eq!(state(75.0), (Kind::Good, "playing 1 min".into()));
        r.trouble("speaker stopped answering", Some(102.0), 90.0);
        assert_eq!(state(95.0).1, "speaker stopped answering, next try in 7 s");
        assert_eq!(state(103.0).1, "speaker stopped answering, trying again");
        r.connecting();
        r.playing(None, 104.0);
        r.count(Counters { packets: 500, again: 1, ..Counters::default() }, 105.0);
        r.trouble("could not start", None, 110.0);
        assert_eq!(state(120.0), (Kind::Bad, "could not start, gave up".into()));
        r.stopped(130.0);
        r.stopped(131.0);
        assert_eq!(state(131.0).1, "ready");
        let expected = ["playing, started in 870 ms", "speaker stopped answering, next try in 12 s", "playing again after 14.0 s", "could not start, gave up",
            "stopped after 2 min, 8 of 1,500 packets sent again"];
        assert_eq!(r.told(), expected);
        assert_eq!(r.events.tail.last(9).0[0].ip, "192.0.2.1");
    }

    #[test]
    fn a_start_that_was_not_wanted_any_more_is_not_worth_a_line() {
        let r = report();
        r.connecting();
        r.stopped(1.0);
        assert!(r.told().is_empty());
    }

    #[test]
    fn connection() {
        let r = report();
        let count = |packets: u64, again: u64| Counters { packets, bytes: packets * 1032, again, ..Counters::default() };
        r.count(count(5, 0), 0.0); // not playing yet
        r.playing(None, 0.0);
        let (mut sent, mut again) = (0, 0);
        let mut five_seconds = |from: f64, lost: u64| {
            for n in 0..=50 {
                r.count(count(sent + n * 879 / 50, again + n * lost / 50), from + n as f64 / 10.0);
            }
            (sent, again) = (sent + 879, again + lost);
            r.summary(from + 5.0)
        };
        let good = five_seconds(0.0, 292);
        assert_eq!((good.kind, good.count), (Kind::Good, count(879, 292)));
        assert!((good.mbit.unwrap() - 1.45).abs() < 0.05, "{:?}", good.mbit);
        assert_eq!(five_seconds(5.0, 293).text, "playing 10 s, weak connection");
        five_seconds(10.0, 500);
        assert_eq!(five_seconds(15.0, 0).text, "playing 20 s");
        assert_eq!(r.told(), ["playing, started in 0 ms", "weak connection, 293 of 879 packets sent again within 5 s"]);
        r.playing(None, 100.0); // a new session is no reason to say it again
        five_seconds(100.0, 500);
        assert_eq!(r.told().len(), 3);
        r.playing(None, 700.0);
        five_seconds(700.0, 500);
        assert!(r.told()[4].starts_with("weak connection, 500 of 879"), "{:?}", r.told());
        r.stopped(705.0);
        assert!(r.told()[5].ends_with("packets sent again, at most 500 within 5 s"), "{:?}", r.told());
    }

    #[test]
    fn a_packet_that_is_lost_makes_a_weak_connection() {
        let r = report();
        r.playing(None, 0.0);
        r.count(Counters::default(), 0.0);
        r.count(Counters { packets: 879, again: 4, lost: 2, ..Counters::default() }, 5.0);
        assert_eq!(r.told()[1], "weak connection, 4 of 879 packets sent again within 5 s, 2 lost");
    }

    #[test]
    fn formats_are_told_once() {
        let r = report();
        let source = |format, rate| Some(Source { format, rate, bits: None });
        let set_for = |received, sent, radio_busy, unchanged, begin, end| {
            let formats = Formats { received, sent, radio_busy, unchanged };
            r.formats(formats, begin);
            r.formats(formats, end);
        };
        let set = |received, sent, radio_busy| set_for(received, sent, radio_busy, false, 0.0, 3.0);
        r.playing(None, 0.0);
        set(None, Format::Alac, false);
        assert_eq!(r.told().len(), 1);
        set(source(Format::Alac, 44100), Format::Alac, false);
        set(source(Format::Alac, 48000), Format::Alac, false);
        set(source(Format::Alac, 48000), Format::Aac, true);
        assert!(r.summary(1.0).formats.radio_busy);
        r.playing(None, 5.0);
        set(source(Format::Alac, 48000), Format::Alac, false);
        set_for(source(Format::Aac, 44100), Format::Aac, false, false, 6.0, 7.0); // not for long
        set_for(source(Format::Aac, 44100), Format::Aac, false, true, 7.0, 9.0);
        r.count(Counters { no_sound: true, ..Counters::default() }, 9.0); // a pause: silence is made by the bridge
        set_for(source(Format::Aac, 44100), Format::Aac, false, false, 9.0, 12.0);
        let told: Vec<String> = r.told().into_iter().filter(|t| t.starts_with("receives")).collect();
        assert_eq!(told, ["receives ALAC 44.1 kHz, sends ALAC", "receives ALAC 48 kHz, sends ALAC", "receives AAC 44.1 kHz, passes it on unchanged"]);
    }

    #[test]
    fn no_sound() {
        let r = report();
        r.playing(None, 0.0);
        let at = |now: f64, no_sound: bool| {
            r.count(Counters { no_sound, ..Counters::default() }, now);
            r.summary(now).text
        };
        assert_eq!((at(0.0, true), at(1.0, false)), ("playing 0 s".into(), "playing 1 s".into())); // the buffer fills
        assert_eq!((at(10.0, true), at(12.0, true)), ("playing 10 s".into(), "no sound from the sender".into()));
        assert_eq!(at(28.0, false), "playing 28 s"); // a pause
        assert_eq!(r.told().len(), 1);
        at(100.0, true);
        at(162.0, false);
        assert_eq!(r.told()[1], "no sound from the sender for 1 min");
        at(200.0, true);
        r.stopped(230.0);
        assert!(r.told().len() == 3 && r.told()[2].starts_with("stopped"), "{:?}", r.told());
    }

    #[test]
    fn durations() {
        let expected = ["0 s", "59 s", "1 min", "59 min", "1 h", "2 h 5 min"];
        assert_eq!([-1.0, 59.9, 60.0, 3599.0, 3600.0, 7530.0].map(duration), expected);
    }
}
