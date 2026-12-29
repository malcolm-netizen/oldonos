//! How it looks in a terminal: logo, table of the rooms, lines of the short log. Colours only where a person reads them.
use std::io::IsTerminal;

use serde_json::Value;

use crate::log::local_time;
use crate::report::events::{Event, Kind};
use crate::speakers::mesh::{Place, Way};

const LOGO: [&str; 3] = [r"(\/) .---. (\/)", r"  \_[ o o ]_/  ", r"    / / \ \    "];
const LONGEST_SONG: usize = 60;
const WEAK_SIGNAL: u32 = 15;
const SLOW_ANSWER_MS: u128 = 100;

#[derive(Clone, Copy)]
enum Colour {
    Orange,
    Amber,
    Bright,
    Grey,
    Green,
    Blue,
    Yellow,
    Red,
}

impl From<Kind> for Colour {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Info => Colour::Bright,
            Kind::Good => Colour::Green,
            Kind::Song => Colour::Blue,
            Kind::Warning => Colour::Yellow,
            Kind::Bad => Colour::Red,
            Kind::Quiet => Colour::Grey,
        }
    }
}

/// Titles and names come from other devices: nothing in them may control the terminal.
fn clean(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn shorten(text: &str, longest: usize) -> String {
    if text.chars().count() <= longest {
        return text.into();
    }
    text.chars().take(longest - 1).chain(['…']).collect()
}

/// 327057 -> "327,057"
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub struct Display {
    colours: bool,
}

impl Display {
    /// Colours if a person looks at it, unless they do not want any (https://no-color.org).
    pub fn for_stdout() -> Self {
        let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        let dumb = std::env::var_os("TERM").is_some_and(|term| term == "dumb");
        Display { colours: std::io::stdout().is_terminal() && !set("NO_COLOR") && !dumb }
    }

    pub fn plain() -> Self {
        Display { colours: false }
    }

    fn paint(&self, colour: impl Into<Colour>, text: &str) -> String {
        if !self.colours || text.trim().is_empty() {
            return text.into();
        }
        let code = match colour.into() {
            Colour::Orange => "38;5;209",
            Colour::Amber => "38;5;215",
            Colour::Bright => "1",
            Colour::Grey => "90",
            Colour::Green => "32",
            Colour::Blue => "94",
            Colour::Yellow => "33",
            Colour::Red => "91",
        };
        format!("\x1b[{code}m{text}\x1b[0m")
    }

    /// The crab with its headphones, three lines of text beside it
    pub fn logo(&self, last: &str) -> String {
        let name = self.paint(Colour::Orange, &format!("oldonos {}", env!("CARGO_PKG_VERSION")));
        let beside = [name, self.paint(Colour::Grey, "AirPlay 2 for older Sonos speakers"), last.into()];
        let colour = |c: char| match c {
            'o' => Colour::Bright,
            '[' | ']' | '.' | '-' => Colour::Amber,
            _ => Colour::Orange,
        };
        let line = |row: &str| row.chars().map(|c| self.paint(colour(c), &c.to_string())).collect::<String>();
        LOGO.iter().zip(beside).map(|(row, text)| format!("{}    {text}", line(row)).trim_end().to_string() + "\n").collect()
    }

    fn table<const N: usize>(&self, rows: &[[(Colour, String); N]]) -> String {
        let width = |i: usize| rows.iter().map(|row| row[i].1.chars().count()).max().unwrap_or(0);
        let widths: Vec<usize> = (0..N).map(width).collect();
        let mut out = String::new();
        for row in rows {
            let last = row.iter().rposition(|(_, cell)| !cell.is_empty()).unwrap_or(0);
            for (i, (colour, cell)) in row.iter().enumerate().take(last + 1) {
                let gap = if i < last { " ".repeat(widths[i] - cell.chars().count() + 3) } else { String::new() };
                out += &(self.paint(*colour, cell) + &gap);
            }
            out.push('\n');
        }
        out
    }

    /// How the speakers are connected, one line each
    pub fn network(&self, places: &[Place]) -> String {
        let mut rows = vec![["Speaker", "Address", "Connected", "Signal in / out", "Response", "Relays to"].map(|h| (Colour::Grey, h.to_string()))];
        for place in places {
            let (way, signal) = match &place.way {
                Way::Root => ("root of the network".into(), None),
                Way::Cable => ("wired".into(), None),
                Way::Radio { via, signal } => (format!("through {}", clean(via)), *signal),
                Way::Unknown => ("unknown".into(), None),
            };
            let weak = signal.is_some_and(|(from, to)| from.min(to) < WEAK_SIGNAL);
            let mut times: Vec<u128> = place.answers.iter().flatten().map(|took| took.as_millis()).collect();
            times.sort_unstable();
            let lost = place.answers.len() - times.len();
            let (colour, answers) = match times.last() {
                None => (Colour::Red, "no answer".into()),
                Some(worst) => {
                    let mut text = format!("{} ms, worst {worst} ms", times[times.len() / 2]);
                    if lost > 0 {
                        text += &format!(", {lost} of {} lost", place.answers.len());
                    }
                    (if lost > 0 || *worst >= SLOW_ANSWER_MS { Colour::Yellow } else { Colour::Green }, text)
                }
            };
            rows.push([
                (Colour::Bright, clean(&place.name)),
                (Colour::Grey, place.ip.to_string()),
                (if place.way == Way::Unknown { Colour::Grey } else { Colour::Bright }, way),
                (if weak { Colour::Yellow } else { Colour::Bright }, signal.map_or(String::new(), |(from, to)| format!("{from} / {to}"))),
                (colour, answers),
                (Colour::Bright, clean(&place.passes_on_to.join(", "))),
            ]);
        }
        self.table(&rows)
    }

    /// All rooms, then in one line each those left out and why.
    pub fn status(&self, status: &Value) -> String {
        let list = |key: &str| status[key].as_array().cloned().unwrap_or_default();
        let text = |row: &Value, key: &str| clean(row[key].as_str().unwrap_or(""));
        let rooms = list("rooms");
        let playing = rooms.iter().any(|room| room["playing"] == true);
        let mut rows = vec![["Room", "Address", "State", "Received", "Sent", "Buffer", "Sent again", "Song"].map(|h| (Colour::Grey, h.to_string()))];
        if !playing {
            rows.clear();
        }
        for room in &rooms {
            let kind = Kind::from_name(room["kind"].as_str().unwrap_or(""));
            let on = room["playing"] == true;
            let number = |key: &str| room[key].as_u64().unwrap_or(0);
            let when_on = |text: String| if on { text } else { String::new() };
            let song = text(room, "song");
            let busy = room["radio_busy"] == true;
            let mbit = room["mbit"].as_f64().map_or(String::new(), |mbit| format!(" {mbit:.1} Mbit/s"));
            let sent = if room["unchanged"] == true { "unchanged".into() } else { text(room, "sent") };
            let sent = sent + &mbit + if busy { ", to spare the radio" } else { "" };
            rows.push([
                (Colour::Bright, text(room, "name")),
                (Colour::Grey, text(room, "ip")),
                (kind.into(), format!("{} {}", if text(room, "state") == "ready" { "○" } else { "●" }, text(room, "state"))),
                (Colour::Bright, when_on(text(room, "received"))),
                (if busy { Colour::Yellow } else { Colour::Bright }, when_on(sent)),
                (Colour::Bright, when_on(format!("{} ms", number("buffer_ms")))),
                (Colour::Bright, when_on(format!("{} of {}", thousands(number("again")), thousands(number("packets"))))),
                (Colour::Blue, if song.is_empty() { song } else { format!("♪ {}", shorten(&song, LONGEST_SONG)) }),
            ]);
        }
        let mut out = self.table(&rows);
        let mut left_out: Vec<(String, Vec<String>)> = Vec::new();
        for speaker in list("left_out") {
            let (why, name) = (text(&speaker, "why"), text(&speaker, "name"));
            match left_out.iter_mut().find(|(known, _)| *known == why) {
                Some((_, names)) => names.push(name),
                None => left_out.push((why, vec![name])),
            }
        }
        for (why, names) in left_out {
            out += &(self.paint(Colour::Grey, &format!("{why}: {}", names.join(", "))) + "\n");
        }
        out
    }

    /// `day`: that of the line before; a new one gets a line of its own.
    pub fn event(&self, event: &Event, day: &mut String) -> String {
        let when = local_time(event.at);
        let (date, time) = when.split_once(' ').unwrap_or(("", &when));
        let mut out = String::new();
        if date != day {
            *day = date.into();
            out = self.paint(Colour::Grey, date) + "\n";
        }
        let sign = match event.kind {
            Kind::Info => "",
            Kind::Song => "♪ ",
            _ => "● ",
        };
        let (room, ip) = (clean(&event.room), clean(&event.ip));
        out += &format!("{}  ", self.paint(Colour::Grey, time));
        out += &self.paint(Colour::Bright, &format!("{room:<18}"));
        out += &self.paint(event.kind, &format!(" {sign}{}", clean(&event.text)));
        if !ip.is_empty() {
            out += &self.paint(Colour::Grey, &format!("  {ip}"));
        }
        out
    }

    /// A line of the detailed log
    pub fn debug(&self, line: &str) -> String {
        let line = clean(line);
        if line.contains("ERROR") {
            self.paint(Colour::Red, &line)
        } else if line.contains("WARNING") {
            self.paint(Colour::Yellow, &line)
        } else {
            line
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status() -> Value {
        json!({"rooms": [
            {"name": "Büro + Sub", "ip": "192.0.2.1", "kind": "good", "state": "playing 31 min", "playing": true, "mbit": 0.33,
             "received": "ALAC 48 kHz, 24 bit", "sent": "AAC", "radio_busy": true,
             "buffer_ms": 421, "packets": 327057, "again": 22, "song": "Some Song – Band\u{1b}[2J"},
            {"name": "Hall", "ip": "192.0.2.20", "kind": "good", "state": "playing 2 min", "playing": true, "mbit": 0.29,
             "received": "AAC 48 kHz", "sent": "AAC", "unchanged": true, "radio_busy": false, "buffer_ms": 290, "packets": 4000, "again": 0, "song": ""},
            {"name": "Bath", "ip": "192.0.2.3", "kind": "bad", "state": "connection congested, next try in 12 s", "playing": false},
        ], "left_out": [{"name": "Kitchen", "why": "native AirPlay"}, {"name": "Den", "why": "excluded"},
                        {"name": "Patio", "why": "native AirPlay"}]})
    }

    #[test]
    fn table() {
        let expected = "\
Room         Address      State                                      Received              Sent                                 Buffer   Sent again      Song
Büro + Sub   192.0.2.1    ● playing 31 min                           ALAC 48 kHz, 24 bit   AAC 0.3 Mbit/s, to spare the radio   421 ms   22 of 327,057   ♪ Some Song – Band [2J
Hall         192.0.2.20   ● playing 2 min                            AAC 48 kHz            unchanged 0.3 Mbit/s                 290 ms   0 of 4,000
Bath         192.0.2.3    ● connection congested, next try in 12 s
native AirPlay: Kitchen, Patio
excluded: Den
";
        assert_eq!(Display::plain().status(&status()), expected);
        let coloured = Display { colours: true }.status(&status());
        assert!(coloured.contains("\x1b[32m● playing 31 min\x1b[0m") && coloured.contains("\x1b[90mnative AirPlay: Kitchen, Patio\x1b[0m"));
        assert!(!coloured.contains("\x1b[2J"));
    }

    #[test]
    fn table_while_nothing_plays() {
        let mut status = status();
        status["rooms"] = json!([{"name": "Hall", "ip": "192.0.2.20", "kind": "good", "state": "ready", "playing": false}]);
        assert_eq!(Display::plain().status(&status).lines().next(), Some("Hall   192.0.2.20   ○ ready"));
    }

    #[test]
    fn network() {
        use std::time::Duration;
        let ms = |n| Some(Duration::from_millis(n));
        let place = |name: &str, last, way, passes_on_to: &[&str], answers| Place {
            name: name.into(),
            ip: std::net::Ipv4Addr::new(192, 0, 2, last),
            way,
            passes_on_to: passes_on_to.iter().map(|s| s.to_string()).collect(),
            answers,
        };
        let radio = |signal| Way::Radio { via: "Hall".into(), signal };
        let places = [
            place("Büro", 1, radio(Some((28, 33))), &[], vec![ms(3), ms(1), ms(2)]),
            place("Hall", 20, Way::Root, &["Büro", "Bath"], vec![ms(2), None, ms(1200)]),
            place("Bath", 3, radio(Some((12, 33))), &[], vec![None, None]),
            place("Den", 4, Way::Unknown, &[], vec![ms(5)]),
        ];
        let expected = "\
Speaker   Address      Connected             Signal in / out   Response                              Relays to
Büro      192.0.2.1    through Hall          28 / 33           2 ms, worst 3 ms
Hall      192.0.2.20   root of the network                     1200 ms, worst 1200 ms, 1 of 3 lost   Büro, Bath
Bath      192.0.2.3    through Hall          12 / 33           no answer
Den       192.0.2.4    unknown                                 5 ms, worst 5 ms
";
        assert_eq!(Display::plain().network(&places), expected);
        let coloured = Display { colours: true }.network(&places);
        assert!(coloured.contains("\x1b[33m12 / 33\x1b[0m") && coloured.contains("\x1b[91mno answer\x1b[0m"));
    }

    #[test]
    fn logo() {
        let version = env!("CARGO_PKG_VERSION");
        let expected = format!("(\\/) .---. (\\/)    oldonos {version}\n  \\_[ o o ]_/      AirPlay 2 for older Sonos speakers\n    / / \\ \\        x\n");
        assert_eq!(Display::plain().logo("x"), expected);
        assert!(Display { colours: true }.logo("x").contains("\x1b[1mo\x1b[0m"));
    }

    #[test]
    fn events_with_the_day_once() {
        let event = |kind, room: &str, ip: &str, text: &str| Event { at: 1e9, kind, room: room.into(), ip: ip.into(), text: text.into() };
        let (display, mut day) = (Display::plain(), String::new());
        let first = display.event(&event(Kind::Good, "Office", "192.0.2.1", "playing"), &mut day);
        let (date, line) = first.split_once('\n').unwrap();
        assert!(date.starts_with("2001-09-"));
        assert!(line.ends_with("  Office             ● playing  192.0.2.1"), "{line:?}");
        let song = display.event(&event(Kind::Song, "2 rooms", "", "A\nB"), &mut day);
        assert!(song.ends_with("  2 rooms            ♪ A B") && !song.contains('\n'), "{song:?}");
    }

    #[test]
    fn small_things() {
        assert_eq!([0, 999, 1000, 1234567].map(thousands), ["0", "999", "1,000", "1,234,567"]);
        assert_eq!((shorten("äbc", 3), shorten("äbcd", 3)), ("äbc".into(), "äb…".into()));
        assert_eq!(Display { colours: true }.debug("x ERROR: y"), "\x1b[91mx ERROR: y\x1b[0m");
    }
}
