//! Where the map and the rules meet: walking, monsters, death and requests.

use rusthena_cpp::{Node, Obj, Value};
use rusthena_plugins::Hook;
use rusthena_protocol::Pos;
use rusthena_protocol::{play, server};

use crate::map::{Effect, Floor, Map, Order, step_time};
use crate::path::PathFinder;
use crate::pc::{Player, Walk};
use crate::talk::{Event, Running};

type Line = (i64, i64, i64, i64);

/// Time that is left of a walk.
fn left(walk: &Walk, speed: u16, now: u64) -> u64 {
    let rest = walk.path.get(walk.done + 1..).unwrap_or_default();
    walk.due.saturating_sub(now) + rest.iter().map(|d| step_time(speed, *d)).sum::<u64>()
}

impl Map {
    /// Players and monsters move by the map, all others by the rules.
    pub(crate) fn is_native(&self, id: u32) -> bool {
        self.players.contains_key(&id) || self.monsters.contains_key(&id)
    }

    pub(crate) fn with_paths<T>(&mut self, act: impl FnOnce(&mut Self, &mut PathFinder) -> T) -> T {
        let mut paths = self.engine.paths.take().unwrap_or_default();
        let result = act(self, &mut paths);
        self.engine.paths = Some(paths);
        result
    }

    /// The rules let a unit walk. A player who cannot go yet does so later.
    pub(crate) fn walk_natively(&mut self, id: u32, to: Pos) -> bool {
        let now = self.clock;
        if let Some(player) = self.players.get_mut(&id) {
            if now < player.move_ready {
                player.resume = Some(to);
                return true;
            }
            self.with_paths(|map, paths| map.walk(id, to, now, paths));
            return self.players.get(&id).is_some_and(|p| p.walk.is_some());
        }
        let Some(from) = self.monsters.get(&id).map(|m| m.pos) else { return false };
        let Some(path) = self.with_paths(|map, paths| paths.walk(&map.cells, from, to)) else { return false };
        self.start_monster(id, path, to, now);
        true
    }

    /// Returns whether the unit was walking.
    pub(crate) fn stop_natively(&mut self, id: u32) -> bool {
        if let Some(player) = self.players.get_mut(&id) {
            let walked = player.walk.is_some();
            self.stop_walk(id);
            return walked;
        }
        let Some(monster) = self.monsters.get_mut(&id) else { return false };
        if monster.walk.take().is_none() {
            return false;
        }
        let pos = monster.pos;
        self.show(pos, 0, &server::stopped(id, pos));
        true
    }

    /// Keeps a unit from walking until then.
    pub(crate) fn hold(&mut self, id: u32, until: u64) {
        if let Some(player) = self.players.get_mut(&id) {
            player.move_ready = until;
        } else if let Some(monster) = self.monsters.get_mut(&id) {
            monster.move_ready = until;
        }
    }

    pub(crate) fn walk_time(&self, id: u32) -> u64 {
        let of = |walk: &Option<Walk>, speed| walk.as_ref().map_or(0, |w| left(w, speed, self.clock));
        match self.players.get(&id) {
            Some(p) => of(&p.walk, p.saved.character.speed),
            None => self.monsters.get(&id).map_or(0, |m| of(&m.walk, m.speed)),
        }
    }

    /// A skill or blow puts a unit on another cell. The rules tell the clients.
    pub(crate) fn relocate(&mut self, id: u32, to: Pos) {
        let now = self.clock;
        if let Some(player) = self.players.get_mut(&id) {
            let from = std::mem::replace(&mut player.saved.pos, to);
            player.walk = None;
            player.resume = None;
            if !player.loaded {
                return;
            }
            self.player_grid.shift(id, from, to);
            self.update_sight(id, from, to, now);
            self.show_things(id, Some(from), to);
            self.touch(id);
        } else if let Some(monster) = self.monsters.get_mut(&id) {
            let from = std::mem::replace(&mut monster.pos, to);
            monster.walk = None;
            self.monster_grid.shift(id, from, to);
            self.monster_sight(id, from, to, now);
        }
    }

    /// The rules put a monster on the map: a new one, or one they took off.
    pub(crate) fn put_monster(&mut self, id: u32, unit: Obj, pos: Pos) {
        if let Some(mut monster) = self.engine.limbo.remove(&id) {
            monster.pos = pos;
            monster.walk = None;
            self.monster_grid.add(id, pos);
            self.monsters.insert(id, monster);
            self.push(id);
            return;
        }
        if self.monsters.contains_key(&id) {
            return;
        }
        self.engine.newborn.remove(&id);
        let mob = u32::try_from(self.int(unit, "mob_id")).ok().and_then(|mob| self.game.data.mobs.get(mob)).cloned();
        let mob = mob.or_else(|| self.kind_of_clone(unit));
        let Some(mob) = mob else { return };
        let name = self.get(unit, "name");
        let name = String::from_utf8_lossy(&self.text(name)).into_owned();
        let level = self.int(unit, "level").clamp(1, u16::MAX.into()) as u16;
        let event = self.get(unit, "npc_event");
        let event = String::from_utf8_lossy(&self.text(event)).into_owned();
        let event = Some(event).filter(|e| !e.is_empty()).map(Into::into);
        let name = if name.is_empty() { mob.name.clone() } else { name };
        self.put_new_monster(id, mob, name, level, pos, event, None, self.clock);
        self.adopt(id, unit);
    }

    /// What a monster does as soon as it appears, such as calling its guards.
    pub(crate) fn spawned(&mut self, id: u32, class: u32) {
        let casts = match self.engine.casts_on_spawn.get(&class) {
            Some(casts) => *casts,
            None => {
                let casts = self.rule("host_casts_on_spawn", &mut [Value::Int(class.into())]).truth();
                self.engine.casts_on_spawn.insert(class, casts);
                casts
            }
        };
        let ground = self.engine.kinds.ground;
        if casts || self.engine.things.values().any(|t| t.kind & ground != 0) {
            self.unit_rule("host_spawned", id, &[]);
        }
    }

    /// The guards of a monster go when a script removes it.
    pub(crate) fn end_slaves(&mut self, id: u32) {
        let Some(unit) = self.engine.units.get(&id).map(|u| u.object) else { return };
        if self.monsters.contains_key(&id) && self.int(unit, "can_summon") != 0 {
            self.unit_rule("mob_deleteslave", id, &[]);
        }
    }

    /// Ends what the rules know of a monster that the map removes.
    pub(crate) fn forget_monster(&mut self, id: u32) {
        if self.engine.units.remove(&id).is_some() {
            self.drop_timers(id);
        }
    }

    /// The rules have given out experience and loot; the rest is ours.
    pub(crate) fn monster_died(&mut self, id: u32, killer: u32) {
        let Some(monster) = self.take_monster(id) else { return };
        let now = self.clock;
        self.count_out(&monster);
        self.schedule_respawn(&monster, now);
        for stack in monster.loot {
            self.drop_item(Floor { stack, pos: monster.pos, owners: vec![] }, now);
        }
        if let Some(player) = self.players.get_mut(&killer) {
            player.killed = monster.mob.id;
        }
        self.after(Hook::AfterDeath, &[id, killer], "");
    }

    /// The number of a new instance, or why there is none.
    pub(super) fn make_instance(&mut self, order: crate::dungeon::Order) -> Result<u32, i64> {
        const FULL: i64 = -4;
        let rules = self.game.rules.clone().ok_or(FULL)?;
        let worker = self.game.map_info(&self.name, |m| m.worker).unwrap_or(crate::worker::FIRST);
        let now = chrono::Utc::now().timestamp();
        let dungeon = self.game.dungeons.add(order, worker, now, &rules.maps, || self.game.new_id())?;
        self.effects.push(Effect::OpenInstance(dungeon.id));
        Ok(dungeon.id)
    }

    /// `Name::OnLabel` with a player attached.
    pub(crate) fn run_event_named(&mut self, player: Option<u32>, name: &str) {
        let game = self.game.clone();
        let Some((npc, label)) = game.npc_event(name) else { return };
        let event = Event { npc: npc.clone(), label };
        match player.filter(|id| self.players.contains_key(id)) {
            Some(id) => self.player_event(id, event),
            None if npc.map != self.name && self.game.has_map(&npc.map) => {
                let order = Order::Event { npc: npc.id, label };
                self.effects.push(Effect::Order { map: npc.map.clone(), order });
            }
            None => self.events.push_back(event),
        }
    }

    // Requests

    /// Puts a packet where the rules read it.
    pub(crate) fn fill_packet(&mut self, packet: &[u8]) {
        let Some(program) = self.program() else { return };
        let Ok(Value::Obj(buffer)) = program.global(self, "packet_in") else { return };
        if let Some(Node::List { values, .. }) = self.engine.state.store.node_mut(buffer) {
            *values = packet.iter().map(|b| Value::Int((*b).into())).collect();
        }
    }

    /// Lets the rules answer a packet the map has no part in.
    pub(crate) fn rule_request(&mut self, id: u32, packet: &[u8], now: u64) {
        let Some(command) = packet.first_chunk::<2>().map(|b| u16::from_le_bytes(*b)) else { return };
        self.clock = now;
        self.with_rules(|map| {
            let Some(unit) = map.unit(id) else { return };
            map.fill_packet(packet);
            let known = map.rule("host_packet", &mut [Value::Obj(unit), Value::Int(command.into())]).truth();
            if !known && map.game.note_problem(&format!("packet {command:#06x} is not supported")) {
                tracing::debug!("packet {command:#06x} is not supported");
            }
            // Handlers change items in many ways.
            map.engine.touched_items.push(id);
        });
    }

    /// Walking by request, unless a skill or status effect forbids it.
    /// Returns whether the rules took care of it.
    pub(crate) fn walk_by_rules(&mut self, id: u32, to: Pos) -> bool {
        self.has_rules() && {
            self.unit_rule("host_walk", id, &[Value::Int(to.x.into()), Value::Int(to.y.into())]);
            true
        }
    }

    /// Whether a monster may start to walk.
    pub(crate) fn may_move(&mut self, id: u32) -> bool {
        !self.engine.units.contains_key(&id) || self.unit_rule("unit_can_move", id, &[]).truth()
    }

    /// What the rules do when a player has loaded the map.
    pub(crate) fn arrived(&mut self, id: u32, first: bool) {
        if self.has_rules() {
            self.unit_rule("host_arrive", id, &[first.into()]);
        }
    }

    // Shapes

    /// Whether `skill_wall_check` is on.
    pub(crate) fn wall_check(&self) -> bool {
        self.engine.wall_check
    }

    /// Units close to a line, as in rAthena's `map_foreachinpath`.
    pub(crate) fn on_line(&mut self, line: Line, range: i64, length: i64, kinds: i64) -> Vec<(u32, Pos)> {
        let (x0, y0, x1, y1) = line;
        let square = |x0: i64, y0: i64, x1: i64, y1: i64| (x1 - x0).pow(2) + (y1 - y0).pow(2);
        let whole = square(x0, y0, x1, y1);
        if whole < 1 {
            return Vec::new();
        }
        let (mut end, mut limit) = ((x1, y1), whole);
        if length != 0 {
            let k = (whole as f64).sqrt() as i64;
            end = (x0 + (x1 - x0) * length / k, y0 + (y1 - y0) * length / k);
            limit = square(x0, y0, end.0, end.1);
        }
        let low = (x0.min(end.0) - range, y0.min(end.1) - range);
        let high = (x0.max(end.0) + range, y0.max(end.1) + range);
        let area = (low.0.max(0), low.1.max(0), high.0, high.1);
        let mut found = self.inside(area, kinds);
        let start = Pos::new(x0.max(0) as u16, y0.max(0) as u16);
        found.retain(|(_, at)| {
            let (x, y) = (i64::from(at.x), i64::from(at.y));
            let k = (x - x0) * (x1 - x0) + (y - y0) * (y1 - y0);
            if k < 0 || k > limit || (k > whole && !self.clear_line(start, *at)) {
                return false;
            }
            // Sixteenths of a cell, like the original.
            let k = (k << 4) / whole;
            let near = ((x0 << 4) + k * (x1 - x0), (y0 << 4) + k * (y1 - y0));
            square(x << 4, y << 4, near.0, near.1) <= (range * range) << 8
        });
        found
    }

    /// Units on a straight or diagonal path, as in `map_foreachindir`.
    pub(crate) fn in_direction(
        &mut self,
        line: Line,
        range: i64,
        mut length: i64,
        mut offset: i64,
        kinds: i64,
    ) -> Vec<(u32, Pos)> {
        use crate::path::Dir;
        let (x0, y0, x1, y1) = line;
        if range < 0 || length < 1 || offset < 0 {
            return Vec::new();
        }
        let at = |x: i64, y: i64| Pos::new(x.max(0) as u16, y.max(0) as u16);
        let start = at(x0, y0);
        let dir = Dir::towards(start, at(x1, y1)).unwrap_or(Dir::East);
        let diagonal = dir.is_diagonal();
        if offset > 0 && diagonal {
            offset = 2 * offset - 1;
            length += 1;
        }
        let (dx, dy) = (i64::from(dir.offset().0), i64::from(dir.offset().1));
        let side = Dir::numbered(dir as u8 + 2).offset();
        let (wide, high) = (range * i64::from(side.0.abs()), range * i64::from(side.1.abs()));
        let first = offset / if diagonal { 2 } else { 1 };
        let last = first + length - 1;
        let (ax, bx) = (x0 + dx * first, x0 + dx * last);
        let (ay, by) = (y0 + dy * first, y0 + dy * last);
        let low = ((ax.min(bx) - wide).max(0), (ay.min(by) - high).max(0));
        let mut found = self.inside((low.0, low.1, ax.max(bx) + wide, ay.max(by) + high), kinds);
        found.retain(|(_, p)| {
            let (rx, ry) = (i64::from(p.x) - x0, i64::from(p.y) - y0);
            if rx == 0 && ry == 0 && !self.engine.same_cell {
                return false;
            }
            let (rx, ry) = (rx * dx, ry * dy);
            let outside = rx + ry < offset || rx + ry > 2 * (length + offset / 2 - 1) || (rx - ry).abs() > 2 * range;
            !(diagonal && outside) && self.clear_line(start, *p)
        });
        found
    }

    /// Runs a rule about a player that changes what the player carries.
    pub(crate) fn item_rule(&mut self, name: &str, id: u32, rest: &[Value]) -> Value {
        self.with_rules(|map| {
            let result = map.unit_rule(name, id, rest);
            map.engine.touched_items.push(id);
            result
        })
    }

    pub(crate) fn equip_by_rules(&mut self, id: u32, slot: u16, places: u32) {
        if self.players.get(&id).is_some_and(|p| p.stack(slot).is_some()) {
            self.item_rule("host_equip", id, &[Value::Int(slot.into()), Value::Int(places.into())]);
        }
    }

    pub(crate) fn unequip_by_rules(&mut self, id: u32, slot: u16) {
        if self.players.get(&id).is_some_and(|p| p.stack(slot).is_some_and(|s| s.worn != 0)) {
            self.item_rule("host_unequip", id, &[Value::Int(slot.into())]);
        }
    }

    /// The rules say whether an item can be used, and take it away. Its script
    /// runs only when they are done, as it may talk to the player.
    pub(crate) fn use_by_rules(&mut self, id: u32, slot: u16) {
        let Some(stack) = self.players.get(&id).and_then(|p| p.stack(slot)).cloned() else { return };
        if self.is_stopped(Hook::BeforeItemUse, &[id, stack.item], "") {
            if let Some(player) = self.players.get(&id) {
                player.send(play::item_used(slot, stack.item, id, stack.amount, false));
            }
            return;
        }
        let script = self.unit_rule("host_script_of", id, &[Value::Int(slot.into())]).int().unwrap_or(0);
        self.engine.item_script = Some((script, None));
        const USE_ITEM: u16 = 0x0439;
        let mut packet = [USE_ITEM, slot + 2].map(u16::to_le_bytes).concat();
        packet.extend(id.to_le_bytes());
        self.rule_request(id, &packet, self.clock);
        let Some((_, Some(strength))) = self.engine.item_script.take() else { return };
        if let (Some(program), Some(player)) = (self.rule_script(script), self.players.get(&id))
            && player.script.is_none()
        {
            self.rule("host_potions", &mut [Value::Int(strength)]);
            let npc = self.game.npcs.system();
            self.run_script(Some(id), Running::new(program, 0, npc), self.clock);
            self.rule("host_potions", &mut [Value::Int(0)]);
        }
        self.after(Hook::AfterItemUse, &[id, stack.item], "");
    }

    /// Attacks, sits down or stands up; the action has the client's number.
    pub(crate) fn sit_by_rules(&mut self, id: u32, action: i64, target: u32) {
        let now = Value::Int(self.clock as i64);
        self.unit_rule("clif_parse_ActionRequest_sub", id, &[Value::Int(action), Value::Int(target.into()), now]);
    }

    /// Everyone here who belongs to a party or guild.
    pub(crate) fn members(&self, kind: super::Group, group: u32) -> impl Iterator<Item = &Player> {
        self.players.values().filter(move |p| kind.of(p) == group)
    }

    /// The game masters here who listen to this party or guild.
    pub(crate) fn spies(&self, kind: super::Group, group: u32) -> impl Iterator<Item = &Player> {
        let which = matches!(kind, super::Group::Guild) as usize;
        self.players.values().filter(move |p| p.spies[which] == group && kind.of(p) != group)
    }
}
