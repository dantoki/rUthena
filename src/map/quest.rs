//! The quest log.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local, Timelike};
use rand::RngExt;
use rusthena_data::quests::TimeLimit;
use rusthena_data::{GameData, Mob};
use rusthena_protocol::Pos;
use rusthena_protocol::play::{self, Objective, QuestView};

use crate::map::{Floor, Map};
use crate::pc::{Player, Quest, QuestState, Stack};

fn unix_now() -> u32 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32)
}

fn deadline(limit: TimeLimit) -> u32 {
    const DAY: u32 = 86_400;
    match limit {
        TimeLimit::After(seconds) => unix_now() + seconds,
        TimeLimit::At { days, second } => {
            let today = Local::now().num_seconds_from_midnight();
            // The next time the clock shows it.
            unix_now() + DAY - (today + DAY - second % DAY) % DAY + days * DAY
        }
        TimeLimit::On { weekday, second } => {
            let now = Local::now();
            let passed = now.weekday().num_days_from_sunday() * DAY + now.num_seconds_from_midnight() % DAY;
            // A whole week if it is just now.
            unix_now() + 7 * DAY - (passed + 7 * DAY - (weekday * DAY + second) % (7 * DAY)) % (7 * DAY)
        }
    }
}

fn view<'a>(data: &'a GameData, quest: &Quest) -> QuestView<'a> {
    let hunts = data.quests.get(quest.id).map_or(&[][..], |q| &q.hunts);
    let objective = |(n, (mob, needed)): (usize, &(u32, u16))| Objective {
        mob: *mob,
        name: data.mobs.get(*mob).map_or(b"Monster", |m| m.name.as_bytes()),
        done: quest.counts.get(n).copied().unwrap_or(0),
        needed: *needed,
    };
    let active = quest.state == QuestState::Active;
    let objectives = hunts.iter().enumerate().map(objective).collect();
    QuestView { id: quest.id, active, started: 0, ends: quest.ends, objectives }
}

impl Player {
    pub(crate) fn send_quests(&self, data: &GameData) {
        let open = self.saved.quests.iter().filter(|q| q.state != QuestState::Complete);
        let list: Vec<_> = open.map(|q| view(data, q)).collect();
        self.send(play::quest_list(&list));
    }

    fn quest(&self, id: u32) -> Option<&Quest> {
        self.saved.quests.iter().find(|q| q.id == id)
    }

    pub(crate) fn add_quest(&mut self, data: &GameData, id: u32) -> Result<(), String> {
        let known = data.quests.get(id).ok_or_else(|| format!("quest {id} does not exist"))?;
        if self.quest(id).is_some() {
            return Err(format!("the player already has quest {id}"));
        }
        let quest = Quest {
            id,
            state: QuestState::Active,
            ends: known.limit.map_or(0, deadline),
            counts: vec![0; known.hunts.len()],
        };
        self.send(play::quest_added(&view(data, &quest)));
        if !quest.counts.is_empty() {
            self.send(play::quest_progress(&view(data, &quest)));
        }
        self.saved.quests.push(quest);
        Ok(())
    }

    pub(crate) fn finish_quest(&mut self, id: u32) -> Result<(), String> {
        let quest = self.saved.quests.iter_mut().find(|q| q.id == id);
        quest.ok_or_else(|| format!("the player does not have quest {id}"))?.state = QuestState::Complete;
        self.send(play::quest_removed(id));
        Ok(())
    }

    pub(crate) fn erase_quest(&mut self, id: u32) -> Result<(), String> {
        let at = self.saved.quests.iter().position(|q| q.id == id);
        self.saved.quests.remove(at.ok_or_else(|| format!("the player does not have quest {id}"))?);
        self.send(play::quest_removed(id));
        Ok(())
    }

    /// `checkquest`; -1 without the quest.
    pub(crate) fn check_quest(&self, data: &GameData, id: u32, what: i64) -> Result<i64, String> {
        const HAVE: i64 = 0;
        const PLAYTIME: i64 = 1;
        const HUNTING: i64 = 2;
        let Some(quest) = self.quest(id) else {
            return Ok(-1);
        };
        let expired = quest.ends < unix_now();
        Ok(match what {
            HAVE => (quest.state as i64).max(1),
            PLAYTIME if expired => 2,
            PLAYTIME => i64::from(quest.state == QuestState::Complete),
            HUNTING if quest.state != QuestState::Complete => {
                let hunts = data.quests.get(id).map_or(&[][..], |q| &q.hunts);
                let done = hunts.iter().zip(&quest.counts).all(|((_, needed), have)| have >= needed);
                match (done, expired) {
                    (true, _) => 2,
                    (_, true) => 1,
                    _ => 0,
                }
            }
            HUNTING => 0,
            other => return Err(format!("unknown question {other} about a quest")),
        })
    }
}

impl Map {
    /// Counts a kill for everyone who took part, and drops quest items.
    pub(crate) fn count_hunt(&mut self, wounds: &[(u32, u64)], mob: &Mob, pos: Pos, now: u64) {
        let game = self.game.clone();
        let mut drops = Vec::new();
        for (who, _) in wounds {
            let Some(player) = self.players.get_mut(who) else {
                continue;
            };
            let mut changed = Vec::new();
            for (at, quest) in player.saved.quests.iter_mut().enumerate() {
                let Some(known) = game.data.quests.get(quest.id).filter(|_| quest.state == QuestState::Active) else {
                    continue;
                };
                quest.counts.resize(known.hunts.len(), 0);
                for ((target, needed), count) in known.hunts.iter().zip(&mut quest.counts) {
                    if *target == mob.id && *count < *needed {
                        *count += 1;
                        changed.push(at);
                    }
                }
                let wanted = known.drops.iter().filter(|(target, ..)| *target == 0 || *target == mob.id);
                for (_, item, rate) in wanted {
                    if rand::rng().random_range(0..10_000) < *rate
                        && let Some(item) = game.data.items.named(item)
                    {
                        drops.push((*who, item.id));
                    }
                }
            }
            changed.dedup();
            for at in changed {
                player.send(play::quest_progress(&view(&game.data, &player.saved.quests[at])));
            }
        }
        for (who, item) in drops {
            self.drop_item(Floor { stack: Stack::new(item, 1), pos, owners: vec![who] }, now);
        }
    }
}
