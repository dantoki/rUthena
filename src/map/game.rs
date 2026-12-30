//! What all map workers share.

use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Instant;

use rusthena_data::GameData;
use rusthena_script::Vars;

use crate::dungeon::Dungeons;
use crate::metrics::Times;
use crate::npc::{Npc, Npcs, Setup};
use crate::rules::bindings::Bindings;
use crate::rules::command::{Online, find_name};
use crate::rules::{Rules, Settings};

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
    pub(crate) ticks: Arc<Times>,
    /// Living monsters by the event they trigger, for scripts elsewhere.
    monsters: Mutex<HashMap<Option<Arc<str>>, u32>>,
}

impl MapInfo {
    pub fn new(worker: usize) -> Self {
        Self { worker, players: AtomicU32::new(0), ticks: Arc::default(), monsters: Mutex::default() }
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
            // Those without any.
            Some("") => monsters.get(&None).copied().unwrap_or(0),
            Some(event) => monsters.get(&Some(Arc::from(event))).copied().unwrap_or(0),
            None => monsters.values().sum(),
        }
    }
}

type MapFlags = HashMap<String, String>;

/// The flags of all maps, for those who ask from another one.
#[derive(Default)]
pub(crate) struct Flags {
    maps: RwLock<HashMap<String, MapFlags>>,
    version: std::sync::atomic::AtomicU64,
}

impl Flags {
    /// Rises with every change.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn of(&self, map: &str) -> MapFlags {
        self.maps.read().unwrap_or_else(PoisonError::into_inner).get(map).cloned().unwrap_or_default()
    }

    /// Replaces the flags of all maps.
    pub fn begin(&self, all: impl Iterator<Item = (String, MapFlags)>) {
        *self.maps.write().unwrap_or_else(PoisonError::into_inner) = all.collect();
        self.version.fetch_add(1, Ordering::Release);
    }

    /// A map that is gone for good.
    pub fn forget(&self, map: &str) {
        self.maps.write().unwrap_or_else(PoisonError::into_inner).remove(map);
    }

    #[cfg(test)]
    pub fn instances(&self) -> usize {
        self.maps.read().unwrap().keys().filter(|map| map.contains('#')).count()
    }

    pub fn change(&self, map: &str, flag: &str, value: Option<&str>) {
        let mut maps = self.maps.write().unwrap_or_else(PoisonError::into_inner);
        let flags = maps.entry(map.to_owned()).or_default();
        match value {
            Some(value) => drop(flags.insert(flag.to_owned(), value.to_owned())),
            None => drop(flags.remove(flag)),
        }
        self.version.fetch_add(1, Ordering::Release);
    }
}

/// A setting that is not as it was when the rules were read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NewSetting {
    pub value: String,
    /// rAthena converts some settings after it read them from a file, but
    /// takes those of `setbattleflag` as they are.
    pub from_file: bool,
}

/// By the name in small letters.
pub(crate) type ChangedSettings = HashMap<String, NewSetting>;

fn lower(settings: &Settings) -> Settings {
    settings.iter().map(|(name, value)| (name.to_ascii_lowercase(), value.clone())).collect()
}

/// What stays when files are read again.
pub struct Common {
    /// Those that are always there; instances have more.
    pub maps: HashMap<String, MapInfo>,
    pub(crate) dungeons: Dungeons,
    /// `$name`, saved.
    server_vars: Mutex<Vars>,
    /// `$@name`.
    temp_vars: Mutex<Vars>,
    vars_changed: AtomicBool,
    next_id: AtomicU32,
    /// Keys under which plugins stored something since the start.
    plugin_keys: Mutex<HashMap<String, HashSet<String>>>,
    pub(crate) started: Instant,
    pub(crate) night: AtomicBool,
    pub(crate) flags: Flags,
    /// Settings of `conf/battle` that changed since the rules were read.
    settings: Mutex<ChangedSettings>,
    pub(crate) bindings: Bindings,
    /// What scripts changed about items and monsters.
    pub(crate) changes: crate::changes::Changed,
    /// The walls that scripts built, and on which map.
    pub(crate) walls: Mutex<HashMap<String, String>>,
    /// The maps of monsters and other units.
    pub(crate) whereabouts: crate::whereabouts::Whereabouts,
    /// Everyone in the world by account.
    online: RwLock<HashMap<u32, Online>>,
}

/// What the files say, and what all maps have in common.
pub struct Game {
    pub data: GameData,
    /// Without them, the few rules of our own apply.
    pub rules: Option<Arc<Rules>>,
    pub rates: Rates,
    pub npcs: Arc<Npcs>,
    /// What went wrong in scripts, and how often.
    problems: Mutex<HashMap<String, u32>>,
    /// Where each monster lives and how many, most first.
    spawns: RwLock<HashMap<i64, Vec<(u16, u32)>>>,
    pub(crate) common: Arc<Common>,
}

impl Deref for Game {
    type Target = Common;

    fn deref(&self) -> &Common {
        &self.common
    }
}

fn lock(vars: &Mutex<Vars>) -> MutexGuard<'_, Vars> {
    vars.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Game {
    pub fn new(data: GameData, rates: Rates, npcs: Npcs, maps: HashMap<String, MapInfo>, vars: Vars) -> Self {
        // NPC ids are handed out from FIRST_ID in reading order.
        let first = crate::npc::FIRST_ID + data.npcs.entries.len() as u32 + 1;
        let common = Common {
            maps,
            dungeons: Dungeons::default(),
            server_vars: Mutex::new(vars),
            temp_vars: Mutex::default(),
            vars_changed: AtomicBool::new(false),
            next_id: AtomicU32::new(first),
            plugin_keys: Mutex::default(),
            started: Instant::now(),
            night: AtomicBool::new(false),
            flags: Flags::default(),
            settings: Mutex::default(),
            bindings: Bindings::default(),
            changes: Default::default(),
            walls: Mutex::default(),
            whereabouts: Default::default(),
            online: RwLock::default(),
        };
        Self {
            data,
            rules: None,
            rates,
            npcs: Arc::new(npcs),
            problems: Mutex::default(),
            spawns: RwLock::default(),
            common: Arc::new(common),
        }
    }

    /// The same world with other files.
    pub(crate) fn renewed(&self, data: GameData, rules: Option<Arc<Rules>>, rates: Rates, npcs: Arc<Npcs>) -> Self {
        let spawns = self.spawns.read().unwrap_or_else(PoisonError::into_inner).clone();
        let (problems, common) = (Mutex::default(), self.common.clone());
        Self { data, rules, rates, npcs, problems, spawns: RwLock::new(spawns), common }
    }

    /// Notes where the monsters live. The rules have to be known.
    pub(crate) fn note_spawns(&self, setups: &HashMap<String, Setup>) {
        let mut all: HashMap<i64, HashMap<u16, u32>> = HashMap::new();
        for (map, setup) in setups {
            let Some(number) = self.map_number(map) else { continue };
            for spawn in &setup.spawns {
                *all.entry(spawn.mob.id.into()).or_default().entry(number).or_default() += spawn.count;
            }
        }
        let sorted = |maps: HashMap<u16, u32>| {
            let mut maps: Vec<_> = maps.into_iter().collect();
            maps.sort_by_key(|(map, count)| (std::cmp::Reverse(*count), *map));
            maps
        };
        let all = all.into_iter().map(|(mob, maps)| (mob, sorted(maps))).collect();
        *self.spawns.write().unwrap_or_else(PoisonError::into_inner) = all;
    }

    pub(crate) fn spawns_of(&self, mob: i64) -> Vec<(u16, u32)> {
        self.spawns.read().unwrap_or_else(PoisonError::into_inner).get(&mob).cloned().unwrap_or_default()
    }

    /// Notes monsters that came to a map, or that no longer live there.
    pub(crate) fn change_spawns(&self, map: &str, mob: i64, change: i64) {
        let Some(number) = self.map_number(map) else { return };
        let mut all = self.spawns.write().unwrap_or_else(PoisonError::into_inner);
        let maps = all.entry(mob).or_default();
        match maps.iter_mut().find(|(m, _)| *m == number) {
            Some((_, count)) => *count = (i64::from(*count) + change).max(0) as u32,
            None => maps.push((number, change.max(0) as u32)),
        }
        maps.retain(|(_, count)| *count > 0);
        maps.sort_by_key(|(map, count)| (std::cmp::Reverse(*count), *map));
    }

    /// A function that scripts share.
    pub(crate) fn function(&self, name: &rusthena_script::Symbol) -> Option<Arc<rusthena_script::Program>> {
        self.npcs.function(name).or_else(|| self.data.npcs.functions.get(name).cloned())
    }

    /// `setbattleflag`.
    pub(crate) fn change_setting(&self, name: &str, value: &str) {
        let mut all = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        all.insert(name.to_ascii_lowercase(), NewSetting { value: value.to_owned(), from_file: false });
    }

    pub(crate) fn changed_settings(&self) -> ChangedSettings {
        self.settings.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The settings as they are now: those of the files, and what scripts and
    /// game masters changed since.
    pub(crate) fn current_settings(&self, read: &Settings) -> (Settings, Settings) {
        let (mut files, mut others) = (lower(read), Settings::new());
        for (name, new) in self.changed_settings() {
            if new.from_file { &mut files } else { &mut others }.insert(name, new.value);
        }
        (files, others)
    }

    /// Takes over the settings of the files as they are now. Returns those
    /// that differ from before. What the files do not name stays.
    pub(crate) fn renew_settings(&self, read: &Settings, new: &Settings) -> Vec<(String, String)> {
        let mut changed = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        let (read, new) = (lower(read), lower(new));
        let is_same = |name: &str, value: &String| match changed.get(name) {
            Some(now) => now.from_file && now.value == *value,
            None => read.get(name) == Some(value),
        };
        let differ = new.iter().filter(|(name, value)| !is_same(name, value));
        let differ = differ.map(|(name, value)| (name.clone(), value.clone())).collect();
        changed.retain(|name, _| !new.contains_key(name));
        let later = new.into_iter().filter(|(name, value)| read.get(name) != Some(value));
        changed.extend(later.map(|(name, value)| (name, NewSetting { value, from_file: true })));
        differ
    }

    /// Puts them back, as what should have followed them failed.
    pub(crate) fn keep_settings(&self, settings: ChangedSettings) {
        *self.settings.lock().unwrap_or_else(PoisonError::into_inner) = settings;
    }

    /// Notes that somebody is on this map now, or gone.
    pub(crate) fn note_online(&self, account: u32, online: Option<Online>) {
        let mut all = self.online.write().unwrap_or_else(PoisonError::into_inner);
        match online {
            Some(online) => drop(all.insert(account, online)),
            None => drop(all.remove(&account)),
        }
    }

    /// Nobody sees the new map before the player is on the way there, or what
    /// they send would come first and find nobody.
    pub(crate) fn move_online(&self, account: u32, online: Online, send: impl FnOnce()) {
        let mut all = self.online.write().unwrap_or_else(PoisonError::into_inner);
        send();
        all.insert(account, online);
    }

    pub(crate) fn online(&self, account: u32) -> Option<Online> {
        self.online.read().unwrap_or_else(PoisonError::into_inner).get(&account).cloned()
    }

    pub(crate) fn online_named(&self, name: &[u8], partial: bool) -> Option<u32> {
        let all = self.online.read().unwrap_or_else(PoisonError::into_inner);
        find_name(all.iter().map(|(id, o)| (*id, &o.name[..])), name, partial)
    }

    pub(crate) fn online_character(&self, character: u32) -> Option<u32> {
        let all = self.online.read().unwrap_or_else(PoisonError::into_inner);
        all.iter().find(|(_, o)| o.character == character).map(|(id, _)| *id)
    }

    /// The account of someone by the number of the account or the character.
    pub(crate) fn online_by_id(&self, id: u32) -> Option<u32> {
        self.online(id).map(|_| id).or_else(|| self.online_character(id))
    }

    /// The maps with somebody on them, and how many.
    pub(crate) fn crowded(&self) -> Vec<(String, u32)> {
        let mut maps: HashMap<String, u32> = HashMap::new();
        for online in self.online.read().unwrap_or_else(PoisonError::into_inner).values() {
            *maps.entry(online.map.clone()).or_default() += 1;
        }
        maps.into_iter().collect()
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

    /// The first of so many ids in a row.
    pub(crate) fn new_ids(&self, count: u32) -> u32 {
        self.next_id.fetch_add(count, Ordering::Relaxed)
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

    /// The ground of any map.
    pub(crate) fn cells_of(&self, map: &str) -> Option<Arc<crate::cells::Cells>> {
        let source = || Some(self.dungeons.of_map(map)?.place(map)?.source.clone());
        let all = &self.dungeons;
        all.template(map).or_else(|| all.template(&source()?)).map(|t| t.cells)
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
        self.npcs.get(id).or_else(|| self.dungeons.npc(id))
    }

    pub(crate) fn npc_named(&self, name: &str) -> Option<Arc<Npc>> {
        self.npcs.named(name).or_else(|| self.dungeons.npc_named(name))
    }

    /// `Name::OnLabel`.
    pub(crate) fn npc_event(&self, text: &str) -> Option<(Arc<Npc>, u32)> {
        let (name, label) = text.rsplit_once("::")?;
        let npc = self.npc_named(name)?;
        let label = npc.label(label)?;
        Some((npc, label))
    }
}
