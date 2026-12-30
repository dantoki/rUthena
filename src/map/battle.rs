//! How hard one unit hits another. Formulas follow rAthena; skills and status
//! effects are not part of this yet.

use rand::{Rng, RngExt};
use rusthena_data::{Jobs, Ruleset};

pub const RACES: usize = 12;
pub const ELEMENTS: usize = 10;

/// Percentages against kinds of enemies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Against {
    pub race: [i32; RACES],
    pub element: [i32; ELEMENTS],
    pub size: [i32; 3],
    /// Normal, boss.
    pub class: [i32; 2],
}

/// Everything about a unit that matters in a fight.
#[derive(Debug, Clone, Default)]
pub struct Fighter {
    pub player: bool,
    pub level: i32,
    /// Strength, agility, vitality, intelligence, dexterity, luck, with bonuses.
    pub stats: [i32; 6],
    pub ranged: bool,
    pub base_attack: i32,
    /// Lowest and highest for monsters; both the same for players.
    pub weapon_attack: (i32, i32),
    /// From refining, equipment bonuses and arrows.
    pub extra_attack: i32,
    pub weapon_kind: u8,
    pub weapon_level: i32,
    pub attack_element: u8,
    pub attack_rate: i32,
    pub critical_rate: i32,
    pub hit: i32,
    pub flee: i32,
    /// Chance to dodge anything, out of 1000.
    pub lucky: i32,
    /// Out of 1000.
    pub critical: i32,
    pub defense: i32,
    pub soft_defense: i32,
    pub race: usize,
    pub element: u8,
    pub element_level: u8,
    pub size: usize,
    pub boss: bool,
    pub range: u16,
    pub attack_motion: u32,
    pub attack_delay: u32,
    pub damage_motion: u32,
    pub deals: Against,
    pub resists: Against,
}

const STR: usize = 0;
const VIT: usize = 2;
const DEX: usize = 4;
const LUK: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Miss,
    LuckyDodge,
    Hit(u32),
    Critical(u32),
}

fn percent(value: i64, rate: i32) -> i64 {
    value * i64::from(rate) / 100
}

fn chance(rng: &mut impl Rng, out_of_1000: i32) -> bool {
    rng.random_range(0..1000) < out_of_1000
}

/// One normal attack. `crowd` is how many enemies the target faces.
pub fn strike(ruleset: Ruleset, jobs: &Jobs, a: &Fighter, b: &Fighter, crowd: u32, rng: &mut impl Rng) -> Outcome {
    if chance(rng, b.lucky) {
        return Outcome::LuckyDodge;
    }
    let resist = b.stats[LUK] * if !a.player && b.player { 3 } else { 2 };
    let critical = a.critical > 0 && chance(rng, a.critical - resist);
    // From the third attacker on, each one makes the target easier to hit.
    let surrounded = if b.player { (crowd as i32 - 2).max(0) } else { 0 };
    if !critical {
        let flee = b.flee - b.flee * (10 * surrounded).min(100) / 100;
        let base = if ruleset == Ruleset::Renewal { 0 } else { 80 };
        let rate = (base + a.hit - flee).clamp(5, 100);
        if rng.random_range(0..100) >= rate {
            return Outcome::Miss;
        }
    }
    let shape = Shape { jobs, a, b, critical, weakened: (5 * surrounded).min(100) };
    let damage = match ruleset {
        Ruleset::Renewal => shape.renewal(rng),
        Ruleset::PreRenewal => shape.pre_renewal(rng),
    };
    let damage = damage.clamp(0, i64::from(i32::MAX)) as u32;
    match (critical, damage) {
        // A hit that is fully absorbed still counts for one, unless an element blocks it.
        (_, 0) => Outcome::Miss,
        (true, d) => Outcome::Critical(d),
        (false, d) => Outcome::Hit(d),
    }
}

struct Shape<'a> {
    jobs: &'a Jobs,
    a: &'a Fighter,
    b: &'a Fighter,
    critical: bool,
    weakened: i32,
}

impl Shape<'_> {
    fn element(&self, damage: i64, element: u8) -> i64 {
        percent(damage, self.jobs.element_rate(element, self.b.element, self.b.element_level))
    }

    fn size(&self, damage: i64) -> i64 {
        percent(damage, self.jobs.size_rate(self.a.weapon_kind, self.b.size as u8))
    }

    fn bonuses(&self, mut damage: i64) -> i64 {
        let (a, b) = (self.a, self.b);
        let deals = &a.deals;
        for rate in [
            deals.race[b.race],
            deals.element[usize::from(b.element) % ELEMENTS],
            deals.size[b.size],
            deals.class[usize::from(b.boss)],
        ] {
            damage = percent(damage, 100 + rate);
        }
        let resists = &b.resists;
        for rate in [
            resists.race[a.race],
            resists.element[usize::from(a.attack_element) % ELEMENTS],
            resists.size[a.size],
            resists.class[usize::from(a.boss)],
        ] {
            damage = percent(damage, 100 - rate.min(100));
        }
        damage
    }

    /// The weapon's part of the damage for one swing.
    fn weapon(&self, low: i32, high: i32, rng: &mut impl Rng) -> i64 {
        if self.critical || low >= high { high.max(0).into() } else { rng.random_range(low..=high).max(0).into() }
    }

    fn pre_renewal(&self, rng: &mut impl Rng) -> i64 {
        let (a, b) = (self.a, self.b);
        let (mut low, high) = a.weapon_attack;
        if a.player {
            // Dexterity makes damage steadier.
            low = (a.stats[DEX] * (80 + a.weapon_level * 20) / 100).min(high);
            if a.ranged {
                low = (high * low / 100).min(high);
            }
        }
        let mut damage = self.weapon(low, high, rng);
        if a.player {
            damage = self.size(damage);
        }
        damage += i64::from(a.base_attack);
        damage = percent(damage, 100 + a.attack_rate);
        if self.critical {
            damage = percent(damage, 100 + a.critical_rate);
        } else {
            let weaken = |v: i32| v - v * self.weakened / 100;
            let soft = weaken(b.soft_defense);
            let soft = if b.player {
                let extra = (soft * soft / 150 - 3 * soft / 10).max(0);
                soft / 2 + 3 * soft / 10 + if extra > 1 { rng.random_range(0..extra) } else { 0 }
            } else {
                let spread = (soft / 20) * (soft / 20);
                soft + if spread > 0 { rng.random_range(0..=spread) } else { 0 }
            };
            damage = percent(damage, 100 - weaken(b.defense).min(100)) - i64::from(soft);
        }
        damage = damage.max(1) + i64::from(a.extra_attack);
        self.bonuses(self.element(damage, a.attack_element))
    }

    fn renewal(&self, rng: &mut impl Rng) -> i64 {
        const NEUTRAL: u8 = 0;
        let (a, b) = (self.a, self.b);
        let mut damage = if a.player {
            let attack = a.weapon_attack.1;
            let spread = attack * a.weapon_level * 5 / 100;
            let mut weapon = self.weapon(attack - spread, attack + spread, rng);
            weapon += i64::from(attack * a.stats[if a.ranged { DEX } else { STR }] / 200);
            weapon = self.size(weapon) + i64::from(a.extra_attack);
            self.element(i64::from(a.base_attack) * 2, NEUTRAL) + self.element(weapon, a.attack_element)
        } else {
            let (low, high) = a.weapon_attack;
            self.element(i64::from(a.base_attack) + self.weapon(low, high, rng), a.attack_element)
        };
        let blocked = damage <= 0;
        damage = percent(self.bonuses(damage), 100 + a.attack_rate);
        if self.critical {
            damage = percent(damage, 140 + a.critical_rate);
        }
        let weaken = |v: i32| i64::from(v - v * self.weakened / 100);
        let hard = weaken(b.defense).max(-399);
        damage = damage * (4000 + hard) / (4000 + 10 * hard) - weaken(b.soft_defense);
        if blocked { 0 } else { damage.max(1) }
    }
}

/// Attributes both rulesets derive the same way for everyone.
pub fn finish(f: &mut Fighter, ruleset: Ruleset) {
    let [_, agi, vit, _, dex, luk] = f.stats;
    match ruleset {
        Ruleset::Renewal => {
            f.hit += f.level + dex + luk / 3 + if f.player { 175 } else { 150 };
            f.flee += f.level + agi + luk / 5 + 100;
            f.soft_defense += (f.level + vit) / 2 + agi / 5;
            f.critical += 10 + f.level / 10 + luk * 3;
        }
        Ruleset::PreRenewal => {
            f.hit += f.level + dex;
            f.flee += f.level + agi;
            f.soft_defense += f.stats[VIT];
            f.critical += 10 + luk * 10 / 3;
        }
    }
    f.lucky += luk + 10;
}
