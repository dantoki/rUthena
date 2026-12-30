//! The open shops of players on all maps, for those who look for wares or buy
//! from afar. rAthena finds them in one list; here each map only has its own.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use serde_json::Value as Json;

struct Vendor {
    /// A `e_searchstore_searchtype`.
    kind: i64,
    map: i64,
    items: Vec<i64>,
    /// The rules' `host_shop`.
    data: Arc<Json>,
}

/// By the account of the owner.
#[derive(Default)]
pub(crate) struct Vendors {
    open: RwLock<BTreeMap<u32, Vendor>>,
    last: AtomicU32,
}

impl Vendors {
    fn all(&self) -> RwLockReadGuard<'_, BTreeMap<u32, Vendor>> {
        self.open.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// The number of a new shop. Customers only tell this number and their
    /// client shows the prices of the shop that has it, so no two shops on any
    /// maps may ever share one.
    pub fn number(&self) -> u32 {
        self.last.fetch_add(1, Ordering::Relaxed).wrapping_add(1) & 0x7fff_ffff
    }

    /// Notes what a shop has now, or that it closed.
    pub fn set(&self, account: u32, data: Option<Json>) {
        let vendor = data.map(|data| {
            let number = |name: &str| data.get(name).and_then(Json::as_i64).unwrap_or(0);
            let items = data.get("items").and_then(Json::as_array).into_iter().flatten();
            let items = items.filter_map(|i| i.get("nameid")?.as_i64()).filter(|id| *id > 0).collect();
            Vendor { kind: number("kind"), map: number("m"), items, data: Arc::new(data) }
        });
        if vendor.is_none() && !self.all().contains_key(&account) {
            return;
        }
        let mut all = self.open.write().unwrap_or_else(PoisonError::into_inner);
        match vendor {
            Some(vendor) => drop(all.insert(account, vendor)),
            None => drop(all.remove(&account)),
        }
    }

    pub fn get(&self, account: u32) -> Option<Arc<Json>> {
        self.all().get(&account).map(|v| v.data.clone())
    }

    /// Who has a shop of this kind with one of these items; on any map for 0.
    pub fn with(&self, kind: i64, map: i64, items: &[i64]) -> Vec<u32> {
        let fits =
            |v: &Vendor| v.kind == kind && (map == 0 || v.map == map) && v.items.iter().any(|i| items.contains(i));
        self.all().iter().filter(|(_, v)| fits(v)).map(|(id, _)| *id).collect()
    }
}
