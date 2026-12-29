//! One session: the speaker of a room plays our stream, from borrowing it to giving it back.
//!
//! Sequence (reimplemented from thomasdye12/AirConnect-Sonos):
//!   1. reserve the receiver, stop it, take it out of a foreign group if necessary, remember what it was doing
//!   2. borrow a stopped speaker as helper or share one (helper.rs), mute both, join the receiver to the helper
//!   3. ChangeTransportSettings: the receiver takes time and audio from us instead
//!   4. after 3 s: BecomeGroupCoordinator, the receiver leads itself (promotion.rs); give the helper back
//!   5. at the end: give the receiver back
//!
//! A session belongs to the thread of its room (mod.rs), so nothing here needs a lock.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use crate::audio::encoder::Format;
use crate::audio::frames::Frames;
use crate::audio::protocol as proto;
use crate::audio::ring::Ring;
use crate::audio::{Audio, Target};
use crate::report::events::Kind;
use crate::report::room::{Counters, Formats};
use crate::room::context::Context;
use crate::room::features::{Feature, Features};
use crate::room::helper::Helper;
use crate::room::promotion::Promotion;
use crate::room::radio::Change;
use crate::room::refresh::Refresh;
use crate::room::volume::{map_volume, tell_shairport, unmap_volume, Knob};
use crate::speakers::plan::Player;
use crate::speakers::registry::Reservation;
use crate::speakers::snapshot::{receiver_in_use, Snapshot};
use crate::speakers::soap::Result;
use crate::track::nowplaying::NowPlaying;

const PROMOTE_DELAY_S: f64 = 3.0; // title and cover are known by then; not necessary for the speaker
const SLOW_S: f64 = 3.0; // a start says what it waited for if a step took longer than this
const VOLUME_RETRY_S: f64 = 3.0; // after a volume the speaker did not take ...
const VOLUME_TRIES: u32 = 5; // ... so often in all
const VOLUME_SETTLED_S: f64 = 1.0; // after we have set it, reports of the speaker may still be about earlier ones
const VOLUME_BACK_S: f64 = 3.0; // so long a volume may be on its way to the sender and back
const SUBSCRIBED_S: u32 = 600; // ... renewed after half of it
const CLOCK_IDLE_S: f64 = 5.0; // it asks every 2 s
const HIDDEN_PAUSE_S: f64 = 5.0; // a closed port is noticed about once a second
const LOOK_S: f64 = 1.0;
const PLAY_AGAIN_S: f64 = 2.0;
const PAUSED_THERE_S: f64 = 300.0;
const SUBSCRIBE_RETRY_S: f64 = 60.0;

/// What stays while sessions come and go.
pub struct RoomParts {
    pub player: Player,
    pub ring: Arc<Ring>,
    pub frames: Arc<Frames>,
    pub meta: Arc<NowPlaying>,
    pub knob: Knob,
}

pub struct Session {
    pub(crate) ctx: Arc<Context>,
    pub(crate) room: Arc<RoomParts>,
    // the receiver, in the order it becomes known
    reservation: Option<Reservation>,
    pub(crate) ip: Option<Ipv4Addr>,
    pub(crate) before: Option<Snapshot>,
    pub(crate) helper: Option<Helper>,
    helper_uuid: String,
    pub(crate) audio: Option<Box<dyn Audio>>,
    pub formats: Formats,
    /// the song during which the radio was busy last
    busy_song: String,
    pub promotion: Promotion,
    pub refresh: Refresh,
    /// the AirPlay volume last sent to the speaker
    volume_db: Option<f64>,
    /// it failed: how often so far, and when to try again
    volume_failed: Option<(u32, f64)>,
    volume_set_at: f64,
    /// a volume of the speaker, on its way to the sender since
    volume_back: Option<(f64, f64)>,
    /// for the reports of the speaker, and when to ask for them again
    subscriptions: [Option<String>; 2],
    subscribe_at: f64,
    /// what the speaker reported last
    plays: bool,
    sender_plays: bool,
    /// a key there has paused it, and what the sender shall do
    pressed: bool,
    key_wants_play: bool,
    /// when to ask the speaker again whether it is paused
    look_at: f64,
    /// it was paused, but says that it plays: until then a refused packet proves the pause
    hidden_pause_until: f64,
    pub key: Key,
    /// The speaker takes no audio any more: only a new session helps.
    pub deaf: bool,
    /// It was paused by its button and has left AirPlay, the other rooms play on: give it back.
    pub left: bool,
}

/// The button of the speaker; goes on with the next session.
#[derive(Clone, Copy, Default)]
pub struct Key {
    /// when it was pressed, until the sender plays again
    at: Option<f64>,
    /// when the sender was told to play
    play_at: Option<f64>,
}

/// What is needed after a session to tell whether somebody else has used its speaker since.
pub struct Past {
    ip: Ipv4Addr,
    uuid: String,
    slug: String,
    own: [String; 2],
}

impl Past {
    /// Somebody else has used the receiver since we stopped it.
    pub fn taken(&self, ctx: &Context) -> bool {
        let own = [self.own[0].as_str(), &self.own[1]];
        if !receiver_in_use(&*ctx.speakers, self.ip, &proto::stream_uri(&self.uuid), &own) {
            return false;
        }
        log!("[{}] receiver {} plays something else now -> leaving it alone", self.slug, self.ip);
        ctx.snapshots.forget(&self.uuid);
        true
    }
}

pub struct Closed {
    /// The receiver played something else by then.
    pub taken: bool,
    pub past: Option<Past>,
}

impl Session {
    pub fn new(ctx: Arc<Context>, room: Arc<RoomParts>) -> Self {
        Session {
            ctx,
            room,
            reservation: None,
            ip: None,
            before: None,
            helper: None,
            helper_uuid: String::new(),
            audio: None,
            formats: Formats::default(),
            busy_song: String::new(),
            promotion: Promotion::Due(f64::MAX),
            refresh: Refresh::default(),
            volume_db: None,
            volume_failed: None,
            volume_set_at: 0.0,
            volume_back: None,
            subscriptions: [None, None],
            subscribe_at: 0.0,
            plays: false,
            sender_plays: true,
            pressed: false,
            key_wants_play: false,
            look_at: 0.0,
            hidden_pause_until: 0.0,
            key: Key::default(),
            deaf: false,
            left: false,
        }
    }

    // ---- opening ----

    /// `own_helper`: do not share one, if possible. After an error close() gives back what was borrowed so far. `alive`: AirPlay still wants the room.
    pub fn open(&mut self, own_helper: bool, alive: &dyn Fn() -> bool) -> Result<()> {
        let begin = self.ctx.now();
        let ip = self.take_receiver(alive)?;
        let ready = self.ctx.now();
        let refused = RefCell::new(BTreeMap::new());
        let usable = |uuid: &str, lent: bool| match self.not_usable_as_helper(uuid, lent) {
            None => true,
            Some(why) => {
                refused.borrow_mut().insert(self.ctx.directory.name(uuid), why);
                false
            }
        };
        let in_use = |uuid: &str| {
            if uuid != self.room.player.uuid {
                refused.borrow_mut().insert(self.ctx.directory.name(uuid), "in use".into());
            }
        };
        let helper = self.ctx.registry.find_helper(own_helper, self.ctx.helper_timeout(), &usable, &in_use, alive);
        let refused = refused.into_inner();
        let found = self.ctx.now();
        if found - begin > SLOW_S {
            let slug = &self.room.player.slug;
            let (receiver_s, helper_s) = (ready - begin, found - ready);
            log!("[{slug}] slow start: {receiver_s:.1}s for the receiver, {helper_s:.1}s for a helper, not usable: {refused:?}");
        }
        let helper = helper.ok_or_else(|| format!("no free helper (stopped + standalone), not usable: {refused:?}"))?;
        let helper = Helper::borrow(&self.ctx, helper, own_helper)?;
        self.helper_uuid = helper.uuid().into();
        let (name, helper_ip, plays) = (helper.name.clone(), helper.ip, helper.plays());
        self.helper = Some(helper);
        if !alive() {
            return Err("aborted".into());
        }
        if !plays {
            self.ctx.speakers.set_mute(helper_ip, true)?;
        }
        let port = self.start_stream(ip)?;
        let now = self.ctx.now();
        // after the button the title is known already, and a press reaches the helper as long as the speaker is in its group
        let at_once = plays || self.key.at.is_some();
        self.promotion = Promotion::Due(if at_once { now } else { now + PROMOTE_DELAY_S });
        let slug = &self.room.player.slug;
        log!("[{slug}] session up in {:.1}s (receiver {ip}, {} {name} {helper_ip}, clock port {port})", now - begin, if plays { "playing helper" } else { "helper" });
        Ok(())
    }

    /// Why this speaker cannot be the helper now, `None` if it can. `lent`: it helps other rooms already.
    fn not_usable_as_helper(&self, uuid: &str, lent: bool) -> Option<String> {
        let Some(ip) = self.ctx.directory.ip(uuid) else { return Some("address unknown".into()) };
        match self.ctx.speakers.transport_state(ip) {
            Ok(state) if state == "STOPPED" => {}
            Ok(state) => return Some(state),
            Err(e) => return Some(e.to_string()),
        }
        match self.ctx.speakers.group_state(ip, uuid) {
            Ok(state) if state.standalone || lent => None,
            Ok(_) => Some("in a group".into()),
            Err(e) => Some(e.to_string()),
        }
    }

    /// Stop the receiver, take it out of a foreign group and remember what it was doing.
    fn take_receiver(&mut self, alive: &dyn Fn() -> bool) -> Result<Ipv4Addr> {
        let (ctx, uuid, slug) = (&self.ctx, &self.room.player.uuid, &self.room.player.slug);
        let reservation = ctx.registry.reserve(uuid, ctx.helper_timeout(), alive);
        self.reservation = Some(reservation.ok_or("receiver busy (timeout) or aborted")?);
        let ip = ctx.directory.resolve(&*ctx.speakers, uuid).ok_or("receiver IP unknown")?;
        self.ip = Some(ip);
        let _ = ctx.speakers.stop(ip); // refused if nothing is loaded
        if !ctx.speakers.group_state(ip, uuid)?.standalone {
            log!("[{slug}] receiver is member of a foreign group -> detaching");
            ctx.speakers.leave_group(ip)?;
            ctx.wait_until(|| ctx.speakers.group_state(ip, uuid).is_ok_and(|state| state.standalone), || {});
            let _ = ctx.speakers.stop(ip);
        }
        self.before = Some(ctx.snapshots.take(&*ctx.speakers, uuid, ip)?);
        Ok(ip)
    }

    /// Join the receiver to the helper, but have it take time and audio from us.
    fn start_stream(&mut self, ip: Ipv4Addr) -> Result<u16> {
        let (ctx, player) = (self.ctx.clone(), self.room.player.clone());
        let members = self.before.iter().flat_map(|b| &b.members);
        let bonded: Vec<Ipv4Addr> = members.filter_map(|uuid| ctx.directory.ip(uuid)).filter(|&b| b != ip).collect();
        if !bonded.is_empty() {
            log!("[{}] bonded speakers get the audio, too: {bonded:?}", player.slug);
        }
        let (ring, frames) = (self.room.ring.clone(), self.room.frames.clone());
        let target = Target { slug: &player.slug, airplay_name: &player.airplay_name, ip, bonded, ring, frames };
        let audio = self.audio.insert(ctx.audio.open(target).map_err(|e| format!("audio: {e}"))?);
        let port = audio.clock_port();
        let joined = format!("x-rincon:{}", self.helper_uuid);
        ctx.speakers.set_mute(ip, true)?;
        ctx.speakers.set_uri(ip, &joined, "")?;
        let transport = proto::transport_settings(&ctx.local_ip.to_string(), port, &self.helper_uuid);
        ctx.speakers.change_transport(ip, &transport, &joined)?;
        let setting = ctx.config.get().format;
        let (format, _) = self.ctx.radio.format(setting, self.room.meta.source(), ctx.now());
        audio.set_format(format, setting.is_none());
        audio.start().map_err(|e| format!("audio: {e}"))?;
        self.set_room_volume(ip, self.room.meta.volume_db());
        Ok(port)
    }

    // ---- while it plays ----

    /// Called 10 times a second.
    pub fn tick(&mut self, features: &Features, now: f64) {
        self.follow_volume();
        self.follow_speaker(now);
        self.follow_format(now);
        if matches!(self.promotion, Promotion::Due(at) if now >= at) {
            self.refresh.sent = self.room.meta.track(); // before it: a track that changes meanwhile is sent afterwards
            self.promotion = self.run_promotion(features);
            if matches!(self.promotion, Promotion::Accepted(_)) {
                self.ctx.registry.set_playing(&self.room.player.uuid, true);
            }
            if let Some(helper) = self.helper.take() {
                let (ctx, room) = (self.ctx.clone(), self.room.clone());
                helper.separate(&ctx, &room.player.slug, &room.player.uuid, || self.follow_volume());
                helper.release(&ctx, &room.player.slug);
            }
        }
    }

    /// The latest position of the slider, however far it moved while the speaker answered.
    pub fn follow_volume(&mut self) {
        let (db, Some(ip)) = (self.room.meta.volume_db(), self.ip) else { return };
        if let (Some((sent, at)), Some(now)) = (self.volume_back, db) {
            let max = self.volume_max();
            if self.ctx.now() - at > VOLUME_BACK_S {
                self.volume_back = None;
            } else if db != self.volume_db && map_volume(sent, max) == map_volume(now, max) {
                (self.volume_back, self.volume_db) = (None, db); // the speaker has it already
            }
        }
        let changed = db != self.volume_db;
        if changed {
            self.volume_failed = None;
        }
        if changed || self.volume_failed.is_some_and(|(n, at)| n < VOLUME_TRIES && self.ctx.now() >= at) {
            self.set_room_volume(ip, db);
        }
    }

    /// Something was done at the speaker itself, by its buttons or the Sonos app: tell the sender.
    fn follow_speaker(&mut self, now: f64) {
        let (Promotion::Accepted(_), Some(ip)) = (&self.promotion, self.ip) else { return };
        if now >= self.subscribe_at {
            self.subscribe(ip, now);
        }
        self.follow_keys(now);
        let Some(db) = self.volume_db else { return };
        if self.volume_failed.is_some() || self.volume_back.is_some() || now - self.volume_set_at < VOLUME_SETTLED_S {
            return;
        }
        let max = self.volume_max();
        let ours = map_volume(db, max);
        let Some(theirs) = self.room.knob.take().map(|reported| reported.or(ours)) else { return };
        let new = unmap_volume(theirs, max);
        if map_volume(new, max) != ours && self.tell_sender(&format!("{new:.3}"), &format!("volume {ours:?} -> {theirs:?}")) {
            self.volume_back = Some((new, now));
        }
    }

    /// Paused at the speaker: the others would play on, and this one be silent until the next song. So the sender pauses,
    /// or without `follow_speaker` only this room leaves AirPlay.
    /// The speaker closes its port for the audio then, and reports nothing when somebody wants it to play again. So it gets a new
    /// session as soon as the sender has paused: it plays silence, and the next press is a pause again, which starts the sender.
    fn follow_keys(&mut self, now: f64) {
        let Promotion::Accepted(accepted) = &self.promotion else { return };
        let has_source = accepted.source.is_some(); // without one it always reports to be paused
        let reported = self.room.knob.take_plays();
        // Pressed just when the title of the next song was sent: that makes it report to play again, but the port stays closed.
        if self.plays && reported == Some((true, true)) {
            self.hidden_pause_until = now + HIDDEN_PAUSE_S;
        }
        let hidden = now < self.hidden_pause_until && self.audio.as_ref().is_some_and(|audio| audio.refused());
        let reported = if hidden { Some((true, false)) } else { reported.map(|(plays, _)| (self.plays, plays)) };
        if let Some((played, plays)) = reported.or_else(|| self.paused_unreported(now).then_some((true, false))) {
            if has_source && !self.pressed && !self.deaf && played && !plays && !self.ctx.config.get().follow_speaker {
                self.left = self.tell_sender("leave", "pause, only this room");
            } else if has_source && !self.pressed && !self.deaf && played && !plays {
                let wanted = !self.sender_plays;
                (self.pressed, self.key_wants_play) = (true, wanted);
                self.hidden_pause_until = 0.0;
                self.key = Key { at: Some(now), play_at: wanted.then_some(now) };
                let word = if wanted { "play" } else { "pause" };
                self.tell_sender(word, word);
            }
            self.plays = plays;
        }
        // a sender that does not pause: silent, as somebody wants it, until the next song
        if !self.pressed || (!self.key_wants_play && self.sender_plays) {
            return;
        }
        (self.pressed, self.deaf) = (false, true);
    }

    /// Its report can get lost. A paused speaker refuses the audio, or no longer asks for the time: then look.
    fn paused_unreported(&mut self, now: f64) -> bool {
        let (Some(ip), Some(audio), Promotion::Accepted(accepted)) = (self.ip, &self.audio, &self.promotion) else { return false };
        let asked = now - audio.last_clock_request().max(accepted.at) < CLOCK_IDLE_S;
        if self.pressed || self.deaf || now < self.look_at || (asked && !audio.refused()) {
            return false;
        }
        self.look_at = now + LOOK_S;
        self.ctx.speakers.transport_state(ip).is_ok_and(|state| state == "PAUSED_PLAYBACK")
    }

    /// Whether AirPlay plays. In a pause the phone only stops sending; shairport-sync reports the end when it disconnects.
    pub fn follow_sender(&mut self, wanted: bool) {
        self.sender_plays = wanted && self.counters().is_some_and(|c| !c.no_sound);
        if self.sender_plays && !self.pressed {
            self.key = Key::default();
        }
        // an iPhone disconnects 10 s after a pause; a play that comes just then is lost
        if self.key.play_at.is_some_and(|at| self.ctx.now() - at > PLAY_AGAIN_S) {
            self.key.play_at = None;
            self.tell_sender("play", "play, no sound yet");
        }
    }

    /// After a pause at the speaker the session is kept until then, so that it can go on.
    pub fn kept_until(&self) -> Option<f64> {
        self.key.at.map(|at| at + PAUSED_THERE_S)
    }

    fn tell_sender(&self, line: &str, what: &str) -> bool {
        let slug = &self.room.player.slug;
        let told = tell_shairport(&self.ctx.data_dir.join("volume").join(format!("{slug}.pipe")), line);
        match &told {
            Ok(()) => log!("[{slug}] at the speaker: {what}, telling the sender"),
            Err(e) => log!("[{slug}] at the speaker: {what}, but shairport-sync does not listen: {e}"),
        }
        told.is_ok()
    }

    fn subscribe(&mut self, ip: Ipv4Addr, now: f64) {
        let (ctx, slug) = (&self.ctx, &self.room.player.slug);
        let port = ctx.http_port.load(Relaxed);
        self.subscribe_at = now + SUBSCRIBE_RETRY_S;
        if port == 0 {
            return;
        }
        if self.subscriptions == [None, None] {
            self.room.knob.listen_to(Some(ip));
        }
        let callback = format!("http://{}:{port}/speaker/{slug}", ctx.local_ip);
        let mut all = true;
        for (service, sid) in ["RenderingControl", "AVTransport"].into_iter().zip(&mut self.subscriptions) {
            *sid = match ctx.speakers.subscribe(ip, service, sid.as_deref(), &callback, SUBSCRIBED_S) {
                Ok(sid) => Some(sid),
                Err(e) => {
                    log!("[{slug}] the speaker does not report what is done there: {e}");
                    all = false;
                    None
                }
            };
        }
        if all {
            self.subscribe_at = now + f64::from(SUBSCRIBED_S) / 2.0;
        }
    }

    fn volume_max(&self) -> i64 {
        self.ctx.config.get().room(&self.room.player.slug).volume_max
    }

    /// The source may change with every song, the radio at any time. Down to AAC at once, back only with the next song: so the format
    /// does not go up and down, and nobody hears the change.
    fn follow_format(&mut self, now: f64) {
        let Some(audio) = &self.audio else { return };
        let (ctx, setting) = (&self.ctx, self.ctx.config.get().format);
        if setting.is_none() {
            let count = audio.counters();
            let change = if audio.overloaded() {
                ctx.radio.congested(now)
            } else {
                ctx.radio.count(&self.room.player.uuid, count.packets, count.again, now)
            };
            match change {
                Some(Change::Busy) if !ctx.radio.aac => ctx.events.add(Kind::Warning, "", "", "radio congested, no AAC encoder to reduce the load"),
                Some(Change::Calm) if !ctx.radio.aac => ctx.events.add(Kind::Good, "", "", "radio recovered"),
                Some(Change::Busy) => ctx.events.add(Kind::Warning, "", "", "radio congested, all rooms switch to AAC until it recovers"),
                Some(Change::Calm) => ctx.events.add(Kind::Good, "", "", "radio recovered, each room returns to its own format with the next song"),
                None => {}
            }
        }
        let received = self.room.meta.source();
        let (mut sent, mut radio_busy) = ctx.radio.format(setting, received, now);
        if radio_busy {
            self.busy_song = self.room.meta.track().title;
        } else if self.formats.radio_busy && setting.is_none() && sent == Format::Alac {
            let song = self.room.meta.track().title;
            if song.is_empty() || song == self.busy_song {
                (sent, radio_busy) = (Format::Aac, true);
            }
        }
        audio.set_format(sent, setting.is_none());
        self.formats = Formats { received, sent, unchanged: audio.passes(), radio_busy };
    }

    /// At the beginning the receiver is still muted by us. Without an AirPlay volume it gets back what it had.
    fn set_room_volume(&mut self, ip: Ipv4Addr, db: Option<f64>) {
        self.volume_db = db;
        self.volume_back = None; // the slider was moved meanwhile, that counts
        let result = match (db, &self.before) {
            (Some(db), _) => self.set_airplay_volume(ip, db),
            (None, Some(before)) => {
                let speakers = &self.ctx.speakers;
                speakers.set_mute(ip, before.mute).and_then(|()| speakers.set_volume(ip, before.volume))
            }
            (None, None) => Ok(()),
        };
        self.volume_set_at = self.ctx.now();
        let tries = self.volume_failed.map_or(0, |(n, _)| n) + 1;
        self.volume_failed = result.is_err().then(|| (tries, self.ctx.now() + VOLUME_RETRY_S));
        if let Err(e) = result {
            log!("[{}] volume ({tries}/{VOLUME_TRIES}): {e}", self.room.player.slug);
        }
    }

    fn set_airplay_volume(&self, ip: Ipv4Addr, db: f64) -> Result<()> {
        let volume = map_volume(db, self.volume_max());
        if let Some(volume) = volume {
            self.ctx.speakers.set_volume(ip, volume)?;
        }
        self.ctx.speakers.set_mute(ip, volume.is_none())
    }

    pub fn last_clock_request(&self) -> f64 {
        self.audio.as_ref().map_or(0.0, |a| a.last_clock_request())
    }

    pub fn receiver_hangs(&self, now: f64) -> bool {
        self.audio.as_ref().is_some_and(|a| a.receiver_hangs(now))
    }

    pub fn overloaded(&self) -> bool {
        self.audio.as_ref().is_some_and(|a| a.overloaded())
    }

    pub fn capture(&self, seconds: f64) {
        if let Some(audio) = &self.audio {
            audio.capture(seconds);
        }
    }

    pub fn counters(&self) -> Option<Counters> {
        self.audio.as_ref().map(|a| a.counters())
    }

    pub fn stats(&self) -> String {
        self.audio.as_ref().map_or("(not established)".into(), |a| a.stats(self.ctx.now()))
    }

    /// What was used when, for the search for the reason if the speaker falls silent.
    pub fn used(&self) -> Vec<(Feature, f64)> {
        let mut used = Vec::new();
        if let Promotion::Accepted(accepted) = &self.promotion {
            used.extend(accepted.source.map(|source| (source, accepted.at)));
        }
        used.extend(self.refresh.ok_at.map(|at| (Feature::Refresh, at)));
        used
    }

    // ---- closing ----

    fn past(&self) -> Option<Past> {
        self.before.as_ref()?;
        let source = match &self.promotion {
            Promotion::Accepted(accepted) => accepted.source_uuid.clone(),
            _ => String::new(),
        };
        let Player { uuid, slug, .. } = self.room.player.clone();
        Some(Past { ip: self.ip?, uuid, slug, own: [source, self.helper_uuid.clone()] })
    }

    /// Give the speakers back.
    pub fn close(mut self) -> Closed {
        // while it joins the helper, it is still in our hands
        let joining = self.audio.is_some() && !matches!(self.promotion, Promotion::Accepted(_));
        self.ctx.registry.set_playing(&self.room.player.uuid, false);
        self.audio = None; // nothing is sent any more
        self.room.knob.listen_to(None);
        let past = self.past();
        let taken = !joining && past.as_ref().is_some_and(|p| p.taken(&self.ctx));
        let Player { slug, uuid, .. } = &self.room.player;
        if let (Some(before), Some(ip), false) = (&self.before, self.ip, taken) {
            self.ctx.snapshots.restore(&*self.ctx.speakers, slug, uuid, ip, before);
        }
        if let Some(helper) = self.helper.take() {
            helper.release(&self.ctx, slug);
        }
        Closed { taken, past }
    }
}
