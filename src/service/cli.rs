//! The command line.
use std::io::{BufRead, BufReader, ErrorKind, IsTerminal, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::report::display::Display;
use crate::report::events::Event;
use crate::report::socket;
use crate::service::allocations::{ports_for, Allocations, UDP_PORT_RANGE};
use crate::service::config::Config;
use crate::service::login::{self, Login};
use crate::service::problem_report;
use crate::speakers::commands::{Network, Speakers};
use crate::speakers::directory::Directory;
use crate::speakers::discovery::{discover, local_ip_toward, Discovery};
use crate::speakers::native_airplay::Tracker;
use crate::speakers::topology::Member;
use crate::speakers::{mesh, soap, ssdp};

const HELP: &str = "
usage: oldonos OPTION

  --status    what every room does: song, connection, address
  --log       what happened: starts, songs, trouble
  --refresh   look for speakers now, not only every few minutes
  --network   how the speakers are connected: cable or through which other one
  --debug     the detailed log, live until Ctrl-C
  --report    versions, speakers, settings and the last problems, to send to somebody who helps; without names and addresses
  --login     name and password of the settings page in the browser: set them, or new ones
  --no-login  switch the settings page off
  --version   the version
  --help      this text
";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Status,
    Log,
    Refresh,
    Network,
    Debug,
    Report,
    Login,
    NoLogin,
    Version,
    Help,
    // for the system and for finding a fault, see docs/details.md
    Run,
    Discover,
    NowPlaying,
}

const ACTIONS: [(&str, Action); 15] = [
    ("status", Action::Status),
    ("log", Action::Log),
    ("refresh", Action::Refresh),
    ("network", Action::Network),
    ("debug", Action::Debug),
    ("report", Action::Report),
    ("login", Action::Login),
    ("no-login", Action::NoLogin),
    ("version", Action::Version),
    ("help", Action::Help),
    ("-v", Action::Version),
    ("-h", Action::Help),
    ("run", Action::Run),
    ("discover", Action::Discover),
    ("nowplaying", Action::NowPlaying),
];

/// With or without the dashes, in capitals or not. -> action and data directory
fn parse(mut args: impl Iterator<Item = String>, data: String) -> Result<(Action, PathBuf), String> {
    let (mut action, mut data) = (None, data);
    while let Some(arg) = args.next() {
        if arg == "--data" {
            data = args.next().ok_or("--data needs a directory")?;
        } else if let Some(dir) = arg.strip_prefix("--data=") {
            data = dir.into();
        } else {
            let word = arg.to_lowercase();
            let word = word.strip_prefix("--").unwrap_or(&word);
            let (_, found) = ACTIONS.iter().find(|(name, _)| *name == word).ok_or(format!("unknown option: {arg}"))?;
            if action.replace(*found).is_some() {
                return Err("only one option at a time".into());
            }
        }
    }
    Ok((action.ok_or("which option?")?, data.into()))
}

pub fn main(args: impl Iterator<Item = String>) -> i32 {
    let data = std::env::var("OLDONOS_DATA").unwrap_or_else(|_| "/var/lib/oldonos".into());
    let (action, data) = match parse(args, data) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("{e}\n{HELP}");
            return 2;
        }
    };
    let display = Display::for_stdout();
    let result = match action {
        Action::Run => return crate::service::supervisor::run(&data),
        Action::Version => show(&format!("{}\n", env!("CARGO_PKG_VERSION"))),
        Action::Help => show(&(display.logo("") + HELP)),
        Action::Status => show_status(&data, "status", &display),
        Action::Refresh => {
            eprintln!("looking for speakers, this takes some seconds ...");
            show_status(&data, "refresh", &display)
        }
        Action::Network => {
            eprintln!("asking the speakers, this takes some seconds ...");
            show_network(&data, &display)
        }
        Action::Log => show_log(&data, &display),
        Action::Debug => show_debug(&data, &display),
        Action::Report => {
            eprintln!("asking the speakers, this takes some seconds ...");
            show(&problem_report::create(&data))
        }
        Action::Login => set_login(&data).and_then(|text| show(&text)),
        Action::NoLogin => remove_login(&data).and_then(|text| show(&text)),
        Action::Discover => show_discovery(&data).and_then(|text| show(&(text + "\n"))),
        Action::NowPlaying => now_playing(&data).and_then(|text| show(&(text + "\n"))),
    };
    match result {
        Ok(()) => 0,
        Err(e) if e == READER_GONE => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// `oldonos --log | head` ends reading early; that is no error.
const READER_GONE: &str = "nobody reads any more";

fn show(text: &str) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes()).and_then(|()| out.flush()).map_err(|e| match e.kind() {
        ErrorKind::BrokenPipe => READER_GONE.into(),
        _ => e.to_string(),
    })
}

/// The answer of the service, line by line
fn ask(data: &Path, question: &str) -> Result<impl Iterator<Item = String>, String> {
    let stream = socket::ask(data, question).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => "oldonos is not running".to_string(),
        ErrorKind::PermissionDenied => "only for the administrator, try it with sudo".into(),
        _ => format!("no connection to the service: {e}"),
    })?;
    Ok(BufReader::new(stream).split(b'\n').map_while(Result::ok).map(|line| String::from_utf8_lossy(&line).into_owned()))
}

fn show_status(data: &Path, question: &str, display: &Display) -> Result<(), String> {
    let answer = ask(data, question)?.next().unwrap_or_default();
    let status: Value = serde_json::from_str(&answer).map_err(|_| "no answer from the service")?;
    match status["error"].as_str() {
        Some(e) => Err(e.into()),
        None => show(&display.status(&status)),
    }
}

fn show_log(data: &Path, display: &Display) -> Result<(), String> {
    let mut day = String::new();
    ask(data, "log")?.filter_map(|line| Event::from_line(&line)).try_for_each(|e| show(&(display.event(&e, &mut day) + "\n")))
}

fn show_debug(data: &Path, display: &Display) -> Result<(), String> {
    ask(data, "debug")?.try_for_each(|line| show(&(display.debug(&line) + "\n")))
}

/// Asks the speakers itself, also without the service.
fn show_network(data: &Path, display: &Display) -> Result<(), String> {
    let config = Config::load(&data.join("config.json")).map_err(|e| format!("invalid configuration: {e}"))?;
    let mut ips = Directory::new(&data.join("state/speakers.json")).known_ips();
    ips.extend(&config.seed_ips);
    let speakers: &dyn Speakers = &Network;
    let (topology, _) = speakers.topology_from_any(&ips, soap::TIMEOUT).or_else(|_| {
        let found = ssdp::search(config.local_ip, Duration::from_millis(2500)).map_err(|e| format!("search failed: {e}"))?;
        speakers.topology_from_any(&found.into_iter().collect::<Vec<_>>(), soap::TIMEOUT)
    })?;
    show(&display.network(&mesh::look(&topology)))
}

fn show_discovery(data: &Path) -> Result<String, String> {
    let config = Config::load(&data.join("config.json")).map_err(|e| format!("invalid configuration: {e}"))?;
    let known = Directory::new(&data.join("state/speakers.json")).known_ips();
    let found = discover(&config, &known, &mut Tracker::default()).map_err(|e| format!("discovery failed: {e}"))?;
    // computed from the saved state, not written
    let mut allocations = Allocations::new(&data.join("state/allocations.json"), config.max_rooms);
    Ok(describe(&config, &found, &mut allocations))
}

/// One line of the user; `hidden`: a password, not shown on a terminal
fn read_line(prompt: &str, hidden: bool) -> Result<String, String> {
    let terminal = std::io::stdin().is_terminal();
    if terminal {
        eprint!("{prompt}");
    }
    // SAFETY: plain C structures, and the file descriptor of the standard input is open
    let shown = (terminal && hidden).then(|| unsafe {
        let mut settings: libc::termios = std::mem::zeroed();
        libc::tcgetattr(0, &mut settings);
        let mut quiet = settings;
        quiet.c_lflag &= !libc::ECHO;
        libc::tcsetattr(0, libc::TCSAFLUSH, &quiet);
        settings
    });
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if let Some(settings) = shown {
        // SAFETY: as above
        unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, &settings) };
        eprintln!();
    }
    read.map_err(|e| e.to_string())?;
    Ok(line.trim_end_matches(['\n', '\r']).into())
}

/// Asks on a terminal; else the name is the first line and the password the second.
fn set_login(data: &Path) -> Result<String, String> {
    let config = Config::load(&data.join("config.json")).map_err(|e| format!("invalid configuration: {e}"))?;
    if config.http_port == 0 {
        return Err("the web server is off: \"http_port\" is 0 in config.json".into());
    }
    let user = read_line("Name for the settings page [admin]: ", false)?.trim().to_string();
    let password = read_line("Password, at least 8 characters: ", true)?;
    if std::io::stdin().is_terminal() && read_line("The same again: ", true)? != password {
        return Err("the two passwords are not the same, nothing was changed".into());
    }
    let new = Login::new(if user.is_empty() { "admin" } else { &user }, &password)?;
    new.save(data).map_err(|e| match e.kind() {
        ErrorKind::PermissionDenied => "only for the administrator, try it with sudo".into(),
        _ => format!("cannot be saved: {e}"),
    })?;
    let ip = config.local_ip.or_else(|| local_ip_toward(Ipv4Addr::new(192, 0, 2, 1)).ok()).unwrap_or(Ipv4Addr::LOCALHOST);
    Ok(format!("Saved. The settings page: http://{ip}:{}/settings\n", config.http_port))
}

fn remove_login(data: &Path) -> Result<String, String> {
    match std::fs::remove_file(login::path(data)) {
        Ok(()) => Ok("The settings page is off.\n".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok("The settings page was off already.\n".into()),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Err("only for the administrator, try it with sudo".into()),
        Err(e) => Err(e.to_string()),
    }
}

fn now_playing(data: &Path) -> Result<String, String> {
    let config = Config::load(&data.join("config.json")).map_err(|e| format!("invalid configuration: {e}"))?;
    let port = u16::try_from(config.http_port).unwrap_or(0);
    // without a configured address that of the default route
    let ip = config.local_ip.or_else(|| local_ip_toward(Ipv4Addr::new(192, 0, 2, 1)).ok()).unwrap_or(Ipv4Addr::LOCALHOST);
    let answer = soap::http_get((ip, port).into(), "/nowplaying.json", soap::TIMEOUT)?;
    Ok(answer.trim_end().into())
}

fn ip_text(m: &Member) -> String {
    m.ip.map_or("-".into(), |ip| ip.to_string())
}

fn describe(config: &Config, found: &Discovery, allocations: &mut Allocations) -> String {
    let Discovery { plan, topology, local_ip, native_unknown } = found;
    let mut out = vec![format!("local IP: {local_ip}")];
    out.push(format!("native AirPlay detection: {}", native_unknown.as_deref().unwrap_or("ok (mDNS)")));

    out.push(format!("\nSpeakers:\n  {:<16} {:<16} {:<16} {:<25} flags", "zone", "model", "ip", "uuid"));
    let mut members: Vec<&Member> = topology.members().collect();
    members.sort_by_key(|m| (m.zone_name.to_lowercase(), m.invisible, &m.uuid));
    for m in members {
        let flags = [
            (m.invisible, "invisible"),
            (m.satellite, "satellite"),
            (m.is_zone_bridge, "zone-bridge"),
            (m.has_audio_in(), "AudioIn"),
            (m.airplay_enabled, "AirPlayEnabled"),
        ];
        let flags: Vec<&str> = flags.into_iter().filter_map(|(on, name)| on.then_some(name)).collect();
        let model = if m.model().is_empty() { "?" } else { m.model() };
        let line = format!("  {:<16} {model:<16} {:<16} {:<25} {}", m.zone_name, ip_text(m), m.uuid, flags.join(" "));
        out.push(line.trim_end().into());
    }

    out.push("\nPlayers (one shairport-sync instance each):".into());
    let indices = allocations.assign(plan.players.iter().map(|p| p.slug.as_str()));
    for p in &plan.players {
        let ports = match indices.get(&p.slug).map(|&index| ports_for(index, config.base_port)) {
            Some(x) => {
                let udp_end = x.udp_port_base + UDP_PORT_RANGE - 1;
                let id = x.airplay_device_id_offset;
                format!("port {}, udp {}-{udp_end}, id offset {id}", x.port, x.udp_port_base)
            }
            None => "NO SLOT (max_rooms reached)".into(),
        };
        let ip = p.ip.map_or("-".into(), |ip| ip.to_string());
        out.push(format!("  {:<16} \"{}\" -> {} {ip}; {ports}", p.slug, p.airplay_name, p.zone_name));
    }

    out.push("\nHelper candidates (in order of preference):".into());
    for (i, m) in plan.helpers.iter().filter_map(|uuid| topology.member(uuid)).enumerate() {
        let role = if plan.players.iter().any(|p| p.uuid == m.uuid) { "player" } else { "non-player" };
        out.push(format!("  {}. {:<16} {:<16} {role}", i + 1, m.zone_name, ip_text(m)));
    }

    out.push("\nSkipped:".into());
    for (m, why) in plan.skipped.iter().filter_map(|(uuid, why)| Some((topology.member(uuid)?, why))) {
        out.push(format!("  {:<16} {:<16} {:<25} {why}", m.zone_name, ip_text(m), m.uuid));
    }
    if native_unknown.is_some() {
        out.push("\nNOTE: speakers with AirPlay of their own are not left out here; a running service keeps its players.".into());
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<(Action, PathBuf), String> {
        parse(args.iter().map(|a| a.to_string()), "/default".into())
    }

    #[test]
    fn options() {
        for (arg, action) in [("--status", Action::Status), ("--Status", Action::Status), ("LOG", Action::Log), ("-h", Action::Help),
            ("--refresh", Action::Refresh), ("--network", Action::Network), ("run", Action::Run), ("--run", Action::Run), ("discover", Action::Discover)] {
            assert_eq!(parsed(&[arg]), Ok((action, "/default".into())), "{arg}");
        }
        assert_eq!(parsed(&["--data", "/Some/Dir", "run"]), Ok((Action::Run, "/Some/Dir".into())));
        assert_eq!(parsed(&["run", "--data=/x"]), Ok((Action::Run, "/x".into())));
        for wrong in [&["--data"][..], &["--foo"], &["--log", "--status"], &[]] {
            assert!(parsed(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn without_a_service() {
        let dir = crate::util::TempDir::new();
        let display = Display::plain();
        assert_eq!(show_status(&dir.0, "status", &display), Err("oldonos is not running".into()));
        assert_eq!(show_log(&dir.0, &display), Err("oldonos is not running".into()));
    }
}
