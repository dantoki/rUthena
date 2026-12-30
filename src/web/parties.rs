//! Parties that look for members, the client's "Adventurer Agency". An entry
//! lasts as long as the one who made it is logged in, so it is not saved.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, ensure};
use rusthena_common::Shared;
use serde_json::{Value as Json, json};

use super::Form;

const MOST_LETTERS: usize = 255;
/// Quest, field, dungeon and so on; 0 is any of them.
const PURPOSES: u16 = 7;
/// The client gets no more than this at once.
const MOST_SHOWN: usize = 200;

#[derive(Clone)]
struct Entry {
    account: u32,
    /// Counts up, to show the newest first.
    order: u64,
    character: u32,
    name: String,
    purpose: u16,
    /// Assist, dealer, healer, tanker.
    wanted: [bool; 4],
    levels: (u16, u16),
    memo: String,
}

const ROLES: [&str; 4] = ["Assist", "Dealer", "Healer", "Tanker"];

impl Entry {
    fn read(form: &Form, account: u32) -> anyhow::Result<Self> {
        let memo = if form.0.contains_key("Memo") { form.text("Memo")?.to_owned() } else { String::new() };
        let purpose = if form.0.contains_key("Type") { form.number("Type")? } else { 0 };
        ensure!(memo.len() <= MOST_LETTERS && purpose < PURPOSES, "this is no usable entry");
        Ok(Self {
            account,
            order: 0,
            character: 0,
            name: String::new(),
            purpose,
            wanted: ROLES.map(|role| form.flag(role)),
            levels: (form.number("MinLV")?, form.number("MaxLV")?),
            memo,
        })
    }

    fn show(&self, world: &str) -> Json {
        let mut shown = json!({
            "AID": self.account, "GID": self.character, "CharName": self.name, "WorldName": world,
            "MinLV": self.levels.0, "MaxLV": self.levels.1, "Memo": self.memo, "Type": self.purpose,
        });
        for (role, wanted) in ROLES.into_iter().zip(self.wanted) {
            shown[role] = u8::from(wanted).into();
        }
        shown
    }

    fn fits(&self, search: &Self) -> bool {
        let roles = || self.wanted.iter().zip(&search.wanted);
        self.levels == search.levels
            && (search.purpose == 0 || self.purpose == search.purpose)
            && (search.wanted == [false; 4] || roles().any(|(has, wants)| *has && *wants))
            && self.memo.contains(&search.memo)
    }
}

#[derive(Default)]
pub struct Parties(Mutex<HashMap<u32, Entry>>);

impl Parties {
    /// `None` if there is no such task.
    pub async fn answer(&self, shared: &Shared, task: &str, account: u32, form: &Form) -> anyhow::Result<Option<Json>> {
        // It comes back with every entry of the list.
        const MOST_NAME: usize = 64;
        let world = form.text("WorldName")?;
        ensure!(world.len() <= MOST_NAME, "this is no name of a world");
        if task == "add" {
            let mut entry = Entry::read(form, account)?;
            entry.character = form.number("GID")?;
            // The name is ours, not what the client says.
            let characters = shared.db.characters(account).await?;
            let own = characters.iter().map(|c| &c.character).find(|c| c.id == entry.character);
            let own = own.context("this is not a character of the account")?;
            ensure!(shared.db.leads_party(own.id).await?, "only for the leader of a party");
            entry.name = String::from_utf8_lossy(&own.name).into_owned();
            let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            entry.order = all.values().map(|e| e.order + 1).max().unwrap_or(0);
            all.insert(account, entry);
            return Ok(Some(json!({ "Type": 1 })));
        }
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|account, _| shared.sessions.may_ask(*account, None));
        let list = |fits: &dyn Fn(&Entry) -> bool| {
            let mut found: Vec<_> = all.values().filter(|e| fits(e)).collect();
            found.sort_by_key(|e| std::cmp::Reverse(e.order));
            let found: Vec<_> = found.into_iter().take(MOST_SHOWN).map(|e| e.show(world)).collect();
            json!({ "Type": 1, "totalPage": found.len(), "data": found })
        };
        Ok(Some(match task {
            "del" => {
                all.remove(&account);
                json!({ "Type": 1 })
            }
            "get" => match all.get(&account) {
                Some(entry) => json!({ "Type": 1, "data": entry.show(world) }),
                None => json!({ "Type": 1 }),
            },
            "info" => match all.get(&form.number("QueryAID")?) {
                Some(entry) => json!({ "Type": 1, "data": [entry.show(world)] }),
                None => json!({ "Type": 1 }),
            },
            "list" => list(&|_| true),
            "search" => {
                let search = Entry::read(form, account)?;
                list(&|entry| entry.fits(&search))
            }
            _ => return Ok(None),
        }))
    }
}
