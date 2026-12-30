//! Turns levels, stats and equipment into fighting values.

use std::sync::{Arc, LazyLock};

use rusthena_data::jobs::{Form, base_job};
use rusthena_data::{GameData, Item, ItemType, Jobs, Mob, Ruleset, mobs::mode};
use rusthena_protocol::server::Derived;
use rusthena_script::vm::Args;
use rusthena_script::{Flow, Host, Program, Symbol, Thread, Value, VarRef};
use tracing::debug;

use crate::battle::{Against, ELEMENTS, Fighter, RACES, finish};
use crate::pc::{Saved, Stack};

/// Equipment places (`EQP_*`).
pub mod place {
    pub const HEAD_LOW: u32 = 0x1;
    pub const RIGHT_HAND: u32 = 0x2;
    pub const LEFT_HAND: u32 = 0x20;
    pub const HANDS: u32 = RIGHT_HAND | LEFT_HAND;
    pub const HEAD_TOP: u32 = 0x100;
    pub const HEAD_MID: u32 = 0x200;
    pub const ACCESSORY_LEFT: u32 = 0x80;
    pub const ACCESSORY_RIGHT: u32 = 0x8;
    pub const ACCESSORIES: u32 = ACCESSORY_LEFT | ACCESSORY_RIGHT;
    pub const AMMO: u32 = 0x8000;
}

/// Script numbers of equipment places (`EQI_*`), in order.
pub const PLACES: [u32; 21] = [
    0x80, 0x8, 0x40, 0x4, 0x1, 0x200, 0x100, 0x10, 0x20, 0x2, 0x400, 0x800, 0x1000, 0x2000, 0x8000, 0x10000, 0x20000,
    0x40000, 0x80000, 0x100000, 0x200000,
];

pub const BOW: u8 = 11;
const WHIP: u8 = 14;
const MUSICAL: u8 = 13;
const GUNS: std::ops::RangeInclusive<u8> = 17..=21;
const SHIELD: usize = 24;
const PLAYER_RACE: usize = 10;
const DEMIHUMAN: usize = 7;
const WALK_SPEED: i32 = 150;

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub fighter: Fighter,
    pub derived: Derived,
    pub max_hp: u32,
    pub max_sp: u32,
    pub max_weight: u32,
    pub speed: u16,
    pub hp_regen: u32,
    pub sp_regen: u32,
    /// Ammunition kind the weapon uses up, if any.
    pub ammo: Option<u8>,
}

/// Sums up what equipment scripts give.
#[derive(Default)]
struct Bonus {
    stats: [i32; 6],
    attack: i32,
    magic_attack: i32,
    magic_attack_rate: i32,
    defense: i32,
    soft_defense: i32,
    magic_defense: i32,
    hit: i32,
    flee: i32,
    lucky: i32,
    critical: i32,
    max_hp: i64,
    max_sp: i64,
    max_hp_rate: i32,
    max_sp_rate: i32,
    speed: i32,
    speed_rate: i32,
    attack_speed: i32,
    range: i32,
    hp_regen_rate: i32,
    sp_regen_rate: i32,
    defense_rate: i32,
    attack_rate: i32,
    critical_rate: i32,
    ranged_rate: i32,
    max_weight: i32,
    attack_element: Option<u8>,
    element: Option<u8>,
    deals: Against,
    resists: Against,
}

fn add<const N: usize>(list: &mut [i32; N], at: i64, by: i32) {
    // One past the last kind means all of them.
    match usize::try_from(at) {
        Ok(at) if at < N => list[at] += by,
        _ => list.iter_mut().for_each(|v| *v += by),
    }
}

impl Bonus {
    /// Returns false for bonuses that need skills or status effects.
    fn one(&mut self, kind: i64, v: i32) -> bool {
        match kind {
            6 => self.max_hp += i64::from(v),
            8 => self.max_sp += i64::from(v),
            13..=18 => self.stats[(kind - 13) as usize] += v,
            41 | 42 => self.attack += v,
            45 => self.defense += v,
            46 => self.soft_defense += v,
            47 => self.magic_defense += v,
            49 => self.hit += v,
            50 => self.flee += v,
            51 => self.lucky += v * 10,
            52 => self.critical += v * 10,
            53 => self.attack_speed += v,
            1000 => self.range += v,
            1001 => self.attack_element = u8::try_from(v).ok().filter(|v| usize::from(*v) < ELEMENTS),
            1002 => self.element = u8::try_from(v).ok().filter(|v| usize::from(*v) < ELEMENTS),
            1004 => self.max_hp_rate += v,
            1005 => self.max_sp_rate += v,
            1015 => self.speed_rate += v,
            1016 => self.hp_regen_rate += v,
            1017 => self.sp_regen_rate += v,
            1018 => self.speed = self.speed.max(v),
            1025 => self.magic_attack_rate += v,
            1028 => self.attack_rate += v,
            1054 => self.defense_rate += v,
            1073 => self.stats.iter_mut().for_each(|s| *s += v),
            1074 => [1, 2].into_iter().for_each(|i| self.stats[i] += v),
            1075 => [0, 1, 4].into_iter().for_each(|i| self.stats[i] += v),
            2012 => self.ranged_rate += v,
            2013 => self.critical_rate += v,
            2046 => self.magic_attack += v,
            2072 => self.max_weight += v,
            _ => return false,
        }
        true
    }

    fn two(&mut self, kind: i64, what: i64, v: i32) -> bool {
        const ALL_CLASSES: i64 = 6;
        let class = |list: &mut [i32; 2]| match what {
            0 | 1 => list[what as usize] += v,
            ALL_CLASSES => list.iter_mut().for_each(|r| *r += v),
            _ => {}
        };
        match kind {
            1007 => add(&mut self.deals.element, what, v),
            1008 => add(&mut self.deals.race, what, v),
            1009 => add(&mut self.deals.size, what, v),
            1010 => add(&mut self.resists.element, what, v),
            1011 => add(&mut self.resists.race, what, v),
            2026 => add(&mut self.resists.size, what, v),
            2064 => class(&mut self.deals.class),
            2065 => class(&mut self.resists.class),
            _ => return false,
        }
        true
    }
}

/// Runs equipment scripts. They only see the wearer, never the world.
struct Wearer<'a> {
    data: &'a GameData,
    saved: &'a Saved,
    current: &'a Stack,
    bonus: Bonus,
}

/// The answer to a question about a character that scripts read like variables.
pub(crate) fn character_param(data: &GameData, saved: &Saved, id: u32) -> Option<i64> {
    let c = &saved.character;
    let job = data.jobs.get(c.job);
    let (base, form) = base_job(second_class(c.job));
    Some(match id {
        1 => c.base_exp as i64,
        2 => c.job_exp as i64,
        5 => c.hp.into(),
        6 => c.max_hp.into(),
        7 => c.sp.into(),
        8 => c.max_sp.into(),
        9 => c.status_points.into(),
        11 => c.base_level.into(),
        12 => c.skill_points.into(),
        13..=18 => c.stats[id as usize - 13].into(),
        19 => c.job.into(),
        20 => c.zeny.into(),
        21 => i64::from(c.male),
        22 => job.next_base_exp(c.base_level).unwrap_or(0) as i64,
        23 => job.next_job_exp(c.job_level).unwrap_or(0) as i64,
        55 => c.job_level.into(),
        56 => match form {
            Form::Normal => 0,
            Form::Upper => 1,
            Form::Baby => 2,
        },
        119 => base.into(),
        120 => first_class(base).into(),
        _ => return None,
    })
}

impl Host for Wearer<'_> {
    fn get(&mut self, var: VarRef) -> Result<Value, String> {
        use rusthena_script::Scope;
        Ok(match var.scope {
            Scope::Param => Value::Int(character_param(self.data, self.saved, var.frame).unwrap_or(0)),
            Scope::Character => self.saved.vars.get(var),
            _ => var.empty(),
        })
    }

    fn set(&mut self, _: VarRef, _: Value) -> Result<(), String> {
        Ok(())
    }

    fn array_len(&mut self, _: VarRef) -> u32 {
        0
    }

    fn command(&mut self, t: &mut Thread, name: Symbol, args: Args) -> Result<Flow, String> {
        let worn = |saved: &Saved, index: i64| {
            let place = usize::try_from(index).ok().and_then(|i| PLACES.get(i).copied()).unwrap_or(0);
            saved.inventory.iter().flatten().find(|s| s.worn & place != 0).cloned()
        };
        let value = match &*name.name() {
            "bonus" | "bonus2" | "bonus3" | "bonus4" | "bonus5" => {
                let kind = t.int(self, &args, 0)?;
                let known = match args.len() {
                    2 => {
                        let v = t.int(self, &args, 1)? as i32;
                        self.bonus.one(kind, v)
                    }
                    3 => {
                        let (what, v) = (t.int(self, &args, 1)?, t.int(self, &args, 2)? as i32);
                        self.bonus.two(kind, what, v)
                    }
                    _ => false,
                };
                if !known {
                    debug!("{}: bonus {kind} is not supported yet", t.program.name);
                }
                0
            }
            "getrefine" => self.current.refine.into(),
            "getequiprefinerycnt" => {
                let at = t.int(self, &args, 0)?;
                worn(self.saved, at).map_or(0, |s| s.refine.into())
            }
            "getequipid" => {
                let at = t.int_or(self, &args, 0, -1)?;
                worn(self.saved, at).map_or(-1, |s| s.item.into())
            }
            "getiteminfo" => {
                let (id, what) = (t.int(self, &args, 0)?, t.int(self, &args, 1)?);
                let item = u32::try_from(id).ok().and_then(|id| self.data.items.get(id));
                item.and_then(|i| item_info(i, what)).unwrap_or(-1)
            }
            "isequipped" => {
                let mut all = true;
                for n in 0..args.len() {
                    let id = t.int(self, &args, n)?;
                    let mut worn = self.saved.inventory.iter().flatten().filter(|s| s.worn != 0);
                    all &= worn.any(|s| i64::from(s.item) == id || s.cards.iter().any(|c| i64::from(*c) == id));
                }
                all.into()
            }
            "readparam" => {
                let id = t.int(self, &args, 0)?;
                character_param(self.data, self.saved, id as u32).unwrap_or(0)
            }
            "eaclass" => class_id(self.saved.character.job),
            // Skills and status effects do not exist yet, so neither do their levels.
            _ => 0,
        };
        Ok(Flow::Value(Value::Int(value)))
    }

    fn function(&self, name: Symbol) -> Option<Arc<Program>> {
        self.data.npcs.functions.get(&name).cloned()
    }
}

/// Answers `getiteminfo` for numbers.
pub(crate) fn item_info(item: &Item, what: i64) -> Option<i64> {
    let ammo_or_weapon = matches!(item.kind, ItemType::Weapon | ItemType::Ammo);
    Some(match what {
        0 => item.buy.into(),
        1 => item.sell.into(),
        2 => item.kind as i64,
        3 => 0,
        4 => item.male.map_or(2, i64::from),
        5 => item.locations.into(),
        6 => item.weight.into(),
        7 => item.attack.into(),
        8 => item.defense.into(),
        9 => item.range.into(),
        10 => item.slots.into(),
        11 if ammo_or_weapon => item.subtype.into(),
        11 => item.view.into(),
        12 => item.level_min.into(),
        13 => item.weapon_level.into(),
        14 => 0,
        15 => {
            if item.level_max == u16::MAX {
                0
            } else {
                item.level_max.into()
            }
        }
        16 => item.magic_attack.into(),
        17 => item.id.into(),
        19 => i64::from(item.kind == ItemType::Armor),
        20 => item.subtype.into(),
        _ => return None,
    })
}

/// Attack and safe defense a refine level adds.
fn refined(ruleset: Ruleset, item: &Item, refine: u8) -> i32 {
    let refine = i32::from(refine);
    if item.kind == ItemType::Armor {
        return refine;
    }
    if item.kind != ItemType::Weapon {
        return 0;
    }
    let per_level = match (ruleset, item.weapon_level) {
        (_, 1) => 2,
        (_, 2) => 3,
        (_, 3) => 5,
        _ => 7,
    };
    refine * per_level
}

pub fn of_player(data: &GameData, saved: &Saved) -> Stats {
    let c = &saved.character;
    let renewal = data.ruleset == Ruleset::Renewal;
    let empty = Stack::default();
    let mut wearer = Wearer { data, saved, current: &empty, bonus: Bonus::default() };
    let (mut weapon, mut shield, mut ammo_attack, mut ammo_element) = (None, false, 0, None);
    let (mut defense, mut refine_attack) = (0, 0);
    for stack in saved.inventory.iter().flatten().filter(|s| s.worn != 0) {
        let Some(item) = data.items.get(stack.item) else {
            continue;
        };
        let cards = stack.cards.iter().filter_map(|id| data.items.get(*id)).filter(|i| i.kind == ItemType::Card);
        for part in std::iter::once(item).chain(cards) {
            if let Some(program) = part.script.program(&part.aegis, &data.names) {
                wearer.current = stack;
                let before = wearer.bonus.attack_element;
                if let Err(e) = Thread::new(program, 0).run(&mut wearer) {
                    debug!("{e}");
                }
                if item.kind == ItemType::Ammo {
                    ammo_element = std::mem::replace(&mut wearer.bonus.attack_element, before).or(ammo_element);
                }
            }
        }
        match item.kind {
            ItemType::Ammo => ammo_attack = item.attack,
            ItemType::Weapon => {
                refine_attack += refined(data.ruleset, item, stack.refine);
                weapon.get_or_insert(item);
            }
            _ => {
                defense += item.defense + refined(data.ruleset, item, stack.refine);
                shield |= stack.worn & place::LEFT_HAND != 0;
            }
        }
    }
    let bonus = wearer.bonus;

    let job = data.jobs.get(c.job);
    let from_job = job.stat_bonus(c.job_level);
    let stats: [i32; 6] = std::array::from_fn(|i| i32::from(c.stats[i]) + i32::from(from_job[i]) + bonus.stats[i]);
    let [str, agi, vit, int, dex, luk] = stats;
    let level = i32::from(c.base_level);
    let kind = weapon.map_or(0, |w| w.subtype);
    let ranged = kind == BOW || kind == MUSICAL || kind == WHIP || GUNS.contains(&kind);
    let base_attack = match (renewal, ranged) {
        (true, false) => (str * 10 + dex * 2 + luk * 10 / 3 + level * 10 / 4) / 10,
        (true, true) => (dex * 10 + str * 2 + luk * 10 / 3 + level * 10 / 4) / 10,
        (false, false) => str + (str / 10).pow(2) + dex / 5 + luk / 5,
        (false, true) => dex + (dex / 10).pow(2) + str / 5 + luk / 5,
    };
    let weapon_attack = weapon.map_or(0, |w| w.attack);
    let uses_ammo = kind == BOW || GUNS.contains(&kind);
    let ammo_attack = if uses_ammo { ammo_attack } else { 0 };

    let penalty = job.aspd.get(usize::from(kind)).copied().unwrap_or(0);
    let motion = if renewal {
        let share = if ranged { 7.0 } else { 5.0 };
        let speed = (f64::from(dex * dex) / share + f64::from(agi * agi) * 0.5).max(0.0).sqrt() * 0.25 + 196.0;
        let mut speed = speed - f64::from(penalty + if shield { job.aspd[SHIELD] } else { 0 });
        speed += (195.0 - speed) * f64::from(bonus.speed_rate) / 100.0 + f64::from(bonus.attack_speed);
        2000 - (speed.min(193.0) * 10.0) as i32
    } else {
        let motion = penalty - penalty * (4 * agi + dex) / 1000;
        (motion - motion * bonus.speed_rate / 100 - bonus.attack_speed * 10).max(100)
    };
    let motion = motion.clamp(70, 4000) as u32;

    let mut fighter = Fighter {
        player: true,
        level,
        stats,
        ranged,
        base_attack,
        weapon_attack: (weapon_attack, weapon_attack + if renewal { 0 } else { ammo_attack }),
        extra_attack: refine_attack + if renewal { bonus.attack + ammo_attack } else { 0 },
        weapon_kind: kind,
        weapon_level: weapon.map_or(0, |w| w.weapon_level.into()),
        attack_element: ammo_element.filter(|_| uses_ammo).or(bonus.attack_element).unwrap_or(0),
        attack_rate: bonus.attack_rate + if ranged { bonus.ranged_rate } else { 0 },
        critical_rate: bonus.critical_rate,
        hit: bonus.hit,
        flee: bonus.flee,
        lucky: bonus.lucky,
        critical: bonus.critical,
        defense: (defense + bonus.defense) * (100 + bonus.defense_rate) / 100,
        soft_defense: bonus.soft_defense,
        race: if renewal { PLAYER_RACE } else { DEMIHUMAN },
        element: bonus.element.unwrap_or(0),
        element_level: 1,
        size: 1,
        range: (weapon.map_or(1, |w| i32::from(w.range).max(1)) + bonus.range).clamp(1, 14) as u16,
        attack_motion: motion,
        attack_delay: motion * 2,
        damage_motion: (800 - agi * 4).clamp(400, 800) as u32,
        deals: bonus.deals,
        resists: bonus.resists,
        ..Fighter::default()
    };
    if !renewal {
        fighter.base_attack += bonus.attack;
    }
    finish(&mut fighter, data.ruleset);

    let (_, form) = base_job(second_class(c.job));
    let form_rate = match form {
        Form::Upper => 125,
        Form::Baby => 70,
        Form::Normal => 100,
    };
    let largest = |base: u32, stat: i32, flat: i64, rate: i32| {
        let value = i64::from(base) * i64::from(100 + stat) / 100 * form_rate / 100 + flat;
        (value * i64::from(100 + rate) / 100).clamp(1, i64::from(i32::MAX)) as u32
    };
    let max_hp = largest(job.hp(c.base_level), vit, bonus.max_hp, bonus.max_hp_rate);
    let max_sp = largest(job.sp(c.base_level), int, bonus.max_sp, bonus.max_sp_rate);

    let short = |v: i32| v.clamp(0, i32::from(u16::MAX)) as u16;
    let magic_defense = bonus.magic_defense;
    let derived = if renewal {
        let magic = int + int / 2 + dex / 5 + luk / 3 + level / 4;
        let equipped = weapon.map_or(0, |w| w.magic_attack) + bonus.magic_attack;
        Derived {
            attack: (short(base_attack), short(weapon_attack + fighter.extra_attack)),
            magic_attack: (short(equipped), short(magic * (100 + bonus.magic_attack_rate) / 100)),
            defense: (short(fighter.soft_defense), short(fighter.defense)),
            magic_defense: (short(int + level / 4 + (dex + vit) / 5), short(magic_defense)),
            ..Derived::default()
        }
    } else {
        let magic =
            |divisor: i32| (int + (int / divisor).pow(2) + bonus.magic_attack) * (100 + bonus.magic_attack_rate) / 100;
        Derived {
            attack: (short(fighter.base_attack + weapon_attack), short(refine_attack)),
            magic_attack: (short(magic(7)), short(magic(5))),
            defense: (short(fighter.defense), short(fighter.soft_defense)),
            magic_defense: (short(magic_defense), short(int)),
            ..Derived::default()
        }
    };
    let derived = Derived {
        hit: short(fighter.hit),
        flee: (short(fighter.flee), short(fighter.lucky / 10)),
        critical: short(fighter.critical / 10),
        attack_motion: short(motion as i32),
        ..derived
    };

    let regen = |base: i32, rate: i32| (base * (100 + rate) / 100).max(1) as u32;
    let mut sp_regen = 1 + int / 6 + max_sp as i32 / 100;
    if int >= 120 {
        sp_regen += (int - 120) / 2 + 4;
    }
    Stats {
        fighter,
        derived,
        max_hp,
        max_sp,
        max_weight: (job.max_weight as i32 + 300 * i32::from(c.stats[0]) + bonus.max_weight).max(0) as u32,
        speed: (WALK_SPEED * (100 - bonus.speed.clamp(0, 75)) / 100) as u16,
        hp_regen: regen(vit / 5 + (max_hp as i32 / 200).max(1), bonus.hp_regen_rate),
        sp_regen: regen(sp_regen, bonus.sp_regen_rate),
        ammo: uses_ammo.then(|| ammo_for(kind)),
    }
}

/// The ammunition a ranged weapon needs.
fn ammo_for(weapon: u8) -> u8 {
    const ARROW: u8 = 1;
    const BULLET: u8 = 3;
    const GRENADE: u8 = 5;
    match weapon {
        BOW => ARROW,
        21 => GRENADE,
        _ => BULLET,
    }
}

pub fn of_monster(mob: &Mob, level: u16, ruleset: Ruleset) -> Fighter {
    let stats = mob.stats.map(i32::from);
    let (low, high) = (mob.attack.0 as i32, mob.attack.1 as i32);
    let renewal = ruleset == Ruleset::Renewal;
    let mut f = Fighter {
        level: level.into(),
        stats,
        base_attack: if renewal { stats[0] + i32::from(level) } else { 0 },
        // Renewal lists one attack value that varies by a fifth.
        weapon_attack: if renewal { (low * 8 / 10, low * 12 / 10) } else { (low, high.max(low)) },
        race: usize::from(mob.race).min(RACES - 1),
        element: mob.element,
        element_level: mob.element_level,
        size: usize::from(mob.size).min(2),
        boss: mob.boss,
        defense: mob.defense,
        range: mob.attack_range.max(1),
        ranged: mob.attack_range > 3,
        attack_motion: mob.attack_motion.into(),
        attack_delay: u32::from(mob.attack_delay).max(100),
        damage_motion: mob.damage_motion.into(),
        ..Fighter::default()
    };
    finish(&mut f, ruleset);
    if !mob.has(mode::MVP) && !mob.boss {
        f.critical = 0; // only bosses land critical hits
    }
    f
}

/// Weapon, shield and headgear as others see them.
pub(crate) fn looks(data: &GameData, inventory: &[Option<Stack>]) -> (u32, u32, u16, u16, u16) {
    let at = |place: u32| inventory.iter().flatten().find(|s| s.worn & place != 0);
    let hat = |place| at(place).and_then(|s| data.items.get(s.item)).map_or(0, |i| i.view);
    let weapon = at(place::RIGHT_HAND).map_or(0, |s| s.item);
    // A two-handed weapon is not also a shield.
    let shield = at(place::LEFT_HAND).map_or(0, |s| s.item);
    let shield = if shield == weapon { 0 } else { shield };
    (weapon, shield, hat(place::HEAD_TOP), hat(place::HEAD_MID), hat(place::HEAD_LOW))
}

// Jobs

/// The second class a third class comes from; others stay as they are.
pub fn second_class(job: u16) -> u16 {
    const FIRST_SIX: [u16; 6] = [7, 9, 11, 8, 10, 12];
    const OTHERS: [u16; 7] = [14, 16, 19, 20, 15, 18, 17];
    const UPPER: u16 = 4001;
    match job {
        4054..=4059 => FIRST_SIX[usize::from(job - 4054)],
        4060..=4065 => FIRST_SIX[usize::from(job - 4060)] + UPPER,
        4066..=4072 => OTHERS[usize::from(job - 4066)],
        4073..=4079 => OTHERS[usize::from(job - 4073)] + UPPER,
        _ => job,
    }
}

/// The first class of a second class.
pub fn first_class(second: u16) -> u16 {
    match second {
        7 | 14 => 1,
        9 | 16 => 2,
        11 | 19 | 20 => 3,
        8 | 15 => 4,
        10 | 18 => 5,
        12 | 17 => 6,
        23 => 0,
        _ => second,
    }
}

/// The numbers `eaclass` uses: a tree of classes with bits for each branch.
pub fn class_id(job: u16) -> i64 {
    const SECOND: i64 = 0x100;
    const OTHER_SECOND: i64 = 0x200;
    const THIRD: i64 = 0x1000;
    const UPPER: i64 = 0x100000;
    const BABY: i64 = 0x200000;
    let (base, form) = base_job(second_class(job));
    let mut id = match base {
        0..=6 => i64::from(base),
        23 => SECOND,
        7..=12 => SECOND | i64::from(first_class(base)),
        14..=20 => OTHER_SECOND | i64::from(first_class(base)),
        24 => 8,
        25 => 9,
        4046 => 7,
        4047 | 4048 => SECOND | 7,
        4049 => OTHER_SECOND | 7,
        4218 => 10,
        _ => return -1,
    };
    if second_class(job) != job {
        id |= THIRD;
    }
    id | match form {
        Form::Upper => UPPER,
        Form::Baby => BABY,
        Form::Normal => 0,
    }
}

/// The reverse of `class_id`; bards and dancers depend on the sex.
pub fn job_of_class(id: i64, male: bool) -> i64 {
    static ALL: LazyLock<Vec<(i64, u16)>> = LazyLock::new(|| {
        let jobs = (0..=25).chain(4001..=4049).chain(4054..=4079).chain([4218]);
        jobs.filter(|j| !matches!(j, 13 | 21 | 22)).map(|j| (class_id(j), j)).filter(|(id, _)| *id >= 0).collect()
    });
    let mut found = ALL.iter().filter(|(class, _)| *class == id).map(|(_, job)| *job);
    let (first, second) = (found.next(), found.next());
    let job = if male { first } else { second.or(first) };
    job.map_or(-1, i64::from)
}

/// Whether a job may use an item.
pub fn may_use(jobs: &Jobs, item: &Item, job: u16) -> bool {
    let simple = |name: &str| name.replace('_', "").to_ascii_lowercase();
    let second = second_class(job);
    let (base, form) = base_job(second);
    let name = match base {
        19 | 20 => "barddancer".to_owned(),
        other => simple(jobs.name(other)),
    };
    let listed = |list: &[String]| list.iter().any(|n| simple(n) == name);
    if listed(&item.not_jobs) || !(item.jobs.is_empty() || listed(&item.jobs)) {
        return false;
    }
    let third = second != job;
    item.classes.is_empty()
        || item.classes.iter().any(|class| match class.as_str() {
            "normal" => form == Form::Normal && !third,
            "upper" => form == Form::Upper && !third,
            "baby" => form == Form::Baby && !third,
            "third" => third && form == Form::Normal,
            "third_upper" => third && form == Form::Upper,
            "third_baby" => third && form == Form::Baby,
            "all_upper" => form == Form::Upper,
            "all_baby" => form == Form::Baby,
            "all_third" => third,
            _ => false,
        })
}
