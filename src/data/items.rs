//! The item table.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use rusthena_script::{Names, Program, compile};
use tracing::warn;

use crate::Source;
use crate::yaml::Node;

/// Numbers are the client's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ItemType {
    Healing = 0,
    Usable = 2,
    #[default]
    Etc = 3,
    Armor = 4,
    Weapon = 5,
    Card = 6,
    PetEgg = 7,
    PetArmor = 8,
    Ammo = 10,
    DelayConsume = 11,
    ShadowGear = 12,
    Cash = 18,
}

impl ItemType {
    pub fn is_equipment(self) -> bool {
        matches!(self, Self::Armor | Self::Weapon | Self::PetArmor | Self::ShadowGear)
    }

    pub fn is_usable(self) -> bool {
        matches!(self, Self::Healing | Self::Usable | Self::DelayConsume | Self::Cash)
    }

    /// Whether several share one inventory slot.
    pub fn stacks(self) -> bool {
        !self.is_equipment() && self != Self::PetEgg
    }

    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "Healing" => Self::Healing,
            "Usable" => Self::Usable,
            "Etc" => Self::Etc,
            "Armor" => Self::Armor,
            "Weapon" => Self::Weapon,
            "Card" => Self::Card,
            "Petegg" | "PetEgg" => Self::PetEgg,
            "Petarmor" | "PetArmor" => Self::PetArmor,
            "Ammo" => Self::Ammo,
            "Delayconsume" | "DelayConsume" => Self::DelayConsume,
            "Shadowgear" | "ShadowGear" => Self::ShadowGear,
            "Cash" => Self::Cash,
            _ => return None,
        })
    }
}

/// A script that is compiled when first needed.
#[derive(Clone, Debug, Default)]
pub struct LazyScript {
    text: Option<String>,
    program: OnceLock<Option<Arc<Program>>>,
}

impl LazyScript {
    pub fn new(text: Option<&str>) -> Self {
        Self { text: text.map(str::to_owned), program: OnceLock::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_none()
    }

    pub fn program(&self, title: &str, names: &Names) -> Option<Arc<Program>> {
        let text = self.text.as_ref()?;
        let compiled = self.program.get_or_init(|| match compile(title, text, 1, names) {
            Ok(program) => Some(Arc::new(program)),
            Err(e) => {
                warn!("script of {title}: {e}");
                None
            }
        });
        compiled.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Item {
    pub id: u32,
    pub aegis: String,
    pub name: String,
    pub kind: ItemType,
    /// Weapon or ammunition type.
    pub subtype: u8,
    pub buy: u32,
    pub sell: u32,
    pub weight: u32,
    pub attack: i32,
    pub magic_attack: i32,
    pub defense: i32,
    pub range: u16,
    pub slots: u8,
    /// Empty means all.
    pub jobs: Vec<String>,
    pub not_jobs: Vec<String>,
    pub classes: Vec<String>,
    /// `None` for both.
    pub male: Option<bool>,
    /// `EQP_*` bits.
    pub locations: u32,
    pub weapon_level: u8,
    pub level_min: u16,
    pub level_max: u16,
    pub refineable: bool,
    pub view: u16,
    pub keeps: bool,
    /// Stacks of it never join.
    pub separate: bool,
    pub no_drop: bool,
    pub no_sell: bool,
    pub no_trade: bool,
    pub script: LazyScript,
}

#[derive(Debug, Clone, Default)]
pub struct Items {
    by_id: HashMap<u32, Arc<Item>>,
    /// Lower-case database names.
    ids: HashMap<String, u32>,
}

impl Items {
    pub(crate) fn load(source: &Source, names: &Names) -> anyhow::Result<Self> {
        let mut items = Self::default();
        for (id, node) in source.by_id("item_db")? {
            let item = read(id, &node, names);
            items.ids.insert(item.aegis.to_ascii_lowercase(), id);
            items.by_id.insert(id, Arc::new(item));
        }
        Ok(items)
    }

    pub fn get(&self, id: u32) -> Option<&Arc<Item>> {
        self.by_id.get(&id)
    }

    /// By database name, or by visible name as `@item` allows.
    pub fn named(&self, name: &str) -> Option<&Arc<Item>> {
        let by_aegis = self.ids.get(&name.to_ascii_lowercase()).and_then(|id| self.get(*id));
        by_aegis.or_else(|| self.by_id.values().filter(|i| i.name.eq_ignore_ascii_case(name)).min_by_key(|i| i.id))
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<Item>> {
        self.by_id.values()
    }

    pub fn add(&mut self, item: Item) {
        self.ids.insert(item.aegis.to_ascii_lowercase(), item.id);
        self.by_id.insert(item.id, Arc::new(item));
    }
}

fn read(id: u32, node: &Node, names: &Names) -> Item {
    let aegis = node.text("AegisName").unwrap_or_default().to_owned();
    let kind = node.text("Type").map_or(Some(ItemType::Etc), ItemType::named).unwrap_or_else(|| {
        warn!("item {id}: unknown type {:?}", node.text("Type"));
        ItemType::Etc
    });
    let constant = |prefix: &str, name: &str| {
        names.constants.get(&format!("{prefix}{}", name.to_ascii_lowercase())).copied().unwrap_or(0)
    };
    let (buy, sell): (Option<u32>, Option<u32>) = (node.number("Buy"), node.number("Sell"));
    let subtype = node.text("SubType").map_or(0, |t| constant(if kind == ItemType::Ammo { "ammo_" } else { "w_" }, t));
    let locations = node.flags("Locations").filter(|(_, on)| *on);
    let locations = locations.fold(0, |all, (name, _)| all | constant("eqp_", location(name)) as u32);
    let chosen = |key: &str, wanted: bool| -> Vec<String> {
        node.flags(key).filter(|(n, on)| *on == wanted && *n != "All").map(|(n, _)| n.to_ascii_lowercase()).collect()
    };
    let trade = |key| node.get("Trade").and_then(|t| t.flag(key)).unwrap_or(false);
    Item {
        id,
        name: node.text("Name").unwrap_or(&aegis).to_owned(),
        aegis,
        kind,
        subtype: subtype as u8,
        buy: buy.or(sell.map(|s| s.saturating_mul(2))).unwrap_or(0),
        sell: sell.or(buy.map(|b| b / 2)).unwrap_or(0),
        weight: node.number("Weight").unwrap_or(0),
        attack: node.number("Attack").unwrap_or(0),
        magic_attack: node.number("MagicAttack").unwrap_or(0),
        defense: node.number("Defense").unwrap_or(0),
        range: node.number("Range").unwrap_or(0),
        slots: node.number("Slots").unwrap_or(0),
        jobs: chosen("Jobs", true),
        not_jobs: chosen("Jobs", false),
        classes: chosen("Classes", true),
        male: match node.text("Gender") {
            Some("Male") => Some(true),
            Some("Female") => Some(false),
            _ => None,
        },
        locations,
        weapon_level: node.number("WeaponLevel").unwrap_or(if kind == ItemType::Weapon { 1 } else { 0 }),
        level_min: node.number("EquipLevelMin").unwrap_or(0),
        level_max: node.number("EquipLevelMax").filter(|v| *v > 0).unwrap_or(u16::MAX),
        refineable: node.flag("Refineable").unwrap_or(false),
        view: node.number("View").unwrap_or(0),
        keeps: node.get("Flags").and_then(|f| f.flag("NoConsume")).unwrap_or(false),
        separate: node.get("Flags").and_then(|f| f.flag("UniqueId")).unwrap_or(false),
        no_drop: trade("NoDrop"),
        no_sell: trade("NoSell"),
        no_trade: trade("NoTrade"),
        script: LazyScript::new(node.text("Script")),
    }
}

/// The table's names that differ from the constants'.
fn location(name: &str) -> &str {
    match name {
        "Head_Top" => "head_top",
        "Head_Mid" => "head_mid",
        "Head_Low" => "head_low",
        "Right_Hand" => "hand_r",
        "Left_Hand" => "hand_l",
        "Both_Hand" => "arms",
        "Garment" => "garment",
        "Shoes" => "shoes",
        "Right_Accessory" => "acc_r",
        "Left_Accessory" => "acc_l",
        "Both_Accessory" => "acc_rl",
        "Costume_Head_Top" => "costume_head_top",
        "Costume_Head_Mid" => "costume_head_mid",
        "Costume_Head_Low" => "costume_head_low",
        "Costume_Garment" => "costume_garment",
        "Shadow_Right_Accessory" => "shadow_acc_r",
        "Shadow_Left_Accessory" => "shadow_acc_l",
        other => other,
    }
}
