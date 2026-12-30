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
        let (npcs, _) = Npcs::build(&data, |map| map == MAP);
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
        let wave = Wave { name: mob.name.clone(), mob, count: 1, area: (pos, pos), event: None };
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
        if !s.map.monsters.contains_key(&dummy) {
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
            quiet.push(format!("{id}{}{sent:?}", if npc { "N" } else { "" }));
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
