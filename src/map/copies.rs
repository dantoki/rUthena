//! `duplicate` and `duplicate_dynamic`: NPCs that scripts copy while the
//! server runs. The second kind is there for one player, and leaves when that
//! player has not used it for a while.

use std::sync::Arc;

use rusthena_cpp::Value;
use rusthena_protocol::Pos;

use crate::map::{Map, Order};
use crate::npc::{Npc, Setup};
use crate::path::Dir;

/// How a copy differs from the original.
#[derive(Default)]
pub(crate) struct Changes {
    pub shown: Option<String>,
    pub sprite: Option<Option<u16>>,
    pub dir: Option<u8>,
    pub touch: Option<Option<(u16, u16)>>,
    /// The character it is for.
    pub owner: u32,
}

/// An NPC for one player, and when it was used last.
pub(crate) struct Guide {
    npc: u32,
    owner: u32,
    used: u64,
}

impl Map {
    /// Puts a copy of an NPC on any map. The answer is its unique name.
    pub(crate) fn copy_npc(
        &mut self,
        of: &Npc,
        map: &str,
        pos: Pos,
        new: Changes,
        now: u64,
    ) -> Result<Arc<Npc>, String> {
        let game = self.game.clone();
        let cells = if map == self.name { Some(self.cells.clone()) } else { game.cells_of(map) };
        let cells = cells.ok_or_else(|| format!("map {map} does not exist"))?;
        if pos.x >= cells.width() || pos.y >= cells.height() {
            return Err(format!("{} {} is outside of {map}", pos.x, pos.y));
        }
        let number = game.map_number(map).unwrap_or(0);
        let name = |n: u32| format!("{n}_{number}_{}_{}", pos.x, pos.y);
        let name = (0..).map(name).find(|name| game.npc_named(name).is_none()).unwrap_or_default();
        let npc = game.npcs.add(Npc {
            id: game.new_id(),
            name,
            shown: new.shown.unwrap_or_else(|| of.shown.clone()),
            map: map.to_owned(),
            pos,
            dir: new.dir.unwrap_or(of.dir) % 8,
            sprite: new.sprite.unwrap_or(of.sprite),
            touch: new.touch.unwrap_or(of.touch),
            disabled: false,
            instance: game.dungeons.of_map(map).map_or(0, |d| d.id),
            kind: of.kind.clone(),
            source: if of.source == 0 { of.id } else { of.source },
            file: None,
            owner: new.owner,
        });
        let order = Order::Add(Box::new(Setup { npcs: vec![npc.clone()], ..Setup::default() }), true);
        if map == self.name {
            self.order(order, now);
        } else {
            self.effects.push(crate::map::Effect::Order { map: map.to_owned(), order });
        }
        Ok(npc)
    }

    /// A copy next to a player, whom alone it serves. Nothing if there is one
    /// already, or if the map does not allow it.
    pub(crate) fn copy_for(&mut self, id: u32, of: &Npc, now: u64) -> Result<Option<Arc<Npc>>, String> {
        const HAS_ONE: i64 = 3;
        let Some(player) = self.players.get(&id) else { return Ok(None) };
        let (owner, at) = (player.saved.character.id, player.pos());
        let source = if of.source == 0 { of.id } else { of.source };
        let same = |g: &Guide| g.owner == owner && self.game.npc(g.npc).is_some_and(|n| n.source == source);
        if self.guides.iter().any(same) {
            let result = self.program().and_then(|p| p.constant("DYNAMICNPC_RESULT_DUPLICATE")).unwrap_or(HAS_ONE);
            self.unit_rule("clif_dynamicnpc_result", id, &[Value::Int(result)]);
            return Ok(None);
        }
        if self.has_flag("nodynamicnpc") {
            return Ok(None);
        }
        let reach =
            ["x", "y"].map(|axis| self.setting(&format!("feature_dynamicnpc_range{axis}")).clamp(0, 100) as u16);
        let low = Pos::new(at.x.saturating_sub(reach[0]), at.y.saturating_sub(reach[1]));
        let high = Pos::new(at.x.saturating_add(reach[0]), at.y.saturating_add(reach[1]));
        let pos = self.random_cell((low, high)).ok_or("there is no room for the NPC")?;
        let looks = self.setting("feature_dynamicnpc_direction") != 0;
        let to_player = Dir::towards(pos, at).filter(|_| looks).map(|dir| dir as u8);
        let npc =
            self.copy_npc(of, &self.name.clone(), pos, Changes { dir: to_player, owner, ..Changes::default() }, now)?;
        self.guides.push(Guide { npc: npc.id, owner, used: now });
        Ok(Some(npc))
    }

    /// Takes away what nobody has used for long.
    pub(crate) fn dismiss_guides(&mut self, now: u64) {
        if self.guides.is_empty() {
            return;
        }
        let patience = self.setting("feature_dynamicnpc_timeout").max(1000) as u64;
        for player in self.players.values() {
            let scripts = player.script.iter().chain(&player.asleep).chain(player.beneath.as_deref());
            let busy: Vec<u32> = scripts.map(|s| s.npc.id).chain(player.shop).collect();
            self.guides.iter_mut().filter(|g| busy.contains(&g.npc)).for_each(|g| g.used = now);
        }
        self.end_guides(|g| now.saturating_sub(g.used) >= patience);
    }

    /// Takes away what was there for a player who logs out.
    pub(crate) fn dismiss_guides_of(&mut self, character: u32) {
        self.end_guides(|g| g.owner == character);
    }

    fn end_guides(&mut self, done: impl Fn(&Guide) -> bool) {
        let (gone, left) = std::mem::take(&mut self.guides).into_iter().partition(done);
        self.guides = left;
        let gone: Vec<Guide> = gone;
        for guide in gone {
            self.game.npcs.remove(guide.npc);
            self.remove_npc(guide.npc);
        }
    }
}
