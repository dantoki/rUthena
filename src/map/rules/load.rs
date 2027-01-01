//! Reads rAthena's rules and lets them read their own tables.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::Context;
use rusthena_cpp::{Error, Host, Node, Obj, Options, Place, Program, Result, State, Value};
use rusthena_data::items::LazyScript;
use rusthena_data::yaml::Node as Yaml;
use rusthena_data::{Ruleset, Source};
use rusthena_script::{Names, Symbol};
use tracing::{debug, info, warn};

use super::names::{self, Native, native};
use super::{Rules, Settings, Texts};
use crate::game::Rates;
use crate::npc::NOWHERE;

/// Read in this order; what a file uses must come before it.
pub(super) const HEADERS: [&str; 52] = [
    "config/packets",
    "config/renewal",
    "config/secure",
    "config/classes/general",
    "config/const",
    "config/core",
    "common/cbasetypes",
    "common/mmo",
    "common/utils",
    "common/timer",
    "common/mapindex",
    "map/date",
    "map/path",
    "map/script",
    "map/map",
    "map/itemdb",
    "map/packets",
    "map/clif",
    "map/unit",
    "map/status",
    "map/skill",
    "map/battle",
    "map/pc_groups",
    "map/pc",
    "map/mob",
    "map/npc",
    "map/party",
    "map/guild",
    "map/homunculus",
    "map/mercenary",
    "map/elemental",
    "map/pet",
    "map/log",
    "map/quest",
    "map/achievement",
    "map/battleground",
    "map/storage",
    "map/trade",
    "map/vending",
    "map/buyingstore",
    "map/mail",
    "map/duel",
    "map/clan",
    "map/chat",
    "map/searchstore",
    "map/instance",
    "map/channel",
    "map/cashshop",
    "map/atcommand",
    "map/intif",
    "map/chrif",
    "map/skills/skill_impl",
];
const CODE: [&str; 37] = [
    "map",
    "itemdb",
    "battle",
    "skill",
    "status",
    "unit",
    "pc",
    "mob",
    "clif",
    "storage",
    "trade",
    "vending",
    "buyingstore",
    "party",
    "guild",
    "pet",
    "homunculus",
    "mercenary",
    "elemental",
    "mail",
    "duel",
    "clan",
    "chat",
    "searchstore",
    "quest",
    "achievement",
    "cashshop",
    "channel",
    "battleground",
    "instance",
    "date",
    "script",
    "intif",
    "chrif",
    "npc",
    "pc_groups",
    "atcommand",
];
/// What rAthena's character server does, except for its database and network.
const HUB_HEADERS: [&str; 26] = [
    "config/packets",
    "config/renewal",
    "config/secure",
    "config/classes/general",
    "config/const",
    "config/core",
    "common/cbasetypes",
    "common/mmo",
    "common/utils",
    "common/timer",
    "common/mapindex",
    "char/char",
    "char/char_mapif",
    "char/inter",
    "char/int_party",
    "char/int_guild",
    "char/int_storage",
    "char/int_pet",
    "char/int_homun",
    "char/int_mercenary",
    "char/int_elemental",
    "char/int_mail",
    "char/int_auction",
    "char/int_quest",
    "char/int_clan",
    "char/int_achievement",
];
const HUB_CODE: [&str; 12] = [
    "inter",
    "int_party",
    "int_guild",
    "int_storage",
    "int_pet",
    "int_homun",
    "int_mercenary",
    "int_elemental",
    "int_mail",
    "int_auction",
    "int_clan",
    "int_achievement",
];
/// Files that others include in the middle of a function.
pub(super) const INSIDE: [&str; 3] = ["packets_struct.hpp", "clif_packetdb.hpp", "clif_shuffle.hpp"];
/// The date of the client; packets of other dates are not in the rules.
pub(super) const CLIENT: i64 = 20250716;

/// Functions that ours in host.hpp wrap; there they are called `original_*`.
const WRAPPED: [(&str, &[&str]); 18] = [
    ("instance", &["instance_enter("]),
    ("unit", &["unit_warp("]),
    ("vending", &["vending_openvending(", "vending_closevending(", "vending_purchasereq("]),
    ("buyingstore", &["buyingstore_create(", "buyingstore_close(", "buyingstore_trade("]),
    ("searchstore", &["searchstore_click("]),
    ("pc", &["pc_paycash("]),
    ("pc_groups", &["pc_group_pc_load("]),
    ("cashshop", &["cashshop_buylist("]),
    ("npc", &["npc_buylist(", "npc_cashshop_buylist(", "npc_barter_purchase("]),
    ("mob", &["mob_reload("]),
    ("map", &["map_setmapflag_sub(", "map_iwall_set(", "map_iwall_remove("]),
    ("atcommand", &["ACMD_FUNC(mapinfo)"]),
    ("battle", &["battle_set_value("]),
    (
        "clif",
        &[
            "clif_refresh(",
            "clif_sale_amount(",
            "clif_skill_nodamage(",
            "clif_parse_WisMessage(",
            "clif_parse_stylist_buy(",
            "clif_parse_Auction_register(",
            "clif_parse_Auction_bid(",
        ],
    ),
    ("party", &["party_reply_invite(", "party_member_added(", "party_recv_info("]),
    ("guild", &["guild_reply_invite(", "guild_member_added(", "guild_recv_info(", "guild_expulsion("]),
    ("channel", &["channel_pccolor(", "channel_pcsetopt("]),
    (
        "script",
        &[
            "BUILDIN_FUNC(questinfo)",
            "BUILDIN_FUNC(channel_create)",
            "BUILDIN_FUNC(channel_setopt)",
            "BUILDIN_FUNC(channel_setcolor)",
            "BUILDIN_FUNC(channel_setpass)",
            "BUILDIN_FUNC(channel_ban)",
            "BUILDIN_FUNC(channel_unban)",
        ],
    ),
];

/// Pictures have zero bytes in them, at which a text ends. And there may be
/// more maps.
fn mend(file: &str, text: &mut String) -> anyhow::Result<()> {
    const EMBLEM: &str = "char emblem_data[";
    if file.ends_with("common/mmo.hpp") {
        anyhow::ensure!(text.contains(EMBLEM), "the rules have no {EMBLEM}");
        *text = text.replace(EMBLEM, "uint8 emblem_data[");
        // Instances add maps while the server runs.
        const MAPS: &str = "#define MAX_MAP_PER_SERVER 1500";
        anyhow::ensure!(text.contains(MAPS), "the rules have no {MAPS}");
        *text = text.replace(MAPS, "#define MAX_MAP_PER_SERVER 9999");
    }
    if file.ends_with("map/map.cpp") {
        // Every map runs its own rules and knows only a few of the others.
        const LIST: &str = "struct map_data map[MAX_MAP_PER_SERVER];";
        anyhow::ensure!(text.contains(LIST), "the rules have no {LIST}");
        *text = text.replace(LIST, "std::unordered_map<int32, struct map_data> map;");
        const RECORD: &str = "struct map_data *mapdata = &map[m];";
        anyhow::ensure!(text.contains(RECORD), "the rules have no {RECORD}");
        *text = text.replace(RECORD, "struct map_data *mapdata = map_getmapdata(m);");
    }
    // Two more of its bugs read past a list, where rAthena finds a zero most of
    // the time: these know 16 of the 24 weapons, not the katars and guns...
    if file.ends_with("map/pc.hpp") {
        for list in ["weapon_atk", "weapon_damage_rate"] {
            let short = format!("int32 {list}[16];");
            anyhow::ensure!(text.contains(&short), "the rules have no {short}");
            *text = text.replace(&short, &format!("int32 {list}[32];"));
        }
    }
    // ... and this looks at the item in an empty place.
    if file.ends_with("map/pc.cpp") {
        const WORN: &str = "if (sd->inventory.u.items_inventory[idx].nameid == nameid)";
        anyhow::ensure!(text.contains(WORN), "the rules have no {WORN}");
        *text = text.replace(WORN, "if (idx >= 0 && sd->inventory.u.items_inventory[idx].nameid == nameid)");
    }
    // A pet without a free cell around its owner was sent to where x is y.
    if file.ends_with("map/unit.cpp") {
        const MASTER: &str = "x = tx; y = tx; // Exactly Master Position";
        anyhow::ensure!(text.contains(MASTER), "the rules have no {MASTER}");
        *text = text.replace(MASTER, "x = tx; y = ty;");
    }
    // Monsters use skills on the ground too, and are no players.
    if file.ends_with("map/skill.cpp") {
        const LEAVES: &str = "if( !status_isdead(*src) && ((TBL_PC*)src)->state.warping";
        anyhow::ensure!(text.contains(LEAVES), "the rules have no {LEAVES}");
        *text = text.replace(LEAVES, "if( src->type == BL_PC && !status_isdead(*src) && ((TBL_PC*)src)->state.warping");
        // No rule changes by this: it only saves the time of cells with nothing to do.
        const CELL: &str = "if( !group->state.guildaura && (DIFF_TICK(tick,group->tick) >= group->limit";
        anyhow::ensure!(text.matches(CELL).count() == 1, "the rules have no {CELL}");
        *text = text.replace(CELL, &format!("if( host_ground_idle(unit, tick) ) return 0; {CELL}"));
        const TARGET: &str = "if( battle_check_target(unit,bl,group->target_flag) <= 0 )";
        anyhow::ensure!(text.matches(TARGET).count() == 1, "the rules have no {TARGET}");
        let once = "if( host_ground_spares(unit, bl, tick) ) return 0; \
                    if( battle_check_target(unit,bl,group->target_flag) <= 0 && (host_ground_spare(unit, bl, tick + 1), true) )";
        *text = text.replace(TARGET, once);
        const NEXT: &str = "ts->tick = tick+sg->interval;";
        anyhow::ensure!(text.matches(NEXT).count() == 1, "the rules have no {NEXT}");
        *text = text.replace(NEXT, &format!("{NEXT} host_ground_spare(unit, bl, ts->tick);"));
    }
    if file.ends_with("map/status.cpp") {
        // A bug of rAthena: the tables of a job end at its highest level, and
        // players above it read past them. There rAthena finds the zeros that
        // stood there before the tables were cut.
        for table in ["base_hp", "base_sp", "base_ap"] {
            let read = format!("double dmax = job->{table}[level];");
            anyhow::ensure!(text.contains(&read), "the rules have no {read}");
            *text =
                text.replace(&read, &format!("double dmax = level < job->{table}.size() ? job->{table}[level] : 0;"));
        }
        const BONUS: &str = "if( job_info != nullptr ){";
        anyhow::ensure!(text.contains(BONUS), "the rules have no {BONUS}");
        *text = text.replace(BONUS, "if( job_info != nullptr && sd->status.job_level <= job_info->job_bonus.size() ){");
    }
    super::rustemu::mend(file, text)
}

/// Gives a function another name where it is defined.
fn rename(text: &mut String, function: &str) -> anyhow::Result<()> {
    let is_definition = |line: &str| {
        let before = line.split(function).next().unwrap_or_default();
        !line.starts_with(char::is_whitespace)
            && (before.is_empty() || before.ends_with(' '))
            && line.contains(function)
            && !line.trim_end().ends_with(';')
    };
    let mut start = 0;
    let line = text.split_inclusive('\n').find(|line| {
        start += line.len();
        is_definition(line)
    });
    let line = line.with_context(|| format!("the rules have no {function}"))?;
    let place = start - line.len() + line.find(function).unwrap_or(0);
    let name = function.find("FUNC(").map_or(0, |at| at + "FUNC(".len());
    text.insert_str(place + name, "original_");
    Ok(())
}

/// Loads the rules with the server's rates in place of rAthena's.
pub fn load(source: &Source, names: &Names, rates: Rates) -> anyhow::Result<Rules> {
    let settings = settings(source, rates)?.into_iter().map(|(name, value)| (name.to_ascii_lowercase(), value));
    load_with(source, names, settings.collect(), &Settings::new())
}

/// Loads the rules with the settings of files, and with others that a script
/// or a game master changed.
pub(crate) fn load_with(
    source: &Source,
    names: &Names,
    settings: Settings,
    changed: &Settings,
) -> anyhow::Result<Rules> {
    let start = std::time::Instant::now();
    let mut files = Vec::new();
    let mut add = |file: String| -> anyhow::Result<()> {
        let missing = "the rules are missing; run `rusthena import` again";
        let mut text = source.read(&file).context(missing)?;
        for name in INSIDE {
            let line = format!("#include \"{name}\"");
            if text.contains(&line) {
                text = text.replace(&line, &source.read(&format!("rules/map/{name}")).context(missing)?);
            }
        }
        mend(&file, &mut text)?;
        for (name, functions) in WRAPPED {
            if file == format!("rules/map/{name}.cpp") {
                functions.iter().try_for_each(|f| rename(&mut text, f))?;
            }
        }
        files.push((file, text));
        Ok(())
    };
    for header in HEADERS {
        add(format!("rules/{header}.hpp"))?;
    }
    let (skill_headers, skills): (Vec<_>, Vec<_>) =
        source.files("rules/map/skills").into_iter().partition(|f| f.ends_with(".hpp"));
    for file in skill_headers.into_iter().chain(CODE.iter().map(|c| format!("rules/map/{c}.cpp"))).chain(skills) {
        add(file)?;
    }
    let own = |name: &str, text: &str| (name.to_owned(), text.to_owned());
    let shared = own("shared.hpp", include_str!("shared.hpp"));
    let host = own("host.hpp", include_str!("host.hpp"));
    let own_commands = own("commands.hpp", include_str!("commands.hpp"));
    let vendors = own("vendors.hpp", include_str!("vendors.hpp"));
    let sales = own("sales.hpp", include_str!("sales.hpp"));
    let battles = own("battleground.hpp", include_str!("battleground.hpp"));
    let travel = own("travel.hpp", include_str!("travel.hpp"));
    let rustemu = own("rustemu.hpp", include_str!("rustemu.hpp"));
    let ours = [shared.clone(), rustemu, host, battles, vendors, sales, travel, own_commands];
    files.splice(HEADERS.len()..HEADERS.len(), ours);
    // This client looks for the sprite and place of goods in its cash shop
    // without any patch.
    let mut defines = vec![("PACKETVER", CLIENT), ("ENABLE_CASHSHOP_PREVIEW_PATCH", 1)];
    if source.ruleset == Ruleset::PreRenewal {
        defines.push(("PRERE", 1));
    }
    let options = Options { natives: &names::all(), hosted: &[], defines: &defines };
    let mut scripts = Vec::new();
    let mut commands = HashMap::new();
    let mut at_commands = HashSet::new();
    let texts = texts(source)?;
    let mut index = source.read("db/map_index.txt")?;
    let own = "db/import/map_index.txt";
    if source.path(own).is_file() {
        index = index + "\n" + &source.read(own)?;
    }
    let maps = map_numbers(&index);
    let loader = Loader::new(source, names, &mut scripts, maps.clone());
    let (program, hub) = std::thread::scope(|threads| {
        let hub = std::thread::Builder::new().stack_size(crate::worker::STACK);
        let hub = hub.spawn_scoped(threads, || load_hub(source, names, &defines, shared, &maps))?;
        let program = Program::build(&files, &options, loader, |program, loader| {
            for (name, error) in program.skipped() {
                debug!("rule {name} is not read: {error}");
            }
            loader.tables(program, &settings, changed)?;
            commands = script_commands(program, loader)?;
            at_commands = at_command_names(program, loader)?;
            Ok(())
        })?;
        anyhow::Ok((program, hub.join().map_err(|_| anyhow::anyhow!("reading the rules of the hub failed"))??))
    })?;
    info!("{} skills with rules, {} scripts, read in {:?}", program.skills().count(), scripts.len(), start.elapsed());
    let text = source.read("rules/map/map.hpp")?;
    let flags = flag_names(&text);
    let flags = flags.filter_map(|flag| Some((program.constant(&format!("MF_{flag}"))?, flag.to_ascii_lowercase())));
    let flags = flags.collect();
    let names = maps.iter().map(|(name, number)| (*number, name.clone())).collect();
    Ok(Rules {
        program: Arc::new(program),
        hub: Arc::new(hub),
        scripts: scripts.into(),
        maps: maps.into(),
        names: Arc::new(names),
        commands: commands.into(),
        at_commands: at_commands.into(),
        flags: Arc::new(flags),
        texts: texts.into(),
        barters: barters(source)?.into(),
        settings: Arc::new(settings),
        trees: Default::default(),
    })
}

/// The file with shops that take items, if there is one.
pub(crate) fn barters(source: &Source) -> anyhow::Result<String> {
    const FILE: &str = "npc/barters.yml";
    if source.path(FILE).is_file() { source.read(FILE) } else { Ok(String::new()) }
}

/// The texts for players, and those the rules open like files.
pub(crate) fn texts(source: &Source) -> anyhow::Result<Texts> {
    let files = FILES.into_iter().filter_map(|file| Some((file.to_owned(), source.read(file).ok()?)));
    let revision = source.read("rules/COMMIT").ok().map(|text| ("revision".to_owned(), text.trim().to_owned()));
    let [messages, shared] = ["map", "char"].map(|of| source.read(&format!("conf/msg_conf/{of}_msg.conf")));
    let (messages, shared) = (self::messages(&messages?), self::messages(&shared?));
    Ok(Texts { messages, shared, files: files.chain(revision).collect() })
}

/// The settings of `conf/battle` in the order of reading, then own ones, which
/// win, and last the server's rates in place of rAthena's.
pub fn settings(source: &Source, rates: Rates) -> anyhow::Result<Vec<(String, String)>> {
    let own = "conf/import/battle_conf.txt".to_owned();
    let own = Some(own).filter(|file| source.path(file).is_file());
    let mut all = Vec::new();
    for file in source.files("conf/battle").into_iter().chain(own) {
        for line in source.read(&file)?.lines() {
            let line = line.split("//").next().unwrap_or_default();
            if let Some((name, value)) = line.split_once(':').filter(|(name, _)| name.trim() != "import") {
                all.push((name.trim().to_owned(), value.trim().to_owned()));
            }
        }
    }
    let drops = ["common", "heal", "use", "equip", "card"]
        .into_iter()
        .flat_map(|kind| ["", "_boss", "_mvp"].map(|of| (format!("item_rate_{kind}{of}"), rates.drop)));
    let others = [
        ("base_exp_rate", rates.base_exp),
        ("job_exp_rate", rates.job_exp),
        ("mvp_exp_rate", rates.base_exp),
        ("death_penalty_type", 1),
        ("death_penalty_base", rates.death_penalty * 100),
        ("death_penalty_job", rates.death_penalty * 100),
    ];
    let rates = others.map(|(name, value)| (name.to_owned(), value)).into_iter().chain(drops);
    all.extend(rates.map(|(name, value)| (name, value.to_string())));
    Ok(all)
}

fn load_hub(
    source: &Source,
    names: &Names,
    defines: &[(&str, i64)],
    shared: (String, String),
    maps: &HashMap<String, u16>,
) -> anyhow::Result<Program> {
    let read = |file: String| {
        let mut text = source.read(&file).context("the rules are missing; run `rusthena import` again")?;
        mend(&file, &mut text)?;
        anyhow::Ok((file, text))
    };
    let mut files =
        HUB_HEADERS.map(|h| read(format!("rules/{h}.hpp"))).into_iter().collect::<anyhow::Result<Vec<_>>>()?;
    files.extend([shared, ("hub.hpp".to_owned(), include_str!("hub.hpp").to_owned())]);
    for code in HUB_CODE {
        files.push(read(format!("rules/char/{code}.cpp"))?);
    }
    let options = Options { natives: &names::all(), hosted: &[], defines };
    let mut scripts = Vec::new();
    let loader = Loader::new(source, names, &mut scripts, maps.clone());
    let program = Program::build(&files, &options, loader, |program, loader| {
        for (name, error) in program.skipped() {
            debug!("rule {name} of the hub is not read: {error}");
        }
        let table = program.global(loader, "guild_exp_db")?.obj()?;
        loader.table(program, table)?;
        match loader.problem.take() {
            Some(problem) => Err(Error::new(format!("{problem:#}"))),
            None => Ok(()),
        }
    })?;
    Ok(program)
}

/// The names in `enum e_mapflag`.
fn flag_names(text: &str) -> impl Iterator<Item = &str> {
    let list = text.split("enum e_mapflag").nth(1).and_then(|t| t.split('}').next()).unwrap_or_default();
    let names = list.lines().filter_map(|line| line.trim().strip_prefix("MF_"));
    let names = names.map(|line| line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or(line));
    names.filter(|name| !matches!(*name, "MIN" | "MAX" | "INVALID"))
}

/// Texts the rules open like files.
const FILES: [&str; 1] = ["conf/motd.txt"];
/// Commands of this server that rAthena does not have.
const OWN_COMMANDS: [&str; 2] = ["plugins", "reloadplugins"];

/// All `@commands` and their aliases.
fn at_command_names(program: &Program, host: &mut Loader) -> Result<HashSet<String>> {
    let names = program.call(host, "host_command_names", &mut [])?;
    let mut names: HashSet<String> = program.string(host, names)?.split_whitespace().map(str::to_owned).collect();
    let entries = host.source.entries_of("conf/atcommands.yml").unwrap_or_default();
    for alias in entries.iter().filter_map(|e| e.get("Aliases")).flat_map(Yaml::list) {
        names.extend(alias.as_text().map(str::to_ascii_lowercase));
    }
    Ok(names)
}

/// The table with all script commands and their functions.
fn script_commands(program: &Program, host: &mut Loader) -> Result<HashMap<Symbol, Value>> {
    let table = program.global(host, "buildin_func")?;
    let [name, function] = ["name", "func"].map(|n| program.name(n).unwrap_or_default());
    let mut commands = HashMap::new();
    for entry in program.entries(host, table)? {
        let (name, function) = (program.get(host, entry, name)?, program.get(host, entry, function)?);
        if matches!(function, Value::Function(_)) {
            commands.insert(Symbol::new(&program.string(host, name)?), function);
        }
    }
    Ok(commands)
}

/// `275: text`, one per line.
fn messages(text: &str) -> HashMap<i64, String> {
    let entry = |line: &str| {
        let (number, text) = line.split_once(':')?;
        Some((number.trim().parse().ok()?, text.trim().to_owned()))
    };
    text.lines().filter_map(entry).collect()
}

/// Every map has a number; without one in the file it is the next.
fn map_numbers(text: &str) -> HashMap<String, u16> {
    let mut maps = HashMap::new();
    let mut last = 0;
    for line in text.lines() {
        let mut words = line.split("//").next().unwrap_or_default().split_whitespace();
        let Some(name) = words.next() else { continue };
        last = words.next().and_then(|n| n.parse().ok()).unwrap_or(last + 1);
        maps.insert(name.to_owned(), last);
    }
    // The hub has to be able to answer it.
    maps.insert(NOWHERE.to_owned(), maps.values().max().unwrap_or(&0) + 1);
    maps
}

struct Loader<'a> {
    state: State,
    source: &'a Source,
    names: &'a Names,
    scripts: &'a mut Vec<LazyScript>,
    /// Names the tables add, like those of random options.
    constants: HashMap<String, i64>,
    maps: HashMap<String, u16>,
    /// Tables are read inside of rules, which know no such errors.
    problem: Option<anyhow::Error>,
    file: String,
    /// The tables that are read.
    read: HashSet<Obj>,
}

impl<'a> Loader<'a> {
    fn new(source: &'a Source, names: &'a Names, scripts: &'a mut Vec<LazyScript>, maps: HashMap<String, u16>) -> Self {
        Self {
            state: State::default(),
            source,
            names,
            scripts,
            constants: HashMap::new(),
            maps,
            problem: None,
            file: String::new(),
            read: HashSet::new(),
        }
    }

    fn tables(&mut self, program: &Program, settings: &Settings, changed: &Settings) -> Result<()> {
        program.call(self, "battle_set_defaults", &mut [])?;
        for (name, value) in settings {
            if name == "enable_spy" {
                program.call(self, "host_enable_spy", &mut [Value::Int(config_switch(value))])?;
                continue;
            }
            let mut args = [name, value].map(|text| program.new_text(self, text.clone()));
            if program.call(self, "battle_set_value", &mut args)?.is_null() {
                debug!("no rule uses the setting {name}");
            }
        }
        program.call(self, "battle_adjust_conf", &mut [])?;
        for (name, value) in changed {
            let mut args = [name, value].map(|text| program.new_text(self, text.clone()));
            program.call(self, "battle_set_value", &mut args)?;
        }
        let config = program.global(self, "inter_config")?;
        for (name, value) in [("start_status_points", 48), ("emblem_woe_change", 1), ("emblem_transparency_limit", 80)]
        {
            if let Some(name) = program.name(name) {
                program.set(self, config, name, Value::Int(value))?;
            }
        }
        for read in ["itemdb_read", "skill_readdb", "mob_load", "pc_readdb"] {
            program.call(self, read, &mut [])?;
        }
        program.call(self, "status_readdb", &mut [Value::Int(0)])?;
        program.call(self, "packetdb_readdb", &mut [])?;
        program.call(self, "atcommand_doload", &mut [])?;
        for name in OWN_COMMANDS {
            let name = program.new_text(self, name.to_owned());
            program.call(self, "host_add_command", &mut [name])?;
        }
        // All others need nothing around them, new ones included.
        for name in program.databases().map(str::to_owned).collect::<Vec<_>>() {
            let table = program.global(self, &name)?.obj()?;
            // Constants are read before the rules.
            if !matches!(name.as_str(), "battle_config" | "constant_db") && !self.read.contains(&table) {
                self.table(program, table)?;
            }
        }
        program.call(self, "host_prepare_castles", &mut [])?;
        match self.problem.take() {
            Some(problem) => Err(Error::new(format!("{problem:#}"))),
            None => Ok(()),
        }
    }

    fn constant(&self, program: &Program, name: &str) -> Option<i64> {
        self.constants.get(&name.to_ascii_lowercase()).copied().or_else(|| constant(self.names, program, name))
    }

    fn table(&mut self, program: &Program, table: Obj) -> Result<()> {
        self.read.insert(table);
        let default = program.name("getDefaultLocation").ok_or_else(|| Error::new("no tables"))?;
        let path = program.method_by_name(self, table, default, &mut [])?;
        let path = program.string(self, path)?;
        if !self.source.path(&path).is_file() {
            debug!("{path} is not there");
            return Ok(());
        }
        let entries = match self.source.entries_of(&path) {
            Ok(entries) => entries,
            Err(e) => {
                self.problem.get_or_insert(e);
                return Ok(());
            }
        };
        self.file = path.clone();
        let start = std::time::Instant::now();
        let parse = program.name("parseBodyNode").ok_or_else(|| Error::new("no tables"))?;
        for entry in &entries {
            let mark = self.state.store.temp_count();
            let node = self.node(program, "", entry)?;
            if let Err(e) = program.method_by_name(self, table, parse, &mut [node]) {
                #[cfg(test)]
                self.problem.get_or_insert(anyhow::anyhow!("{path}: {e}"));
                warn!("{path}: {}: {e}", entry.text("Id").or(entry.text("Item")).unwrap_or_default());
            }
            self.state.store.cut_temp(mark);
        }
        if let Some(finished) = program.name("loadingFinished") {
            program.method_by_name(self, table, finished, &mut [])?;
        }
        debug!("{path}: {} entries in {:?}", entries.len(), start.elapsed());
        Ok(())
    }

    /// A YAML entry as the `NodeRef` of the prelude.
    fn node(&mut self, program: &Program, name: &str, yaml: &Yaml) -> Result<Value> {
        let class = program.name("NodeRef").ok_or_else(|| Error::new("no NodeRef"))?;
        let text =
            |state: &mut State, text: &str| Value::Obj(state.store.add(Place::Temp, 0, Node::Text(text.to_owned())));
        let name = text(&mut self.state, name);
        let value = text(&mut self.state, yaml.as_text().unwrap_or_default());
        let mut inner = Vec::new();
        for (name, entry) in yaml.entries() {
            inner.push(self.node(program, name, entry)?);
        }
        for entry in yaml.list() {
            inner.push(self.node(program, "", entry)?);
        }
        let list = self.state.store.add(Place::Temp, 0, Node::List { of: program.any(), values: inner });
        let sequence = matches!(yaml, Yaml::List(_));
        program.record(self, class, vec![name, value, sequence.into(), Value::Obj(list)])
    }

    /// The text of `node[name]`.
    fn field(&mut self, program: &Program, args: &[Value]) -> Result<Option<String>> {
        let name = program.string(self, args[2])?;
        match program.child(self, args[1].obj()?, &name)? {
            Value::Null => Ok(None),
            node => {
                let value = program.name("value").ok_or_else(|| Error::new("no value"))?;
                let text = program.get(self, node, value)?;
                program.string(self, text).map(Some)
            }
        }
    }

    fn rows(&mut self, program: &Program, args: &[Value]) -> Result<()> {
        let folder = program.string(self, args[0])?;
        let file = program.string(self, args[1])?;
        // rAthena builds its folders with one slash too many.
        let folder = folder.trim_end_matches('/').replace("//", "/");
        let path = format!("{folder}/{file}");
        let (least, most, rows) = (args[3].int()? as usize, args[4].int()? as usize, args[5].int()? as usize);
        let delimiter = args[2].int()? as u8 as char;
        if !self.source.path(&path).is_file() {
            return Ok(());
        }
        let text = self.source.read(&path).map_err(|e| Error::new(format!("{e:#}")))?;
        let mut count = 0;
        for (line, text) in text.lines().enumerate() {
            let text = text.split("//").next().unwrap_or_default();
            if text.trim().is_empty() {
                continue;
            }
            let columns: Vec<&str> = text.split(delimiter).collect();
            if columns.len() < least || columns.len() > most || count >= rows {
                warn!("{path}:{}: {} columns", line + 1, columns.len());
                continue;
            }
            let mark = self.state.store.temp_count();
            let mut values: Vec<Value> = columns.iter().map(|c| program.new_text(self, (*c).to_owned())).collect();
            values.resize(most.min(1024), Value::Null);
            let list = self.state.store.add(Place::Temp, 0, Node::List { of: program.any(), values });
            let mut row = [Value::Obj(list), Value::Int(columns.len() as i64), Value::Int(count as i64)];
            match program.call_value(self, args[6], &mut row) {
                Ok(done) if done.truth() => count += 1,
                Ok(_) => debug!("{path}:{}: not usable", line + 1),
                Err(e) => warn!("{path}:{}: {e}", line + 1),
            }
            self.state.store.cut_temp(mark);
        }
        Ok(())
    }
}

/// `YamlDatabase::asX`: a number or nothing if it does not fit.
fn number(text: &str, low: i64, high: i64) -> Option<i64> {
    text.trim().parse::<i64>().ok().filter(|v| (low..=high).contains(v))
}

/// The value of a setting: a number or a word such as `yes`.
pub(super) fn config_switch(text: &str) -> i64 {
    match text.trim().to_ascii_lowercase().as_str() {
        "on" | "yes" | "oui" | "ja" | "si" => 1,
        "off" | "no" | "non" | "nein" => 0,
        number => match number.strip_prefix("0x") {
            Some(hex) => i64::from_str_radix(hex, 16).unwrap_or(0),
            None => rusthena_script::value::parse_int(number),
        },
    }
}

/// The value behind a name that scripts and tables use.
pub fn constant(names: &Names, program: &Program, name: &str) -> Option<i64> {
    names.constants.get(&name.to_ascii_lowercase()).copied().or_else(|| program.constant(name))
}

impl Host for Loader<'_> {
    fn state(&mut self) -> &mut State {
        &mut self.state
    }

    /// Those of tables only free scripts, which entries still need that
    /// `db/import` changes.
    fn destroys(&self) -> bool {
        false
    }

    fn missing(&mut self, name: &str) -> Result<Value> {
        Err(Error::new(format!("unknown function {name}")))
    }

    fn call(&mut self, program: &Program, function: usize, args: &mut [Value]) -> Result<Value> {
        use Native::*;
        let native = native(function);
        let whole = |host: &mut Self, args: &mut [Value], low: i64, high: i64| {
            let text = host.field(program, args)?;
            let value = text.as_deref().and_then(|t| number(t, low, high));
            if let Some(value) = value {
                args[3] = Value::Int(value);
            } else {
                debug!("{}: {text:?} is not a number between {low} and {high}", host.file);
            }
            Ok(value.is_some().into())
        };
        match native {
            LoadTable | ReloadTable => {
                let table = args[0].obj()?;
                self.table(program, table)?;
                Ok(true.into())
            }
            NodeExists => {
                let name = program.string(self, args[2])?;
                Ok((!program.child(self, args[1].obj()?, &name)?.is_null()).into())
            }
            NodesExist => {
                for name in program.entries(self, args[2])? {
                    let name = program.string(self, name)?;
                    if program.child(self, args[1].obj()?, &name)?.is_null() {
                        warn!("{}: {name} is missing", self.file);
                        return Ok(false.into());
                    }
                }
                Ok(true.into())
            }
            AsBool => {
                let value = match self.field(program, args)?.as_deref() {
                    Some("true" | "True" | "TRUE") => true,
                    Some("false" | "False" | "FALSE") => false,
                    _ => return Ok(false.into()),
                };
                args[3] = value.into();
                Ok(true.into())
            }
            AsInt16 => whole(self, args, i16::MIN.into(), i16::MAX.into()),
            AsUInt16 => whole(self, args, 0, u16::MAX.into()),
            AsInt32 => whole(self, args, i32::MIN.into(), i32::MAX.into()),
            AsUInt32 => whole(self, args, 0, u32::MAX.into()),
            AsInt64 | AsUInt64 => whole(self, args, i64::MIN, i64::MAX),
            AsUInt16Rate | AsUInt32Rate => {
                let most = args.get(4).map_or(Ok(10_000), |v| v.int())?;
                whole(self, args, 0, most)
            }
            AsString => {
                let Some(text) = self.field(program, args)? else { return Ok(false.into()) };
                let text = program.new_text(self, text);
                program.fill(self, args[3].obj()?, text)?;
                Ok(true.into())
            }
            FromChars => {
                let text = program.string(self, args[0])?;
                match args[1] {
                    Value::Obj(to) => {
                        let text = program.new_text(self, text);
                        program.fill(self, to, text)?;
                    }
                    _ => match text.trim() {
                        "true" => args[1] = Value::Int(1),
                        "false" => args[1] = Value::Int(0),
                        number => match number.parse() {
                            Ok(number) => args[1] = Value::Int(number),
                            Err(_) => return Ok(false.into()),
                        },
                    },
                }
                Ok(true.into())
            }
            InvalidWarning => {
                let text = program.format(self, &args[2..])?;
                warn!("{}: {}", self.file, text.trim());
                Ok(Value::Null)
            }
            LineNumber => Ok(Value::Int(1)),
            CurrentFile => {
                let file = self.file.clone();
                Ok(program.new_text(self, file))
            }
            ReadRows => {
                self.rows(program, args)?;
                Ok(true.into())
            }
            ParseScript => {
                let text = program.string(self, args[0])?;
                if text.trim().is_empty() {
                    return Ok(Value::Null);
                }
                self.scripts.push(LazyScript::new(Some(&text)));
                Ok(Value::Int(self.scripts.len() as i64))
            }
            MapIndex | MapNumber => {
                let name = program.string(self, args[0])?;
                Ok(Value::Int(self.maps.get(&name).copied().unwrap_or(0).into()))
            }
            // Only asked for its size, which the server knows later.
            MapData => {
                let made = program.make(self, program.name("map_data").unwrap_or_default(), Place::Temp, 0)?;
                for side in ["xs", "ys"].into_iter().filter_map(|n| program.name(n)) {
                    program.set(self, made, side, Value::Int(512))?;
                }
                Ok(made)
            }
            // We give maps the numbers of the index.
            MapOfIndex => Ok(args[0]),
            ConstantName => Ok(Value::Null),
            // The original goes over all combos for each new one, which is
            // too slow when it is not compiled.
            FindCombo => {
                let field = |name| program.name(name).ok_or_else(|| Error::new("no combos"));
                let (data, items) = (field("data")?, field("nameid")?);
                let all = program.get(self, args[0], data)?.obj()?;
                let wanted = self.state.list(args[1].obj()?).cloned().unwrap_or_default();
                let place = program.place_of_field("s_item_combo", items);
                let Some(Node::Map(all)) = self.state.store.node(all) else { return Ok(Value::Int(0)) };
                let same = |combo: &Value| {
                    let Value::Obj(combo) = combo else { return false };
                    let Some(Node::Record { values, .. }) = self.state.store.node(*combo) else { return false };
                    let Some(Value::Obj(items)) = place.and_then(|p| values.get(p)) else { return false };
                    self.state.list(*items) == Some(&wanted)
                };
                Ok(Value::Int(all.entries.iter().find(|e| same(&e.1)).map_or(0, |e| e.0)))
            }
            SetConstant => {
                let name = program.string(self, args[0])?.to_ascii_lowercase();
                self.constants.insert(name, args[1].int()?);
                Ok(true.into())
            }
            ConfigSwitch => {
                let text = program.string(self, args[0])?;
                Ok(Value::Int(config_switch(&text)))
            }
            ScriptConstant => {
                let name = program.string(self, args[0])?;
                match self.constant(program, &name) {
                    Some(value) => {
                        args[1] = Value::Int(value);
                        Ok(true.into())
                    }
                    None => Ok(false.into()),
                }
            }
            ShowError | ShowWarning | ShowFatal => {
                let text = program.format(self, args)?;
                warn!("{}: {}", self.file, text.trim());
                Ok(Value::Null)
            }
            ShowInfo | ShowStatus | ShowDebug | ArrayUpkeep => Ok(Value::Null),
            Tick => Ok(Value::Int(0)),
            _ => Err(Error::new(format!("{} needs a map", names::name(function)))),
        }
    }
}
