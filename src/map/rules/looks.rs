//! Keeps NPCs and monsters in step with their records when rules change more
//! about them than the map does itself: where NPCs walk, and what both look
//! like, so that players who come later see it too.

use rusthena_cpp::{Obj, Value};
use rusthena_protocol::Pos;
use rusthena_protocol::play::Dress;

use crate::map::Map;
use crate::npc::Npc;
use crate::talk::Wait;

/// What the record of an NPC says: x, y, direction, sprite, hidden, cloaked.
pub(crate) type Told = [i64; 6];

const INVISIBLE: i64 = -1;
/// `INVALID_TIMER`.
const NONE: i64 = -1;

impl Map {
    fn standing_values(&self, npc: &Npc) -> Told {
        let sprite = |sprite: Option<u16>| sprite.map_or(INVISIBLE, i64::from);
        let (pos, dir, sprite, hidden, cloaked) = match self.npcs.get(&npc.id) {
            Some(s) => (s.pos, s.dir, sprite(s.sprite()), s.is_hidden(), s.cloaked),
            None => (npc.pos, npc.dir, sprite(npc.sprite), npc.disabled, false),
        };
        [pos.x.into(), pos.y.into(), dir.into(), sprite, hidden.into(), cloaked.into()]
    }

    /// Writes what changed about an NPC into its record.
    pub(super) fn tell_npc(&mut self, npc: &Npc, unit: Obj) {
        let now = self.standing_values(npc);
        if self.engine.npcs.insert(npc.id, now) != Some(now) {
            let args = now.map(Value::Int);
            self.rule("host_npc_now", &mut [&[Value::Obj(unit)], &args[..]].concat());
        }
        if self.npcs.contains_key(&npc.id) && !self.engine.used_npcs.contains(&npc.id) {
            self.engine.used_npcs.push(npc.id);
        }
    }

    /// Takes over what rules changed about the NPCs they have asked for.
    pub(super) fn pull_npcs(&mut self) {
        for id in std::mem::take(&mut self.engine.used_npcs) {
            let Some((unit, _)) = self.engine.shops.get(&id).copied() else { continue };
            let Some(mut told) = self.engine.npcs.get(&id).copied() else { continue };
            let Some(ud) = self.part(unit, "ud") else { continue };
            let (dir, sprite) = (self.int(ud, "dir"), self.int(unit, "class_"));
            let walks = self.int(ud, "walktimer") != NONE;
            let to = walks.then(|| Pos::new(self.int(ud, "to_x") as u16, self.int(ud, "to_y") as u16));
            let speed = self.int(unit, "speed").clamp(20, 1000) as u16;
            let dress = self.part(unit, "vd").and_then(|vd| self.dress_of(vd, sprite));
            let has_more = self.rule("host_npc_has_more", &mut [Value::Obj(unit)]).truth();
            if has_more {
                self.engine.special_npcs.insert(id)
            } else {
                self.engine.special_npcs.remove(&id)
            };
            let quests =
                self.part(unit, "qi_data").is_some_and(|l| self.engine.state.list(l).is_some_and(|l| !l.is_empty()));
            if quests {
                self.engine.quest_npcs.insert(id)
            } else {
                self.engine.quest_npcs.remove(&id)
            };
            let Some(standing) = self.npcs.get_mut(&id) else { continue };
            if told[2] != dir {
                standing.dir = dir.rem_euclid(8) as u8;
            }
            if told[3] != sprite {
                standing.set_sprite(u16::try_from(sprite).ok());
            }
            (standing.to, standing.speed) = (to, speed);
            standing.dress = dress;
            (told[2], told[3]) = (dir, sprite);
            self.engine.npcs.insert(id, told);
        }
    }

    /// An NPC walks: the rules did the rest and showed it.
    pub(super) fn step_npc(&mut self, id: u32, to: Pos) {
        let Some(standing) = self.npcs.get_mut(&id) else { return };
        let from = std::mem::replace(&mut standing.pos, to);
        self.npc_grid.shift(id, from, to);
        if let Some(told) = self.engine.npcs.get_mut(&id) {
            (told[0], told[1]) = (to.x.into(), to.y.into());
        }
        if self.touchable.contains(&id) {
            let idle: Vec<u32> = self.near(to).filter(|p| p.walk.is_none()).map(|p| p.id()).collect();
            idle.into_iter().for_each(|p| {
                self.touch(p);
            });
        }
    }

    /// A `view_data` if it is more than a plain sprite.
    fn dress_of(&mut self, view: Obj, class: i64) -> Option<Box<Dress>> {
        let look = self.part(view, "look")?;
        let program = self.program()?;
        let mut part = |name: &str| {
            let at = usize::try_from(program.constant(name).unwrap_or(0)).unwrap_or(0);
            self.entry(look, at).int().unwrap_or(0)
        };
        let base = part("LOOK_BASE");
        let small = |v: i64| v.clamp(0, u16::MAX.into()) as u16;
        let large = |v: i64| v.clamp(0, u32::MAX.into()) as u32;
        let mut dress = Dress {
            class: small(base),
            hair_style: small(part("LOOK_HAIR")),
            hair_color: small(part("LOOK_HAIR_COLOR")),
            clothes_color: small(part("LOOK_CLOTHES_COLOR")),
            weapon: large(part("LOOK_WEAPON")),
            shield: large(part("LOOK_SHIELD")),
            head_low: small(part("LOOK_HEAD_BOTTOM")),
            head_top: small(part("LOOK_HEAD_TOP")),
            head_mid: small(part("LOOK_HEAD_MID")),
            robe: small(part("LOOK_ROBE")),
            body: small(part("LOOK_BODY2")),
            male: false,
            sitting: false,
        };
        let plain = Dress { class: small(class), ..Dress::default() };
        // Who sees nothing at all is not dressed.
        if base < 0 || class < 0 || dress == plain {
            return None;
        }
        dress.male = self.int(view, "sex") != 0;
        dress.sitting = self.int(view, "dead_sit") != 0;
        Some(Box::new(dress))
    }

    /// The name of a monster in its record, if it has one.
    pub(crate) fn name_in_rules(&mut self, id: u32) -> Option<rusthena_script::Value> {
        let unit = self.engine.units.get(&id)?.object;
        let name = self.get(unit, "name");
        Some(rusthena_script::Value::text(String::from_utf8_lossy(&self.text(name))))
    }

    /// Class, name and looks of a monster as its record has them.
    pub(super) fn reread_monster(&mut self, id: u32) {
        let Some(unit) = self.engine.units.get(&id).map(|u| u.object) else { return };
        if !self.monsters.contains_key(&id) {
            return;
        }
        let class = self.int(unit, "mob_id");
        let name = self.get(unit, "name");
        let name = String::from_utf8_lossy(&self.text(name)).into_owned();
        let dress = self.part(unit, "vd").and_then(|vd| self.dress_of(vd, class));
        let mob = u32::try_from(class).ok().and_then(|class| self.game.data.mobs.get(class)).cloned();
        let Some(monster) = self.monsters.get_mut(&id) else { return };
        if let Some(mob) = mob.filter(|mob| mob.id != monster.mob.id) {
            monster.mob = mob;
            monster.target = None;
        }
        (monster.name, monster.dress) = (name, dress);
    }

    /// What players see of an NPC besides itself, such as its waiting room.
    pub(super) fn show_npc_more(&mut self, viewer: u32, npc: u32) {
        self.with_rules(|map| {
            let (Some(me), Some(it)) = (map.unit(viewer), map.shop(npc)) else { return };
            map.rule("host_npc_more", &mut [Value::Obj(me), Value::Obj(it)]);
        });
    }

    /// The signs above NPCs that have a quest for this player.
    pub(crate) fn show_quest_icons(&mut self, id: u32) {
        if self.engine.quest_npcs.is_empty() || !self.players.get(&id).is_some_and(|p| p.loaded) {
            return;
        }
        self.with_rules(|map| {
            if let Some(me) = map.unit(id) {
                map.rule("host_quest_icons", &mut [Value::Obj(me)]);
            }
        });
    }

    /// `progressbar_npc`.
    pub(crate) fn show_progress(&mut self, npc: u32, color: i64, seconds: i64) {
        self.with_rules(|map| {
            if let Some(npc) = map.shop(npc) {
                map.rule("host_npc_bar", &mut [Value::Obj(npc), Value::Int(color), Value::Int(seconds)]);
            }
        });
    }

    /// How long a player may take to answer an NPC, in milliseconds.
    pub(crate) fn dialogue_limit(&mut self, id: u32, wait: &Wait) -> Option<u64> {
        let kind = match wait {
            Wait::Input { .. } => "NPCT_INPUT",
            Wait::Menu(_) => "NPCT_MENU",
            Wait::Next => "NPCT_WAIT",
            _ => return None,
        };
        let kind = self.program()?.constant(kind)?;
        let limit = self.with_rules(|map| {
            let me = map.unit(id)?;
            map.rule("host_dialogue_limit", &mut [Value::Obj(me), Value::Int(kind)]).int().ok()
        });
        limit.and_then(|seconds| u64::try_from(seconds).ok()).filter(|s| *s > 0).map(|s| s * 1000)
    }
}
