//! Fights on one map with the imported rules, driven with a clock of their own.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use rusthena_data::{Extra, GameData, Ruleset, Source};
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::server::Character;
use rusthena_protocol::{Bytes, Pos};

use rusthena_cpp::Value;

use crate::cells::Cells;
use crate::clif::{ClientLink, Outbox, Packets};
use crate::game::{Game, MapInfo, Rates};
use crate::map::Map;
use crate::mob::Wave;
use crate::npc::{Npcs, Setup};
use crate::path::PathFinder;
use crate::pc::{Player, Saved, Skill};

pub(super) const MAP: &str = "prt_fild08";
/// The other one, for things between maps.
pub(super) const TOWN: &str = "prontera";
pub(super) const SWORDMAN: u16 = 1;
const PORING: u32 = 1002;
const BASH: u16 = 5;

pub(super) fn game(ruleset: Ruleset) -> Arc<Game> {
    let load = |ruleset| {
        let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let shops = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/shops");
        let source = Source::new(ruleset, &upstream).with_extras(vec![Extra { folder: shops, ..Extra::default() }]);
        let (data, rules) = std::thread::scope(|s| {
            let data = s.spawn(|| GameData::load(&source).unwrap());
            let rules = s.spawn(|| super::load(&source, &source.names().unwrap(), Rates::default()).unwrap());
            (data.join().unwrap(), rules.join().unwrap())
        });
        let (npcs, _) = Npcs::build(&data, crate::npc::FIRST_ID, |map| map == MAP);
        let maps = [MAP, TOWN].map(|name| (name.to_owned(), MapInfo::new(0)));
        let mut game = Game::new(data, Rates::default(), npcs, HashMap::from(maps), Default::default());
        game.rules = Some(Arc::new(rules));
        Arc::new(game)
    };
    static RE: LazyLock<std::sync::Mutex<Option<Arc<Game>>>> = LazyLock::new(Default::default);
    static PRE: LazyLock<std::sync::Mutex<Option<Arc<Game>>>> = LazyLock::new(Default::default);
    let place = if ruleset == Ruleset::Renewal { &RE } else { &PRE };
    let mut place = place.lock().unwrap_or_else(|e| e.into_inner());
    place.get_or_insert_with(|| load(ruleset)).clone()
}

pub(super) struct Scene {
    pub map: Map,
    paths: PathFinder,
    pub now: u64,
}

impl Scene {
    fn new(ruleset: Ruleset) -> Self {
        Self::with_flags(ruleset, &[])
    }

    fn with_flags(ruleset: Ruleset, flags: &[&str]) -> Self {
        Self::on(MAP, ruleset, flags)
    }

    pub fn on(name: &str, ruleset: Ruleset, flags: &[&str]) -> Self {
        let cells = Cells::new(100, 100, vec![0; 10_000]).unwrap();
        let flags = flags.iter().map(|f| ((*f).to_owned(), "1".to_owned())).collect();
        let setup = Setup { flags, ..Setup::default() };
        Self::of(Map::new(name.into(), Arc::new(cells), game(ruleset), setup))
    }

    pub fn of(map: Map) -> Self {
        Self { map, paths: PathFinder::default(), now: 100_000 }
    }

    pub fn join(&mut self, id: u32, job: u16, pos: Pos, skills: &[(u16, u8)]) -> Packets {
        let character = Character {
            id: id + 1000,
            account_id: id,
            name: format!("Player{id}").into_bytes(),
            hp: 5000,
            sp: 500,
            job,
            base_level: 90,
            job_level: 50,
            stats: [90, 50, 50, 50, 50, 20],
            ..Character::default()
        };
        let skills = skills.iter().map(|(id, level)| Skill { id: *id, level: *level, flag: 0 }).collect();
        self.join_as(Saved { character, pos, skills, ..Saved::default() })
    }

    pub fn join_as(&mut self, saved: Saved) -> Packets {
        let id = saved.character.account_id;
        let (outbox, rx) = Outbox::new();
        self.map.enter(Player::new(saved, ClientLink::new(u64::from(id), outbox)), self.now);
        self.request(id, MapRequest::Loaded);
        rx
    }

    pub fn request(&mut self, id: u32, request: MapRequest) {
        self.map.request(id, request, self.now, &mut self.paths);
    }

    pub fn wait(&mut self, ms: u64) {
        for _ in 0..ms / 10 {
            self.now += 10;
            self.map.tick(self.now, &mut self.paths);
        }
    }

    pub fn player(&mut self, id: u32) -> &mut Player {
        self.map.players.get_mut(&id).unwrap()
    }

    pub fn monster(&mut self, mob: u32, pos: Pos) -> u32 {
        let mob = self.map.game.data.mobs.get(mob).unwrap().clone();
        let wave = Wave { name: mob.name.clone(), mob, count: 1, area: (pos, pos), event: None, first_id: None };
        self.map.add_wave(&wave, self.now)[0]
    }

    /// Nothing the rules did may have failed.
    pub fn check(&self) {
        let problems = self.map.game.problems();
        let bad: Vec<_> = problems.iter().filter(|(p, _)| is_ours(p)).collect();
        assert!(bad.is_empty(), "{bad:#?}");
    }
}

/// Whether this is a fault of this server, and not what a script itself says
/// or a map or monster that this small world does not have.
pub(super) fn is_ours(problem: &str) -> bool {
    !["does nothing yet", "does not exist", "rules say:"].iter().any(|f| problem.contains(f))
}

impl Scene {
    /// What could keep a unit from using skills.
    pub fn why_quiet(&mut self, id: u32) -> String {
        let Some(unit) = self.map.unit(id) else { return "is gone".into() };
        let mut found = format!("now {}", self.now);
        for (part, names) in [
            ("ud", &["skilltimer", "canact_tick", "canmove_tick", "walktimer", "skill_id"][..]),
            ("status", &["hp", "sp"]),
            ("sc", &["opt1", "opt2", "option"]),
            ("state", &["dead_sit", "block_action", "skillonly", "vending", "buyingstore"]),
        ] {
            // Monsters have a state of another kind.
            if part == "state" && self.map.monsters.contains_key(&id) {
                continue;
            }
            let Some(place) = self.map.part(unit, part) else { continue };
            for name in names {
                found += &format!(" {name}={}", self.map.int(place, name));
            }
        }
        found
    }
}

fn skill_on(skill: u16, level: u16, target: u32) -> MapRequest {
    let mut packet = 0x0438u16.to_le_bytes().to_vec();
    packet.extend(level.to_le_bytes());
    packet.extend(skill.to_le_bytes());
    packet.extend(target.to_le_bytes());
    MapRequest::Other(packet)
}

pub(super) fn all(rx: &mut Packets) -> Vec<Bytes> {
    std::iter::from_fn(|| rx.pop()).collect()
}

pub(super) fn ids(rx: &mut Packets) -> Vec<String> {
    all(rx).iter().map(|p| format!("{:04x}", u16::from_le_bytes([p[0], p[1]]))).collect()
}

fn attacks(ruleset: Ruleset) {
    let mut s = Scene::new(ruleset);
    let mut rx = s.join(1, SWORDMAN, Pos::new(50, 50), &[(1, 9), (BASH, 10)]);
    s.check();
    let max = s.player(1).saved.character.max_hp;
    assert!(max > 1000, "{max}");
    println!("enter {:?}", ids(&mut rx));
    let poring = s.monster(PORING, Pos::new(51, 50));
    s.request(1, MapRequest::Attack { target: poring, repeat: true });
    s.wait(3000);
    s.check();
    println!("attack {:?}", ids(&mut rx));
    assert!(!s.map.monsters.contains_key(&poring));
    let c = &s.player(1).saved.character;
    assert!(c.base_exp + c.job_exp > 0);

    let poring = s.monster(PORING, Pos::new(51, 50));
    let sp = s.player(1).saved.character.sp;
    s.request(1, skill_on(BASH, 10, poring));
    s.wait(1000);
    s.check();
    println!("bash {:?}", ids(&mut rx));
    assert!(!s.map.monsters.contains_key(&poring));
    assert!(s.player(1).saved.character.sp < sp);
}

/// The client walks to a monster by itself and asks once for the blow, when
/// it is close but the server still sees the player walking.
fn attacks_on_the_way(ruleset: Ruleset) {
    for (skill, ms) in [0, BASH].into_iter().flat_map(|skill| [300, 450, 600, 700].map(|ms| (skill, ms))) {
        let mut s = Scene::new(ruleset);
        let mut rx = s.join(1, SWORDMAN, Pos::new(50, 50), &[(1, 9), (BASH, 10)]);
        let poring = s.monster(PORING, Pos::new(56, 50));
        s.map.monsters.get_mut(&poring).unwrap().move_ready = u64::MAX;
        s.request(1, MapRequest::Walk(Pos::new(55, 50)));
        s.wait(ms);
        assert!(s.player(1).walk.is_some());
        all(&mut rx);
        s.request(
            1,
            if skill == 0 { MapRequest::Attack { target: poring, repeat: false } } else { skill_on(skill, 10, poring) },
        );
        s.wait(2000);
        s.check();
        let hurt = s.map.monsters.get(&poring).is_none_or(|m| m.hp < m.max_hp);
        assert!(hurt, "skill {skill} asked for after {ms} ms: {:?}", ids(&mut rx));
    }
}

/// Skills on the ground hit again and again, and their cells end.
/// Guards come and go with their master.
fn guards_come_along(ruleset: Ruleset) {
    const MASTERING: u32 = 1090;
    const PORING: u32 = 1002;
    let mut s = Scene::new(ruleset);
    let _rx = s.join(1, 0, Pos::new(20, 20), &[]);
    let porings = |s: &Scene| s.map.monsters.values().filter(|m| m.mob.id == PORING).count();
    s.monster(PORING, Pos::new(40, 40));
    assert_eq!(porings(&s), 1);
    s.monster(MASTERING, Pos::new(50, 50));
    s.wait(100);
    assert_eq!(porings(&s), 11);
    let master = *s.map.monsters.iter().find(|(_, m)| m.mob.id == MASTERING).unwrap().0;
    s.map.end_slaves(master);
    s.wait(100);
    assert_eq!(porings(&s), 1);
    s.map.order(crate::map::Order::KillMonsters { event: None }, s.now);
    assert!(s.map.monsters.is_empty());
    s.check();
}

#[test]
fn guards_come_along_renewal() {
    guards_come_along(Ruleset::Renewal);
}

#[test]
fn guards_come_along_pre_renewal() {
    guards_come_along(Ruleset::PreRenewal);
}

fn ground_skills(ruleset: Ruleset) {
    const WIZARD: u16 = 9;
    const CRUSADER: u16 = 14;
    const FIRE_WALL: u16 = 18;
    const STORM_GUST: u16 = 89;
    const GRAND_CROSS: u16 = 254;
    const SCORPION: u32 = 1001;
    let program = Scene::new(ruleset).map.program().unwrap();
    for name in super::engine::RESTLESS_CELLS.iter().chain(&super::engine::RESTLESS_SKILLS) {
        assert!(program.constant(name).is_some(), "{name}");
    }
    for (job, skill, level) in [(WIZARD, FIRE_WALL, 5), (WIZARD, STORM_GUST, 10), (CRUSADER, GRAND_CROSS, 10)] {
        let mut s = Scene::new(ruleset);
        let _rx = s.join(1, job, Pos::new(50, 50), &[(skill, level as u8)]);
        // The wall stands beside the place that was asked for.
        let at = if skill == GRAND_CROSS { Pos::new(51, 50) } else { Pos::new(54, 50) };
        let monster = s.monster(SCORPION, at);
        s.map.monsters.get_mut(&monster).unwrap().move_ready = u64::MAX;
        let how = [Value::Int(skill.into()), Value::Int(level.into())];
        if skill == GRAND_CROSS {
            s.map.unit_rule("unit_skilluse_id", 1, &[Value::Int(1), how[0], how[1]]);
        } else {
            s.map.unit_rule(
                "unit_skilluse_pos",
                1,
                &[Value::Int(at.x.into()), Value::Int(at.y.into()), how[0], how[1]],
            );
        }
        let (mut most, mut hits, mut hp) = (0, 0, s.map.monsters[&monster].hp);
        for _ in 0..350 {
            s.wait(100);
            let kind = s.map.engine.kinds.ground;
            let cells = s.map.engine.things.values().filter(|t| t.kind & kind != 0).count();
            most = most.max(cells);
            let left = s.map.monsters.get(&monster).map_or(0, |m| m.hp);
            hits += u32::from(left < hp);
            hp = left;
            if most > 0 && cells == 0 {
                break;
            }
        }
        s.check();
        let cells = s.map.engine.things.len();
        assert!(most > 0 && cells == 0, "skill {skill}: {most} cells, {cells} left, {}", s.why_quiet(1));
        assert!(hits > 0, "skill {skill} never hit");
    }
}

#[test]
fn ground_skills_renewal() {
    on_map_thread(|| ground_skills(Ruleset::Renewal));
}

#[test]
fn ground_skills_pre_renewal() {
    on_map_thread(|| ground_skills(Ruleset::PreRenewal));
}

/// How long the map takes when a crowd casts Storm Gust:
/// `cargo test --release -p rusthena-map storm_cost -- --ignored --nocapture`
#[test]
#[ignore = "measures"]
fn storm_cost() {
    on_map_thread(|| {
        for (casters, monsters) in [(0u32, 60u16), (5, 0), (5, 60), (20, 0), (20, 60)] {
            let mut s = Scene::new(Ruleset::PreRenewal);
            let mut screens: Vec<Packets> = Vec::new();
            for id in 1..=20 {
                screens.push(s.join(id, 9, Pos::new(40 + id as u16 % 5 * 4, 40 + id as u16 / 5 * 4), &[(89, 10)]));
            }
            for i in 0..monsters {
                s.monster(1015, Pos::new(40 + i % 8 * 2, 40 + i / 8 * 2));
            }
            for id in 1..=casters {
                let how = [48, 48, 89, 10].map(Value::Int);
                s.map.unit_rule("unit_skilluse_pos", id, &how);
            }
            let mut spent = Vec::new();
            for _ in 0..180 {
                s.now += 100;
                let begun = std::time::Instant::now();
                s.map.tick(s.now, &mut s.paths);
                spent.push(begun.elapsed().as_micros() as u64);
                screens.iter_mut().for_each(|rx| drop(all(rx)));
            }
            let busiest = spent[100..160].iter().sum::<u64>() / 60;
            spent.sort_unstable();
            println!(
                "{casters} storms, {monsters} monsters: worst {} us, 90% {} us, mean {busiest} us",
                spent[179], spent[162]
            );
        }
    });
}

#[test]
fn attacks_on_the_way_renewal() {
    on_map_thread(|| attacks_on_the_way(Ruleset::Renewal));
}

#[test]
fn attacks_on_the_way_pre_renewal() {
    on_map_thread(|| attacks_on_the_way(Ruleset::PreRenewal));
}

#[test]
fn attacks_renewal() {
    on_map_thread(|| attacks(Ruleset::Renewal));
}

#[test]
fn attacks_pre_renewal() {
    on_map_thread(|| attacks(Ruleset::PreRenewal));
}

/// Uses every skill once, by a player and by a monster, and lists which rules
/// failed. Each part takes every `PARTS`th skill.
fn every_skill(ruleset: Ruleset, part: u16) {
    const PARTS: u16 = 4;
    let mut s = Scene::new(ruleset);
    let mut rx = [s.join(1, SWORDMAN, Pos::new(50, 50), &[]), s.join(2, SWORDMAN, Pos::new(51, 51), &[])];
    let program = s.map.program().unwrap();
    let me = s.map.unit(1).unwrap();
    let allowed = s.map.part(me, "permissions").unwrap();
    s.map.set_entry(allowed, program.constant("PC_PERM_SKILL_UNCONDITIONAL").unwrap() as usize, Value::Int(1));
    let mut seen = std::collections::HashSet::new();
    let mut failed = Vec::new();
    let mut used = 0;
    let (mut refused, mut quiet) = (Vec::new(), Vec::new());
    let mut dummy = 0;
    for id in (1..8000u16).chain(10_000..10_100).filter(|id| id % PARTS == part) {
        let number = Value::Int(id.into());
        let level = s.map.rule("skill_get_max", &mut [number]).int().unwrap_or(0);
        if level == 0 {
            continue;
        }
        let kind = s.map.rule("skill_get_inf", &mut [number]).int().unwrap_or(0);
        // Passive ones cannot be used.
        if kind == 0 {
            continue;
        }
        let npc = s.map.rule("host_skill_name", &mut [number]);
        let npc = s.map.text(npc).starts_with(b"NPC_");
        // Class Change can make a boss of it, which would fight back.
        if s.map.monsters.get(&dummy).is_none_or(|m| m.mob.id != PORING) {
            if s.map.monsters.contains_key(&dummy) {
                println!("{id}: the monster was {}", s.map.monsters[&dummy].mob.name);
                s.map.remove_monster(dummy, rusthena_protocol::server::Vanish::OutOfSight, s.now);
            }
            dummy = s.monster(PORING, Pos::new(50, 51));
        }
        s.map.relocate(dummy, Pos::new(50, 51));
        for id in [1, 2] {
            s.map.relocate(id, Pos::new(49 + id as u16, 49 + id as u16));
            s.map.unit_rule("skill_clear_unitgroup", id, &[]);
            s.map.unit_rule("status_change_clear", id, &[Value::Int(1)]);
            s.map.unit_rule("status_revive", id, &[Value::Int(100), Value::Int(100)]);
            s.map.unit_rule("status_percent_heal", id, &[Value::Int(100), Value::Int(100)]);
        }
        s.map.unit_rule("status_change_clear", dummy, &[Value::Int(1)]);
        let by = if npc { dummy } else { 1 };
        let Some(unit) = s.map.unit(by) else { continue };
        if let Some(ud) = s.map.part(unit, "ud") {
            s.map.set(ud, "canact_tick", Value::Int(0));
            s.map.set(ud, "skilltimer", Value::Int(-1));
        }
        used += 1;
        let level = Value::Int(level);
        if kind & 2 != 0 {
            s.map.unit_rule("unit_skilluse_pos", by, &[Value::Int(52), Value::Int(50), number, level]);
        } else {
            let on = if kind & 4 != 0 {
                by
            } else if kind & 16 != 0 {
                2
            } else if npc {
                1
            } else {
                dummy
            };
            s.map.unit_rule("unit_skilluse_id", by, &[Value::Int(on.into()), number, level]);
        }
        for step in 0..400 {
            s.now += 50;
            s.map.tick(s.now, &mut s.paths);
            let casting = s.map.unit(by).and_then(|u| s.map.part(u, "ud")).map(|ud| s.map.int(ud, "skilltimer"));
            if step > 30 && casting.is_none_or(|timer| timer == -1) {
                break;
            }
        }
        let sent = ids(&mut rx[0]);
        drop(all(&mut rx[1]));
        if sent.iter().any(|p| p == "0110") {
            refused.push(id);
        } else if !sent
            .iter()
            .any(|p| ["09cb", "011a", "01de", "0117", "07fb", "013e", "0b1a", "0983", "043f"].contains(&p.as_str()))
        {
            let why = s.why_quiet(by);
            quiet.push(format!("{id}{}{sent:?} {why}", if npc { "N" } else { "" }));
        }
        for (problem, _) in s.map.game.problems() {
            if is_ours(&problem) && seen.insert(problem.clone()) {
                failed.push(format!("skill {id}: {problem}"));
            }
        }
    }
    for (problem, count) in s.map.game.problems() {
        println!("MISSING {count} {problem}");
    }
    println!("{used} used, {} refused {refused:?}, {} quiet\n{}", refused.len(), quiet.len(), quiet.join("\n"));
    // Nearly all show something, at least why they are refused.
    assert!(quiet.len() < 15);
    assert!(failed.is_empty(), "{used} used, {} problems\n{}", failed.len(), failed.join("\n"));
}

/// Runs every script of items, combos and options once.
fn every_script(ruleset: Ruleset, part: usize) {
    const PARTS: usize = 4;
    let mut s = Scene::new(ruleset);
    let mut rx = s.join(1, SWORDMAN, Pos::new(50, 50), &[(BASH, 10)]);
    let scripts = s.map.game.rules.as_ref().unwrap().scripts.len();
    let before = s.map.game.problems().len();
    for at in (part..scripts).step_by(PARTS) {
        s.map.rule("host_item", &mut [Value::Int(0)]);
        s.map.with_rules(|map| map.run_rule_script(at as i64 + 1, 1));
        if at % 64 == part {
            s.now += 50;
            s.map.tick(s.now, &mut s.paths);
            s.map.unit_rule("status_revive", 1, &[Value::Int(100), Value::Int(100)]);
        }
        drop(all(&mut rx));
    }
    let problems = s.map.game.problems();
    let bad: Vec<_> = problems.iter().filter(|(p, _)| is_ours(p)).collect();
    assert!(
        bad.is_empty(),
        "{before}, {} problems\n{}",
        bad.len(),
        bad.iter().map(|b| format!("BAD {} {}", b.1, b.0)).collect::<Vec<_>>().join("\n")
    );
}

/// Tests have little stack; map threads have a lot.
pub(super) fn on_map_thread(run: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(crate::worker::STACK).spawn(run).unwrap();
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

macro_rules! sweeps {
    ($($name:ident: $ruleset:ident $part:literal,)*) => {
        $(#[test] fn $name() { on_map_thread(|| every_skill(Ruleset::$ruleset, $part)); })*
    };
}
sweeps! {
    every_skill_renewal_0: Renewal 0,
    every_skill_renewal_1: Renewal 1,
    every_skill_renewal_2: Renewal 2,
    every_skill_renewal_3: Renewal 3,
    every_skill_pre_renewal_0: PreRenewal 0,
    every_skill_pre_renewal_1: PreRenewal 1,
    every_skill_pre_renewal_2: PreRenewal 2,
    every_skill_pre_renewal_3: PreRenewal 3,
}

macro_rules! script_sweeps {
    ($($name:ident: $ruleset:ident $part:literal,)*) => {
        $(#[test] fn $name() { on_map_thread(|| every_script(Ruleset::$ruleset, $part)); })*
    };
}
script_sweeps! {
    every_script_renewal_0: Renewal 0,
    every_script_renewal_1: Renewal 1,
    every_script_renewal_2: Renewal 2,
    every_script_renewal_3: Renewal 3,
    every_script_pre_renewal_0: PreRenewal 0,
    every_script_pre_renewal_1: PreRenewal 1,
    every_script_pre_renewal_2: PreRenewal 2,
    every_script_pre_renewal_3: PreRenewal 3,
}

#[test]
#[ignore = "a list to read"]
fn inventory() {
    let game = game(Ruleset::Renewal);
    let rules = game.rules.as_ref().unwrap();
    let program = &rules.program;
    let own = |name: &str| crate::script::is_known(rusthena_script::Symbol::new(name));
    let line = |kind: &str, name: &str, rule: &str| {
        let gaps = program.gaps(rule);
        println!(
            "{kind}\t{name}\t{rule}\t{}\tF:{}\tX:{}\tN:{}",
            program.has(rule),
            gaps.functions.into_iter().collect::<Vec<_>>().join(","),
            gaps.fields.into_iter().collect::<Vec<_>>().join(","),
            gaps.names.into_iter().collect::<Vec<_>>().join(",")
        );
    };
    for (name, value) in &*rules.commands {
        let Value::Function(rule) = value else { continue };
        let name = name.name().to_string();
        line(if own(&name) { "own" } else { "rule" }, &name, program.text(*rule));
    }
    let source = std::fs::read_to_string("../../rules/map/atcommand.cpp").unwrap();
    for part in source.split("\nACMD_FUNC(").skip(1) {
        let name = part.split(')').next().unwrap();
        line("at", name, &format!("atcommand_{name}"));
    }
    for (user, gaps) in program.direct_gaps() {
        let all: Vec<_> = gaps
            .functions
            .into_iter()
            .map(|f| f + "()")
            .chain(gaps.fields.into_iter().map(|f| format!(".{f}")))
            .chain(gaps.names)
            .collect();
        println!("direct\t{user}\t{}", all.join(" "));
    }
    for (name, error) in program.skipped() {
        println!("skipped\t{name}\t{error}");
    }
}

/// Skills have the elements of the tables, which they lost once.
#[test]
fn skills_have_elements() {
    on_map_thread(|| {
        let mut s = Scene::new(Ruleset::PreRenewal);
        // Fire bolt, cold bolt, lightning bolt and heal.
        for (skill, element) in [(19, "ELE_FIRE"), (14, "ELE_WATER"), (20, "ELE_WIND"), (28, "ELE_HOLY")] {
            let found = s.map.rule("skill_get_ele", &mut [Value::Int(skill), Value::Int(1)]).int().unwrap();
            assert_eq!(Some(found), s.map.program().unwrap().constant(element), "skill {skill}");
        }
    });
}

/// After a crash in the middle of a rule, the map goes on and still saves.
#[test]
fn goes_on_after_a_crash() {
    on_map_thread(|| {
        let mut s = Scene::new(Ruleset::Renewal);
        s.join(1, SWORDMAN, Pos::new(50, 50), &[]);
        let zeny = |s: &Scene| s.map.players[&1].saved.character.zeny;
        let crash = std::panic::AssertUnwindSafe(|| s.map.with_rules(|_| panic!("on purpose")));
        assert!(std::panic::catch_unwind(crash).is_err());
        s.map.recover();
        let before = zeny(&s);
        let gain = [Value::Int(5), Value::Int(0), Value::Int(0)];
        s.map.unit_rule("pc_getzeny", 1, &gain);
        assert_eq!(zeny(&s), before + 5);
        assert!(s.map.leave(1, rusthena_protocol::server::Vanish::LoggedOut).is_some());
    });
}

#[test]
fn knows_the_commands() {
    let game = game(Ruleset::Renewal);
    let rules = game.rules.as_ref().unwrap();
    assert!(rules.at_commands.len() > 300, "{:?}", rules.at_commands);
}
