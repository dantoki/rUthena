//! Sample plugin: every tenth monster a player kills drops everything it can.

use rusthena_plugin::{Player, Stat, hooks, monster_kind};

const LUCKY_EVERY: u32 = 10;
const CERTAIN: u32 = 10_000;

hooks! {
    command => luck,
    script_command => luck_of,
    before_drop => before_drop,
    after_death => after_death,
}

fn kills(player: Player) -> u32 {
    player.load("kills").and_then(|n| n.parse().ok()).unwrap_or(0)
}

fn left(player: Player) -> u32 {
    LUCKY_EVERY - kills(player) % LUCKY_EVERY
}

/// `@luck`
fn luck(player: Player, _command: u32) {
    let (name, level) = (player.name(), player.get(Stat::BaseLevel));
    player.tell(&format!("{name}, level {level}: {} kills, {} until a lucky one.", kills(player), left(player)));
}

/// `luck_of()` in scripts: kills until the next lucky one.
fn luck_of(player: Option<Player>, _command: u32) -> i64 {
    player.map_or(0, |p| left(p).into())
}

/// Called for each item a dead monster might drop, before it is counted.
fn before_drop(player: Player, _monster: u32, _item: u32, chance: u32) -> u32 {
    if left(player) == 1 { CERTAIN } else { chance }
}

fn after_death(who: u32, by: u32) {
    let player = Player(by);
    // Players die too, and some monsters are killed by nobody.
    if by != 0 && who != by && !player.name().is_empty() && monster_kind(by) == 0 {
        player.save("kills", &(kills(player) + 1).to_string());
    }
}
