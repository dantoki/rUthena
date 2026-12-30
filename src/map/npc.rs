//! Every NPC, shop and portal of the server. The records never change, so all
//! map workers share them; what can change is kept by the NPC's own map.

use std::collections::HashMap;
use std::sync::Arc;

use rusthena_data::GameData;
use rusthena_protocol::Pos;
use rusthena_script::Program;
use rusthena_script::file::{Entry, Place, Shop};
use tracing::{debug, warn};

/// Object ids below this belong to accounts and items on the floor.
pub const FIRST_ID: u32 = 110_000_000;
/// The map of NPCs without a place.
pub const NOWHERE: &str = "-";
const PORTAL_SPRITE: u16 = 45;

#[derive(Debug)]
pub enum Kind {
    Script(Arc<Program>),
    Shop(Arc<Shop>),
    Portal { map: String, to: Pos },
}

#[derive(Debug)]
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
}

impl Npc {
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
}

/// What one map starts with.
#[derive(Default, Clone)]
pub struct Setup {
    pub npcs: Vec<Arc<Npc>>,
    pub spawns: Vec<Spawn>,
    pub flags: HashMap<String, String>,
}

#[derive(Default)]
pub struct Npcs {
    by_id: HashMap<u32, Arc<Npc>>,
    by_name: HashMap<String, u32>,
    /// NPCs by lower-case name of a label that starts with `On`.
    events: HashMap<String, Vec<(Arc<Npc>, u32)>>,
}

impl Npcs {
    pub fn get(&self, id: u32) -> Option<&Arc<Npc>> {
        self.by_id.get(&id)
    }

    /// Stands for the server itself, where a script belongs to no NPC.
    pub fn system(&self) -> Arc<Npc> {
        self.by_id[&FIRST_ID].clone()
    }

    pub fn named(&self, name: &str) -> Option<&Arc<Npc>> {
        self.get(*self.by_name.get(name)?)
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// All NPCs with this label.
    pub fn listeners(&self, label: &str) -> &[(Arc<Npc>, u32)] {
        self.events.get(&label.to_ascii_lowercase()).map_or(&[], Vec::as_slice)
    }

    /// `Name::OnLabel`.
    pub fn event(&self, text: &str) -> Option<(&Arc<Npc>, u32)> {
        let (name, label) = text.rsplit_once("::")?;
        let npc = self.named(name)?;
        Some((npc, npc.label(label)?))
    }

    fn add(&mut self, npc: Npc) -> Arc<Npc> {
        let npc = Arc::new(npc);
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
        npc
    }

    /// Sorts everything in the script files by map. Places on maps that do not
    /// exist are left out.
    pub fn build(data: &GameData, has_map: impl Fn(&str) -> bool) -> (Self, HashMap<String, Setup>) {
        let mut all = Self::default();
        let mut maps: HashMap<String, Setup> = HashMap::new();
        let mut missing = 0;
        let mut next_id = FIRST_ID;
        // Item scripts run without an NPC; they get this one.
        let nobody = Program::default_empty("item");
        all.add(blank(next_id, "", Kind::Script(Arc::new(nobody))));
        for entry in &data.npcs.entries {
            let place = match entry {
                Entry::Script { place, .. } | Entry::Duplicate { place, .. } | Entry::Shop { place, .. } => {
                    place.as_ref()
                }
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
                    let Some(source) = all.named(source).cloned() else {
                        warn!("{name} copies {source}, which does not exist");
                        continue;
                    };
                    let kind = match &source.kind {
                        Kind::Script(program) => Kind::Script(program.clone()),
                        Kind::Shop(shop) => Kind::Shop(shop.clone()),
                        Kind::Portal { map, to } => Kind::Portal { map: map.clone(), to: *to },
                    };
                    let touch = touch.or(source.touch);
                    Npc { sprite: sprite_of(data, sprite), touch, ..at(blank(next_id, name, kind), place.as_ref()) }
                }
            };
            // `Manager#schg_cas01` stands nowhere but runs this castle, so it
            // belongs to the thread of that map.
            let home = npc.name.rsplit('#').next().filter(|map| npc.map == NOWHERE && has_map(map)).map(Into::into);
            let npc = all.add(Npc { map: home.unwrap_or(npc.map.clone()), ..npc });
            maps.entry(npc.map.clone()).or_default().npcs.push(npc);
        }
        if missing > 0 {
            warn!("{missing} script entries are on maps this server does not have");
        }
        (all, maps)
    }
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
