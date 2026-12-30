//! What all map workers share.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusthena_data::GameData;
use rusthena_script::Vars;

use crate::dungeon::Dungeons;
use crate::npc::{Npc, Npcs};

/// How generous the server is, in percent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rates {
    pub base_exp: u32,
    pub job_exp: u32,
    pub drop: u32,
    /// Share of the next level's experience lost on death, in percent.
    pub death_penalty: u32,
}

impl Default for Rates {
    fn default() -> Self {
        Self { base_exp: 100, job_exp: 100, drop: 100, death_penalty: 1 }
    }
}

pub struct MapInfo {
    pub worker: usize,
    pub players: AtomicU32,
    /// Living monsters by the event they trigger, for scripts elsewhere.
    monsters: Mutex<HashMap<Option<Arc<str>>, u32>>,
}

impl MapInfo {
    pub fn new(worker: usize) -> Self {
        Self { worker, players: AtomicU32::new(0), monsters: Mutex::default() }
    }

    pub(crate) fn count_monster(&self, event: Option<&Arc<str>>, up: bool) {
        let mut monsters = self.monsters.lock().unwrap_or_else(PoisonError::into_inner);
        let count = monsters.entry(event.cloned()).or_default();
        *count = if up { *count + 1 } else { count.saturating_sub(1) };
        if *count == 0 {
            monsters.remove(&event.cloned());
        }
    }

    /// Monsters with this event, or all.
    pub(crate) fn monsters(&self, event: Option<&str>) -> u32 {
        let monsters = self.monsters.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            Some(event) => monsters.get(&Some(Arc::from(event))).copied().unwrap_or(0),
            None => monsters.values().sum(),
        }
    }
}

pub struct Game {
    pub data: GameData,
    /// Without them, the few rules of our own apply.
    pub rules: Option<Arc<crate::rules::Rules>>,
    pub rates: Rates,
    pub npcs: Npcs,
    /// Those that are always there; instances have more.
    pub maps: HashMap<String, MapInfo>,
    pub(crate) dungeons: Dungeons,
    /// `$name`, saved.
    server_vars: Mutex<Vars>,
    /// `$@name`.
    temp_vars: Mutex<Vars>,
    vars_changed: AtomicBool,
    /// What went wrong in scripts, and how often.
    problems: Mutex<HashMap<String, u32>>,
    next_id: AtomicU32,
    /// Keys under which plugins stored something since the start.
    plugin_keys: Mutex<HashMap<String, HashSet<String>>>,
}

fn lock(vars: &Mutex<Vars>) -> MutexGuard<'_, Vars> {
    vars.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Game {
    pub fn new(data: GameData, rates: Rates, npcs: Npcs, maps: HashMap<String, MapInfo>, vars: Vars) -> Self {
        // NPC ids are handed out from FIRST_ID in reading order.
        let first = crate::npc::FIRST_ID + data.npcs.entries.len() as u32 + 1;
        Self {
            data,
            rules: None,
            rates,
            npcs,
            maps,
            dungeons: Dungeons::default(),
            server_vars: Mutex::new(vars),
            temp_vars: Mutex::default(),
            vars_changed: AtomicBool::new(false),
            problems: Mutex::default(),
            next_id: AtomicU32::new(first),
            plugin_keys: Mutex::default(),
        }
    }

    pub fn server_vars(&self) -> MutexGuard<'_, Vars> {
        lock(&self.server_vars)
    }

    pub fn temp_vars(&self) -> MutexGuard<'_, Vars> {
        lock(&self.temp_vars)
    }

    /// Counts a script problem and says whether it is new.
    pub(crate) fn note_problem(&self, problem: &str) -> bool {
        const MOST: usize = 10_000;
        let mut problems = self.problems.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = problems.get_mut(problem) {
            *count += 1;
            return false;
        }
        if problems.len() < MOST {
            problems.insert(problem.to_owned(), 1);
        }
        true
    }

    /// Script problems, most frequent first.
    pub fn problems(&self) -> Vec<(String, u32)> {
        let problems = self.problems.lock().unwrap_or_else(PoisonError::into_inner);
        let mut list: Vec<_> = problems.iter().map(|(text, count)| (text.clone(), *count)).collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        list
    }

    /// Whether a plugin may use this key: a new one counts towards its limit.
    pub(crate) fn may_name(&self, plugin: &str, key: &str) -> bool {
        const MOST: usize = 10_000;
        let mut all = self.plugin_keys.lock().unwrap_or_else(PoisonError::into_inner);
        let keys = all.entry(plugin.to_owned()).or_default();
        keys.contains(key) || (keys.len() < MOST && keys.insert(key.to_owned()))
    }

    pub fn mark_changed(&self) {
        self.vars_changed.store(true, Ordering::Relaxed);
    }

    /// The server's variables, if they changed since the last call.
    pub fn changed_vars(&self) -> Option<Vars> {
        self.vars_changed.swap(false, Ordering::Relaxed).then(|| self.server_vars().clone())
    }

    /// Ids for monsters are used once.
    pub fn new_id(&self) -> u32 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn players_on(&self, map: &str) -> Option<u32> {
        self.map_info(map, |m| m.players.load(Ordering::Relaxed))
    }

    pub fn players(&self) -> u32 {
        let dungeons = self.dungeons.all();
        let inside = dungeons.iter().flat_map(|d| &d.places).map(|p| &p.info);
        self.maps.values().chain(inside).map(|m| m.players.load(Ordering::Relaxed)).sum()
    }

    /// Reads what is known of a map, which may be one of an instance.
    pub(crate) fn map_info<T>(&self, map: &str, read: impl FnOnce(&MapInfo) -> T) -> Option<T> {
        match self.maps.get(map) {
            Some(info) => Some(read(info)),
            None => Some(read(&self.dungeons.of_map(map)?.place(map)?.info)),
        }
    }

    pub(crate) fn has_map(&self, map: &str) -> bool {
        self.map_info(map, |_| ()).is_some()
    }

    /// The number of a map in the rules.
    pub(crate) fn map_number(&self, map: &str) -> Option<u16> {
        let known = self.rules.as_ref()?.maps.get(map).copied();
        known.or_else(|| Some(self.dungeons.of_map(map)?.place(map)?.number))
    }

    pub(crate) fn map_name(&self, number: u16) -> Option<String> {
        let known = self.rules.as_ref()?.map_name(number).map(str::to_owned);
        known.or_else(|| self.dungeons.map_name(number))
    }

    pub(crate) fn npc(&self, id: u32) -> Option<Arc<Npc>> {
        self.npcs.get(id).cloned().or_else(|| self.dungeons.npc(id))
    }

    pub(crate) fn npc_named(&self, name: &str) -> Option<Arc<Npc>> {
        self.npcs.named(name).cloned().or_else(|| self.dungeons.npc_named(name))
    }

    /// `Name::OnLabel`.
    pub(crate) fn npc_event(&self, text: &str) -> Option<(Arc<Npc>, u32)> {
        let (name, label) = text.rsplit_once("::")?;
        let npc = self.npc_named(name)?;
        let label = npc.label(label)?;
        Some((npc, label))
    }
}
