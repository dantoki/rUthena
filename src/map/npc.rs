//! Every NPC, shop and portal of the server. The records never change, so all
//! map workers share them; what can change is kept by the NPC's own map.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use rusthena_data::GameData;
use rusthena_protocol::Pos;
use rusthena_script::file::{Entry, Place, Shop};
use rusthena_script::{Program, Symbol};
use tracing::{debug, warn};

/// Object ids below this belong to accounts and items on the floor.
pub const FIRST_ID: u32 = 110_000_000;
/// The map of NPCs without a place.
pub const NOWHERE: &str = "-";
const PORTAL_SPRITE: u16 = 45;

#[derive(Debug, Clone)]
pub enum Kind {
    Script(Arc<Program>),
    Shop(Arc<Shop>),
    Portal { map: String, to: Pos },
}

#[derive(Debug, Clone)]
pub struct Npc {
    pub id: u32,
    /// Unique, used by scripts to find it.
    pub name: String,
    /// What players see, with a hidden part after `#`.
    pub shown: String,
    pub map: String,
    pub pos: Pos,
    pub dir: u8,
    /// `None` for invisible ones.
    pub sprite: Option<u16>,
    /// Cells to each side that trigger it.
    pub touch: Option<(u16, u16)>,
    pub disabled: bool,
    /// The instance it is a copy for; 0 for none.
    pub instance: u32,
    pub kind: Kind,
    /// The NPC it is a duplicate of; 0 for none.
    pub source: u32,
    /// The script file it comes from.
    pub file: Option<Arc<str>>,
    /// The only character who sees it; 0 for everyone.
    pub owner: u32,
}

impl Npc {
    /// One that is made while the server runs.
    #[expect(clippy::too_many_arguments, reason = "an NPC is little more than these")]
    pub(crate) fn made(
        id: u32,
        name: &str,
        kind: Kind,
        map: &str,
        pos: Pos,
        touch: Option<(u16, u16)>,
        sprite: Option<u16>,
        dir: u8,
    ) -> Self {
        let sprite = if matches!(kind, Kind::Portal { .. }) { Some(PORTAL_SPRITE) } else { sprite };
        Self { map: map.to_owned(), pos, touch, sprite, dir, ..blank(id, name, kind) }
    }

    pub fn program(&self) -> Option<&Arc<Program>> {
        match &self.kind {
            Kind::Script(program) => Some(program),
            _ => None,
        }
    }

    pub fn visible_name(&self) -> &str {
        self.shown.split('#').next().unwrap_or("")
    }

    /// The position of a label such as `OnInit`.
    pub fn label(&self, name: &str) -> Option<u32> {
        self.program()?.label(name)
    }
}

/// A line that puts monsters on a map.
#[derive(Debug, Clone)]
pub struct Spawn {
    pub mob: Arc<rusthena_data::Mob>,
    pub name: String,
    pub level: u16,
    pub pos: Pos,
    pub span: (u16, u16),
    pub count: u32,
    pub delay_ms: u64,
    pub random_ms: u64,
    pub event: Option<Arc<str>>,
    pub file: Option<Arc<str>>,
}

/// What one map starts with.
#[derive(Debug, Default, Clone)]
pub struct Setup {
    pub npcs: Vec<Arc<Npc>>,
    pub spawns: Vec<Spawn>,
    pub flags: HashMap<String, String>,
}

#[derive(Default)]
struct Registry {
    by_id: HashMap<u32, Arc<Npc>>,
    by_name: HashMap<String, u32>,
    /// NPCs by lower-case name of a label that starts with `On`.
    events: HashMap<String, Vec<(Arc<Npc>, u32)>>,
}

impl Registry {
    fn named(&self, name: &str) -> Option<&Arc<Npc>> {
        self.by_id.get(self.by_name.get(name)?)
    }

    fn listeners(&self, label: &str) -> &[(Arc<Npc>, u32)] {
        self.events.get(label).map_or(&[], Vec::as_slice)
    }

    fn add(&mut self, npc: Npc) -> Arc<Npc> {
        let npc = Arc::new(npc);
        self.add_shared(npc.clone());
        npc
    }

    fn add_shared(&mut self, npc: Arc<Npc>) {
        self.by_id.insert(npc.id, npc.clone());
        self.by_name.entry(npc.name.clone()).or_insert(npc.id);
        if let Some(program) = npc.program() {
            for (label, pc) in &program.labels {
                let label = label.name();
                if label.starts_with("on") {
                    self.events.entry(label.to_string()).or_default().push((npc.clone(), *pc));
                }
            }
        }
    }

    fn remove(&mut self, id: u32) -> bool {
        let Some(npc) = self.by_id.remove(&id) else { return false };
        if self.by_name.get(&npc.name) == Some(&id) {
            self.by_name.remove(&npc.name);
        }
        self.events.retain(|_, all| {
            all.retain(|(n, _)| n.id != id);
            !all.is_empty()
        });
        true
    }
}

/// What changed since the files were read.
#[derive(Default)]
struct Late {
    more: Registry,
    functions: HashMap<Symbol, Arc<Program>>,
    /// Those of the files that were taken away.
    gone: HashSet<u32>,
}

/// All that a server start or a reload found, which needs no lock, and the
/// few that came or went afterwards.
#[derive(Default)]
pub struct Npcs {
    fixed: Registry,
    late: RwLock<Late>,
    is_changed: AtomicBool,
}

impl Npcs {
    fn late(&self) -> Option<RwLockReadGuard<'_, Late>> {
        let changed = self.is_changed.load(Ordering::Acquire);
        changed.then(|| self.late.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn get(&self, id: u32) -> Option<Arc<Npc>> {
        if let Some(late) = self.late() {
            if let Some(npc) = late.more.by_id.get(&id) {
                return Some(npc.clone());
            }
            if late.gone.contains(&id) {
                return None;
            }
        }
        self.fixed.by_id.get(&id).cloned()
    }

    /// Stands for the server itself, where a script belongs to no NPC.
    pub fn system(&self) -> Arc<Npc> {
        self.fixed.by_id[&FIRST_ID].clone()
    }

    pub fn named(&self, name: &str) -> Option<Arc<Npc>> {
        let late = self.late();
        let new = late.as_ref().and_then(|late| late.more.named(name));
        let old = || self.fixed.named(name).filter(|n| late.as_ref().is_none_or(|l| !l.gone.contains(&n.id)));
        new.or_else(old).cloned()
    }

    pub fn len(&self) -> usize {
        self.fixed.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fixed.by_id.is_empty()
    }

    /// All NPCs with this label.
    pub fn listeners(&self, label: &str) -> Vec<(Arc<Npc>, u32)> {
        let label = label.to_ascii_lowercase();
        let mut all = self.fixed.listeners(&label).to_vec();
        if let Some(late) = self.late() {
            all.retain(|(npc, _)| !late.gone.contains(&npc.id));
            all.extend_from_slice(late.more.listeners(&label));
        }
        all
    }

    /// A function of the scripts that was read after the others.
    pub(crate) fn function(&self, name: &Symbol) -> Option<Arc<Program>> {
        self.late()?.functions.get(name).cloned()
    }

    /// Those that `wanted` chooses.
    pub(crate) fn all(&self, wanted: impl Fn(&Npc) -> bool) -> Vec<Arc<Npc>> {
        let late = self.late();
        let old = self.fixed.by_id.values().filter(|n| late.as_ref().is_none_or(|l| !l.gone.contains(&n.id)));
        let new = late.iter().flat_map(|l| l.more.by_id.values());
        old.chain(new).filter(|n| wanted(n)).cloned().collect()
    }

    /// Adds what a file has while the server runs. The numbers of the NPCs
    /// follow `first`.
    pub(crate) fn extend(
        &self,
        data: &GameData,
        more: &rusthena_data::Npcs,
        first: u32,
        has_map: impl Fn(&str) -> bool,
    ) -> HashMap<String, Setup> {
        let mut added = Registry::default();
        let setups = place_all(data, more, &mut added, first, has_map, |name| self.named(name));
        let mut late = self.late.write().unwrap_or_else(PoisonError::into_inner);
        let mut npcs: Vec<_> = added.by_id.into_values().collect();
        npcs.sort_unstable_by_key(|n| n.id);
        npcs.into_iter().for_each(|npc| late.more.add_shared(npc));
        late.functions.extend(more.functions.iter().map(|(name, program)| (*name, program.clone())));
        self.is_changed.store(true, Ordering::Release);
        setups
    }

    /// Adds one that a script made.
    pub(crate) fn add(&self, npc: Npc) -> Arc<Npc> {
        let npc = Arc::new(npc);
        self.late.write().unwrap_or_else(PoisonError::into_inner).more.add_shared(npc.clone());
        self.is_changed.store(true, Ordering::Release);
        npc
    }

    pub(crate) fn remove(&self, id: u32) {
        let mut late = self.late.write().unwrap_or_else(PoisonError::into_inner);
        if !late.more.remove(id) && self.fixed.by_id.contains_key(&id) {
            late.gone.insert(id);
        }
        self.is_changed.store(true, Ordering::Release);
    }

    /// Takes away those of an instance, which only scripts can have made.
    pub(crate) fn forget_instance(&self, id: u32) {
        if self.late().is_none_or(|late| late.more.by_id.values().all(|npc| npc.instance != id)) {
            return;
        }
        let mut late = self.late.write().unwrap_or_else(PoisonError::into_inner);
        let gone: Vec<u32> = late.more.by_id.values().filter(|npc| npc.instance == id).map(|npc| npc.id).collect();
        gone.iter().for_each(|id| _ = late.more.remove(*id));
    }

    /// How many came after the start or the last reload.
    #[cfg(test)]
    pub(crate) fn count_late(&self) -> (usize, usize) {
        self.late().map_or((0, 0), |late| (late.more.by_id.len(), late.more.events.len()))
    }

    /// Sorts everything in the script files by map. Places on maps that do not
    /// exist are left out. The numbers of the NPCs follow `first`.
    pub fn build(data: &GameData, first: u32, has_map: impl Fn(&str) -> bool) -> (Self, HashMap<String, Setup>) {
        let mut fixed = Registry::default();
        // Item scripts run without an NPC; they get this one.
        let nobody = Program::default_empty("item");
        fixed.add(blank(FIRST_ID, "", Kind::Script(Arc::new(nobody))));
        let setups = place_all(data, &data.npcs, &mut fixed, first, has_map, |_| None);
        (Self { fixed, ..Self::default() }, setups)
    }
}

/// Makes NPCs of all entries and notes on which map they are.
fn place_all(
    data: &GameData,
    read: &rusthena_data::Npcs,
    all: &mut Registry,
    first: u32,
    has_map: impl Fn(&str) -> bool,
    elsewhere: impl Fn(&str) -> Option<Arc<Npc>>,
) -> HashMap<String, Setup> {
    let mut maps: HashMap<String, Setup> = HashMap::new();
    let mut missing = 0;
    let mut next_id = first;
    for (index, entry) in read.entries.iter().enumerate() {
        let file = read.file_of(index);
        let place = match entry {
            Entry::Script { place, .. } | Entry::Duplicate { place, .. } | Entry::Shop { place, .. } => place.as_ref(),
            Entry::Warp { place, .. } | Entry::Monster { place, .. } => Some(place),
            Entry::Function { .. } | Entry::MapFlag { .. } => None,
        };
        if let Some(place) = place.filter(|p| !has_map(&p.map)) {
            debug!("{} does not exist", place.map);
            missing += 1;
            continue;
        }
        next_id += 1;
        let npc = match entry {
            Entry::Function { .. } => continue,
            Entry::MapFlag { map, flag, value } => {
                let flags = &mut maps.entry(map.clone()).or_default().flags;
                if value.eq_ignore_ascii_case("off") {
                    flags.remove(flag);
                } else {
                    flags.insert(flag.clone(), value.clone());
                }
                continue;
            }
            Entry::Monster { place, span, name, level, monster, count, delay_ms, random_ms, event, .. } => {
                let Some(mob) = data.mobs.find(monster) else {
                    warn!("{}: monster {monster} is unknown", place.map);
                    continue;
                };
                let spawn = Spawn {
                    mob: mob.clone(),
                    name: shown_name(name, mob),
                    level: level.filter(|l| *l > 0).unwrap_or(mob.level),
                    pos: Pos::new(place.x, place.y),
                    span: *span,
                    count: *count,
                    delay_ms: *delay_ms,
                    random_ms: *random_ms,
                    event: event.as_deref().map(Arc::from),
                    file: file.cloned(),
                };
                maps.entry(place.map.clone()).or_default().spawns.push(spawn);
                continue;
            }
            Entry::Warp { place, name, span, to } => {
                if !has_map(&to.map) {
                    debug!("portal {name} on {} leads to unknown map {}", place.map, to.map);
                    continue;
                }
                let kind = Kind::Portal { map: to.map.clone(), to: Pos::new(to.x, to.y) };
                let base = blank(next_id, name, kind);
                Npc { sprite: Some(PORTAL_SPRITE), touch: Some(*span), ..at(base, Some(place)) }
            }
            Entry::Script { place, name, sprite, touch, disabled, program } => {
                let base = blank(next_id, name, Kind::Script(program.clone()));
                let sprite = sprite_of(data, sprite);
                Npc { sprite, touch: *touch, disabled: *disabled, ..at(base, place.as_ref()) }
            }
            Entry::Shop { place, name, sprite, shop } => {
                let base = blank(next_id, name, Kind::Shop(shop.clone()));
                Npc { sprite: sprite_of(data, sprite), ..at(base, place.as_ref()) }
            }
            Entry::Duplicate { place, name, source, sprite, touch } => {
                let Some(source) = all.named(source).cloned().or_else(|| elsewhere(source)) else {
                    warn!("{name} copies {source}, which does not exist");
                    continue;
                };
                let kind = source.kind.clone();
                let touch = touch.or(source.touch);
                let sprite = sprite_of(data, sprite);
                Npc { sprite, touch, source: source.id, ..at(blank(next_id, name, kind), place.as_ref()) }
            }
        };
        // `Manager#schg_cas01` stands nowhere but runs this castle, so it
        // belongs to the thread of that map.
        let home = npc.name.rsplit('#').next().filter(|map| npc.map == NOWHERE && has_map(map)).map(Into::into);
        let npc = all.add(Npc { map: home.unwrap_or(npc.map.clone()), file: file.cloned(), ..npc });
        maps.entry(npc.map.clone()).or_default().npcs.push(npc);
    }
    if missing > 0 {
        warn!("{missing} script entries are on maps this server does not have");
    }
    maps
}

/// `--en--` and `--ja--` stand for the name in the monster table.
pub fn shown_name(name: &str, mob: &rusthena_data::Mob) -> String {
    match name {
        "" | "--en--" | "--ja--" => mob.name.clone(),
        other => other.split('#').next().unwrap_or(other).to_owned(),
    }
}

/// `Shown#hidden::Unique`.
fn blank(id: u32, name: &str, kind: Kind) -> Npc {
    let (shown, unique) = name.split_once("::").unwrap_or((name, name));
    Npc {
        id,
        name: unique.to_owned(),
        shown: shown.to_owned(),
        map: NOWHERE.into(),
        pos: Pos::default(),
        dir: 0,
        sprite: None,
        touch: None,
        disabled: false,
        instance: 0,
        kind,
        source: 0,
        file: None,
        owner: 0,
    }
}

fn at(npc: Npc, place: Option<&Place>) -> Npc {
    match place {
        Some(p) => Npc { map: p.map.clone(), pos: Pos::new(p.x, p.y), dir: p.dir % 8, ..npc },
        None => npc,
    }
}

/// A sprite number, a constant, or the name of a monster.
pub fn sprite_of(data: &GameData, text: &str) -> Option<u16> {
    let number = text.parse::<i64>().ok().or_else(|| data.constant(text));
    match number {
        Some(number) => u16::try_from(number).ok(),
        None => data.mobs.find(text).and_then(|m| u16::try_from(m.id).ok()),
    }
}
