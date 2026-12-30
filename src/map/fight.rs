//! Attacks, damage, experience and death.

use rusthena_data::Ruleset;
use rusthena_plugins::Hook;
use rusthena_protocol::Pos;
use rusthena_protocol::play::{self, Action, Blow, LevelUp};
use rusthena_protocol::server::{self, Vanish, param};

use crate::battle::{Outcome, strike};
use crate::map::{Map, distance};
use crate::path::{PathFinder, line_is_clear};
use crate::pc::{Attack, Player};
use crate::status::place;

/// Damage that takes effect once the swing has landed.
pub(crate) struct Impact {
    from: u32,
    to: u32,
    damage: u32,
}

const HP_REGEN_MS: u64 = 6_000;
const SP_REGEN_MS: u64 = 8_000;
const MAX_STAT_STEP: u8 = 10;

impl Map {
    pub(crate) fn is_target(&self, player: u32) -> bool {
        self.players.get(&player).is_some_and(|p| p.loaded && !p.is_dead())
    }

    pub(crate) fn target_pos(&self, id: u32) -> Option<Pos> {
        self.players.get(&id).filter(|p| p.loaded && !p.is_dead()).map(Player::pos)
    }

    pub(crate) fn attack_request(&mut self, id: u32, target: u32, repeat: bool, now: u64) {
        // Only monsters can be attacked so far.
        if !self.monsters.contains_key(&target) {
            return;
        }
        if let Some(player) = self.players.get_mut(&id).filter(|p| !p.sitting) {
            player.pickup = None;
            player.attack = Some(Attack { target, repeat });
            self.try_attack(id, now);
        }
    }

    /// Attacks that are due, and items to pick up on arrival.
    pub(crate) fn act(&mut self, now: u64, _paths: &mut PathFinder) {
        let busy = |p: &&Player| (p.attack.is_some() && p.attack_ready <= now) || p.pickup.is_some();
        let ids: Vec<u32> = self.players.values().filter(busy).map(Player::id).collect();
        for id in ids {
            match self.players.get(&id).and_then(|p| p.pickup.filter(|_| p.walk.is_none())) {
                Some(item) => self.pick_up(id, item, now),
                None => self.try_attack(id, now),
            }
        }
    }

    fn try_attack(&mut self, id: u32, now: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(attack) = player.attack.filter(|_| player.attack_ready <= now) else {
            return;
        };
        let monster = self.monsters.get(&attack.target).map(|m| (m.pos, m.walk.is_some()));
        let Some((at, moving)) = monster.filter(|_| !player.is_dead() && player.script.is_none()) else {
            player.attack = None;
            return;
        };
        let (pos, range) = (player.pos(), player.stats.fighter.range);
        // A moving target may get one cell farther away before the hit.
        if distance(pos, at) > range + u16::from(moving) {
            player.attack = None;
            player.send(play::too_far(attack.target, at, pos, range));
            return;
        }
        if !line_is_clear(&self.cells, pos, at) {
            player.attack = None;
            return;
        }
        if let Some(kind) = player.stats.ammo {
            let data = &self.game.data;
            let held = player.worn_at(place::AMMO).filter(|slot| {
                let item = player.stack(*slot).and_then(|s| data.items.get(s.item));
                item.is_some_and(|i| i.subtype == kind)
            });
            let Some(slot) = held else {
                player.attack = None;
                player.send(play::cannot_attack(0));
                return;
            };
            player.take(data, slot, 1, 0);
            if player.stack(slot).is_none() {
                player.recalculate(data); // the quiver is empty
            }
        }
        if !attack.repeat {
            player.attack = None;
        }
        player.attack_ready = now + u64::from(player.stats.fighter.attack_delay);
        player.move_ready = now + u64::from(player.stats.fighter.attack_motion);
        player.dir = crate::path::Dir::towards(pos, at).unwrap_or(player.dir);
        self.stop_walk(id);
        self.swing(id, attack.target, now);
    }

    /// Rolls the damage and shows the attack. The damage follows later.
    pub(crate) fn swing(&mut self, from: u32, to: u32, now: u64) {
        let game = self.game.clone();
        let fighter = |id: u32| match self.players.get(&id) {
            Some(p) => Some((p.pos(), &p.stats.fighter)),
            None => self.monsters.get(&id).map(|m| (m.pos, &*m.fighter)),
        };
        let (Some((pos, a)), Some((_, b))) = (fighter(from), fighter(to)) else {
            return;
        };
        let crowd = if b.player { self.monsters.values().filter(|m| m.target == Some(to)).count() as u32 } else { 0 };
        let outcome = strike(game.data.ruleset, &game.data.jobs, a, b, crowd, &mut rand::rng());
        let (damage, action) = match outcome {
            Outcome::Miss => (0, Action::Hit),
            Outcome::LuckyDodge => (0, Action::LuckyDodge),
            Outcome::Hit(damage) => (damage, Action::Hit),
            Outcome::Critical(damage) => (damage, Action::Critical),
        };
        let (motion, damage_motion) = (a.attack_motion, b.damage_motion);
        let damage = self.adjust(Hook::BeforeDamage, &[from, to], damage);
        let blow = Blow { from, to, tick: now as u32, attack_motion: motion, damage_motion, damage, action };
        self.show(pos, 0, &play::action(&blow));
        self.impact_count += 1;
        self.impacts.insert((now + u64::from(motion), self.impact_count), Impact { from, to, damage });
    }

    pub(crate) fn land_impacts(&mut self, now: u64) {
        while let Some(entry) = self.impacts.first_entry().filter(|e| e.key().0 <= now) {
            let Impact { from, to, damage } = entry.remove();
            if self.players.contains_key(&to) {
                self.hurt_player(to, from, damage, now);
            } else if damage > 0 {
                self.hurt_monster(to, from, damage, now);
            } else if let Some(m) = self.monsters.get_mut(&to) {
                // A miss is noticed too.
                m.target.get_or_insert(from);
            }
        }
    }

    fn hurt_player(&mut self, id: u32, by: u32, damage: u32, now: u64) {
        let Some(player) = self.players.get_mut(&id).filter(|p| p.loaded && !p.is_dead()) else {
            return;
        };
        if damage == 0 {
            return;
        }
        player.sitting = false;
        let c = &mut player.saved.character;
        c.hp = c.hp.saturating_sub(damage);
        if c.hp == 0 {
            self.die(id, by);
            return;
        }
        // A fifth of the flinch stops the player's walk, as in rAthena.
        let flinch = u64::from(player.stats.fighter.damage_motion) / 5;
        let resume = player.walk.as_ref().map(|w| w.redirect.unwrap_or(w.to));
        if player.move_ready + flinch <= now {
            player.move_ready = now + flinch;
            if resume.is_some() {
                self.stop_walk(id);
            }
        }
        if let Some(player) = self.players.get_mut(&id) {
            if player.walk.is_none() && resume.is_some() {
                player.resume = resume;
            }
            player.sync(&self.game.data);
        }
    }

    pub(crate) fn die(&mut self, id: u32, by: u32) {
        if self.has_rules() {
            self.unit_rule("status_kill", id, &[]);
            return;
        }
        self.player_died(id, by);
    }

    /// Everything about a death that is not left to the rules.
    pub(crate) fn player_died(&mut self, id: u32, by: u32) {
        let ruled = self.has_rules();
        let game = self.game.clone();
        self.stop_walk(id);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.attack = None;
        player.pickup = None;
        player.killer = by;
        player.sitting = false;
        player.shop = None;
        let c = &mut player.saved.character;
        c.hp = 0;
        // Novices are spared.
        if !ruled && c.job != 0 && !self.flags.contains_key("noexppenalty") && !self.flags.contains_key("nopenalty") {
            let job = game.data.jobs.get(c.job);
            let lost = |next: Option<u64>| next.unwrap_or(0) * u64::from(game.rates.death_penalty.min(100)) / 100;
            c.base_exp = c.base_exp.saturating_sub(lost(job.next_base_exp(c.base_level)));
            c.job_exp = c.job_exp.saturating_sub(lost(job.next_job_exp(c.job_level)));
        }
        player.sync(&game.data);
        let pos = player.pos();
        if !ruled {
            self.show(pos, 0, &server::vanish(id, Vanish::Died));
        }
        for monster in self.monsters.values_mut().filter(|m| m.target == Some(id)) {
            monster.target = None;
        }
        self.close_script(id);
        self.player_events(id, "OnPCDieEvent");
        self.after(Hook::AfterDeath, &[id, by], "");
    }

    /// Back to the save point after dying.
    pub(crate) fn revive_at_home(&mut self, id: u32) {
        let Some(player) = self.players.get_mut(&id).filter(|p| p.is_dead()) else {
            return;
        };
        let c = &mut player.saved.character;
        c.hp = if c.job == 0 { (c.max_hp / 2).max(1) } else { 1 };
        let (map, pos) = (player.saved.home_map.clone(), player.saved.home);
        player.sync(&self.game.data);
        self.warp(id, map, pos);
    }

    /// Stands a dead player up on the spot.
    pub(crate) fn revive(&mut self, id: u32, hp_percent: u32) {
        let Some(player) = self.players.get_mut(&id).filter(|p| p.is_dead()) else {
            return;
        };
        let c = &mut player.saved.character;
        c.hp = (u64::from(c.max_hp) * u64::from(hp_percent) / 100).clamp(1, c.max_hp.into()) as u32;
        player.sync(&self.game.data);
        let pos = player.pos();
        self.show(pos, 0, &play::resurrected(id));
    }

    // Experience and stats

    pub(crate) fn gain_exp(&mut self, id: u32, base: u64, job: u64, quest: bool) {
        let game = self.game.clone();
        let jobs = &game.data.jobs;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let c = &mut player.saved.character;
        let (old_base, old_job) = (c.base_level, c.job_level);
        let table = jobs.get(c.job);
        // One kill gives one level at most.
        if let Some(next) = table.next_base_exp(c.base_level).filter(|_| base > 0) {
            c.base_exp = c.base_exp.saturating_add(base);
            if c.base_exp >= next {
                c.base_exp -= next;
                let points = jobs.status_points(c.base_level + 1).saturating_sub(jobs.status_points(c.base_level));
                c.status_points = c.status_points.saturating_add(points as u16);
                c.base_level += 1;
                c.base_exp = c.base_exp.min(table.next_base_exp(c.base_level).map_or(0, |n| n - 1));
            }
        }
        if let Some(next) = table.next_job_exp(c.job_level).filter(|_| job > 0) {
            c.job_exp = c.job_exp.saturating_add(job);
            if c.job_exp >= next {
                c.job_exp -= next;
                c.skill_points = c.skill_points.saturating_add(1);
                c.job_level += 1;
                c.job_exp = c.job_exp.min(table.next_job_exp(c.job_level).map_or(0, |n| n - 1));
            }
        }
        let (new_base, new_job) = (c.base_level, c.job_level);
        for (amount, kind) in [(base, param::BASE_EXP), (job, param::JOB_EXP)] {
            if amount > 0 {
                player.send(play::exp_gained(id, amount, kind, quest));
            }
        }
        if (new_base, new_job) != (old_base, old_job) {
            player.recalculate(&game.data);
        }
        if new_base > old_base {
            let c = &mut player.saved.character;
            (c.hp, c.sp) = (c.max_hp, c.max_sp);
        }
        player.sync(&game.data);
        let pos = player.pos();
        if new_base > old_base {
            self.show(pos, 0, &play::level_up(id, LevelUp::Base));
            self.player_events(id, "OnPCBaseLvUpEvent");
        }
        if new_job > old_job {
            self.show(pos, 0, &play::level_up(id, LevelUp::Job));
            self.player_events(id, "OnPCJobLvUpEvent");
        }
        if (new_base, new_job) != (old_base, old_job) {
            self.show_quest_icons(id);
        }
    }

    /// Highest value a stat can be raised to with points.
    fn max_stat(&self, job: u16) -> u8 {
        let third = crate::status::second_class(job) != job;
        if self.game.data.ruleset == Ruleset::Renewal && third { 130 } else { 99 }
    }

    pub(crate) fn raise_stat(&mut self, id: u32, stat: u16, by: u8) {
        let game = self.game.clone();
        let Some(index) = stat.checked_sub(param::FIRST_STAT).map(usize::from).filter(|i| *i < 6) else {
            return;
        };
        let Some(job) = self.players.get(&id).map(|p| p.saved.character.job) else {
            return;
        };
        let highest = self.max_stat(job);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let c = &mut player.saved.character;
        let before = c.stats[index];
        for _ in 0..by.min(MAX_STAT_STEP * 10) {
            let cost = u16::from(server::raise_cost(c.stats[index]));
            if c.stats[index] >= highest || c.status_points < cost {
                break;
            }
            c.status_points -= cost;
            c.stats[index] += 1;
        }
        let now = c.stats[index];
        player.send(play::stat_raised(stat, now > before, now));
        player.recalculate(&game.data);
        player.sync(&game.data);
    }

    pub(crate) fn sit(&mut self, id: u32, down: bool, now: u64) {
        if down {
            self.stop_walk(id);
        }
        let Some(player) = self.players.get_mut(&id).filter(|p| p.sitting != down) else {
            return;
        };
        player.sitting = down;
        player.attack = None;
        let pos = player.pos();
        let action = if down { Action::Sit } else { Action::Stand };
        let blow = Blow { from: id, to: 0, tick: now as u32, attack_motion: 0, damage_motion: 0, damage: 0, action };
        self.show(pos, 0, &play::action(&blow));
    }

    pub(crate) fn regenerate(&mut self, now: u64) {
        let heavy = if self.game.data.ruleset == Ruleset::Renewal { 70 } else { 50 };
        for player in self.players.values_mut().filter(|p| p.loaded && !p.is_dead()) {
            let (hp_due, sp_due) = (now >= player.next_hp, now >= player.next_sp);
            if !hp_due && !sp_due {
                continue;
            }
            let pace = if player.sitting { 2 } else { 1 };
            // No recovery while walking or carrying too much.
            let load = u64::from(player.weight) * 100 / u64::from(player.stats.max_weight.max(1));
            let resting = load < heavy;
            let (mut hp, mut sp) = (0, 0);
            if hp_due {
                hp = if resting && player.walk.is_none() { player.stats.hp_regen } else { 0 };
                player.next_hp = now + HP_REGEN_MS / pace;
            }
            if sp_due {
                sp = if resting { player.stats.sp_regen } else { 0 };
                player.next_sp = now + SP_REGEN_MS / pace;
            }
            player.heal(hp.into(), sp.into());
            player.sync(&self.game.data);
        }
    }
}
