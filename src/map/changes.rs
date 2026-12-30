//! What scripts change about items and monsters while the server runs
//! (`setiteminfo`, `setitemscript`, `addmonsterdrop`, `delmonsterdrop`). It
//! lasts until the tables are read again.

use std::sync::{Mutex, PoisonError};

use rusthena_data::items::LazyScript;
use rusthena_data::mobs::Drop;
use rusthena_data::{GameData, Item, Mob};
use rusthena_script::Value;

use crate::errand::Errand;
use crate::game::Game;
use crate::map::Map;

/// So many commands are repeated on the maps of new instances.
const MOST: usize = 10_000;

#[derive(Default)]
pub struct Changed {
    waiting: Mutex<Vec<Change>>,
    /// For maps that begin later.
    errands: Mutex<Vec<Errand>>,
}

enum Change {
    Item {
        id: u32,
        field: &'static str,
        value: i64,
    },
    Script {
        id: u32,
        text: String,
    },
    /// `None` takes the drop away.
    Drop {
        mob: u32,
        item: String,
        rate: Option<u32>,
    },
}

/// The fields of items that this part of the server uses too.
const FIELDS: [&str; 13] = [
    "ITEMINFO_BUY",
    "ITEMINFO_SELL",
    "ITEMINFO_GENDER",
    "ITEMINFO_LOCATIONS",
    "ITEMINFO_WEIGHT",
    "ITEMINFO_ATTACK",
    "ITEMINFO_DEFENSE",
    "ITEMINFO_RANGE",
    "ITEMINFO_SLOT",
    "ITEMINFO_EQUIPLEVELMIN",
    "ITEMINFO_WEAPONLEVEL",
    "ITEMINFO_EQUIPLEVELMAX",
    "ITEMINFO_MAGICATTACK",
];

fn set(item: &mut Item, field: &str, value: i64) {
    let number = value.clamp(0, u32::MAX.into()) as u32;
    let short = value.clamp(0, u16::MAX.into()) as u16;
    match field {
        "ITEMINFO_BUY" => item.buy = number,
        "ITEMINFO_SELL" => item.sell = number,
        "ITEMINFO_GENDER" => item.male = [Some(false), Some(true)].get(value as usize).copied().flatten(),
        "ITEMINFO_LOCATIONS" => item.locations = number,
        "ITEMINFO_WEIGHT" => item.weight = number,
        "ITEMINFO_ATTACK" => item.attack = value as i32,
        "ITEMINFO_DEFENSE" => item.defense = value as i32,
        "ITEMINFO_RANGE" => item.range = short,
        "ITEMINFO_SLOT" => item.slots = value.clamp(0, 4) as u8,
        "ITEMINFO_EQUIPLEVELMIN" => item.level_min = short,
        "ITEMINFO_WEAPONLEVEL" => item.weapon_level = value.clamp(0, 5) as u8,
        "ITEMINFO_EQUIPLEVELMAX" => item.level_max = short,
        "ITEMINFO_MAGICATTACK" => item.magic_attack = value as i32,
        _ => {}
    }
}

impl Game {
    fn item_of(&self, value: &Value) -> Option<&Item> {
        let items = &self.data.items;
        let item = match value {
            Value::Str(name) => items.named(name),
            id => items.get(u32::try_from(id.as_int()).ok()?),
        };
        item.map(|item| &**item)
    }

    fn mob_of(&self, value: &Value) -> Option<&Mob> {
        self.data.mobs.find(&value.as_text()).map(|mob| &**mob)
    }

    /// Notes what a command changed. True if the tables have to follow.
    pub(crate) fn note_change(&self, name: &str, args: &[Value], rules: Option<&rusthena_cpp::Program>) -> bool {
        let int = |n: usize| args.get(n).map_or(0, Value::as_int);
        let change = || {
            let first = args.first()?;
            Some(match name {
                "setiteminfo" => {
                    let field = |f: &&&str| rules.and_then(|r| r.constant(f)) == Some(int(1));
                    let field = FIELDS.iter().find(field)?;
                    Change::Item { id: self.item_of(first)?.id, field, value: int(2) }
                }
                "setitemscript" if int(2) == 0 => {
                    Change::Script { id: self.item_of(first)?.id, text: args.get(1)?.as_text().to_string() }
                }
                "addmonsterdrop" | "delmonsterdrop" => {
                    let rate = (name == "addmonsterdrop").then(|| int(2));
                    if rate.is_some_and(|rate| !(1..=10_000).contains(&rate)) {
                        return None;
                    }
                    let item = self.item_of(args.get(1)?)?.aegis.clone();
                    Change::Drop { mob: self.mob_of(first)?.id, item, rate: rate.map(|rate| rate as u32) }
                }
                _ => return None,
            })
        };
        let Some(change) = change() else { return false };
        self.changes.waiting.lock().unwrap_or_else(PoisonError::into_inner).push(change);
        true
    }

    /// The tables with all changes that wait.
    pub(crate) fn changed_data(&self) -> Option<GameData> {
        let changes = std::mem::take(&mut *self.changes.waiting.lock().unwrap_or_else(PoisonError::into_inner));
        if changes.is_empty() {
            return None;
        }
        let mut data = self.data.clone();
        for change in changes {
            match change {
                Change::Item { id, field, value } => {
                    data.change_item(id, |item| set(item, field, value));
                }
                Change::Script { id, text } => {
                    let text = Some(text.trim()).filter(|text| !text.is_empty());
                    data.change_item(id, |item| item.script = LazyScript::new(text));
                }
                Change::Drop { mob, item, rate } => data.change_mob(mob, |mob| {
                    let at = mob.drops.iter().position(|drop| drop.item.eq_ignore_ascii_case(&item));
                    match (at, rate) {
                        (Some(at), Some(rate)) => mob.drops[at].rate = rate,
                        (Some(at), None) => drop(mob.drops.remove(at)),
                        (None, Some(rate)) => mob.drops.push(Drop { item, rate }),
                        (None, None) => {}
                    }
                }),
            }
        }
        Some(data)
    }

    pub(crate) fn keep_errand(&self, errand: &Errand) {
        let mut errands = self.changes.errands.lock().unwrap_or_else(PoisonError::into_inner);
        // Scripts that repeat a change must not fill the list.
        errands.retain(|kept| !kept.is_like(errand));
        if errands.len() < MOST {
            errands.push(errand.clone());
        }
    }

    /// The tables were read again.
    pub(crate) fn forget_changes(&self) {
        self.changes.waiting.lock().unwrap_or_else(PoisonError::into_inner).clear();
        self.changes.errands.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

impl Map {
    /// Gives a map that begins late what scripts changed before.
    pub(crate) fn catch_up(&mut self, now: u64) {
        let errands = self.game.changes.errands.lock().unwrap_or_else(PoisonError::into_inner).clone();
        errands.into_iter().for_each(|errand| self.run_errand(errand, now));
    }
}
