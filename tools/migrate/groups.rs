//! What belongs to no single character: parties, guilds, letters, pets and
//! more. These become records, which hold the structs of rAthena's rules.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusthena_map::{Record, Stack};
use rusthena_script::{Scope, Value, Vars};
use serde_json::{Value as Json, json};

use super::people::{Hero, checked, numbers, orphans, rule_name, rule_text, stack};
use super::source::{Row, Source};
use super::{Known, Report};

const PARTY: usize = 12;
const GUILD: i64 = 76;
const POSITIONS: usize = 20;
const GUILD_SKILLS: usize = 20;
const FIRST_GUILD_SKILL: i64 = 10_000;
const ALLIANCES: usize = 16;
const EXPULSIONS: usize = 32;
const GUILD_STORAGE: usize = 600;
const EMBLEM: usize = 2048;
const GUARDIANS: usize = 8;
const COOLDOWNS: usize = 20;
const HOMUNCULUS_SKILLS: std::ops::Range<i64> = 8001..8060;
const LETTER_ITEMS: usize = 5;
const FAMOUS: usize = 10;
/// What the table of auctions leaves out, as it is the same for each.
const OFFERED: &str = ", 1 AS amount, 1 AS identify, 0 AS equip, 0 AS expire_time, 0 AS bound, 0 AS favorite";

const SALE: &str = ", CAST(UNIX_TIMESTAMP(`start`) AS SIGNED) AS starts, CAST(UNIX_TIMESTAMP(`end`) AS SIGNED) AS ends";

pub struct Groups {
    pub parties: Vec<Row>,
    pub guilds: Vec<Row>,
    members: HashMap<u32, Vec<Row>>,
    positions: HashMap<u32, Vec<Row>>,
    skills: HashMap<u32, Vec<Row>>,
    alliances: HashMap<u32, Vec<Row>>,
    expulsions: HashMap<u32, Vec<Row>>,
    storages: HashMap<u32, Vec<Stack>>,
    castles: Vec<Row>,
    pets: Vec<Row>,
    homunculi: Vec<Row>,
    homunculus_skills: HashMap<u32, Vec<Row>>,
    homunculus_cooldowns: HashMap<u32, Vec<Row>>,
    mercenaries: Vec<Row>,
    mercenary_cooldowns: HashMap<u32, Vec<Row>>,
    elementals: Vec<Row>,
    achievements: HashMap<u32, Vec<Row>>,
    letters: Vec<Row>,
    attachments: HashMap<i64, Vec<Stack>>,
    auctions: Vec<Row>,
    /// What the cash shop has on sale.
    sales: Vec<Row>,
    /// The last number each kind of record used, in the order of the hub.
    last: [u64; 6],
}

impl Groups {
    pub async fn read(source: &mut Source) -> anyhow::Result<Self> {
        let changed = ", CAST(UNIX_TIMESTAMP(last_master_change) AS SIGNED) AS leader_changed";
        let done = ", CAST(UNIX_TIMESTAMP(completed) AS SIGNED) AS completed_time, \
                    CAST(UNIX_TIMESTAMP(rewarded) AS SIGNED) AS rewarded_time";
        let mut achievements: HashMap<u32, Vec<Row>> = HashMap::new();
        for row in source.all("achievement", done, "ORDER BY id").await? {
            achievements.entry(row.id("char_id")).or_default().push(row);
        }
        let mut attachments: HashMap<i64, Vec<Stack>> = HashMap::new();
        for row in source.all("mail_attachments", ", 0 AS equip, 0 AS expire_time", "ORDER BY id, `index`").await? {
            attachments.entry(row.number("id")).or_default().push(stack(&row));
        }
        Ok(Self {
            parties: source.all("party", "", "ORDER BY party_id").await?,
            guilds: source.all("guild", changed, "ORDER BY guild_id").await?,
            members: source.grouped("guild_member", "guild_id", "ORDER BY position, char_id").await?,
            positions: source.grouped("guild_position", "guild_id", "").await?,
            skills: source.grouped("guild_skill", "guild_id", "").await?,
            alliances: source.grouped("guild_alliance", "guild_id", "ORDER BY alliance_id").await?,
            expulsions: source.grouped("guild_expulsion", "guild_id", "ORDER BY name").await?,
            storages: source.converted("guild_storage", "guild_id", stack).await?,
            castles: source.all("guild_castle", "", "ORDER BY castle_id").await?,
            pets: source.all("pet", "", "ORDER BY pet_id").await?,
            homunculi: source.all("homunculus", "", "ORDER BY homun_id").await?,
            homunculus_skills: source.grouped("skill_homunculus", "homun_id", "").await?,
            homunculus_cooldowns: source.grouped("skillcooldown_homunculus", "homun_id", "").await?,
            mercenaries: source.all("mercenary", "", "ORDER BY mer_id").await?,
            mercenary_cooldowns: source.grouped("skillcooldown_mercenary", "mer_id", "").await?,
            elementals: source.all("elemental", "", "ORDER BY ele_id").await?,
            achievements,
            letters: source.all("mail", "", "ORDER BY id").await?,
            attachments,
            auctions: source.all("auction", OFFERED, "ORDER BY auction_id").await?,
            sales: source.all("sales", SALE, "WHERE `end` > NOW() AND amount > 0 ORDER BY nameid").await?,
            last: ["party", "guild", "pet", "homunculus", "mercenary", "elemental"].map(|table| source.last(table)),
        })
    }

    /// Makes the records, and lets characters forget groups and companions
    /// that are not there. Names of characters have to be final by now.
    pub fn records(mut self, heroes: &mut [Hero], known: &Known, report: &mut Report) -> Vec<Record> {
        let mut out = Vec::new();
        for (place, last) in (0u32..).zip(self.last).filter(|(_, last)| *last > 0) {
            // So that no old egg, for example, gets the pet of someone else.
            out.push(record("last", place, last.min(i32::MAX as u64).into()));
        }
        self.parties(heroes, &mut out, report);
        self.guilds(heroes, known, &mut out, report);
        self.companions(heroes, &mut out, report);
        let ids: HashSet<u32> = heroes.iter().map(Hero::id).collect();
        let mut count = 0;
        for id in ids.iter().copied() {
            let Some(rows) = self.achievements.remove(&id) else { continue };
            count += rows.len();
            let list: Vec<Json> = rows.iter().map(achievement).collect();
            out.push(record("achievements", id, json!({ "list": list })));
        }
        report.count("achievements", count);
        orphans("achievements", &self.achievements, report);
        self.letters(&ids, known, &mut out, report);
        self.auctions(&ids, known, &mut out, report);
        for row in &self.sales {
            let sale =
                json!({ "start": row.number("starts"), "end": row.number("ends"), "amount": row.small("amount") });
            out.push(record("sale", row.id("nameid"), sale));
        }
        report.count("sales of the cash shop", self.sales.len());
        out.push(record("fame", 1, json!({ "list": famous(heroes) })));
        out
    }

    fn parties(&mut self, heroes: &mut [Hero], out: &mut Vec<Record>, report: &mut Report) {
        let mut members: HashMap<u32, Vec<usize>> = HashMap::new();
        for (at, hero) in heroes.iter_mut().enumerate() {
            let party = std::mem::take(&mut hero.saved.character.party);
            members.entry(party).or_default().push(at);
        }
        let mut names = Names::default();
        let mut count = 0;
        for row in &self.parties {
            let (id, name) = (row.id("party_id"), row.text("name"));
            let mut list = members.remove(&id).unwrap_or_default();
            if id == 0 || list.is_empty() {
                report.lost("parties without members", format!("{name} ({id})"));
                continue;
            }
            names.add(&name, "parties", report);
            for at in list.split_off(list.len().min(PARTY)) {
                report.lost("members of a party that is too large", format!("{} of {name}", heroes[at].name()));
            }
            let leader = row.id("leader_char");
            let leader = list.iter().position(|at| heroes[*at].id() == leader).unwrap_or_else(|| {
                report.note("parties without a leader got one", format!("{name}: {}", heroes[list[0]].name()));
                0
            });
            let mut all = Vec::new();
            for (place, at) in list.into_iter().enumerate() {
                let c = &mut heroes[at].saved.character;
                c.party = id;
                all.push(json!({
                    "account_id": c.account_id, "char_id": c.id, "name": letters_of(&c.name), "class_": c.job,
                    "map": c.map, "lv": c.base_level, "leader": u8::from(place == leader),
                }));
            }
            let share = (u8::from(row.number("exp") != 0), row.number("item") & 3);
            let party = json!({
                "party_id": id, "name": cut(&name, 23), "exp": share.0, "item": share.1, "member": all,
            });
            out.push(record("party", id, party));
            count += 1;
        }
        report.count("parties", count);
    }

    fn guilds(&mut self, heroes: &mut [Hero], known: &Known, out: &mut Vec<Record>, report: &mut Report) {
        let places: HashMap<u32, usize> = heroes.iter().enumerate().map(|(at, h)| (h.id(), at)).collect();
        let wanted: Vec<u32> = heroes.iter_mut().map(|h| std::mem::take(&mut h.saved.character.guild)).collect();
        // Only guilds with members count, also for alliances and castles.
        let mut rosters: BTreeMap<u32, Vec<(usize, Row)>> = BTreeMap::new();
        for (id, rows) in std::mem::take(&mut self.members) {
            let place = |row: Row| Some((*places.get(&row.id("char_id"))?, row));
            let list: Vec<_> = rows.into_iter().filter_map(place).filter(|(at, _)| wanted[*at] == id).collect();
            if id != 0 && !list.is_empty() {
                rosters.insert(id, list);
            }
        }
        let guilds = std::mem::take(&mut self.guilds);
        let there: HashSet<u32> =
            guilds.iter().map(|g| g.id("guild_id")).filter(|id| rosters.contains_key(id)).collect();
        let mut names = Names::default();
        let mut stored = 0;
        for row in &guilds {
            let (id, name) = (row.id("guild_id"), row.text("name"));
            let Some(mut list) = rosters.remove(&id) else {
                report.lost("guilds without members", format!("{name} ({id})"));
                continue;
            };
            names.add(&name, "guilds", report);
            // The rules take the first member for the master.
            let master = row.id("char_id");
            list.sort_by_key(|(at, member)| (heroes[*at].id() != master, member.number("position")));
            if heroes[list[0].0].id() != master {
                report.note("guilds without a master got one", format!("{name}: {}", heroes[list[0].0].name()));
            }
            let most = row.number("max_member").clamp(16, GUILD);
            for (at, _) in list.split_off(list.len().min(most as usize)) {
                report.lost("members of a guild that is too large", format!("{} of {name}", heroes[at].name()));
            }
            let mut members = Vec::new();
            for (place, (at, member)) in list.iter().enumerate() {
                let hero = &mut heroes[*at];
                let c = &mut hero.saved.character;
                c.guild = id;
                let position = if place == 0 { 0 } else { member.number("position").clamp(0, POSITIONS as i64 - 1) };
                members.push(json!({
                    "account_id": c.account_id, "char_id": c.id, "name": letters_of(&c.name), "class_": c.job,
                    "lv": c.base_level, "hair": c.hair_style, "hair_color": c.hair_color, "gender": u8::from(c.male),
                    "exp": member.number("exp"), "position": position, "last_login": hero.last_login,
                }));
            }
            let mut guild = numbers(
                row,
                &[
                    ("guild_id", "guild_id"),
                    ("guild_lv", "guild_lv"),
                    ("average_lv", "average_lv"),
                    ("skill_point", "skill_point"),
                    ("emblem_id", "emblem_id"),
                    ("last_leader_change", "leader_changed"),
                ],
            );
            let master = letters_of(&heroes[list[0].0].saved.character.name);
            for (field, value) in [
                ("max_member", most.into()),
                ("exp", row.number("exp").into()),
                ("next_exp", row.number("next_exp").into()),
                ("name", cut(&name, 23).into()),
                ("master", master.into()),
                ("mes1", cut(&row.text("mes1"), 59).into()),
                ("mes2", cut(&row.text("mes2"), 119).into()),
                ("member", members.into()),
                ("position", self.ranks(id)),
                ("skill", self.guild_skills(id)),
                ("alliance", self.allies(id, &there)),
                ("expulsion", self.expelled(id)),
            ] {
                guild.insert(field.to_owned(), value);
            }
            let length = row.number("emblem_len");
            if length > 0 {
                match emblem(&row.text("emblem_data"), length) {
                    Some(emblem) => {
                        guild.insert("emblem_len".into(), length.into());
                        guild.insert("emblem_data".into(), emblem.into());
                    }
                    None => report.lost("damaged guild emblems", &name),
                }
            }
            out.push(record("guild", id, guild.into()));
            let mut items = checked(self.storages.remove(&id).unwrap_or_default(), known, false, &name, report);
            for item in items.split_off(items.len().min(GUILD_STORAGE)).iter().flatten() {
                report
                    .lost("items that fit into no guild storage", format!("{} x{} of {name}", item.item, item.amount));
            }
            if !items.is_empty() {
                stored += items.len();
                let list: Vec<Json> = items.iter().flatten().map(item).collect();
                let storage = json!({ "id": id, "amount": list.len(), "u": { "items_guild": list } });
                out.push(record("guild_storage", id, storage));
            }
        }
        for (hero, wanted) in heroes.iter().zip(wanted) {
            if wanted != 0 && hero.saved.character.guild == 0 {
                report.lost(
                    "characters whose guild does not know them, now in none",
                    format!("{} ({wanted})", hero.name()),
                );
            }
        }
        report.count("guilds", there.len());
        report.count("items in guild storages", stored);
        orphans("items in guild storages", &self.storages, report);
        for row in &self.castles {
            let mut castle = numbers(
                row,
                &[
                    ("castle_id", "castle_id"),
                    ("economy", "economy"),
                    ("defense", "defense"),
                    ("triggerE", "triggerE"),
                    ("triggerD", "triggerD"),
                    ("nextTime", "nextTime"),
                    ("payTime", "payTime"),
                    ("createTime", "createTime"),
                    ("visibleC", "visibleC"),
                ],
            );
            let owner = row.id("guild_id");
            if there.contains(&owner) {
                castle.insert("guild_id".into(), owner.into());
            } else if owner != 0 {
                report.lost("castles whose guild is gone", format!("castle {} of guild {owner}", row.id("castle_id")));
            }
            let guard = |n| json!({ "visible": u8::from(row.number(&format!("visibleG{n}")) != 0) });
            castle.insert("guardian".into(), (0..GUARDIANS).map(guard).collect());
            out.push(record("castle", row.id("castle_id"), castle.into()));
        }
        report.count("castles", self.castles.len());
    }

    fn ranks(&self, guild: u32) -> Json {
        let mut ranks = vec![Json::Null; POSITIONS];
        for row in self.positions.get(&guild).into_iter().flatten() {
            if let Some(rank) = ranks.get_mut(row.id("position") as usize) {
                let mut fields = numbers(row, &[("mode", "mode"), ("exp_mode", "exp_mode")]);
                fields.insert("name".into(), cut(&row.text("name"), 23).into());
                *rank = fields.into();
            }
        }
        ranks.into()
    }

    fn guild_skills(&self, guild: u32) -> Json {
        let mut skills: Vec<Json> = (0..GUILD_SKILLS as i64).map(|n| json!({ "id": FIRST_GUILD_SKILL + n })).collect();
        for row in self.skills.get(&guild).into_iter().flatten() {
            let place = usize::try_from(row.number("id") - FIRST_GUILD_SKILL).unwrap_or(usize::MAX);
            if let Some(skill) = skills.get_mut(place) {
                skill["lv"] = row.number("lv").into();
            }
        }
        skills.into()
    }

    fn allies(&self, guild: u32, there: &HashSet<u32>) -> Json {
        let rows = self.alliances.get(&guild).into_iter().flatten().filter(|r| there.contains(&r.id("alliance_id")));
        let ally = |r: &Row| {
            let mut fields = numbers(r, &[("opposition", "opposition"), ("guild_id", "alliance_id")]);
            fields.insert("name".into(), cut(&r.text("name"), 23).into());
            Json::from(fields)
        };
        rows.take(ALLIANCES).map(ally).collect()
    }

    fn expelled(&self, guild: u32) -> Json {
        let rows = self.expulsions.get(&guild).into_iter().flatten().take(EXPULSIONS);
        rows.map(|r| {
            json!({ "name": cut(&r.text("name"), 23), "mes": cut(&r.text("mes"), 39),
                    "account_id": r.id("account_id"), "char_id": r.id("char_id") })
        })
        .collect()
    }

    fn companions(&mut self, heroes: &mut [Hero], out: &mut Vec<Record>, report: &mut Report) {
        let ids: HashSet<u32> = heroes.iter().map(Hero::id).collect();
        // Which kind, whose, and its number.
        let mut there: HashSet<(&str, u32, u32)> = HashSet::new();
        for row in &self.pets {
            let id = row.id("pet_id");
            let mut pet = numbers(
                row,
                &[
                    ("pet_id", "pet_id"),
                    ("account_id", "account_id"),
                    ("char_id", "char_id"),
                    ("class_", "class"),
                    ("level", "level"),
                    ("egg_id", "egg_id"),
                    ("equip", "equip"),
                    ("rename_flag", "rename_flag"),
                    ("incubate", "incubate"),
                    ("autofeed", "autofeed"),
                ],
            );
            pet.insert("name".into(), cut(&row.text("name"), 23).into());
            pet.insert("intimate".into(), row.number("intimate").clamp(0, 1000).into());
            pet.insert("hungry".into(), row.number("hungry").clamp(0, 100).into());
            there.insert(("pet_id", row.id("char_id"), id));
            out.push(record("pet", id, pet.into()));
        }
        report.count("pets", self.pets.len());

        let mut gone = 0;
        let mut owned = |row: &Row| {
            let owned = ids.contains(&row.id("char_id"));
            gone += usize::from(!owned);
            owned
        };
        let mut count = 0;
        for row in self.homunculi.iter().filter(|row| owned(row)) {
            let id = row.id("homun_id");
            let mut fields = numbers(
                row,
                &[
                    ("hom_id", "homun_id"),
                    ("char_id", "char_id"),
                    ("class_", "class"),
                    ("prev_class", "prev_class"),
                    ("level", "level"),
                    ("str", "str"),
                    ("agi", "agi"),
                    ("vit", "vit"),
                    ("int_", "int"),
                    ("dex", "dex"),
                    ("luk", "luk"),
                    ("hp", "hp"),
                    ("max_hp", "max_hp"),
                    ("sp", "sp"),
                    ("max_sp", "max_sp"),
                    ("skillpts", "skill_point"),
                    ("rename_flag", "rename_flag"),
                    ("vaporize", "vaporize"),
                    ("autofeed", "autofeed"),
                ],
            );
            let mut skills = vec![Json::Null; HOMUNCULUS_SKILLS.count()];
            for row in self.homunculus_skills.get(&id).into_iter().flatten() {
                let skill = row.number("id");
                if HOMUNCULUS_SKILLS.contains(&skill) {
                    skills[(skill - HOMUNCULUS_SKILLS.start) as usize] =
                        json!({ "id": skill, "lv": row.number("lv").clamp(0, u8::MAX.into()) });
                }
            }
            for (field, value) in [
                ("name", cut(&row.text("name"), 23).into()),
                ("exp", row.number("exp").into()),
                ("intimacy", row.number("intimacy").clamp(0, 100_000).into()),
                ("hunger", row.number("hunger").clamp(0, 100).into()),
                ("hskill", skills.into()),
                ("scd", waiting(self.homunculus_cooldowns.get(&id))),
            ] {
                fields.insert(field.into(), value);
            }
            there.insert(("hom_id", row.id("char_id"), id));
            out.push(record("homunculus", id, fields.into()));
            count += 1;
        }
        report.count("homunculi", count);

        count = 0;
        for row in self.mercenaries.iter().filter(|row| owned(row)) {
            let id = row.id("mer_id");
            let names = [
                ("mercenary_id", "mer_id"),
                ("char_id", "char_id"),
                ("class_", "class"),
                ("hp", "hp"),
                ("sp", "sp"),
                ("kill_count", "kill_counter"),
            ];
            let mut fields = numbers(row, &names);
            fields.insert("life_time".into(), row.number("life_time").into());
            fields.insert("scd".into(), waiting(self.mercenary_cooldowns.get(&id)));
            there.insert(("mer_id", row.id("char_id"), id));
            out.push(record("mercenary", id, fields.into()));
            count += 1;
        }
        report.count("mercenaries", count);

        count = 0;
        for row in self.elementals.iter().filter(|row| owned(row)) {
            let id = row.id("ele_id");
            let mut fields = numbers(
                row,
                &[
                    ("elemental_id", "ele_id"),
                    ("char_id", "char_id"),
                    ("class_", "class"),
                    ("mode", "mode"),
                    ("hp", "hp"),
                    ("sp", "sp"),
                    ("max_hp", "max_hp"),
                    ("max_sp", "max_sp"),
                    ("atk", "atk1"),
                    ("atk2", "atk2"),
                    ("matk", "matk"),
                    ("amotion", "aspd"),
                    ("def", "def"),
                    ("mdef", "mdef"),
                    ("flee", "flee"),
                    ("hit", "hit"),
                ],
            );
            fields.insert("life_time".into(), row.number("life_time").into());
            there.insert(("ele_id", row.id("char_id"), id));
            out.push(record("elemental", id, fields.into()));
            count += 1;
        }
        report.count("elementals", count);
        if gone > 0 {
            report.lost("left over from owners who are gone", format!("{gone} homunculi, mercenaries and elementals"));
        }
        for hero in heroes {
            for field in ["pet_id", "hom_id", "mer_id", "ele_id"] {
                let id = hero.fields.get(field).and_then(Json::as_u64).and_then(|id| u32::try_from(id).ok());
                if !id.is_some_and(|id| there.contains(&(field, hero.id(), id))) {
                    hero.fields.remove(field);
                }
            }
        }
    }

    fn letters(&mut self, ids: &HashSet<u32>, known: &Known, out: &mut Vec<Record>, report: &mut Report) {
        // rAthena's letters can have numbers beyond 32 bits, so they get new ones.
        let mut number = 0;
        let mut boxes: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for row in &self.letters {
            let mut items = self.attachments.remove(&row.number("id")).unwrap_or_default();
            // Deleted by its reader.
            if row.number("status") >= 3 {
                continue;
            }
            let (to, from, zeny) = (row.id("dest_id"), row.text("send_name"), row.small("zeny").max(0));
            let what = format!("from {from} to {}, {zeny} zeny, {} items", row.text("dest_name"), items.len());
            if !ids.contains(&to) {
                report.lost("letters to characters who are gone", what);
                continue;
            }
            if items.len() > LETTER_ITEMS {
                report.lost("letters with too many items; the first five stay", &what);
                items.truncate(LETTER_ITEMS);
            }
            number += 1;
            let items = checked(items, known, false, &format!("a letter to {}", row.text("dest_name")), report);
            let items: Vec<Json> = items.iter().flatten().map(item).collect();
            let letter = json!({
                "id": number, "send_id": row.id("send_id"), "send_name": cut(&from, 23), "dest_id": to,
                "dest_name": cut(&row.text("dest_name"), 23), "title": cut(&row.text("title"), 39),
                "body": cut(&row.text("message"), 499), "type": row.number("type").clamp(0, 2),
                "status": row.number("status").max(0), "timestamp": row.number("time"), "zeny": zeny, "item": items,
            });
            out.push(record("mail", number, letter));
            boxes.entry(to).or_default().push(number);
        }
        report.count("letters", number as usize);
        out.extend(boxes.into_iter().map(|(id, letters)| record("mailbox", id, json!({ "ids": letters }))));
    }
}

impl Groups {
    fn auctions(&self, ids: &HashSet<u32>, known: &Known, out: &mut Vec<Record>, report: &mut Report) {
        let mut number = 0;
        for row in &self.auctions {
            let (seller, name) = (row.id("seller_id"), row.text("seller_name"));
            let mut buyer = row.id("buyer_id");
            if buyer != 0 && !ids.contains(&buyer) {
                let bid = format!("{} zeny of {}", row.small("price"), row.text("buyer_name"));
                report.lost("bids of characters who are gone", bid);
                buyer = 0;
            }
            if !ids.contains(&seller) && buyer == 0 {
                report.lost("auctions of characters who are gone", name);
                continue;
            }
            let items = checked(vec![stack(row)], known, false, &format!("an auction of {name}"), report);
            let Some(offered) = items.iter().flatten().next() else { continue };
            number += 1;
            let buyer_name = if buyer == 0 { String::new() } else { cut(&row.text("buyer_name"), 23) };
            let auction = json!({
                "auction_id": number, "seller_id": seller, "seller_name": cut(&name, 23), "buyer_id": buyer,
                "buyer_name": buyer_name, "item": item(offered), "item_name": cut(&row.text("item_name"), 49),
                "type": row.small("type"), "hours": row.small("hours").max(0), "price": row.small("price"),
                "buynow": row.small("buynow"), "timestamp": row.number("timestamp"),
            });
            out.push(record("auction", number, auction));
        }
        report.count("auctions", number as usize);
    }
}

/// The variables of the server.
pub async fn server_vars(source: &mut Source, report: &mut Report) -> anyhow::Result<Vars> {
    let (mut vars, mut count) = (Vars::default(), 0);
    for row in source.all("mapreg", "", "").await? {
        let (name, value) = (row.text("varname"), row.text("value"));
        let value = if name.ends_with('$') { Value::text(value) } else { Value::Int(Value::text(value).as_int()) };
        count += usize::from(super::people::keep(
            &mut vars,
            Scope::Server,
            &name,
            row.id("index"),
            value,
            "the server",
            report,
        ));
    }
    report.count("variables of the server", count);
    Ok(vars)
}

fn record(kind: &str, id: u32, data: Json) -> Record {
    Record { kind: kind.into(), id, data: Some(data.to_string().into()) }
}

/// A character's name as the rules see it.
fn letters_of(name: &[u8]) -> String {
    rule_name(&String::from_utf8_lossy(name))
}

fn cut(text: &str, bytes: usize) -> String {
    rule_text(text).chars().take(bytes).collect()
}

/// rAthena keeps emblems as hexadecimal digits.
fn emblem(digits: &str, length: i64) -> Option<String> {
    let length = usize::try_from(length).ok().filter(|length| *length <= EMBLEM)?;
    let digits = digits.as_bytes().get(..length * 2)?;
    let value = |digit: u8| char::from(digit).to_digit(16);
    digits.chunks_exact(2).map(|pair| char::from_u32(value(pair[0])? << 4 | value(pair[1])?)).collect()
}

fn item(stack: &Stack) -> Json {
    let options = stack.options.iter().map(|(id, value, param)| json!({ "id": id, "value": value, "param": param }));
    json!({
        "id": 1, "nameid": stack.item, "amount": stack.amount, "identify": u8::from(stack.identified),
        "refine": stack.refine, "attribute": u8::from(stack.damaged), "card": stack.cards,
        "option": options.collect::<Vec<_>>(), "expire_time": stack.expires, "bound": stack.bound,
        "unique_id": stack.unique, "enchantgrade": stack.grade,
    })
}

/// Skills of a companion that cannot be used yet.
fn waiting(rows: Option<&Vec<Row>>) -> Json {
    let rows = rows.into_iter().flatten().take(COOLDOWNS);
    rows.map(|r| json!({ "skill_id": r.number("skill"), "tick": r.number("tick") })).collect()
}

fn achievement(row: &Row) -> Json {
    let counts: Vec<i64> = (1..=10).map(|n| row.small(&format!("count{n}"))).collect();
    json!({
        "achievement_id": row.small("id"), "count": counts,
        "completed": row.number("completed_time"), "rewarded": row.number("rewarded_time"),
    })
}

/// The best smiths, alchemists and taekwons, as rAthena's character server
/// lists them.
fn famous(heroes: &[Hero]) -> Json {
    const JOBS: [&[u16]; 3] =
        [&[10, 4011, 4033, 4058, 4064, 4100, 4253], &[18, 4019, 4041, 4071, 4078, 4107, 4259], &[4046, 4225]];
    let fame = |hero: &Hero| hero.fields.get("fame").and_then(Json::as_i64).unwrap_or(0);
    let list = |jobs: &&[u16]| {
        let mut best: Vec<&Hero> =
            heroes.iter().filter(|h| fame(h) > 0 && jobs.contains(&h.saved.character.job)).collect();
        best.sort_by_key(|hero| (-fame(hero), hero.id()));
        let entry = |h: &&Hero| json!({ "id": h.id(), "fame": fame(h), "name": letters_of(&h.saved.character.name) });
        best.iter().take(FAMOUS).map(entry).collect::<Json>()
    };
    JOBS.iter().map(list).collect()
}

/// Groups are found by name, whether in capital letters or not.
#[derive(Default)]
struct Names(HashSet<String>);

impl Names {
    fn add(&mut self, name: &str, what: &str, report: &mut Report) {
        if !self.0.insert(name.to_lowercase()) {
            report.note(format!("{what} with the same name; both stay, but only one is found by it"), name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::emblem;

    #[test]
    fn emblems_are_read_from_digits() {
        assert_eq!(emblem("789c00Ff", 4).as_deref(), Some("x\u{9c}\0\u{ff}"));
        assert_eq!(emblem("789c", 3), None);
        assert_eq!(emblem("78zz", 2), None);
    }
}
