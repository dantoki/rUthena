//! Commands of game masters, typed into the chat as `@name`.

use rusthena_cpp::Value;
use rusthena_plugins::Who;
use rusthena_protocol::{Pos, play};

use crate::map::{Effect, Map};
use crate::mob::Wave;
use crate::npc::shown_name;
use crate::pc::Stack;

/// Every name below; plugins cannot take them.
pub(crate) const COMMANDS: &[&str] = &[
    "warp",
    "mapmove",
    "jump",
    "load",
    "save",
    "item",
    "zeny",
    "monster",
    "spawn",
    "killmonsters",
    "killmonster",
    "heal",
    "alive",
    "revive",
    "level",
    "blevel",
    "lvup",
    "baselevel",
    "joblevel",
    "jlevel",
    "jlvl",
    "job",
    "jobchange",
    "stat",
    "stpoint",
    "where",
    "who",
    "announce",
    "broadcast",
    "help",
    "commands",
    "plugins",
    "reloadplugins",
    "agitstart",
    "agitstart2",
    "agitstart3",
    "agitend",
    "agitend2",
    "agitend3",
    "channel",
    "join",
    "autotrade",
    "at",
];

const HELP: &str = "@warp <map> [x y], @jump [x y], @item <id or name> [amount], @zeny <amount>, @monster <id or name> \
    [amount], @killmonsters, @heal, @alive, @level <by>, @joblevel <by>, @job <id>, @stat <points>, @save, @load, \
    @where, @who, @announce <text>, @plugins, @reloadplugins, \
    @agitstart, @agitend (also with 2 and 3), @join <#channel> [password], @channel, @autotrade";

impl Map {
    /// Runs a plugin's command if there is one this player may use.
    pub(crate) fn try_plugin_command(&mut self, id: u32, line: &str, who: Who) -> bool {
        let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
        let found = self.plugins.set().and_then(|s| s.command(&name.to_ascii_lowercase()));
        let found =
            found.filter(|(_, _, c)| who == Who::GameMaster || c.who == who).map(|(plugin, at, _)| (plugin, at));
        let Some((plugin, command)) = found else {
            return false;
        };
        self.plugin_command(id, plugin, command, rest.trim());
        true
    }

    pub(crate) fn game_master(&mut self, id: u32, line: &str, now: u64) {
        let answer = match self.try_plugin_command(id, line, Who::GameMaster) {
            true => String::new(),
            false => self.gm_command(id, line, now).unwrap_or_else(|problem| problem),
        };
        if let Some(player) = self.players.get_mut(&id) {
            tracing::info!("{} used @{line}", String::from_utf8_lossy(&player.saved.character.name));
            player.sync(&self.game.data);
            if !answer.is_empty() {
                player.tell(answer);
            }
        }
    }

    fn gm_command(&mut self, id: u32, line: &str, now: u64) -> Result<String, String> {
        let game = self.game.clone();
        let mut words = line.split_whitespace();
        let command = words.next().unwrap_or("").to_ascii_lowercase();
        let words: Vec<&str> = words.collect();
        let number = |n: usize, default: Option<i64>| match words.get(n) {
            Some(word) => word.parse::<i64>().map_err(|_| format!("{word} is not a number")),
            None => default.ok_or_else(|| "A number is missing.".to_owned()),
        };
        let coordinate = |n: usize| number(n, Some(0)).map(|v| v.clamp(0, u16::MAX.into()) as u16);
        let player = self.players.get_mut(&id).ok_or("You are not here.")?;
        let c = &mut player.saved.character;
        let warp = |map: String, pos: Pos| Effect::Warp { account_id: id, map, pos };
        Ok(match &*command {
            "warp" | "mapmove" => {
                let map = words.first().ok_or("Which map?")?.trim_end_matches(".gat");
                if !game.has_map(map) {
                    return Err(format!("There is no map {map}."));
                }
                self.effects.push(warp(map.to_owned(), Pos::new(coordinate(1)?, coordinate(2)?)));
                String::new()
            }
            "jump" => {
                self.effects.push(warp(self.name.clone(), Pos::new(coordinate(0)?, coordinate(1)?)));
                String::new()
            }
            "load" => {
                self.effects.push(warp(player.saved.home_map.clone(), player.saved.home));
                String::new()
            }
            "save" => {
                (player.saved.home_map, player.saved.home) = (self.name.clone(), player.saved.pos);
                "You will return here.".into()
            }
            "item" => {
                let name = words.first().ok_or("Which item?")?;
                let items = &game.data.items;
                let item = name.parse().ok().and_then(|id| items.get(id)).or_else(|| items.named(name));
                let item = item.ok_or_else(|| format!("There is no item {name}."))?;
                let amount = number(1, Some(1))?.clamp(1, 30_000) as u16;
                match player.give(&game.data, Stack::new(item.id, amount)) {
                    Ok(()) => format!("{amount} x {}", item.name),
                    Err(reason) => return Err(format!("That did not work: {reason:?}.")),
                }
            }
            "zeny" => {
                player.change_zeny(number(0, None)?);
                String::new()
            }
            "monster" | "spawn" => {
                let name = words.first().ok_or("Which monster?")?;
                let mob = game.data.mobs.find(name).ok_or_else(|| format!("There is no monster {name}."))?;
                let count = number(1, Some(1))?.clamp(1, 100) as u32;
                let pos = player.saved.pos;
                let low = Pos::new(pos.x.saturating_sub(3), pos.y.saturating_sub(3));
                let area = (low, Pos::new(pos.x + 3, pos.y + 3));
                let wave =
                    Wave { name: shown_name("", mob), mob: mob.clone(), count, area, event: None, first_id: None };
                self.add_wave(&wave, now);
                String::new()
            }
            "killmonsters" | "killmonster" => {
                self.order(crate::map::Order::KillMonsters { event: None }, now);
                String::new()
            }
            "heal" => {
                self.heal(id, i32::MAX.into(), i32::MAX.into());
                String::new()
            }
            "alive" | "revive" => {
                self.revive(id, 100);
                String::new()
            }
            "level" | "blevel" | "lvup" | "baselevel" => {
                let level = i64::from(c.base_level) + number(0, Some(1))?;
                self.set_param(id, 11, level)?;
                self.heal(id, i32::MAX.into(), i32::MAX.into());
                String::new()
            }
            "joblevel" | "jlevel" | "jlvl" => {
                let level = i64::from(c.job_level) + number(0, Some(1))?;
                self.set_param(id, 55, level)?;
                String::new()
            }
            "job" | "jobchange" => {
                self.change_job(id, number(0, None)?)?;
                String::new()
            }
            "stat" | "stpoint" => {
                let points = i64::from(c.status_points) + number(0, None)?;
                self.set_param(id, 9, points)?;
                String::new()
            }
            "where" => format!("{} {} {}", self.name, player.saved.pos.x, player.saved.pos.y),
            "who" => format!("{} players here, {} on the server", self.players.len(), game.players()),
            "announce" | "broadcast" => {
                self.effects.push(Effect::Everyone(play::announce(words.join(" ").as_bytes(), false)));
                String::new()
            }
            "help" | "commands" => {
                let more = self.plugins.set().into_iter().flat_map(|s| s.commands());
                more.fold(HELP.to_owned(), |all, c| format!("{all}, @{} {}", c.name, c.help).trim_end().to_owned())
            }
            "plugins" => {
                let all = self.plugins.set().into_iter().flat_map(|s| &s.plugins);
                let names: Vec<_> = all.map(|p| format!("{} {}", p.manifest.name, p.manifest.version)).collect();
                if names.is_empty() { "There are no plugins.".into() } else { names.join(", ") }
            }
            "reloadplugins" => {
                self.effects.push(Effect::ReloadPlugins(player.link.outbox.clone()));
                String::new()
            }
            "agitstart" | "agitstart2" | "agitstart3" | "agitend" | "agitend2" | "agitend3" => {
                let kind = command.trim_start_matches("agit").trim_start_matches(char::is_alphabetic);
                let way = if command.contains("start") { "start" } else { "end" };
                let rule = format!("guild_agit{kind}_{way}");
                match self.with_rules(|map| map.rule(&rule, &mut [])).truth() {
                    true => format!("The siege {}.", if way == "start" { "begins" } else { "ends" }),
                    false => "Nothing to change.".into(),
                }
            }
            "autotrade" | "at" => {
                self.autotrade(id, 0);
                String::new()
            }
            "channel" | "join" if self.has_rules() => {
                let mut words = words.iter().map(|w| (*w).to_owned());
                self.with_rules(|map| {
                    let (Some(unit), Some(program)) = (map.unit(id), map.program()) else { return Ok(String::new()) };
                    let mut args = vec![Value::Obj(unit), program.new_text(map, command)];
                    args.extend((0..4).map(|_| program.new_text(map, words.next().unwrap_or_default())));
                    match map.rule("host_channel_command", &mut args).truth() {
                        true => Ok(String::new()),
                        false => Err("@channel create, delete, list, setcolor, setopt, leave, bindto, unbind, ban, \
                                      unban, unbanall, banlist or kick, then #name"
                            .to_owned()),
                    }
                })?
            }
            other => return Err(format!("There is no command @{other}. Try @help.")),
        })
    }
}
