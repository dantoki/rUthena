//! Monsters: where they appear, how they behave, what they leave behind.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::Arc;

use rand::RngExt;
use rusthena_data::{Mob, Ruleset, mobs::mode};
use rusthena_plugins::Hook;
use rusthena_protocol::play::{self, MobView};
use rusthena_protocol::server::{self, Look, Vanish};
use rusthena_protocol::{Bytes, Pos};

use crate::battle::Fighter;
use crate::map::{Effect, Floor, Map, Order, SIGHT, distance, sees};
use crate::npc::Spawn;
use crate::path::{Dir, PathFinder, line_is_clear};
use crate::pc::{Stack, Walk};
use crate::status;
use crate::talk::Event;

/// Monsters decide what to do this often.
pub(crate) const THINK_MS: u64 = 100;
const WANDER: i32 = 7;
const MAX_LOOT: usize = 10;
/// Tries to find a free cell for a new monster.
const PLACE_TRIES: usize = 50;

pub struct Monster {
    pub id: u32,
    pub mob: Arc<Mob>,
    pub name: String,
    pub level: u16,
    pub hp: u32,
    pub max_hp: u32,
    pub(crate) speed: u16,
    /// Body, health and effect state.
    pub(crate) state: (u16, u16, u32),
    /// Guardians belong to a guild, which has an emblem.
    pub(crate) guild: (u32, u16),
    /// How it looks if not like the others of its kind.
    pub(crate) dress: Option<Box<play::Dress>>,
    pub pos: Pos,
    pub(crate) dir: Dir,
    pub(crate) fighter: Arc<Fighter>,
    pub(crate) walk: Option<Walk>,
    /// The NPC on whose area it stands.
    pub(crate) touching: Option<u32>,
    /// Index of the spawn line, for coming back.
    pub(crate) spawn: Option<usize>,
    /// The same on another map, from which it was sent here.
    pub(crate) home: Option<crate::rules::travel::Home>,
    pub event: Option<Arc<str>>,
    pub(crate) target: Option<u32>,
    pub(crate) attack_ready: u64,
    pub(crate) move_ready: u64,
    next_wander: u64,
    /// Damage by player, in the order of the first hit.
    pub(crate) wounds: Vec<(u32, u64)>,
    pub(crate) loot: Vec<Stack>,
}

impl Monster {
    pub(crate) fn look(&self, now: u64, spawn: bool) -> Bytes {
        let look = match &self.walk {
            Some(w) => Look::Walk { from: self.pos, to: w.to, tick: now as u32 },
            None if spawn => Look::Spawn { pos: self.pos, dir: self.dir as u8 },
            None => Look::Idle { pos: self.pos, dir: self.dir as u8 },
        };
        let view = MobView {
            id: self.id,
            class: self.mob.id as u16,
            name: self.name.as_bytes(),
            speed: self.speed,
            level: self.level,
            hp: (self.hp < self.max_hp).then_some((self.hp, self.max_hp)),
            boss: self.mob.boss,
            state: self.state,
            guild: self.guild,
            dress: self.dress.as_deref(),
        };
        play::mob(&view, look)
    }
}

/// Monsters made by a script or a game master.
#[derive(Debug, Clone)]
pub struct Wave {
    pub mob: Arc<Mob>,
    pub name: String,
    pub count: u32,
    /// Corners of the area; zeros mean anywhere.
    pub area: (Pos, Pos),
    pub event: Option<Arc<str>>,
    /// Their ids, one after the other, if somebody already knows them.
    pub first_id: Option<u32>,
}

/// A walkable cell in an area; the closest one when the area has none.
pub(crate) fn random_cell(cells: &crate::cells::Cells, (low, high): (Pos, Pos)) -> Option<Pos> {
    let anywhere = low == Pos::default() && high == Pos::default();
    let (low, high) = if anywhere {
        (Pos::new(1, 1), Pos::new(cells.width().max(2) - 1, cells.height().max(2) - 1))
    } else {
        (Pos::new(low.x.min(high.x), low.y.min(high.y)), Pos::new(low.x.max(high.x), low.y.max(high.y)))
    };
    let mut rng = rand::rng();
    (0..PLACE_TRIES)
        .map(|_| Pos::new(rng.random_range(low.x..=high.x), rng.random_range(low.y..=high.y)))
        .find(|p| cells.walkable_at(*p))
        .or_else(|| cells.nearest_walkable(low))
}

pub const MOST_AT_ONCE: u32 = 1000;

impl Map {
    /// Puts back every monster whose time has come.
    pub(crate) fn respawn(&mut self, now: u64) {
        while let Some(Reverse((due, _))) = self.respawns.peek() {
            if *due > now {
                break;
            }
            let Some(Reverse((_, index))) = self.respawns.pop() else {
                break;
            };
            let spawn: &Spawn = &self.spawns[index];
            let (mob, name, level, event) = (spawn.mob.clone(), spawn.name.clone(), spawn.level, spawn.event.clone());
            let (pos, span) = (spawn.pos, spawn.span);
            let area = if pos == Pos::default() {
                (Pos::default(), Pos::default())
            } else {
                let low = Pos::new(pos.x.saturating_sub(span.0), pos.y.saturating_sub(span.1));
                (low, Pos::new(pos.x + span.0, pos.y + span.1))
            };
            if let Some(pos) = self.random_cell(area) {
                self.add_monster(None, mob, name, level, pos, event, Some(index), now);
            }
        }
    }

    /// Returns the ids of the new monsters.
    pub(crate) fn add_wave(&mut self, wave: &Wave, now: u64) -> Vec<u32> {
        let mut ids = Vec::new();
        for n in 0..wave.count.min(MOST_AT_ONCE) {
            let id = wave.first_id.map(|first| first + n);
            if let Some(pos) = self.random_cell(wave.area) {
                let level = wave.mob.level;
                let event = wave.event.clone();
                ids.push(self.add_monster(id, wave.mob.clone(), wave.name.clone(), level, pos, event, None, now));
            } else if let Some(id) = id {
                // Noted by the script that ordered it.
                self.forget_unit(id);
            }
        }
        ids
    }

    pub(crate) fn random_cell(&self, area: (Pos, Pos)) -> Option<Pos> {
        random_cell(&self.cells, area)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_monster(
        &mut self,
        id: Option<u32>,
        mob: Arc<Mob>,
        name: String,
        level: u16,
        pos: Pos,
        event: Option<Arc<str>>,
        spawn: Option<usize>,
        now: u64,
    ) -> u32 {
        let id = id.unwrap_or_else(|| self.game.new_id());
        const EMPERIUM: u32 = 1288;
        let class = mob.id;
        let emperium = class == EMPERIUM;
        self.put_new_monster(id, mob, name, level, pos, event, spawn, now);
        if emperium && self.has_rules() {
            // Players see at once whose it is.
            self.with_rules(|map| map.unit(id));
        }
        if let Some(monster) = self.monsters.get(&id) {
            self.show(pos, 0, &monster.look(now, true));
        }
        if self.has_rules() {
            self.spawned(id, class);
        }
        id
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn put_new_monster(
        &mut self,
        id: u32,
        mob: Arc<Mob>,
        name: String,
        level: u16,
        pos: Pos,
        event: Option<Arc<str>>,
        spawn: Option<usize>,
        now: u64,
    ) {
        let ruleset = self.game.data.ruleset;
        let fighters = &mut self.fighters;
        let fighter =
            fighters.entry((mob.id, level)).or_insert_with(|| status::of_monster(&mob, level, ruleset).into());
        let monster = Monster {
            id,
            hp: mob.hp,
            max_hp: mob.hp,
            speed: mob.speed,
            state: (0, 0, 0),
            guild: (0, 0),
            dress: None,
            name,
            level,
            pos,
            dir: Dir::South,
            fighter: fighter.clone(),
            walk: None,
            touching: None,
            spawn,
            home: None,
            event,
            target: None,
            attack_ready: 0,
            move_ready: now,
            next_wander: now + rand::rng().random_range(1000..5000),
            wounds: Vec::new(),
            loot: Vec::new(),
            mob,
        };
        self.game.map_info(&self.name, |info| info.count_monster(monster.event.as_ref(), true));
        self.monster_grid.add(id, pos);
        self.monsters.insert(id, monster);
        self.note_unit(id);
    }

    /// Takes a monster off the map without rewards. It comes back if it has a
    /// spawn line.
    pub(crate) fn remove_monster(&mut self, id: u32, how: Vanish, now: u64) -> Option<Monster> {
        self.forget_monster(id);
        let monster = self.take_monster(id)?;
        self.show(monster.pos, 0, &server::vanish(id, how));
        self.count_out(&monster);
        self.schedule_respawn(&monster, now);
        Some(monster)
    }

    /// Lifts a monster off the map; nobody is told.
    pub(crate) fn take_monster(&mut self, id: u32) -> Option<Monster> {
        let monster = self.monsters.remove(&id)?;
        self.monster_grid.remove(id, monster.pos);
        Some(monster)
    }

    pub(crate) fn count_out(&self, monster: &Monster) {
        self.forget_unit(monster.id);
        self.game.map_info(&self.name, |info| info.count_monster(monster.event.as_ref(), false));
    }

    pub(crate) fn schedule_respawn(&mut self, monster: &Monster, now: u64) {
        if let Some((map, index)) = &monster.home {
            let order = Order::Respawn { spawn: *index, mob: monster.mob.id };
            self.effects.push(Effect::Order { map: map.clone(), order });
        }
        if let Some(index) = monster.spawn {
            self.respawn_later(index, now);
        }
    }

    pub(crate) fn respawn_later(&mut self, index: usize, now: u64) {
        if let Some(spawn) = self.spawns.get(index) {
            let extra = if spawn.random_ms > 0 { rand::rng().random_range(0..=spawn.random_ms) } else { 0 };
            self.respawns.push(Reverse((now + spawn.delay_ms.max(1000) + extra, index)));
        }
    }

    // Behaviour

    /// Lets every monster near a player decide. Others stand still, which
    /// nobody can see.
    pub(crate) fn think(&mut self, now: u64, paths: &mut PathFinder) {
        let mut near = HashSet::new();
        for player in self.players.values().filter(|p| p.loaded) {
            near.extend(self.monster_grid.around(player.pos(), SIGHT));
        }
        for id in near {
            self.think_one(id, now, paths);
        }
    }

    fn think_one(&mut self, id: u32, now: u64, paths: &mut PathFinder) {
        let Some(m) = self.monsters.get(&id) else {
            return;
        };
        let mob = m.mob.clone();
        let (pos, range, speed) = (m.pos, m.fighter.range, m.speed);
        let mut target = m.target.and_then(|t| Some((t, self.target_pos(t)?)));
        // Out of sight, out of mind.
        target = target.filter(|(_, at)| distance(pos, *at) <= mob.chase_range.max(mob.skill_range).max(range) + 2);
        if target.is_none() && mob.has(mode::AGGRESSIVE) && mob.has(mode::CAN_ATTACK) {
            let seen = self.near(pos).filter(|p| self.is_target(p.id()) && distance(pos, p.pos()) <= mob.skill_range);
            target = match m.guild.0 {
                0 => seen.min_by_key(|p| distance(pos, p.pos())).map(|p| (p.id(), p.pos())),
                guild => {
                    let strangers = seen.filter(|p| p.saved.character.guild != guild);
                    let strangers =
                        strangers.map(|p| (distance(pos, p.pos()), p.id(), p.pos(), p.saved.character.guild));
                    let strangers = strangers.collect();
                    self.trespasser(id, strangers)
                }
            };
        }
        let Some(m) = self.monsters.get_mut(&id) else {
            return;
        };
        m.target = target.map(|(t, _)| t);
        if let Some((target, at)) = target {
            self.chase(id, target, at, now, paths);
            return;
        }
        if !mob.has(mode::CAN_MOVE) || m.walk.is_some() || now < m.move_ready {
            return;
        }
        if mob.has(mode::LOOTER) && m.loot.len() < MAX_LOOT && self.seek_loot(id, pos, mob.skill_range, now, paths) {
            return;
        }
        let Some(m) = self.monsters.get_mut(&id).filter(|m| now >= m.next_wander) else {
            return;
        };
        if mob.has(mode::NO_RANDOM_WALK) {
            return;
        }
        let mut rng = rand::rng();
        // Without a free path it tries again soon.
        m.next_wander = now + rng.random_range(500..1000);
        if !self.may_move(id) {
            return;
        }
        let (dx, dy) = (rng.random_range(-WANDER..=WANDER), rng.random_range(-WANDER..=WANDER));
        let (x, y) = (i32::from(pos.x) + dx, i32::from(pos.y) + dy);
        if (dx, dy) != (0, 0) && self.cells.walkable(x, y) {
            let to = Pos::new(x as u16, y as u16);
            if let Some(path) = paths.walk(&self.cells, pos, to) {
                let time = path.len() as u64 * u64::from(speed);
                self.start_monster(id, path, to, now);
                if let Some(m) = self.monsters.get_mut(&id) {
                    m.next_wander = now + time + rng.random_range(4000..7000);
                }
            }
        }
    }

    /// The nearest enemy of a guardian. Who may fight whom in a siege is up to
    /// the rules, but a crowd needs only one question for each guild.
    fn trespasser(&mut self, id: u32, mut seen: Vec<(u16, u32, Pos, u32)>) -> Option<(u32, Pos)> {
        seen.sort_unstable_by_key(|(far, ..)| *far);
        let mut asked = HashSet::new();
        seen.retain(|(.., guild)| asked.insert(*guild));
        let mut enemies = seen.into_iter().filter(|(_, player, ..)| {
            let player = rusthena_cpp::Value::Int((*player).into());
            !self.has_rules() || self.unit_rule("host_guards_against", id, &[player]).int().unwrap_or(0) != 0
        });
        enemies.next().map(|(_, player, pos, _)| (player, pos))
    }

    fn seek_loot(&mut self, id: u32, pos: Pos, range: u16, now: u64, paths: &mut PathFinder) -> bool {
        let items = self.item_grid.around(pos, range).filter_map(|i| self.items.get(&i));
        let Some((item, at)) = items
            .map(|i| (i.id, i.pos))
            .filter(|(_, at)| distance(pos, *at) <= range)
            .min_by_key(|(_, at)| distance(pos, *at))
        else {
            return false;
        };
        if at == pos {
            if let Some(floor) = self.remove_item(item)
                && let Some(m) = self.monsters.get_mut(&id)
            {
                m.loot.push(floor.stack);
            }
            return true;
        }
        let Some(path) = paths.walk(&self.cells, pos, at) else {
            return false;
        };
        self.start_monster(id, path, at, now);
        true
    }

    fn chase(&mut self, id: u32, target: u32, at: Pos, now: u64, paths: &mut PathFinder) {
        let Some(m) = self.monsters.get_mut(&id) else {
            return;
        };
        let range = m.fighter.range;
        let in_reach = distance(m.pos, at) <= range && line_is_clear(&self.cells, m.pos, at);
        if in_reach {
            if let Some(walk) = &mut m.walk {
                // Stand still on the next cell.
                if walk.done + 1 < walk.path.len() {
                    walk.path.truncate(walk.done + 1);
                    walk.to = walk.path[walk.done].step(m.pos);
                    let (look, from) = (m.look(now, false), m.pos);
                    self.show(from, 0, &look);
                }
                return;
            }
            if m.mob.has(mode::CAN_ATTACK) && now >= m.attack_ready {
                m.attack_ready = now + u64::from(m.fighter.attack_delay);
                m.move_ready = now + u64::from(m.fighter.attack_motion);
                if self.has_rules() {
                    self.unit_rule("host_attack_mob", id, &[rusthena_cpp::Value::Int(target.into())]);
                } else {
                    self.swing(id, target, now);
                }
            }
            return;
        }
        // Follow when the target is no longer where the walk leads.
        let on_the_way = m.walk.as_ref().is_some_and(|w| distance(w.to, at) <= range);
        if on_the_way || now < m.move_ready || !m.mob.has(mode::CAN_MOVE) || !self.may_move(id) {
            return;
        }
        let Some(m) = self.monsters.get_mut(&id) else {
            return;
        };
        let from = match &m.walk {
            Some(w) => w.path[w.done].step(m.pos),
            None => m.pos,
        };
        let Some(mut path) = paths.search(&self.cells, from, at) else {
            m.target = None;
            return;
        };
        // Stop as soon as the target is in reach.
        let mut cell = from;
        let mut steps = 0;
        while steps < path.len() && !(distance(cell, at) <= range && line_is_clear(&self.cells, cell, at)) {
            cell = path[steps].step(cell);
            steps += 1;
        }
        path.truncate(steps);
        match &mut m.walk {
            Some(walk) => {
                // Finish the current step, then turn.
                let step = walk.path[walk.done];
                walk.path = std::iter::once(step).chain(path).collect();
                walk.done = 0;
                walk.to = cell;
                let (pos, look) = (m.pos, m.look(now, false));
                self.show(pos, 0, &look);
            }
            None => self.start_monster(id, path, cell, now),
        }
    }

    pub(crate) fn start_monster(&mut self, id: u32, path: Vec<Dir>, to: Pos, now: u64) {
        let (Some(m), Some(first)) = (self.monsters.get_mut(&id), path.first()) else {
            return;
        };
        let due = now + crate::map::step_time(m.speed, *first);
        m.walk = Some(Walk { path, done: 0, due, to, redirect: None });
        self.steps.push(Reverse((due, id)));
        let (pos, look) = (m.pos, m.look(now, false));
        self.show(pos, 0, &look);
    }

    /// Moves every monster that reaches its next cell.
    pub(crate) fn step_monsters(&mut self, now: u64) {
        while let Some(Reverse((due, id))) = self.steps.peek().copied().filter(|Reverse((due, _))| *due <= now) {
            self.steps.pop();
            let Some(m) = self.monsters.get_mut(&id) else {
                continue;
            };
            let Some(walk) = m.walk.as_mut().filter(|w| w.due == due) else {
                continue;
            };
            let dir = walk.path[walk.done];
            walk.done += 1;
            let (from, to) = (m.pos, dir.step(m.pos));
            m.pos = to;
            m.dir = dir;
            match walk.path.get(walk.done) {
                Some(next) => {
                    walk.due = due + crate::map::step_time(m.speed, *next);
                    self.steps.push(Reverse((walk.due, id)));
                }
                None => m.walk = None,
            }
            self.monster_grid.shift(id, from, to);
            self.monster_sight(id, from, to, now);
            self.stepped(id, from);
            self.monster_touches(id);
        }
    }

    /// Runs the `OnTouchNPC` of an area that a monster walks into.
    fn monster_touches(&mut self, id: u32) {
        if self.touchable.is_empty() {
            return;
        }
        let Some(pos) = self.monsters.get(&id).map(|m| m.pos) else { return };
        let hit = self.touchable.iter().filter_map(|npc| self.npcs.get(npc)).find(|s| s.touches_monsters(pos));
        let hit = hit.map(|s| s.npc.clone());
        let Some(monster) = self.monsters.get_mut(&id) else { return };
        let before = std::mem::replace(&mut monster.touching, hit.as_ref().map(|npc| npc.id));
        if let Some(npc) = hit.filter(|npc| before != Some(npc.id))
            && let Some(label) = npc.label("OnTouchNPC")
        {
            self.events.push_back(Event { npc, label });
        }
    }

    /// Tells players who lose sight of a monster or begin to see it.
    pub(crate) fn monster_sight(&self, id: u32, from: Pos, to: Pos, now: u64) {
        let Some(m) = self.monsters.get(&id) else {
            return;
        };
        let mut look = None;
        for p in self.player_grid.near(to, SIGHT).filter(|p| !sees(p.pos, from)) {
            p.with.send(look.get_or_insert_with(|| m.look(now, false)));
        }
        for p in self.player_grid.near(from, SIGHT).filter(|p| !sees(p.pos, to)) {
            p.with.send(&server::vanish(id, Vanish::OutOfSight));
        }
    }

    // Death

    pub(crate) fn hurt_monster(&mut self, id: u32, by: u32, damage: u32, now: u64) {
        let Some(m) = self.monsters.get_mut(&id) else {
            return;
        };
        let damage = damage.min(m.hp);
        m.hp -= damage;
        match m.wounds.iter_mut().find(|(who, _)| *who == by) {
            Some((_, sum)) => *sum += u64::from(damage),
            None => m.wounds.push((by, damage.into())),
        }
        if m.hp == 0 {
            self.kill_monster(id, now);
            return;
        }
        if m.target.is_none() || m.mob.has(mode::CHANGE_TARGET_MELEE) {
            m.target = Some(by);
        }
        let (hp, max) = (m.hp, m.max_hp);
        // A hit makes it flinch, but not again before twice that time passed.
        let flinch = u64::from(m.fighter.damage_motion);
        if flinch > 0 && m.move_ready + flinch <= now {
            m.move_ready = now + flinch;
            if m.walk.take().is_some() {
                let (pos, packet) = (m.pos, server::stopped(id, m.pos));
                self.show(pos, 0, &packet);
            }
        }
        if let Some(player) = self.players.get(&by) {
            player.send(play::unit_hp(id, hp, max));
        }
    }

    fn kill_monster(&mut self, id: u32, now: u64) {
        let Some(monster) = self.remove_monster(id, Vanish::Died, now) else {
            return;
        };
        let Monster { mob, wounds, pos, event, level, loot, .. } = monster;
        let total: u64 = wounds.iter().map(|(_, d)| d).sum::<u64>().max(1);
        // Fighting together pays: each further attacker adds a quarter.
        let bonus = 100 + 25 * (wounds.len().clamp(1, 12) as u64 - 1);
        let game = self.game.clone();
        let renewal = game.data.ruleset == Ruleset::Renewal;
        let no_exp = self.has_flag("noexp");
        for (who, damage) in &wounds {
            let Some(p) = self.players.get(who).filter(|p| p.loaded && !p.is_dead()) else {
                continue;
            };
            let gap = i32::from(level) - i32::from(p.saved.character.base_level);
            let penalty = if renewal { game.data.jobs.exp_rate(gap) } else { 100 };
            let share = |exp: u64, rate: u32| {
                if exp == 0 {
                    return 0;
                }
                let parts = u128::from(exp) * u128::from(*damage) * u128::from(bonus * u64::from(rate));
                (parts * u128::from(penalty) / (u128::from(total) * 1_000_000)).max(1) as u64
            };
            if !no_exp {
                let base = if self.has_flag("nobaseexp") { 0 } else { share(mob.base_exp, game.rates.base_exp) };
                let job = if self.has_flag("nojobexp") { 0 } else { share(mob.job_exp, game.rates.job_exp) };
                self.gain_exp(*who, base, job, false);
            }
        }

        let mut ranked = wounds.clone();
        ranked.retain(|(who, _)| self.players.get(who).is_some_and(|p| p.loaded));
        ranked.sort_by_key(|(_, damage)| Reverse(*damage));
        let owners: Vec<u32> = ranked.iter().map(|(who, _)| *who).take(3).collect();
        let best = owners.first().copied();
        let mut drop_rate = game.rates.drop;
        if renewal && let Some(p) = best.and_then(|who| self.players.get(&who)) {
            let gap = i32::from(level) - i32::from(p.saved.character.base_level);
            drop_rate = drop_rate * game.data.jobs.drop_rate(gap) / 100;
        }
        let loot_allowed = !self.has_flag("nomobloot") && !self.has_flag("noloot");
        if let Some(best) = best.filter(|_| loot_allowed && drop_rate > 0) {
            for drop in mob.drops.iter().filter(|d| d.rate > 0) {
                if let Some(item) = game.data.items.named(&drop.item) {
                    let rate = (u64::from(drop.rate) * u64::from(drop_rate) / 100).clamp(1, 10_000) as u32;
                    let rate = self.adjust(Hook::BeforeDrop, &[best, mob.id, item.id], rate);
                    if rand::rng().random_range(0..10_000) >= rate {
                        continue;
                    }
                    let mut stack = Stack::new(item.id, 1);
                    // Equipment has to be appraised first.
                    stack.identified = !item.kind.is_equipment();
                    self.drop_item(Floor { stack, pos, owners: owners.clone() }, now);
                }
            }
        }
        for stack in loot {
            self.drop_item(Floor { stack, pos, owners: owners.clone() }, now);
        }
        let best = best.filter(|_| mob.has(mode::MVP));
        if let Some(who) = best {
            self.reward_mvp(who, &mob, pos, now);
        }
        self.count_hunt(&wounds, &mob, pos, now);
        let killer = ranked.first().map(|(who, _)| *who);
        self.killed_event(event, killer, &mob);
        self.after(Hook::AfterDeath, &[id, killer.unwrap_or(0)], "");
    }

    fn reward_mvp(&mut self, who: u32, mob: &Mob, pos: Pos, now: u64) {
        let game = self.game.clone();
        self.show(pos, 0, &play::mvp(who));
        let exp = mob.mvp_exp * u64::from(game.rates.base_exp) / 100;
        if let Some(p) = self.players.get(&who) {
            p.send(play::mvp_exp(exp.min(u32::MAX.into()) as u32));
        }
        self.gain_exp(who, exp, 0, false);
        for drop in &mob.mvp_drops {
            if rand::rng().random_range(0..10_000) >= drop.rate {
                continue;
            }
            if let (Some(item), Some(p)) = (game.data.items.named(&drop.item), self.players.get_mut(&who)) {
                let stack = Stack { identified: !item.kind.is_equipment(), ..Stack::new(item.id, 1) };
                if p.give(&game.data, stack.clone()).is_err() {
                    self.drop_item(Floor { stack, pos, owners: vec![who] }, now);
                } else {
                    p.sync(&game.data);
                }
                break; // one prize per kill
            }
        }
    }
}
