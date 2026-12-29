//! One room: what AirPlay wants from it (Control) and the thread that does it (Worker).
//!
//! The worker does everything one after the other: opening and closing sessions, promotion, volume, metadata, watchdog. It
//! may be busy with a speaker for many seconds; what is wanted is therefore a state it looks at, not a queue of orders:
//!   - a stop counts only after 8 s (iPhones send start->stop->start)
//!   - a start while a session is open or opening changes nothing else
//!   - failures are retried with growing pauses for about two minutes (a speaker that restarts needs a while)
//!   - a retry does not share its helper with other rooms, if another one can be had
//!   - watchdog: the session is rebuilt when the receiver refused the promotion, has not polled our clock for 10 s, or
//!     asks for one and the same packet for 10 s; UPnP is no use here, a hanging speaker still reports PLAYING
//!   - a speaker that loses too much for 5 to 10 s gets nothing more, until its session is rebuilt after a pause
//!   - several rooms that are lost at once: the emergency brake (brake.rs)
//!   - a speaker that plays something else by then is left alone until AirPlay asks for it again
pub mod brake;
pub mod context;
pub mod features;
pub mod helper;
pub mod promotion;
pub mod radio;
pub mod refresh;
pub mod session;
pub mod volume;

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::report::events::Kind;
use crate::report::room::Report;
use crate::room::context::Context;
use crate::room::features::Features;
use crate::room::promotion::Promotion;
use crate::room::session::{Past, RoomParts, Session};
use crate::speakers::plan::Player;
use crate::time::lock;

const STOP_GRACE_S: f64 = 8.0;
const RETRY_DELAYS_S: [f64; 8] = [2.0, 3.0, 5.0, 10.0, 15.0, 30.0, 30.0, 30.0];
const CONGESTED_S: f64 = 15.0; // at least so long before a retry on a congested way: it stayed so for 16 to 37 s
const HEALTHY_S: f64 = 120.0; // a session that has run this long gets a fresh retry budget
const WATCHDOG_S: f64 = 10.0; // without a clock request from the speaker
const STATS_S: f64 = 60.0;
const TICK: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Idle,
    Opening,
    Open,
    /// AirPlay is gone, the speaker is not given back yet
    Closing,
}

struct Wish {
    playing: bool,
    /// playing ends at this time
    stop_at: Option<f64>,
    /// number of start requests, and the time of the last one
    starts: u64,
    asked_at: f64,
    shutdown: bool,
    capture_s: Option<f64>,
    phase: Phase,
}

pub struct Control {
    ctx: Arc<Context>,
    slug: String,
    uuid: String,
    /// the start hook of shairport-sync waits for this file
    ack: PathBuf,
    wish: Mutex<Wish>,
    changed: Condvar,
    pub report: Report,
}

impl Control {
    fn new(ctx: Arc<Context>, player: &Player) -> Self {
        let wish =
            Wish { playing: false, stop_at: None, starts: 0, asked_at: 0.0, shutdown: false, capture_s: None, phase: Phase::Idle };
        let (slug, uuid) = (player.slug.clone(), player.uuid.clone());
        let ack = ctx.data_dir.join("ack").join(&slug);
        let report = Report::new(ctx.events.clone(), &player.label());
        Control { ctx, slug, uuid, ack, wish: Mutex::new(wish), changed: Condvar::new(), report }
    }

    // ---- for the other threads ----

    pub fn start(&self) {
        let mut wish = lock(&self.wish);
        wish.stop_at = None;
        wish.starts += 1;
        wish.asked_at = self.ctx.now();
        if wish.playing && wish.phase == Phase::Open {
            log!("[{}] start: session already running", self.slug);
            self.acknowledge();
        } else if wish.playing && wish.phase == Phase::Opening {
            log!("[{}] start: open already in progress", self.slug);
        }
        wish.playing = true;
        self.ctx.registry.set_wanted(&self.uuid, true);
        self.changed.notify_all();
    }

    pub fn stop(&self) {
        let mut wish = lock(&self.wish);
        if wish.playing && wish.stop_at.is_none() {
            wish.stop_at = Some(self.ctx.now() + STOP_GRACE_S);
            log!("[{}] stop: grace period {STOP_GRACE_S:.0}s", self.slug);
            self.changed.notify_all();
        }
    }

    /// The room has left AirPlay by itself: no grace period.
    fn leave(&self) {
        lock(&self.wish).stop_at = Some(self.ctx.now());
    }

    pub fn capture(&self, seconds: f64) {
        lock(&self.wish).capture_s = Some(seconds);
    }

    /// A session is wanted, opening, open or closing: the room must not be removed.
    pub fn busy(&self) -> bool {
        let wish = lock(&self.wish);
        wish.playing || wish.phase != Phase::Idle
    }

    pub fn has_session(&self) -> bool {
        lock(&self.wish).phase == Phase::Open
    }

    /// Give the speakers back and end the thread.
    pub fn shut_down(&self) {
        lock(&self.wish).shutdown = true;
        self.changed.notify_all();
    }

    // ---- for the worker ----

    fn acknowledge(&self) {
        if let Err(e) = fs::write(&self.ack, "") {
            log!("[{}] {}: {e}", self.slug, self.ack.display());
        }
    }

    /// AirPlay no longer uses the speaker; other rooms may borrow it.
    fn end(&self, wish: &mut Wish) {
        (wish.playing, wish.stop_at) = (false, None);
        if wish.phase != Phase::Idle {
            wish.phase = Phase::Closing;
        }
        self.ctx.registry.set_wanted(&self.uuid, false);
        let _ = fs::remove_file(&self.ack);
    }

    /// Look at the wish; a stop whose time has come takes effect here.
    fn look<T>(&self, get: impl FnOnce(&mut Wish) -> T) -> T {
        let mut wish = lock(&self.wish);
        if wish.stop_at.is_some_and(|at| self.ctx.now() >= at) {
            self.end(&mut wish);
        }
        get(&mut wish)
    }

    /// While a session opens: is it still wanted?
    fn alive(&self) -> bool {
        self.look(|w| w.playing && !w.shutdown && w.phase == Phase::Opening)
    }

    /// The session is open, unless it is no longer wanted.
    fn opened(&self) -> bool {
        self.look(|w| {
            let wanted = w.playing && !w.shutdown && w.phase == Phase::Opening;
            if wanted {
                w.phase = Phase::Open;
                self.acknowledge();
            }
            wanted
        })
    }

    /// Everything was given back. -> false if AirPlay had ended it
    fn closed(&self) -> bool {
        self.look(|w| std::mem::replace(&mut w.phase, Phase::Idle) != Phase::Closing)
    }

    /// Somebody else uses the speaker: wait for the next start, unless it has come already.
    fn give_up(&self, starts: u64) {
        self.look(|w| {
            if w.starts == starts {
                self.end(w);
            }
        });
    }

    /// Until something is to do.
    fn wait(&self, starts: u64) {
        let wish = lock(&self.wish);
        if wish.shutdown || wish.starts != starts {
            return;
        }
        if wish.playing || wish.phase != Phase::Idle {
            drop(self.changed.wait_timeout(wish, TICK).unwrap_or_else(PoisonError::into_inner));
        } else {
            drop(self.changed.wait(wish).unwrap_or_else(PoisonError::into_inner));
        }
    }
}

pub struct Room {
    pub parts: Arc<RoomParts>,
    pub control: Arc<Control>,
    thread: JoinHandle<()>,
}

impl Room {
    pub fn start(ctx: Arc<Context>, parts: Arc<RoomParts>) -> std::io::Result<Self> {
        let mut worker = Worker::new(ctx, parts.clone());
        let control = worker.control.clone();
        let thread = std::thread::Builder::new().name("room".into()).spawn(move || worker.run())?;
        Ok(Room { parts, control, thread })
    }

    /// After shut_down(): the speakers are given back.
    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }
}

struct Worker {
    ctx: Arc<Context>,
    room: Arc<RoomParts>,
    control: Arc<Control>,
    features: Features,
    session: Option<Session>,
    /// during the retries: the last session that had the speaker
    past: Option<Past>,
    /// start requests seen so far
    starts: u64,
    retries: usize,
    /// when to open a session
    retry_at: Option<f64>,
    /// the current stream loss was reported, no retries are left
    given_up: bool,
    stats_at: f64,
}

impl Worker {
    fn new(ctx: Arc<Context>, room: Arc<RoomParts>) -> Self {
        let control = Arc::new(Control::new(ctx.clone(), &room.player));
        let features = Features::new(&room.player.slug);
        Worker {
            ctx,
            room,
            control,
            features,
            session: None,
            past: None,
            starts: 0,
            retries: 0,
            retry_at: None,
            given_up: false,
            stats_at: 0.0,
        }
    }

    fn run(&mut self) {
        loop {
            match catch_unwind(AssertUnwindSafe(|| self.step())) {
                Ok(true) => {}
                Ok(false) => return,
                Err(_) => self.recover(),
            }
            self.control.wait(self.starts);
        }
    }

    /// After a bug: give the speaker back and try again as after any other failure.
    fn recover(&mut self) {
        log!("[{}] ERROR: panic in the room, see above", self.room.player.slug);
        if catch_unwind(AssertUnwindSafe(|| self.close_session())).is_err() {
            log!("[{}] ERROR: the speaker could not be given back", self.room.player.slug);
        }
        if self.still_wanted() {
            self.retry_soon("panic", "internal error", 0.0);
        }
    }

    /// -> false after the shutdown
    fn step(&mut self) -> bool {
        let now = self.ctx.now();
        let (closing, shutdown) = self.control.look(|w| (w.phase == Phase::Closing, w.shutdown));
        if closing || shutdown {
            self.close_session();
            (self.past, self.retry_at) = (None, None);
            self.control.closed();
            self.control.report.stopped(now); // here, as the next start may have come meanwhile
        }
        if shutdown {
            return false;
        }
        let (playing, stopping, starts, capture) =
            self.control.look(|w| (w.playing, w.stop_at.is_some(), w.starts, w.capture_s.take()));
        if !playing {
            self.control.report.stopped(now);
            self.starts = starts;
            return true;
        }
        let resting = self.ctx.brake.resting(now);
        if self.new_start(starts) && self.session.is_none() {
            self.control.report.asked(self.control.look(|w| w.asked_at));
            self.retry_at = Some(if resting { self.ctx.brake.retry_at(now, now) } else { now });
            if resting {
                self.control.report.waiting(self.retry_at.unwrap_or(now));
                log!("[{}] start: waits until the network has rested", self.room.player.slug);
            }
        }
        if let Some(session) = &mut self.session {
            capture.inspect(|&seconds| session.capture(seconds));
            session.follow_sender(!stopping);
            session.tick(&self.features, now);
            if session.left {
                self.control.leave();
                return true;
            }
            if session.deaf && self.retry_at.is_none() {
                self.retry_at = Some(now);
            }
            if let Some(until) = session.kept_until() {
                self.control.look(|w| w.stop_at = w.stop_at.map(|at| at.max(until)));
            }
            if let Some(count) = session.counters() {
                self.control.report.count(count, now);
                self.control.report.formats(session.formats, now);
            }
            if now - self.stats_at >= STATS_S {
                self.stats_at = now;
                log!("[{}] {}", self.room.player.slug, session.stats());
            }
        }
        if stopping {
            self.retry_at = None;
        } else if let Some(at) = self.retry_at {
            if resting && self.session.is_some() {
                self.pause(); // it was lost before the others
            } else if resting && now >= at {
                self.retry_at = Some(self.ctx.brake.retry_at(now, now));
            } else if now >= at && !self.lent() && self.ctx.registry.may_start(&self.room.player.uuid, now, now - at) {
                self.retry_at = None;
                self.open();
                self.ctx.registry.started(&self.room.player.uuid);
            }
        } else if self.session.is_some() {
            self.watch();
        }
        true
    }

    /// Our speaker helps another room just now.
    fn lent(&self) -> bool {
        self.session.is_none() && self.ctx.registry.is_busy(&self.room.player.uuid)
    }

    /// AirPlay has asked again since: that renews the retries.
    fn new_start(&mut self, starts: u64) -> bool {
        let new = starts != self.starts;
        if new {
            self.starts = starts;
            (self.retries, self.retry_at, self.given_up) = (0, None, false);
        }
        new
    }

    /// Build a new session after a pause of at least `least_s`. `told`: the reason in the words for the user
    fn retry_soon(&mut self, why: &str, told: &'static str, least_s: f64) {
        let (slug, max) = (&self.room.player.slug, RETRY_DELAYS_S.len());
        let Some(&delay) = RETRY_DELAYS_S.get(self.retries) else {
            log!("[{slug}] {why} -> giving up");
            self.control.report.trouble(told, None, self.ctx.now());
            return;
        };
        self.retries += 1;
        let now = self.ctx.now();
        let at = self.ctx.brake.retry_at(now + delay.max(least_s), now);
        self.retry_at = Some(at);
        self.control.report.trouble(told, Some(at), now);
        log!("[{slug}] {why} -> retry {}/{max} in {:.0}s", self.retries, at - now);
    }

    /// The watchdog: does the speaker play our stream? If so, title and cover may be renewed.
    fn watch(&mut self) {
        let now = self.ctx.now(); // the step may have taken a while
        let Some(session) = &mut self.session else { return };
        let (mut network, mut overloaded) = (false, false);
        let (loss, told) = match &session.promotion {
            Promotion::Due(_) => return,
            Promotion::Refused => ("promotion failed".to_string(), "speaker refused the stream"),
            Promotion::Accepted(accepted) => {
                let silent = now - session.last_clock_request().max(accepted.at);
                overloaded = session.overloaded();
                network = overloaded || silent > WATCHDOG_S;
                if overloaded {
                    ("the way to the speaker is congested, stopped sending".to_string(), "connection congested")
                } else if silent > WATCHDOG_S {
                    (format!("receiver has not polled the clock for {silent:.0}s"), "speaker stopped answering")
                } else if session.receiver_hangs(now) {
                    ("receiver hangs (asks for the same packet over and over)".to_string(), "speaker hangs")
                } else {
                    if std::mem::take(&mut self.given_up) {
                        self.control.report.playing(session.ip, now); // it came back by itself
                    }
                    if now - accepted.at > HEALTHY_S {
                        self.retries = 0;
                    }
                    return session.refresh_metadata(&self.features, now);
                }
            }
        };
        if !self.given_up {
            let several = network && self.ctx.brake.lost(&self.room.player.uuid, now);
            if several {
                log!("[{}] emergency brake: several rooms are lost at once", self.room.player.slug);
                self.ctx.events.add(Kind::Bad, "", "", "several rooms lost at once, sending pauses so that the network can recover");
            }
            if !several && !overloaded {
                let window_s = self.ctx.config.get().blame_window_s;
                self.features.judge_loss(&session.used(), session.last_clock_request(), window_s, now);
            }
            self.retry_soon(&loss, told, if overloaded { CONGESTED_S } else { 0.0 });
            self.given_up = self.retry_at.is_none();
            overloaded |= several;
        }
        if overloaded {
            self.pause();
        }
    }

    /// Send nothing until the retry.
    fn pause(&mut self) {
        self.close_session();
        if !self.still_wanted() {
            self.retry_at = None;
        }
    }

    /// After everything was given back. If AirPlay has ended it meanwhile, that is reported here: the worker sleeps until the next start.
    fn still_wanted(&self) -> bool {
        let wanted = self.control.closed();
        if !wanted {
            self.control.report.stopped(self.ctx.now());
        }
        wanted
    }

    /// Set up a session, in place of the one that stopped playing if there is one.
    fn open(&mut self) {
        self.control.look(|w| if w.playing { w.phase = Phase::Opening });
        let key = self.session.as_ref().map(|session| session.key).unwrap_or_default();
        if self.retries == 0 {
            self.close_session(); // AirPlay asks for the speaker, whatever it plays
            self.past = None;
        } else if self.taken_over() {
            self.control.give_up(self.starts);
            self.control.report.taken();
            self.past = None;
            self.control.closed();
            return;
        }
        self.control.report.connecting();
        // kept in self from the beginning: recover() gives the speakers back after a panic in here, too
        let session = self.session.insert(Session::new(self.ctx.clone(), self.room.clone()));
        session.key = key;
        let control = self.control.clone();
        let own_helper = self.retries > 0; // sharing one may have been the reason
        let result = session.open(own_helper, &|| control.alive());
        let result = result.and_then(|()| if control.opened() { Ok(()) } else { Err("stopped meanwhile".into()) });
        let starts = self.control.look(|w| w.starts);
        match result {
            Ok(()) => {
                self.past = None;
                self.stats_at = self.ctx.now();
                let ip = self.session.as_ref().and_then(|session| session.ip);
                log!("[{}] sender: {:?}", self.room.player.slug, self.room.meta.sender());
                self.control.report.playing(ip, self.stats_at);
                self.new_start(starts);
            }
            Err(e) => {
                log!("[{}] open ERROR: {e}", self.room.player.slug);
                let closed = self.session.take().and_then(|session| session.close().past);
                self.past = closed.or(self.past.take());
                if self.still_wanted() {
                    self.new_start(starts);
                    self.retry_soon("open failed", "could not start", 0.0);
                }
            }
        }
    }

    /// Before a retry: has somebody else used the speaker since we had it?
    fn taken_over(&mut self) -> bool {
        if self.session.is_some() {
            return self.close_session(); // looks before it gives the speaker back
        }
        self.past.as_ref().is_some_and(|past| past.taken(&self.ctx))
    }

    /// -> true if the speaker plays something else by now
    fn close_session(&mut self) -> bool {
        let Some(session) = self.session.take() else { return false };
        log!("[{}] end: {}", self.room.player.slug, session.stats());
        let closed = session.close();
        self.past = closed.past;
        closed.taken
    }
}

#[cfg(test)]
pub mod tests;
