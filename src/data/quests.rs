//! The quest table.

use std::collections::HashMap;

use tracing::warn;

use crate::{Mobs, Source};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeLimit {
    /// Seconds after the quest starts.
    After(u32),
    /// At this second of the day, after this many whole days.
    At { days: u32, second: u32 },
    /// At this second of a day of the week; Sunday is zero.
    On { weekday: u32, second: u32 },
}

#[derive(Debug, Clone, Default)]
pub struct Quest {
    pub id: u32,
    pub limit: Option<TimeLimit>,
    /// Monster id and count.
    pub hunts: Vec<(u32, u16)>,
    /// Monster id (zero for any), item name, rate out of 10,000.
    pub drops: Vec<(u32, String, u32)>,
}

#[derive(Debug, Default)]
pub struct Quests(HashMap<u32, Quest>);

impl Quests {
    pub(crate) fn load(source: &Source, mobs: &Mobs) -> anyhow::Result<Self> {
        let mob = |quest: u32, name: Option<&str>| match name.map(|n| (n, mobs.find(n))) {
            None => 0,
            Some((_, Some(mob))) => mob.id,
            Some((name, None)) => {
                warn!("quest {quest}: monster {name} is unknown");
                0
            }
        };
        let mut all = HashMap::new();
        for (id, node) in source.by_id("quest_db")? {
            let limit = node.text("TimeLimit").and_then(|text| {
                let limit = time_limit(text);
                if limit.is_none() {
                    warn!("quest {id}: time limit {text:?} is not usable");
                }
                limit
            });
            let targets = node.items("Targets").iter().filter(|t| t.number::<u16>("Count").unwrap_or(0) > 0);
            let hunts = targets.map(|t| (mob(id, t.text("Mob")), t.number("Count").unwrap_or(1))).collect();
            let drops = node.items("Drops").iter().filter_map(|d| {
                Some((mob(id, d.text("Mob")), d.text("Item")?.to_owned(), d.number("Rate").unwrap_or(10_000)))
            });
            all.insert(id, Quest { id, limit, hunts, drops: drops.collect() });
        }
        Ok(Self(all))
    }

    pub fn get(&self, id: u32) -> Option<&Quest> {
        self.0.get(&id)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// `+2h30mn` is a duration, `4h` a time of day, `7d 4h` one some days later,
/// and `Monday 4h` one of a day of the week.
fn time_limit(text: &str) -> Option<TimeLimit> {
    let (relative, text) = match text.strip_prefix('+') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    const WEEK: [&str; 7] = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
    let text = text.to_ascii_lowercase();
    let named = WEEK.iter().zip(0..).find_map(|(name, number)| Some((number, text.strip_prefix(name)?)));
    let (weekday, mut text) = named.map_or((None, &text[..]), |(number, rest)| (Some(number), rest));
    let (mut days, mut seconds) = (0, 0);
    while !text.trim_start().is_empty() {
        text = text.trim_start();
        let (count, rest) = text.split_at(text.find(|c: char| !c.is_ascii_digit())?);
        let end = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let (unit, rest) = rest.split_at(end);
        text = rest;
        let count: u32 = count.parse().ok()?;
        match unit {
            "d" => days += count,
            "h" => seconds += count * 3600,
            "mn" => seconds += count * 60,
            "s" => seconds += count,
            _ => return None,
        }
    }
    if let Some(weekday) = weekday {
        return Some(TimeLimit::On { weekday, second: seconds });
    }
    Some(if relative { TimeLimit::After(days * 86_400 + seconds) } else { TimeLimit::At { days, second: seconds } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_limits() {
        assert_eq!(time_limit("+3h"), Some(TimeLimit::After(10_800)));
        assert_eq!(time_limit("4h"), Some(TimeLimit::At { days: 0, second: 14_400 }));
        assert_eq!(time_limit("7d 4h"), Some(TimeLimit::At { days: 7, second: 14_400 }));
        assert_eq!(time_limit("+10mn"), Some(TimeLimit::After(600)));
        assert_eq!(time_limit("+2h30mn"), Some(TimeLimit::After(9000)));
        assert_eq!(time_limit("Monday 4h"), Some(TimeLimit::On { weekday: 1, second: 14_400 }));
        assert_eq!(time_limit("soon"), None);
    }
}
