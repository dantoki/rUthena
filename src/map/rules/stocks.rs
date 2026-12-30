//! What shops sell that changed while the server runs: rAthena has every shop
//! once, but here each map makes its own copy of those its players use.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusthena_script::file::{Shop, ShopKind};
use serde_json::{Value as Json, json};

use crate::worker::Record;

/// Item, price, amount (-1 for endless), and whether a script added it. For
/// barters the item is its place in the list.
pub(crate) type Goods = Vec<[i64; 4]>;
const KIND: &str = "market";
/// The kind of record that brings a player's shop back after a restart.
pub(crate) const AUTOTRADE: &str = "autotrade";

struct Stock {
    /// 0 for what the database had.
    version: u64,
    goods: Goods,
    limited: bool,
}

#[derive(Default)]
pub(crate) struct Stocks {
    shops: Mutex<HashMap<String, Stock>>,
    /// Shops of players from before a restart, by character.
    trades: Mutex<HashMap<u32, Json>>,
}

impl Stocks {
    /// What the database has about shops.
    pub fn of(records: &[Record]) -> Self {
        let read = |record: &Record| {
            let data: Json = serde_json::from_str(record.data.as_deref()?).ok()?;
            let goods = serde_json::from_value(data.get("goods")?.clone()).ok()?;
            Some((data.get("name")?.as_str()?.to_owned(), Stock { version: 0, goods, limited: true }))
        };
        let trade = |r: &Record| Some((r.id, serde_json::from_str(r.data.as_deref()?).ok()?));
        Self {
            shops: Mutex::new(records.iter().filter(|r| r.kind == KIND).filter_map(read).collect()),
            trades: Mutex::new(records.iter().filter(|r| r.kind == AUTOTRADE).filter_map(trade).collect()),
        }
    }

    fn shops(&self) -> MutexGuard<'_, HashMap<String, Stock>> {
        self.shops.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The shop a character had, once.
    pub fn recall(&self, character: u32) -> Option<Json> {
        self.trades.lock().unwrap_or_else(PoisonError::into_inner).remove(&character)
    }

    /// Notes the shop of a character that opens again soon.
    pub fn keep(&self, character: u32, data: &str) {
        if let Ok(data) = serde_json::from_str(data) {
            self.trades.lock().unwrap_or_else(PoisonError::into_inner).insert(character, data);
        }
    }

    /// The scripts were read again: only limited stocks stay, for the wares
    /// that shops still have.
    pub fn renew(&self) {
        let mut shops = self.shops();
        shops.retain(|_, stock| stock.limited);
        shops.values_mut().for_each(|stock| stock.version = 0);
    }

    /// Notes what a shop has now. Those with a limited stock are written down.
    pub fn set(&self, name: &str, kind: ShopKind, goods: Goods) -> (u64, Option<Record>) {
        let data = json!({ "name": name, "goods": goods }).to_string();
        let mut shops = self.shops();
        let version = shops.get(name).map_or(0, |s| s.version) + 1;
        let limited = matches!(kind, ShopKind::Market | ShopKind::Barter);
        shops.insert(name.to_owned(), Stock { version, goods, limited });
        let record = || Record { kind: KIND.into(), id: number(name), data: Some(data.into()) };
        (version, limited.then(record))
    }

    /// The goods, if they changed since the version a map has.
    pub fn since(&self, name: &str, seen: Option<u64>, shop: &Shop) -> Option<(u64, Goods)> {
        let shops = self.shops();
        let stock = shops.get(name).filter(|s| Some(s.version) != seen)?;
        let goods = if stock.version == 0 { merged(shop, &stock.goods) } else { stock.goods.clone() };
        Some((stock.version, goods))
    }
}

/// The script file may have changed since the stock was written down.
fn merged(shop: &Shop, stored: &Goods) -> Goods {
    if shop.kind == ShopKind::Barter {
        return stored.clone();
    }
    let mut goods: Goods = shop.wares.iter().map(|w| [w.item.into(), w.price, w.amount, 0]).collect();
    for old in stored {
        match goods.iter_mut().find(|g| g[0] == old[0]) {
            // One that is endless now stays so.
            Some(new) if new[2] >= 0 => *new = *old,
            Some(new) => new[1] = old[1],
            None if old[3] != 0 => goods.push(*old),
            None => {}
        }
    }
    goods
}

/// Records have a number, shops a name (FNV-1a).
fn number(name: &str) -> u32 {
    name.bytes().fold(0x811c_9dc5, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193))
}
