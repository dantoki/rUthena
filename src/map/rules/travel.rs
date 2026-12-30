//! Monsters that go to another map, and players whose clone appears on one.

use rusthena_cpp::{Json, Obj, Value};
use rusthena_data::Mob;
use rusthena_protocol::Pos;

use std::sync::Arc;

use crate::clif::{ClientLink, Outbox};
use crate::map::{Effect, Map, Order};
use crate::pc::{Player, Saved, Stack};

/// Where monsters go when they come back: the map and the place of their
/// spawn line there.
pub(crate) type Home = (String, usize);

/// A monster on its way to another map.
#[derive(Debug, Clone)]
pub struct Traveller {
    id: u32,
    mob: Arc<Mob>,
    name: String,
    level: u16,
    pos: Pos,
    event: Option<Arc<str>>,
    home: Option<Home>,
    loot: Vec<Stack>,
    /// The rules' `host_traveller`.
    record: Json,
}

impl Map {
    /// Hands a monster that the rules just took off this map to another one.
    pub(super) fn send_monster(&mut self, id: u32, map: u16, pos: Pos) -> bool {
        let Some(name) = self.game.map_name(map).filter(|name| self.game.has_map(name)) else { return false };
        let Some(unit) = self.engine.units.get(&id).map(|u| u.object) else { return false };
        let record = self.pack(unit, "host_traveller", "host_pack_traveller");
        let shown = self.get(unit, "name");
        let shown = String::from_utf8_lossy(&self.text(shown)).into_owned();
        let Some(monster) = self.engine.limbo.remove(&id) else { return false };
        self.count_out(&monster);
        self.forget_monster(id);
        self.game.whereabouts.set(id, map);
        let traveller = Traveller {
            id,
            name: shown,
            level: monster.level,
            pos,
            home: monster.home.or_else(|| Some((self.name.clone(), monster.spawn?))),
            event: monster.event,
            loot: monster.loot,
            mob: monster.mob,
            record,
        };
        self.effects.push(Effect::Order { map: name, order: Order::Arrive(Box::new(traveller)) });
        true
    }

    /// Puts a monster from another map on this one.
    pub(crate) fn receive_monster(&mut self, from: Traveller, now: u64) {
        let Traveller { id, mob, name, level, pos, event, home, loot, record } = from;
        let pos = self.cells.nearest_walkable(pos).unwrap_or(pos);
        let (own, home) = match home {
            Some((map, at)) if map == self.name => (Some(at), None),
            home => (None, home),
        };
        // Its line may have gone meanwhile.
        let own = own.filter(|at| self.spawns.get(*at).is_some_and(|s| s.mob.id == mob.id));
        self.put_new_monster(id, mob, name, level, pos, event, own, now);
        if let Some(monster) = self.monsters.get_mut(&id) {
            (monster.home, monster.loot) = (home, loot);
        }
        self.with_rules(|map| {
            let Some(unit) = map.unit(id) else { return };
            map.unpack(unit, "host_traveller", "host_unpack_traveller", &record);
            map.adopt(id, unit);
            map.reread_monster(id);
        });
        self.show_spawn(id);
    }

    /// What a clone of this player on another map needs to know.
    pub(crate) fn model(&mut self, id: u32) -> Option<Saved> {
        self.with_rules(|map| {
            let unit = map.unit(id)?;
            let (mut status, mut session) = map.describe(unit)?;
            // Nobody there may take it for the player.
            const OTHERS: [&str; 6] = ["clan_id", "pet_id", "hom_id", "mer_id", "ele_id", "partner_id"];
            const SPHERES: [&str; 6] =
                ["spiritball", "spiritcharm", "spiritcharm_type", "soulball", "servantball", "abyssball"];
            if let Some(character) = status.get_mut("character").and_then(Json::as_object_mut) {
                character.retain(|name, _| !OTHERS.contains(&name.as_str()));
            }
            session["state"] = Json::Null;
            if let Some(session) = session.get_mut("session").and_then(Json::as_object_mut) {
                session.retain(|name, _| SPHERES.contains(&name.as_str()));
            }
            let program = map.program()?;
            let skills = map.learned(&program, unit)?;
            let player = map.players.get(&id)?;
            let mut character = player.saved.character.clone();
            (character.party, character.guild) = (0, 0);
            Some(Saved {
                character,
                pos: player.pos(),
                inventory: player.saved.inventory.clone(),
                skills,
                status,
                session,
                group: player.saved.group,
                ..Saved::default()
            })
        })
    }

    /// Lets the rules find a player who is on another map while this runs.
    /// Nothing of it is kept.
    pub(crate) fn with_model<T>(&mut self, model: Saved, act: impl FnOnce(&mut Self) -> T) -> T {
        let id = model.character.account_id;
        if self.players.contains_key(&id) {
            return act(self);
        }
        self.with_rules(|map| {
            let before = (map.engine.to_hub.len(), map.engine.records.len(), map.effects.len());
            map.players.insert(id, Player::new(model, ClientLink::new(0, Outbox::new().0)));
            let unit = map.unit(id);
            map.effects.truncate(before.2);
            let result = act(map);
            map.engine.to_hub.truncate(before.0);
            map.engine.records.truncate(before.1);
            let engine = &mut map.engine;
            for list in [
                &mut engine.saves,
                &mut engine.fresh,
                &mut engine.touched_items,
                &mut engine.outdated,
                &mut engine.changed,
                &mut engine.talks,
            ] {
                list.retain(|other| *other != id);
            }
            engine.units.remove(&id);
            engine.sides.remove(&id);
            engine.marked.remove(&id);
            map.players.remove(&id);
            map.drop_timers(id);
            if let Some(unit) = unit {
                map.free(unit);
            }
            result
        })
    }

    /// The kind of a clone, which no table has.
    pub(super) fn kind_of_clone(&mut self, unit: Obj) -> Option<Arc<Mob>> {
        let id = u32::try_from(self.int(unit, "mob_id")).ok()?;
        if !self.rule("host_is_clone", &mut [Value::Obj(unit)]).truth() {
            return None;
        }
        let db = self.part(unit, "db")?;
        let status = self.part(db, "status")?;
        let weapon = self.part(status, "rhw")?;
        let name = self.get(db, "name");
        let name = String::from_utf8_lossy(&self.text(name)).into_owned();
        let small = |v: i64| v.clamp(0, u16::MAX.into()) as u16;
        let stats = ["str", "agi", "vit", "int_", "dex", "luk"].map(|stat| small(self.int(status, stat)));
        let mut read = |name: &str| self.int(status, name);
        let mob = Mob {
            id,
            hp: read("max_hp").clamp(1, u32::MAX.into()) as u32,
            stats,
            size: read("size") as u8,
            race: read("race") as u8,
            element: read("def_ele") as u8,
            element_level: read("ele_lv") as u8,
            speed: small(read("speed")),
            attack_delay: small(read("adelay")),
            attack_motion: small(read("amotion")),
            damage_motion: small(read("dmotion")),
            mode: read("mode") as u32,
            level: small(self.int(db, "lv")),
            skill_range: small(self.int(db, "range2")),
            chase_range: small(self.int(db, "range3")),
            attack_range: small(self.int(weapon, "range")),
            aegis: name.clone(),
            name,
            ..Mob::default()
        };
        Some(Arc::new(mob))
    }
}
