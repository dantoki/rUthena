//! What fights and status effects lead to, with the numbers players see.

use rusthena_cpp::Value;
use rusthena_data::Ruleset;
use rusthena_protocol::Pos;
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::server::{Character, Vanish};

use super::tests::{MAP, SWORDMAN, Scene, TOWN, all, on_map_thread};
use crate::pc::{Saved, Stack};

const SWORD: u32 = 1101;
const SHIRT: u32 = 2301;
/// Gives strength.
const RING: u32 = 2601;
/// Together they give one more strength than the ears alone.
const HELMET: u32 = 5653;
const EARS: u32 = 5068;
const BAPHOMET: u32 = 1039;
const RIGHT_HAND: u32 = 2;
const ARMOR: u32 = 16;
const ACCESSORY: u32 = 8;
const HEAD_TOP: u32 = 256;
const HEAD_MID: u32 = 512;

fn both(run: fn(Ruleset)) {
    on_map_thread(move || {
        run(Ruleset::Renewal);
        run(Ruleset::PreRenewal);
    });
}

fn fighter(id: u32, pos: Pos, items: &[u32]) -> Saved {
    let character = Character {
        id: id + 1000,
        account_id: id,
        name: format!("Player{id}").into_bytes(),
        hp: 5000,
        sp: 500,
        job: SWORDMAN,
        base_level: 90,
        job_level: 50,
        stats: [90, 50, 50, 50, 50, 20],
        ..Character::default()
    };
    let inventory = items.iter().map(|item| Some(Stack::new(*item, 1))).collect();
    Saved { character, pos, inventory, home_map: TOWN.into(), home: Pos::new(30, 30), ..Saved::default() }
}

impl Scene {
    /// Starts a status effect like a skill does.
    fn effect(&mut self, id: u32, name: &str, value: i64, ms: i64) {
        let program = self.map.program().unwrap();
        let flags = program.constant("SCSTART_NOAVOID").unwrap() | program.constant("SCSTART_NOTICKDEF").unwrap();
        let kind = program.constant(name).unwrap();
        let unit = Value::Obj(self.map.unit(id).unwrap());
        let mut args = vec![unit, unit];
        args.extend([kind, 10_000, value, 0, 0, 0, ms, flags].map(Value::Int));
        self.map.rule("status_change_start", &mut args);
    }

    fn effects(&mut self, id: u32) -> Vec<i64> {
        let object = self.map.unit(id).unwrap();
        self.map.export(id, object);
        self.player(id).saved.effects.iter().map(|e| e[0]).collect()
    }

    fn strength(&mut self, id: u32) -> i32 {
        self.player(id).stats.fighter.stats[0]
    }
}

#[test]
fn equipment_changes_what_a_player_can_do() {
    both(|ruleset| {
        let mut s = Scene::on(MAP, ruleset, &[]);
        let _rx = s.join_as(fighter(1, Pos::new(50, 50), &[SWORD, SHIRT, RING]));
        s.wait(100);
        let bare = s.player(1).stats.derived;
        let strength = s.strength(1);
        for (slot, location) in [(0, RIGHT_HAND), (1, ARMOR), (2, ACCESSORY)] {
            s.request(1, MapRequest::Equip { slot, location });
            s.wait(100);
            assert_ne!(s.player(1).stack(slot).unwrap().worn, 0, "{ruleset:?} slot {slot}");
        }
        let armed = s.player(1).stats.derived;
        let sum = |pair: (u16, u16)| pair.0 + pair.1;
        assert!(sum(armed.attack) > sum(bare.attack), "{ruleset:?} {:?} {:?}", armed.attack, bare.attack);
        assert!(sum(armed.defense) > sum(bare.defense), "{ruleset:?} {:?} {:?}", armed.defense, bare.defense);
        assert!(s.strength(1) > strength, "{ruleset:?} the ring does nothing");
        for slot in 0..3 {
            s.request(1, MapRequest::Unequip { slot });
            s.wait(100);
        }
        assert_eq!(format!("{:?}", s.player(1).stats.derived), format!("{bare:?}"), "{ruleset:?}");
        assert_eq!(s.strength(1), strength);
        s.check();
    });
}

/// Among them the later ones, of which rAthena's lists know nothing.
#[test]
fn every_kind_of_weapon_hits() {
    both(|ruleset| {
        const ASSASSIN: u16 = 12;
        const GUNSLINGER: u16 = 24;
        const NINJA: u16 = 25;
        const PORING: u32 = 1002;
        const BOTH_HANDS: u32 = 34;
        const AMMO: u32 = 0x8000;
        let mut s = Scene::on(MAP, ruleset, &[]);
        let grenades = if ruleset == Ruleset::Renewal { 13200 } else { 13203 };
        let weapons = [
            (SWORDMAN, SWORD, RIGHT_HAND, 0),
            (ASSASSIN, 1250, BOTH_HANDS, 0),
            (GUNSLINGER, 13100, RIGHT_HAND, 13200),
            (GUNSLINGER, 13150, BOTH_HANDS, 13200),
            (GUNSLINGER, 13154, BOTH_HANDS, 13200),
            (GUNSLINGER, 13157, BOTH_HANDS, 13200),
            (GUNSLINGER, 13160, BOTH_HANDS, grenades),
            (NINJA, 13300, BOTH_HANDS, 0),
        ];
        for (id, (job, weapon, location, ammo)) in (1..).zip(weapons) {
            let mut saved = fighter(id, Pos::new(50, 50), &[weapon]);
            saved.character.job = job;
            if ammo > 0 {
                saved.inventory.push(Some(Stack::new(ammo, 100)));
            }
            let mut rx = s.join_as(saved);
            s.wait(100);
            s.request(id, MapRequest::Equip { slot: 0, location });
            if ammo > 0 {
                s.request(id, MapRequest::Equip { slot: 1, location: AMMO });
            }
            s.wait(100);
            assert_ne!(s.player(id).stack(0).unwrap().worn, 0, "{ruleset:?} {weapon} is not worn");
            super::tests::ids(&mut rx);
            let poring = s.monster(PORING, Pos::new(51, 50));
            s.request(id, MapRequest::Attack { target: poring, repeat: true });
            s.wait(5000);
            s.check();
            let left = s.map.monsters.get(&poring).map(|m| m.hp);
            assert!(
                left.is_none_or(|hp| hp < 50),
                "{ruleset:?} {weapon} does not hurt, {left:?} {:?}",
                super::tests::ids(&mut rx)
            );
        }
    });
}

/// Two items that are worth more together.
#[test]
fn combos_give_their_bonus() {
    both(|ruleset| {
        let mut s = Scene::on(MAP, ruleset, &[]);
        let _rx = s.join_as(fighter(1, Pos::new(50, 50), &[HELMET, EARS]));
        s.wait(100);
        let bare = s.strength(1);
        s.request(1, MapRequest::Equip { slot: 1, location: HEAD_MID });
        s.wait(100);
        assert_eq!(s.strength(1), bare + 1, "{ruleset:?}");
        s.request(1, MapRequest::Equip { slot: 0, location: HEAD_TOP });
        s.wait(100);
        assert_eq!(s.strength(1), bare + 2, "{ruleset:?}");
        s.request(1, MapRequest::Unequip { slot: 0 });
        s.wait(100);
        assert_eq!(s.strength(1), bare + 1, "{ruleset:?}");
        s.check();
    });
}

/// The tables of a job end at its highest level.
#[test]
fn players_may_be_above_the_level_of_their_job() {
    both(|ruleset| {
        let mut s = Scene::on(MAP, ruleset, &[]);
        let mut saved = fighter(1, Pos::new(50, 50), &[]);
        saved.character.base_level = 210;
        saved.character.job_level = 80;
        let _rx = s.join_as(saved);
        s.wait(100);
        assert!(s.player(1).saved.character.max_hp > 0, "{ruleset:?}");
        s.check();
    });
}

/// How much two seconds of hitting take from another player.
fn wound(ruleset: Ruleset, flags: &[&str]) -> u32 {
    let mut s = Scene::on(MAP, ruleset, flags);
    let _rx = [1, 2].map(|id| s.join_as(fighter(id, Pos::new(49 + id as u16, 50), &[])));
    // New arrivals cannot be hit for a while.
    s.wait(6000);
    let before = s.player(2).saved.character.hp;
    s.request(1, MapRequest::Attack { target: 2, repeat: true });
    s.wait(2000);
    s.check();
    before.saturating_sub(s.player(2).saved.character.hp)
}

#[test]
fn players_only_hurt_each_other_where_it_is_allowed() {
    both(|ruleset| {
        assert_eq!(wound(ruleset, &[]), 0, "{ruleset:?}");
        assert!(wound(ruleset, &["pvp"]) > 0, "{ruleset:?}");
    });
}

#[test]
fn monsters_kill_and_the_dead_return() {
    both(|ruleset| {
        let mut s = Scene::on(TOWN, ruleset, &[]);
        let mut rx = s.join_as(fighter(1, Pos::new(50, 50), &[]));
        let boss = s.monster(BAPHOMET, Pos::new(53, 50));
        let mut seconds = 0;
        while !s.player(1).is_dead() {
            s.wait(1000);
            seconds += 1;
            assert!(seconds < 120, "{ruleset:?} it does not attack");
        }
        let vanished = |p: &[u8]| p[..2] == [0x80, 0] && p[2..6] == 1u32.to_le_bytes() && p[6] == Vanish::Died as u8;
        assert!(all(&mut rx).iter().any(|p| vanished(p)), "{ruleset:?} the client was not told");
        // The dead do nothing.
        let (hp, place) = (s.map.monsters[&boss].hp, s.player(1).pos());
        s.request(1, MapRequest::Attack { target: boss, repeat: true });
        s.request(1, MapRequest::Walk(Pos::new(60, 60)));
        s.wait(1000);
        assert!(s.map.monsters[&boss].hp >= hp);
        assert_eq!(s.player(1).pos(), place, "{ruleset:?} a dead player walks");
        // At once, as there is no other map to go to and the boss still stands here.
        s.request(1, MapRequest::Respawn);
        let there = s.map.players.get(&1).is_none_or(|p| !p.is_dead());
        assert!(there, "{ruleset:?} still dead");
        s.check();
    });
}

#[test]
fn effects_go_along_to_the_next_map() {
    both(|ruleset| {
        let mut town = Scene::on(TOWN, ruleset, &[]);
        let mut field = Scene::on(MAP, ruleset, &[]);
        let _rx = town.join_as(fighter(1, Pos::new(50, 50), &[]));
        town.wait(100);
        let (strength, max) = (town.strength(1), town.player(1).saved.character.max_hp);
        town.effect(1, "SC_BLESSING", 10, 100_000);
        town.effect(1, "SC_INCMHPRATE", 50, 100_000);
        town.wait(100);
        let blessed = town.strength(1);
        assert_eq!(blessed, strength + 10, "{ruleset:?}");
        let raised = town.player(1).saved.character.max_hp;
        assert!(raised > max * 14 / 10, "{ruleset:?} {max} {raised}");
        town.map.unit_rule("status_percent_heal", 1, &[Value::Int(100), Value::Int(100)]);
        town.wait(100);
        assert_eq!(town.player(1).saved.character.hp, raised, "{ruleset:?}");

        // Twenty seconds pass before and after the change.
        town.wait(20_000);
        let player = town.map.leave(1, Vanish::OutOfSight).unwrap();
        field.now = town.now;
        field.map.enter(player, field.now);
        field.request(1, MapRequest::Loaded);
        field.wait(100);
        assert_eq!(field.strength(1), blessed, "{ruleset:?} the blessing is gone");
        assert_eq!(field.player(1).saved.character.max_hp, raised, "{ruleset:?}");
        assert_eq!(field.player(1).saved.character.hp, raised, "{ruleset:?} the way cost health");
        field.wait(70_000);
        assert_eq!(field.effects(1).len(), 2, "{ruleset:?}");
        field.wait(11_000);
        assert_eq!(field.effects(1), [0; 0], "{ruleset:?} they never end");
        assert_eq!(field.strength(1), strength, "{ruleset:?}");
        let c = &field.player(1).saved.character;
        assert_eq!((c.max_hp, c.hp), (max, max), "{ruleset:?}");
        town.check();
    });
}

/// The skills a player can learn are remembered for all who are alike.
#[test]
fn remembered_skill_trees_are_the_right_ones() {
    both(|ruleset| {
        let mut s = Scene::on(MAP, ruleset, &[]);
        let known = |s: &mut Scene, id: u32| {
            let object = s.map.unit(id).unwrap();
            let status = s.map.part(object, "status").unwrap();
            let list = s.map.part(status, "skill").unwrap();
            let program = s.map.program().unwrap();
            s.map.tree_skills(&program, list).unwrap()
        };
        let mut before = Vec::new();
        for (round, job) in [(0, SWORDMAN), (1, 0), (2, 2), (3, SWORDMAN), (4, 0), (5, 2)] {
            let id = round + 1;
            let mut saved = fighter(id, Pos::new(50, 50), &[]);
            saved.character.job = job;
            saved.character.job_level = if job == 0 { 10 } else { 50 };
            saved.skills = vec![crate::pc::Skill { id: 1, level: 9, flag: 0 }];
            let _rx = s.join_as(saved);
            s.wait(20);
            let all = known(&mut s, id);
            assert!(all.len() > 1 || job == 0, "{ruleset:?} {job} {all:?}");
            before.push(all);
        }
        assert_eq!(before[..3], before[3..], "{ruleset:?}");
        assert_ne!(before[0], before[1]);
        assert_ne!(before[0], before[2]);
        // Without the memory it comes to the same.
        let program = s.map.program().unwrap();
        for id in 1..=3 {
            let object = s.map.unit(id).unwrap();
            program.call(&mut s.map, "pc_calc_skilltree", &mut [Value::Obj(object)]).unwrap();
            assert_eq!(known(&mut s, id), before[id as usize - 1], "{ruleset:?}");
        }
        s.check();
    });
}
