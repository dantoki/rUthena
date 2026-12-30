//! On which map each monster, pet and the like is. rAthena finds any of them
//! by its number; here each map only knows its own. Only commands about a unit
//! that is not on their own map look here.

use std::sync::{PoisonError, RwLock};

use crate::ids::IdMap;
use crate::map::Map;

/// Maps that note something at the same time rarely meet in one part.
const PARTS: usize = 64;

/// The number of the map by the id of the unit.
pub(crate) struct Whereabouts([RwLock<IdMap<u16>>; PARTS]);

impl Default for Whereabouts {
    fn default() -> Self {
        Self(std::array::from_fn(|_| RwLock::default()))
    }
}

impl Whereabouts {
    fn part(&self, id: u32) -> &RwLock<IdMap<u16>> {
        &self.0[id as usize % PARTS]
    }

    pub fn set(&self, id: u32, map: u16) {
        self.part(id).write().unwrap_or_else(PoisonError::into_inner).insert(id, map);
    }

    pub fn of(&self, id: u32) -> Option<u16> {
        self.part(id).read().unwrap_or_else(PoisonError::into_inner).get(&id).copied()
    }

    /// The unit is gone, unless it is on another map by now.
    pub fn forget(&self, id: u32, map: u16) {
        let mut part = self.part(id).write().unwrap_or_else(PoisonError::into_inner);
        if part.get(&id) == Some(&map) {
            part.remove(&id);
        }
    }
}

impl Map {
    /// Notes that a unit is on this map.
    pub(crate) fn note_unit(&self, id: u32) {
        if let Some(map) = self.number() {
            self.game.whereabouts.set(id, map);
        }
    }

    pub(crate) fn forget_unit(&self, id: u32) {
        if let Some(map) = self.number() {
            self.game.whereabouts.forget(id, map);
        }
    }

    /// The map ends with all that is on it.
    pub(crate) fn forget_units(&self) {
        self.monsters.keys().chain(self.engine.things.keys()).for_each(|id| self.forget_unit(*id));
    }

    /// Whether scripts find this unit here.
    pub(crate) fn has_unit(&self, id: u32) -> bool {
        self.players.contains_key(&id)
            || self.monsters.contains_key(&id)
            || self.npcs.contains_key(&id)
            || self.engine.things.contains_key(&id)
            || self.engine.units.contains_key(&id)
    }
}

#[test]
fn a_unit_is_on_one_map() {
    let all = Whereabouts::default();
    (0..200).for_each(|id| all.set(id, 1));
    all.set(70, 2);
    // It left the first map, which hears of that last.
    all.forget(70, 1);
    all.forget(71, 1);
    assert_eq!([6, 70, 71].map(|id| all.of(id)), [Some(1), Some(2), None]);
}
