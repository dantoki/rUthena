//! What a map keeps for the rules: a record for each unit they have dealt
//! with, their timers, and everything on the map that only they know, such as
//! ground effects, pets and chat rooms.
//!
//! Players and monsters live on the map; their records are copies. A copy is
//! brought up to date when the rules ask for a unit, and what the rules changed
//! is taken over when they are done.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use rusthena_cpp::{Json, Node, Obj, Place, Program, Result, State, Value};
use rusthena_data::items::LazyScript;
use rusthena_protocol::{Pos, play};

use super::{Group, Message, Rules};
use crate::grid::Grid;
use crate::ids::{IdMap, IdSet};
use crate::map::Map;
use crate::mob::Monster;
use crate::npc::{NOWHERE, Npc};
use crate::path::PathFinder;
use crate::pc::{Player, Stack};
use crate::worker::{Changes, Record};

/// A timer that is not set.
pub(crate) const NO_TIMER: i64 = -1;
/// Stands for a walk, which the map runs itself.
const WALKING: i64 = 1;
const FIRST_TIMER: i64 = 2;
/// The hub's packets about a guild as a whole, and about its emblem, whose
/// picture newer clients keep elsewhere.
const GUILD: u16 = 0x3831;
const EMBLEM: u16 = 0x383f;
const EMBLEM_VERSION: u16 = 0x3841;
/// How often objects nobody knows any more are freed.
const COLLECT_MS: u64 = 5_000;
/// Looking for them is only worth it once there may be this many.
const COLLECT_LEAST: usize = 2_000;
const REGENERATE_MS: u64 = 500;
/// Pets and elementals decide what to do this often.
const THINK_MS: u64 = 100;
/// How often skills on the ground hit and end, as rAthena's
/// `SKILLUNITTIMER_INTERVAL`.
const GROUND_MS: u64 = 100;
/// Cells that `skill_unit_timer_sub` changes while they go on.
pub(super) const RESTLESS_CELLS: [&str; 16] = [
    "UNT_BLASTMINE",
    "UNT_SKIDTRAP",
    "UNT_LANDMINE",
    "UNT_SHOCKWAVE",
    "UNT_SANDMAN",
    "UNT_FLASHER",
    "UNT_CLAYMORETRAP",
    "UNT_FREEZINGTRAP",
    "UNT_TALKIEBOX",
    "UNT_ANKLESNARE",
    "UNT_B_TRAP",
    "UNT_REVERBERATION",
    "UNT_NETHERWORLD",
    "UNT_WALLOFTHORN",
    "UNT_SANCTUARY",
    "UNT_TATAMIGAESHI",
];
pub(super) const RESTLESS_SKILLS: [&str; 10] = [
    "WZ_METEOR",
    "SU_CN_METEOR",
    "SU_CN_METEOR2",
    "AG_VIOLENT_QUAKE_ATK",
    "AG_ALL_BLOOM_ATK",
    "AG_ALL_BLOOM_ATK2",
    "NPC_RAINOFMETEOR",
    "HN_METEOR_STORM_BUSTER",
    "CR_GRANDCROSS",
    "NPC_GRANDDARKNESS",
];

pub(crate) struct Timer {
    pub id: i64,
    pub function: Value,
    pub unit: i64,
    pub data: Value,
    /// Zero for timers that run once.
    pub every: u64,
}

/// The record of a player or monster.
pub(crate) struct Unit {
    pub object: Obj,
    /// Where each entry of the table of fields is kept.
    parts: Vec<Obj>,
    /// The fields as both sides knew them last.
    seen: Vec<i64>,
    items: Vec<Option<Stack>>,
}

/// Something on the map that only the rules know.
pub(crate) struct Thing {
    pub object: Obj,
    pub kind: i64,
    /// `None` while it is not on the map.
    pub pos: Option<Pos>,
}

/// Kinds of units (`BL_*`).
#[derive(Default, Clone, Copy)]
pub(crate) struct Kinds {
    pub player: i64,
    pub monster: i64,
    pub item: i64,
    pub ground: i64,
    /// Pets and elementals, which follow their owner and fight on their own.
    /// Clients think for homunculi and mercenaries.
    pub thinking: i64,
    /// All that belong to a player.
    pub companions: i64,
}

#[derive(Default)]
pub(crate) struct Engine {
    pub rules: Option<Arc<Rules>>,
    pub state: State,
    pub units: IdMap<Unit>,
    pub things: IdMap<Thing>,
    /// Shops somebody used, and the version of their goods.
    pub shops: IdMap<(Obj, Option<u64>)>,
    /// What the records of NPCs were told last.
    pub npcs: IdMap<super::looks::Told>,
    /// NPCs that rules have asked for since the map took over their changes.
    pub used_npcs: Vec<u32>,
    /// NPCs that show more than themselves, such as a waiting room.
    pub special_npcs: HashSet<u32>,
    /// NPCs that may show a sign for their quest.
    pub quest_npcs: HashSet<u32>,
    /// The server ends, and shops open again with the next one.
    pub stopping: bool,
    pub grid: Grid,
    /// Players with something around them that others have to see, like the
    /// sign of a shop or spheres.
    pub marked: HashSet<u32>,
    /// The number the next monster gets; the map has chosen it already.
    pub next_object: Option<u32>,
    pub timers: BTreeMap<(u64, i64), Timer>,
    pub due: IdMap<u64, i64>,
    next_timer: i64,
    /// Units whose records are up to date in this call.
    pub(super) fresh: Vec<u32>,
    /// Players whose window shows old values.
    pub outdated: Vec<u32>,
    /// Players whose clients have to be told about new values.
    pub changed: Vec<u32>,
    /// Units with a status effect.
    pub busy: IdSet,
    depth: u32,
    pub kinds: Kinds,
    pub map_data: Option<Obj>,
    /// The number of this map.
    number: Option<u16>,
    /// Other maps that rules asked for: little more than their names.
    /// Set once the map has its first flags.
    started: bool,
    /// Records of other maps, and which state of the flags they have.
    others: HashMap<u16, (Obj, u64)>,
    /// Whether players may log in again inside of instances.
    pub returns: bool,
    /// How many changes to instances the rules here know.
    instances: usize,
    /// Monsters that the rules took off the map and may put back.
    pub limbo: IdMap<Monster>,
    pub marks: HashMap<Pos, u32>,
    pub paths: Option<PathFinder>,
    /// Settings of the rules that searching the map needs often.
    pub wall_check: bool,
    pub same_cell: bool,
    /// Monsters the rules made that are not on the map yet.
    pub newborn: IdMap<Obj>,
    /// Players whose inventory the rules changed.
    pub touched_items: Vec<u32>,
    /// The rules move this unit, so the map must not do it again.
    pub moving: bool,
    /// The script whose command runs right now.
    pub caller: Option<super::script::Caller>,
    /// The `@command` that runs right now, and who gave it from elsewhere.
    pub command: Option<super::command::Running>,
    pub guest: Option<super::command::Guest>,
    /// Players who began or ended to talk to an NPC, which the rules have to
    /// know: there is no trading meanwhile.
    pub talks: Vec<u32>,
    /// The script of the item that is used right now and, once the rules want
    /// it to run, how strong they say potions are.
    pub item_script: Option<(i64, Option<i64>)>,
    /// Scripts that rules made, for example from bonuses with a time limit.
    pub scripts: Vec<LazyScript>,
    pub script_numbers: HashMap<String, usize>,
    /// Players and records to write when the outermost rule is done, and then
    /// what the hub has to do.
    pub saves: Vec<u32>,
    pub records: Vec<Record>,
    pub to_hub: Vec<Vec<u8>>,
    /// An answer of the hub is handled; it tells all maps itself.
    pub from_hub: bool,
    /// What this map knows of the castles.
    castles: u64,
    /// The same about battlegrounds, and the team and queue of players here.
    battles: u64,
    /// The same about the Sale tab of the cash shop.
    sales: u64,
    pub(super) sides: HashMap<u32, (i64, i64)>,
    /// The version of the bound commands the rules know.
    pub(super) bindings: u64,
    /// Parties and guilds whose data is here.
    groups: HashSet<(Group, u32)>,
    next_second: u64,
    seconds: i64,
    next_collect: u64,
    /// How many objects were left the last time.
    kept: usize,
    next_regeneration: u64,
    next_thought: u64,
    next_ground: u64,
    /// Cells and skills that do something even with nobody near.
    restless: (Vec<i64>, Vec<i64>),
    /// Whom a skill on the ground leaves alone, and until when: those who are
    /// no target for this moment, the others until its next blow. Every cell
    /// around somebody would ask the rules again.
    pub spared: HashMap<(i64, u32), i64>,
    /// Kinds of monsters, and whether they use a skill as soon as they appear.
    pub casts_on_spawn: IdMap<bool>,
}

/// Fields of players that both sides change: the part of the record and the
/// name there.
const PLAYER: [(&str, &str); 38] = [
    ("", "x"),
    ("", "y"),
    ("ud", "walktimer"),
    ("ud", "dir"),
    ("vd", "dead_sit"),
    ("battle_status", "hp"),
    ("battle_status", "sp"),
    ("battle_status", "max_hp"),
    ("battle_status", "max_sp"),
    ("battle_status", "speed"),
    ("status", "base_level"),
    ("status", "job_level"),
    ("status", "base_exp"),
    ("status", "job_exp"),
    ("status", "status_point"),
    ("status", "skill_point"),
    ("status", "str"),
    ("status", "agi"),
    ("status", "vit"),
    ("status", "int_"),
    ("status", "dex"),
    ("status", "luk"),
    ("status", "zeny"),
    ("status", "class_"),
    ("status", "hair"),
    ("status", "hair_color"),
    ("status", "clothes_color"),
    ("sc", "opt1"),
    ("sc", "opt2"),
    ("sc", "option"),
    ("status", "party_id"),
    ("status", "guild_id"),
    ("ud", "canmove_tick"),
    ("status", "option"),
    ("battle_status", "ap"),
    ("", "guild_emblem_id"),
    ("", "partyspy"),
    ("", "guildspy"),
];
/// The first fields say where a unit is; only the map changes them.
const PLACE: usize = 3;

const MONSTER: [(&str, &str); 12] = [
    ("", "x"),
    ("", "y"),
    ("ud", "walktimer"),
    ("ud", "dir"),
    ("status", "hp"),
    ("status", "max_hp"),
    ("status", "speed"),
    ("", "target_id"),
    ("sc", "opt1"),
    ("sc", "opt2"),
    ("sc", "option"),
    ("ud", "canmove_tick"),
];

fn player_values(p: &Player) -> [i64; PLAYER.len()] {
    let c = &p.saved.character;
    let dead_sit = if p.is_dead() { 1 } else { i64::from(p.sitting) * 2 };
    let s = c.stats.map(i64::from);
    [
        p.pos().x.into(),
        p.pos().y.into(),
        if p.walk.is_some() { WALKING } else { NO_TIMER },
        p.dir as i64,
        dead_sit,
        c.hp.into(),
        c.sp.into(),
        c.max_hp.into(),
        c.max_sp.into(),
        c.speed.into(),
        c.base_level.into(),
        c.job_level.into(),
        c.base_exp as i64,
        c.job_exp as i64,
        c.status_points.into(),
        c.skill_points.into(),
        s[0],
        s[1],
        s[2],
        s[3],
        s[4],
        s[5],
        c.zeny.into(),
        c.job.into(),
        c.hair_style.into(),
        c.hair_color.into(),
        c.clothes_color.into(),
        c.body_state.into(),
        c.health_state.into(),
        c.effect_state.into(),
        c.party.into(),
        c.guild.into(),
        p.move_ready as i64,
        c.effect_state.into(),
        c.ap.into(),
        c.emblem.into(),
        p.spies[0].into(),
        p.spies[1].into(),
    ]
}

fn change_player(p: &mut Player, field: usize, value: i64) {
    let small = || value.clamp(0, u16::MAX.into()) as u16;
    let number = || value.clamp(0, u32::MAX.into()) as u32;
    let c = &mut p.saved.character;
    match field {
        3 => p.dir = crate::path::Dir::numbered(value as u8),
        4 => p.sitting = value == 2,
        5 => c.hp = number(),
        6 => c.sp = number(),
        7 => c.max_hp = number(),
        8 => c.max_sp = number(),
        9 => c.speed = small(),
        10 => c.base_level = small(),
        11 => c.job_level = small(),
        12 => c.base_exp = value.max(0) as u64,
        13 => c.job_exp = value.max(0) as u64,
        14 => c.status_points = small(),
        15 => c.skill_points = small(),
        16..=21 => c.stats[field - 16] = value.clamp(0, 255) as u8,
        22 => c.zeny = number(),
        23 => c.job = small(),
        24 => c.hair_style = small(),
        25 => c.hair_color = small(),
        26 => c.clothes_color = small(),
        27 => c.body_state = small(),
        28 => c.health_state = small(),
        29 => c.effect_state = number(),
        30 => c.party = number(),
        31 => c.guild = number(),
        32 => p.move_ready = value.max(0) as u64,
        34 => c.ap = number(),
        35 => c.emblem = small(),
        36 | 37 => p.spies[field - 36] = number(),
        _ => {}
    }
}

fn monster_values(m: &Monster) -> [i64; MONSTER.len()] {
    [
        m.pos.x.into(),
        m.pos.y.into(),
        if m.walk.is_some() { WALKING } else { NO_TIMER },
        m.dir as i64,
        m.hp.into(),
        m.max_hp.into(),
        m.speed.into(),
        m.target.unwrap_or(0).into(),
        m.state.0.into(),
        m.state.1.into(),
        m.state.2.into(),
        m.move_ready as i64,
    ]
}

fn change_monster(m: &mut Monster, field: usize, value: i64) {
    match field {
        3 => m.dir = crate::path::Dir::numbered(value as u8),
        4 => m.hp = value.clamp(0, u32::MAX.into()) as u32,
        5 => m.max_hp = value.clamp(1, u32::MAX.into()) as u32,
        6 => m.speed = value.clamp(20, 1000) as u16,
        7 => m.target = u32::try_from(value).ok().filter(|t| *t != 0),
        8 => m.state.0 = value as u16,
        9 => m.state.1 = value as u16,
        10 => m.state.2 = value as u32,
        11 => m.move_ready = value.max(0) as u64,
        _ => {}
    }
}

/// Whether the script of an NPC reacts to sieges or shows whose castle it is.
fn minds_castles(npc: &Npc) -> bool {
    let labels = npc.program().into_iter().flat_map(|p| p.labels.keys());
    labels.map(|l| l.name()).any(|l| l.starts_with("onagit") || l.starts_with("onrecvcastle"))
}

impl Map {
    pub(crate) fn has_rules(&self) -> bool {
        self.engine.rules.is_some()
    }

    /// Reads what every map of the rules starts with.
    pub(crate) fn start_rules(&mut self, rules: Arc<Rules>) {
        let program = rules.program.clone();
        let constant = |name| program.constant(name).unwrap_or(0);
        // What only the old rules knew is gone.
        self.engine.things.keys().for_each(|id| self.forget_unit(*id));
        self.engine = Engine {
            state: program.state(),
            rules: Some(rules.clone()),
            next_timer: FIRST_TIMER,
            restless: (RESTLESS_CELLS.map(constant).to_vec(), RESTLESS_SKILLS.map(constant).to_vec()),
            kinds: Kinds {
                player: constant("BL_PC"),
                monster: constant("BL_MOB"),
                item: constant("BL_ITEM"),
                ground: constant("BL_SKILL"),
                thinking: constant("BL_PET") | constant("BL_ELEM"),
                companions: ["BL_PET", "BL_ELEM", "BL_HOM", "BL_MER"].map(constant).into_iter().sum(),
            },
            ..Engine::default()
        };
        self.engine.number = self.game.map_number(&self.name);
        self.forget_walls();
        let number = self.engine.number.unwrap_or(0);
        let (width, height) = (self.cells.width(), self.cells.height());
        self.with_rules(|map| {
            // Rules look at `map[m]` as well as asking for it.
            let maps = map.program().and_then(|p| p.global(map, "map").ok()).and_then(|m| m.obj().ok());
            if let Some(data) = maps.and_then(|m| map.entry(m, number as usize).obj().ok()) {
                map.engine.map_data = Some(data);
                map.set(data, "m", Value::Int(number.into()));
                map.set(data, "index", Value::Int(number.into()));
                map.set(data, "xs", Value::Int(width.into()));
                map.set(data, "ys", Value::Int(height.into()));
                map.set_text(data, "name", map.name.clone().as_bytes());
                map.name_instance(data, &map.name.clone());
            }
            let data = map.engine.map_data.map_or(Value::Null, Value::Obj);
            map.rule("host_start", &mut [data]);
            for (name, new) in map.game.changed_settings() {
                let about = format!("{name}\n{}", new.value);
                map.rule_about("host_setting_all", [new.from_file.into(), 0, 0, 0], &about);
            }
            if map.game.night.load(std::sync::atomic::Ordering::Relaxed) {
                map.rule_about("host_night_all", [1, 0, 0, 0], "");
            }
            map.read_settings();
            for (name, value) in map.flags.clone() {
                map.tell_flag(&name, Some(&value));
            }
            map.engine.started = true;
            map.mind_castles();
        });
    }

    /// The walls of this map are gone, and their names free.
    pub(crate) fn forget_walls(&self) {
        let mut walls = self.game.walls.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        walls.retain(|_, map| *map != self.name);
    }

    /// Tells the rules whether scripts here have to hear about castles.
    pub(crate) fn mind_castles(&mut self) {
        if self.name == NOWHERE || self.npcs.values().any(|s| minds_castles(&s.npc)) {
            self.rule("host_mind_castles", &mut []);
        }
    }

    /// The settings that are asked for too often to look them up each time.
    pub(crate) fn read_settings(&mut self) {
        self.engine.wall_check = self.setting("skill_wall_check") > 0;
        self.engine.same_cell = self.setting("skill_eightpath_same_cell") > 0;
        self.engine.returns = self.setting("instance_allow_reconnect") > 0;
    }

    /// Passes a map flag on to the rules.
    pub(crate) fn tell_flag(&mut self, name: &str, value: Option<&str>) {
        let Some(rules) = self.engine.rules.clone() else { return };
        let program = &rules.program;
        let flag = format!("MF_{}", name.to_ascii_uppercase());
        let Some(number) = program.constant(&flag) else { return };
        let Some(data) = self.engine.map_data else { return };
        self.with_rules(|map| {
            let start = !map.engine.started;
            let whole = value.map_or(0, |v| v.trim().parse().unwrap_or(1));
            if start {
                map.rule("host_flag", &mut [Value::Obj(data), Value::Int(number), Value::Int(whole)]);
            } else {
                let on = value.is_some();
                let text = program.new_text(map, value.unwrap_or_default().to_owned());
                let args = [Value::Obj(data), Value::Int(number), on.into(), Value::Int(whole), text];
                map.rule("host_change_flag", &mut args.clone());
            }
        });
    }

    // Records

    pub(crate) fn make(&mut self, class: &str) -> Option<Obj> {
        let rules = self.engine.rules.clone()?;
        let made = rules.program.make(self, rules.program.name(class)?, Place::Live, 0);
        self.checked(made).obj().ok()
    }

    /// Notes what went wrong in a rule and carries on without it.
    fn checked(&mut self, result: Result<Value>) -> Value {
        result.unwrap_or_else(|e| {
            let problem = format!("rules: {e}");
            // Then the command only ended here to go on where the player is.
            if self.elsewhere.is_none() && self.game.note_problem(&problem) {
                tracing::warn!("{problem}");
            }
            Value::Null
        })
    }

    pub(crate) fn get(&mut self, on: Obj, name: &str) -> Value {
        let Some(rules) = self.engine.rules.clone() else { return Value::Null };
        match rules.program.name(name) {
            Some(name) => {
                let value = rules.program.get(self, Value::Obj(on), name);
                self.checked(value)
            }
            None => Value::Null,
        }
    }

    pub(crate) fn int(&mut self, on: Obj, name: &str) -> i64 {
        self.get(on, name).int().unwrap_or(0)
    }

    pub(crate) fn part(&mut self, on: Obj, name: &str) -> Option<Obj> {
        self.get(on, name).obj().ok()
    }

    pub(crate) fn text(&mut self, value: Value) -> Vec<u8> {
        let Some(rules) = self.engine.rules.clone() else { return Vec::new() };
        rules.program.string(self, value).map(|t| rusthena_cpp::bytes_of(&t)).unwrap_or_default()
    }

    pub(crate) fn set(&mut self, on: Obj, name: &str, value: Value) {
        let Some(rules) = self.engine.rules.clone() else { return };
        if let Some(name) = rules.program.name(name) {
            let done = rules.program.set(self, Value::Obj(on), name, value).map(|()| Value::Null);
            self.checked(done);
        }
    }

    pub(crate) fn set_text(&mut self, on: Obj, name: &str, text: &[u8]) {
        let Some(rules) = self.engine.rules.clone() else { return };
        if let Some(to) = self.part(on, name) {
            let text = rules.program.new_text(self, rusthena_cpp::text_of(text));
            let done = rules.program.fill(self, to, text).map(|()| Value::Null);
            self.checked(done);
        }
    }

    /// The number of an entry in the list of a record.
    pub(crate) fn entry(&mut self, list: Obj, index: usize) -> Value {
        let Some(rules) = self.engine.rules.clone() else { return Value::Null };
        let value = rules.program.at_index(self, Value::Obj(list), Value::Int(index as i64));
        self.checked(value)
    }

    pub(crate) fn set_entry(&mut self, list: Obj, index: usize, value: Value) {
        let Some(rules) = self.engine.rules.clone() else { return };
        let done = rules.program.put(self, list, Value::Int(index as i64), value);
        self.checked(done);
    }

    // Calls

    /// Everything done with rules happens in here. When the outermost one ends,
    /// the map takes over what they changed.
    pub(crate) fn with_rules<T>(&mut self, act: impl FnOnce(&mut Self) -> T) -> T {
        self.engine.depth += 1;
        if self.engine.depth == 1 {
            self.look_at_castles();
            self.look_at_battles();
            self.look_at_sales();
            self.look_at_instances();
            self.look_at_talks();
        }
        let result = act(self);
        self.engine.depth -= 1;
        if self.engine.depth == 0 {
            // Taking over can call rules again, for example for the window.
            self.engine.depth = 1;
            self.take_over();
            self.write_out();
            self.engine.depth = 0;
        }
        result
    }

    /// Puts things right after a crash in the middle of a rule. Without it
    /// this map would never take over or save anything again.
    pub(crate) fn recover(&mut self) {
        let engine = &mut self.engine;
        if engine.depth == 0 && !engine.state.running() {
            return;
        }
        engine.depth = 0;
        engine.state.recover();
        (engine.moving, engine.from_hub) = (false, false);
        (engine.caller, engine.command, engine.guest) = (None, None, None);
        (engine.item_script, engine.next_object) = (None, None);
    }

    /// Notes in the record of a map which instance it belongs to.
    fn name_instance(&mut self, data: Obj, map: &str) {
        let Some(dungeon) = self.game.dungeons.of_map(map) else { return };
        let source = dungeon.place(map).and_then(|p| self.game.map_number(&p.source)).unwrap_or(0);
        self.set(data, "instance_id", Value::Int(dungeon.id.into()));
        self.set(data, "instance_src_map", Value::Int(source.into()));
    }

    /// The record of a map by its number. Rules mostly ask for their own.
    pub(super) fn map_record(&mut self, number: i64) -> Option<Obj> {
        let own = self.engine.map_data;
        let Some(number) = u16::try_from(number).ok().filter(|n| *n != 0 && Some(*n) != self.engine.number) else {
            return own;
        };
        let flags = self.game.flags.version();
        if let Some((record, known)) = self.engine.others.get(&number).copied() {
            if known != flags {
                self.engine.others.insert(number, (record, flags));
                self.tell_flags_of(number, record);
            }
            return Some(record);
        }
        let Some(name) = self.game.map_name(number) else { return own };
        let maps = self.program()?.global(self, "map").ok()?.obj().ok()?;
        let record = self.entry(maps, number.into()).obj().ok()?;
        self.engine.others.insert(number, (record, flags));
        self.set(record, "m", Value::Int(number.into()));
        self.set(record, "index", Value::Int(number.into()));
        self.set_text(record, "name", name.as_bytes());
        self.name_instance(record, &name);
        if let Some(cells) = self.game.cells_of(&name) {
            self.set(record, "xs", Value::Int(cells.width().into()));
            self.set(record, "ys", Value::Int(cells.height().into()));
        }
        self.tell_flags_of(number, record);
        Some(record)
    }

    /// Gives the record of another map the flags it has now.
    fn tell_flags_of(&mut self, number: u16, record: Obj) {
        self.rule("host_other_map", &mut [Value::Obj(record)]);
        let Some(name) = self.game.map_name(number) else { return };
        let Some(program) = self.program() else { return };
        for (flag, value) in self.game.flags.of(&name) {
            let Some(flag) = program.constant(&format!("MF_{}", flag.to_ascii_uppercase())) else { continue };
            let value = value.trim().parse().unwrap_or(1);
            self.rule("host_flag", &mut [Value::Obj(record), Value::Int(flag), Value::Int(value)]);
        }
    }

    /// Notes that a player's dialogue changed.
    pub(crate) fn note_talk(&mut self, id: u32) {
        if self.engine.rules.is_some() && !self.engine.talks.contains(&id) {
            self.engine.talks.push(id);
        }
    }

    fn look_at_talks(&mut self) {
        for id in std::mem::take(&mut self.engine.talks) {
            let Some(player) = self.players.get(&id) else { continue };
            let npc = player.script.as_ref().map_or(0, crate::talk::Running::talks_to);
            if self.engine.units.contains_key(&id) {
                let Some(unit) = self.unit(id) else { continue };
                self.rule("host_talk", &mut [Value::Obj(unit), Value::Int(npc.into())]);
            } else {
                // Not known to the rules yet.
                self.engine.talks.push(id);
            }
        }
    }

    /// Takes over which instances began, changed or ended anywhere.
    fn look_at_instances(&mut self) {
        let before = self.engine.instances;
        let now = self.game.dungeons.changes();
        if now == before || !self.has_rules() {
            return;
        }
        self.engine.instances = now;
        // The number of a map that is gone can belong to a new one.
        let rules = self.engine.rules.clone();
        self.engine.others.retain(|number, _| rules.as_ref().is_some_and(|r| r.map_name(*number).is_some()));
        for id in self.game.dungeons.since(before) {
            self.rule("host_learn_instance", &mut [Value::Int(id.into())]);
        }
    }

    /// Takes over what other maps changed about castles and sieges.
    fn look_at_castles(&mut self) {
        let Some(version) = self.exits.as_ref().map(|e| e.castles.version()) else { return };
        if version == self.engine.castles || !self.has_rules() {
            return;
        }
        let before = std::mem::replace(&mut self.engine.castles, version);
        let changes = self.exits.as_ref().map(|e| e.castles.since(before)).unwrap_or_default();
        for change in changes {
            self.rule("host_castle", &mut change.map(Value::Int));
        }
    }

    /// Takes over who is in which battleground, and what players here have to
    /// hear about it. Returns whether anything was new.
    pub(super) fn look_at_battles(&mut self) -> bool {
        let Some(exits) = self.exits.clone() else { return false };
        if exits.battlegrounds.version() == self.engine.battles || !self.has_rules() {
            return false;
        }
        let map = self.map_number();
        let here = self.players.values().filter(|p| self.engine.units.contains_key(&p.id()));
        let here: Vec<_> = here.map(|p| (p.id(), [map, p.pos().x.into(), p.pos().y.into()])).collect();
        let look = exits.battlegrounds.look(&here);
        self.engine.battles = look.version;
        for (team, place, events) in &look.teams {
            self.rule_about("host_bg_team", [*team, place[0], place[1], place[2]], events);
        }
        let teams = self.make_list(look.teams.iter().map(|(team, ..)| *team));
        self.rule("host_bg_only", &mut [Value::Obj(teams)]);
        self.free(teams);
        for (id, team, new, queue, _) in &look.players {
            if self.engine.sides.insert(*id, (*team, *queue)).unwrap_or_default() != (*team, *queue) || *new {
                self.unit_rule("host_bg_member", *id, &[Value::Int(*team), (*new).into(), Value::Int(*queue)]);
            }
        }
        // These can lead to more changes, so everyone is up to date by now.
        for (id, .., news) in look.players {
            for news in news {
                let Some(program) = self.program() else { return true };
                let text = program.new_text(self, news.text);
                let [what, a, b, c] = news.numbers.map(Value::Int);
                self.unit_rule("host_bg_news", id, &[what, a, b, c, text]);
            }
        }
        true
    }

    /// Tells the players here what is on sale now.
    fn look_at_sales(&mut self) {
        let Some(exits) = &self.exits else { return };
        let version = exits.sales.version(|record| exits.save_record(record));
        if version != self.engine.sales && self.has_rules() {
            self.engine.sales = version;
            self.rule("host_show_sales", &mut []);
        }
    }

    fn make_list(&mut self, values: impl Iterator<Item = i64>) -> Obj {
        let of = self.engine.rules.as_ref().map(|r| r.program.any());
        let node = match of {
            Some(of) => Node::List { of, values: values.map(Value::Int).collect() },
            None => unreachable!("only called with rules"),
        };
        self.engine.state.store.add(Place::Live, 0, node)
    }

    /// Runs a rule; nothing (null) comes back if it fails.
    pub(crate) fn rule(&mut self, name: &str, args: &mut [Value]) -> Value {
        let Some(rules) = self.engine.rules.clone() else { return Value::Null };
        self.with_rules(|map| {
            let result = rules.program.call(map, name, args);
            map.checked(result)
        })
    }

    pub(crate) fn rule_value(&mut self, function: Value, args: &mut [Value]) -> Value {
        let Some(rules) = self.engine.rules.clone() else { return Value::Null };
        self.with_rules(|map| {
            let result = rules.program.call_value(map, function, args);
            map.checked(result)
        })
    }

    /// Runs a rule about a unit of the map.
    pub(crate) fn unit_rule(&mut self, name: &str, id: u32, rest: &[Value]) -> Value {
        self.with_rules(|map| {
            let Some(unit) = map.unit(id) else { return Value::Null };
            let mut args = vec![Value::Obj(unit)];
            args.extend_from_slice(rest);
            map.rule(name, &mut args)
        })
    }

    /// Saves come first, so whatever the hub does with an item, its last owner
    /// does not have it any more, not even after a crash.
    fn write_out(&mut self) {
        let mut saves = std::mem::take(&mut self.engine.saves);
        saves.sort_unstable();
        saves.dedup();
        let mut changes = Changes::default();
        for id in saves {
            // Up to date, or old items would replace what the map gave since.
            if self.engine.units.contains_key(&id)
                && let Some(object) = self.unit(id)
            {
                self.rule("host_save_storage", &mut [Value::Obj(object)]);
                self.export(id, object);
            }
            changes.players.extend(self.players.get(&id).map(|p| p.saved.clone()));
        }
        self.engine.fresh.clear();
        changes.records = std::mem::take(&mut self.engine.records);
        let packets = std::mem::take(&mut self.engine.to_hub);
        for packet in &packets {
            // The hub may answer what a map asks about a group by telling all.
            if let Some((command, [a, b, c, d, ..])) = packet.split_first_chunk::<2>() {
                let kind = match u16::from_le_bytes(*command) {
                    0x3021 => Group::Party,
                    0x3031 => Group::Guild,
                    _ => continue,
                };
                self.engine.groups.insert((kind, u32::from_le_bytes([*a, *b, *c, *d])));
            }
        }
        let (Some(exits), Some(from)) = (self.exits.clone(), self.number()) else { return };
        let records = changes.records.clone();
        if !(changes.players.is_empty() && records.is_empty()) {
            exits.save(changes);
        }
        records.into_iter().for_each(|record| exits.hub(Message::Record(record)));
        packets.into_iter().for_each(|bytes| exits.hub(Message::Packet { from, bytes }));
    }

    /// The number of this map in the rules.
    pub(crate) fn number(&self) -> Option<u16> {
        self.engine.number
    }

    fn take_over(&mut self) {
        // Pulling one can touch others, so there may be several rounds.
        for _ in 0..4 {
            let fresh = std::mem::take(&mut self.engine.fresh);
            if fresh.is_empty() {
                break;
            }
            for id in fresh {
                self.pull(id);
            }
            let mut touched = std::mem::take(&mut self.engine.touched_items);
            touched.sort_unstable();
            touched.dedup();
            touched.into_iter().for_each(|id| self.pull_items(id));
            for id in std::mem::take(&mut self.engine.outdated) {
                self.read_window(id);
            }
        }
        self.engine.fresh.clear();
        self.engine.newborn.clear();
        self.pull_npcs();
        let game = self.game.clone();
        for id in std::mem::take(&mut self.engine.changed) {
            if let Some(player) = self.players.get_mut(&id) {
                player.sync(&game.data);
            }
        }
        // What was not put back is gone for good.
        let now = self.clock;
        for (_, monster) in std::mem::take(&mut self.engine.limbo) {
            self.count_out(&monster);
            self.schedule_respawn(&monster, now);
        }
    }

    /// The record of any unit, up to date.
    pub(crate) fn unit(&mut self, id: u32) -> Option<Obj> {
        if let Some(thing) = self.engine.things.get(&id) {
            return Some(thing.object);
        }
        if let Some(guest) = self.guest(id) {
            return Some(guest);
        }
        let player = self.players.contains_key(&id);
        if !player && !self.monsters.contains_key(&id) {
            return self.engine.units.get(&id).map(|u| u.object);
        }
        if !self.engine.units.contains_key(&id) {
            if player { self.add_player_record(id)? } else { self.add_monster_record(id)? }
        }
        if !self.engine.fresh.contains(&id) {
            self.engine.fresh.push(id);
            self.push(id);
        }
        self.engine.units.get(&id).map(|u| u.object)
    }

    fn values(&self, id: u32) -> Option<Vec<i64>> {
        match self.players.get(&id) {
            Some(p) => Some(player_values(p).to_vec()),
            None => self.monsters.get(&id).map(|m| monster_values(m).to_vec()),
        }
    }

    fn table(&self, id: u32) -> &'static [(&'static str, &'static str)] {
        if self.players.contains_key(&id) { &PLAYER } else { &MONSTER }
    }

    fn register(&mut self, id: u32, object: Obj) -> Option<()> {
        let table = self.table(id);
        let mut parts = Vec::with_capacity(table.len());
        for (part, _) in table {
            parts.push(if part.is_empty() { object } else { self.part(object, part)? });
        }
        let seen = table.iter().zip(&parts).map(|((_, name), part)| self.int(*part, name)).collect();
        self.engine.units.insert(id, Unit { object, parts, seen, items: Vec::new() });
        Some(())
    }

    /// Writes what the map changed into the record.
    pub(crate) fn push(&mut self, id: u32) {
        let (Some(values), Some(unit)) = (self.values(id), self.engine.units.get_mut(&id)) else { return };
        let table = if self.players.contains_key(&id) { &PLAYER[..] } else { &MONSTER[..] };
        let changes = values.iter().zip(&unit.seen).enumerate().filter(|(_, (new, old))| new != old);
        let changes: Vec<(usize, Obj, i64)> = changes.map(|(i, (new, _))| (i, unit.parts[i], *new)).collect();
        unit.seen = values;
        for (field, part, value) in changes {
            self.set(part, table[field].1, Value::Int(value));
        }
        self.push_items(id);
    }

    fn push_items(&mut self, id: u32) {
        let (Some(player), Some(unit)) = (self.players.get(&id), self.engine.units.get_mut(&id)) else { return };
        if unit.items == player.saved.inventory {
            return;
        }
        let (object, old) = (unit.object, std::mem::replace(&mut unit.items, player.saved.inventory.clone()));
        let new = player.saved.inventory.clone();
        let Some(items) = self.item_list(object, "inventory", "items_inventory") else { return };
        for slot in 0..new.len().max(old.len()) {
            let stack = new.get(slot).and_then(Option::as_ref);
            if old.get(slot).and_then(Option::as_ref) != stack
                && let Ok(place) = self.entry(items, slot).obj()
            {
                self.write_item(place, stack);
            }
        }
        self.rule("host_items", &mut [Value::Obj(object)]);
    }

    pub(crate) fn item_list(&mut self, player: Obj, storage: &str, list: &str) -> Option<Obj> {
        let storage = self.part(player, storage)?;
        let items = self.part(storage, "u")?;
        self.part(items, list)
    }

    pub(crate) fn write_item(&mut self, place: Obj, stack: Option<&Stack>) {
        let empty = Stack::default();
        let s = stack.unwrap_or(&empty);
        for (name, value) in [
            ("id", i64::from(stack.is_some())),
            ("nameid", s.item.into()),
            ("amount", s.amount.into()),
            ("equip", s.worn.into()),
            ("identify", s.identified.into()),
            ("refine", s.refine.into()),
            ("attribute", s.damaged.into()),
            ("bound", s.bound.into()),
            ("expire_time", s.expires.into()),
            ("unique_id", s.unique as i64),
            ("enchantgrade", s.grade.into()),
        ] {
            self.set(place, name, Value::Int(value));
        }
        if let Some(cards) = self.part(place, "card") {
            for (i, card) in s.cards.iter().enumerate() {
                self.set_entry(cards, i, Value::Int((*card).into()));
            }
        }
        if let Some(options) = self.part(place, "option") {
            for (i, (id, value, param)) in s.options.iter().enumerate() {
                if let Ok(option) = self.entry(options, i).obj() {
                    self.set(option, "id", Value::Int((*id).into()));
                    self.set(option, "value", Value::Int((*value).into()));
                    self.set(option, "param", Value::Int((*param).into()));
                }
            }
        }
    }

    pub(crate) fn read_item(&mut self, place: Obj) -> Option<Stack> {
        let number = |map: &mut Self, name: &str| map.int(place, name);
        let item = u32::try_from(number(self, "nameid")).ok().filter(|i| *i != 0)?;
        let mut stack = Stack {
            item,
            amount: number(self, "amount").clamp(0, u16::MAX.into()) as u16,
            worn: number(self, "equip") as u32,
            identified: number(self, "identify") != 0,
            refine: number(self, "refine") as u8,
            damaged: number(self, "attribute") != 0,
            bound: number(self, "bound") as u8,
            expires: number(self, "expire_time") as u32,
            unique: number(self, "unique_id") as u64,
            grade: number(self, "enchantgrade") as u8,
            ..Stack::default()
        };
        if stack.amount == 0 {
            return None;
        }
        if let Some(cards) = self.part(place, "card") {
            for i in 0..stack.cards.len() {
                stack.cards[i] = self.entry(cards, i).int().unwrap_or(0) as u32;
            }
        }
        if let Some(options) = self.part(place, "option") {
            for i in 0..stack.options.len() {
                if let Ok(option) = self.entry(options, i).obj() {
                    let id = self.int(option, "id") as i16;
                    stack.options[i] = (id, self.int(option, "value") as i16, self.int(option, "param") as u8);
                }
            }
        }
        Some(stack)
    }

    /// Takes over the inventory from the record.
    pub(crate) fn pull_items(&mut self, id: u32) {
        let Some(object) = self.engine.units.get(&id).map(|u| u.object) else { return };
        let Some(items) = self.item_list(object, "inventory", "items_inventory") else { return };
        let places = self.part(object, "status").map_or(0, |status| self.int(status, "inventory_slots"));
        let places = (places.max(0) as usize).clamp(crate::pc::SLOTS, crate::pc::MOST_SLOTS);
        let held = self.engine.units.get(&id).map_or(0, |u| u.items.len());
        let mut all = Vec::with_capacity(places);
        for slot in 0..places.max(held).min(crate::pc::MOST_SLOTS) {
            let place = self.entry(items, slot).obj().ok();
            all.push(place.and_then(|p| self.read_item(p)));
        }
        while all.last().is_some_and(Option::is_none) {
            all.pop();
        }
        if let Some(unit) = self.engine.units.get_mut(&id) {
            unit.items.clone_from(&all);
        }
        let Some(player) = self.players.get_mut(&id) else { return };
        player.places = places;
        if player.saved.inventory != all {
            player.saved.inventory = all;
            player.weigh(&self.game.data);
            player.dress_up(&self.game.data);
            self.engine.changed.push(id);
        }
    }

    /// Takes over what the rules changed in the record.
    pub(crate) fn pull(&mut self, id: u32) {
        let table = self.table(id);
        let Some(unit) = self.engine.units.get(&id) else { return };
        let parts = unit.parts.clone();
        let mut changed = false;
        for (field, ((_, name), part)) in table.iter().zip(parts).enumerate().skip(PLACE) {
            let value = self.int(part, name);
            let Some(unit) = self.engine.units.get_mut(&id) else { return };
            if std::mem::replace(&mut unit.seen[field], value) == value {
                continue;
            }
            changed = true;
            if let Some(player) = self.players.get_mut(&id) {
                change_player(player, field, value);
            } else if let Some(monster) = self.monsters.get_mut(&id) {
                change_monster(monster, field, value);
            }
        }
        if self.players.contains_key(&id) {
            if changed {
                self.engine.changed.push(id);
            }
            self.note_effects(id);
            return;
        }
        self.note_effects(id);
        if let Some(object) = self.engine.units.get(&id).map(|u| u.object) {
            let (class, level) = (self.int(object, "mob_id"), self.int(object, "level"));
            let dressed = self.int(object, "vd_changed") != 0;
            let Some(monster) = self.monsters.get_mut(&id) else { return };
            monster.level = level.clamp(1, u16::MAX.into()) as u16;
            if dressed || i64::from(monster.mob.id) != class {
                self.reread_monster(id);
            }
        }
        // Whoever hit a monster draws its attention.
        let Some(object) = self.engine.units.get(&id).map(|u| u.object) else { return };
        let attacker = self.int(object, "attacked_id");
        if attacker > 0
            && let Some(monster) = self.monsters.get_mut(&id)
        {
            if monster.target.is_none() || monster.mob.has(rusthena_data::mobs::mode::CHANGE_TARGET_MELEE) {
                monster.target = u32::try_from(attacker).ok();
            }
            self.set(object, "attacked_id", Value::Int(0));
        }
    }

    /// Remembers whether a unit has status effects, as those need time and
    /// may react to steps.
    fn note_effects(&mut self, id: u32) {
        let Some(object) = self.engine.units.get(&id).map(|u| u.object) else { return };
        let effects = self.part(object, "sc").and_then(|sc| self.part(sc, "data"));
        let program = self.program();
        let count = effects.zip(program).and_then(|(effects, program)| program.count(self, effects).ok());
        if count.unwrap_or(0) > 0 {
            self.engine.busy.insert(id);
        } else {
            self.engine.busy.remove(&id);
        }
    }

    /// Both sides see the unit as it is now, also in the middle of a rule.
    pub(crate) fn settle(&mut self, id: u32, act: impl FnOnce(&mut Self)) {
        self.pull(id);
        act(self);
        self.push(id);
    }

    fn add_monster_record(&mut self, id: u32) -> Option<()> {
        let m = self.monsters.get(&id)?;
        let number = self.map_number();
        let args = [m.mob.id.into(), number, m.pos.x.into(), m.pos.y.into(), i64::from(m.level)];
        let (name, event) = (m.name.clone(), m.event.clone());
        self.engine.next_object = Some(id);
        let made = self.rule("host_monster", &mut args.map(Value::Int)).obj().ok();
        self.engine.next_object = None;
        let object = made?;
        self.set_text(object, "name", name.as_bytes());
        if let Some(event) = event {
            self.set_text(object, "npc_event", event.as_bytes());
        }
        if self.part(object, "guardian_data").is_some() {
            // Its strength depends on the castle.
            self.adopt(id, object);
            return Some(());
        }
        self.register(id, object)
    }

    pub(crate) fn map_number(&self) -> i64 {
        self.number().unwrap_or(0).into()
    }

    fn add_player_record(&mut self, id: u32) -> Option<()> {
        let object = self.make("map_session_data")?;
        let status = self.part(object, "status")?;
        let saved = self.players.get(&id)?.saved.clone();
        let c = &saved.character;
        let program = self.program()?;
        let first = saved.session.is_null();
        if let Some(kept) = saved.status.get("character") {
            let done = program.thaw(self, status, kept).map(|()| Value::Null);
            self.checked(done);
        } else {
            self.rule("host_newborn", &mut [Value::Obj(object)]);
        }
        if let (Some(settings), Some(state)) = (saved.session.get("state"), self.part(object, "state")) {
            let done = program.thaw(self, state, settings).map(|()| Value::Null);
            self.checked(done);
        }
        self.set_text(status, "name", &c.name);
        for (name, value) in [
            ("class_", i64::from(c.job)),
            ("base_level", c.base_level.into()),
            ("job_level", c.job_level.into()),
            ("skill_point", c.skill_points.into()),
            ("option", c.effect_state.into()),
            ("hp", c.hp.into()),
            ("sp", c.sp.into()),
            ("max_hp", c.max_hp.into()),
            ("max_sp", c.max_sp.into()),
            ("hair", c.hair_style.into()),
            ("hair_color", c.hair_color.into()),
            ("clothes_color", c.clothes_color.into()),
            ("party_id", c.party.into()),
            ("guild_id", c.guild.into()),
        ] {
            self.set(status, name, Value::Int(value));
        }
        for (i, name) in ["str", "agi", "vit", "int_", "dex", "luk"].into_iter().enumerate() {
            self.set(status, name, Value::Int(c.stats[i].into()));
        }
        if let Some(point) = self.part(status, "save_point") {
            self.set_text(point, "map", saved.home_map.as_bytes());
            self.set(point, "x", Value::Int(saved.home.x.into()));
            self.set(point, "y", Value::Int(saved.home.y.into()));
        }
        for skill in &saved.skills {
            let [id, level, flag] = [skill.id.into(), skill.level.into(), skill.flag.into()].map(Value::Int);
            self.rule("host_skill", &mut [Value::Obj(object), id, level, flag]);
        }
        let number = self.map_number();
        for (name, value) in [("m", number), ("x", saved.pos.x.into()), ("y", saved.pos.y.into())] {
            self.set(object, name, Value::Int(value));
        }
        self.set(object, "mapindex", Value::Int(number));
        self.set(object, "group_id", Value::Int(saved.group.into()));
        // Known from here on, so that the rules find the player while they
        // work out its values.
        self.engine.units.insert(id, Unit { object, parts: vec![], seen: vec![], items: vec![] });
        self.engine.fresh.push(id);
        self.push_items(id);
        let args = [i64::from(c.account_id), c.id.into(), i64::from(c.male)].map(Value::Int);
        self.rule("host_player", &mut [Value::Obj(object), args[0], args[1], args[2]]);
        // Between two maps, the rules know somebody who is on none.
        if !self.players.get(&id)?.loaded {
            self.set(object, "prev", Value::Null);
        }
        let items = self.engine.units.remove(&id).map(|u| u.items).unwrap_or_default();
        self.register(id, object)?;
        if let Some(unit) = self.engine.units.get_mut(&id) {
            unit.items = items;
        }
        for (part, list, items) in [("cart", "items_cart", &saved.cart), ("storage", "items_storage", &saved.storage)] {
            self.fill_store(object, part, list, items);
        }
        let stored = saved.storage.iter().flatten().count();
        self.rule("host_stores", &mut [Value::Obj(object), Value::Int(stored as i64)]);
        self.rule("host_online", &mut [Value::Obj(object), first.into()]);
        self.rule("host_calc", &mut [Value::Obj(object), Value::Int(if first { 1 } else { 2 })]);
        let affected = !saved.effects.is_empty();
        for effect in saved.effects {
            let [kind, left, a, b, c, d] = effect.map(Value::Int);
            self.rule("host_status", &mut [Value::Obj(object), kind, a, b, c, d, left]);
        }
        if affected {
            self.rule("host_effects", &mut [Value::Obj(object)]);
        }
        // Only now, as effects change them too.
        self.engine.outdated.push(id);
        self.pull_calculated(id, (c.hp, c.sp));
        let now = self.clock;
        for (skill, left) in saved.cooldowns {
            let args = &mut [Value::Obj(object), Value::Int(skill.into()), Value::Int(left as i64)];
            if left > 0 && now > 0 {
                self.rule("skill_blockpc_start", args);
            }
        }
        if let Some(session) = saved.session.get("session") {
            self.unpack(object, "host_session", "host_unpack", session);
        }
        if let Some(bonuses) = saved.status.get("bonuses") {
            self.unpack(object, "host_bonuses", "host_unpack_bonuses", bonuses);
        }
        // The team and the queue the player is in.
        self.engine.battles = 0;
        self.look_at_battles();
        Some(())
    }

    /// Makes a struct from what was kept and hands it to a rule.
    pub(super) fn unpack(&mut self, player: Obj, class: &str, rule: &str, from: &Json) {
        let (Some(program), Some(made)) = (self.program(), self.make(class)) else { return };
        let done = program.thaw(self, made, from).map(|()| Value::Null);
        self.checked(done);
        self.rule(rule, &mut [Value::Obj(player), Value::Obj(made)]);
        self.free(made);
    }

    /// Otherwise it stays until all that is left over is looked for.
    pub(super) fn free(&mut self, object: Obj) {
        if let Some(program) = self.program() {
            program.free(self, object);
        }
    }

    /// Lets a rule fill a struct, to keep it.
    pub(super) fn pack(&mut self, player: Obj, class: &str, rule: &str) -> Json {
        let (Some(program), Some(made)) = (self.program(), self.make(class)) else { return Json::Null };
        self.rule(rule, &mut [Value::Obj(player), Value::Obj(made)]);
        let kept = program.freeze(self, made);
        self.free(made);
        kept
    }

    fn fill_store(&mut self, player: Obj, part: &str, list: &str, items: &[Option<Stack>]) {
        let Some(places) = self.item_list(player, part, list) else { return };
        for (slot, stack) in items.iter().enumerate() {
            if stack.is_some()
                && let Ok(place) = self.entry(places, slot).obj()
            {
                self.write_item(place, stack.as_ref());
            }
        }
    }

    /// Reads a storage back if the rules changed it; they never tell for a cart.
    fn read_store(&mut self, player: Obj, part: &str, list: &str) -> Option<Vec<Option<Stack>>> {
        let store = self.part(player, part)?;
        if part != "cart" && self.int(store, "dirty") == 0 {
            return None;
        }
        self.set(store, "dirty", Value::Int(0));
        let places = self.item_list(player, part, list)?;
        let count = self.engine.state.list(places).map_or(0, Vec::len);
        let mut all = Vec::with_capacity(count);
        for slot in 0..count {
            let place = self.entry(places, slot).obj().ok();
            all.push(place.and_then(|p| self.read_item(p)));
        }
        while all.last().is_some_and(Option::is_none) {
            all.pop();
        }
        Some(all)
    }

    /// Takes the calculated limits, but keeps health as it was before.
    fn pull_calculated(&mut self, id: u32, (hp, sp): (u32, u32)) {
        const LIMITS: std::ops::RangeInclusive<usize> = 7..=9;
        let Some(parts) = self.engine.units.get(&id).map(|u| u.parts.clone()) else { return };
        for field in LIMITS {
            let value = self.int(parts[field], PLAYER[field].1);
            if let Some(unit) = self.engine.units.get_mut(&id) {
                unit.seen[field] = value;
            }
            if let Some(player) = self.players.get_mut(&id) {
                change_player(player, field, value);
            }
        }
        let Some(c) = self.players.get_mut(&id).map(|p| &mut p.saved.character) else { return };
        (c.hp, c.sp) = (hp.min(c.max_hp), sp.min(c.max_sp));
        // The rules cut both while the effects were still missing.
        for (field, value) in [(5, c.hp), (6, c.sp)] {
            self.set(parts[field], PLAYER[field].1, Value::Int(value.into()));
            if let Some(unit) = self.engine.units.get_mut(&id) {
                unit.seen[field] = value.into();
            }
        }
    }

    /// Equipment, levels or stats changed: works everything out again.
    pub(crate) fn recalculate(&mut self, id: u32) {
        if !self.has_rules() {
            return;
        }
        let job = self.engine.units.get(&id).is_some_and(|u| {
            const JOB: usize = 23;
            let known = u.seen.get(JOB).copied();
            self.players.get(&id).is_some_and(|p| known != Some(p.saved.character.job.into()))
        });
        self.with_rules(|map| {
            // Whoever is new here was just worked out.
            let new = !map.engine.units.contains_key(&id);
            let Some(object) = map.unit(id) else { return };
            if new {
                return;
            }
            if job {
                map.rule("host_job", &mut [Value::Obj(object)]);
            }
            map.rule("host_calc", &mut [Value::Obj(object), Value::Int(0)]);
            map.engine.outdated.push(id);
        });
    }

    /// A player whom the rules know already has loaded the map.
    pub(crate) fn put_player(&mut self, id: u32) {
        if let Some(object) = self.engine.units.get(&id).map(|u| u.object) {
            self.set(object, "prev", Value::Obj(object));
        }
    }

    /// Runs the calculation for everyone who needs it.
    pub(crate) fn recalculate_stale(&mut self) {
        let stale: Vec<u32> = self.players.values().filter(|p| p.stale && p.loaded).map(Player::id).collect();
        for id in stale {
            if let Some(player) = self.players.get_mut(&id) {
                player.stale = false;
            }
            self.recalculate(id);
        }
    }

    /// The values the client shows in its status window.
    fn read_window(&mut self, id: u32) {
        let Some(object) = self.engine.units.get(&id).map(|u| u.object) else { return };
        let mut all = [0i64; 15];
        for (which, value) in all.iter_mut().enumerate() {
            *value = self.rule("host_window", &mut [Value::Obj(object), Value::Int(which as i64)]).int().unwrap_or(0);
        }
        let mut stats = [0i64; 6];
        if let Some(battle) = self.part(object, "battle_status") {
            for (value, name) in stats.iter_mut().zip(["str", "agi", "vit", "int_", "dex", "luk"]) {
                *value = self.int(battle, name);
            }
        }
        let Some(player) = self.players.get_mut(&id) else { return };
        let small = |v: i64| v.clamp(0, i64::from(i16::MAX)) as u16;
        let d = &mut player.stats.derived;
        d.attack = (small(all[0]), small(all[1]));
        d.magic_attack = (small(all[2]), small(all[3]));
        d.defense = (small(all[4]), small(all[5]));
        d.magic_defense = (small(all[6]), small(all[7]));
        d.hit = small(all[8]);
        d.flee = (small(all[9]), small(all[10]));
        d.critical = small(all[11]);
        d.attack_motion = small(all[12]);
        player.stats.max_weight = all[13].clamp(0, u32::MAX.into()) as u32;
        player.stats.fighter.range = small(all[14]);
        player.stats.fighter.stats = stats.map(|v| v as i32);
        self.engine.changed.push(id);
    }

    // Timers

    pub(crate) fn add_timer(&mut self, at: u64, function: Value, unit: i64, data: Value, every: u64) -> i64 {
        let engine = &mut self.engine;
        let id = engine.next_timer;
        // The numbers have to fit into 32 bits; used ones are free again.
        engine.next_timer = if id >= i64::from(i32::MAX) { FIRST_TIMER } else { id + 1 };
        while engine.due.contains_key(&engine.next_timer) {
            engine.next_timer += 1;
        }
        engine.due.insert(id, at);
        engine.timers.insert((at, id), Timer { id, function, unit, data, every });
        id
    }

    pub(crate) fn remove_timer(&mut self, id: i64) -> Option<Timer> {
        let at = self.engine.due.remove(&id)?;
        self.engine.timers.remove(&(at, id))
    }

    pub(crate) fn run_rules(&mut self, now: u64) {
        /// A rule that sets timers for the same moment must not hold up the map.
        const MOST: usize = 20_000;
        if !self.has_rules() {
            return;
        }
        for _ in 0..MOST {
            let Some(entry) = self.engine.timers.first_entry().filter(|e| e.key().0 <= now) else { break };
            let ((at, _), timer) = entry.remove_entry();
            self.engine.due.remove(&timer.id);
            let mut args = [Value::Int(timer.id), Value::Int(at as i64), Value::Int(timer.unit), timer.data];
            self.rule_value(timer.function, &mut args);
            if timer.every > 0 && !self.engine.due.contains_key(&timer.id) {
                self.engine.due.insert(timer.id, now + timer.every);
                self.engine.timers.insert((now + timer.every, timer.id), timer);
            }
        }
        if now >= self.engine.next_ground && !self.engine.things.is_empty() {
            self.engine.next_ground = now + GROUND_MS;
            self.engine.spared.retain(|_, until| *until > now as i64);
            let ground = self.engine.kinds.ground;
            if self.engine.things.values().any(|t| t.kind & ground != 0) {
                self.rule(
                    "skill_unit_timer",
                    &mut [Value::Int(0), Value::Int(now as i64), Value::Int(0), Value::Int(0)],
                );
            }
        }
        if now >= self.engine.next_regeneration {
            self.engine.next_regeneration = now + REGENERATE_MS;
            self.rule("host_regen", &mut [Value::Int(now as i64)]);
        }
        if now >= self.engine.next_thought && !self.engine.things.is_empty() {
            self.engine.next_thought = now + THINK_MS;
            let thinking = self.engine.kinds.thinking;
            let things = self.engine.things.iter().filter(|(_, t)| t.kind & thinking != 0 && t.pos.is_some());
            for id in things.map(|(id, _)| *id).collect::<Vec<_>>() {
                self.unit_rule("host_think", id, &[Value::Int(now as i64)]);
            }
        }
        if now >= self.engine.next_second && !self.players.is_empty() {
            self.engine.next_second = now + 1000;
            self.engine.seconds += 1;
            self.rule("host_second", &mut [Value::Int(self.engine.seconds)]);
        }
        if now >= self.engine.next_collect {
            self.engine.next_collect = now + COLLECT_MS;
            self.tidy();
        }
    }

    /// Frees what nobody knows any more, if that is worth it.
    pub(crate) fn tidy(&mut self) {
        let (kept, count) = (self.engine.kept, self.engine.state.store.live_count());
        if count > kept + (kept / 2).max(COLLECT_LEAST) {
            self.collect();
            self.engine.kept = self.engine.state.store.live_count();
        }
    }

    fn collect(&mut self) {
        let e = &mut self.engine;
        let units = e.units.values().map(|u| Value::Obj(u.object));
        let things = e.things.values().map(|t| Value::Obj(t.object));
        let timers = e.timers.values().flat_map(|t| [t.data, t.function]);
        let shops = e.shops.values().map(|(shop, _)| Value::Obj(*shop));
        let all: Vec<Value> =
            units.chain(things).chain(shops).chain(timers).chain(e.map_data.map(Value::Obj)).collect();
        e.state.collect(all.into_iter());
    }

    // Coming and going

    /// Notes everything the next map has to know, then ends the player's part
    /// in this one.
    pub(crate) fn leave_rules(&mut self, id: u32, quits: bool) {
        if !self.engine.units.contains_key(&id) {
            return;
        }
        self.with_rules(|map| {
            let Some(object) = map.unit(id) else { return };
            map.rule("host_leave", &mut [Value::Obj(object), quits.into()]);
            if map.engine.saves.contains(&id) {
                // Together with the storage that just closed.
                map.take_over();
                map.write_out();
            }
            map.export(id, object);
            map.rule("host_free", &mut [Value::Obj(object), quits.into()]);
            // What it did to the record is not for the next map.
            map.engine.fresh.retain(|f| *f != id);
            map.engine.touched_items.retain(|f| *f != id);
            map.engine.saves.retain(|f| *f != id);
            map.engine.units.remove(&id);
            map.engine.sides.remove(&id);
            map.engine.marked.remove(&id);
            map.free(object);
        });
        self.forget_groups(id);
        self.drop_timers(id);
    }

    /// Lets go of a party or guild when its last member here leaves.
    fn forget_groups(&mut self, id: u32) {
        let Some(player) = self.players.get(&id) else { return };
        let groups = [Group::Party, Group::Guild].map(|kind| (kind, kind.of(player)));
        for (number, (kind, group)) in groups.into_iter().enumerate() {
            let others = self.players.values().any(|p| p.id() != id && kind.of(p) == group);
            if group != 0 && !others && self.engine.groups.contains(&(kind, group)) {
                let gone = self.rule("host_forget", &mut [Value::Int(number as i64), Value::Int(group.into())]);
                if gone.truth() {
                    self.engine.groups.remove(&(kind, group));
                }
            }
        }
    }

    pub(crate) fn drop_timers(&mut self, id: u32) {
        self.engine.busy.remove(&id);
        let engine = &mut self.engine;
        let due = &mut engine.due;
        engine.timers.retain(|_, t| {
            let keep = t.unit != i64::from(id);
            if !keep {
                due.remove(&t.id);
            }
            keep
        });
    }

    /// Takes over the record of a monster that the rules made.
    pub(crate) fn adopt(&mut self, id: u32, object: Obj) {
        self.register(id, object);
        // The record is right, the monster has only standard values.
        if let Some(unit) = self.engine.units.get_mut(&id) {
            unit.seen.iter_mut().skip(PLACE).for_each(|v| *v = i64::MIN);
        }
        self.pull(id);
        self.engine.fresh.push(id);
        self.note_emblem(id, object);
    }

    /// Notes the guild others see a guardian or Emperium belong to.
    pub(super) fn note_emblem(&mut self, id: u32, object: Obj) {
        if !self.monsters.contains_key(&id) || self.part(object, "guardian_data").is_none() {
            return;
        }
        let read = |map: &mut Self, rule| map.rule(rule, &mut [Value::Obj(object)]).int().unwrap_or(0);
        let guild = u32::try_from(read(self, "status_get_guild_id")).unwrap_or(0);
        let emblem = read(self, "status_get_emblem_id") as u16;
        if let Some(monster) = self.monsters.get_mut(&id) {
            monster.guild = (guild, emblem);
        }
    }

    /// The number of a guild's emblem, which is 0 until the hub has told it.
    pub(crate) fn emblem_of(&mut self, guild: u32) -> u16 {
        self.rule("host_emblem", &mut [Value::Int(guild.into())]).int().unwrap_or(0) as u16
    }

    /// Shows the emblem of a guild after it became known or changed.
    fn show_emblems(&mut self, guild: u32) {
        let flags: Vec<u32> = self.npcs.values().filter(|s| s.flag.0 == guild).map(|s| s.npc.id).collect();
        if !flags.is_empty() {
            let emblem = self.emblem_of(guild);
            flags.into_iter().for_each(|npc| self.hoist(npc, (guild, emblem)));
        }
        let guards: Vec<u32> = self.monsters.iter().filter(|(_, m)| m.guild.0 == guild).map(|(id, _)| *id).collect();
        if !guards.is_empty() {
            let emblem = self.emblem_of(guild);
            for id in guards {
                let Some(guard) = self.monsters.get_mut(&id).filter(|m| m.guild.1 != emblem) else { continue };
                guard.guild.1 = emblem;
                let pos = guard.pos;
                self.show(pos, 0, &play::emblem(id, guild, emblem));
            }
        }
    }

    /// Copies what is only in the record into what is saved.
    pub(crate) fn export(&mut self, id: u32, object: Obj) {
        let Some(rules) = self.engine.rules.clone() else { return };
        self.pull(id);
        self.pull_items(id);
        let list = Node::List { of: rules.program.any(), values: Vec::new() };
        let list = self.engine.state.store.add(Place::Live, 0, list);
        self.rule("host_statuses", &mut [Value::Obj(object), Value::Obj(list)]);
        let read = |map: &mut Self| -> Vec<i64> {
            let values = map.engine.state.list(list).cloned().unwrap_or_default();
            values.into_iter().map(|v| v.int().unwrap_or(0)).collect()
        };
        let effects = read(self).chunks_exact(6).map(|c| [c[0], c[1], c[2], c[3], c[4], c[5]]).collect();
        let skills = self.learned(&rules.program, object).unwrap_or_default();
        self.rule("host_cooldowns", &mut [Value::Obj(object), Value::Obj(list)]);
        let cooldowns = read(self).chunks_exact(2).map(|c| (c[0] as u16, c[1].max(0) as u64)).collect();
        if let Some(player) = self.players.get_mut(&id) {
            player.saved.effects = effects;
            player.saved.skills = skills;
            player.saved.cooldowns = cooldowns;
        }
        self.free(list);
        let cart = self.read_store(object, "cart", "items_cart");
        let storage = self.read_store(object, "storage", "items_storage");
        let Some((status, session)) = self.describe(object) else { return };
        if let Some(player) = self.players.get_mut(&id) {
            let saved = &mut player.saved;
            (saved.status, saved.session) = (status, session);
            if let Some(cart) = cart {
                saved.cart = cart;
            }
            if let Some(storage) = storage {
                saved.storage = storage;
            }
        }
    }

    /// What only the rules know of a player, up to date: `status` and
    /// `session` of what is saved.
    pub(super) fn describe(&mut self, object: Obj) -> Option<(Json, Json)> {
        let program = self.program()?;
        let mut character = match self.part(object, "status") {
            Some(status) => program.freeze(self, status),
            None => Json::Null,
        };
        if let Json::Object(fields) = &mut character {
            const OURS: [&str; 10] =
                ["name", "account_id", "char_id", "skill", "save_point", "last_point", "hp", "sp", "max_hp", "max_sp"];
            let shared = PLAYER.iter().filter(|(part, _)| *part == "status").map(|(_, name)| *name);
            OURS.into_iter().chain(shared).for_each(|name| {
                fields.remove(name);
            });
        }
        let bonuses = self.pack(object, "host_bonuses", "host_pack_bonuses");
        let session = self.pack(object, "host_session", "host_pack");
        let settings = match self.part(object, "state") {
            Some(state) => program.freeze(self, state),
            None => Json::Null,
        };
        let status = serde_json::json!({ "character": character, "bonuses": bonuses });
        Some((status, serde_json::json!({ "state": settings, "session": session })))
    }

    /// Saves everyone the rules know, each with what belongs to them.
    pub fn save_ruled(&mut self) {
        let ids: Vec<u32> = self.players.keys().copied().filter(|id| self.engine.units.contains_key(id)).collect();
        for id in ids {
            self.unit_rule("chrif_save", id, &[Value::Int(0)]);
        }
    }

    pub(crate) fn is_ruled(&self, id: u32) -> bool {
        self.engine.units.contains_key(&id)
    }

    // The hub

    /// Handles a packet of the hub. Those for everyone are often about a party
    /// or guild that nobody here is in.
    pub(crate) fn hub_answer(&mut self, packet: &[u8], direct: bool, now: u64) {
        if !self.has_rules() || packet.len() < 2 {
            return;
        }
        let command = u16::from_le_bytes([packet[0], packet[1]]);
        let group = Self::group_of(command, packet);
        if !direct {
            let wanted = match group {
                Some((kind, group)) => {
                    self.engine.groups.contains(&(kind, group)) || self.players.values().any(|p| kind.of(p) == group)
                }
                None => !self.players.is_empty(),
            };
            if !wanted {
                return;
            }
        }
        self.clock = now;
        if let Some(group) = group {
            self.engine.groups.insert(group);
        }
        let emblems = |map: &Self| -> Vec<(u32, u16)> {
            let guild = group.filter(|(kind, _)| *kind == Group::Guild && command == GUILD).map(|(_, guild)| guild);
            guild
                .into_iter()
                .flat_map(|g| map.members(Group::Guild, g))
                .map(|p| (p.id(), p.saved.character.emblem))
                .collect()
        };
        let before = emblems(self);
        self.with_rules(|map| {
            // Whoever just came must be known before: in the middle of a new
            // guild, the rules would not find them among its members yet, and
            // take the guild from them.
            let new = map.players.keys().filter(|id| !map.engine.units.contains_key(id));
            for id in new.copied().collect::<Vec<_>>() {
                map.unit(id);
            }
            map.fill_packet(packet);
            map.engine.from_hub = true;
            map.rule("host_hub", &mut []);
            map.engine.from_hub = false;
            if let Some((Group::Guild, guild)) = group
                && [GUILD, EMBLEM, EMBLEM_VERSION].contains(&command)
            {
                let members: Vec<u32> = map.members(Group::Guild, guild).map(Player::id).collect();
                map.engine.fresh.extend(members);
            }
            const ATTACHMENTS: u16 = 0x384a;
            if command == ATTACHMENTS
                && let Some(id) = packet.get(4..8).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
                && let Some(player) = map.players.values().find(|p| p.saved.character.id == id).map(Player::id)
            {
                map.engine.saves.push(player);
                map.engine.touched_items.push(player);
            }
        });
        let Some((Group::Guild, guild)) = group.filter(|_| [GUILD, EMBLEM, EMBLEM_VERSION].contains(&command)) else {
            return;
        };
        self.show_emblems(guild);
        for (id, emblem) in emblems(self) {
            if !before.contains(&(id, emblem))
                && let Some(player) = self.players.get(&id)
            {
                self.show(player.pos(), 0, &play::emblem(id, guild, emblem));
            }
        }
    }

    /// The party or guild a packet is about.
    fn group_of(command: u16, packet: &[u8]) -> Option<(Group, u32)> {
        let (kind, at) = match command {
            0x3821 => (Group::Party, 8),
            0x3822..=0x3826 => (Group::Party, 2),
            0x3827 => (Group::Party, 4),
            0x3831 | 0x3837 | 0x3839 | 0x383a | 0x383b | 0x383f => (Group::Guild, 4),
            0x3832 | 0x3834 | 0x3835 | 0x3836 | 0x383c | 0x383d | 0x383e | 0x3841 | 0x3843 => (Group::Guild, 2),
            _ => return None,
        };
        let id = packet.get(at..at + 4)?.try_into().ok().map(u32::from_le_bytes)?;
        Some((kind, id))
    }

    pub(crate) fn run_everywhere(&mut self, rule: &str, numbers: [i64; 4], text: &str, now: u64) {
        // Those that change something on empty maps too end like this.
        if !self.has_rules() || (self.players.is_empty() && !rule.ends_with("_all")) {
            return;
        }
        self.clock = now;
        self.with_rules(|map| map.rule_about(rule, numbers, text));
        if rule == "host_setting_all" {
            self.read_settings();
        }
    }

    pub(crate) fn rule_about(&mut self, rule: &str, numbers: [i64; 4], text: &str) {
        let Some(program) = self.program() else { return };
        // The text would be gone if it were made before.
        self.with_rules(|map| {
            let text = program.new_text(map, text.to_owned());
            let [a, b, c, d] = numbers.map(Value::Int);
            map.rule(rule, &mut [a, b, c, d, text]);
        });
    }

    /// Whether moving this unit concerns the rules: ground effects react to
    /// steps, and so do some status effects.
    fn minds_steps(&self, id: u32) -> bool {
        self.engine.units.contains_key(&id) && (!self.engine.things.is_empty() || self.engine.busy.contains(&id))
    }

    /// Tells the rules that a unit is on another cell now.
    pub(crate) fn stepped(&mut self, id: u32, from: Pos) {
        if !self.minds_steps(id) {
            return;
        }
        let Some(to) = self.players.get(&id).map(Player::pos).or_else(|| self.monsters.get(&id).map(|m| m.pos)) else {
            return;
        };
        self.with_rules(|map| {
            let Some(object) = map.unit(id) else { return };
            map.set(object, "x", Value::Int(from.x.into()));
            map.set(object, "y", Value::Int(from.y.into()));
            map.engine.moving = true;
            let now = map.clock as i64;
            map.rule(
                "map_moveblock",
                &mut [Value::Obj(object), Value::Int(to.x.into()), Value::Int(to.y.into()), Value::Int(now)],
            );
            map.engine.moving = false;
        });
    }

    /// Somebody who protects others with Devotion, or who may be protected.
    pub(crate) fn mind_devotion(&mut self, id: u32) {
        const DEVOTION: u16 = 255;
        let guards = |p: &Player| p.saved.skills.iter().any(|s| s.id == DEVOTION);
        if self.has_rules() && (self.engine.busy.contains(&id) || self.players.get(&id).is_some_and(guards)) {
            self.unit_rule("rustemu_devotion_step", id, &[]);
        }
    }

    /// An attack or skill asked for while walking is remembered, and done as
    /// soon as a step ends close enough. The client asks only once.
    pub(crate) fn act_on_step(&mut self, id: u32) {
        let Some(unit) = self.engine.units.get(&id).map(|u| u.object) else { return };
        let Some(ud) = self.part(unit, "ud") else { return };
        if self.int(ud, "stepaction") != 0 {
            self.with_rules(|map| {
                // rAthena's INVALID_TIMER: here nothing else waits for the step.
                let now = Value::Int(map.clock as i64);
                map.rule("unit_step_timer", &mut [Value::Int(-1), now, Value::Int(id.into()), Value::Int(0)]);
            });
        }
    }

    /// The number of the skill on the ground that a cell belongs to.
    pub(crate) fn ground_group(&mut self, cell: Obj) -> i64 {
        self.part(cell, "group").map_or(0, |group| self.int(group, "group_id"))
    }

    /// Whether `skill_unit_timer_sub` would do nothing for a cell: it goes on,
    /// has nobody near and is none of those that change by themselves. Most
    /// cells of a Storm Gust are like that, and asking the rules takes long.
    pub(crate) fn ground_idle(&mut self, unit: Obj, now: i64) -> bool {
        let Some(group) = self.part(unit, "group") else { return false };
        let kind = self.int(group, "unit_id");
        let skill = self.int(group, "skill_id");
        if self.engine.restless.0.contains(&kind) || self.engine.restless.1.contains(&skill) {
            return false;
        }
        let age = now - self.int(group, "tick");
        if age >= self.int(group, "limit") || age >= self.int(unit, "limit") {
            return false;
        }
        let range = self.int(unit, "range");
        if range < 0 || self.int(group, "interval") == -1 {
            return true;
        }
        let (x, y) = (self.int(unit, "x"), self.int(unit, "y"));
        let kinds = self.int(group, "bl_flag");
        let found = self.inside((x - range, y - range, x + range, y + range), kinds);
        let group = self.ground_group(unit);
        found.iter().all(|(id, _)| self.engine.spared.get(&(group, *id)).is_some_and(|until| now < *until))
    }

    /// Players who came into each other's view also see each other's marks.
    pub(crate) fn show_marks(&mut self, id: u32, met: &[u32]) {
        for (viewer, marked) in met.iter().flat_map(|other| [(id, *other), (*other, id)]) {
            if self.engine.marked.contains(&marked) {
                self.with_rules(|map| {
                    let (Some(me), Some(it)) = (map.unit(viewer), map.unit(marked)) else { return };
                    map.rule("clif_getareachar_pc", &mut [Value::Obj(me), Value::Obj(it)]);
                });
            }
        }
    }

    /// Things of the rules that come into a player's view or leave it.
    pub(crate) fn show_things(&mut self, id: u32, from: Option<Pos>, to: Pos) {
        use crate::map::{SIGHT, distance, sees};
        if !self.engine.special_npcs.is_empty() {
            let appears = |npc: &u32| {
                let pos = self.npcs.get(npc).map(|s| s.pos)?;
                (sees(pos, to) && !from.is_some_and(|from| sees(pos, from))).then_some(*npc)
            };
            let new: Vec<u32> = self.engine.special_npcs.iter().filter_map(appears).collect();
            new.into_iter().for_each(|npc| self.show_npc_more(id, npc));
        }
        if self.engine.things.is_empty() {
            return;
        }
        let reach = SIGHT + from.map_or(0, |from| distance(from, to));
        let near = self.engine.grid.around(to, reach);
        let change = |id: u32| {
            let pos = self.engine.things.get(&id)?.pos?;
            let (before, after) = (from.is_some_and(|from| sees(pos, from)), sees(pos, to));
            (before != after).then_some((id, after))
        };
        let changes: Vec<(u32, bool)> = near.filter_map(change).collect();
        for (thing, visible) in changes {
            self.with_rules(|map| {
                let (Some(me), Some(it)) = (map.unit(id), map.unit(thing)) else { return };
                map.rule("host_see", &mut [Value::Obj(me), Value::Obj(it), visible.into()]);
            });
        }
    }

    pub(crate) fn program(&self) -> Option<Arc<Program>> {
        self.engine.rules.as_ref().map(|r| r.program.clone())
    }
}
