//! What is on sale in the cash shop: for some hours, and only so many of each.
//! All maps sell from the same, and buyers take their share before they pay.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value as Json, json};

use crate::worker::Record;

const KIND: &str = "sale";

#[derive(Clone, Copy)]
pub(crate) struct Sale {
    pub start: i64,
    pub end: i64,
    pub amount: i64,
    /// How many buyers have taken some and not yet paid.
    buyers: u32,
}

/// By item.
#[derive(Default)]
pub(crate) struct Sales {
    all: Mutex<BTreeMap<u32, Sale>>,
    version: AtomicU64,
    /// When the next one starts or ends, 0 if there is none.
    next: AtomicI64,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64)
}

fn record(item: u32, sale: Option<&Sale>) -> Record {
    let data = sale.map(|s| json!({ "start": s.start, "end": s.end, "amount": s.amount }).to_string().into());
    Record { kind: KIND.into(), id: item, data }
}

impl Sales {
    pub fn of(records: &[Record]) -> Self {
        let read = |record: &Record| {
            let data: Json = serde_json::from_str(record.data.as_deref()?).ok()?;
            let number = |name: &str| data.get(name).and_then(Json::as_i64);
            let sale = Sale { start: number("start")?, end: number("end")?, amount: number("amount")?, buyers: 0 };
            (sale.amount > 0).then_some((record.id, sale))
        };
        let sales = Self {
            all: Mutex::new(records.iter().filter(|r| r.kind == KIND).filter_map(read).collect()),
            ..Self::default()
        };
        sales.changed(&sales.all(), now());
        sales
    }

    fn all(&self) -> MutexGuard<'_, BTreeMap<u32, Sale>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changed(&self, all: &BTreeMap<u32, Sale>, now: i64) {
        let times = all.values().map(|s| if s.start > now { s.start } else { s.end });
        self.next.store(times.min().unwrap_or(0), Ordering::Relaxed);
        self.version.fetch_add(1, Ordering::Release);
    }

    /// Whoever looks first after a sale ended removes it.
    pub fn version(&self, save: impl FnMut(Record)) -> u64 {
        let next = self.next.load(Ordering::Relaxed);
        if next != 0 && now() >= next {
            self.turn(now(), save);
        }
        self.version.load(Ordering::Acquire)
    }

    fn turn(&self, now: i64, mut save: impl FnMut(Record)) {
        let mut all = self.all();
        all.retain(|item, sale| {
            let stays = sale.end > now;
            if !stays {
                save(record(*item, None));
            }
            stays
        });
        self.changed(&all, now);
    }

    pub fn get(&self, item: u32) -> Option<Sale> {
        self.all().get(&item).copied()
    }

    /// What can be bought now.
    pub fn running(&self) -> Vec<u32> {
        let now = now();
        let runs = |s: &Sale| s.start <= now && now < s.end && s.amount > 0;
        self.all().iter().filter(|(_, s)| runs(s)).map(|(item, _)| *item).collect()
    }

    /// False if the item is on sale already. Records are saved while nobody
    /// else can change the same, so that the last one is the right one.
    pub fn add(&self, item: u32, [start, end, amount]: [i64; 3], mut save: impl FnMut(Record)) -> bool {
        let mut all = self.all();
        if all.contains_key(&item) {
            return false;
        }
        let sale = Sale { start, end, amount, buyers: 0 };
        save(record(item, Some(&sale)));
        all.insert(item, sale);
        self.changed(&all, now());
        true
    }

    pub fn remove(&self, item: u32, mut save: impl FnMut(Record)) -> bool {
        let mut all = self.all();
        if all.remove(&item).is_none() {
            return false;
        }
        save(record(item, None));
        self.changed(&all, now());
        true
    }

    /// Takes this many for a buyer, who tells with `settle` what was left.
    pub fn take(&self, item: u32, amount: i64, mut save: impl FnMut(Record)) -> bool {
        let (mut all, now) = (self.all(), now());
        let Some(sale) = all.get_mut(&item) else { return false };
        if amount <= 0 || amount > sale.amount || sale.start > now || sale.end <= now {
            return false;
        }
        sale.amount -= amount;
        sale.buyers += 1;
        save(record(item, Some(sale)));
        self.changed(&all, now);
        true
    }

    pub fn settle(&self, item: u32, left: i64, mut save: impl FnMut(Record)) {
        let mut all = self.all();
        let Some(sale) = all.get_mut(&item).filter(|s| s.buyers > 0) else { return };
        sale.amount += left.max(0);
        sale.buyers -= 1;
        if sale.amount == 0 && sale.buyers == 0 {
            all.remove(&item);
            save(record(item, None));
        } else if left > 0 {
            save(record(item, Some(sale)));
        }
        self.changed(&all, now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_buyers_never_get_more_than_there_is() {
        let sales = Sales::default();
        assert!(sales.add(501, [now() - 1, now() + 1000, 1000], drop));
        assert!(!sales.add(501, [now(), now() + 1000, 5], drop));
        let bought = AtomicI64::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for round in 0..500 {
                        if sales.take(501, 3, drop) {
                            // Some of them cannot carry it all.
                            let left = round % 3;
                            sales.settle(501, left, drop);
                            bought.fetch_add(3 - left, Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        let left = sales.get(501).map_or(0, |s| s.amount);
        assert_eq!(bought.into_inner() + left, 1000);
        assert!(left < 3);
    }

    #[test]
    fn sales_start_and_end_by_the_clock() {
        let sales = Sales::default();
        sales.add(501, [now() + 1000, now() + 2000, 5], drop);
        assert!(sales.running().is_empty() && !sales.take(501, 1, drop));
        sales.add(502, [now() - 2000, now() - 1000, 5], drop);
        assert!(sales.running().is_empty() && !sales.take(502, 1, drop));
        let mut gone = Vec::new();
        let version = sales.version(|r| gone.push(r));
        assert_eq!((gone.len(), gone[0].id, gone[0].data.is_none()), (1, 502, true));
        assert_eq!(sales.version(|_| panic!("again")), version);
        assert!(!sales.remove(502, drop) && sales.remove(501, drop));
    }
}
