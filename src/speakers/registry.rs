//! Who uses which speaker right now: as the receiver of its own room or as a helper of others, never both.
use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::speakers::snapshot::Snapshot;
use crate::time::lock;

/// How long the first of several rooms may keep the others waiting.
const FIRST_S: f64 = 8.0;
/// How long a room lets one with a wired speaker go first if that one starts, too ...
const WIRED_S: f64 = 2.0;
/// ... and waits to see whether it does; the rooms of a group start within 0.1 s.
const GROUP_S: f64 = 0.2;
/// How long a room whose speaker has native AirPlay lets the others go first.
const LAST_S: f64 = 20.0;

#[derive(Default)]
pub struct Registry {
    state: Mutex<State>,
    freed: Condvar,
}

#[derive(Default)]
struct State {
    /// candidates to borrow, preferred first
    order: Vec<String>,
    /// speakers with a room of their own; people use the others directly, they are borrowed last: AirPlay may be starting
    /// them together with our rooms, and borrowed at that moment they block the radio for the speakers behind them
    rooms: HashSet<String>,
    /// speakers with AirPlay of their own: borrowed last, even if they have a room, and started last
    native: HashSet<String>,
    /// speakers with a cable: joining the others to one on the radio loads the way of that one
    wired: HashSet<String>,
    /// rooms that play or are about to; their speakers are borrowed later than others
    wanted: HashSet<String>,
    busy: HashSet<String>,
    /// helpers in use; rooms that start meanwhile share them
    loans: Vec<Arc<Loan>>,
    /// receivers that play our stream and lead their own group
    playing: Vec<String>,
    /// the room that starts before the others, and since when
    first: Option<(String, f64)>,
    /// the room that is choosing its helper, and since when
    choosing: Option<(String, f64)>,
}

/// A reserved speaker; free again when this is dropped.
pub struct Reservation {
    registry: Arc<Registry>,
    pub uuid: String,
}

/// A borrowed helper, held by every room that uses it.
pub struct Loan {
    pub reservation: Reservation,
    pub ip: Ipv4Addr,
    pub before: Snapshot,
}

pub enum Found {
    Free(Reservation),
    Lent(Arc<Loan>),
    /// the speaker of another room; it goes on playing
    Playing(String),
}

impl Drop for Reservation {
    fn drop(&mut self) {
        lock(&self.registry.state).busy.remove(&self.uuid);
        self.registry.freed.notify_all();
    }
}

impl State {
    /// It has a room, and people do not start it directly.
    fn ours(&self, uuid: &String) -> bool {
        self.rooms.contains(uuid) && !self.native.contains(uuid)
    }
}

impl Registry {
    pub fn set_order(&self, order: Vec<String>) {
        lock(&self.state).order = order;
    }

    pub fn set_room(&self, uuid: &str, exists: bool) {
        set(&mut lock(&self.state).rooms, uuid, exists);
    }

    pub fn set_native(&self, native: HashSet<String>) {
        lock(&self.state).native = native;
    }

    pub fn set_wired(&self, wired: HashSet<String>) {
        lock(&self.state).wired = wired;
    }

    pub fn set_wanted(&self, uuid: &str, wanted: bool) {
        set(&mut lock(&self.state).wanted, uuid, wanted);
    }

    pub fn set_playing(&self, uuid: &str, playing: bool) {
        let mut state = lock(&self.state);
        state.playing.retain(|other| other != uuid);
        if playing {
            state.playing.push(uuid.into());
        }
    }

    pub fn is_busy(&self, uuid: &str) -> bool {
        lock(&self.state).busy.contains(uuid)
    }

    /// If all rooms start at once, one goes first and the others leave their speakers free, so that one of them can help
    /// it; then it helps all others. Otherwise each would hold its own, and only one with native AirPlay would be left.
    /// They do not start at the very same moment: until one plays, only one at a time chooses. Call `started` after that.
    /// `waited`: how long the room has wanted to start
    pub fn may_start(&self, uuid: &str, now: f64, waited: f64) -> bool {
        let mut guard = lock(&self.state);
        let state = &*guard;
        let State { order, wired, wanted, busy, loans, playing, first, choosing, .. } = state;
        let native = state.native.contains(uuid);
        if native {
            let starting = wanted.iter().any(|other| state.ours(other) && !playing.contains(other));
            if waited < if starting { LAST_S } else { GROUP_S } {
                return false;
            }
        }
        if playing.iter().any(|other| order.contains(other)) {
            return true; // it can help
        }
        let idle = |other: &String| other != uuid && state.ours(other) && !wanted.contains(other) && !busy.contains(other);
        let shared = |loan: &Arc<Loan>| Arc::strong_count(loan) <= 2 && !wanted.contains(&loan.reservation.uuid);
        let better = |other: &&String| wired.contains(*other) && state.ours(other) && !busy.contains(*other);
        let patience = match order.iter().filter(better).map(|other| wanted.contains(other)).max() {
            Some(starts) if !wired.contains(uuid) && !native => if starts { WIRED_S } else { GROUP_S },
            _ => 0.0,
        };
        let other = |turn: &Option<(String, f64)>| {
            turn.as_ref().is_some_and(|(room, since)| room != uuid && wanted.contains(room) && now - since < FIRST_S)
        };
        let helped = order.iter().any(idle) || loans.iter().any(shared);
        if waited < patience || other(choosing) || (other(first) && !helped) {
            return false;
        }
        let turn = Some((uuid.to_string(), now));
        let leads = !other(first);
        guard.choosing = turn.clone();
        if leads {
            guard.first = turn;
        }
        true
    }

    /// The room has its helper, or it has failed.
    pub fn started(&self, uuid: &str) {
        lock(&self.state).choosing.take_if(|(room, _)| room == uuid);
    }

    fn try_reserve(self: &Arc<Self>, uuid: &str) -> Option<Reservation> {
        let free = lock(&self.state).busy.insert(uuid.into());
        free.then(|| Reservation { registry: self.clone(), uuid: uuid.into() })
    }

    /// Until a speaker is freed, but not longer than this.
    fn wait(&self, longest: Duration) {
        let state = lock(&self.state);
        drop(self.freed.wait_timeout(state, longest).unwrap_or_else(PoisonError::into_inner));
    }

    /// This speaker, waiting for it if necessary.
    pub fn reserve(
        self: &Arc<Self>, uuid: &str, timeout: Duration, alive: &dyn Fn() -> bool,
    ) -> Option<Reservation> {
        let end = Instant::now() + timeout;
        loop {
            if let Some(reservation) = self.try_reserve(uuid) {
                return Some(reservation);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || !alive() {
                return None;
            }
            self.wait(left.min(Duration::from_millis(500)));
        }
    }

    /// A free speaker, else one that helps already, else one whose own room is about to start and has to wait then, else
    /// one that plays for another room, else one without a room or with native AirPlay. With `own`, after a failure, it waits for one of its own before it shares again.
    /// `usable` is asked live, and whether it is about one that helps already. `in_use` learns which ones are not free.
    pub fn find_helper(
        self: &Arc<Self>, own: bool, timeout: Duration, usable: &dyn Fn(&str, bool) -> bool, in_use: &dyn Fn(&str),
        alive: &dyn Fn() -> bool,
    ) -> Option<Found> {
        let end = Instant::now() + timeout;
        while alive() {
            let left = end.saturating_duration_since(Instant::now());
            let (others, wanted, direct) = self.candidates();
            let free = |uuids: Vec<String>| {
                let reserve = |uuid: &String| self.try_reserve(uuid).or_else(|| { in_use(uuid); None });
                let mut reserved = uuids.iter().filter_map(reserve);
                reserved.find(|r| usable(&r.uuid, false)).map(Found::Free)
            };
            let lent = || self.lent(usable).map(Found::Lent);
            let found = if own {
                let wait = !left.is_zero() && !lock(&self.state).loans.is_empty(); // one of them is free soon
                let shared = || if wait { None } else { lent().or_else(|| self.next_playing()) };
                free(others).or_else(|| free(wanted)).or_else(shared).or_else(|| if wait { None } else { free(direct) })
            } else {
                free(others).or_else(lent).or_else(|| free(wanted)).or_else(|| self.next_playing()).or_else(|| free(direct))
            };
            if found.is_some() {
                return found;
            }
            if left.is_zero() {
                return None;
            }
            self.wait(left.min(Duration::from_secs(1)));
        }
        None
    }

    /// Those whose room is not wanted, those whose room is, and those without a room or with native AirPlay.
    fn candidates(&self) -> (Vec<String>, Vec<String>, Vec<String>) {
        let state = lock(&self.state);
        let (rooms, direct): (Vec<_>, _) = state.order.iter().cloned().partition(|uuid| state.ours(uuid));
        let (wanted, others) = rooms.into_iter().partition(|uuid| state.wanted.contains(uuid));
        (others, wanted, direct)
    }

    /// Another one each time, in case one of them does not work. Never one that must not help: it is not in `order`.
    fn next_playing(&self) -> Option<Found> {
        let mut state = lock(&self.state);
        let find = |native: bool| state.playing.iter().position(|uuid| state.order.contains(uuid) && state.native.contains(uuid) == native);
        let at = find(false).or_else(|| find(true))?;
        let uuid = state.playing.get(at)?.clone();
        state.playing.remove(at);
        state.playing.push(uuid.clone());
        Some(Found::Playing(uuid))
    }

    /// The helper of one other room, unless its own room waits for it. More than two rooms were never tested.
    fn lent(&self, usable: &dyn Fn(&str, bool) -> bool) -> Option<Arc<Loan>> {
        let single = |loan: &&Arc<Loan>| Arc::strong_count(loan) <= 2; // the list and one room
        let uuids: Vec<String> =
            lock(&self.state).loans.iter().filter(single).map(|loan| loan.reservation.uuid.clone()).collect();
        let uuid = uuids.into_iter().find(|uuid| usable(uuid, true))?;
        let state = lock(&self.state); // given back or wanted meanwhile?
        let mut loans = state.loans.iter().filter(single);
        let loan = loans.find(|loan| loan.reservation.uuid == uuid && !state.wanted.contains(&uuid));
        loan.cloned()
    }

    /// From now on another room may use this helper, too, unless it is one people use directly: they may do so any moment.
    pub fn lend(&self, loan: Loan) -> Arc<Loan> {
        let loan = Arc::new(loan);
        let mut state = lock(&self.state);
        if state.ours(&loan.reservation.uuid) {
            state.loans.push(loan.clone());
        }
        drop(state);
        self.freed.notify_all();
        loan
    }

    /// One room is done with it. -> the helper, no longer shared, if that was the last one
    pub fn give_back(&self, loan: Arc<Loan>) -> Option<Loan> {
        let mut state = lock(&self.state); // nobody can join while we count
        if Arc::strong_count(&loan) > 2 {
            return None;
        }
        state.loans.retain(|other| !Arc::ptr_eq(other, &loan));
        Arc::into_inner(loan)
    }
}

fn set(uuids: &mut HashSet<String>, uuid: &str, on: bool) {
    if on {
        uuids.insert(uuid.into());
    } else {
        uuids.remove(uuid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOON: Duration = Duration::from_millis(30);

    fn registry(order: &[&str]) -> Arc<Registry> {
        let r = Arc::new(Registry::default());
        r.set_order(order.iter().map(|u| u.to_string()).collect());
        order.iter().for_each(|u| r.set_room(u, true));
        r
    }

    /// The next helper, already lent.
    fn borrow(r: &Arc<Registry>) -> Option<Arc<Loan>> {
        match r.find_helper(false, SOON, &|_, _| true, &|_| (), &|| true)? {
            Found::Lent(loan) => Some(loan),
            Found::Playing(_) => None,
            Found::Free(reservation) => {
                let before = Snapshot {
                    uri: String::new(), metadata: String::new(), mute: false, volume: 0, group: String::new(), members: vec![],
                };
                Some(r.lend(Loan { reservation, ip: Ipv4Addr::LOCALHOST, before }))
            }
        }
    }

    fn uuid(loan: &Arc<Loan>) -> &str {
        &loan.reservation.uuid
    }

    #[test]
    fn a_speaker_is_receiver_or_helper_never_both() {
        let r = registry(&["A", "B"]);
        let _a = r.reserve("A", SOON, &|| true).unwrap();
        let b = borrow(&r).unwrap();
        assert_eq!(uuid(&b), "B");
        assert!(r.reserve("B", SOON, &|| true).is_none());
        drop(r.give_back(b).unwrap());
        assert!(!r.is_busy("B") && r.is_busy("A"));
        assert!(r.reserve("B", SOON, &|| true).is_some());
    }

    #[test]
    fn free_speakers_first_then_shared_ones_then_those_that_are_about_to_play() {
        let r = registry(&["K", "A", "B"]);
        r.set_room("K", false);
        r.set_wanted("A", true);
        let all = [borrow(&r), borrow(&r), borrow(&r), borrow(&r)].map(Option::unwrap);
        assert_eq!(all.each_ref().map(uuid), ["B", "B", "A", "K"]); // people use K directly: last, and never shared
        let r = registry(&["K", "A"]);
        r.set_room("K", false);
        let _a = r.reserve("A", SOON, &|| true).unwrap();
        r.set_playing("A", true);
        let find = |own| r.find_helper(own, SOON, &|_, _| true, &|_| (), &|| true);
        assert!(matches!(find(false), Some(Found::Playing(_))) && matches!(find(true), Some(Found::Playing(_))));
        let r = registry(&["A"]);
        r.set_wanted("A", true);
        let _a = borrow(&r).unwrap();
        assert!(borrow(&r).is_none()); // its own room waits for it
    }

    #[test]
    fn a_playing_room_helps_if_nobody_else_can() {
        let r = registry(&["A", "B"]);
        let _a = r.reserve("A", SOON, &|| true).unwrap();
        r.set_playing("A", true);
        let find = || r.find_helper(false, SOON, &|_, _| true, &|_| (), &|| true);
        let Some(Found::Free(b)) = find() else { panic!() };
        assert!(b.uuid == "B" && matches!(find(), Some(Found::Playing(uuid)) if uuid == "A"));
        r.set_playing("A", false);
        assert!(find().is_none());
    }

    #[test]
    fn one_room_goes_first_if_all_start() {
        let r = registry(&["K", "A", "B", "C"]);
        r.set_room("K", false);
        ["A", "B"].iter().for_each(|room| r.set_wanted(room, true));
        assert!(r.may_start("A", 0.0, 0.0) && !r.may_start("B", 0.0, 0.0)); // C can help, but A chooses first
        let c = borrow(&r).unwrap();
        r.started("A");
        assert!(uuid(&c) == "C" && r.may_start("B", 0.0, 0.0)); // it helps both
        r.started("B");
        r.set_wanted("C", true); // now it waits for its own room
        assert!(!r.may_start("B", 1.0, 0.0) && !r.may_start("C", 1.0, 0.0));
        assert!(r.may_start("A", 5.0, 0.0)); // again after a failure
        r.started("A");
        assert!(!r.may_start("B", 12.9, 0.0) && r.may_start("B", 13.0, 0.0) && !r.may_start("A", 13.0, 0.0)); // it takes too long
        r.set_wanted("B", false);
        assert!(r.may_start("A", 14.0, 0.0) && !r.may_start("C", 14.0, 0.0));
        r.set_playing("A", true);
        assert!(r.may_start("C", 14.0, 0.0) && r.may_start("B", 14.0, 0.0));
    }

    #[test]
    fn a_wired_speaker_goes_first() {
        let r = registry(&["A", "B", "W"]);
        r.set_wired(["W".to_string()].into());
        r.set_wanted("A", true);
        assert!(!r.may_start("A", 0.0, 0.0) && r.may_start("A", 0.2, 0.2)); // does W start, too?
        r.started("A");
        let r = registry(&["A", "B", "W"]);
        r.set_wired(["W".to_string()].into());
        ["A", "W"].iter().for_each(|room| r.set_wanted(room, true));
        assert!(!r.may_start("A", 0.2, 0.2) && !r.may_start("A", 1.9, 1.9) && r.may_start("A", 2.0, 2.0)); // W hangs
        r.started("A");
        assert!(r.may_start("W", 3.0, 0.0));
        r.started("W");
        let _w = r.reserve("W", SOON, &|| true).unwrap();
        assert!(r.may_start("A", 3.1, 0.0)); // B can help
        r.set_playing("W", true);
        assert!(r.may_start("A", 4.0, 0.0));
    }

    #[test]
    fn a_speaker_with_native_airplay_helps_last_and_starts_last() {
        let r = registry(&["A", "B", "N"]);
        r.set_native(["N".to_string()].into());
        r.set_wired(["N".to_string()].into());
        let all = [borrow(&r), borrow(&r), borrow(&r), borrow(&r), borrow(&r)].map(Option::unwrap);
        assert_eq!(all.each_ref().map(uuid), ["A", "B", "A", "B", "N"]);
        assert!(borrow(&r).is_none()); // it is not shared
        drop(all);
        let r = registry(&["A", "B", "N"]);
        r.set_native(["N".to_string()].into());
        r.set_wired(["N".to_string()].into());
        ["N", "A", "B"].iter().for_each(|room| r.set_wanted(room, true));
        assert!(!r.may_start("N", 0.0, 0.0) && r.may_start("A", 0.0, 0.0)); // A does not wait for the cable of N
        r.started("A");
        r.set_playing("A", true);
        assert!(!r.may_start("N", 5.0, 5.0) && r.may_start("B", 5.0, 5.0)); // B is not there yet
        r.set_playing("B", true);
        assert!(r.may_start("N", 6.0, 6.0));
        r.set_playing("B", false);
        assert!(!r.may_start("N", 19.9, 19.9) && r.may_start("N", 20.0, 20.0)); // B hangs
        r.set_playing("N", true);
        let next = || match r.next_playing() { Some(Found::Playing(uuid)) => uuid, _ => panic!() };
        assert_eq!([next(), next()], ["A", "A"]);
        r.set_playing("A", false);
        assert_eq!(next(), "N");
        ["A", "B"].iter().for_each(|room| r.set_wanted(room, false));
        assert!(!r.may_start("N", 30.0, 0.0) && r.may_start("N", 30.2, 0.2)); // alone
    }

    #[test]
    fn after_a_failure_a_helper_of_its_own() {
        let r = registry(&["A", "B", "C"]);
        let _b = r.reserve("B", SOON, &|| true).unwrap();
        let _c = r.reserve("C", SOON, &|| true).unwrap();
        r.set_playing("excluded", true);
        r.set_playing("B", true);
        let own = |timeout| r.find_helper(true, timeout, &|_, _| true, &|_| (), &|| true);
        let lent = borrow(&r).unwrap();
        assert!(matches!(own(SOON), Some(Found::Lent(_)))); // in the end it shares again
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| matches!(own(Duration::from_secs(60)), Some(Found::Free(a)) if a.uuid == "A"));
            std::thread::sleep(Duration::from_millis(20));
            drop(r.give_back(lent));
            assert!(waiting.join().unwrap());
        });
        let _a = r.reserve("A", SOON, &|| true).unwrap();
        r.set_playing("C", true);
        for expected in ["B", "C", "B"] { // nothing to wait for
            assert!(matches!(own(Duration::from_secs(60)), Some(Found::Playing(uuid)) if uuid == expected));
        }
    }

    #[test]
    fn the_last_room_gives_the_helper_back() {
        let r = registry(&["A"]);
        let (first, second) = (borrow(&r).unwrap(), borrow(&r).unwrap());
        assert!(borrow(&r).is_none()); // two are enough
        assert!(r.give_back(first).is_none() && r.is_busy("A"));
        let third = borrow(&r).unwrap();
        assert!(r.give_back(third).is_none());
        let loan = r.give_back(second).unwrap();
        assert!(borrow(&r).is_none()); // it is being restored
        drop(loan);
        assert!(!r.is_busy("A") && borrow(&r).is_some());
    }

    #[test]
    fn unusable_helper_is_freed_again() {
        let r = registry(&["A", "B"]);
        let Some(Found::Free(b)) = r.find_helper(false, SOON, &|uuid, _| uuid == "B", &|_| (), &|| true) else { panic!() };
        assert!(b.uuid == "B" && !r.is_busy("A"));
        let in_use = Mutex::new(Vec::new());
        assert!(r.find_helper(false, Duration::ZERO, &|_, _| false, &|uuid| lock(&in_use).push(uuid.to_string()), &|| true).is_none());
        assert_eq!(*lock(&in_use), ["B"]);
    }

    #[test]
    fn abort_and_waiting() {
        let r = registry(&["A"]);
        let long = Duration::from_secs(60);
        assert!(r.find_helper(false, long, &|_, _| true, &|_| (), &|| false).is_none());
        let a = r.reserve("A", long, &|| true).unwrap();
        assert!(r.reserve("A", long, &|| false).is_none());
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| r.reserve("A", long, &|| true).is_some());
            std::thread::sleep(Duration::from_millis(20));
            drop(a);
            assert!(waiting.join().unwrap());
        });
    }
}
