//! Jobs, experience, status points, and the element and size tables.

use std::collections::HashMap;

use rusthena_script::Names;
use tracing::warn;

use crate::{Ruleset, Source};

/// Weapon types plus one entry for a shield.
pub const WEAPON_TYPES: usize = 25;
const ELEMENTS: [&str; 10] = ["Neutral", "Water", "Earth", "Fire", "Wind", "Poison", "Holy", "Dark", "Ghost", "Undead"];

#[derive(Debug, Clone)]
pub struct Job {
    pub id: u16,
    pub max_weight: u32,
    hp_factor: u32,
    hp_increase: u32,
    sp_factor: u32,
    sp_increase: u32,
    /// Index is the level minus one. Zero means: use the formula.
    base_hp: Vec<u32>,
    base_sp: Vec<u32>,
    pub base_exp: Vec<u64>,
    pub job_exp: Vec<u64>,
    pub max_base_level: u16,
    pub max_job_level: u16,
    /// Strength to luck, gained on reaching the level.
    bonus: Vec<(u16, [i16; 6])>,
    /// Attack delay (pre-Renewal) or attack speed penalty (Renewal).
    pub aspd: [i32; WEAPON_TYPES],
}

impl Job {
    fn new(id: u16, ruleset: Ruleset) -> Self {
        let aspd = if ruleset == Ruleset::Renewal { 200 } else { 2000 };
        Self {
            id,
            max_weight: 20_000,
            hp_factor: 0,
            hp_increase: 500,
            sp_factor: 0,
            sp_increase: 100,
            base_hp: Vec::new(),
            base_sp: Vec::new(),
            base_exp: Vec::new(),
            job_exp: Vec::new(),
            max_base_level: 99,
            max_job_level: 10,
            bonus: Vec::new(),
            aspd: [aspd; WEAPON_TYPES],
        }
    }

    pub fn stat_bonus(&self, job_level: u16) -> [i16; 6] {
        let reached = self.bonus.iter().filter(|(level, _)| *level <= job_level);
        reached.fold([0; 6], |sum, (_, add)| std::array::from_fn(|i| sum[i] + add[i]))
    }

    fn sum(level: u16, start: f64, increase: u32, factor: u32) -> f64 {
        let steps = (2..=level).map(|i| (f64::from(factor) / 100.0 * f64::from(i) + 0.5).floor());
        start + (f64::from(level) * f64::from(increase) / 100.0).floor() + steps.sum::<f64>()
    }

    pub fn hp(&self, level: u16) -> u32 {
        let table = self.base_hp.get(usize::from(level) - 1).copied().unwrap_or(0);
        if table > 0 { table } else { Self::sum(level, 35.0, self.hp_increase, self.hp_factor) as u32 }
    }

    pub fn sp(&self, level: u16) -> u32 {
        let table = self.base_sp.get(usize::from(level) - 1).copied().unwrap_or(0);
        if table > 0 { table } else { Self::sum(level, 10.0, self.sp_increase, self.sp_factor) as u32 }
    }

    /// Experience to leave this level, or `None` at the top.
    pub fn next_base_exp(&self, level: u16) -> Option<u64> {
        (level < self.max_base_level).then(|| self.base_exp.get(usize::from(level) - 1).copied()).flatten()
    }

    pub fn next_job_exp(&self, level: u16) -> Option<u64> {
        (level < self.max_job_level).then(|| self.job_exp.get(usize::from(level) - 1).copied()).flatten()
    }
}

#[derive(Debug)]
pub struct Jobs {
    jobs: HashMap<u16, Job>,
    /// Names in lower case, as item restrictions use them.
    names: HashMap<u16, String>,
    /// Total status points at each level.
    status_points: Vec<u32>,
    /// Damage percentage by element level, attacker and defender.
    elements: [[[i32; 10]; 10]; 4],
    /// Damage percentage by weapon type and target size.
    sizes: [[i32; 3]; WEAPON_TYPES],
    /// Renewal: percentages by monster level minus player level.
    exp_penalty: HashMap<i32, u32>,
    drop_penalty: HashMap<i32, u32>,
}

impl Default for Jobs {
    fn default() -> Self {
        Self {
            jobs: HashMap::from([(0, Job::new(0, Ruleset::PreRenewal))]),
            names: HashMap::from([(0, "novice".into())]),
            status_points: Vec::new(),
            elements: [[[100; 10]; 10]; 4],
            sizes: [[100; 3]; WEAPON_TYPES],
            exp_penalty: HashMap::new(),
            drop_penalty: HashMap::new(),
        }
    }
}

impl Jobs {
    pub(crate) fn load(source: &Source, names: &Names) -> anyhow::Result<Self> {
        let mut all = Self { jobs: HashMap::new(), ..Self::default() };
        for (name, id) in &names.constants {
            if let Some(name) = name.strip_prefix("job_")
                && let Ok(id) = u16::try_from(*id)
            {
                all.names.insert(id, name.to_owned());
            }
        }
        let weapon = |name: &str| names.constants.get(&format!("w_{}", name.to_ascii_lowercase())).copied();
        for node in source.entries("job_stats")? {
            for (name, on) in node.flags("Jobs") {
                let id = names.constants.get(&format!("job_{}", name.to_ascii_lowercase()));
                let Some(id) = id.and_then(|id| u16::try_from(*id).ok()).filter(|_| on) else {
                    warn!("job table: {name} is unknown");
                    continue;
                };
                let job = all.jobs.entry(id).or_insert_with(|| Job::new(id, source.ruleset));
                let set = |field: &mut u32, key| *field = node.number(key).unwrap_or(*field);
                set(&mut job.max_weight, "MaxWeight");
                set(&mut job.hp_factor, "HpFactor");
                set(&mut job.hp_increase, "HpIncrease");
                set(&mut job.sp_factor, "SpFactor");
                set(&mut job.sp_increase, "SpIncrease");
                job.max_base_level = node.number("MaxBaseLevel").unwrap_or(job.max_base_level);
                job.max_job_level = node.number("MaxJobLevel").unwrap_or(job.max_job_level);
                fill(&mut job.base_hp, node.items("BaseHp"), "Hp");
                fill(&mut job.base_sp, node.items("BaseSp"), "Sp");
                fill(&mut job.base_exp, node.items("BaseExp"), "Exp");
                fill(&mut job.job_exp, node.items("JobExp"), "Exp");
                for bonus in node.items("BonusStats") {
                    let add = ["Str", "Agi", "Vit", "Int", "Dex", "Luk"].map(|k| bonus.number(k).unwrap_or(0));
                    job.bonus.push((bonus.number("Level").unwrap_or(1), add));
                }
                for (kind, value) in node.get("BaseASPD").map_or(&[][..], |a| a.entries()) {
                    let slot = if kind == "Shield" { Some(WEAPON_TYPES as i64 - 1) } else { weapon(kind) };
                    let slot = slot.and_then(|s| job.aspd.get_mut(usize::try_from(s).ok()?));
                    match (slot, value.as_text().and_then(|v| v.parse().ok())) {
                        (Some(slot), Some(value)) => *slot = value,
                        _ => warn!("job table: attack speed for {kind} is not usable"),
                    }
                }
            }
        }
        for node in source.entries("statpoint")? {
            if let (Some(level), Some(points)) = (node.number::<usize>("Level"), node.number("Points")) {
                all.status_points.resize(all.status_points.len().max(level), 0);
                all.status_points[level - 1] = points;
            }
        }
        for node in source.entries("attr_fix")? {
            let level = node.number("Level").unwrap_or(1).clamp(1, 4) - 1;
            for (a, attacker) in ELEMENTS.iter().enumerate() {
                for (d, defender) in ELEMENTS.iter().enumerate() {
                    if let Some(rate) = node.get(attacker).and_then(|n| n.number(defender)) {
                        all.elements[level][a][d] = rate;
                    }
                }
            }
        }
        for node in source.entries("size_fix")? {
            let row = node.text("Weapon").and_then(weapon).and_then(|w| all.sizes.get_mut(usize::try_from(w).ok()?));
            if let Some(row) = row {
                *row = ["Small", "Medium", "Large"].map(|k| node.number(k).unwrap_or(100));
            }
        }
        if source.ruleset == Ruleset::Renewal {
            for node in source.entries("level_penalty")? {
                let table = match node.text("Type") {
                    Some("Exp") => &mut all.exp_penalty,
                    Some("Drop") => &mut all.drop_penalty,
                    _ => continue,
                };
                for step in node.items("LevelDifferences") {
                    if let (Some(difference), Some(rate)) = (step.number("Difference"), step.number("Rate")) {
                        table.insert(difference, rate);
                    }
                }
            }
        }
        Ok(all)
    }

    /// Unknown jobs count as Novice.
    pub fn get(&self, id: u16) -> &Job {
        self.jobs.get(&id).or_else(|| self.jobs.get(&0)).expect("the job table has no Novice")
    }

    pub fn exists(&self, id: u16) -> bool {
        self.jobs.contains_key(&id)
    }

    pub fn name(&self, id: u16) -> &str {
        self.names.get(&id).map_or("unknown", String::as_str)
    }

    /// Total status points a character has received by this level.
    pub fn status_points(&self, level: u16) -> u32 {
        self.status_points.get(usize::from(level) - 1).copied().unwrap_or(48)
    }

    pub fn element_rate(&self, attack: u8, defense: u8, level: u8) -> i32 {
        self.elements[usize::from(level.clamp(1, 4)) - 1][usize::from(attack.min(9))][usize::from(defense.min(9))]
    }

    pub fn size_rate(&self, weapon: u8, size: u8) -> i32 {
        self.sizes.get(usize::from(weapon)).map_or(100, |row| row[usize::from(size.min(2))])
    }

    fn penalty(table: &HashMap<i32, u32>, difference: i32) -> u32 {
        let (Some(low), Some(high)) = (table.keys().min(), table.keys().max()) else {
            return 100;
        };
        table.get(&difference.clamp(*low, *high)).copied().unwrap_or(100)
    }

    /// `difference` is the monster's level minus the player's.
    pub fn exp_rate(&self, difference: i32) -> u32 {
        Self::penalty(&self.exp_penalty, difference)
    }

    pub fn drop_rate(&self, difference: i32) -> u32 {
        Self::penalty(&self.drop_penalty, difference)
    }
}

fn fill<T: Clone + Default + std::str::FromStr>(table: &mut Vec<T>, rows: &[crate::yaml::Node], key: &str) {
    for row in rows {
        if let (Some(level), Some(value)) = (row.number::<usize>("Level"), row.number(key))
            && (1..=1000).contains(&level)
        {
            table.resize(table.len().max(level), T::default());
            table[level - 1] = value;
        }
    }
}

/// Jobs come in normal, advanced and baby forms of the same base job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Normal,
    Upper,
    Baby,
}

/// The base job and form of a first or second class.
pub fn base_job(id: u16) -> (u16, Form) {
    match id {
        4001..=4022 => (id - 4001, Form::Upper),
        4023..=4044 => (id - 4023, Form::Baby),
        4045 => (23, Form::Baby),
        _ => (id, Form::Normal),
    }
}
