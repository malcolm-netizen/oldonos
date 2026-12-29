//! Which rooms run: sets up a room for every player the search has found, changes and removes them.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::report::events::Kind;
use crate::report::songs::Songs;
use crate::room::Room;
use crate::room::context::Context;
use crate::room::session::RoomParts;
use crate::room::volume::Knob;
use crate::service::allocations::Allocations;
use crate::service::child::Child;
use crate::service::hook_files::HookFiles;
use crate::service::pipes::PipeReader;
use crate::service::settings_page::{Zone, Zones};
use crate::speakers::discovery::Discovery;
use crate::speakers::plan::Player;
use crate::speakers::topology::Topology;
use crate::time::lock;
use crate::track::http_server::{RoomView, Rooms};
use crate::track::metadata::Parser;
use crate::track::nowplaying::NowPlaying;
use crate::util::slugify;

/// The title may come this long before the first sound.
const EARLY_TITLE_S: f64 = 15.0;
/// Successful searches a speaker must be missing in before its room is removed.
const MISS_LIMIT: u32 = 3;

pub struct Running {
    room: Room,
    files: HookFiles,
    readers: Vec<PipeReader>,
    shairport: Child,
}

impl Running {
    /// Everything has ended: ports and pipes are free.
    fn is_gone(&mut self) -> bool {
        self.shairport.reap() && self.room.is_finished() && self.readers.iter().all(PipeReader::is_finished)
    }
}

type Launcher = Box<dyn Fn(&Player, i64) -> io::Result<Child>>;

pub struct Players {
    ctx: Arc<Context>,
    /// makes the shairport-sync of a player
    launcher: Launcher,
    allocations: Allocations,
    running: BTreeMap<String, Running>,
    /// for the other threads
    pub rooms: Rooms,
    /// all speakers with a name, for the settings page
    pub zones: Zones,
    /// that should run
    desired: BTreeMap<String, Player>,
    /// to remove or change once their session has ended
    deferred: HashSet<String>,
    /// consecutive successful searches without the speaker
    misses: HashMap<String, u32>,
    ending: HashMap<String, Running>,
    songs: Songs,
    /// speakers without a player and why, for the user
    left_out: Vec<(String, String)>,
}

impl Players {
    pub fn new(ctx: Arc<Context>, launcher: Launcher) -> Self {
        let max_rooms = ctx.config.at_start.max_rooms;
        let allocations = Allocations::new(&ctx.data_dir.join("state/allocations.json"), max_rooms);
        Players {
            ctx,
            launcher,
            allocations,
            running: BTreeMap::new(),
            rooms: Rooms::default(),
            zones: Zones::default(),
            desired: BTreeMap::new(),
            deferred: HashSet::new(),
            misses: HashMap::new(),
            ending: HashMap::new(),
            songs: Songs::default(),
            left_out: Vec::new(),
        }
    }

    /// Turn the result of a search into the players that should run.
    ///
    /// - It is unknown who has AirPlay: keep the present players (at the first start there are none: use the result).
    /// - A room whose speaker is missing is kept until it was missing MISS_LIMIT times in a row. A search the user asked for does
    ///   not count: a few of them in a row would remove a speaker that only restarts.
    pub fn apply(&mut self, found: Discovery, asked_for: bool) {
        let Discovery { plan, topology, native_unknown, .. } = found;
        self.ctx.directory.update(&topology);
        self.ctx.registry.set_order(plan.helpers);
        self.remember_zones(&topology, &plan.native);
        self.ctx.registry.set_native(plan.native);
        self.ctx.registry.set_wired(topology.members().filter(|m| m.wired).map(|m| m.uuid.clone()).collect());
        if native_unknown.is_some() && !self.running.is_empty() {
            return;
        }
        let skipped = plan.skipped.iter().filter_map(|(uuid, why)| Some((topology.member(uuid)?, why)));
        self.left_out = skipped
            .filter(|(m, _)| m.visible())
            .map(|(m, why)| (m.zone_name.clone(), why.split(" (").next().unwrap_or(why).to_string()))
            .collect();
        self.desired = plan.players.into_iter().map(|p| (p.slug.clone(), p)).collect();
        for (slug, running) in &self.running {
            let player = &running.room.parts.player;
            // visible: excluded, renamed or with AirPlay now
            if self.desired.contains_key(slug) || topology.member(&player.uuid).is_some_and(|m| m.visible()) {
                self.misses.remove(slug);
                continue;
            }
            let misses = self.misses.entry(slug.clone()).or_default();
            *misses += u32::from(!asked_for);
            if *misses < MISS_LIMIT {
                log!("[{slug}] speaker missing from the topology ({misses}/{MISS_LIMIT}) -> keeping the player");
                self.desired.insert(slug.clone(), player.clone());
            }
        }
        self.reconcile();
    }

    fn remember_zones(&self, topology: &Topology, native: &HashSet<String>) {
        let mut zones: Vec<Zone> = Vec::new();
        for m in topology.members().filter(|m| m.visible() && !m.is_zone_bridge) {
            // the description may be missing in this search
            let model = self.ctx.directory.get(&m.uuid).map_or(String::new(), |m| m.model().into());
            // two rooms with the same name are one in the settings, too
            if !zones.iter().any(|z| slugify(&z.name) == slugify(&m.zone_name)) {
                zones.push(Zone { name: m.zone_name.clone(), model, native: native.contains(&m.uuid) });
            }
        }
        zones.sort_by_key(|z| z.name.to_lowercase());
        *lock(&self.zones) = zones;
    }

    pub fn serve_hooks(&mut self) {
        self.running.values_mut().for_each(|r| r.files.serve(&r.room.control));
    }

    /// Rooms that play, also those that try to again, and their songs: key, name, song
    fn songs(&self) -> Vec<(String, String, Option<String>)> {
        let now = self.ctx.now();
        let of_room = |(slug, r): (&String, &Running)| {
            let summary = r.room.control.report.summary(now);
            let song = r.room.parts.meta.song(summary.since? - EARLY_TITLE_S).filter(|_| summary.playing);
            Some((slug.clone(), r.room.parts.player.label(), song))
        };
        self.running.iter().filter_map(of_room).collect()
    }

    /// For `oldonos --status`
    pub fn status(&mut self) -> Value {
        let (now, songs) = (self.ctx.now(), self.songs());
        let mut rooms = Vec::new();
        for (slug, player) in &self.desired {
            let ip = self.ctx.directory.ip(&player.uuid).or(player.ip).map_or(String::new(), |ip| ip.to_string());
            let mut out = json!({"name": player.label(), "ip": ip, "kind": Kind::Warning.name(), "state": "starting", "playing": false});
            let running = self.running.get_mut(slug);
            if let Some(r) = running.and_then(|r| r.shairport.alive().then_some(r)) {
                let s = r.room.control.report.summary(now);
                let song = songs.iter().find(|(key, _, _)| key == slug).and_then(|(_, _, song)| song.clone());
                (out["kind"], out["state"], out["playing"]) = (s.kind.name().into(), s.text.into(), s.playing.into());
                (out["mbit"], out["song"]) = (s.mbit.into(), song.into());
                out["received"] = s.formats.received.map(|source| source.to_string()).into();
                out["unchanged"] = s.formats.unchanged.into();
                (out["sent"], out["radio_busy"]) = (s.formats.sent.name().into(), s.formats.radio_busy.into());
                out["buffer_ms"] = s.count.buffer_ms.into();
                (out["packets"], out["again"]) = (s.count.packets.into(), s.count.again.into());
            }
            rooms.push(out);
        }
        let left_out: Vec<Value> = self.left_out.iter().map(|(name, why)| json!({"name": name, "why": why})).collect();
        json!({"rooms": rooms, "left_out": left_out})
    }

    pub fn every_second(&mut self) {
        for (who, song) in self.songs.update(&self.songs()) {
            self.ctx.events.add(Kind::Song, &who, "", &song);
        }
        for r in self.running.values_mut() {
            if r.shairport.maybe_restart() {
                r.room.control.stop(); // it can no longer tell us; the iPhone starts again if it wants to
            }
        }
        self.ending.retain(|_, r| !r.is_gone());
        if !self.deferred.is_empty() || self.desired.keys().any(|slug| !self.running.contains_key(slug)) {
            self.reconcile();
        }
    }

    /// Bring the rooms in line with `desired`; every_second() repeats it until everything is done.
    fn reconcile(&mut self) {
        let mut remove = Vec::new();
        for (slug, running) in &self.running {
            let (old, new) = (&running.room.parts.player, self.desired.get(slug));
            if new.is_some_and(|new| (&new.uuid, &new.airplay_name) == (&old.uuid, &old.airplay_name)) {
                self.deferred.remove(slug);
            } else if !running.room.control.busy() {
                remove.push(slug.clone());
            } else if self.deferred.insert(slug.clone()) {
                let what = if new.is_some() { "changed" } else { "no longer a player" };
                log!("[{slug}] {what}, but a session is active -> deferred");
            }
        }
        remove.iter().for_each(|slug| self.remove(slug));
        let is_new = |slug: &&String| !self.running.contains_key(*slug) && !self.ending.contains_key(*slug);
        let missing: Vec<Player> =
            self.desired.keys().filter(is_new).filter_map(|slug| self.desired.get(slug)).cloned().collect();
        if missing.is_empty() {
            return;
        }
        let indices = self.allocations.assign(self.desired.keys().map(String::as_str));
        if let Err(e) = self.allocations.save() {
            log!("allocations: cannot save: {e}");
        }
        for player in missing {
            let Some(&index) = indices.get(&player.slug) else { continue };
            let slug = player.slug.clone();
            if let Err(e) = self.add(player, index) {
                log!("[{slug}] cannot add the player: {e}");
            }
        }
    }

    fn add(&mut self, player: Player, index: i64) -> io::Result<()> {
        let (slug, dir) = (player.slug.clone(), &self.ctx.data_dir);
        let mut shairport = (self.launcher)(&player, index)?;
        let meta = Arc::new(NowPlaying::new(self.ctx.time.clone()));
        let parts = Arc::new(RoomParts { player, ring: Arc::default(), frames: Arc::default(), knob: Knob::default(), meta });
        let (ring, frames, meta, mut parser) = (parts.ring.clone(), parts.frames.clone(), parts.meta.clone(), Parser::default());
        let pipe = |kind: &str| dir.join(kind).join(format!("{slug}.pipe"));
        let readers = vec![
            PipeReader::start(&pipe("pipes"), true, move |data| ring.put(data))?,
            PipeReader::start(&pipe("frames"), true, move |data| frames.put(data))?,
            PipeReader::start(&pipe("meta"), false, move |data| parser.feed(data, |item| meta.handle(item)))?,
        ];
        let room = Room::start(self.ctx.clone(), parts.clone())?;
        let files = HookFiles::new(dir, &slug);
        shairport.start();
        self.ctx.registry.set_room(&parts.player.uuid, true);
        lock(&self.rooms).insert(slug.clone(), RoomView { parts, control: room.control.clone() });
        self.running.insert(slug, Running { room, files, readers, shairport });
        Ok(())
    }

    fn remove(&mut self, slug: &str) {
        let Some(mut running) = self.running.remove(slug) else { return };
        log!("[{slug}] removing player");
        lock(&self.rooms).remove(slug);
        self.ctx.registry.set_room(&running.room.parts.player.uuid, false);
        running.shairport.terminate();
        running.room.control.shut_down();
        running.readers.iter().for_each(PipeReader::stop);
        self.ending.insert(slug.into(), running);
        self.deferred.remove(slug);
        self.misses.remove(slug);
    }

    /// Tell all rooms to give their speakers back; -> false while some are not finished.
    pub fn close_sessions(&self) -> bool {
        self.running.values().for_each(|r| r.room.control.shut_down());
        self.running.values().all(|r| r.room.is_finished())
    }

    /// Ends all programs; -> false while some are still running.
    pub fn terminate(&mut self) {
        self.running.values_mut().for_each(|r| r.shairport.terminate());
    }

    pub fn reap(&mut self) -> bool {
        let all = self.running.values_mut().chain(self.ending.values_mut());
        all.map(|r| r.shairport.reap()).fold(true, |all, gone| all && gone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::tests::context;
    use crate::speakers::plan::Plan;
    use crate::speakers::topology::{Group, Member};
    use crate::time::tests::FakeTime;
    use crate::time::Time;
    use crate::track::nowplaying::tests::next_track;
    use crate::util::TempDir;
    use std::process::Command;
    use std::sync::Mutex;

    struct Bench {
        dir: TempDir,
        time: Arc<FakeTime>,
        ctx: Arc<Context>,
        players: Players,
        launched: Arc<Mutex<Vec<String>>>,
        broken: Arc<Mutex<Option<String>>>,
        asked_for: bool,
    }

    fn bench() -> Bench {
        let (dir, ctx, time) = context();
        for name in ["pipes", "frames", "meta"] {
            std::fs::create_dir(dir.0.join(name)).unwrap();
        }
        let (launched, broken) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(None)));
        let (list, bad) = (launched.clone(), broken.clone());
        let launcher = move |player: &Player, index: i64| {
            if lock(&bad).as_ref() == Some(&player.slug) {
                return Err(io::Error::other("disk full"));
            }
            lock(&list).push(format!("{} {index}", player.airplay_name));
            let mut command = Command::new("sleep");
            command.arg("60");
            Ok(Child::new(&player.slug, command))
        };
        let players = Players::new(ctx.clone(), Box::new(launcher));
        Bench { dir, time, ctx, players, launched, broken, asked_for: false }
    }

    fn player(slug: &str, name: &str) -> Player {
        let uuid = format!("RINCON_{slug}");
        Player { slug: slug.into(), uuid, zone_name: slug.into(), airplay_name: name.into(), ip: None, with_sub: false, model: String::new() }
    }

    impl Bench {
        /// The search found these players and, besides them, these visible speakers.
        fn apply(&mut self, players: &[Player], others: &[&str], native_unknown: bool) {
            let member = |uuid: String| Member { uuid, ..Member::default() };
            let members: Vec<Member> =
                players.iter().map(|p| member(p.uuid.clone())).chain(others.iter().map(|u| member(u.to_string()))).collect();
            let plan = Plan { players: players.to_vec(), ..Plan::default() };
            let topology = Topology { groups: vec![Group { members, ..Group::default() }] };
            let native_unknown = native_unknown.then(|| "?".to_string());
            self.players.apply(Discovery { plan, topology, local_ip: self.ctx.local_ip, native_unknown }, self.asked_for);
        }
        fn running(&self) -> Vec<&str> {
            assert_eq!(lock(&self.players.rooms).keys().collect::<Vec<_>>(), self.players.running.keys().collect::<Vec<_>>());
            self.players.running.keys().map(String::as_str).collect()
        }
        fn launched(&self) -> Vec<String> {
            lock(&self.launched).clone()
        }
        fn until_ended(&mut self) {
            let begin = std::time::Instant::now();
            while !self.players.ending.is_empty() {
                assert!(begin.elapsed().as_secs() < 4, "takes too long");
                self.players.every_second();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.players.close_sessions();
            self.players.terminate();
            self.players.running.values().for_each(|r| r.readers.iter().for_each(PipeReader::stop));
        }
    }

    #[test]
    fn rooms_come_and_go() {
        let mut b = bench();
        let (a, c) = (player("a", "A"), player("c", "C"));
        b.apply(&[a.clone(), c.clone()], &[], false);
        assert_eq!((b.running(), b.launched()), (vec!["a", "c"], vec!["A 0".to_string(), "C 1".into()]));
        b.apply(&[a.clone(), player("b", "B"), c.clone()], &[], false); // found later: the others stay
        assert_eq!(b.launched()[2..], ["B 2"]);
        b.apply(&[a, c], &["RINCON_b"], false); // excluded, or with AirPlay now
        assert_eq!(b.running(), ["a", "c"]);
        b.until_ended();
        assert!(b.dir.0.join("state/allocations.json").exists());
    }

    #[test]
    fn missing_speaker_is_removed_after_three_searches_in_a_row() {
        let mut b = bench();
        let (a, c) = (player("a", "A"), player("c", "C"));
        let (both, one) = ([a.clone(), c.clone()], [c]);
        b.apply(&both, &[], false);
        b.apply(&one, &[], false);
        b.apply(&one, &[], false);
        b.apply(&both, &[], false); // there again: the count starts over
        b.apply(&one, &[], false);
        b.apply(&one, &[], false);
        b.asked_for = true;
        (0..5).for_each(|_| b.apply(&one, &[], false)); // by the user: does not count
        b.asked_for = false;
        assert_eq!((b.running(), b.launched().len()), (vec!["a", "c"], 2));
        b.apply(&one, &[], false);
        assert_eq!(b.running(), ["c"]);
    }

    #[test]
    fn unknown_airplay_changes_nothing_but_the_first_start() {
        let mut b = bench();
        b.apply(&[player("a", "A")], &[], true);
        b.apply(&[player("b", "B")], &[], true);
        assert_eq!(b.running(), ["a"]);
    }

    #[test]
    fn room_with_a_session_is_changed_later() {
        let mut b = bench();
        b.apply(&[player("a", "A")], &[], false);
        let control = b.players.running["a"].room.control.clone();
        control.start();
        b.apply(&[player("a", "New")], &[], false);
        b.players.every_second();
        assert_eq!((b.running(), b.launched().len()), (vec!["a"], 1));
        control.stop();
        b.time.advance(8.0);
        let begin = std::time::Instant::now();
        while control.busy() && begin.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        b.players.every_second();
        assert!(b.running().is_empty()); // the old one still has the ports
        b.until_ended();
        assert_eq!((b.running(), b.launched()), (vec!["a"], vec!["A 0".to_string(), "New 0".into()]));
    }

    #[test]
    fn room_ends_when_its_shairport_sync_has_crashed() {
        let mut b = bench();
        b.apply(&[player("a", "A")], &[], false);
        b.players.running["a"].room.control.start();
        let stopping = "[a] stop: grace period 8s";
        let logged = || crate::log::capture::take().iter().any(|line| line == stopping);
        b.players.every_second();
        assert!(!logged());
        let shairport = &mut b.players.running.get_mut("a").unwrap().shairport;
        shairport.terminate();
        while !shairport.reap() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        b.players.every_second();
        assert!(logged());
        b.players.every_second();
        assert!(!logged()); // once
    }

    #[test]
    fn status_and_songs() {
        let mut b = bench();
        b.apply(&[player("a", "A"), player("c", "C")], &["RINCON_x"], false);
        let left_out = |b: &mut Bench| b.players.status()["left_out"].clone();
        assert_eq!(left_out(&mut b), json!([])); // not in the plan
        b.players.left_out = vec![("Kitchen".into(), "native AirPlay".into())];
        assert_eq!(left_out(&mut b), json!([{"name": "Kitchen", "why": "native AirPlay"}]));
        assert_eq!(b.players.status()["rooms"][0]["state"], "ready");
        let running = &b.players.running["a"].room;
        next_track(&running.parts.meta, "Of yesterday");
        b.time.advance(1000.0);
        running.control.report.playing(None, b.time.monotonic());
        let songs = |b: &mut Bench| {
            (0..2).for_each(|_| b.players.every_second());
            b.ctx.events.tail.last(99).0.into_iter().filter(|e| e.kind == Kind::Song).map(|e| e.text).collect::<Vec<_>>()
        };
        assert!(songs(&mut b).is_empty());
        next_track(&b.players.running["a"].room.parts.meta, "New");
        assert_eq!(songs(&mut b), ["New"]);
        let room = b.players.status()["rooms"][0].clone();
        assert_eq!((&room["name"], &room["song"], &room["playing"]), (&json!("a"), &json!("New"), &json!(true)));
    }

    #[test]
    fn room_that_cannot_be_added_does_not_block_the_others() {
        let mut b = bench();
        *lock(&b.broken) = Some("bad".into());
        b.apply(&[player("bad", "Bad"), player("good", "Good")], &[], false);
        assert_eq!(b.running(), ["good"]);
        *lock(&b.broken) = None;
        b.players.every_second();
        assert_eq!(b.running(), ["bad", "good"]);
    }
}
