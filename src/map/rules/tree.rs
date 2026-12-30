//! Remembers which skills a player can learn. rAthena works this out again
//! with every change of a player, by going through all skills several times,
//! though it only depends on a few numbers and is the same for all players
//! who have the same ones.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use rusthena_cpp::{Node, Obj, Program, Result, Value};

use crate::map::Map;
use crate::pc::Skill;

/// The place of a skill, its number, level and flag.
pub(super) type Entry = (u16, [i64; 3]);

/// What the skills of a player depend on.
#[derive(PartialEq, Eq, Hash)]
pub struct Key {
    numbers: [i64; 9],
    skills: Vec<Entry>,
}

#[derive(Default)]
pub struct Trees(RwLock<HashMap<Key, Arc<[Entry]>>>);

/// Enough for every state thousands of players are in.
const MOST: usize = 20_000;

const FIELDS: [&str; 3] = ["id", "lv", "flag"];

impl Map {
    /// Runs `pc_calc_skilltree`, unless its result is known.
    pub(super) fn skill_tree(&mut self, program: &Program, args: &mut [Value]) -> Result<Value> {
        const RULE: &str = "pc_calc_skilltree";
        let known = args.first().and_then(|p| p.obj().ok()).and_then(|p| self.tree_key(program, p));
        let (Some((player, list, key)), Some(rules)) = (known, self.engine.rules.clone()) else {
            return program.call(self, RULE, args);
        };
        let trees = &rules.trees.0;
        let found = trees.read().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
        if let Some(found) = found {
            let gone = key.skills.iter().filter(|(at, _)| found.binary_search_by_key(at, |f| f.0).is_err());
            let gone = gone.map(|(at, _)| (*at, [0; 3]));
            for (at, values) in gone.chain(found.iter().copied()) {
                let skill = self.entry(list, at.into()).obj()?;
                for (name, value) in FIELDS.into_iter().zip(values) {
                    self.set(skill, name, Value::Int(value));
                }
            }
            return Ok(Value::Null);
        }
        let result = program.call(self, RULE, args)?;
        // The first time it also notes at which level a job was changed.
        if self.tree_numbers(player).is_some_and(|numbers| numbers == key.numbers)
            && let Some(skills) = self.tree_skills(program, list)
        {
            let mut trees = trees.write().unwrap_or_else(|e| e.into_inner());
            if trees.len() >= MOST {
                trees.clear();
            }
            trees.insert(key, skills.into());
        }
        Ok(result)
    }

    /// The skills to save: neither those that only an effect or item gives,
    /// nor the levels those add.
    pub(super) fn learned(&mut self, program: &Program, player: Obj) -> Option<Vec<Skill>> {
        let flag = |name: &str| program.constant(name);
        let permanent = flag("SKILL_FLAG_PERMANENT")?;
        let granted = flag("SKILL_FLAG_PERM_GRANTED")?;
        let replaced = flag("SKILL_FLAG_REPLACED_LV_0")?;
        let list = self.part(player, "status").and_then(|s| self.part(s, "skill"))?;
        let all = self.tree_skills(program, list)?.into_iter();
        let learned = all.filter_map(|(_, [id, level, flag])| {
            let known = id != 0 && level != 0 && (flag == permanent || flag == granted || flag >= replaced);
            let level = if flag < replaced { level } else { flag - replaced };
            let flag = if flag == granted { granted } else { permanent };
            known.then_some(Skill { id: id as u16, level: level as u8, flag: flag as u8 })
        });
        Some(learned.collect())
    }

    /// `None` if it depends on more than that.
    fn tree_key(&mut self, program: &Program, player: Obj) -> Option<(Obj, Obj, Key)> {
        // Some groups know all skills.
        if self.int(player, "group_id") > 0 {
            return None;
        }
        // The spirit of a class adds skills, and so does a rank among taekwons.
        let effects = self.part(player, "sc").and_then(|sc| self.part(sc, "data"))?;
        let spirit = program.constant("SC_SPIRIT")?;
        if let Some(Node::Map(effects)) = self.engine.state.store.node(effects)
            && effects.find(spirit).is_some()
        {
            return None;
        }
        let numbers = self.tree_numbers(player)?;
        if program.constant("JOB_TAEKWON")? == numbers[0] {
            return None;
        }
        let list = self.part(player, "status").and_then(|s| self.part(s, "skill"))?;
        let skills = self.tree_skills(program, list)?;
        Some((player, list, Key { numbers, skills }))
    }

    fn tree_numbers(&mut self, player: Obj) -> Option<[i64; 9]> {
        let status = self.part(player, "status")?;
        let own = ["class_", "sex", "base_level", "job_level", "skill_point"].map(|name| self.int(status, name));
        let [second, third, fourth] =
            ["change_level_2nd", "change_level_3rd", "change_level_4th"].map(|name| self.int(player, name));
        let [job, sex, base, level, points] = own;
        Some([job, sex, base, level, points, second, third, fourth, self.int(player, "class_")])
    }

    /// All that are not empty, in order.
    pub(super) fn tree_skills(&mut self, program: &Program, list: Obj) -> Option<Vec<Entry>> {
        let mut places = [0; 3];
        for (place, name) in places.iter_mut().zip(FIELDS) {
            *place = program.place_of_field("s_skill", program.name(name)?)?;
        }
        let store = &self.engine.state.store;
        let mut skills = Vec::new();
        for (at, skill) in self.engine.state.list(list)?.iter().enumerate() {
            let Value::Obj(skill) = skill else { continue };
            let Some(Node::Record { values, .. }) = store.node(*skill) else { return None };
            let values = places.map(|place| values[place].int().unwrap_or(0));
            if values != [0; 3] {
                skills.push((at as u16, values));
            }
        }
        Some(skills)
    }
}
