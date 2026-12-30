//! The monster table.

use std::collections::HashMap;
use std::sync::Arc;

use rusthena_script::Names;
use tracing::warn;

use crate::Source;
use crate::yaml::Node;

/// Behaviour bits (`MD_*`).
pub mod mode {
    pub const CAN_MOVE: u32 = 0x1;
    pub const LOOTER: u32 = 0x2;
    pub const AGGRESSIVE: u32 = 0x4;
    pub const ASSIST: u32 = 0x8;
    pub const NO_RANDOM_WALK: u32 = 0x20;
    pub const CAN_ATTACK: u32 = 0x80;
    pub const CHANGE_TARGET_MELEE: u32 = 0x1000;
    pub const IGNORE_MELEE: u32 = 0x10000;
    pub const IGNORE_RANGED: u32 = 0x40000;
    pub const MVP: u32 = 0x80000;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drop {
    /// A database name; looked up when the item drops.
    pub item: String,
    /// Out of 10,000.
    pub rate: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Mob {
    pub id: u32,
    pub aegis: String,
    pub name: String,
    pub level: u16,
    pub hp: u32,
    pub base_exp: u64,
    pub job_exp: u64,
    pub mvp_exp: u64,
    pub attack: (u32, u32),
    pub defense: i32,
    pub magic_defense: i32,
    /// Strength, agility, vitality, intelligence, dexterity, luck.
    pub stats: [u16; 6],
    pub attack_range: u16,
    pub skill_range: u16,
    pub chase_range: u16,
    /// 0 small, 1 medium, 2 large.
    pub size: u8,
    pub race: u8,
    pub element: u8,
    pub element_level: u8,
    pub speed: u16,
    pub attack_delay: u16,
    pub attack_motion: u16,
    pub damage_motion: u16,
    pub boss: bool,
    pub mode: u32,
    pub drops: Vec<Drop>,
    pub mvp_drops: Vec<Drop>,
}

impl Mob {
    pub fn has(&self, bits: u32) -> bool {
        self.mode & bits != 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct Mobs {
    by_id: HashMap<u32, Arc<Mob>>,
    ids: HashMap<String, u32>,
}

impl Mobs {
    pub(crate) fn load(source: &Source, names: &Names) -> anyhow::Result<Self> {
        let mut mobs = Self::default();
        for (id, node) in source.by_id("mob_db")? {
            mobs.add(read(id, &node, names));
        }
        Ok(mobs)
    }

    pub fn add(&mut self, mob: Mob) {
        self.ids.insert(mob.aegis.to_ascii_lowercase(), mob.id);
        self.by_id.insert(mob.id, Arc::new(mob));
    }

    pub fn get(&self, id: u32) -> Option<&Arc<Mob>> {
        self.by_id.get(&id)
    }

    /// By id, database name or visible name.
    pub fn find(&self, text: &str) -> Option<&Arc<Mob>> {
        if let Ok(id) = text.parse() {
            return self.get(id);
        }
        let by_aegis = self.ids.get(&text.to_ascii_lowercase()).and_then(|id| self.get(*id));
        by_aegis.or_else(|| self.by_id.values().filter(|m| m.name.eq_ignore_ascii_case(text)).min_by_key(|m| m.id))
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }
}

fn read(id: u32, node: &Node, names: &Names) -> Mob {
    let constant = |prefix: &str, name: &str| {
        let found = names.constants.get(&format!("{prefix}{}", name.to_ascii_lowercase())).copied();
        if found.is_none() {
            warn!("monster {id}: {prefix}{name} is unknown");
        }
        found.unwrap_or(0)
    };
    let drops = |key| {
        node.items(key)
            .iter()
            .filter_map(|d| Some(Drop { item: d.text("Item")?.to_owned(), rate: d.number("Rate")? }))
            .collect()
    };
    let class = node.text("Class").unwrap_or("Normal");
    let mut mode = constant("monster_type_", node.text("Ai").unwrap_or("06")) as u32;
    for (name, on) in node.flags("Modes") {
        let bits = constant("md_", name) as u32;
        mode = if on { mode | bits } else { mode & !bits };
    }
    let mvp_exp = node.number("MvpExp").unwrap_or(0);
    if mvp_exp > 0 {
        mode |= mode::MVP;
    }
    let attack: u32 = node.number("Attack").unwrap_or(0);
    let aegis = node.text("AegisName").unwrap_or_default().to_owned();
    Mob {
        id,
        name: node.text("Name").unwrap_or(&aegis).to_owned(),
        aegis,
        level: node.number("Level").unwrap_or(1),
        // Treasure boxes have a zero in the file.
        hp: node.number("Hp").unwrap_or(1).max(1),
        base_exp: node.number("BaseExp").unwrap_or(0),
        job_exp: node.number("JobExp").unwrap_or(0),
        mvp_exp,
        attack: (attack, node.number("Attack2").unwrap_or(0)),
        defense: node.number("Defense").unwrap_or(0),
        magic_defense: node.number("MagicDefense").unwrap_or(0),
        stats: ["Str", "Agi", "Vit", "Int", "Dex", "Luk"].map(|k| node.number(k).unwrap_or(1)),
        attack_range: node.number("AttackRange").unwrap_or(0),
        skill_range: node.number("SkillRange").unwrap_or(0),
        chase_range: node.number("ChaseRange").unwrap_or(0),
        size: match node.text("Size") {
            Some("Medium") => 1,
            Some("Large") => 2,
            _ => 0,
        },
        race: constant("rc_", node.text("Race").unwrap_or("Formless")) as u8,
        element: constant("ele_", node.text("Element").unwrap_or("Neutral")) as u8,
        element_level: node.number("ElementLevel").unwrap_or(1),
        speed: node.number("WalkSpeed").unwrap_or(150),
        attack_delay: node.number("AttackDelay").unwrap_or(4000),
        attack_motion: node.number("AttackMotion").unwrap_or(0),
        damage_motion: node.number("DamageMotion").unwrap_or(0),
        boss: class != "Normal",
        mode,
        drops: drops("Drops"),
        mvp_drops: drops("MvpDrops"),
    }
}
