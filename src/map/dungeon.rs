//! Instances: copies of maps for one party, guild, clan or character.
//!
//! What every worker has to know of them is here. The maps themselves belong
//! to the worker whose map asked for the copy, like any other map.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use rusthena_script::Vars;

use crate::cells::Cells;
use crate::game::MapInfo;
use crate::npc::{Kind, Npc, Setup};

/// Who an instance belongs to; the numbers are those of `IM_*`.
pub(crate) mod mode {
    pub const NONE: i64 = 0;
    pub const CHARACTER: i64 = 1;
    pub const PARTY: i64 = 2;
    pub const GUILD: i64 = 3;
    pub const CLAN: i64 = 4;
}

/// Why an instance ends; the numbers are those of `IN_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    TimeUp = 1,
    Deserted = 2,
    Asked = 3,
}

/// What a map is copied from.
#[derive(Clone)]
pub(crate) struct Template {
    pub cells: Arc<Cells>,
    pub npcs: Vec<Arc<Npc>>,
    pub flags: HashMap<String, String>,
}

/// One map of an instance.
pub(crate) struct Place {
    pub source: String,
    pub name: String,
    pub number: u16,
    pub info: MapInfo,
}

/// What a script asks for.
pub(crate) struct Order {
    /// The number in `instance_db`.
    pub kind: i64,
    pub mode: i64,
    pub owner: u32,
    /// Seconds until it ends, and until it ends with nobody inside; 0 for never.
    pub limit: i64,
    pub timeout: i64,
    /// The first one is where players enter.
    pub maps: Vec<String>,
    pub npcs: bool,
    pub flags: bool,
}

pub(crate) struct Dungeon {
    pub id: u32,
    pub kind: i64,
    pub mode: i64,
    pub owner: u32,
    pub worker: usize,
    pub places: Vec<Place>,
    /// By the number of the NPC they are copies of.
    npcs: BTreeMap<u32, Arc<Npc>>,
    flags: bool,
    vars: Mutex<Vars>,
    /// When it ends, in seconds since 1970; 0 for never.
    pub ends: i64,
    timeout: i64,
    /// When it ends if nobody comes in; 0 while someone is inside.
    deserted: AtomicI64,
    ending: AtomicBool,
}

impl Dungeon {
    /// The variables that begin with `'`.
    pub fn vars(&self) -> MutexGuard<'_, Vars> {
        self.vars.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn place(&self, map: &str) -> Option<&Place> {
        self.places.iter().find(|p| p.name == map)
    }

    pub fn deserted(&self) -> i64 {
        self.deserted.load(Ordering::Relaxed)
    }

    /// Whether this is the first request to end it.
    pub fn end(&self) -> bool {
        !self.ending.swap(true, Ordering::Relaxed)
    }

    fn is_ending(&self) -> bool {
        self.ending.load(Ordering::Relaxed)
    }

    /// Starts or stops the countdown for an empty instance. Returns whether
    /// that changed, and why the instance has to end.
    pub fn look(&self, now: i64) -> (bool, Option<End>) {
        let empty = self.places.iter().all(|p| p.info.players.load(Ordering::Relaxed) == 0);
        let before = self.deserted();
        let after = match (empty, before) {
            (true, 0) if self.timeout > 0 => now + self.timeout,
            (true, before) => before,
            (false, _) => 0,
        };
        self.deserted.store(after, Ordering::Relaxed);
        let over = |time: i64| time != 0 && time <= now;
        let end = over(self.ends).then_some(End::TimeUp).or_else(|| over(after).then_some(End::Deserted));
        (before != after, end)
    }

    /// Lets the time for an empty instance be up.
    #[cfg(test)]
    pub fn hurry(&self) {
        self.deserted.store(1, Ordering::Relaxed);
    }

    /// What its map starts with.
    pub fn setup(&self, place: &Place, all: &Dungeons) -> Option<(Arc<Cells>, Setup)> {
        let template = all.template(&place.source)?;
        let npcs = self.npcs.values().filter(|n| n.map == place.name).cloned().collect();
        let flags = if self.flags { template.flags } else { HashMap::new() };
        Some((template.cells, Setup { npcs, spawns: Vec::new(), flags }))
    }
}

/// All instances that run.
#[derive(Default)]
pub(crate) struct Dungeons {
    templates: RwLock<HashMap<String, Template>>,
    live: RwLock<HashMap<u32, Arc<Dungeon>>>,
    /// The instances that changed, in turn, for maps to follow.
    changed: Mutex<Vec<u32>>,
    changes: AtomicUsize,
    last_id: AtomicU32,
    /// The number of the map made last.
    last_map: AtomicU32,
}

/// The number of an instance, from the name of one of its maps.
fn id_in(map: &str) -> Option<u32> {
    map.split_once('#')?.1.parse().ok()
}

pub(crate) fn copy_name(id: u32, npc: u32) -> String {
    format!("dup_{id}_{npc}")
}

impl Dungeons {
    /// Map numbers have four digits in the names of copies.
    const LAST_MAP: u32 = 9_998;

    pub fn template(&self, map: &str) -> Option<Template> {
        self.templates.read().unwrap_or_else(PoisonError::into_inner).get(map).cloned()
    }

    pub fn change_templates(&self, act: impl FnOnce(&mut HashMap<String, Template>)) {
        act(&mut self.templates.write().unwrap_or_else(PoisonError::into_inner));
    }

    pub fn find(&self, id: u32) -> Option<Arc<Dungeon>> {
        self.live.read().unwrap_or_else(PoisonError::into_inner).get(&id).cloned()
    }

    /// Counts the changes, so that maps see whether they missed one.
    pub fn changes(&self) -> usize {
        self.changes.load(Ordering::Acquire)
    }

    /// The instances that changed after the first `known` changes.
    pub fn since(&self, known: usize) -> BTreeSet<u32> {
        let changed = self.changed.lock().unwrap_or_else(PoisonError::into_inner);
        // A new map only needs those that are left.
        let live = self.live.read().unwrap_or_else(PoisonError::into_inner);
        let is_new = known == 0;
        changed[known.min(changed.len())..].iter().filter(|id| !is_new || live.contains_key(id)).copied().collect()
    }

    pub fn note(&self, id: u32) {
        let mut changed = self.changed.lock().unwrap_or_else(PoisonError::into_inner);
        changed.push(id);
        self.changes.store(changed.len(), Ordering::Release);
    }

    /// An instance that is not about to end.
    pub fn get(&self, id: u32) -> Option<Arc<Dungeon>> {
        self.find(id).filter(|d| !d.is_ending())
    }

    pub fn all(&self) -> Vec<Arc<Dungeon>> {
        let live = self.live.read().unwrap_or_else(PoisonError::into_inner);
        live.values().filter(|d| !d.is_ending()).cloned().collect()
    }

    pub fn of_map(&self, map: &str) -> Option<Arc<Dungeon>> {
        self.find(id_in(map)?).filter(|d| d.place(map).is_some())
    }

    pub fn map_name(&self, number: u16) -> Option<String> {
        let live = self.live.read().unwrap_or_else(PoisonError::into_inner);
        live.values().flat_map(|d| &d.places).find(|p| p.number == number).map(|p| p.name.clone())
    }

    /// `dup_<instance>_<npc>`.
    pub fn npc_named(&self, name: &str) -> Option<Arc<Npc>> {
        let (id, npc) = name.strip_prefix("dup_")?.split_once('_')?;
        self.find(id.parse().ok()?)?.npcs.get(&npc.parse().ok()?).cloned()
    }

    pub fn npc(&self, id: u32) -> Option<Arc<Npc>> {
        let live = self.live.read().unwrap_or_else(PoisonError::into_inner);
        live.values().flat_map(|d| d.npcs.values()).find(|n| n.id == id).cloned()
    }

    /// Notes a new instance; its worker makes the maps. The errors are those
    /// of `instance_create`.
    pub fn add(
        &self,
        order: Order,
        worker: usize,
        now: i64,
        numbers: &HashMap<String, u16>,
        new_id: impl Fn() -> u32,
    ) -> Result<Arc<Dungeon>, i64> {
        const EXISTS: i64 = -3;
        const FULL: i64 = -4;
        let templates = self.templates.read().unwrap_or_else(PoisonError::into_inner);
        let mut live = self.live.write().unwrap_or_else(PoisonError::into_inner);
        let same = |d: &&Arc<Dungeon>| d.mode == order.mode && d.owner == order.owner && !d.is_ending();
        if order.mode != mode::NONE && live.values().any(|d| same(&d)) {
            return Err(EXISTS);
        }
        if order.maps.is_empty() || order.maps.iter().any(|m| !templates.contains_key(m)) {
            return Err(FULL);
        }
        let taken: HashSet<u16> = live.values().flat_map(|d| &d.places).map(|p| p.number).collect();
        // In turn, so that a late answer for a map that is gone finds none.
        let first = u32::from(numbers.values().copied().max().unwrap_or(0)) + 1;
        let last = self.last_map.load(Ordering::Relaxed).max(first - 1);
        let turn = (last + 1..=Self::LAST_MAP).chain(first..=last.min(Self::LAST_MAP));
        let free: Vec<u16> = turn.map(|n| n as u16).filter(|n| !taken.contains(n)).take(order.maps.len()).collect();
        if free.len() < order.maps.len() {
            return Err(FULL);
        }
        self.last_map.store(free.last().copied().unwrap_or(0).into(), Ordering::Relaxed);

        let id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        let places: Vec<Place> = order
            .maps
            .iter()
            .zip(free)
            .map(|(source, number)| Place {
                source: source.clone(),
                name: format!("{:04}#{id:06}", numbers.get(source).copied().unwrap_or(0)),
                number,
                info: MapInfo::new(worker),
            })
            .collect();
        let mut npcs = BTreeMap::new();
        for place in places.iter().filter(|_| order.npcs) {
            for npc in &templates[&place.source].npcs {
                let copy = Npc {
                    id: new_id(),
                    name: copy_name(id, npc.id),
                    map: place.name.clone(),
                    instance: id,
                    kind: match &npc.kind {
                        // Those between maps of the instance stay inside.
                        Kind::Portal { map, to } => {
                            let inside = places.iter().find(|p| p.source == *map).map(|p| p.name.clone());
                            Kind::Portal { map: inside.unwrap_or_else(|| map.clone()), to: *to }
                        }
                        other => other.clone(),
                    },
                    ..(**npc).clone()
                };
                npcs.insert(npc.id, Arc::new(copy));
            }
        }
        let after = |seconds: i64| if seconds > 0 { now + seconds } else { 0 };
        let dungeon = Arc::new(Dungeon {
            id,
            kind: order.kind,
            mode: order.mode,
            owner: order.owner,
            worker,
            places,
            npcs,
            flags: order.flags,
            vars: Mutex::default(),
            ends: after(order.limit),
            timeout: order.timeout,
            deserted: AtomicI64::new(after(order.timeout)),
            ending: AtomicBool::new(false),
        });
        live.insert(id, dungeon.clone());
        drop(live);
        self.note(id);
        Ok(dungeon)
    }

    pub fn remove(&self, id: u32) {
        self.live.write().unwrap_or_else(PoisonError::into_inner).remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(owner: u32) -> Order {
        let maps = vec!["a".to_owned()];
        Order { kind: 1, mode: mode::PARTY, owner, limit: 100, timeout: 10, maps, npcs: true, flags: true }
    }

    fn dungeons() -> (Dungeons, HashMap<String, u16>) {
        let cells = Arc::new(Cells::new(1, 1, vec![0]).unwrap());
        let template = Template { cells, npcs: Vec::new(), flags: HashMap::new() };
        let templates = HashMap::from([("a".to_owned(), template)]);
        // Only three numbers are left.
        let numbers = HashMap::from([("a".to_owned(), Dungeons::LAST_MAP as u16 - 3)]);
        (Dungeons { templates: RwLock::new(templates), ..Dungeons::default() }, numbers)
    }

    #[test]
    fn map_numbers_go_in_turn() {
        let (all, numbers) = dungeons();
        let add = |owner| all.add(order(owner), 0, 1000, &numbers, || 0).map(|d| (d.id, d.places[0].number));
        let last = Dungeons::LAST_MAP as u16;
        assert_eq!(add(1), Ok((1, last - 2)));
        assert_eq!(add(1), Err(-3));
        assert_eq!(add(2), Ok((2, last - 1)));
        all.remove(1);
        assert_eq!(add(1), Ok((3, last)));
        assert_eq!(add(3), Ok((4, last - 2)));
        assert_eq!(add(4), Err(-4));
        assert_eq!(all.map_name(last).unwrap(), format!("{}#000003", last - 3));
        assert_eq!(all.since(0), BTreeSet::from([2, 3, 4]));
        assert_eq!(all.since(all.changes()), BTreeSet::new());
        // Whoever asked for its end can have a new one at once.
        assert!(all.get(2).unwrap().end() && all.get(2).is_none() && all.find(2).is_some());
    }

    #[test]
    fn instances_end() {
        let (all, numbers) = dungeons();
        let dungeon = all.add(order(1), 0, 1000, &numbers, || 0).unwrap();
        let players = |count| dungeon.places[0].info.players.store(count, Ordering::Relaxed);
        assert_eq!(dungeon.look(1009), (false, None));
        assert_eq!(dungeon.look(1010), (false, Some(End::Deserted)));
        players(1);
        assert_eq!(dungeon.look(1011), (true, None));
        assert_eq!(dungeon.look(1099), (false, None));
        assert_eq!(dungeon.look(1100), (false, Some(End::TimeUp)));
        players(0);
        assert_eq!((dungeon.look(1050), dungeon.deserted()), ((true, None), 1060));
    }
}
