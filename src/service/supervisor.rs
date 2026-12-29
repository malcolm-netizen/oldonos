//! The service: starts nqptp, the servers and the rooms, keeps them running and ends them in the right order.
//!
//! Exit codes: 0 after SIGTERM/SIGINT, 1 if nqptp ended or after a bug (systemd starts it again), 2 on invalid settings.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::NetworkAudio;
use crate::audio::realtime;
use crate::audio::retransmit::{self, RetransmitServer, Senders};
use crate::report::display::Display;
use crate::report::events::{Events, Kind};
use crate::report::socket::{self, Ask};
use crate::room::brake::Brake;
use crate::audio::encoder::Format;
use crate::audio::fdk;
use crate::room::radio::Radio;
use crate::room::context::Context;
use crate::room::refresh::RefreshGate;
use crate::service::child::{Child, KILL_AFTER_S};
use crate::service::config::{Config, LiveConfig};
use crate::service::players::Players;
use crate::service::shairport;
use crate::service::login;
use crate::service::settings_page::SettingsPage;
use crate::speakers::commands::Network;
use crate::speakers::directory::Directory;
use crate::speakers::discovery::{discover, Discovery};
use crate::speakers::native_airplay::Tracker;
use crate::speakers::registry::Registry;
use crate::speakers::snapshot::Snapshots;
use crate::time::{SystemTime, Time};
use crate::track::http_server;

const DATA_SUBDIRS: [&str; 10] = ["pipes", "frames", "meta", "volume", "req", "ack", "cap", "snap", "state", "state/shairport"];
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(22);
const SEARCH_RETRY: Duration = Duration::from_secs(30); // after one that found nothing
const TICK: Duration = Duration::from_millis(100);

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    SHUTDOWN.store(true, Relaxed);
}

/// -> false if the service is to end meanwhile
fn pause(duration: Duration) -> bool {
    let end = Instant::now() + duration;
    while !SHUTDOWN.load(Relaxed) && Instant::now() < end {
        thread::sleep(TICK);
    }
    !SHUTDOWN.load(Relaxed)
}

/// The result of a search, and whether somebody asked for it.
struct Found {
    asked_for: bool,
    result: Option<Discovery>,
}

/// Repeated searches; what is worth a warning is only logged when it changes.
struct Search {
    tracker: Tracker,
    warning: Option<String>,
}

impl Search {
    fn run(&mut self, config: &Config, directory: &Directory) -> Option<Discovery> {
        let found = catch_unwind(AssertUnwindSafe(|| discover(config, &directory.known_ips(), &mut self.tracker)));
        match found.unwrap_or_else(|_| Err("panic, see above".into())) {
            Ok(found) => {
                if found.native_unknown != self.warning {
                    match &found.native_unknown {
                        Some(warning) => log!("discovery: WARNING {warning} (logged once until it changes)"),
                        None => log!("discovery: speakers with AirPlay are recognised again"),
                    }
                    self.warning.clone_from(&found.native_unknown);
                }
                Some(found)
            }
            Err(e) => {
                log!("discovery: failed ({e}), retrying in {}s", SEARCH_RETRY.as_secs());
                None
            }
        }
    }

    /// Every few minutes, or at once when `now` says so.
    fn run_forever(mut self, ctx: &Context, now: &Receiver<()>, results: &Sender<Found>) {
        let interval = || Duration::from_secs(ctx.config.get().discovery_interval_s as u64);
        let mut wait = interval();
        loop {
            let asked_for = match now.recv_timeout(wait) {
                Ok(()) => true,
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            while now.try_recv().is_ok() {} // one search answers them all
            let config = Config { local_ip: Some(ctx.local_ip), ..(*ctx.config.get()).clone() };
            let result = self.run(&config, &ctx.directory);
            wait = if result.is_some() { interval() } else { SEARCH_RETRY };
            if results.send(Found { asked_for, result }).is_err() {
                return;
            }
        }
    }
}

pub fn run(data_dir: &Path) -> i32 {
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only sets an atomic flag.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
    for name in DATA_SUBDIRS {
        if let Err(e) = std::fs::create_dir_all(data_dir.join(name)) {
            log!("ERROR: {}: {e}", data_dir.join(name).display());
            return 1;
        }
    }
    let config = match LiveConfig::new(&data_dir.join("config.json")) {
        Ok(config) => Arc::new(config),
        Err(e) => {
            log!("ERROR: invalid configuration: {e}");
            return 2;
        }
    };
    if socket::answers(data_dir) {
        log!("ERROR: the service is running already; two at the same time disturb each other");
        return 2;
    }
    log!("oldonos {} starting, data dir {}", env!("CARGO_PKG_VERSION"), data_dir.display());
    // loads it now, before any audio
    match fdk::available() {
        true => log!("AAC encoder: found"),
        false if config.get().format == Some(Format::Aac) => log!("WARNING: \"format\": \"aac\" needs libfdk-aac.so.2, which is not installed; ALAC is sent instead"),
        false => log!("AAC encoder: libfdk-aac.so.2 is not installed; AAC of the sender is passed on, everything else is sent as ALAC"),
    }
    let events = Arc::new(Events::new(data_dir, Arc::new(SystemTime)));
    let (ask, asked) = channel();
    if let Err(e) = socket::start(data_dir, ask, events.clone()) {
        log!("ERROR: the commands --status, --log, --debug and --refresh do not work: {e}");
    }
    let directory = Directory::new(&data_dir.join("state/speakers.json"));
    let mut search = Search { tracker: Tracker::default(), warning: None };
    let mut told = false;
    let first = loop {
        config.reload_if_changed();
        if let Some(found) = search.run(&config.get(), &directory) {
            break found;
        }
        if !std::mem::replace(&mut told, true) {
            events.add(Kind::Bad, "", "", "no speakers found, still looking for them");
        }
        if !pause(SEARCH_RETRY) {
            return 0;
        }
    };
    directory.update(&first.topology);
    let players: Vec<&str> = first.plan.players.iter().map(|p| p.slug.as_str()).collect();
    let helpers: Vec<String> = first.plan.helpers.iter().map(|uuid| directory.name(uuid)).collect();
    log!("local IP {}; players: {}; helper order: {}", first.local_ip, players.join(", "), helpers.join(", "));
    Service::new(data_dir.into(), config, directory, first.local_ip, events, asked).run(first, search)
}

struct Service {
    ctx: Arc<Context>,
    senders: Senders,
    players: Players,
    nqptp: Child,
    /// questions of the commands
    asked: Receiver<Ask>,
}

impl Service {
    fn new(
        data_dir: PathBuf,
        config: Arc<LiveConfig>,
        directory: Directory,
        local_ip: std::net::Ipv4Addr,
        events: Arc<Events>,
        asked: Receiver<Ask>,
    ) -> Self {
        let time: Arc<dyn Time> = Arc::new(SystemTime);
        let senders = Senders::default();
        let audio = NetworkAudio {
            local_ip,
            config: config.clone(),
            time: time.clone(),
            capture_dir: data_dir.join("cap"),
            senders: senders.clone(),
        };
        let ctx = Arc::new(Context {
            snapshots: Snapshots::new(&data_dir),
            data_dir,
            config,
            speakers: Arc::new(Network),
            audio: Box::new(audio),
            refresh_gate: RefreshGate::new(time.clone()),
            brake: Brake::default(),
            radio: Radio::new(fdk::available()),
            events,
            time,
            local_ip,
            http_port: AtomicU16::new(0),
            directory,
            registry: Arc::new(Registry::default()),
        });
        let shared = ctx.clone();
        let launcher = move |player: &_, index| {
            shairport::instance(player, index, &shared.data_dir, &shared.config.at_start)
        };
        let players = Players::new(ctx.clone(), Box::new(launcher));
        Service { ctx, senders, players, nqptp: Child::new("nqptp", Command::new("nqptp")), asked }
    }

    fn run(mut self, first: Discovery, search: Search) -> i32 {
        // whatever happens, the speakers are given back
        let result = catch_unwind(AssertUnwindSafe(|| self.serve(first, search)));
        SHUTDOWN.store(true, Relaxed);
        self.shut_down();
        result.unwrap_or(1)
    }

    fn serve(&mut self, first: Discovery, search: Search) -> i32 {
        self.ctx.snapshots.restore_leftovers(&*self.ctx.speakers, &self.ctx.directory);
        self.nqptp.start();
        if !pause(Duration::from_secs(1)) {
            return 0;
        }
        if !self.nqptp.alive() {
            log!("ERROR: nqptp does not run (UDP 319/320 in use by another PTP daemon?)");
            return 1;
        }
        self.start_servers();
        let first_of_all = thread::spawn(realtime::prioritize_audio_thread).join().unwrap_or(false);
        let kept = realtime::keep_in_memory();
        let yes = |on: bool| if on { "yes" } else { "no" };
        log!("audio goes first: {}; memory is never swapped out: {}", yes(first_of_all), yes(kept));
        self.players.apply(first, false);
        let (search_now, requests) = channel();
        let (results, found) = channel();
        let ctx = self.ctx.clone();
        thread::spawn(move || search.run_forever(&ctx, &requests, &results));
        self.main_loop(&search_now, &found)
    }

    /// The music plays without them, too, but without retransmissions and covers.
    fn start_servers(&self) {
        let ip = self.ctx.local_ip;
        match RetransmitServer::new(self.senders.clone()).start(&ip.to_string(), retransmit::PORT) {
            Ok(_) => log!("rtx: answering retransmission requests"),
            Err(e) => log!("ERROR: rtx: cannot listen: {e}"),
        }
        let port = u16::try_from(self.ctx.config.at_start.http_port).unwrap_or(0);
        if port == 0 {
            return;
        }
        let page = Arc::new(SettingsPage::new(self.ctx.data_dir.clone(), self.players.zones.clone()));
        match http_server::start(ip, port, self.players.rooms.clone(), page) {
            Ok(port) => {
                self.ctx.http_port.store(port, Relaxed);
                log!("http: now-playing server on http://{ip}:{port}/nowplaying.json");
                let on = login::path(&self.ctx.data_dir).exists();
                log!("web interface: {}", if on { format!("http://{ip}:{port}/settings") } else { "disabled, see oldonos --login".into() });
            }
            Err(e) => log!("ERROR: http: cannot listen: {e}"),
        }
    }

    /// -> exit code
    fn main_loop(&mut self, search_now: &Sender<()>, found: &Receiver<Found>) -> i32 {
        let (mut last_second, mut greeted, mut waiting) = (Instant::now(), false, Vec::new());
        while pause(TICK) {
            self.players.serve_hooks();
            if let Ok(Found { asked_for, result }) = found.try_recv() {
                let failed = result.is_none();
                if let Some(result) = result {
                    self.players.apply(result, asked_for);
                }
                if asked_for {
                    let status = if failed { socket::error("the search found no speakers") } else { self.players.status() };
                    waiting.drain(..).for_each(|reply: Sender<_>| drop(reply.send(status.clone())));
                }
            }
            while let Ok(ask) = self.asked.try_recv() {
                match ask {
                    Ask::Status(reply) => drop(reply.send(self.players.status())),
                    Ask::Refresh(reply) => {
                        log!("discovery: asked for");
                        waiting.push(reply);
                        let _ = search_now.send(());
                    }
                }
            }
            if last_second.elapsed() < Duration::from_secs(1) {
                continue;
            }
            last_second = Instant::now();
            if !self.nqptp.alive() {
                log!("ERROR: nqptp ended ({}) -> shutting down for a restart", self.nqptp.how_it_ended());
                return 1;
            }
            let old = self.ctx.config.get();
            if self.ctx.config.reload_if_changed() && old.changes_rooms(&self.ctx.config.get()) {
                let _ = search_now.send(());
            }
            self.players.every_second();
            if !std::mem::replace(&mut greeted, true) {
                self.greet();
            }
        }
        0
    }

    /// The start picture: logo and all rooms
    fn greet(&mut self) {
        let status = self.players.status();
        let count = status["rooms"].as_array().map_or(0, Vec::len);
        let players = format!("{count} {}", if count == 1 { "player" } else { "players" });
        let display = Display::plain();
        let text = display.logo(&players) + "\n" + &display.status(&status);
        text.lines().for_each(crate::log::raw);
        self.ctx.events.add(Kind::Info, "", "", &format!("oldonos {} started, {players}", env!("CARGO_PKG_VERSION")));
    }

    fn shut_down(&mut self) {
        log!("stopping: closing all sessions first (restores the speakers)");
        let end = Instant::now() + SHUTDOWN_DEADLINE;
        while !self.players.close_sessions() {
            if Instant::now() >= end {
                log!("WARNING: not all sessions closed in time; snapshots stay in snap/ for the next start");
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.ctx.events.add(Kind::Info, "", "", "oldonos ended");
        self.players.terminate();
        self.nqptp.terminate();
        let end = Instant::now() + Duration::from_secs_f64(KILL_AFTER_S + 1.0);
        while !(self.players.reap() & self.nqptp.reap()) && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        log!("stopped");
    }
}
