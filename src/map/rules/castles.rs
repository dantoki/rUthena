//! What sieges change and all maps have to know at once: whose castle it is,
//! what was invested in it, and whether a siege goes on. Maps look here when
//! they run a rule and take over what is new, so empty maps cost nothing.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value as Json;

use crate::worker::Record;

/// The numbers of the fields in scripts (`CD_*`), and their names in records.
const FIELDS: [&str; 9] =
    ["guild_id", "economy", "defense", "triggerE", "triggerD", "nextTime", "payTime", "createTime", "visibleC"];
const FIRST_GUARDIAN: i64 = 10;

#[derive(Default)]
pub(crate) struct Castles {
    /// Goes up with every change.
    version: AtomicU64,
    /// By castle and field: the value, and the version that brought it.
    values: Mutex<BTreeMap<(i64, i64), (i64, u64)>>,
}

impl Castles {
    /// What the database has about castles.
    pub fn of(records: &[Record]) -> Self {
        let castles = Self::default();
        for record in records.iter().filter(|r| r.kind == "castle") {
            let Some(data) = record.data.as_deref().and_then(|d| serde_json::from_str::<Json>(d).ok()) else {
                continue;
            };
            for (field, name) in (1..).zip(FIELDS) {
                castles.set(record.id.into(), field, data.get(name).and_then(Json::as_i64).unwrap_or(0));
            }
            let guardians = data.get("guardian").and_then(Json::as_array);
            for (field, guardian) in (FIRST_GUARDIAN..).zip(guardians.into_iter().flatten()) {
                castles.set(record.id.into(), field, guardian.get("visible").and_then(Json::as_i64).unwrap_or(0));
            }
        }
        castles
    }

    fn values(&self) -> MutexGuard<'_, BTreeMap<(i64, i64), (i64, u64)>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns whether this is something new.
    pub fn set(&self, castle: i64, field: i64, value: i64) -> bool {
        let mut values = self.values();
        if values.get(&(castle, field)).map_or(0, |(old, _)| *old) == value {
            return false;
        }
        let version = self.version.load(Ordering::Relaxed) + 1;
        values.insert((castle, field), (value, version));
        self.version.store(version, Ordering::Release);
        true
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// Castle, field and value of all that changed after a version.
    pub fn since(&self, version: u64) -> Vec<[i64; 3]> {
        let values = self.values();
        let new = values.iter().filter(|(_, (_, changed))| *changed > version);
        new.map(|((castle, field), (value, _))| [*castle, *field, *value]).collect()
    }
}
