//! Battlegrounds: the two teams of a battle and the queue that leads to it.
//! Their players are on many maps, so everything about them is here, for all.
//! Maps look here when they run a rule and take over what is new; `battleground.hpp`
//! has the part of it that players see.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::map::Map;

/// `MAX_BG_MEMBERS`.
const MOST_MEMBERS: usize = 30;
/// So long a player can think about the invitation.
const PATIENCE_MS: u64 = 20_000;
/// All maps are in use: when to look again.
const RETRY_MS: u64 = 10_000;

/// News for one player; the numbers are those of `HOST_BG_*`.
mod news {
    pub const LOBBY: i64 = 1;
    pub const FINISHED: i64 = 2;
    pub const LATE: i64 = 3;
    pub const NO_WARP: i64 = 4;
    pub const DELAYED: i64 = 5;
    pub const BEGINS: i64 = 6;
    // `HOST_BG_CALLED` and the others behind it only come from the rules.
}

/// What a player's map has to do. The first number says what.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct News {
    pub numbers: [i64; 4],
    pub text: String,
}

struct Member {
    account: u32,
    /// Came through the queue, and goes back to where that was.
    queued: bool,
    entry: Option<[i64; 3]>,
    /// Where the player is now: map, x and y.
    place: [i64; 3],
    /// The player's map knows.
    told: bool,
}

pub(crate) struct Team {
    /// Where the dead come back: map, x and y.
    pub place: [i64; 3],
    /// The events for those who quit, die and join later, on a line each.
    pub events: String,
    members: Vec<Member>,
}

/// The numbers are those of `e_queue_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Setup = 0,
    Delay = 1,
    Active = 2,
    Ended = 3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Answer {
    Waiting,
    /// Has a window open, in a battle that runs until this time.
    Asked(u64),
    Yes,
}

struct Applicant {
    account: u32,
    answer: Answer,
}

/// Those who want into one kind of battleground.
#[derive(Default)]
struct Queue {
    name: String,
    /// Players needed and allowed on each side, and seconds until the start.
    required: usize,
    most: usize,
    delay: u64,
    /// On how many maps this can take place.
    places: i64,
    phase: Phase,
    sides: [Vec<Applicant>; 2],
    /// The map reserved for it.
    place: Option<i64>,
    retry: Option<u64>,
    expires: Option<u64>,
    starts: Option<u64>,
}

impl Queue {
    fn everyone(&mut self) -> impl Iterator<Item = &mut Applicant> {
        self.sides.iter_mut().flatten()
    }

    fn accepted(&self) -> usize {
        self.sides.iter().flatten().filter(|a| a.answer == Answer::Yes).count()
    }
}

#[derive(Default)]
struct Inner {
    teams: BTreeMap<i64, Team>,
    /// By the number in `battleground_db`.
    queues: BTreeMap<i64, Queue>,
    /// Maps in use: the kind, and which of its maps.
    reserved: HashSet<(i64, i64)>,
    news: HashMap<u32, Vec<News>>,
}

impl Inner {
    fn tell(&mut self, account: u32, numbers: [i64; 4], text: &str) {
        self.news.entry(account).or_default().push(News { numbers, text: text.to_owned() });
    }

    fn tell_all(&mut self, kind: i64, what: i64) {
        let Some(queue) = self.queues.get_mut(&kind) else { return };
        let (name, all) = (queue.name.clone(), queue.everyone().map(|a| a.account).collect::<Vec<_>>());
        all.into_iter().for_each(|account| self.tell(account, [what, kind, 0, 0], &name));
    }

    fn queue_of(&self, account: u32) -> Option<(i64, usize)> {
        self.queues.iter().find_map(|(kind, queue)| {
            let side = queue.sides.iter().position(|side| side.iter().any(|a| a.account == account))?;
            Some((*kind, side))
        })
    }

    fn applicant(&mut self, account: u32) -> Option<&mut Applicant> {
        self.queues.values_mut().flat_map(Queue::everyone).find(|a| a.account == account)
    }

    /// Empties a queue for the next battle.
    fn clear(&mut self, kind: i64) {
        if let Some(queue) = self.queues.remove(&kind)
            && let Some(place) = queue.place
        {
            self.reserved.remove(&(kind, place));
        }
    }

    fn unqueue(&mut self, account: u32) -> bool {
        let Some((kind, side)) = self.queue_of(account) else { return false };
        let Some(queue) = self.queues.get_mut(&kind) else { return false };
        queue.sides[side].retain(|a| a.account != account);
        let waits = matches!(queue.phase, Phase::Setup | Phase::Delay);
        if waits && queue.sides.iter().all(Vec::is_empty) {
            self.clear(kind);
        }
        true
    }

    /// Asks everyone in as soon as there are enough and a map is free.
    fn call(&mut self, kind: i64, now: u64) {
        let Some(queue) = self.queues.get_mut(&kind).filter(|q| q.phase == Phase::Setup) else { return };
        queue.retry = None;
        if queue.sides.iter().any(|side| side.len() < queue.required) {
            return;
        }
        let Some(place) = (0..queue.places).find(|place| !self.reserved.contains(&(kind, *place))) else {
            queue.retry = Some(now + RETRY_MS);
            return;
        };
        self.reserved.insert((kind, place));
        queue.place = Some(place);
        queue.phase = Phase::Delay;
        queue.expires = Some(now + PATIENCE_MS);
        self.tell_all(kind, news::LOBBY);
    }

    /// Asks those in who joined a battle that already runs.
    fn invite(&mut self, kind: i64, now: u64) {
        let Some(queue) = self.queues.get_mut(&kind) else { return };
        let mut asked = Vec::new();
        for applicant in queue.everyone().filter(|a| a.answer == Answer::Waiting) {
            applicant.answer = Answer::Asked(now + PATIENCE_MS);
            asked.push(applicant.account);
        }
        let name = queue.name.clone();
        asked.into_iter().for_each(|account| self.tell(account, [news::LOBBY, kind, 0, 0], &name));
    }

    /// Sends those away who stand where the battle may not fetch them from.
    /// Returns whether there were any; the others wait again then.
    fn purge(&mut self, kind: i64, is_bound: impl Fn(u32) -> bool) -> bool {
        let Some(queue) = self.queues.get_mut(&kind) else { return false };
        let name = queue.name.clone();
        let bound: Vec<u32> = queue.everyone().map(|a| a.account).filter(|a| is_bound(*a)).collect();
        if bound.is_empty() {
            return false;
        }
        for account in bound {
            self.unqueue(account);
            self.tell(account, [news::NO_WARP, kind, 0, 0], &name);
        }
        if let Some(queue) = self.queues.get_mut(&kind) {
            queue.phase = Phase::Setup;
            (queue.expires, queue.starts) = (None, None);
            queue.everyone().for_each(|a| a.answer = Answer::Waiting);
            if let Some(place) = queue.place.take() {
                self.reserved.remove(&(kind, place));
            }
        }
        self.tell_all(kind, news::DELAYED);
        true
    }

    /// The next moment something happens by itself.
    fn next(&self) -> Option<u64> {
        let asked = |a: &Applicant| if let Answer::Asked(until) = a.answer { Some(until) } else { None };
        self.queues
            .values()
            .flat_map(|q| {
                let asked = q.sides.iter().flatten().filter_map(asked).min();
                [q.retry, q.expires, q.starts, asked]
            })
            .flatten()
            .min()
    }
}

/// What one map takes over.
pub(crate) struct Look {
    pub version: u64,
    /// All teams: number, place of return, and events.
    pub teams: Vec<(i64, [i64; 3], String)>,
    /// Per player asked for: the team, whether that is new, the queue, and news.
    pub players: Vec<(u32, i64, bool, i64, Vec<News>)>,
}

#[derive(Default)]
pub(crate) struct Battlegrounds {
    /// Goes up with every change that maps have to hear of.
    version: AtomicU64,
    /// When to look at the queues again.
    due: AtomicU64,
    inner: Mutex<Inner>,
}

const NEVER: u64 = u64::MAX;

impl Battlegrounds {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, act: impl FnOnce(&mut Inner) -> T) -> T {
        let mut inner = self.inner();
        let result = act(&mut inner);
        self.due.store(inner.next().unwrap_or(NEVER), Ordering::Release);
        self.version.fetch_add(1, Ordering::Release);
        result
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// What is new for these players, with where they stand.
    pub fn look(&self, players: &[(u32, [i64; 3])]) -> Look {
        let mut inner = self.inner();
        let version = self.version();
        let teams = inner.teams.iter().map(|(id, t)| (*id, t.place, t.events.clone())).collect();
        let mut found = Vec::with_capacity(players.len());
        for (account, place) in players {
            let (mut team, mut new) = (0, false);
            for (id, of) in &mut inner.teams {
                let Some(member) = of.members.iter_mut().find(|m| m.account == *account) else { continue };
                (team, new) = (*id, !member.told);
                member.told = true;
                member.place = *place;
                if member.queued && member.entry.is_none() {
                    member.entry = Some(*place);
                }
            }
            let queue = inner.queue_of(*account).map_or(0, |(kind, _)| kind);
            let news = inner.news.remove(account).unwrap_or_default();
            found.push((*account, team, new, queue, news));
        }
        Look { version, teams, players: found }
    }

    // Teams

    pub fn create(&self, place: [i64; 3], events: &str) -> i64 {
        self.change(|inner| {
            let id = (1..).find(|id| !inner.teams.contains_key(id)).unwrap_or(0);
            inner.teams.insert(id, Team { place, events: events.to_owned(), members: Vec::new() });
            id
        })
    }

    pub fn delete(&self, team: i64) -> bool {
        self.inner().teams.contains_key(&team) && self.change(|inner| inner.teams.remove(&team).is_some())
    }

    pub fn move_return(&self, team: i64, x: i64, y: i64) {
        self.change(|inner| {
            if let Some(team) = inner.teams.get_mut(&team) {
                (team.place[1], team.place[2]) = (x, y);
            }
        });
    }

    pub fn join(&self, team: i64, account: u32, queued: bool) -> bool {
        self.change(|inner| {
            if inner.teams.values().any(|t| t.members.iter().any(|m| m.account == account)) {
                return false;
            }
            let Some(team) = inner.teams.get_mut(&team).filter(|t| t.members.len() < MOST_MEMBERS) else {
                return false;
            };
            team.members.push(Member { account, queued, entry: None, place: [0; 3], told: false });
            true
        })
    }

    /// Takes somebody out of the team. Returns how many are left and where the
    /// player came from.
    pub fn leave(&self, account: u32) -> Option<(usize, Option<[i64; 3]>)> {
        self.inner().teams.values().any(|t| t.members.iter().any(|m| m.account == account)).then_some(())?;
        self.change(|inner| {
            inner.teams.values_mut().find_map(|team| {
                let at = team.members.iter().position(|m| m.account == account)?;
                let member = team.members.remove(at);
                Some((team.members.len(), member.entry))
            })
        })
    }

    /// Where the player came from through the queue.
    pub fn entry(&self, account: u32) -> Option<[i64; 3]> {
        let inner = self.inner();
        inner.teams.values().flat_map(|t| &t.members).find(|m| m.account == account)?.entry
    }

    /// The accounts of a team, if there is one.
    pub fn members(&self, team: i64) -> Option<Vec<u32>> {
        Some(self.inner().teams.get(&team)?.members.iter().map(|m| m.account).collect())
    }

    /// Notes where a member stands. Nobody has to hear of it.
    pub fn stands(&self, account: u32, place: [i64; 3]) {
        let mut inner = self.inner();
        if let Some(member) = inner.teams.values_mut().flat_map(|t| &mut t.members).find(|m| m.account == account) {
            member.place = place;
        }
    }

    pub fn count_in(&self, team: i64, map: i64, from: (i64, i64), to: (i64, i64)) -> usize {
        let inner = self.inner();
        let members = inner.teams.get(&team).into_iter().flat_map(|t| &t.members);
        members
            .filter(|m| {
                let [on, x, y] = m.place;
                on == map && (from.0..=to.0).contains(&x) && (from.1..=to.1).contains(&y)
            })
            .count()
    }

    /// Leaves word for a player, wherever that is.
    pub fn tell(&self, account: u32, numbers: [i64; 4], text: &str) {
        self.change(|inner| inner.tell(account, numbers, text));
    }

    /// Whether there is anything about this player here.
    pub fn knows(&self, account: u32) -> bool {
        let inner = self.inner();
        inner.news.contains_key(&account)
            || inner.queue_of(account).is_some()
            || inner.teams.values().any(|t| t.members.iter().any(|m| m.account == account))
    }

    /// Somebody left the server.
    pub fn forget(&self, account: u32) {
        if self.knows(account) {
            self.change(|inner| {
                inner.news.remove(&account);
                inner.unqueue(account);
                inner.teams.values_mut().for_each(|t| t.members.retain(|m| m.account != account));
            });
        }
    }

    // The queue

    /// Finds a side for so many players, 1 or 2, or 0 if there is none. The
    /// text has the name, the players needed and allowed, and the delay.
    pub fn apply(&self, kind: i64, count: usize, second: bool, places: i64, about: &str) -> i64 {
        let mut words = about.split('\n');
        let name = words.next().unwrap_or_default().to_owned();
        let mut number = || words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let (required, most, delay) = (number(), number(), number());
        let mut inner = self.inner();
        let queue = inner.queues.entry(kind).or_default();
        if queue.sides.iter().all(Vec::is_empty) && queue.phase == Phase::Setup {
            (queue.name, queue.places, queue.delay) = (name, places, delay as u64);
            (queue.required, queue.most) = (required, most);
        }
        if matches!(queue.phase, Phase::Delay | Phase::Ended) {
            return 0;
        }
        let sizes = [queue.sides[0].len(), queue.sides[1].len()];
        if sizes.iter().all(|size| size + count > queue.most) {
            return 0;
        }
        let (mut side, other) = if second { (1, 0) } else { (0, 1) };
        let crowded = match queue.phase {
            Phase::Active => sizes[other] < sizes[side],
            _ => sizes[side] + count > queue.required,
        };
        if crowded && sizes[other] + count <= queue.most || sizes[side] + count > queue.most {
            side = other;
        }
        side as i64 + 1
    }

    pub fn add(&self, kind: i64, side: i64, account: u32) -> bool {
        self.change(|inner| {
            if inner.queue_of(account).is_some() {
                return false;
            }
            let Some(queue) = inner.queues.get_mut(&kind) else { return false };
            let open = matches!(queue.phase, Phase::Setup | Phase::Active);
            let most = queue.most;
            let side = usize::try_from(side - 1).ok().and_then(|side| queue.sides.get_mut(side));
            let Some(side) = side.filter(|side| open && side.len() < most) else { return false };
            side.push(Applicant { account, answer: Answer::Waiting });
            true
        })
    }

    /// Somebody joined the queue.
    pub fn joined(&self, kind: i64, now: u64) {
        self.change(|inner| match inner.queues.get(&kind).map(|q| q.phase) {
            Some(Phase::Active) => inner.invite(kind, now),
            Some(Phase::Setup) => inner.call(kind, now),
            _ => {}
        });
    }

    pub fn unqueue(&self, account: u32) -> bool {
        self.inner().queue_of(account).is_some() && self.change(|inner| inner.unqueue(account))
    }

    /// The state of a queue, how many are in it, and its map.
    pub fn state(&self, kind: i64) -> Option<(i64, usize, i64)> {
        let inner = self.inner();
        let queue = inner.queues.get(&kind)?;
        Some((queue.phase as i64, queue.sides.iter().map(Vec::len).sum(), queue.place.unwrap_or(-1)))
    }

    /// 1 or 2, or 0 for nobody in a queue.
    pub fn side(&self, account: u32) -> i64 {
        self.inner().queue_of(account).map_or(0, |(_, side)| side as i64 + 1)
    }

    /// The player wants in. Each one counts once.
    pub fn accept(&self, account: u32, now: u64, is_bound: impl Fn(u32) -> bool) {
        self.change(|inner| {
            let Some((kind, _)) = inner.queue_of(account) else { return };
            if let Some(applicant) = inner.applicant(account) {
                applicant.answer = Answer::Yes;
            }
            let Some(queue) = inner.queues.get_mut(&kind) else { return };
            if queue.phase == Phase::Delay && queue.starts.is_none() && queue.accepted() >= queue.required * 2 {
                queue.expires = None;
                queue.starts = Some(now + queue.delay * 1000);
                inner.purge(kind, is_bound);
            }
        });
    }

    /// Whether the battle can begin; see [`Inner::purge`].
    pub fn purge(&self, kind: i64, is_bound: impl Fn(u32) -> bool) -> bool {
        self.change(|inner| inner.purge(kind, is_bound))
    }

    /// Puts everyone in the queue into the two teams.
    pub fn begin(&self, kind: i64, teams: [i64; 2]) {
        let sides = self.change(|inner| {
            inner.tell_all(kind, news::BEGINS);
            let queue = inner.queues.get_mut(&kind)?;
            queue.phase = Phase::Active;
            queue.everyone().for_each(|a| a.answer = Answer::Yes);
            Some([0, 1].map(|side| queue.sides[side].iter().map(|a| a.account).collect::<Vec<_>>()))
        });
        for (team, side) in teams.into_iter().zip(sides.into_iter().flatten()) {
            for account in side {
                self.join(team, account, true);
            }
        }
    }

    pub fn clear(&self, kind: i64) {
        self.change(|inner| inner.clear(kind));
    }

    /// Marks a map as used or free. A free one ends the queue that had it.
    pub fn reserve(&self, kind: i64, place: i64, state: bool, ended: bool) {
        let inner = self.inner();
        let queue = inner.queues.get(&kind).filter(|q| q.place == Some(place));
        if queue.is_none() && inner.reserved.contains(&(kind, place)) == state {
            return;
        }
        drop(inner);
        self.change(|inner| {
            if state {
                inner.reserved.insert((kind, place));
            } else {
                inner.reserved.remove(&(kind, place));
            }
            if let Some(queue) = inner.queues.get_mut(&kind).filter(|q| q.place == Some(place)) {
                if !state {
                    inner.clear(kind);
                } else if ended {
                    queue.phase = Phase::Ended;
                }
            }
        });
    }

    /// Does what the time has come for. Returns a queue whose battle begins,
    /// or 0. Any map may ask, and only one gets it.
    pub fn due(&self, now: u64) -> i64 {
        // Nothing was ever changed: 0 is also the beginning.
        if self.version() == 0 || now < self.due.load(Ordering::Acquire) {
            return 0;
        }
        self.change(|inner| {
            let kinds: Vec<i64> = inner.queues.keys().copied().collect();
            let over = |time: Option<u64>| time.is_some_and(|time| time <= now);
            for kind in kinds {
                let Some(queue) = inner.queues.get_mut(&kind) else { continue };
                if over(queue.starts) {
                    queue.starts = None;
                    return kind;
                }
                if over(queue.expires) {
                    inner.tell_all(kind, news::FINISHED);
                    inner.clear(kind);
                    continue;
                }
                let retry = over(queue.retry);
                let name = queue.name.clone();
                let late = queue.everyone().filter(|a| matches!(a.answer, Answer::Asked(until) if until <= now));
                let late: Vec<u32> = late.map(|a| a.account).collect();
                for account in late {
                    inner.unqueue(account);
                    inner.tell(account, [news::LATE, kind, 0, 0], &name);
                }
                if retry {
                    inner.call(kind, now);
                }
            }
            0
        })
    }

    /// The scripts were read again: everyone waits anew.
    pub fn renew(&self) {
        self.change(|inner| {
            for kind in inner.queues.keys().copied().collect::<Vec<_>>() {
                inner.tell_all(kind, news::FINISHED);
            }
            inner.queues.clear();
            inner.reserved.clear();
        });
    }
}

impl Map {
    /// What the rules ask for with `host_bg`.
    pub(super) fn battle(&mut self, what: &str, [a, b, c, d]: [i64; 4], text: &str) -> i64 {
        let Some(exits) = self.exits.clone() else { return 0 };
        let all = &exits.battlegrounds;
        let (game, now) = (self.game.clone(), self.clock);
        let account = u32::try_from(a).unwrap_or(0);
        // Somewhere that cannot be left by a warp.
        let bound = |wanted: i64| {
            let game = game.clone();
            move |account: u32| {
                wanted != 0 && game.online(account).is_some_and(|o| game.flags.of(&o.map).contains_key("nowarp"))
            }
        };
        match what {
            "create" => all.create([a, b, c], text),
            "delete" => all.delete(a).into(),
            "return" => {
                all.move_return(a, b, c);
                0
            }
            "join" => all.join(b, account, c != 0).into(),
            "leave" => all.leave(account).map_or(-1, |(left, _)| left as i64),
            "entry" => all.entry(account).map_or(0, |entry| entry.get(b as usize).copied().unwrap_or(0)),
            "count" => all.members(a).map_or(-1, |m| m.len() as i64),
            "member" => {
                let members = all.members(a).unwrap_or_default();
                members.get(b as usize).copied().unwrap_or(0).into()
            }
            "stands" => {
                all.stands(account, [b, c, d]);
                0
            }
            "area" => {
                let corner = |at: i64| (at >> 16, at & 0xffff);
                all.count_in(a, b, corner(c), corner(d)) as i64
            }
            "tell" => {
                all.tell(account, [b, c, d, 0], text);
                0
            }
            "apply" => all.apply(a, b.max(1) as usize, c != 0, d, text),
            "add" => all.add(b, c, account).into(),
            "joined" => {
                all.joined(a, now);
                0
            }
            "unqueue" => all.unqueue(account).into(),
            "state" => all.state(a).map_or(-1, |s| s.0),
            "size" => all.state(a).map_or(0, |s| s.1 as i64),
            "place" => all.state(a).map_or(-1, |s| s.2),
            "side" => all.side(account),
            "accept" => {
                all.accept(account, now, bound(b));
                0
            }
            "purge" => all.purge(a, bound(b)).into(),
            "begin" => {
                all.begin(a, [b, c]);
                0
            }
            "clear" => {
                all.clear(a);
                0
            }
            "reserve" => {
                all.reserve(a, b, c != 0, d != 0);
                0
            }
            "due" => all.due(now),
            _ => {
                self.game.note_problem(&format!("rules: nothing in battlegrounds is called {what}"));
                0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABOUT: &str = "Tierra Gorge\n1\n2\n5";

    fn waiting(all: &Battlegrounds, accounts: &[u32]) {
        for account in accounts {
            let side = all.apply(1, 1, false, 1, ABOUT);
            assert_ne!(side, 0);
            assert!(all.add(1, side, *account));
        }
        all.joined(1, 0);
    }

    fn news(all: &Battlegrounds, account: u32) -> Vec<i64> {
        all.look(&[(account, [1, 2, 3])]).players.remove(0).4.iter().map(|n| n.numbers[0]).collect()
    }

    #[test]
    fn a_battle_begins_once_when_everyone_accepted() {
        let all = Battlegrounds::default();
        waiting(&all, &[7]);
        assert_eq!(all.state(1), Some((0, 1, -1)));
        waiting(&all, &[8]);
        assert_eq!((news(&all, 7), news(&all, 8)), (vec![news::LOBBY], vec![news::LOBBY]));
        // Nobody can answer for the other.
        (0..5).for_each(|_| all.accept(7, 100, |_| false));
        assert_eq!(all.due(20_000 - 1), 0);
        all.accept(8, 100, |_| false);
        assert_eq!(all.due(5_099), 0);
        assert_eq!([all.due(5_100), all.due(5_100)], [1, 0]);
        let teams = [all.create([1, 1, 1], ""), all.create([1, 1, 1], "")];
        all.begin(1, teams);
        assert_eq!(teams.map(|t| all.members(t).unwrap()), [vec![7], vec![8]]);
        assert_eq!((news(&all, 7), all.entry(7)), (vec![news::BEGINS], Some([1, 2, 3])));
        // Somebody comes later, but does not want in.
        waiting(&all, &[9]);
        assert_eq!(news(&all, 9), [news::LOBBY]);
        assert_eq!((all.due(20_000), news(&all, 9), all.side(9)), (0, vec![news::LATE], 0));
        all.reserve(1, 0, true, true);
        assert_eq!(all.apply(1, 1, false, 1, ABOUT), 0);
        all.reserve(1, 0, false, false);
        assert_eq!((all.state(1), all.side(7)), (None, 0));
    }

    #[test]
    fn without_answers_the_queue_ends_and_frees_its_map() {
        let all = Battlegrounds::default();
        waiting(&all, &[7, 8]);
        all.accept(7, 0, |_| false);
        assert_eq!((all.due(20_000), all.side(7), all.side(8)), (0, 0, 0));
        assert_eq!(news(&all, 8), [news::LOBBY, news::FINISHED]);
        waiting(&all, &[7, 8]);
        assert_eq!(all.state(1), Some((1, 2, 0)));
    }

    #[test]
    fn a_full_house_waits_for_a_free_map() {
        let all = Battlegrounds::default();
        all.reserve(1, 0, true, false);
        waiting(&all, &[7, 8]);
        assert!(news(&all, 7).is_empty());
        all.reserve(1, 0, false, false);
        assert_eq!((all.due(9_999), news(&all, 7)), (0, vec![]));
        assert_eq!((all.due(10_000), news(&all, 7)), (0, vec![news::LOBBY]));
        // Those on a map without warps have to go, the others wait on.
        all.accept(7, 0, |_| false);
        all.accept(8, 0, |account| account == 8);
        assert_eq!((news(&all, 8), all.side(8)), (vec![news::LOBBY, news::NO_WARP], 0));
        assert_eq!((news(&all, 7), all.state(1)), (vec![news::DELAYED], Some((0, 1, -1))));
    }

    #[test]
    fn who_quits_is_nowhere() {
        let all = Battlegrounds::default();
        waiting(&all, &[7]);
        let team = all.create([1, 1, 1], "");
        assert!(all.join(team, 7, false) && !all.join(team, 7, false));
        all.stands(7, [4, 10, 10]);
        assert_eq!(all.count_in(team, 4, (10, 10), (12, 12)), 1);
        assert_eq!(all.count_in(team, 4, (11, 10), (12, 12)), 0);
        all.forget(7);
        assert_eq!((all.members(team), all.side(7)), (Some(vec![]), 0));
        assert!(all.delete(team) && !all.delete(team));
        assert_eq!(all.members(team), None);
    }
}
