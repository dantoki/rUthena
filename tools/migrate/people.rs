//! Accounts and characters, with all that belongs to only one of them.

use std::collections::{HashMap, HashSet};

use rusthena_map::pc::{MAX_STACK, MAX_ZENY, MOST_SLOTS, SLOTS};
use rusthena_map::{Quest, QuestState, Saved, Skill, Stack};
use rusthena_protocol::Pos;
use rusthena_protocol::server::Character;
use rusthena_script::{Scope, Value, VarRef, Vars};
use serde_json::{Map as Fields, Value as Json, json};

use super::source::{Row, Source, client_bytes};
use super::{Known, Report};

/// As many as rAthena's rules have room for.
const STORAGE_SLOTS: usize = 600;
const CART_SLOTS: usize = 100;
const HOTKEYS: usize = 76;
const FRIENDS: usize = 40;
const MEMO_POINTS: usize = 3;
/// Names of accounts and characters are at most this long.
pub const NAME: usize = 23;

pub struct Account {
    pub id: u32,
    pub name: String,
    pub password: Vec<u8>,
    pub pin: Vec<u8>,
    pub password_hash: String,
    pub pin_hash: Option<String>,
    pub male: bool,
    pub blocked: bool,
    pub banned_until: u64,
    pub group: u32,
    pub email: String,
    pub birth_date: String,
    /// Unix time; zero for never.
    pub last_login: u64,
    pub storage: Vec<Option<Stack>>,
    pub vars: Vars,
}

pub struct Hero {
    pub saved: Saved,
    /// When it may be deleted; zero if nobody asked for it.
    pub deletes: u32,
    /// Unix time until which it may not play.
    pub banned_until: u64,
    pub last_login: i64,
    friends: Vec<u32>,
    pub fields: Fields<String, Json>,
    bonuses: Json,
}

impl Hero {
    pub fn id(&self) -> u32 {
        self.saved.character.id
    }

    pub fn name(&self) -> String {
        String::from_utf8_lossy(&self.saved.character.name).into_owned()
    }

    /// Puts together what only the rules know of a character.
    pub fn finish(&mut self, names: &HashMap<u32, (u32, String)>) {
        let friends = self.friends.iter().filter_map(|id| Some((id, names.get(id)?))).take(FRIENDS);
        let friends = friends
            .map(|(id, (account, name))| json!({ "char_id": id, "account_id": account, "name": rule_name(name) }));
        self.fields.insert("friends".into(), friends.collect());
        let fields = std::mem::take(&mut self.fields);
        self.saved.status = json!({ "character": fields, "bonuses": { "list": self.bonuses.take() } });
    }
}

/// The rules have one letter for each byte that clients get.
pub fn rule_name(name: &str) -> String {
    name.bytes().map(char::from).collect()
}

/// Copies numbers that are not zero: ours, then rAthena's column.
pub fn numbers(row: &Row, names: &[(&str, &str)]) -> Fields<String, Json> {
    let all = names.iter().map(|(field, column)| ((*field).to_owned(), row.small(column)));
    all.filter(|(_, value)| *value != 0).map(|(field, value)| (field, value.into())).collect()
}

pub async fn accounts(source: &mut Source, now: u64, report: &mut Report) -> anyhow::Result<Vec<Account>> {
    // rAthena gives out 2,000,000 to 100,000,000; NPCs have the numbers after these.
    const IDS: std::ops::Range<u32> = 1..100_000_000;
    let more = ", COALESCE(DATE_FORMAT(birthdate, '%y%m%d'), '') AS birth, \
                CAST(UNIX_TIMESTAMP(lastlogin) AS SIGNED) AS last_login";
    let mut all = Vec::new();
    for row in source.all("login", more, "ORDER BY account_id").await? {
        let (id, name) = (row.id("account_id"), row.text("userid"));
        if row.text("sex") == "S" {
            continue;
        }
        if !IDS.contains(&id) {
            report.lost("accounts with a number that cannot be used, and their characters", format!("{name} ({id})"));
            continue;
        }
        let name = valid_name(name, &format!("account_{id}"), "accounts", report);
        if row.number("vip_time") > now as i64 {
            report.lost("accounts whose VIP time is not over", &name);
        }
        let expires = row.number("expiration_time");
        if expires > now as i64 {
            report.lost("accounts with an end date, which now stay", &name);
        } else if expires > 0 {
            report.note("accounts past their end date, now blocked", &name);
        }
        let password = client_bytes(&row.text("user_pass"));
        if password.is_empty() {
            report.lost("accounts without a password, nobody can log in until they get one", &name);
        }
        let pin = row.text("pincode");
        let good_pin = pin.len() == 4 && pin.bytes().all(|b| b.is_ascii_digit());
        if !good_pin && !pin.is_empty() && pin != "0" {
            report.lost("PINs that are not four digits; the player chooses a new one", &name);
        }
        let birth = row.text("birth");
        all.push(Account {
            id,
            name,
            password,
            pin: if good_pin { pin.into_bytes() } else { Vec::new() },
            password_hash: String::new(),
            pin_hash: None,
            male: row.text("sex") != "F",
            blocked: row.number("state") != 0 || (expires > 0 && expires <= now as i64),
            banned_until: row.number("unban_time").max(0) as u64,
            group: row.number("group_id").max(0) as u32,
            email: row.text("email").chars().take(39).collect(),
            birth_date: if birth.len() == 6 { birth } else { "000000".into() },
            last_login: row.number("last_login").max(0) as u64,
            storage: Vec::new(),
            vars: Vars::default(),
        });
    }
    Ok(all)
}

/// Names that do not fit are cut, and missing ones made up.
fn valid_name(name: String, other: &str, whose: &'static str, report: &mut Report) -> String {
    if name.trim().is_empty() {
        report.note(format!("{whose} without a name got one"), other);
        return other.to_owned();
    }
    if !name.is_ascii() {
        report.lost(
            format!("{whose} with letters other than A to Z in the name; the client may show or send them wrongly"),
            &name,
        );
    }
    if name.chars().count() <= NAME {
        return name;
    }
    let short: String = name.chars().take(NAME).collect();
    report.note(format!("{whose} whose name was too long"), format!("{name} is now {short}"));
    short
}

pub async fn heroes(
    source: &mut Source,
    accounts: &mut [Account],
    known: &Known,
    report: &mut Report,
) -> anyhow::Result<Vec<Hero>> {
    let owners: HashMap<u32, usize> = accounts.iter().enumerate().map(|(at, a)| (a.id, at)).collect();
    let mut storages = source.converted("storage", "account_id", stack).await?;
    for account in &mut *accounts {
        let items = storages.remove(&account.id).unwrap_or_default();
        account.storage = checked(items, known, false, &account.name, report);
    }
    report.count("items in storages", accounts.iter().map(|a| a.storage.len()).sum());
    orphans("items in storages", &storages, report);

    let mut heroes: Vec<Hero> = Vec::new();
    let mut slots: HashSet<(u32, u8)> = HashSet::new();
    let mut without_slot = Vec::new();
    let more = ", CAST(UNIX_TIMESTAMP(last_login) AS SIGNED) AS last_login_time";
    for row in source.all("char", more, "ORDER BY char_id").await? {
        let account = row.id("account_id");
        let Some(owner) = owners.get(&account) else {
            report.lost("characters without an account", format!("{} ({})", row.text("name"), row.id("char_id")));
            continue;
        };
        if row.id("char_id") == 0 {
            report.lost("characters without a number", row.text("name"));
            continue;
        }
        let mut hero = hero(&row, accounts[*owner].male, known, report);
        match u8::try_from(row.number("char_num")).ok().filter(|slot| slots.insert((account, *slot))) {
            Some(slot) => hero.saved.character.slot = slot,
            None => without_slot.push(heroes.len()),
        }
        heroes.push(hero);
    }
    for at in without_slot {
        let (name, c) = (heroes[at].name(), &mut heroes[at].saved.character);
        let Some(slot) = (0..=u8::MAX).find(|slot| !slots.contains(&(c.account_id, *slot))) else {
            anyhow::bail!("account {} has more than 256 characters", c.account_id);
        };
        slots.insert((c.account_id, slot));
        c.slot = slot;
        report.note("characters whose place was taken or not valid", format!("{name} is now in place {}", slot + 1));
    }
    for hero in &heroes {
        if hero.saved.character.slot >= known.slots {
            let place = u32::from(hero.saved.character.slot) + 1;
            report.lost(
                "characters that cannot be chosen, as `character_slots` in the config is too low",
                format!("{} (place {place})", hero.name()),
            );
        }
    }
    items(source, accounts, &owners, &mut heroes, known, report).await?;
    details(source, &mut heroes, report).await?;
    variables(source, accounts, &mut heroes, report).await?;
    Ok(heroes)
}

fn hero(row: &Row, male: bool, known: &Known, report: &mut Report) -> Hero {
    let id = row.id("char_id");
    let name = valid_name(row.text("name"), &format!("Hero {id}"), "characters", report);
    let mut within = |column: &str, most: u32| {
        let value = row.number(column);
        let kept = value.clamp(0, most.into());
        if kept != value {
            report.note("values out of range", format!("{name}: `{column}` was {value} and is now {kept}"));
        }
        kept as u32
    };
    const SMALL: u32 = u16::MAX as u32;
    const NUMBER: u32 = i32::MAX as u32;
    let stats = ["str", "agi", "vit", "int", "dex", "luk"].map(|stat| within(stat, u8::MAX.into()) as u8);
    let mut character = Character {
        id,
        account_id: row.id("account_id"),
        name: name.clone().into_bytes(),
        job: within("class", SMALL) as u16,
        male: match row.text("sex").as_str() {
            "M" => true,
            "F" => false,
            // Older versions only ask the account.
            _ => male,
        },
        base_level: within("base_level", SMALL).max(1) as u16,
        job_level: within("job_level", SMALL).max(1) as u16,
        base_exp: row.number("base_exp").max(0) as u64,
        job_exp: row.number("job_exp").max(0) as u64,
        zeny: within("zeny", MAX_ZENY),
        hp: within("hp", NUMBER),
        max_hp: within("max_hp", NUMBER),
        sp: within("sp", NUMBER),
        max_sp: within("max_sp", NUMBER),
        status_points: within("status_point", SMALL) as u16,
        skill_points: within("skill_point", SMALL) as u16,
        stats,
        hair_style: within("hair", SMALL) as u16,
        hair_color: within("hair_color", SMALL) as u16,
        clothes_color: within("clothes_color", SMALL) as u16,
        party: row.id("party_id"),
        guild: row.id("guild_id"),
        effect_state: row.number("option") as u32,
        ..Character::default()
    };
    if !known.data.jobs.exists(character.job) {
        report.lost("characters with an unknown job, now Novices", format!("{name} (job {})", character.job));
        character.job = 0;
    }
    let mut map = |column: &str| {
        let map: String = row.text(column).trim_end_matches(".gat").to_owned();
        if known.maps.contains(&map) {
            return map;
        }
        if !map.is_empty() {
            report.note("characters on an unknown map; they begin at the start map", format!("{name} ({map})"));
        }
        // Whoever has no valid map is sent to the start when entering.
        String::new()
    };
    let (place, home_map) = (map("last_map"), map("save_map"));
    character.map = place;
    let pos = |x: &str, y: &str| Pos::new(row.small(x).clamp(0, 9999) as u16, row.small(y).clamp(0, 9999) as u16);

    let mut fields = numbers(
        row,
        &[
            ("partner_id", "partner_id"),
            ("father", "father"),
            ("mother", "mother"),
            ("child", "child"),
            ("trait_point", "trait_point"),
            ("ap", "ap"),
            ("max_ap", "max_ap"),
            ("manner", "manner"),
            ("karma", "karma"),
            ("pet_id", "pet_id"),
            ("hom_id", "homun_id"),
            ("ele_id", "elemental_id"),
            ("fame", "fame"),
            ("robe", "robe"),
            ("body_direction", "body_direction"),
            ("pow", "pow"),
            ("sta", "sta"),
            ("wis", "wis"),
            ("spl", "spl"),
            ("con", "con"),
            ("crt", "crt"),
            ("show_equip", "show_equip"),
            ("disable_call", "disable_call"),
            ("disable_partyinvite", "disable_partyinvite"),
            ("disable_showcostumes", "disable_showcostumes"),
            ("rename", "rename"),
            ("character_moves", "moves"),
            ("font", "font"),
            ("uniqueitem_counter", "uniqueitem_counter"),
            ("hotkey_rowshift", "hotkey_rowshift"),
            ("hotkey_rowshift2", "hotkey_rowshift2"),
            ("title_id", "title_id"),
        ],
    );
    // Other clothes, which are a job of their own.
    let body = row.id("body") as u16;
    fields.insert("body".into(), if known.data.jobs.exists(body) { body } else { character.job }.into());
    fields
        .insert("inventory_slots".into(), row.number("inventory_slots").clamp(SLOTS as i64, MOST_SLOTS as i64).into());
    match row.number("clan_id") {
        0 => {}
        clan @ 1..=4 => drop(fields.insert("clan_id".into(), clan.into())),
        clan => report.lost("characters in a clan of your own, now in none", format!("{name} (clan {clan})")),
    }
    let saved =
        Saved { character, pos: pos("last_x", "last_y"), home_map, home: pos("save_x", "save_y"), ..Saved::default() };
    Hero {
        saved,
        deletes: row.id("delete_date"),
        banned_until: u64::try_from(row.number("unban_time")).unwrap_or(0),
        last_login: row.number("last_login_time"),
        friends: Vec::new(),
        fields,
        bonuses: Json::Null,
    }
}

/// Tells how many entries belong to nobody any more.
pub fn orphans<T>(what: &str, left: &HashMap<u32, Vec<T>>, report: &mut Report) {
    let count: usize = left.values().map(Vec::len).sum();
    if count > 0 {
        report.lost("left over from owners who are gone", format!("{count} {what}"));
    }
}

pub fn stack(row: &Row) -> Stack {
    let option = |i: usize| {
        let number = |what: &str| row.number(&format!("option_{what}{i}"));
        (number("id") as i16, number("val") as i16, number("parm") as u8)
    };
    Stack {
        item: row.id("nameid"),
        // More than fits is noted by `checked`.
        amount: row.number("amount").clamp(0, u16::MAX.into()) as u16,
        worn: row.id("equip"),
        identified: row.number("identify") != 0,
        damaged: row.number("attribute") != 0,
        refine: row.number("refine").clamp(0, u8::MAX.into()) as u8,
        cards: ["card0", "card1", "card2", "card3"].map(|card| row.id(card)),
        grade: row.number("enchantgrade").clamp(0, u8::MAX.into()) as u8,
        options: std::array::from_fn(option),
        bound: row.number("bound").clamp(0, u8::MAX.into()) as u8,
        expires: row.id("expire_time"),
        unique: row.number("unique_id") as u64,
    }
}

/// Notes what is odd about items. Unknown ones stay, but nobody wears them.
pub fn checked(
    items: Vec<Stack>,
    known: &Known,
    can_wear: bool,
    owner: &str,
    report: &mut Report,
) -> Vec<Option<Stack>> {
    let mut kept = Vec::with_capacity(items.len());
    for mut item in items {
        if item.item == 0 || item.amount == 0 {
            continue;
        }
        let there = known.data.items.get(item.item).is_some();
        if !there {
            report.note("unknown items; they are kept, but do nothing", format!("{} of {owner}", item.item));
        }
        if !there || !can_wear {
            item.worn = 0;
        }
        if item.amount > MAX_STACK {
            report.lost("items above the most of one kind", format!("{} of {owner}, had {}", item.item, item.amount));
            item.amount = MAX_STACK;
        }
        kept.push(Some(item));
    }
    kept
}

async fn items(
    source: &mut Source,
    accounts: &mut [Account],
    owners: &HashMap<u32, usize>,
    heroes: &mut [Hero],
    known: &Known,
    report: &mut Report,
) -> anyhow::Result<()> {
    for (table, what, count) in
        [("inventory", "items in inventories", SLOTS), ("cart_inventory", "items in carts", CART_SLOTS)]
    {
        let mut all = source.converted(table, "char_id", stack).await?;
        let mut taken = 0;
        for hero in &mut *heroes {
            let name = hero.name();
            let list = all.remove(&hero.id()).unwrap_or_default();
            let mut list = checked(list, known, table == "inventory", &name, report);
            taken += list.len();
            let bought = hero.fields.get("inventory_slots").and_then(Json::as_u64);
            let count = if table == "inventory" { bought.map_or(count, |places| places as usize) } else { count };
            if list.len() > count {
                // What is worn stays.
                list.sort_by_key(|item| item.as_ref().is_none_or(|item| item.worn == 0));
                let rest = list.split_off(count);
                report.note(
                    "moved to the storage, as there is no room for that many",
                    format!("{} {what} of {name}", rest.len()),
                );
                accounts[owners[&hero.saved.character.account_id]].storage.extend(rest);
            }
            if table == "inventory" { hero.saved.inventory = list } else { hero.saved.cart = list }
        }
        report.count(what, taken);
        orphans(what, &all, report);
    }
    for account in accounts {
        while account.storage.len() > STORAGE_SLOTS {
            let Some(Some(item)) = account.storage.pop() else { continue };
            report.lost(
                "items that fit into no storage",
                format!("{} x{} of account {}", item.item, item.amount, account.name),
            );
        }
    }
    Ok(())
}

/// Skills, quests, effects and all else with a table of its own.
async fn details(source: &mut Source, heroes: &mut [Hero], report: &mut Report) -> anyhow::Result<()> {
    let mut skills = source.grouped("skill", "char_id", "ORDER BY id").await?;
    let mut quests = source.grouped("quest", "char_id", "ORDER BY quest_id").await?;
    let mut effects = source.grouped("sc_data", "char_id", "ORDER BY type").await?;
    let mut cooldowns = source.grouped("skillcooldown", "char_id", "ORDER BY skill").await?;
    let mut bonuses = source.grouped("bonus_script", "char_id", "").await?;
    let mut hotkeys = source.grouped("hotkey", "char_id", "ORDER BY hotkey").await?;
    let mut memos = source.grouped("memo", "char_id", "ORDER BY memo_id").await?;
    let mut friends = source.grouped("friends", "char_id", "ORDER BY friend_id").await?;
    let mut mercenaries = source.grouped("mercenary_owner", "char_id", "").await?;
    let mut counts = [0; 4];
    for hero in heroes {
        let id = hero.id();
        let of = |rows: &mut HashMap<u32, Vec<Row>>| rows.remove(&id).unwrap_or_default();
        let saved = &mut hero.saved;
        saved.skills = of(&mut skills).iter().filter_map(skill).collect();
        saved.quests = of(&mut quests).iter().filter_map(quest).collect();
        let effect = |r: &Row| ["type", "tick", "val1", "val2", "val3", "val4"].map(|column| r.number(column));
        saved.effects = of(&mut effects).iter().map(effect).collect();
        let cooldown = |r: &Row| (r.id("skill") as u16, r.number("tick").max(0) as u64);
        saved.cooldowns = of(&mut cooldowns).iter().map(cooldown).collect();
        let bonus = |r: &Row| {
            json!({ "script_str": rule_text(&r.text("script")), "tick": r.number("tick"), "flag": r.number("flag"),
                    "type": r.number("type"), "icon": r.number("icon") })
        };
        hero.bonuses = of(&mut bonuses).iter().map(bonus).collect();
        let mut keys = vec![Json::Null; HOTKEYS];
        for row in of(&mut hotkeys) {
            if let Some(key) = keys.get_mut(row.id("hotkey") as usize) {
                *key = numbers(&row, &[("id", "itemskill_id"), ("lv", "skill_lvl"), ("type", "type")]).into();
            }
        }
        hero.fields.insert("hotkeys".into(), keys.into());
        let memo = |r: &Row| json!({ "map": r.text("map"), "x": r.small("x"), "y": r.small("y") });
        hero.fields.insert("memo_point".into(), of(&mut memos).iter().take(MEMO_POINTS).map(memo).collect());
        hero.friends = of(&mut friends).iter().map(|r| r.id("friend_id")).collect();
        if let Some(row) = of(&mut mercenaries).first() {
            let guilds = [
                ("mer_id", "merc_id"),
                ("arch_calls", "arch_calls"),
                ("arch_faith", "arch_faith"),
                ("spear_calls", "spear_calls"),
                ("spear_faith", "spear_faith"),
                ("sword_calls", "sword_calls"),
                ("sword_faith", "sword_faith"),
            ];
            hero.fields.extend(numbers(row, &guilds));
        }
        let taken = [saved.skills.len(), saved.quests.len(), saved.effects.len(), hero.friends.len()];
        counts.iter_mut().zip(taken).for_each(|(sum, count)| *sum += count);
    }
    for (what, count) in ["skills", "quests", "status effects", "friends"].into_iter().zip(counts) {
        report.count(what, count);
    }
    for (what, left) in [("skills", &skills), ("quests", &quests)] {
        orphans(what, left, report);
    }
    Ok(())
}

/// Text of the client for the rules, which have one letter for each byte.
pub fn rule_text(text: &str) -> String {
    client_bytes(text).into_iter().map(char::from).collect()
}

fn skill(row: &Row) -> Option<Skill> {
    let id = u16::try_from(row.number("id")).ok().filter(|id| *id != 0)?;
    let level = row.number("lv").clamp(0, u8::MAX.into()) as u8;
    let flag = row.number("flag").clamp(0, u8::MAX.into()) as u8;
    (level > 0).then_some(Skill { id, level, flag })
}

fn quest(row: &Row) -> Option<Quest> {
    let count = |column| row.number(column).clamp(0, u16::MAX.into()) as u16;
    Some(Quest {
        id: Some(row.id("quest_id")).filter(|id| *id != 0)?,
        state: match row.text("state").as_str() {
            "0" => QuestState::Inactive,
            "1" => QuestState::Active,
            _ => QuestState::Complete,
        },
        ends: row.id("time"),
        counts: ["count1", "count2", "count3"].map(count).into(),
    })
}

async fn variables(
    source: &mut Source,
    accounts: &mut [Account],
    heroes: &mut [Hero],
    report: &mut Report,
) -> anyhow::Result<()> {
    let mut count = 0;
    for (table, owner) in [
        ("char_reg_num", "char_id"),
        ("char_reg_str", "char_id"),
        ("acc_reg_num", "account_id"),
        ("acc_reg_str", "account_id"),
        ("global_acc_reg_num", "account_id"),
        ("global_acc_reg_str", "account_id"),
    ] {
        let mut all = source.grouped(table, owner, "").await?;
        let mut take = |id: u32, name: &str, scope: Scope, vars: &mut Vars, report: &mut Report| {
            for row in all.remove(&id).unwrap_or_default() {
                let key = row.text("key");
                let value =
                    if key.ends_with('$') { Value::text(row.text("value")) } else { Value::Int(row.number("value")) };
                count += usize::from(keep(vars, scope, &key, row.id("index"), value, name, report));
            }
        };
        if owner == "char_id" {
            for hero in &mut *heroes {
                take(hero.id(), &hero.name(), Scope::Character, &mut hero.saved.vars, report);
            }
        } else {
            for account in &mut *accounts {
                take(account.id, &account.name, Scope::Account, &mut account.vars, report);
            }
        }
        orphans("variables", &all, report);
    }
    report.count("variables of characters and accounts", count);
    Ok(())
}

/// Sets a variable, unless its name belongs somewhere else.
pub fn keep(
    vars: &mut Vars,
    scope: Scope,
    name: &str,
    index: u32,
    value: Value,
    owner: &str,
    report: &mut Report,
) -> bool {
    let var = VarRef::named(name, index, 0);
    if name.is_empty() || var.scope != scope {
        report.lost("variables whose name does not fit their place", format!("{name:?} of {owner}"));
        return false;
    }
    let before = vars.get(var);
    if before.is_true() && before != value {
        report.lost("variables that differ only in capital letters; one of them stays", format!("{name} of {owner}"));
        return false;
    }
    vars.set(var, value);
    true
}
