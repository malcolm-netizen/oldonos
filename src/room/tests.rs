//! Rooms with complete sessions against the simulated household: the exact order of the commands, what is left behind, and
//! whose the speaker is when something fails. Time only passes when a test says so.
use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
use std::time::Instant;

use super::*;
use crate::audio::encoder::Format;
use crate::audio::{Audio, AudioSource, Target};
use crate::log;
use crate::report::events::Events;
use crate::report::room::Counters;
use crate::room::brake::Brake;
use crate::room::features::Feature::{HelperSource, Refresh};
use crate::room::radio::Radio;
use crate::room::refresh::RefreshGate;
use crate::room::volume::tests::{event, transport};
use crate::room::volume::Knob;
use crate::service::config::{Config, LiveConfig};
use crate::speakers::directory::Directory;
use crate::speakers::household::*;
use crate::speakers::plan::Player;
use crate::speakers::registry::{Found, Registry};
use crate::speakers::snapshot::Snapshots;
use crate::speakers::topology::{parse_zone_group_state, Description};
use crate::time::tests::FakeTime;
use crate::track::nowplaying::NowPlaying;
use crate::track::nowplaying::tests::{next_track, play_track, send};
use crate::util::TempDir;

/// Stands in for sender and clock.
#[derive(Default)]
struct FakeAudio {
    last_request: f64,
    hangs: bool,
    overloaded: bool,
    refused: bool,
    no_sound: bool,
    underruns: u64,
    bonded: Vec<std::net::Ipv4Addr>,
    /// by room
    formats: BTreeMap<String, Format>,
    /// opened and not closed yet
    open: i32,
    started: i32,
}

struct FakeSource(Arc<Mutex<FakeAudio>>);
struct FakeStream(Arc<Mutex<FakeAudio>>, String);

impl AudioSource for FakeSource {
    fn open(&self, target: Target) -> io::Result<Box<dyn Audio>> {
        let mut audio = lock(&self.0);
        audio.bonded = target.bonded;
        audio.open += 1;
        Ok(Box::new(FakeStream(self.0.clone(), target.slug.into())))
    }
}

impl Audio for FakeStream {
    fn clock_port(&self) -> u16 {
        40000
    }
    fn set_format(&self, format: Format, pass: bool) {
        assert_eq!(pass, format != Format::Pcm); // the tests set nothing else
        lock(&self.0).formats.insert(self.1.clone(), format);
    }
    fn passes(&self) -> bool {
        false
    }
    fn start(&self) -> io::Result<()> {
        lock(&self.0).started += 1;
        Ok(())
    }
    fn clock_requests(&self) -> u64 {
        3
    }
    fn last_clock_request(&self) -> f64 {
        lock(&self.0).last_request
    }
    fn glitches(&self) -> (u64, u64) {
        (lock(&self.0).underruns, 0)
    }
    fn receiver_hangs(&self, _: f64) -> bool {
        lock(&self.0).hangs
    }
    fn overloaded(&self) -> bool {
        lock(&self.0).overloaded
    }
    fn refused(&self) -> bool {
        lock(&self.0).refused
    }
    fn capture(&self, _: f64) {}
    fn counters(&self) -> Counters {
        Counters { no_sound: lock(&self.0).no_sound, ..Counters::default() }
    }
    fn stats(&self, _: f64) -> String {
        "fake".into()
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        lock(&self.0).open -= 1;
    }
}

struct Bench {
    dir: TempDir,
    home: Arc<Household>,
    time: Arc<FakeTime>,
    audio: Arc<Mutex<FakeAudio>>,
    ctx: Arc<Context>,
    meta: Arc<NowPlaying>,
    control: Arc<Control>,
    w: Worker,
}

fn bench() -> Bench {
    bench_with(|_| {})
}

fn bench_with(settings: impl FnOnce(&mut Config)) -> Bench {
    let dir = TempDir::new();
    fs::create_dir(dir.0.join("ack")).unwrap();
    let mut config = Config { volume_max: 60, helper_timeout_s: 0.0, ..Config::default() };
    settings(&mut config);
    let (home, time) = (Arc::new(Household::new()), Arc::new(FakeTime::at(1000.0)));
    let audio = Arc::new(Mutex::new(FakeAudio::default()));
    let directory = Directory::new(&dir.0.join("speakers.json"));
    let line_in = format!(
        "<ZoneGroups><ZoneGroup><ZoneGroupMember UUID=\"{KITCHEN}\" ZoneName=\"kitchen\" \
         Location=\"http://{KITCHEN_IP}:1400/x\"/></ZoneGroup></ZoneGroups>"
    );
    let mut topo = parse_zone_group_state(&line_in).unwrap();
    topo.members_mut().for_each(|m| m.description = Some(Description { model: "M".into(), has_audio_in: true, ..Description::default() }));
    directory.update(&topo);
    let registry = Arc::new(Registry::default());
    registry.set_order(vec![KITCHEN.into()]);
    registry.set_room(KITCHEN, true);
    let ctx = Arc::new(Context {
        data_dir: dir.0.clone(),
        config: Arc::new(LiveConfig::fixed(config)),
        speakers: home.clone(),
        audio: Box::new(FakeSource(audio.clone())),
        time: time.clone(),
        local_ip: std::net::Ipv4Addr::new(192, 168, 1, 10),
        http_port: AtomicU16::new(7099),
        directory,
        registry,
        snapshots: Snapshots::new(&dir.0),
        refresh_gate: RefreshGate::new(time.clone()),
        brake: Brake::default(),
        radio: Radio::new(true),
        events: Arc::new(Events::new(&dir.0, time.clone())),
    });
    let player = Player {
        slug: "office".into(),
        uuid: OFFICE.into(),
        zone_name: "Office".into(),
        airplay_name: "Office Sonos".into(),
        with_sub: false,
        ip: Some(OFFICE_IP),
        model: String::new(),
    };
    let meta = Arc::new(NowPlaying::new(time.clone()));
    let parts = Arc::new(RoomParts { player, ring: Arc::default(), frames: Arc::default(), knob: Knob::default(), meta: meta.clone() });
    let w = Worker::new(ctx.clone(), parts);
    Bench { control: w.control.clone(), dir, home, time, audio, ctx, meta, w }
}

/// For the tests of other modules
pub fn context() -> (TempDir, Arc<Context>, Arc<FakeTime>) {
    let Bench { dir, ctx, time, .. } = bench();
    (dir, ctx, time)
}

fn join() -> Vec<String> {
    vec![
        "kitchen SetMute 1".into(),
        "office SetMute 1".into(),
        format!("office SetAVTransportURI x-rincon:{KITCHEN}"),
        format!("office ChangeTransportSettings 234.142.199.198:7020,192.168.1.10:7000:7010:40000,{KITCHEN}"),
    ]
}

fn promotion(source: &str) -> String {
    format!("office BecomeGroupCoordinator 234.142.199.198:7020,192.168.1.10:7000:7010:40000,{source}")
}

fn remove_kitchen() -> Vec<String> {
    vec![format!("kitchen RemoveMember {OFFICE}")]
}

fn give_back_office() -> Vec<String> {
    Household::give_back("office", OFFICE)
}

fn give_back_kitchen() -> Vec<String> {
    Household::give_back("kitchen", KITCHEN)
}

fn strings(calls: &[&str]) -> Vec<String> {
    calls.iter().map(|c| c.to_string()).collect()
}

impl Bench {
    fn start(&mut self) {
        self.control.start();
        self.w.step();
    }

    /// Time passes; the speaker asks for the time (or not).
    fn wait(&mut self, seconds: f64, asks: bool) {
        for _ in 0..(seconds * 2.0) as i64 {
            self.time.advance(0.5);
            if asks {
                lock(&self.audio).last_request = self.ctx.now();
            }
            self.w.step();
        }
    }
    fn play(&mut self, seconds: f64) {
        self.wait(seconds, true);
    }

    /// Start and wait for the promotion.
    fn playing(&mut self) {
        self.start();
        self.play(4.0);
        assert!(self.promoted());
        self.home.calls();
    }

    fn promoted(&self) -> bool {
        self.w.session.as_ref().is_some_and(|s| matches!(s.promotion, Promotion::Accepted(_)))
    }
    fn sessions(&self) -> i32 {
        lock(&self.audio).started
    }
    fn acknowledged(&self) -> bool {
        self.dir.0.join("ack/office").exists()
    }
    fn snapshots(&self) -> Vec<String> {
        let files = fs::read_dir(self.dir.0.join("snap")).into_iter().flatten().flatten();
        let mut names: Vec<String> = files.map(|f| f.file_name().to_string_lossy().replace(".json", "")).collect();
        names.sort();
        names
    }
    /// No speaker is in our hands.
    fn assert_all_given_back(&self) {
        let busy = [OFFICE, KITCHEN].iter().any(|u| self.ctx.registry.is_busy(u));
        assert!(!busy && self.snapshots().is_empty() && lock(&self.audio).open == 0);
    }
    /// How many commands the speakers got. Listening to their events is renewed every 5 minutes.
    fn calls_but_subscribe(&self) -> usize {
        self.home.calls().iter().filter(|c| !c.contains(" SUBSCRIBE ")).count()
    }
    fn assert_left_alone(&self) {
        assert_eq!(self.home.calls(), Vec::<String>::new());
        assert!(!self.control.busy());
        self.assert_all_given_back();
    }
    fn end(&mut self) {
        self.control.stop();
        self.play(STOP_GRACE_S);
        assert!(!self.control.busy());
    }
}

// ---- the commands of a session ----

#[test]
fn complete_session() {
    let mut b = bench();
    b.start();
    let first = [strings(&["office Stop"]), join(), strings(&["office SetMute 0", "office SetVolume 25"])];
    assert_eq!(b.home.calls(), first.concat());
    assert!(b.acknowledged());
    b.play(4.0);
    let listens = strings(&["office SUBSCRIBE RenderingControl new", "office SUBSCRIBE AVTransport new"]);
    assert_eq!(b.home.calls(), [vec![promotion(KITCHEN)], give_back_kitchen(), listens].concat());
    assert!(b.promoted());
    assert_eq!(b.snapshots(), [OFFICE]); // survives a crash of the bridge
    assert!(b.ctx.registry.is_busy(OFFICE) && !b.ctx.registry.is_busy(KITCHEN));
    b.end();
    assert_eq!(b.home.calls(), give_back_office());
    assert!(!b.acknowledged());
    b.assert_all_given_back();
}

#[test]
fn what_the_user_is_told() {
    let mut b = bench();
    b.playing();
    b.wait(WATCHDOG_S + 1.0, false); // the speaker falls silent
    b.play(10.0);
    b.end();
    b.w.step();
    let told: Vec<String> = b.ctx.events.tail.last(99).0.into_iter().map(|e| format!("{}{}: {}", e.room, e.ip, e.text)).collect();
    let office = format!("Office{OFFICE_IP}");
    assert_eq!(told[0], format!("{office}: playing, started in 0 ms"));
    assert_eq!(told[1], "Office: speaker stopped answering, next try in 2 s");
    assert!(told[2].starts_with(&format!("{office}: playing again after 2.")), "{told:?}");
    assert!(told[3].starts_with("Office: stopped after ") && told.len() == 4, "{told:?}");
}

#[test]
fn a_start_while_the_speaker_is_given_back_is_a_new_one() {
    let mut b = bench();
    b.playing();
    b.control.stop();
    b.time.advance(STOP_GRACE_S);
    b.control.look(|_| ()); // the end takes effect
    b.control.start();
    b.time.advance(2.0); // a slow speaker
    b.w.step();
    let told: Vec<String> = b.ctx.events.tail.last(99).0.into_iter().map(|e| e.text).collect();
    assert!(told[1].starts_with("stopped after ") && told[2] == "playing, started in 2.0 s", "{told:?}");
}

#[test]
fn a_room_that_comes_back_after_the_last_try_is_shown_as_playing() {
    let mut b = bench();
    b.playing();
    b.wait(1000.0, false);
    let summary = |b: &Bench| b.control.report.summary(b.ctx.now());
    assert!(summary(&b).text.ends_with("gave up"), "{:?}", summary(&b));
    b.play(1.0);
    assert!(summary(&b).playing, "{:?}", summary(&b));
}

#[test]
fn a_room_that_waits_for_its_turn_is_not_shown_as_ready() {
    let mut b = bench();
    let lent = b.ctx.registry.reserve(OFFICE, Duration::ZERO, &|| true).unwrap();
    b.start();
    assert_eq!((b.sessions(), b.control.report.summary(b.ctx.now()).text.as_str()), (0, "connecting"));
    drop(lent);
    b.play(1.0);
    assert!(b.control.report.summary(b.ctx.now()).playing);
}

#[test]
fn stop_before_the_promotion_gives_both_speakers_back() {
    let mut b = bench();
    b.start();
    b.home.calls();
    b.control.shut_down();
    assert!(!b.w.step());
    assert_eq!(b.home.calls(), [give_back_office(), give_back_kitchen()].concat());
    b.assert_all_given_back();
}

#[test]
fn sub_gets_audio_and_time_but_no_commands() {
    let mut b = bench();
    b.home.add_sub();
    b.start();
    assert_eq!(lock(&b.audio).bonded, [SUB_IP]);
    b.play(4.0);
    assert!(b.promoted());
}

#[test]
fn sub_is_not_forgotten_while_it_is_listed_elsewhere() {
    let mut b = bench();
    b.home.add_sub();
    b.home.sub_elsewhere();
    b.start();
    assert_eq!(lock(&b.audio).bonded, [SUB_IP]);
    b.play(4.0);
    assert!(b.promoted());
}

#[test]
fn receiver_in_a_group_is_detached_first() {
    let mut b = bench();
    b.home.set_standalone(OFFICE_IP, false);
    b.start();
    let expected = ["office Stop", "office BecomeCoordinatorOfStandaloneGroup", "office Stop"];
    assert_eq!(b.home.calls()[..3], expected);
    b.play(4.0);
    assert!(b.promoted());
}

#[test]
fn airplay_volume() {
    let mut b = bench();
    send(&b.meta, b"ssnc", b"pvol", "-15.00,0.00,0.00,0.00");
    b.start();
    assert!(b.home.calls().ends_with(&strings(&["office SetVolume 30", "office SetMute 0"]))); // half of 60
    for db in ["-29.0", "-20.0", "-10.0"] {
        send(&b.meta, b"ssnc", b"pvol", db); // a moving slider: only its latest position is sent
    }
    b.play(1.0);
    assert_eq!(b.home.calls(), ["office SetVolume 40", "office SetMute 0"]);
    send(&b.meta, b"ssnc", b"pvol", "-144.00");
    b.play(1.0);
    assert_eq!(b.home.calls(), ["office SetMute 1"]);
    b.end();
    assert_eq!(b.home.get(OFFICE_IP, "CurrentVolume"), "25");
}

#[test]
fn volume_changed_at_the_speaker() {
    let mut b = bench_with(|c| c.follow_speaker = true);
    fs::create_dir(b.dir.0.join("volume")).unwrap();
    let pipe = b.dir.0.join("volume/office.pipe");
    fs::write(&pipe, "").unwrap(); // shairport-sync makes a FIFO
    let sent = || fs::read_to_string(&pipe).unwrap();
    let knob = |b: &Bench, volume, mute| assert!(b.w.room.knob.report(OFFICE_IP.into(), &event(volume, mute)));
    send(&b.meta, b"ssnc", b"pvol", "-15.00,0.00,0.00,0.00");
    b.start();
    b.play(6.0);
    assert!(b.promoted());
    assert!(b.home.calls().contains(&"office SUBSCRIBE RenderingControl new".to_string()));
    knob(&b, Some(30), Some(false)); // what we have set ourselves
    b.play(1.0);
    assert_eq!(sent(), "");
    knob(&b, Some(36), None);
    b.play(1.0);
    assert_eq!(sent(), "-12.000\n");
    knob(&b, Some(42), None); // the next one waits until the first has come back
    b.play(1.0);
    assert_eq!(sent(), "-12.000\n");
    send(&b.meta, b"ssnc", b"pvol", "-12.00,0.00,0.00,0.00");
    b.play(1.0);
    assert!(sent().starts_with("-9.000\n"));
    assert_eq!(b.home.calls(), [""; 0], "the speaker is not set to what it has");
    send(&b.meta, b"ssnc", b"pvol", "-9.00,0.00,0.00,0.00");
    b.play(1.0);
    assert_eq!(b.home.calls(), [""; 0]);
    send(&b.meta, b"ssnc", b"pvol", "-15.00"); // the slider still counts
    b.play(0.5);
    assert_eq!(b.home.calls(), ["office SetVolume 30", "office SetMute 0"]);
    knob(&b, Some(42), None); // a late report of the volume before
    knob(&b, Some(30), None);
    fs::write(&pipe, "").unwrap();
    b.play(3.0);
    assert_eq!(sent(), "");
    knob(&b, None, Some(true));
    b.play(1.0);
    assert_eq!(sent(), "-144.000\n");
    send(&b.meta, b"ssnc", b"pvol", "-144.00,0.00,0.00,0.00");
    b.play(2.0);
    assert_eq!(b.home.calls(), [""; 0]);
    fs::write(&pipe, "").unwrap();
    knob(&b, None, Some(false));
    b.play(1.0);
    assert_eq!(sent(), "-15.000\n", "the volume from before the mute");
    b.play(300.0);
    assert!(b.home.calls().contains(&"office SUBSCRIBE AVTransport sid1".to_string()));
    b.end();
    assert!(!b.w.room.knob.report(OFFICE_IP.into(), &event(Some(1), None)));
}

#[test]
fn pause_at_the_speaker_pauses_the_sender() {
    let mut b = bench_with(|c| c.follow_speaker = true);
    fs::create_dir(b.dir.0.join("volume")).unwrap();
    let pipe = b.dir.0.join("volume/office.pipe");
    fs::write(&pipe, "").unwrap();
    let sent = || fs::read_to_string(&pipe).unwrap();
    let says = |b: &Bench, state| assert!(b.w.room.knob.report(OFFICE_IP.into(), &transport(state)));
    b.start();
    b.play(6.0);
    assert!(b.promoted());
    says(&b, "PAUSED_PLAYBACK"); // what it was before it has the stream
    b.play(1.0);
    says(&b, "PLAYING");
    b.play(1.0);
    says(&b, "STOPPED"); // somebody chooses something else for this room only
    b.play(1.0);
    assert_eq!(sent(), "");
    let joins = |b: &Bench| b.home.calls().iter().filter(|c| c.starts_with("office SetAVTransportURI x-rincon:")).count();
    let press = |b: &mut Bench| {
        fs::write(&pipe, "").unwrap();
        says(b, "PAUSED_PLAYBACK");
        b.play(0.5);
        sent()
    };
    joins(&b);
    assert_eq!((press(&mut b).as_str(), joins(&b)), ("pause\n", 0));
    lock(&b.audio).no_sound = true; // the phone stays connected: no stop()
    b.play(200.0);
    assert_eq!(joins(&b), 1, "ready for the next key");
    says(&b, "PLAYING");
    b.play(1.0);
    assert_eq!(press(&mut b), "play\n");
    b.play(1.0);
    let calls = b.home.calls();
    let count = |what: &str| calls.iter().filter(|c| c.starts_with(what)).count();
    assert_eq!(count("office SetAVTransportURI x-rincon:"), 1, "ready before the phone sends again");
    assert_eq!(count("office BecomeGroupCoordinator"), 1, "and not in the group of the helper any more");
    fs::write(&pipe, "").unwrap();
    b.control.stop(); // it disconnects just now
    b.play(10.0);
    assert_eq!(sent(), "play\n", "once more");
    b.control.start();
    lock(&b.audio).no_sound = false;
    b.play(5.0);
    assert!(b.promoted());
    b.control.stop(); // as ever
    b.play(9.0);
    assert!(!b.control.has_session());
}

#[test]
fn pause_at_the_speaker_just_when_the_next_title_is_sent() {
    let mut b = bench_with(|c| c.follow_speaker = true);
    fs::create_dir(b.dir.0.join("volume")).unwrap();
    let pipe = b.dir.0.join("volume/office.pipe");
    fs::write(&pipe, "").unwrap();
    let says = |b: &Bench, state| assert!(b.w.room.knob.report(OFFICE_IP.into(), &transport(state)));
    b.start();
    b.play(6.0);
    says(&b, "PLAYING");
    b.play(1.0);
    let both = |b: &Bench| ["PAUSED_PLAYBACK", "PLAYING"].map(|state| says(b, state));
    both(&b);
    b.play(6.0);
    assert_eq!(fs::read_to_string(&pipe).unwrap(), "", "it takes the audio, so it does play");
    both(&b);
    b.play(1.0);
    lock(&b.audio).refused = true; // known a little later
    b.play(1.0);
    assert_eq!(fs::read_to_string(&pipe).unwrap(), "pause\n");
}

#[test]
fn pause_at_the_speaker_is_noticed_without_its_report() {
    let mut b = bench_with(|c| c.follow_speaker = true);
    fs::create_dir(b.dir.0.join("volume")).unwrap();
    let pipe = b.dir.0.join("volume/office.pipe");
    fs::write(&pipe, "").unwrap();
    b.start();
    b.play(6.0);
    b.wait(7.0, false);
    assert_eq!(fs::read_to_string(&pipe).unwrap(), "", "it says that it plays");
    b.play(2.0);
    b.home.set(OFFICE_IP, &[("CurrentTransportState", "PAUSED_PLAYBACK")]);
    lock(&b.audio).refused = true;
    b.play(1.5);
    assert_eq!(fs::read_to_string(&pipe).unwrap(), "pause\n");
    b.play(5.0);
    assert_eq!(fs::read_to_string(&pipe).unwrap(), "pause\n", "only once");
    lock(&b.audio).no_sound = true;
    b.play(1.0);
    lock(&b.audio).refused = false;
    b.play(6.0);
    fs::write(&pipe, "").unwrap();
    b.control.stop(); // the phone disconnects
    b.play(5.0);
    b.home.set(OFFICE_IP, &[("CurrentTransportState", "PAUSED_PLAYBACK")]);
    b.wait(6.0, false); // it does not ask for the time any more
    assert!(fs::read_to_string(&pipe).unwrap().starts_with("play\n"));
}

#[test]
fn a_speaker_that_refuses_the_audio_gets_a_new_session_with_the_next_song() {
    let mut b = bench();
    play_track(&b.meta);
    b.playing();
    lock(&b.audio).refused = true; // paused by its button, and nobody listens to its events
    b.home.calls();
    b.play(30.0);
    assert_eq!(b.home.calls(), Vec::<String>::new(), "somebody wants it silent");
    next_track(&b.meta, "Next Song");
    b.play(10.0);
    lock(&b.audio).refused = false;
    b.play(30.0);
    assert_eq!(b.home.calls().iter().filter(|c| c.starts_with("office SetAVTransportURI x-rincon:")).count(), 1);
    assert!(b.promoted());
}

#[test]
fn after_a_pause_at_the_speaker_the_room_is_not_kept_for_ever() {
    let mut b = bench_with(|c| c.follow_speaker = true);
    b.start();
    b.play(6.0);
    for state in ["PLAYING", "PAUSED_PLAYBACK"] {
        b.w.room.knob.report(OFFICE_IP.into(), &transport(state));
        b.play(1.0);
    }
    b.control.stop();
    b.play(290.0);
    assert!(b.control.has_session());
    b.play(10.0);
    assert!(!b.control.has_session());
}

#[test]
fn by_default_a_pause_at_the_speaker_ends_only_this_room() {
    let mut b = bench();
    fs::create_dir(b.dir.0.join("volume")).unwrap();
    let pipe = b.dir.0.join("volume/office.pipe");
    fs::write(&pipe, "").unwrap();
    let sent = || fs::read_to_string(&pipe).unwrap();
    send(&b.meta, b"ssnc", b"pvol", "-15.00,0.00,0.00,0.00");
    b.start();
    b.play(6.0);
    b.w.room.knob.report(OFFICE_IP.into(), &transport("PLAYING"));
    b.w.room.knob.report(OFFICE_IP.into(), &event(Some(36), None));
    b.play(1.0);
    assert_eq!(sent(), "-12.000\n");
    fs::write(&pipe, "").unwrap();
    b.w.room.knob.report(OFFICE_IP.into(), &transport("PAUSED_PLAYBACK"));
    b.play(1.0);
    assert_eq!(sent(), "leave\n");
    b.assert_all_given_back(); // at once
    assert!(!b.control.busy());
    b.control.stop(); // shairport-sync reports the end, too
    b.play(20.0);
    assert!(!b.control.busy());
    b.control.start(); // chosen again on the phone
    b.play(6.0);
    assert!(b.promoted());
}

#[test]
fn volume_the_speaker_did_not_take_is_tried_again() {
    let mut b = bench();
    b.home.refuse(|name, _| name == "SetVolume");
    send(&b.meta, b"ssnc", b"pvol", "-15");
    b.start();
    assert_eq!(b.home.get(OFFICE_IP, "CurrentMute"), "1"); // never loud by accident
    b.home.refuse(|_, _| false);
    b.play(3.0);
    assert_eq!(b.home.get(OFFICE_IP, "CurrentMute"), "0"); // but not silent for good either
    assert_eq!(b.home.get(OFFICE_IP, "CurrentVolume"), "30");
    b.play(2.0);
    b.home.calls();
    b.home.refuse(|name, _| name == "SetVolume");
    send(&b.meta, b"ssnc", b"pvol", "-20");
    b.play(60.0);
    assert_eq!(b.home.calls(), ["office SetVolume 20"; 5]);
}

#[test]
fn panic_while_opening_gives_both_speakers_back() {
    let mut b = bench();
    b.home.refuse(|name, _| name == "ChangeTransportSettings" && panic!("a bug"));
    b.control.start();
    assert!(catch_unwind(AssertUnwindSafe(|| b.w.step())).is_err());
    assert!(b.ctx.registry.is_busy(OFFICE) && b.ctx.registry.is_busy(KITCHEN));
    b.home.calls();
    b.w.recover();
    assert_eq!(b.home.calls(), [give_back_office(), give_back_kitchen()].concat());
    b.assert_all_given_back();
    b.home.refuse(|_, _| false);
    b.play(6.0); // and it tries again
    assert!(b.promoted());
}

// ---- promotion ----

/// The attempts: (source, other members, with metadata)
fn attempts(b: &mut Bench, refuse: impl Fn(&str, &str, bool) -> bool + Send + 'static) -> Vec<(String, String, bool)> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let list = seen.clone();
    b.home.refuse(move |name, args| {
        if name != "BecomeGroupCoordinator" {
            return false;
        }
        let source = args["TransportSettings"].rsplit(',').next().unwrap();
        let with_metadata = args["CurrentURIMetaData"].starts_with("<DIDL-Lite");
        lock(&list).push((source.to_string(), args["OtherMembers"].to_string(), with_metadata));
        refuse(source, args["OtherMembers"], with_metadata)
    });
    b.start();
    b.play(3.0);
    let out = std::mem::take(&mut *lock(&seen));
    out
}

fn attempt(source: &str, others: &str, metadata: bool) -> (String, String, bool) {
    (source.into(), others.into(), metadata)
}

#[test]
fn promotion_offers_everything_first() {
    let mut b = bench();
    b.home.add_sub();
    play_track(&b.meta);
    assert_eq!(attempts(&mut b, |_, _, _| false), [attempt(KITCHEN, SUB, true)]);
}

#[test]
fn promotion_goes_on_without_what_is_refused() {
    let mut b = bench();
    b.home.add_sub();
    play_track(&b.meta);
    let all = attempts(&mut b, |_, _, _| true);
    let mut expected = Vec::new();
    for source in [KITCHEN, ""] {
        for others in [SUB, ""] {
            expected.extend([attempt(source, others, true), attempt(source, others, false)]);
        }
    }
    assert_eq!(all, expected);
    let calls = b.home.calls();
    assert!(calls.ends_with(&[remove_kitchen(), give_back_kitchen()].concat()), "{calls:?}");
    assert!(b.ctx.registry.is_busy(OFFICE) && !b.ctx.registry.is_busy(KITCHEN));

    let mut b = bench();
    b.home.add_sub();
    assert_eq!(attempts(&mut b, |_, others, _| !others.is_empty()), [attempt(KITCHEN, SUB, false), attempt(KITCHEN, "", false)]);
    assert!(b.promoted());
}

#[test]
fn promotion_without_metadata_or_source_if_switched_off() {
    let mut b = bench_with(|c| (c.promotion, c.helper_as_source) = (false, false));
    play_track(&b.meta);
    assert_eq!(attempts(&mut b, |_, _, _| false), [attempt("", "", false)]);
    let mut b = bench();
    b.w.features.switch_off(HelperSource);
    assert_eq!(attempts(&mut b, |_, _, _| false), [attempt("", "", false)]);
}

#[test]
fn helper_that_stays_in_the_group_is_removed() {
    let mut b = bench();
    b.home.set_separates(false);
    b.start();
    b.home.calls();
    b.play(3.0);
    assert_eq!(b.home.calls(), [vec![promotion(KITCHEN)], remove_kitchen(), give_back_kitchen()].concat());
}

#[test]
fn helper_somebody_uses_now_keeps_playing() {
    let mut b = bench();
    b.home.after("BecomeGroupCoordinator", KITCHEN_IP, &[("CurrentTransportState", "PLAYING")]);
    b.start();
    b.home.calls();
    b.play(3.0);
    assert_eq!(b.home.calls(), [promotion(KITCHEN), "kitchen SetMute 0".into()]);
    assert_eq!(b.snapshots(), [OFFICE]);
}

/// A second room that starts while the first one still needs the only helper.
fn second_room(b: &Bench) -> Worker {
    let w = second_room_starts(b);
    assert!(w.control.has_session());
    w
}

fn second_room_starts(b: &Bench) -> Worker {
    let mut w = second_room_waits(b);
    w.step();
    w
}

fn second_room_waits(b: &Bench) -> Worker {
    let player = Player { slug: "tv".into(), uuid: TV.into(), ip: Some(TV_IP), ..b.w.room.player.clone() };
    let parts = RoomParts { player, ring: Arc::default(), frames: Arc::default(), knob: Knob::default(), meta: Arc::new(NowPlaying::new(b.time.clone())) };
    let w = Worker::new(b.ctx.clone(), Arc::new(parts));
    w.control.start();
    w
}

fn of_the_kitchen(calls: Vec<String>) -> Vec<String> {
    calls.into_iter().filter(|call| call.starts_with("kitchen")).collect()
}

#[test]
fn rooms_that_start_together_share_the_helper() {
    for separates in [true, false] {
        let mut b = bench();
        b.home.set_separates(separates);
        b.start();
        b.time.advance(1.0);
        let mut tv = second_room(&b);
        b.home.calls();
        b.play(2.0);
        assert!(b.promoted() && b.ctx.registry.is_busy(KITCHEN));
        let removed = if separates { vec![] } else { remove_kitchen() };
        assert_eq!(of_the_kitchen(b.home.calls()), removed); // the other one still needs it
        b.time.advance(2.0);
        tv.step();
        assert!(matches!(tv.session.as_ref().unwrap().promotion, Promotion::Accepted(_)));
        let removed = if separates { vec![] } else { vec![format!("kitchen RemoveMember {TV}")] };
        assert_eq!(of_the_kitchen(b.home.calls()), [removed, give_back_kitchen()].concat()); // not muted any more
        assert_eq!(b.snapshots(), [OFFICE, TV]);
        tv.control.shut_down();
        tv.step();
        b.end();
        b.assert_all_given_back();
    }
}

/// The kitchen has AirPlay itself and may be starting, too.
#[test]
fn if_all_rooms_start_the_first_one_helps_the_others() {
    let mut b = bench();
    b.ctx.registry.set_room(KITCHEN, false);
    b.ctx.registry.set_order(strings(&[KITCHEN, OFFICE, TV]));
    [OFFICE, TV].iter().for_each(|room| b.ctx.registry.set_room(room, true));
    let mut tv = second_room_waits(&b);
    b.start();
    tv.step();
    assert!(b.control.has_session() && !tv.control.has_session() && b.ctx.registry.is_busy(TV));
    assert!(tv.retries == 0 && tv.retry_at.is_some()); // it waits, it has not failed
    b.play(3.0);
    assert!(b.promoted() && !b.ctx.registry.is_busy(TV));
    tv.step();
    tv.step();
    assert!(matches!(tv.session.as_ref().unwrap().promotion, Promotion::Accepted(_)));
    let calls = b.home.calls();
    assert!(calls.contains(&format!("tv SetAVTransportURI x-rincon:{OFFICE}")), "{calls:?}");
    assert_eq!(of_the_kitchen(calls), Vec::<String>::new());
    tv.control.shut_down();
    tv.step();
    b.end();
    b.assert_all_given_back();
}

#[test]
fn a_playing_room_helps_if_no_speaker_is_free() {
    let mut b = bench();
    b.ctx.registry.set_order(strings(&[KITCHEN, OFFICE]));
    b.playing();
    b.home.set(KITCHEN_IP, &[("CurrentTransportState", "PLAYING")]); // somebody uses it
    let mut tv = second_room(&b);
    tv.step();
    assert!(matches!(tv.session.as_ref().unwrap().promotion, Promotion::Accepted(_)));
    let calls = b.home.calls();
    assert!(calls.contains(&format!("tv SetAVTransportURI x-rincon:{OFFICE}")), "{calls:?}");
    assert!(calls.iter().all(|call| call.starts_with("tv ")), "{calls:?}"); // the other two are left alone
    b.play(60.0);
    assert_eq!(b.sessions(), 2);
    tv.control.shut_down();
    tv.step();
    b.end();
    assert!(b.ctx.registry.find_helper(false, Duration::ZERO, &|_, _| false, &|_| (), &|| true).is_none());
    b.assert_all_given_back();
}

#[test]
fn a_room_that_cannot_share_gets_a_helper_of_its_own() {
    let mut b = bench();
    b.ctx.registry.set_order(strings(&[KITCHEN, OFFICE]));
    b.start();
    b.home.refuse(|name, args| name == "SetAVTransportURI" && args["CurrentURI"] == format!("x-rincon:{KITCHEN}"));
    let mut tv = second_room_starts(&b);
    assert!(!tv.control.has_session() && b.ctx.registry.is_busy(KITCHEN));
    b.home.refuse(|_, _| false);
    b.play(3.0);
    assert!(b.promoted() && !b.ctx.registry.is_busy(KITCHEN)); // the first room was not disturbed
    b.home.calls();
    tv.step();
    assert!(tv.control.has_session());
    assert!(b.home.calls().contains(&format!("tv SetAVTransportURI x-rincon:{KITCHEN}")));
    let shared = b.ctx.registry.find_helper(false, Duration::ZERO, &|_, _| true, &|_| (), &|| true);
    assert!(matches!(shared, Some(Found::Playing(uuid)) if uuid == OFFICE)); // nobody else gets it
    b.time.advance(3.0);
    tv.step();
    assert!(matches!(tv.session.as_ref().unwrap().promotion, Promotion::Accepted(_)));
    assert!(!b.ctx.registry.is_busy(KITCHEN));
    tv.control.shut_down();
    tv.step();
    b.end();
    b.assert_all_given_back();
}

#[test]
fn a_room_that_gives_up_leaves_the_helper_to_the_others() {
    let mut b = bench();
    b.start();
    let mut tv = second_room(&b);
    b.home.calls();
    b.control.shut_down();
    b.w.step();
    assert_eq!(b.home.calls(), give_back_office());
    b.time.advance(3.0);
    tv.step();
    assert!(matches!(tv.session.as_ref().unwrap().promotion, Promotion::Accepted(_)));
    assert_eq!(of_the_kitchen(b.home.calls()), give_back_kitchen());
    tv.control.shut_down();
    tv.step();
    b.assert_all_given_back();
}

#[test]
fn several_lost_rooms_get_a_rest_and_come_back_one_by_one() {
    let mut b = bench();
    b.playing();
    let mut tv = second_room(&b);
    b.play(3.0);
    tv.step();
    assert!(matches!(tv.session.as_ref().unwrap().promotion, Promotion::Accepted(_)));
    lock(&b.audio).overloaded = true;
    b.play(0.5);
    tv.step();
    assert_eq!(lock(&b.audio).open, 0); // nothing is sent any more
    lock(&b.audio).overloaded = false;
    b.home.calls();
    let mut started = Vec::new();
    for half in 0..100 {
        b.play(0.5);
        tv.step();
        if started.len() < (b.sessions() - 2) as usize {
            started.push(half / 2);
        }
        if half < 55 {
            assert_eq!(b.home.calls(), Vec::<String>::new());
        }
    }
    assert!(started.len() == 2 && started[1] - started[0] >= 4, "{started:?}");
    assert!(b.promoted() && matches!(tv.session.as_ref().unwrap().promotion, Promotion::Accepted(_)));
    assert!(b.w.features.blamed().is_empty());
    tv.control.shut_down();
    tv.step();
    b.end();
    b.assert_all_given_back();
}

/// The first of them was still taken for a single one.
#[test]
fn the_first_silent_room_rests_too() {
    let mut b = bench();
    b.playing();
    let mut tv = second_room(&b);
    b.play(3.0);
    tv.step();
    for _ in 0..30 {
        b.wait(0.5, false);
        tv.step();
    }
    assert_eq!(lock(&b.audio).open, 0);
    for _ in 0..80 {
        b.play(0.5);
        tv.step();
    }
    assert!(b.promoted() && matches!(tv.session.as_ref().unwrap().promotion, Promotion::Accepted(_)));
}

#[test]
fn a_start_waits_until_the_network_has_rested() {
    let mut b = bench();
    assert!(!b.ctx.brake.lost("A", b.ctx.now()) && b.ctx.brake.lost("B", b.ctx.now()));
    b.start();
    b.play(29.0);
    assert!(b.sessions() == 0 && b.control.busy());
    b.play(6.0);
    assert!(b.sessions() == 1 && b.promoted());
}

#[test]
fn a_congested_room_stops_at_once_and_tries_again() {
    let mut b = bench();
    b.playing();
    lock(&b.audio).overloaded = true;
    b.play(0.5);
    assert_eq!((lock(&b.audio).open, b.home.calls()), (0, give_back_office()));
    lock(&b.audio).overloaded = false;
    b.play(14.0);
    assert_eq!(b.sessions(), 1);
    b.play(5.0);
    assert!(b.sessions() == 2 && b.promoted());
}

// ---- the format of the audio ----

#[test]
fn two_rooms_with_different_music_get_what_suits_each_until_the_radio_is_busy() {
    let mut b = bench();
    send(&b.meta, b"ssnc", b"sdsc", "ALAC/44100/S16_LE/2");
    next_track(&b.meta, "One");
    b.playing();
    let mut tv = second_room(&b);
    send(&tv.room.meta, b"ssnc", b"sdsc", "AAC/44100/F24/2");
    let mut formats = |b: &mut Bench, seconds: f64| {
        b.play(seconds);
        tv.step();
        let formats = lock(&b.audio).formats.clone();
        (formats["office"], formats["tv"])
    };
    assert_eq!(formats(&mut b, 1.0), (Format::Alac, Format::Aac));
    b.ctx.radio.congested(b.ctx.now());
    assert_eq!(formats(&mut b, 1.0), (Format::Aac, Format::Aac));
    assert!(b.control.report.summary(b.ctx.now()).formats.radio_busy);
    next_track(&b.meta, "Two");
    assert_eq!(formats(&mut b, 125.0), (Format::Aac, Format::Aac)); // calm, but still the same song
    next_track(&b.meta, "");
    assert_eq!(formats(&mut b, 1.0), (Format::Aac, Format::Aac));
    next_track(&b.meta, "Three");
    assert_eq!(formats(&mut b, 1.0), (Format::Alac, Format::Aac));
    assert!(!b.control.report.summary(b.ctx.now()).formats.radio_busy);
    send(&b.meta, b"ssnc", b"sdsc", "AAC/44100/F24/2"); // the next song
    assert_eq!(formats(&mut b, 1.0), (Format::Aac, Format::Aac));
    b.ctx.config.set(Config { format: Some(Format::Pcm), ..Config::default() });
    assert_eq!(formats(&mut b, 1.0), (Format::Pcm, Format::Pcm));
    let told: Vec<String> = b.ctx.events.tail.last(99).0.into_iter().map(|e| e.text).collect();
    assert_eq!(told.iter().filter(|t| t.starts_with("radio recovered")).count(), 1, "{told:?}");
}

// ---- title and cover ----

#[test]
fn new_track_repeats_the_promotion_once() {
    let mut b = bench();
    play_track(&b.meta);
    b.playing();
    b.play(30.0);
    assert_eq!(b.home.calls(), Vec::<String>::new()); // the metadata of the promotion is not sent again
    next_track(&b.meta, "Next Song");
    b.play(3.5);
    assert_eq!(b.home.calls(), Vec::<String>::new());
    b.play(60.0);
    assert_eq!(b.home.calls(), [promotion(KITCHEN)]);
    assert!(b.home.get(OFFICE_IP, "CurrentURI").starts_with("x-rincon-stream:"));
}

#[test]
fn refresh_waits_for_a_free_source_and_a_quiet_sender() {
    let mut b = bench();
    play_track(&b.meta);
    b.playing();
    let used = b.ctx.registry.reserve(KITCHEN, Duration::ZERO, &|| true).unwrap();
    next_track(&b.meta, "Next Song");
    b.play(20.0);
    assert_eq!(b.home.calls(), Vec::<String>::new());
    lock(&b.audio).underruns += 1;
    drop(used);
    b.play(4.0);
    assert_eq!(b.home.calls(), Vec::<String>::new());
    b.play(3.0);
    assert_eq!(b.home.calls().len(), 1);
}

#[test]
fn refresh_limits() {
    let mut b = bench();
    play_track(&b.meta);
    b.playing();
    b.play(30.0);
    for title in ["2", "3", "4"] {
        next_track(&b.meta, title);
        b.play(6.0);
    }
    assert_eq!(b.home.calls().len(), 1); // at most every 20 s
    b.play(20.0);
    assert_eq!(b.home.calls().len(), 1);
    send(&b.meta, b"ssnc", b"prgr", &format!("{}/0/90000000", 44100 * 300)); // audible in 300 s, says the sender
    next_track(&b.meta, "5");
    b.play(19.0);
    assert_eq!(b.home.calls().len(), 0);
    b.play(3.0);
    assert_eq!(b.home.calls().len(), 1); // but never wait forever
    send(&b.meta, b"ssnc", b"pfls", "");
    next_track(&b.meta, "6");
    b.play(40.0);
    assert_eq!(b.home.calls().len(), 0); // paused
}

#[test]
fn refused_refresh_is_tried_again_after_a_while() {
    let mut b = bench();
    play_track(&b.meta);
    b.playing();
    b.home.refuse(|name, _| name == "BecomeGroupCoordinator");
    next_track(&b.meta, "2");
    b.play(30.0);
    assert_eq!(b.home.calls().len(), 1);
    b.play(20.0);
    assert_eq!(b.home.calls().len(), 1); // 40 s after the first
    b.play(70.0);
    assert_eq!(b.home.calls().len(), 0); // the wait doubles
    b.home.refuse(|_, _| false);
    b.play(15.0);
    assert_eq!(b.home.calls().len(), 1); // accepted
    b.play(60.0);
    assert_eq!(b.home.calls().len(), 0);
    next_track(&b.meta, "3");
    b.play(10.0);
    assert_eq!(b.home.calls().len(), 1); // and as quick as before
    assert_eq!(b.sessions(), 1);
}

#[test]
fn a_speaker_that_always_refuses_is_asked_rarely() {
    let mut b = bench();
    play_track(&b.meta);
    b.playing();
    b.home.refuse(|name, _| name == "BecomeGroupCoordinator");
    next_track(&b.meta, "2");
    b.play(3600.0);
    let calls = b.calls_but_subscribe();
    assert!((8..=10).contains(&calls), "{calls}");
    assert_eq!(b.sessions(), 1);
}

#[test]
fn one_room_refreshes_at_a_time() {
    let b = bench();
    let turn = b.ctx.refresh_gate.enter().unwrap();
    assert!(b.ctx.refresh_gate.enter().is_none());
    drop(turn);
    assert!(b.ctx.refresh_gate.enter().is_none());
    b.time.advance(2.0);
    assert!(b.ctx.refresh_gate.enter().is_some());
}

// ---- start and stop ----

#[test]
fn stop_counts_after_the_grace_period() {
    let mut b = bench();
    b.playing();
    b.control.stop();
    b.play(STOP_GRACE_S - 1.0);
    assert!(b.w.session.is_some() && b.acknowledged());
    b.play(1.0);
    assert!(b.w.session.is_none() && !b.acknowledged() && !b.control.busy());
}

#[test]
fn start_within_the_grace_period_keeps_the_session() {
    let mut b = bench();
    b.playing();
    b.control.stop();
    b.play(2.0);
    fs::remove_file(b.dir.0.join("ack/office")).unwrap(); // the start hook waits for a new one
    b.control.start();
    assert!(b.acknowledged()); // at once, whatever the worker does
    b.play(60.0);
    assert_eq!((b.sessions(), b.home.calls().len()), (1, 0));
}

#[test]
fn stop_ends_the_retries() {
    let mut b = bench();
    b.home.set_reachable(OFFICE_IP, false);
    b.start();
    assert!(b.w.retry_at.is_some());
    b.end();
    b.home.set_reachable(OFFICE_IP, true);
    b.play(300.0);
    assert_eq!(b.sessions(), 0);
    b.assert_left_alone();
}

/// Lets the room run in its own thread while `during` acts; the only helper is in use, so opening has to wait.
fn while_opening(during: impl FnOnce(&Bench, &mut dyn FnMut())) -> Bench {
    let mut b = bench_with(|c| c.helper_timeout_s = 60.0);
    let mut kitchen = b.ctx.registry.reserve(KITCHEN, Duration::ZERO, &|| true);
    let mut w = std::mem::replace(&mut b.w, bench().w);
    let thread = std::thread::spawn(move || w.run());
    b.control.start();
    until(|| lock(&b.control.wish).phase == Phase::Opening);
    during(&b, &mut || kitchen = None);
    b.control.shut_down();
    until(|| thread.is_finished());
    b
}

fn until(done: impl Fn() -> bool) {
    let begin = Instant::now();
    while !done() {
        assert!(begin.elapsed() < Duration::from_secs(5), "takes too long");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn stop_while_opening_gives_the_speaker_back() {
    let b = while_opening(|b, _| {
        b.control.stop();
        std::thread::sleep(Duration::from_millis(50));
        assert!(b.control.busy());
        b.time.advance(STOP_GRACE_S);
        until(|| !b.control.busy());
        assert!(b.home.calls().ends_with(&give_back_office()));
        until(|| b.control.report.summary(b.ctx.now()).text == "ready");
        // the room is not stuck: AirPlay can come back
        b.control.start();
        until(|| lock(&b.control.wish).phase == Phase::Opening);
    });
    assert_eq!(b.sessions(), 0);
    b.assert_all_given_back();
}

/// The worker sleeps afterwards until the next start: what it does not report then stays wrong until that comes.
#[test]
fn stop_during_a_pause_or_after_a_panic_is_shown() {
    let ended: [fn(&mut Worker); 2] = [Worker::pause, Worker::recover];
    for end in ended {
        let mut b = bench();
        b.playing();
        b.control.stop();
        b.time.advance(STOP_GRACE_S);
        end(&mut b.w);
        assert!(!b.control.busy() && b.w.retry_at.is_none());
        assert_eq!(b.control.report.summary(b.ctx.now()).text, "ready");
    }
}

#[test]
fn stop_and_start_while_opening_change_nothing() {
    let b = while_opening(|b, free_the_helper| {
        b.control.stop();
        b.time.advance(STOP_GRACE_S - 1.0);
        b.control.start();
        b.time.advance(5.0);
        free_the_helper();
        until(|| lock(&b.control.wish).phase == Phase::Open);
        assert!(b.acknowledged());
    });
    assert_eq!(b.sessions(), 1);
    b.assert_all_given_back();
}

// ---- retries ----

#[test]
fn retries_until_a_restarting_speaker_is_back() {
    assert!(RETRY_DELAYS_S.iter().sum::<f64>() >= 120.0 && RETRY_DELAYS_S.is_sorted());
    let mut b = bench();
    b.home.set_reachable(OFFICE_IP, false);
    b.start();
    b.play(100.0);
    assert_eq!(b.sessions(), 0);
    b.home.set_reachable(OFFICE_IP, true);
    b.play(40.0);
    assert!(b.sessions() == 1 && b.promoted());
}

#[test]
fn gives_up_and_is_revived_by_a_new_start() {
    let mut b = bench();
    b.home.set_reachable(OFFICE_IP, false);
    b.start();
    log::capture::take();
    b.play(400.0);
    let lines = log::capture::take();
    assert_eq!(lines.iter().filter(|l| l.contains("open ERROR")).count(), RETRY_DELAYS_S.len());
    assert!(lines.iter().any(|line| line.contains("giving up")) && lines.last().unwrap().ends_with("gave up"));
    b.home.set_reachable(OFFICE_IP, true);
    b.play(100.0);
    assert_eq!(b.sessions(), 0);
    b.start(); // the user selects the room again
    b.play(4.0);
    assert!(b.promoted());
}

#[test]
fn unusable_helper_is_not_reserved_for_ever() {
    let mut b = bench();
    b.home.set(KITCHEN_IP, &[("CurrentTransportState", "PLAYING")]);
    b.start();
    assert_eq!(b.home.calls(), [strings(&["office Stop"]), give_back_office()].concat());
    b.assert_all_given_back();
}

#[test]
fn a_start_without_helper_says_why() {
    let b = bench();
    b.home.set(KITCHEN_IP, &[("CurrentTransportState", "PAUSED_PLAYBACK")]);
    let mut session = Session::new(b.ctx.clone(), b.w.room.clone());
    let error = session.open(false, &|| true).unwrap_err().to_string();
    assert!(error.contains("PAUSED_PLAYBACK"), "{error}");
}

// ---- watchdog ----

#[test]
fn playing_speaker_is_left_alone() {
    let mut b = bench();
    b.playing();
    b.w.retries = 5;
    b.play(HEALTHY_S - 10.0);
    assert_eq!(b.w.retries, 5);
    b.play(200.0);
    assert_eq!((b.sessions(), b.w.retries, b.calls_but_subscribe()), (1, 0, 0));
}

#[test]
fn speaker_that_stops_asking_for_the_time_gets_a_new_session() {
    let mut b = bench();
    b.playing();
    b.play(60.0);
    b.wait(WATCHDOG_S, false);
    assert_eq!(b.sessions(), 1);
    b.wait(3.0, false);
    assert_eq!(b.sessions(), 2);
    assert!(b.w.features.blamed().is_empty()); // played for 60 s: nobody to blame
}

#[test]
fn speaker_that_never_asks_after_the_promotion() {
    let mut b = bench();
    b.start();
    b.wait(3.0 + WATCHDOG_S + 4.0, false);
    assert_eq!(b.sessions(), 2);
    assert_eq!(b.w.features.blamed(), [HelperSource]);
}

#[test]
fn hanging_speaker_gets_a_new_session_although_it_asks() {
    let mut b = bench();
    b.playing();
    lock(&b.audio).hangs = true;
    b.play(3.0);
    assert_eq!(b.sessions(), 2);
}

#[test]
fn refused_promotion_gets_a_new_session() {
    let mut b = bench();
    b.home.refuse(|name, _| name == "BecomeGroupCoordinator");
    b.start();
    b.play(3.0);
    b.home.refuse(|_, _| false);
    b.play(6.0);
    assert!(b.sessions() == 2 && b.promoted());
}

#[test]
fn lost_room_is_reported_once_and_revived_by_a_new_start() {
    let mut b = bench();
    b.playing();
    b.w.retries = RETRY_DELAYS_S.len();
    lock(&b.audio).hangs = true;
    log::capture::take();
    b.play(30.0);
    let lines = log::capture::take();
    assert_eq!(lines.iter().filter(|l| l.contains("giving up")).count(), 1, "{lines:?}");
    assert_eq!(b.sessions(), 1);
    b.start();
    b.play(3.0);
    assert_eq!(b.sessions(), 2);
}

#[test]
fn a_bug_costs_one_session_not_the_room() {
    let mut b = bench();
    b.playing();
    b.w.recover();
    assert_eq!(b.home.calls(), give_back_office());
    b.play(6.0);
    assert!(b.sessions() == 2 && b.promoted());
}

// ---- whose is the speaker? ----

#[test]
fn receiver_that_plays_something_else_by_now_is_left_alone() {
    let mut b = bench();
    b.playing();
    b.home.somebody_plays_radio();
    b.wait(200.0, false); // the watchdog notices that our stream has ended
    b.assert_left_alone();
    assert_eq!(b.sessions(), 1);
    b.start(); // AirPlay asks for it again
    assert_eq!(b.home.calls()[0], "office Stop");
    b.play(4.0);
    assert!(b.promoted());
}

#[test]
fn speaker_somebody_uses_between_two_attempts_is_left_alone() {
    let mut b = bench();
    b.ctx.registry.set_order(Vec::new()); // no helper
    b.start();
    assert_eq!(b.home.calls(), [strings(&["office Stop"]), give_back_office()].concat());
    b.home.somebody_plays_radio();
    b.play(300.0);
    b.assert_left_alone();
}

#[test]
fn speaker_somebody_uses_while_we_wait_for_a_helper_is_left_alone() {
    let mut b = bench();
    b.ctx.registry.set_order(Vec::new());
    let radio = [("CurrentURI", "x-rincon-mp3radio://station"), ("CurrentTransportState", "PLAYING")];
    b.home.after("Stop", OFFICE_IP, &[]);
    let home = b.home.clone();
    b.control.start();
    // the snapshot is taken before the helper is looked for: change the speaker once it exists
    let snap = b.dir.0.join("snap").join(format!("{OFFICE}.json"));
    let watcher = std::thread::spawn(move || {
        until(|| snap.exists());
        home.set(OFFICE_IP, &radio);
    });
    let mut config = (*b.ctx.config.get()).clone();
    config.helper_timeout_s = 0.3;
    b.ctx.config.set(config);
    b.w.step();
    watcher.join().unwrap();
    assert_eq!(b.home.calls(), ["office Stop"]);
    b.play(300.0);
    b.assert_left_alone();
}

#[test]
fn speaker_somebody_uses_after_it_was_unreachable_is_left_alone() {
    let mut b = bench();
    b.playing();
    lock(&b.audio).hangs = true;
    b.home.set_reachable(OFFICE_IP, false);
    b.play(10.0);
    b.home.calls();
    b.home.set_reachable(OFFICE_IP, true);
    b.home.somebody_plays_radio();
    b.play(300.0);
    b.assert_left_alone();
}

#[test]
fn speaker_that_is_still_in_our_own_group_is_taken_again() {
    let mut b = bench();
    b.home.refuse(|name, args| {
        matches!(name, "ChangeTransportSettings" | "BecomeCoordinatorOfStandaloneGroup")
            || args.get("CurrentURI").is_some_and(|uri| uri.starts_with("x-rincon-queue:"))
    });
    b.start();
    assert_eq!(b.home.get(OFFICE_IP, "CurrentURI"), format!("x-rincon:{KITCHEN}"));
    b.home.refuse(|_, _| false);
    b.play(8.0);
    assert!(b.promoted());
}

#[test]
fn airplay_gets_a_speaker_that_played_before_even_if_the_first_attempt_fails() {
    let mut b = bench();
    b.home.somebody_plays_radio();
    b.home.set_reachable(OFFICE_IP, false);
    b.start();
    b.home.set_reachable(OFFICE_IP, true);
    b.play(8.0);
    assert!(b.promoted());
    assert!(b.ctx.http_port.load(Relaxed) == 7099 && !b.w.features.blamed().contains(&Refresh));
}
