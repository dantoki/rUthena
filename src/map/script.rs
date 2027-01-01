//! What scripts can do to the game.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, PoisonError};

use rusthena_data::{Item, Mob};
use rusthena_protocol::play;
use rusthena_protocol::{Bytes, Pos};
use rusthena_script::compile::Op;
use rusthena_script::vm::Args;
use rusthena_script::{Flow, Host, Program, Scope, Symbol, Thread, Value, VarRef, Vars};
use tracing::{debug, warn};

use crate::copies::Changes;
use crate::map::{Effect, Map, NpcChange, Order};
use crate::mob::{Monster, Wave};
use crate::npc::{NOWHERE, Npc, shown_name};
use crate::patterns::{PatternChange, count_groups};
use crate::pc::{Player, Stack, pickup_failed};
use crate::rules::command::{BY_SCRIPT, FOR_PLAYER, Goal};
use crate::status::{self, PLACES};
use crate::talk::{Event, Menu, Wait, is_real};
use crate::waiting::{Joining, PATIENCE, Question, Who};

macro_rules! commands {
    ($($name:ident $(= $alias:literal)*),* $(,)?) => {
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Kind { $($name),* }

        static KINDS: LazyLock<HashMap<Symbol, Kind>> = LazyLock::new(|| {
            HashMap::from([$((Symbol::new(stringify!($name)), Kind::$name) $(, (Symbol::new($alias), Kind::$name))*),*])
        });
    };
}

commands! {
    // dialogue
    mes, mesf, next, close, close2, close3, clear, menu, select, prompt, input, progressbar,
    cutin, sleep, sleep2, mesitemlink, mesitemicon,
    // the player
    strcharinfo, getcharid, rid2name, playerattached, attachrid, detachrid, isloggedin, isdead, readparam,
    warp = "warpchar", savepoint = "save", getsavepoint, heal, percentheal, itemheal, recovery,
    getexp, jobchange, jobname, eaclass, roclass, statusup, statusup2, resetstatus,
    getlook, setlook = "changelook", setpcblock, getpcblock, getgmlevel = "getgroupid",
    getbaseexp_ratio, getjobexp_ratio, addtimer, deltimer, message, dispbottom,
    // items
    getitem, getitem2, delitem, countitem, checkweight, checkweight2, getinventorylist, makeitem, consumeitem,
    getitemname, getitemslots, getiteminfo, getequipid, getequipname, getequipisequiped, getequiprefinerycnt,
    getequipweaponlv, getequipisenableref, getequipcardcnt, getequipcardid, isequipped, isequippedcnt, nude, delequip, callshop,
    // quests
    setquest, completequest, erasequest, changequest, checkquest, isbegin_quest,
    // NPCs
    strnpcinfo, getnpcid, npctalk, unittalk, enablenpc, disablenpc, hideonnpc, hideoffnpc,
    cloakonnpc, cloakoffnpc, cloakonnpcself, cloakoffnpcself, isnpccloaked, getvariableofnpc,
    setnpcdisplay, movenpc, unloadnpc, duplicate, duplicate_dynamic, flagemblem,
    donpcevent, doevent, initnpctimer, startnpctimer, stopnpctimer, getnpctimer, setnpctimer, attachnpctimer,
    detachnpctimer,
    // monsters
    getunitdata, setunitdata,
    monster, areamonster, summon, killmonster, killmonsterall, mobcount, getmonsterinfo, strmobinfo, unitkill, unitexists,
    // maps
    mapwarp, areawarp, getmapusers, getareausers, getusers, getmapxy, getmapflag, setmapflag, removemapflag,
    checkcell, getfreecell,
    announce, mapannounce, areaannounce, viewpoint, viewpointmap, emotion, pushpc, jobcanentermap, specialeffect, specialeffect2, soundeffect, soundeffectall,
    // instances
    instance_npcname, instance_announce, getinstancevar = "getvariableofinstance", setinstancevar,
    // the server
    getbattleflag, checkre, atcommand = "charcommand", useatcmd,
    // Done by the imported rules. Without them the answer is 0.
    later = "getskilllv" = "getpartyname" = "getguildname" = "getpartnerid" = "getchildid" = "getmotherid"
        = "getfatherid" = "is_guild_leader" = "getgdskilllv" = "basicskillcheck" = "getguildmaster"
        = "is_party_leader" = "getguildinfo" = "getpartymember" = "getpartyleader" = "agitcheck" = "agitcheck2"
        = "agitcheck3" = "vip_status" = "vip_time" = "isnight" = "ismounting" = "checkcart" = "checkfalcon"
        = "checkriding" = "checkmadogear" = "checkwug" = "checkdragon" = "checkoption" = "checkoption1"
        = "checkvending" = "checkchatting" = "checkidle" = "getstatus" = "getbrokencount" = "getbrokenid"
        = "getpetinfo" = "gethominfo" = "getmercinfo" = "mercenary_get_calls" = "mercenary_get_faith"
        = "countbound" = "getstrequip" = "achievementexists" = "hascashmount" = "transform" = "active_transform"
        = "showevent" = "achievementcomplete" = "achievementupdate" = "achievementadd" = "achievementinfo"
        = "bonus_script_clear" = "sc_end" = "sc_end_class" = "playbgm" = "playbgmall" = "navigateto"
        = "showscript" = "showdigit" = "enable_items" = "disable_items" = "misceffect" = "resetskill"
        = "setcell" = "setwall" = "delwall" = "camerainfo" = "opentips" = "macro_detector" = "stopeffect"
        = "removespecialeffect" = "partybooking" = "delcell" = "getcastledata" = "getcastlename"
        = "instance_check_party" = "instance_check_guild" = "instance_id" = "setunittitle" = "npcskill"
        = "npcskilleffect" = "questinfo" = "questinfo_refresh" = "waitingroom" = "delwaitingroom"
        = "enablewaitingroomevent" = "disablewaitingroomevent" = "logmes" = "npcspeed" = "npcstop" = "npcwalkto"
        = "ignoretimeout" = "unitstopwalk" = "unitstopattack" = "getwaitingroomstate" = "skilleffect",
    enable_command, disable_command,
    // Scripts that wait, and the rest that needs more than the rules.
    awake, addrid, progressbar_npc, query_sql = "query_logsql", escape_sql, md5, preg_match, getcharip, is_function,
    defpattern, activatepset, deactivatepset, deletepset,
    debugmes = "errormes",
}

impl Kind {
    /// The rules, if there are any, know more about these than we do here.
    fn is_simple(self) -> bool {
        use Kind::*;
        matches!(
            self,
            later
                | callshop
                | getunitdata
                | setunitdata
                | getmonsterinfo
                | strmobinfo
                | setlook
                | getlook
                | recovery
                | getgmlevel
                | unitkill
                | jobcanentermap
                | jobname
                | roclass
                | eaclass
                | delitem
                | getitem
                | getitem2
                | countitem
                | checkweight
                | checkweight2
                | getinventorylist
                | jobchange
                | resetstatus
                | statusup
                | statusup2
                | getexp
                | getequipid
                | getequipname
                | getequipisequiped
                | getequiprefinerycnt
                | getequipweaponlv
                | getequipisenableref
                | getequipcardcnt
                | getequipcardid
                | isequipped
                | isequippedcnt
                | nude
                | delequip
                | getitemname
                | getitemslots
                | getiteminfo
                | getmapxy
                | savepoint
                | getsavepoint
                | summon
        )
    }

    /// Finds units on any map. Those of the rules are sent on by themselves.
    fn is_about_unit(self) -> bool {
        use Kind::*;
        matches!(self, unitexists | rid2name | unittalk | emotion)
    }

    /// A mistake in these changes nothing a player could profit from.
    fn is_harmless(self) -> bool {
        use Kind::*;
        matches!(
            self,
            enablenpc
                | disablenpc
                | hideonnpc
                | hideoffnpc
                | cloakonnpc
                | cloakoffnpc
                | setnpcdisplay
                | movenpc
                | npctalk
                | unittalk
                | specialeffect
                | specialeffect2
                | emotion
                | viewpoint
                | setquest
                | completequest
                | erasequest
                | changequest
                | initnpctimer
                | startnpctimer
                | stopnpctimer
                | setnpctimer
                | announce
                | mapannounce
                | areaannounce
                | instance_announce
                | getareausers
                | checkcell
                | getfreecell
                | getmapflag
                | setmapflag
                | removemapflag
                | monster
                | areamonster
                | killmonster
                | killmonsterall
                | mobcount
                | warp
                | mapwarp
                | areawarp
                | strcharinfo
                | readparam
                | isdead
                | dispbottom
                | message
                | mes
                | mesf
                | mesitemlink
                | mesitemicon
                | cutin
                | clear
                | heal
                | percentheal
                | itemheal
                | soundeffect
                | soundeffectall
                | donpcevent
                | doevent
                | addtimer
                | deltimer
                | attachnpctimer
                | detachnpctimer
                | unloadnpc
        )
    }
}

/// Whether scripts can use this command.
pub fn is_known(name: Symbol) -> bool {
    KINDS.contains_key(&name) || rusthena_script::builtins::names().any(|n| n == name)
}

/// Whether this part of the server runs it, whatever the rules have.
#[cfg(test)]
pub(crate) fn is_own(name: Symbol) -> bool {
    KINDS.get(&name).is_some_and(|kind| !kind.is_simple()) || !KINDS.contains_key(&name) && is_known(name)
}

/// The first command of a script that does not work yet.
pub fn unknown_command(program: &Program) -> Option<Symbol> {
    static BUILTIN: LazyLock<std::collections::HashSet<Symbol>> =
        LazyLock::new(|| rusthena_script::builtins::names().collect());
    program.code.iter().find_map(|op| match op {
        Op::Command { name, .. } if !KINDS.contains_key(name) && !BUILTIN.contains(name) => Some(*name),
        _ => None,
    })
}

/// A script's view of its map.
pub(crate) struct ScriptHost<'a> {
    pub map: &'a mut Map,
    pub now: u64,
    pub player: Option<u32>,
    pub npc: Arc<Npc>,
    pub wait: Wait,
    pub dialogue: bool,
    /// How often the command has been sent on from map to map.
    pub hops: u8,
    /// Whether the script can stop here and go on later.
    pub waits: bool,
    /// Who waits for what this command gives.
    pub reply: Option<crate::waiting::Address>,
    /// The player that `clone` copies on another map.
    pub model: Option<Box<crate::pc::Saved>>,
}

impl<'a> ScriptHost<'a> {
    pub fn new(map: &'a mut Map, now: u64, player: Option<u32>, npc: Arc<Npc>) -> Self {
        Self {
            map,
            now,
            player,
            npc,
            wait: Wait::Nothing,
            dialogue: false,
            hops: 0,
            waits: false,
            reply: None,
            model: None,
        }
    }
}

const BC_MAP: i64 = 1;
const BC_AREA: i64 = 2;
const BC_SELF: i64 = 3;
/// A `send_target` of rAthena, not to be mixed up with `bc_self`.
const SELF: i64 = 24;
/// The answer of a command that leaves this case to the rules.
const ASK_RULES: &str = "only the rules know this";
const NO_PLAYER: &str = "no player is attached";

fn cell(v: i64) -> u16 {
    v.clamp(0, u16::MAX.into()) as u16
}

fn count(v: i64) -> u32 {
    v.clamp(0, u32::MAX.into()) as u32
}

fn text(bytes: &[u8]) -> Value {
    Value::text(String::from_utf8_lossy(bytes))
}

impl Host for ScriptHost<'_> {
    fn get(&mut self, var: VarRef) -> Result<Value, String> {
        Ok(match var.scope {
            Scope::Character => self.attached()?.saved.vars.get(var),
            Scope::CharacterTemp => self.attached()?.temp.get(var),
            Scope::Account => self.attached()?.saved.account_vars.get(var),
            Scope::Server => self.map.game.server_vars().get(var),
            Scope::ServerTemp => self.map.game.temp_vars().get(var),
            Scope::Instance => self.instance_vars(var, |vars| vars.get(var)),
            Scope::Param => {
                let game = self.map.game.clone();
                let player = self.attached()?;
                let known = param_of(&game.data, player, var.frame);
                let id = self.id()?;
                Value::Int(known.or_else(|| self.map.rule_param(id, var.frame)).unwrap_or(0))
            }
            Scope::Npc => self.npc_vars(var, |vars| vars.get(var)).unwrap_or(var.empty()),
            Scope::Local => var.empty(),
        })
    }

    fn set(&mut self, var: VarRef, value: Value) -> Result<(), String> {
        /// Saved with the character, so scripts gone wrong must not fill the database.
        const MOST: u32 = 100_000;
        let room = |len: u32| if len < MOST { Ok(()) } else { Err(format!("{} is too large", var.name.name())) };
        match var.scope {
            Scope::Character => {
                let vars = &mut self.attached()?.saved.vars;
                room(vars.len(var.name).max(var.index))?;
                vars.set(var, value);
            }
            Scope::CharacterTemp => self.attached()?.temp.set(var, value),
            Scope::Account => {
                let vars = &mut self.attached()?.saved.account_vars;
                room(vars.len(var.name).max(var.index))?;
                vars.set(var, value);
            }
            Scope::Server => {
                self.map.game.server_vars().set(var, value);
                self.map.game.mark_changed();
            }
            Scope::ServerTemp => self.map.game.temp_vars().set(var, value),
            Scope::Instance => self.instance_vars(var, |vars| vars.set(var, value)),
            Scope::Param => {
                let id = self.id()?;
                self.map.set_param(id, var.frame, value.as_int())?;
            }
            Scope::Npc => {
                self.npc_vars(var, |vars| vars.set(var, value));
            }
            Scope::Local => {}
        }
        Ok(())
    }

    fn set_of(&mut self, character: i64, var: VarRef, value: Value) -> Result<(), String> {
        let found = u32::try_from(character).ok().and_then(|id| self.map.game.online_by_id(id));
        let account = found.ok_or_else(|| format!("there is no player {character}"))?;
        if !self.map.players.contains_key(&account) {
            self.map.effects.extend(crate::errand::set_elsewhere(self, account, var, value));
            return Ok(());
        }
        let before = self.player.replace(account);
        let result = self.set(var, value);
        self.player = before;
        result
    }

    fn array_len(&mut self, var: VarRef) -> u32 {
        let player = self.player.and_then(|id| self.map.players.get(&id));
        match var.scope {
            Scope::Character => player.map_or(0, |p| p.saved.vars.len(var.name)),
            Scope::CharacterTemp => player.map_or(0, |p| p.temp.len(var.name)),
            Scope::Account => player.map_or(0, |p| p.saved.account_vars.len(var.name)),
            Scope::Server => self.map.game.server_vars().len(var.name),
            Scope::ServerTemp => self.map.game.temp_vars().len(var.name),
            Scope::Instance => self.instance_vars(var, |vars| vars.len(var.name)),
            Scope::Npc => self.npc_vars(var, |vars| vars.len(var.name)).unwrap_or(0),
            Scope::Local | Scope::Param => 0,
        }
    }

    fn command(&mut self, thread: &mut Thread, name: Symbol, args: Args) -> Result<Flow, String> {
        let known = KINDS.get(&name).filter(|k| !k.is_simple() || !self.map.has_rule_command(name));
        let Some(kind) = known else {
            if self.map.plugins.set().is_some_and(|s| s.script_command(&name.name()).is_some()) {
                let values = args.0.iter().map(|v| thread.value(self, v)).collect::<Result<_, _>>()?;
                let answer = self.map.plugin_script_command(&name.name(), self.player, values);
                return answer.unwrap_or(Ok(Value::Int(0))).map(Flow::Value);
            }
            if self.map.has_rule_command(name) {
                if let Some(goal) = self.other_map(thread, name, &args.0)
                    && let Some(flow) = self.run_elsewhere(thread, name, &args.0, goal)?
                {
                    return Ok(flow);
                }
                let result = self.rule_command(thread, name, &args);
                self.repeat(thread, name, &args.0)?;
                return match self.map.elsewhere.take() {
                    Some(id) => {
                        let flow = self.run_elsewhere(thread, name, &args.0, Goal::Player(id))?;
                        Ok(flow.unwrap_or(Flow::Value(Value::Int(0))))
                    }
                    None => result,
                };
            }
            return Err("this command is not supported yet".into());
        };
        let (kind, line) = (*kind, thread.line());
        if kind.is_about_unit()
            && let Some(goal) = self.other_map(thread, name, &args.0)
            && let Some(flow) = self.run_elsewhere(thread, name, &args.0, goal)?
        {
            return Ok(flow);
        }
        let result = self.run(kind, thread, &args);
        if let Some(id) = self.map.elsewhere.take() {
            let flow = self.run_elsewhere(thread, name, &args.0, Goal::Player(id))?;
            return Ok(flow.unwrap_or(Flow::Value(Value::Int(0))));
        }
        match result {
            // The rules may know what to do without it.
            Err(e) if (e.ends_with(" is missing") || e == ASK_RULES) && self.map.has_rule_command(name) => {
                self.rule_command(thread, name, &args)
            }
            // rAthena reports these and carries on, and its scripts rely on it.
            Err(e) if kind.is_harmless() => {
                let problem = format!("{} line {line}: {}: {e}", thread.program.name, name.name());
                if self.map.game.note_problem(&problem) {
                    debug!("{problem}");
                }
                let texts = matches!(kind, Kind::strcharinfo | Kind::mesitemlink | Kind::mesitemicon);
                Ok(Flow::Value(if texts { Value::text("") } else { Value::Int(0) }))
            }
            other => other,
        }
    }

    fn function(&self, name: Symbol) -> Option<Arc<Program>> {
        self.map.game.function(&name)
    }
}

pub(crate) fn param_of(data: &rusthena_data::GameData, player: &Player, id: u32) -> Option<i64> {
    const KILLED_BY: u32 = 121;
    const KILLED: u32 = 122;
    match id {
        24 => Some(player.weight.into()),
        25 => Some(player.stats.max_weight.into()),
        KILLED_BY => Some(player.killer.into()),
        KILLED => Some(player.killed.into()),
        _ => status::character_param(data, &player.saved, id),
    }
}

impl ScriptHost<'_> {
    /// The `.name` variables of the NPC whose id is in the reference.
    fn npc_vars<T>(&self, var: VarRef, act: impl FnOnce(&mut Vars) -> T) -> Option<T> {
        let npc = self.map.game.npc(var.frame)?;
        let program = npc.program()?;
        Some(act(&mut program.vars.lock().unwrap_or_else(PoisonError::into_inner)))
    }

    /// The `'name` variables, which all maps of an instance share. The number
    /// of the instance is in the reference, or it is that of the NPC.
    fn instance_vars<T>(&mut self, var: VarRef, act: impl FnOnce(&mut Vars) -> T) -> T {
        let id = if var.frame == 0 { self.npc.instance } else { var.frame };
        let own = self.map.dungeon.clone().filter(|d| d.id == id);
        match own.or_else(|| self.map.game.dungeons.find(id)) {
            Some(dungeon) => act(&mut dungeon.vars()),
            None => act(&mut self.map.instance_vars),
        }
    }

    /// The number of a running instance; that of the NPC if none is given.
    fn instance_at(&mut self, t: &Thread, args: &Args, n: usize) -> Result<u32, String> {
        let id = match t.int_or(self, args, n, 0)? {
            0 => self.npc.instance,
            id => count(id),
        };
        let known = self.map.game.dungeons.find(id).map(|d| d.id);
        known.ok_or_else(|| format!("there is no instance {id}"))
    }

    fn id(&self) -> Result<u32, String> {
        self.player.filter(|id| self.map.players.contains_key(id)).ok_or_else(|| NO_PLAYER.into())
    }

    fn attached(&mut self) -> Result<&mut Player, String> {
        self.player.and_then(|id| self.map.players.get_mut(&id)).ok_or_else(|| NO_PLAYER.into())
    }

    fn send(&mut self, packet: Bytes) -> Result<(), String> {
        self.attached().map(|p| p.send(packet))
    }

    /// The player named by a character id, account id or name, or the attached
    /// one. Only finds players on this map.
    fn who(&mut self, t: &Thread, args: &Args, n: usize) -> Result<u32, String> {
        if n >= args.len() {
            return self.id();
        }
        let wanted = t.value(self, &args.0[n])?;
        let mut players = self.map.players.values();
        let found = match &wanted {
            Value::Str(name) if !name.is_empty() => players.find(|p| p.saved.character.name == name.as_bytes()),
            other => match other.as_int() {
                0 => return self.id(),
                id => players.find(|p| i64::from(p.saved.character.id) == id || i64::from(p.id()) == id),
            },
        };
        if let Some(found) = found {
            return Ok(found.id());
        }
        self.map.elsewhere = match &wanted {
            Value::Str(name) => self.map.game.online_named(name.as_bytes(), false),
            id => self.map.game.online_by_id(count(id.as_int())),
        };
        Err(format!("there is no player {} on this map", wanted.as_text()))
    }

    fn item(&mut self, t: &Thread, args: &Args, n: usize) -> Result<Arc<Item>, String> {
        let raw = args.raw(n).ok_or("an item is missing")?;
        let value = t.value(self, raw)?;
        let items = &self.map.game.data.items;
        let item = match &value {
            Value::Str(name) => items.named(name),
            other => u32::try_from(other.as_int()).ok().and_then(|id| items.get(id)),
        };
        item.cloned().ok_or_else(|| format!("item {} does not exist", value.as_text()))
    }

    fn mob(&mut self, t: &Thread, args: &Args, n: usize) -> Result<Option<Arc<Mob>>, String> {
        let name = t.text(self, args, n)?;
        Ok(self.map.game.data.mobs.find(&name).cloned())
    }

    /// The NPC named by an argument, or the script's own.
    fn npc_at(&mut self, t: &Thread, args: &Args, n: usize) -> Result<Arc<Npc>, String> {
        if n >= args.len() {
            return Ok(self.npc.clone());
        }
        let name = t.text(self, args, n)?;
        if name.is_empty() {
            return Ok(self.npc.clone());
        }
        let by_id = || self.map.game.npc(name.parse().ok()?);
        let npc = self.map.game.npc_named(&name).or_else(by_id);
        npc.ok_or_else(|| format!("NPC {name} does not exist"))
    }

    fn map_at(&mut self, t: &Thread, args: &Args, n: usize) -> Result<String, String> {
        let name = t.text(self, args, n)?;
        let name = name.strip_suffix(".gat").unwrap_or(&name);
        Ok(if name == "this" { self.map.name.clone() } else { name.to_owned() })
    }

    fn known_map(&mut self, t: &Thread, args: &Args, n: usize) -> Result<String, String> {
        let name = self.map_at(t, args, n)?;
        if self.map.game.has_map(&name) { Ok(name) } else { Err(format!("map {name} does not exist")) }
    }

    fn pos_at(&mut self, t: &Thread, args: &Args, n: usize) -> Result<Pos, String> {
        Ok(Pos::new(cell(t.int(self, args, n)?), cell(t.int(self, args, n + 1)?)))
    }

    /// Two corners, lower one first.
    fn area_at(&mut self, t: &Thread, args: &Args, n: usize) -> Result<(Pos, Pos), String> {
        let (a, b) = (self.pos_at(t, args, n)?, self.pos_at(t, args, n + 2)?);
        Ok((Pos::new(a.x.min(b.x), a.y.min(b.y)), Pos::new(a.x.max(b.x), a.y.max(b.y))))
    }

    /// Does something to a map, here or on another worker.
    fn order(&mut self, map: String, order: Order) {
        if map == self.map.name {
            self.map.order(order, self.now);
        } else {
            self.map.effects.push(Effect::Order { map, order });
        }
    }

    fn change(&mut self, npc: &Npc, change: NpcChange) {
        self.order(npc.map.clone(), Order::Npc { id: npc.id, change });
    }

    /// Where the script's NPC is, or its player if it has no place.
    fn here(&self) -> Option<(u32, Pos)> {
        let npc = self.map.npcs.get(&self.npc.id).filter(|_| is_real(&self.npc)).map(|s| (s.npc.id, s.pos));
        npc.or_else(|| self.map.players.get(&self.player?).map(|p| (p.id(), p.pos())))
    }

    fn unit_pos(&self, id: u32) -> Option<Pos> {
        let map = &self.map;
        let player = map.players.get(&id).map(Player::pos);
        player.or_else(|| map.npcs.get(&id).map(|s| s.pos)).or_else(|| map.monsters.get(&id).map(|m| m.pos))
    }

    fn show_from(&self, id: u32, packet: &Bytes) {
        if let Some(pos) = self.unit_pos(id) {
            self.map.show(pos, 0, packet);
        }
    }

    /// Opens a menu. Each argument can hold several choices separated by `:`.
    fn ask(&mut self, options: &[(Arc<str>, Option<u32>)], prompt: bool) -> Result<Flow, String> {
        let mut choices = Vec::new();
        let mut shown: Vec<&str> = Vec::new();
        let mut number = 0;
        for (option, label) in options {
            for choice in option.split(':') {
                number += 1;
                if !choice.is_empty() {
                    choices.push((number, *label));
                    shown.push(choice);
                }
            }
        }
        if choices.is_empty() {
            return Err("there is nothing to choose from".into());
        }
        let npc = self.npc.id;
        self.send(play::menu(npc, shown.join(":").as_bytes()))?;
        self.wait = Wait::Menu(Menu { choices, prompt });
        Ok(Flow::Wait)
    }

    fn worn(&mut self, t: &Thread, args: &Args, at: usize, who: usize) -> Result<Option<(u16, Stack)>, String> {
        let place = usize::try_from(t.int(self, args, at)?).ok().and_then(|i| PLACES.get(i).copied()).unwrap_or(0);
        let id = self.who(t, args, who)?;
        let player = &self.map.players[&id];
        Ok(player.worn_at(place).and_then(|slot| Some((slot, player.stack(slot)?.clone()))))
    }

    /// Takes something away; the script must not go on when that fails.
    fn take(&mut self, id: u32, item: &Item, amount: u32) -> Result<(), String> {
        let game = self.map.game.clone();
        let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
        let worn = |p: &Player| p.saved.inventory.iter().flatten().filter(|s| s.worn != 0).count();
        let before = worn(player);
        if !player.take_kind(&game.data, item.id, amount) {
            return Err(format!("the player does not have {amount} x {}", item.name));
        }
        if worn(player) != before {
            self.map.dress(id);
        }
        Ok(())
    }

    fn give(&mut self, id: u32, stack: Stack) -> Result<(), String> {
        let game = self.map.game.clone();
        let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
        if let Err(reason) = player.give(&game.data, stack) {
            player.send(pickup_failed(reason));
        }
        Ok(())
    }

    /// A color, which scripts write as a number or as a text like "0xFF0000".
    fn color_at(&mut self, t: &Thread, args: &Args, n: usize) -> Result<i64, String> {
        let Some(raw) = args.raw(n) else { return Ok(0) };
        Ok(match t.value(self, raw)? {
            Value::Str(text) => rusthena_script::value::parse_based(&text, 0),
            other => other.as_int(),
        })
    }

    /// Where monsters are to appear: negative numbers mean next to the player.
    fn spawn_area(
        &mut self,
        t: &Thread,
        args: &Args,
        n: usize,
        corners: usize,
        map: &str,
    ) -> Result<(Pos, Pos), String> {
        let near = t.int(self, args, n)? < 0 || t.int(self, args, n + 1)? < 0;
        if near
            && map == self.map.name
            && let Ok(player) = self.attached()
        {
            let pos = player.pos();
            let low = Pos::new(pos.x.saturating_sub(1), pos.y.saturating_sub(1));
            return Ok((low, Pos::new(pos.x + 1, pos.y + 1)));
        }
        if corners == 2 {
            return self.area_at(t, args, n);
        }
        let pos = self.pos_at(t, args, n)?;
        Ok((pos, pos))
    }

    /// Whether only the rules know all of this: a random monster, or one with
    /// a size or a behaviour of its own.
    fn asks_much(&mut self, t: &Thread, args: &Args, map: &str, mob: usize) -> Result<bool, String> {
        if map != self.map.name || !self.map.has_rules() {
            return Ok(false);
        }
        let random = args.raw(mob).map(|raw| t.value(self, raw)).transpose()?.is_some_and(|v| v.as_int() < 0);
        Ok(random || t.int_or(self, args, mob + 3, 0)? != 0 || t.int_or(self, args, mob + 4, 0)? != 0)
    }

    fn announce(
        &mut self,
        t: &Thread,
        args: &Args,
        n: usize,
        map: Option<String>,
        area: Option<(Pos, Pos)>,
    ) -> Result<(), String> {
        let message = t.text(self, args, n)?;
        let flag = t.int_or(self, args, n + 1, 0)?;
        let color = self.color_at(t, args, n + 2)?;
        let size = t.int_or(self, args, n + 4, 12)?;
        let packet = if color != 0 {
            play::announce_colored(message.as_bytes(), color as u32, cell(size))
        } else {
            play::announce(message.as_bytes(), flag & 0x10 != 0)
        };
        if let Some(map) = map {
            match area {
                None => self.order(map, Order::Show(packet)),
                Some(area) => self.order(map, Order::ShowIn(area, packet)),
            }
            return Ok(());
        }
        match flag & 7 {
            BC_SELF => self.send(packet)?,
            BC_AREA => {
                if let Some((_, pos)) = self.here() {
                    self.map.show(pos, 0, &packet);
                }
            }
            BC_MAP => self.order(self.map.name.clone(), Order::Show(packet)),
            _ => self.map.effects.push(Effect::Everyone(packet)),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn(
        &mut self,
        t: &mut Thread,
        map: String,
        area: (Pos, Pos),
        name: &str,
        mob: Option<Arc<Mob>>,
        count: u32,
        event: &str,
    ) -> Result<(), String> {
        let mob = mob.ok_or("the monster does not exist")?;
        let event = Some(event).filter(|e| e.contains("::")).map(Arc::from);
        let mut wave = Wave { name: shown_name(name, &mob), mob, count, area, event, first_id: None };
        let ids = if map == self.map.name {
            self.map.add_wave(&wave, self.now)
        } else {
            // The script wants to know them before they are there.
            let count = count.min(crate::mob::MOST_AT_ONCE);
            let first = self.map.game.new_ids(count);
            wave.first_id = Some(first);
            // Commands about them follow the order and find them there.
            if let Some(number) = self.map.game.map_number(&map) {
                (first..first + count).for_each(|id| self.map.game.whereabouts.set(id, number));
            }
            self.map.effects.push(Effect::Order { map, order: Order::Monsters(wave) });
            (first..first + count).collect()
        };
        for (i, id) in (0..).zip(&ids) {
            t.write(self, VarRef::named("$@mobid", i, 0), Value::Int((*id).into()))?;
        }
        Ok(())
    }

    /// Sends a player somewhere; the names scripts use for places are allowed.
    fn send_to(&mut self, id: u32, map: &str, pos: Pos) -> Result<(), String> {
        let (map, pos) = match map {
            "Random" => (self.map.name.clone(), Pos::default()),
            "SavePoint" | "Save" => {
                let saved = &self.map.players.get(&id).ok_or(NO_PLAYER)?.saved;
                (saved.home_map.clone(), saved.home)
            }
            other => {
                let name = other.strip_suffix(".gat").unwrap_or(other);
                if !self.map.game.has_map(name) {
                    return Err(format!("map {name} does not exist"));
                }
                (name.to_owned(), pos)
            }
        };
        self.map.warp(id, map, pos);
        Ok(())
    }

    /// `(npc, attach)` from the arguments of the timer commands, which take
    /// either, both or none.
    /// `addrid`: others run the rest of the script as well.
    fn add_players(&mut self, t: &Thread, args: &Args) -> Result<Flow, String> {
        let kind = t.int(self, args, 0)?;
        let idle = t.int_or(self, args, 1, 0)? != 0;
        let mut maps: Vec<String> = Vec::new();
        let everyone = |who| (who, true);
        let group = |host: &mut Self| t.int(host, args, 2).map(count);
        let (who, all) = match kind {
            0 => everyone(Who::All),
            1 => (Who::All, false),
            2 => everyone(Who::Party(group(self)?)),
            3 => everyone(Who::Guild(group(self)?)),
            4 => {
                let mut at = |n| t.int(self, args, n).map(cell);
                (Who::Area(Pos::new(at(2)?, at(3)?), Pos::new(at(4)?, at(5)?)), false)
            }
            5 => {
                maps.push(self.known_map(t, args, 2)?);
                (Who::All, false)
            }
            6 => everyone(Who::Side(group(self)?)),
            7 => everyone(Who::Clan(group(self)?)),
            id => everyone(Who::Player(count(id))),
        };
        if matches!(who, Who::Party(0) | Who::Guild(0) | Who::Side(0) | Who::Clan(0)) {
            return Ok(Flow::Value(Value::Int(0)));
        }
        if all {
            maps = self.map.game.crowded().into_iter().map(|(map, _)| map).collect();
        } else if maps.is_empty() {
            maps.push(self.map.name.clone());
        }
        let (program, place) = t.place();
        let joining = Joining { npc: self.npc.clone(), program, place, who, except: self.player, idle };
        for map in maps {
            self.order(map, Order::Join(Box::new(joining.clone())));
        }
        // Without a player, the script ends for the NPC itself.
        Ok(if self.player.is_none() { Flow::End } else { Flow::Value(Value::Int(1)) })
    }

    fn timer_args(&mut self, t: &Thread, args: &Args) -> Result<Arc<Npc>, String> {
        let first = args.raw(0).cloned().map(|v| t.value(self, &v)).transpose()?;
        match first {
            Some(Value::Str(_)) => self.npc_at(t, args, 0),
            _ => Ok(self.npc.clone()),
        }
    }

    fn run(&mut self, kind: Kind, t: &mut Thread, args: &Args) -> Result<Flow, String> {
        use Kind::*;
        let game = self.map.game.clone();
        let data = &game.data;
        let now = self.now;
        let npc_id = self.npc.id;
        let value = match kind {
            // Dialogue
            mes => {
                for n in 0..args.len() {
                    let line = t.text(self, args, n)?;
                    self.send(play::say(npc_id, line.as_bytes()))?;
                }
                self.dialogue = true;
                Value::Int(0)
            }
            mesf => {
                let line = rusthena_script::builtins::format(t, self, args)?;
                self.send(play::say(npc_id, line.as_bytes()))?;
                self.dialogue = true;
                Value::Int(0)
            }
            next => {
                self.send(play::wait_next(npc_id))?;
                self.wait = Wait::Next;
                return Ok(Flow::Wait);
            }
            close | close3 => {
                if kind == close3 {
                    self.send(play::cutin(b"", 255))?;
                }
                // The window gets its button when the script has ended.
                return Ok(Flow::End);
            }
            close2 => {
                self.send(play::wait_close(npc_id))?;
                self.wait = Wait::CloseThenGo;
                return Ok(Flow::Wait);
            }
            clear => {
                self.send(play::clear_dialogue(npc_id))?;
                Value::Int(0)
            }
            select | prompt => {
                let mut options = Vec::new();
                for n in 0..args.len() {
                    options.push((t.text(self, args, n)?, None));
                }
                return self.ask(&options, kind == prompt);
            }
            menu => {
                let mut options = Vec::new();
                for n in (0..args.len()).step_by(2) {
                    let Some(Value::Label(label)) = args.raw(n + 1) else {
                        return Err(format!("argument {} must be a label", n + 2));
                    };
                    options.push((t.text(self, args, n)?, Some(*label)));
                }
                return self.ask(&options, false);
            }
            input => {
                let var = args.var(0)?;
                let min = t.int_or(self, args, 1, 0)?;
                let max = t.int_or(self, args, 2, i32::MAX.into())?;
                self.send(if var.text { play::ask_text(npc_id) } else { play::ask_number(npc_id) })?;
                self.wait = Wait::Input { var, min, max };
                return Ok(Flow::Wait);
            }
            progressbar => {
                let color = self.color_at(t, args, 0)?;
                let seconds = t.int(self, args, 1)?.clamp(0, 3600) as u64;
                self.send(play::progress_bar(color as u32, seconds as u32))?;
                self.wait = Wait::Until { due: now + seconds * 1000, bar: true };
                return Ok(Flow::Wait);
            }
            cutin => {
                let (image, at) = (t.text(self, args, 0)?, t.int(self, args, 1)?);
                self.send(play::cutin(image.as_bytes(), at as u8))?;
                Value::Int(0)
            }
            sleep | sleep2 => {
                let wait = t.int(self, args, 0)?;
                if wait <= 0 {
                    return Ok(Flow::Value(Value::Int(0)));
                }
                let due = now + wait as u64;
                self.wait = if kind == sleep { Wait::Alone { due } } else { Wait::Until { due, bar: false } };
                if kind == sleep {
                    self.player = None;
                }
                return Ok(Flow::Wait);
            }
            mesitemlink => {
                let item = self.item(t, args, 0)?;
                let brackets = t.int_or(self, args, 1, 1)? != 0;
                let name = if args.len() > 2 { t.text(self, args, 2)? } else { item.name.as_str().into() };
                let (open, shut) = if brackets { ("[", "]") } else { ("", "") };
                Value::text(format!("<ITEM>{open}{name}{shut}<INFO>{}</INFO></ITEM>", item.id))
            }
            mesitemicon => Value::text(format!("^i[{}]", self.item(t, args, 0)?.id)),

            // The player
            strcharinfo => {
                let what = t.int(self, args, 0)?;
                if matches!(what, 1 | 2) && self.map.has_rules() {
                    return self.rule_command(t, Symbol::new("strcharinfo"), args);
                }
                let id = match self.who(t, args, 1) {
                    Ok(id) => id,
                    Err(e) => {
                        let other = self.map.elsewhere.take().and_then(|id| game.online(id)).ok_or(e)?;
                        let value = if what == 3 { text(other.map.as_bytes()) } else { text(&other.name) };
                        return Ok(Flow::Value(value));
                    }
                };
                let c = &self.map.players[&id].saved.character;
                match what {
                    0 => text(&c.name),
                    3 => Value::text(&c.map),
                    _ => Value::text(""), // there are no parties and guilds without rules
                }
            }
            getcharid => {
                let what = t.int(self, args, 0)?;
                if matches!(what, 4 | 5) && self.map.has_rules() {
                    return self.rule_command(t, Symbol::new("getcharid"), args);
                }
                match self.who(t, args, 1) {
                    Ok(id) => Value::Int(match what {
                        0 => self.map.players[&id].saved.character.id.into(),
                        1 => self.map.players[&id].saved.character.party.into(),
                        2 => self.map.players[&id].saved.character.guild.into(),
                        3 => id.into(),
                        _ => 0,
                    }),
                    // Only the player's own map knows these.
                    Err(e) if matches!(what, 1 | 2) => return Err(e),
                    Err(_) => {
                        let id = self.map.elsewhere.take();
                        let other = id.and_then(|id| Some((id, game.online(id)?.character)));
                        Value::Int(other.map_or(0, |(id, character)| match what {
                            0 => character.into(),
                            3 => id.into(),
                            _ => 0,
                        }))
                    }
                }
            }
            rid2name => {
                let id = count(t.int(self, args, 0)?);
                // Its record knows if a script gave it another name.
                let named = self.map.monsters.contains_key(&id).then(|| self.map.name_in_rules(id)).flatten();
                let map = &self.map;
                let player = map.players.get(&id).map(|p| text(&p.saved.character.name));
                let npc = || map.game.npc(id).map(|n| Value::text(&n.shown));
                let mob = || named.or_else(|| map.monsters.get(&id).map(|m| Value::text(&m.name)));
                let other = || map.game.online(id).map(|o| text(&o.name));
                player.or_else(npc).or_else(mob).or_else(other).unwrap_or(Value::text("(null)"))
            }
            playerattached => Value::Int(self.id().unwrap_or(0).into()),
            attachrid => {
                let id = count(t.int(self, args, 0)?);
                let force = t.int_or(self, args, 1, 1)? != 0;
                let there = self.map.players.get(&id).is_some_and(|p| force || p.script.is_none());
                if there {
                    self.player = Some(id);
                    self.dialogue = false;
                }
                Value::Int(there.into())
            }
            detachrid => {
                self.player = None;
                self.dialogue = false;
                Value::Int(0)
            }
            isloggedin => {
                let id = count(t.int(self, args, 0)?);
                Value::Int((self.map.players.contains_key(&id) || game.online(id).is_some()).into())
            }
            isdead => {
                let id = self.who(t, args, 0)?;
                Value::Int(self.map.players[&id].is_dead().into())
            }
            readparam => {
                let id = match args.raw(0) {
                    Some(Value::Ref(var)) if var.scope == Scope::Param => var.frame,
                    _ => count(t.int(self, args, 0)?),
                };
                let who = self.who(t, args, 1)?;
                let known = param_of(data, &self.map.players[&who], id);
                Value::Int(known.or_else(|| self.map.rule_param(who, id)).unwrap_or(0))
            }
            warp => {
                let (map, pos) = (t.text(self, args, 0)?, self.pos_at(t, args, 1)?);
                let id = self.who(t, args, 3)?;
                self.send_to(id, &map, pos)?;
                Value::Int(0)
            }
            savepoint => {
                let map = self.known_map(t, args, 0)?;
                let pos = self.pos_at(t, args, 1)?;
                let id = self.who(t, args, if args.len() > 4 { 5 } else { 3 })?;
                let saved = &mut self.map.players.get_mut(&id).ok_or(NO_PLAYER)?.saved;
                (saved.home_map, saved.home) = (map, pos);
                Value::Int(0)
            }
            getsavepoint => {
                let what = t.int(self, args, 0)?;
                let id = self.who(t, args, 1)?;
                let saved = &self.map.players[&id].saved;
                match what {
                    0 => Value::text(&saved.home_map),
                    1 => Value::Int(saved.home.x.into()),
                    _ => Value::Int(saved.home.y.into()),
                }
            }
            heal | percentheal | itemheal => {
                let (hp, sp) = (t.int(self, args, 0)?, t.int(self, args, 1)?);
                let id = self.who(t, args, 2)?;
                let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
                let c = &player.saved.character;
                let part = |max: u32, rate: i64| i64::from(max) * rate.clamp(-100, 100) / 100;
                let (hp, sp) = match kind {
                    percentheal => (part(c.max_hp, hp), part(c.max_sp, sp)),
                    itemheal => {
                        let better = |v: i64, stat: usize| {
                            let stat = i64::from(player.stats.fighter.stats[stat].max(0));
                            if v > 0 { v.saturating_mul(100 + 2 * stat) / 100 } else { v }
                        };
                        (better(hp, 2), better(sp, 3))
                    }
                    _ => (hp, sp),
                };
                let limit = i64::from(i32::MAX);
                self.map.heal(id, hp.clamp(-limit, limit), sp.clamp(-limit, limit));
                Value::Int(0)
            }
            recovery => {
                if t.int(self, args, 0)? != 0 {
                    return Err("only single players can be recovered so far".into());
                }
                let id = self.who(t, args, 1)?;
                self.map.revive(id, 100);
                let limit = i64::from(i32::MAX);
                self.map.heal(id, limit, limit);
                Value::Int(0)
            }
            getexp => {
                let (base, job) = (t.int(self, args, 0)?, t.int(self, args, 1)?);
                let id = self.who(t, args, 2)?;
                if base < 0 || job < 0 || base == 0 && job == 0 {
                    return Err(format!("experience of {base} and {job} makes no sense"));
                }
                self.map.gain_exp(id, base as u64, job as u64, true);
                Value::Int(0)
            }
            jobchange => {
                let job = t.int(self, args, 0)?;
                let id = self.who(t, args, 2)?;
                self.map.change_job(id, job)?;
                Value::Int(0)
            }
            jobname => {
                let job = t.int(self, args, 0)?;
                Value::text(u16::try_from(job).map_or("Unknown Job", |job| data.jobs.name(job)))
            }
            eaclass => {
                let job = match args.is_empty() {
                    true => i64::from(self.attached()?.saved.character.job),
                    false => t.int(self, args, 0)?,
                };
                Value::Int(u16::try_from(job).map_or(-1, status::class_id))
            }
            roclass => {
                let class = t.int(self, args, 0)?;
                let own = self.attached().map_or(true, |p| p.saved.character.male);
                let male = if args.len() > 1 { t.int(self, args, 1)? != 0 } else { own };
                Value::Int(status::job_of_class(class, male))
            }
            statusup => {
                let stat = cell(t.int(self, args, 0)?);
                let id = self.who(t, args, 1)?;
                self.map.raise_stat(id, stat, 1);
                Value::Int(0)
            }
            statusup2 => {
                let (stat, by) = (t.int(self, args, 0)?, t.int(self, args, 1)?);
                let id = self.who(t, args, 2)?;
                let stat = u32::try_from(stat).ok().filter(|s| (13..=18).contains(s)).ok_or("not a stat")?;
                let old = param_of(data, &self.map.players[&id], stat).unwrap_or(1);
                self.map.set_param(id, stat, old.saturating_add(by))?;
                Value::Int(0)
            }
            resetstatus => {
                let id = self.who(t, args, 0)?;
                let c = &mut self.map.players.get_mut(&id).ok_or(NO_PLAYER)?.saved.character;
                c.stats = [1; 6];
                c.status_points = data.jobs.status_points(c.base_level).min(u16::MAX.into()) as u16;
                self.map.dress(id);
                Value::Int(0)
            }
            getlook => {
                let part = t.int(self, args, 0)?;
                let id = self.who(t, args, 1)?;
                let c = &self.map.players[&id].saved.character;
                Value::Int(match part {
                    1 => c.hair_style.into(),
                    2 => c.weapon.into(),
                    3 => c.head_low.into(),
                    4 => c.head_top.into(),
                    5 => c.head_mid.into(),
                    6 => c.hair_color.into(),
                    7 => c.clothes_color.into(),
                    8 => c.shield.into(),
                    _ => -1,
                })
            }
            setlook => {
                let (part, value) = (t.int(self, args, 0)?, cell(t.int(self, args, 1)?));
                let id = self.who(t, args, 2)?;
                let c = &mut self.map.players.get_mut(&id).ok_or(NO_PLAYER)?.saved.character;
                match part {
                    1 => c.hair_style = value,
                    6 => c.hair_color = value,
                    7 => c.clothes_color = value,
                    _ => return Err(format!("look {part} cannot be changed")),
                }
                self.map.show_looks(id, part as u8, value.into(), 0);
                Value::Int(0)
            }
            setpcblock => {
                let (bits, on) = (t.int(self, args, 0)?, t.int(self, args, 1)? != 0);
                let id = self.who(t, args, 2)?;
                let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
                player.blocked = if on { player.blocked | bits } else { player.blocked & !bits };
                const MOVE: i64 = 1;
                if on && bits & MOVE != 0 {
                    self.map.stop_walk(id);
                }
                Value::Int(0)
            }
            getpcblock => {
                let id = self.who(t, args, 0)?;
                Value::Int(self.map.players[&id].blocked)
            }
            getgmlevel => {
                let id = self.who(t, args, 0)?;
                Value::Int(self.map.players[&id].saved.group.into())
            }
            getbaseexp_ratio | getjobexp_ratio => {
                let percent = t.int(self, args, 0)?;
                let c = self.attached()?.saved.character.clone();
                let own = if kind == getbaseexp_ratio { c.base_level } else { c.job_level };
                let level = cell(t.int_or(self, args, 1, own.into())?);
                let job = data.jobs.get(cell(t.int_or(self, args, 2, c.job.into())?));
                let needed = if kind == getbaseexp_ratio { job.next_base_exp(level) } else { job.next_job_exp(level) };
                let needed = i64::try_from(needed.unwrap_or(0)).unwrap_or(i64::MAX);
                Value::Int((i128::from(needed) * i128::from(percent) / 100).clamp(0, i64::MAX.into()) as i64)
            }
            addtimer => {
                const MOST: usize = 32;
                let (after, event) = (t.int(self, args, 0)?.max(0) as u64, t.text(self, args, 1)?);
                let player = self.attached()?;
                if player.timers.len() >= MOST {
                    return Err("the player has too many timers".into());
                }
                player.timers.push((now + after, event.to_string()));
                Value::Int(0)
            }
            deltimer => {
                let event = t.text(self, args, 0)?;
                self.attached()?.timers.retain(|(_, e)| *e != *event);
                Value::Int(0)
            }
            message => {
                let id = self.who(t, args, 0)?;
                let line = t.text(self, args, 1)?;
                self.map.players[&id].tell(line);
                Value::Int(0)
            }
            dispbottom => {
                let line = t.text(self, args, 0)?;
                let color = t.int_or(self, args, 1, 0)?;
                let id = self.who(t, args, 2)?;
                let player = &self.map.players[&id];
                match color {
                    0 => player.tell(line),
                    _ => player.send(play::unit_says(id, color as u32, line.as_bytes())),
                }
                Value::Int(0)
            }

            // Items
            getitem | getitem2 => {
                let item = self.item(t, args, 0)?;
                let amount = t.int(self, args, 1)?;
                let id = self.who(t, args, if kind == getitem { 2 } else { 9 })?;
                if amount <= 0 {
                    return Ok(Flow::Value(Value::Int(0)));
                }
                let mut stack = Stack::new(item.id, cell(amount));
                if kind == getitem2 {
                    stack.identified = t.int(self, args, 2)? != 0;
                    stack.refine = t.int(self, args, 3)?.clamp(0, 20) as u8;
                    stack.damaged = t.int(self, args, 4)? != 0;
                    for n in 0..4 {
                        stack.cards[n] = count(t.int(self, args, 5 + n)?);
                    }
                }
                self.give(id, stack)?;
                Value::Int(0)
            }
            delitem => {
                let item = self.item(t, args, 0)?;
                let amount = t.int(self, args, 1)?;
                let id = self.who(t, args, 2)?;
                if amount > 0 {
                    self.take(id, &item, count(amount))?;
                }
                Value::Int(0)
            }
            countitem => {
                let item = self.item(t, args, 0)?;
                let id = self.who(t, args, 1)?;
                Value::Int(self.map.players[&id].count(item.id).into())
            }
            checkweight | checkweight2 => {
                let mut list = Vec::new();
                if kind == checkweight {
                    for n in (0..args.len()).step_by(2) {
                        list.push((self.item(t, args, n)?.id, t.int(self, args, n + 1)?));
                    }
                } else {
                    let (ids, amounts) = (args.var(0)?, args.var(1)?);
                    let len = t.array_len(self, ids);
                    if len != t.array_len(self, amounts) {
                        return Ok(Flow::Value(Value::Int(0)));
                    }
                    for i in 0..len {
                        let id = count(t.read(self, ids.at(i))?.as_int());
                        list.push((id, t.read(self, amounts.at(i))?.as_int()));
                    }
                }
                let sensible = list.iter().all(|(_, amount)| *amount > 0);
                let list: Vec<_> = list.into_iter().map(|(id, amount)| (id, count(amount))).collect();
                Value::Int((sensible && self.attached()?.has_room(data, &list)).into())
            }
            getinventorylist => {
                let id = self.who(t, args, 0)?;
                let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
                let held: Vec<_> =
                    (0i64..).zip(&player.saved.inventory).filter_map(|(i, s)| Some((i, s.clone()?))).collect();
                let mut set = |name: &str, at: u32, value: i64| {
                    player.temp.set(VarRef::named(name, at, 0), Value::Int(value));
                };
                for (n, (slot, s)) in (0..).zip(&held) {
                    set("@inventorylist_id", n, s.item.into());
                    set("@inventorylist_idx", n, *slot);
                    set("@inventorylist_amount", n, s.amount.into());
                    set("@inventorylist_equip", n, s.worn.into());
                    set("@inventorylist_refine", n, s.refine.into());
                    set("@inventorylist_identify", n, s.identified.into());
                    set("@inventorylist_attribute", n, s.damaged.into());
                    for (i, card) in s.cards.iter().enumerate() {
                        set(&format!("@inventorylist_card{}", i + 1), n, (*card).into());
                    }
                }
                set("@inventorylist_count", 0, held.len() as i64);
                Value::Int(0)
            }
            makeitem => {
                let item = self.item(t, args, 0)?;
                let amount = cell(t.int(self, args, 1)?);
                let map = self.known_map(t, args, 2)?;
                let pos = self.pos_at(t, args, 3)?;
                if amount > 0 {
                    self.order(map, Order::DropItem { item: Stack::new(item.id, amount), pos });
                }
                Value::Int(0)
            }
            consumeitem => {
                let item = self.item(t, args, 0)?;
                let Some(program) = item.script.program(&item.aegis, &data.names) else {
                    return Ok(Flow::Value(Value::Int(0)));
                };
                t.enter_apart(program)?;
                return Ok(Flow::Call);
            }
            getitemname => match self.item(t, args, 0) {
                Ok(item) => Value::text(&item.name),
                Err(_) => Value::text("null"),
            },
            getitemslots => Value::Int(self.item(t, args, 0).map_or(-1, |i| i.slots.into())),
            getiteminfo => {
                let what = t.int(self, args, 1)?;
                Value::Int(self.item(t, args, 0).ok().and_then(|i| status::item_info(&i, what)).unwrap_or(-1))
            }
            getequipid => Value::Int(self.worn(t, args, 0, 1)?.map_or(-1, |(_, s)| s.item.into())),
            getequipname => {
                let worn = self.worn(t, args, 0, 1)?;
                Value::text(worn.and_then(|(_, s)| data.items.get(s.item)).map_or("", |i| &i.name))
            }
            getequipisequiped => Value::Int(self.worn(t, args, 0, 1)?.is_some().into()),
            getequiprefinerycnt => Value::Int(self.worn(t, args, 0, 1)?.map_or(0, |(_, s)| s.refine.into())),
            getequipweaponlv | getequipisenableref => {
                let worn = self.worn(t, args, 0, 1)?;
                let item = worn.and_then(|(_, s)| data.items.get(s.item));
                Value::Int(
                    item.map_or(
                        0,
                        |i| {
                            if kind == getequipweaponlv { i.weapon_level.into() } else { i.refineable.into() }
                        },
                    ),
                )
            }
            getequipcardcnt => {
                let worn = self.worn(t, args, 0, 1)?;
                Value::Int(worn.map_or(0, |(_, s)| s.cards.iter().filter(|c| **c != 0).count() as i64))
            }
            getequipcardid => {
                let at = t.int(self, args, 1)?;
                let worn = self.worn(t, args, 0, 2)?;
                let card = worn.and_then(|(_, s)| s.cards.get(usize::try_from(at).ok()?).copied());
                Value::Int(card.unwrap_or(0).into())
            }
            isequipped => {
                let mut all = !args.is_empty();
                for n in 0..args.len() {
                    let id = t.int(self, args, n)?;
                    let mut worn = self.attached()?.saved.inventory.iter().flatten().filter(|s| s.worn != 0);
                    all &= worn.any(|s| i64::from(s.item) == id || s.cards.iter().any(|c| i64::from(*c) == id));
                }
                Value::Int(all.into())
            }
            isequippedcnt => {
                let mut wanted = Vec::new();
                for n in 0..args.len() {
                    wanted.push(t.int(self, args, n)?);
                }
                wanted.sort_unstable();
                wanted.dedup();
                let worn = self.attached()?.saved.inventory.iter().flatten().filter(|s| s.worn != 0);
                let ids = worn.flat_map(|s| std::iter::once(s.item).chain(s.cards)).filter(|id| *id != 0);
                Value::Int(ids.filter(|id| wanted.contains(&(*id).into())).count() as i64)
            }
            nude => {
                let id = self.who(t, args, 0)?;
                let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
                let slots = (0u16..).zip(&player.saved.inventory);
                let worn: Vec<u16> =
                    slots.filter(|(_, s)| s.as_ref().is_some_and(|s| s.worn != 0)).map(|(slot, _)| slot).collect();
                worn.into_iter().for_each(|slot| crate::item::take_off(player, slot));
                self.map.dress(id);
                Value::Int(0)
            }
            delequip => {
                let (slot, _) = self.worn(t, args, 0, 1)?.ok_or("nothing is worn there")?;
                let id = self.who(t, args, 1)?;
                let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
                crate::item::take_off(player, slot);
                player.take(data, slot, 1, 0);
                self.map.dress(id);
                Value::Int(1)
            }
            callshop => {
                let shop = self.npc_at(t, args, 0)?;
                let how = t.int_or(self, args, 1, 0)?;
                let id = self.id()?;
                self.attached()?.shop = Some(shop.id);
                match how {
                    0 => self.send(play::shop_choice(shop.id))?,
                    how => self.map.shop_open(id, shop.id, how == 2),
                }
                Value::Int(1)
            }

            // Quests
            setquest | completequest | erasequest | checkquest | isbegin_quest => {
                let quest = count(t.int(self, args, 0)?);
                let id = self.who(t, args, if kind == checkquest { 2 } else { 1 })?;
                let what = if kind == checkquest { t.int_or(self, args, 1, 0)? } else { 0 };
                let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
                Value::Int(match kind {
                    setquest => player.add_quest(data, quest).map(|()| 0)?,
                    completequest => player.finish_quest(quest).map(|()| 0)?,
                    erasequest => player.erase_quest(quest).map(|()| 0)?,
                    checkquest => player.check_quest(data, quest, what)?,
                    _ => {
                        let state = player.check_quest(data, quest, 0)?;
                        state + i64::from(state < 1)
                    }
                })
            }
            changequest => {
                let (old, new) = (count(t.int(self, args, 0)?), count(t.int(self, args, 1)?));
                let id = self.who(t, args, 2)?;
                let player = self.map.players.get_mut(&id).ok_or(NO_PLAYER)?;
                player.erase_quest(old)?;
                player.add_quest(data, new)?;
                Value::Int(0)
            }

            // NPCs
            strnpcinfo => {
                let npc = match count(t.int_or(self, args, 1, 0)?) {
                    0 => self.npc.clone(),
                    id => game.npc(id).ok_or("no such NPC")?,
                };
                Value::text(match t.int(self, args, 0)? {
                    0 => npc.shown.as_str(),
                    1 => npc.visible_name(),
                    2 => npc.shown.split_once('#').map_or("", |(_, hidden)| hidden),
                    3 => npc.name.as_str(),
                    4 if npc.map == NOWHERE => "",
                    4 => npc.map.as_str(),
                    5 => npc.program().map_or("", |p| p.name.as_str()),
                    _ => "",
                })
            }
            getnpcid => Value::Int(self.npc_at(t, args, 1).map_or(0, |n| n.id.into())),
            instance_npcname => {
                let npc = self.npc_at(t, args, 0)?;
                let id = self.instance_at(t, args, 1)?;
                Value::text(crate::dungeon::copy_name(id, npc.id))
            }
            instance_announce => {
                let id = self.instance_at(t, args, 0)?;
                for place in game.dungeons.find(id).iter().flat_map(|d| &d.places) {
                    self.announce(t, args, 1, Some(place.name.clone()), None)?;
                }
                Value::Int(0)
            }
            getinstancevar | setinstancevar => {
                let var = args.var(0)?;
                if var.scope != Scope::Instance {
                    return Err(format!("{} is not a variable of an instance", var.name.name()));
                }
                let last = if kind == setinstancevar { 2 } else { 1 };
                let var = VarRef { frame: self.instance_at(t, args, last)?, ..var };
                if kind == setinstancevar {
                    let value = t.value(self, args.raw(1).ok_or("a value is missing")?)?;
                    let value = if var.text { Value::Str(value.as_text()) } else { Value::Int(value.as_int()) };
                    t.write(self, var, value)?;
                }
                Value::Ref(var)
            }
            npctalk => {
                let line = t.text(self, args, 0)?;
                let npc = self.npc_at(t, args, 1)?;
                let target = t.int_or(self, args, 2, BC_AREA)?;
                let color = t.int_or(self, args, 3, 0xff_ffff)? as u32;
                let packet = play::unit_says(npc.id, color, line.as_bytes());
                match target {
                    BC_SELF => self.send(packet)?,
                    BC_MAP => self.order(npc.map.clone(), Order::Show(packet)),
                    _ => self.show_from(npc.id, &packet),
                }
                Value::Int(0)
            }
            unittalk => {
                let id = count(t.int(self, args, 0)?);
                let line = t.text(self, args, 1)?;
                let packet = rusthena_protocol::server::chat_from(id, line.as_bytes());
                let alone = t.int_or(self, args, 2, BC_AREA)? == BC_SELF;
                match self.map.players.get(&id) {
                    Some(player) if alone => player.send(packet),
                    _ => self.show_from(id, &packet),
                }
                Value::Int(0)
            }
            enablenpc | disablenpc | hideonnpc | hideoffnpc => {
                let npc = self.npc_at(t, args, 0)?;
                let change = match kind {
                    enablenpc => NpcChange::Enable(true),
                    disablenpc => NpcChange::Enable(false),
                    hideonnpc => NpcChange::Hide(true),
                    _ => NpcChange::Hide(false),
                };
                self.change(&npc, change);
                Value::Int(1)
            }
            cloakonnpc | cloakoffnpc | cloakonnpcself | cloakoffnpcself => {
                let npc = self.npc_at(t, args, 0)?;
                let on = matches!(kind, cloakonnpc | cloakonnpcself);
                let own = matches!(kind, cloakonnpcself | cloakoffnpcself);
                if own || args.len() > 1 {
                    let id = self.who(t, args, 1)?;
                    self.map.cloak_for(id, npc.id, !on);
                } else {
                    self.change(&npc, NpcChange::Cloak(on));
                }
                Value::Int(1)
            }
            setnpcdisplay => {
                let npc = self.npc_at(t, args, 0)?;
                let first = t.value(self, args.raw(1).ok_or("a name or sprite is missing")?)?;
                let sprite = |v: i64| u16::try_from(v).ok();
                let (name, look) = match first {
                    Value::Str(name) => {
                        let look = if args.len() > 2 { sprite(t.int(self, args, 2)?) } else { None };
                        (Some(name.split('#').next().unwrap_or("").to_owned()), look)
                    }
                    other => (None, sprite(other.as_int())),
                };
                self.change(&npc, NpcChange::Look { name, sprite: look });
                Value::Int(0)
            }
            movenpc => {
                let npc = self.npc_at(t, args, 0)?;
                let pos = self.pos_at(t, args, 1)?;
                let dir = if args.len() > 3 { Some(t.int(self, args, 3)?.rem_euclid(8) as u8) } else { None };
                self.change(&npc, NpcChange::Move(pos, dir));
                Value::Int(0)
            }
            flagemblem => {
                let (npc, guild) = (self.npc.clone(), count(t.int(self, args, 0)?));
                self.change(&npc, NpcChange::Flag(guild));
                Value::Int(0)
            }
            unloadnpc => {
                let npc = self.npc_at(t, args, 0)?;
                // The original does not allow this either.
                if npc.id == self.npc.id {
                    return Err(format!("{} cannot take itself away", npc.name));
                }
                self.map.unload_npc(&npc.name);
                Value::Int(0)
            }
            duplicate => {
                let source = self.npc_at(t, args, 0)?;
                let map = self.known_map(t, args, 1)?;
                let (x, y) = (t.int(self, args, 2)?, t.int(self, args, 3)?);
                let outside = || format!("{x} {y} is outside of {map}");
                let pos = Pos::new(x.try_into().map_err(|_| outside())?, y.try_into().map_err(|_| outside())?);
                let sprite = |v: i64| u16::try_from(v).ok();
                let mut new = Changes::default();
                if args.len() > 4 {
                    new.shown = Some(t.text(self, args, 4)?.to_string());
                }
                if args.len() > 5 {
                    new.sprite = Some(sprite(t.int(self, args, 5)?));
                }
                if args.len() > 6 {
                    new.dir = Some(t.int(self, args, 6)?.rem_euclid(8) as u8);
                }
                if args.len() > 7 {
                    let old = source.touch.map_or(-1, |(_, y)| y.into());
                    let (x, y) = (t.int(self, args, 7)?, t.int_or(self, args, 8, old)?);
                    new.touch = Some(sprite(x).zip(sprite(y)));
                }
                Value::text(&self.map.copy_npc(&source, &map, pos, new, now)?.name)
            }
            duplicate_dynamic => {
                let source = self.npc_at(t, args, 0)?;
                let id = self.who(t, args, 1)?;
                Value::text(self.map.copy_for(id, &source, now)?.map(|npc| npc.name.clone()).unwrap_or_default())
            }
            donpcevent | doevent => {
                let event = t.text(self, args, 0)?;
                if let Some(label) = event.strip_prefix("::") {
                    self.map.effects.push(Effect::EventAll(label.to_owned()));
                    return Ok(Flow::Value(Value::Int(1)));
                }
                let Some((npc, label)) = game.npc_event(&event) else {
                    debug!("{}: event {event} does not exist", t.program.name);
                    return Ok(Flow::Value(Value::Int(0)));
                };
                if kind == doevent {
                    let id = self.id()?;
                    self.map.player_event(id, Event { npc: npc.clone(), label });
                } else if npc.map != self.map.name && game.has_map(&npc.map) {
                    let goal = Goal::Map(npc.map.clone());
                    if let Some(flow) = self.run_elsewhere(t, Symbol::new("donpcevent"), &args.0, goal)? {
                        return Ok(flow);
                    }
                    self.order(npc.map.clone(), Order::Event { npc: npc.id, label });
                } else {
                    self.map.run_event(Event { npc: npc.clone(), label }, self.now);
                }
                Value::Int(1)
            }
            initnpctimer | startnpctimer | stopnpctimer => {
                let npc = self.timer_args(t, args)?;
                let flag = match args.raw(0).map(|v| t.value(self, v)).transpose()? {
                    Some(Value::Int(flag)) => flag,
                    _ => t.int_or(self, args, 1, 0)?,
                };
                if flag != 0 {
                    let change = if kind == stopnpctimer { None } else { Some(self.id()?) };
                    self.change(&npc, NpcChange::AttachTimer(change));
                }
                let change = match kind {
                    initnpctimer => NpcChange::StartTimer { from: Some(0) },
                    startnpctimer => NpcChange::StartTimer { from: None },
                    _ => NpcChange::StopTimer,
                };
                self.change(&npc, change);
                Value::Int(0)
            }
            setnpctimer => {
                let value = t.int(self, args, 0)?.max(0) as u64;
                let npc = self.npc_at(t, args, 1)?;
                self.change(&npc, NpcChange::SetTimer(value));
                Value::Int(0)
            }
            getnpctimer => {
                let what = t.int(self, args, 0)?;
                let npc = self.npc_at(t, args, 1)?;
                let standing = self.map.npcs.get(&npc.id).ok_or("the NPC is on another map")?;
                Value::Int(match what {
                    0 => standing.timer_value(now) as i64,
                    1 => self.map.timers.contains(&npc.id).into(),
                    _ => standing.timer_count() as i64,
                })
            }
            attachnpctimer => {
                let id = self.who(t, args, 0)?;
                let npc = self.npc.clone();
                self.change(&npc, NpcChange::AttachTimer(Some(id)));
                Value::Int(0)
            }
            detachnpctimer => {
                let npc = self.npc_at(t, args, 0)?;
                self.change(&npc, NpcChange::AttachTimer(None));
                Value::Int(0)
            }
            awake => {
                let npc = self.npc_at(t, args, 0)?;
                self.order(npc.map.clone(), Order::Wake(npc.id));
                Value::Int(0)
            }
            addrid => return self.add_players(t, args),
            progressbar_npc => {
                let color = self.color_at(t, args, 0)?;
                let seconds = t.int(self, args, 1)?.clamp(0, 3600);
                let npc = self.npc_at(t, args, 2)?;
                self.map.show_progress(npc.id, color, seconds);
                self.wait = Wait::Until { due: now + seconds as u64 * 1000, bar: false };
                return Ok(Flow::Wait);
            }
            query_sql => {
                let text = t.text(self, args, 0)?.to_string();
                let vars = (1..args.len()).map(|n| args.var(n)).collect::<Result<Vec<_>, _>>()?;
                let ticket = game.new_id();
                self.map.effects.push(Effect::Ask(self.address(ticket), text));
                let question = Question { ticket, vars, said: None, otherwise: -1 };
                self.wait = Wait::Rows { due: now + PATIENCE, question };
                return Ok(Flow::Wait);
            }
            escape_sql => {
                let text = t.text(self, args, 0)?;
                let mut safe = String::with_capacity(text.len() + 8);
                for c in text.chars() {
                    match c {
                        '\0' => safe.push_str("\\0"),
                        '\n' => safe.push_str("\\n"),
                        '\r' => safe.push_str("\\r"),
                        '\x1a' => safe.push_str("\\Z"),
                        '\\' | '\'' | '"' => safe.extend(['\\', c]),
                        c => safe.push(c),
                    }
                }
                Value::text(safe)
            }
            md5 => {
                use ::md5::Digest;
                let sum = ::md5::Md5::digest(t.text(self, args, 0)?.as_bytes());
                Value::text(sum.iter().map(|b| format!("{b:02x}")).collect::<String>())
            }
            preg_match => {
                let (pattern, text) = (t.text(self, args, 0)?, t.text(self, args, 1)?);
                let from = t.int_or(self, args, 2, 0)?.max(0) as usize;
                Value::Int(count_groups(&pattern, &text, from)?)
            }
            getcharip => {
                let address = self.who(t, args, 0).ok().and_then(|id| self.map.players[&id].link.address());
                Value::text(address.map(|a| a.to_string()).unwrap_or_default())
            }
            is_function => Value::Int(game.function(&Symbol::new(&t.text(self, args, 0)?)).is_some().into()),
            defpattern => {
                let number = t.int(self, args, 0)?;
                let (pattern, label) = (t.text(self, args, 1)?.to_string(), t.text(self, args, 2)?.to_string());
                self.map.change_patterns(npc_id, number, PatternChange::Add { pattern, label })?;
                Value::Int(0)
            }
            activatepset | deactivatepset | deletepset => {
                let change = match kind {
                    deletepset => PatternChange::Delete,
                    _ => PatternChange::Turn(kind == activatepset),
                };
                let number = t.int(self, args, 0)?;
                self.map.change_patterns(npc_id, number, change)?;
                Value::Int(0)
            }

            isnpccloaked => {
                let npc = self.npc_at(t, args, 0)?;
                let id = self.who(t, args, 1)?;
                let standing = self.map.npcs.get(&npc.id).ok_or("the NPC is on another map")?;
                Value::Int(self.map.players[&id].cloaks.get(&npc.id).map_or(standing.cloaked, |shown| !shown).into())
            }
            getvariableofnpc => {
                let var = args.var(0)?;
                let npc = self.npc_at(t, args, 1)?;
                if var.scope != Scope::Npc {
                    return Err(format!("{} is not a variable of an NPC", var.name.name()));
                }
                Value::Ref(VarRef { frame: npc.id, ..var })
            }

            // Monsters
            getunitdata => {
                let id = count(t.int(self, args, 0)?);
                let var = args.var(1)?;
                let Some(m) = self.map.monsters.get(&id) else {
                    return Ok(Flow::Value(Value::Int(-1)));
                };
                for (index, value) in unit_data(m) {
                    t.write(self, var.at(index), Value::Int(value))?;
                }
                Value::Int(0)
            }
            setunitdata => {
                const HP: i64 = 2;
                let (id, what, value) = (count(t.int(self, args, 0)?), t.int(self, args, 1)?, t.int(self, args, 2)?);
                match self.map.monsters.get_mut(&id) {
                    Some(m) if what == HP => m.hp = value.clamp(1, m.mob.hp.into()) as u32,
                    Some(_) => debug!("{}: unit data {what} is not supported yet", t.program.name),
                    None => {}
                }
                Value::Int(0)
            }
            monster => {
                let map = self.known_map(t, args, 0)?;
                if self.asks_much(t, args, &map, 4)? {
                    return Err(ASK_RULES.into());
                }
                let area = self.spawn_area(t, args, 1, 1, &map)?;
                let (name, mob) = (t.text(self, args, 3)?, self.mob(t, args, 4)?);
                let amount = count(t.int(self, args, 5)?);
                let event = if args.len() > 6 { t.text(self, args, 6)? } else { "".into() };
                self.spawn(t, map, area, &name, mob, amount, &event)?;
                Value::Int(0)
            }
            areamonster => {
                let map = self.known_map(t, args, 0)?;
                if self.asks_much(t, args, &map, 6)? {
                    return Err(ASK_RULES.into());
                }
                let area = self.spawn_area(t, args, 1, 2, &map)?;
                let (name, mob) = (t.text(self, args, 5)?, self.mob(t, args, 6)?);
                let amount = count(t.int(self, args, 7)?);
                let event = if args.len() > 8 { t.text(self, args, 8)? } else { "".into() };
                self.spawn(t, map, area, &name, mob, amount, &event)?;
                Value::Int(0)
            }
            summon => {
                let (name, mob) = (t.text(self, args, 0)?, self.mob(t, args, 1)?);
                let event = if args.len() > 3 { t.text(self, args, 3)? } else { "".into() };
                let pos = self.attached()?.pos();
                self.spawn(t, self.map.name.clone(), (pos, pos), &name, mob, 1, &event)?;
                Value::Int(0)
            }
            killmonster | killmonsterall => {
                let map = self.known_map(t, args, 0)?;
                let event = if kind == killmonster { t.text(self, args, 1)? } else { "All".into() };
                let event = Some(event).filter(|e| !e.eq_ignore_ascii_case("all"));
                self.order(map, Order::KillMonsters { event });
                Value::Int(0)
            }
            mobcount => {
                let map = self.map_at(t, args, 0)?;
                let event = t.text(self, args, 1)?;
                let event = Some(&*event).filter(|e| !e.eq_ignore_ascii_case("all"));
                Value::Int(game.map_info(&map, |m| m.monsters(event)).map_or(-1, i64::from))
            }
            getmonsterinfo => {
                let what = t.int(self, args, 1)?;
                match self.mob(t, args, 0)? {
                    Some(m) => mob_info(&m, what).ok_or_else(|| format!("unknown question {what} about a monster"))?,
                    None if what == 1 => Value::text("null"),
                    None => Value::Int(-1),
                }
            }
            strmobinfo => {
                let what = t.int(self, args, 0)?;
                let mob = self.mob(t, args, 1)?;
                match (what, mob) {
                    (1 | 2, Some(m)) => Value::text(&m.name),
                    (1 | 2, None) => Value::text(""),
                    (3..=7, Some(m)) => mob_info(&m, what - 1).unwrap_or(Value::Int(0)),
                    _ => Value::Int(0),
                }
            }
            unitkill => {
                let id = count(t.int(self, args, 0)?);
                if self.map.monsters.contains_key(&id) {
                    self.map.end_slaves(id);
                    self.map.remove_monster(id, rusthena_protocol::server::Vanish::Died, now);
                } else if self.map.is_target(id) {
                    self.map.die(id, npc_id);
                }
                Value::Int(0)
            }
            unitexists => {
                let id = count(t.int(self, args, 0)?);
                Value::Int((self.map.has_unit(id) || self.unit_elsewhere(id).is_some()).into())
            }

            // Maps
            mapwarp => {
                let map = self.known_map(t, args, 0)?;
                let to = self.known_map(t, args, 1)?;
                let pos = self.pos_at(t, args, 2)?;
                if t.int_or(self, args, 4, 0)? != 0 {
                    if map != self.map.name {
                        return Err("the guild or party is on another map".into());
                    }
                    return self.rule_command(t, Symbol::new("mapwarp"), args);
                }
                self.order(map, Order::WarpAll { area: None, map: to, pos });
                Value::Int(0)
            }
            areawarp => {
                let map = self.known_map(t, args, 0)?;
                let area = self.area_at(t, args, 1)?;
                let random = &*t.text(self, args, 5)? == "Random";
                let to = if random { map.clone() } else { self.known_map(t, args, 5)? };
                let pos = if random { Pos::default() } else { self.pos_at(t, args, 6)? };
                self.order(map, Order::WarpAll { area: Some(area), map: to, pos });
                Value::Int(0)
            }
            getmapusers => {
                let map = self.map_at(t, args, 0)?;
                Value::Int(game.players_on(&map).map_or(-1, i64::from))
            }
            getareausers => {
                let map = self.known_map(t, args, 0)?;
                let (a, b) = self.area_at(t, args, 1)?;
                if map != self.map.name {
                    // Nobody here knows where they are, so all of them count.
                    return Ok(Flow::Value(Value::Int(game.players_on(&map).map_or(0, i64::from))));
                }
                let inside = |p: &&Player| (a.x..=b.x).contains(&p.pos().x) && (a.y..=b.y).contains(&p.pos().y);
                Value::Int(self.map.players.values().filter(inside).count() as i64)
            }
            getusers => match t.int(self, args, 0)? & 7 {
                0 => Value::Int(self.map.players.len() as i64),
                _ => Value::Int(game.players().into()),
            },
            getmapxy => {
                const PLAYER: i64 = 1;
                let (map, x, y) = (args.var(0)?, args.var(1)?, args.var(2)?);
                let what = t.int_or(self, args, 3, PLAYER)?;
                let pos = if what == PLAYER {
                    self.who(t, args, 4).ok().map(|id| (self.map.name.clone(), self.map.players[&id].pos()))
                } else {
                    let npc = self.npc_at(t, args, 4).ok();
                    npc.map(|n| (n.map.clone(), self.map.npcs.get(&n.id).map_or(n.pos, |s| s.pos)))
                };
                let Some((name, pos)) = pos else {
                    return Ok(Flow::Value(Value::Int(-1)));
                };
                t.write(self, map, Value::text(name))?;
                t.write(self, x, Value::Int(pos.x.into()))?;
                t.write(self, y, Value::Int(pos.y.into()))?;
                Value::Int(0)
            }
            getmapflag | setmapflag | removemapflag => {
                let map = self.known_map(t, args, 0)?;
                let wanted = t.int(self, args, 1)?;
                let named = data.names.constants.iter().find(|(name, v)| **v == wanted && name.starts_with("mf_"));
                let name = named.ok_or("the map flag does not exist")?.0["mf_".len()..].to_owned();
                match kind {
                    getmapflag if map != self.map.name && !self.map.has_rules() => {
                        return Err("the flag is of another map".into());
                    }
                    // Rules change flags too, as `gvgon` does.
                    getmapflag if self.map.has_rules() && name != "skill_damage" => {
                        let number = self.map.game.map_number(&map).map_or(-1, i64::from);
                        let asked = [number, wanted, 0].map(rusthena_cpp::Value::Int);
                        Value::Int(self.map.rule("map_getmapflag_sub", &mut { asked }).int().unwrap_or(0))
                    }
                    getmapflag => {
                        let flag = self.map.flags.get(&name);
                        Value::Int(flag.map_or(0, |v| v.trim().parse().unwrap_or(1).max(1)))
                    }
                    _ => {
                        let value = if kind == setmapflag {
                            Some(if args.len() > 2 { t.text(self, args, 2)?.to_string() } else { String::new() })
                        } else {
                            None
                        };
                        self.order(map, Order::Flag { name, value });
                        Value::Int(0)
                    }
                }
            }
            checkcell => {
                let map = self.known_map(t, args, 0)?;
                let (x, y) = (t.int(self, args, 1)? as i32, t.int(self, args, 2)? as i32);
                let own = map == self.map.name;
                if own && self.map.has_rules() {
                    return Err(ASK_RULES.into());
                }
                let cells = if own { self.map.cells.clone() } else { game.cells_of(&map).ok_or("no such cells")? };
                let open = cells.walkable(x, y);
                Value::Int(match t.int(self, args, 3)? {
                    4 | 5 => open.into(),
                    1 | 6 | 7 => (!open).into(),
                    _ => 0,
                })
            }
            getfreecell => {
                let map = self.known_map(t, args, 0)?;
                let (x, y) = (args.var(1)?, args.var(2)?);
                let cells = match map == self.map.name {
                    true => self.map.cells.clone(),
                    false => game.cells_of(&map).ok_or("no such cells")?,
                };
                let near = (t.int_or(self, args, 3, 0)?, t.int_or(self, args, 4, 0)?);
                let reach = (t.int_or(self, args, 5, 0)?, t.int_or(self, args, 6, 0)?);
                let low = Pos::new(cell(near.0 - reach.0), cell(near.1 - reach.1));
                let high = Pos::new(cell(near.0 + reach.0), cell(near.1 + reach.1));
                let anywhere = near == (0, 0) || reach.0 < 0 || reach.1 < 0;
                let area = if anywhere { Default::default() } else { (low, high) };
                let Some(pos) = crate::mob::random_cell(&cells, area) else {
                    return Ok(Flow::Value(Value::Int(0)));
                };
                t.write(self, x, Value::Int(pos.x.into()))?;
                t.write(self, y, Value::Int(pos.y.into()))?;
                Value::Int(1)
            }
            announce => {
                self.announce(t, args, 0, None, None)?;
                Value::Int(0)
            }
            mapannounce => {
                let map = self.known_map(t, args, 0)?;
                self.announce(t, args, 1, Some(map), None)?;
                Value::Int(0)
            }
            areaannounce => {
                let map = self.known_map(t, args, 0)?;
                let area = self.area_at(t, args, 1)?;
                self.announce(t, args, 5, Some(map), Some(area))?;
                Value::Int(0)
            }
            viewpoint => {
                let mut v = [0; 5];
                for (n, v) in v.iter_mut().enumerate() {
                    *v = t.int(self, args, n)?;
                }
                let id = self.who(t, args, 5)?;
                let [action, x, y, point, color] = v;
                let packet = play::compass(npc_id, action as u32, count(x), count(y), point as u8, color as u32);
                self.map.players[&id].send(packet);
                Value::Int(0)
            }
            viewpointmap => {
                let map = self.known_map(t, args, 0)?;
                let mut v = [0; 5];
                for (n, v) in v.iter_mut().enumerate() {
                    *v = t.int(self, args, n + 1)?;
                }
                let [action, x, y, point, color] = v;
                let packet = play::compass(npc_id, action as u32, count(x), count(y), point as u8, color as u32);
                self.order(map, Order::Show(packet));
                Value::Int(0)
            }
            pushpc => {
                let (dir, cells) = (t.int(self, args, 0)?, t.int(self, args, 1)?);
                let id = self.id()?;
                let dir = if cells < 0 { dir + 4 } else { dir }.rem_euclid(8) as u8;
                self.map.shove(id, dir, cells.unsigned_abs().min(20) as u16, now);
                Value::Int(0)
            }
            // Job limits of maps only concern jobs that cannot be reached yet.
            jobcanentermap => Value::Int(game.has_map(&self.map_at(t, args, 0)?).into()),
            emotion => {
                let what = t.int(self, args, 0)?;
                let own = self.here().map_or(npc_id, |(id, _)| id);
                let id = count(t.int_or(self, args, 1, own.into())?);
                self.show_from(id, &play::emotion(id, what.clamp(0, 255) as u8));
                Value::Int(0)
            }
            specialeffect | specialeffect2 => {
                let effect = count(t.int(self, args, 0)?);
                let alone = t.int_or(self, args, 1, 0)? == SELF;
                let id = if kind == specialeffect2 { self.who(t, args, 2)? } else { self.npc_at(t, args, 2)?.id };
                let packet = play::effect(id, effect);
                if alone {
                    self.send(packet)?
                } else {
                    self.show_from(id, &packet)
                }
                Value::Int(0)
            }
            soundeffect | soundeffectall => {
                let (name, how) = (t.text(self, args, 0)?, t.int(self, args, 1)? as u8);
                let from = self.here().map_or(npc_id, |(id, _)| id);
                let packet = play::sound(name.as_bytes(), how, 0, from);
                if kind == soundeffect {
                    self.send(packet)?;
                } else if args.len() > 2 {
                    let map = self.known_map(t, args, 2)?;
                    self.order(map, Order::Show(packet));
                } else {
                    self.show_from(from, &packet);
                }
                Value::Int(0)
            }

            // The server
            getbattleflag => {
                // Whatever is in force there now.
                if self.map.has_rules() {
                    return Err(ASK_RULES.into());
                }
                let rates = game.rates;
                Value::Int(match &*t.text(self, args, 0)? {
                    "base_exp_rate" | "quest_exp_rate" => rates.base_exp.into(),
                    "job_exp_rate" => rates.job_exp.into(),
                    name if name.starts_with("item_rate") => rates.drop.into(),
                    "max_hair_style" => 42,
                    "max_hair_color" => 8,
                    "max_cloth_color" => 3,
                    // Features of the client windows we do not have yet.
                    name if name.starts_with("feature.") => 0,
                    other => return Err(format!("the setting {other} is unknown")),
                })
            }
            checkre => Value::Int((data.ruleset == rusthena_data::Ruleset::Renewal).into()),
            atcommand | useatcmd => {
                let line = t.text(self, args, 0)?;
                let how = if kind == useatcmd { FOR_PLAYER } else { BY_SCRIPT };
                let done = match self.id() {
                    Ok(id) => self.map.command(id, line.as_bytes(), how),
                    Err(_) => {
                        let npc = self.npc.clone();
                        self.map.command_of_npc(&npc, line.as_bytes(), how)
                    }
                };
                if !done {
                    warn!("{} line {}: the command {line} did not work", t.program.name, t.line());
                }
                Value::Int(0)
            }
            debugmes => {
                let line = t.text(self, args, 0)?;
                warn!("{} line {}: {line}", t.program.name, t.line());
                Value::Int(0)
            }
            enable_command | disable_command => {
                self.attached()?.talks_commands = Some(kind == enable_command);
                Value::Int(0)
            }
            later => Value::Int(0),
        };
        Ok(Flow::Value(value))
    }
}

/// Answers `getmonsterinfo`; the numbers are rAthena's `MOB_*`.
fn mob_info(m: &Mob, what: i64) -> Option<Value> {
    Some(Value::Int(match what {
        1 => return Some(Value::text(&m.name)),
        2 => m.level.into(),
        3 => m.hp.into(),
        4 => 1,
        5 => m.base_exp as i64,
        6 => m.job_exp as i64,
        7 => m.attack.0.into(),
        8 => m.attack.1.into(),
        9 => m.defense.into(),
        10 => m.magic_defense.into(),
        11 | 12 => 0,
        13..=18 => m.stats[what as usize - 13].into(),
        19 => m.speed.into(),
        20 => m.attack_range.into(),
        21 => m.skill_range.into(),
        22 => m.chase_range.into(),
        23 => m.size.into(),
        24 => m.race.into(),
        25 => m.element.into(),
        26 => m.element_level.into(),
        27 => m.mode.into(),
        28 => m.mvp_exp as i64,
        29 => m.id.into(),
        _ => return None,
    }))
}

/// What `getunitdata` stores at each index (`UMOB_*`).
fn unit_data(m: &Monster) -> [(u32, i64); 12] {
    [
        (0, m.mob.size.into()),
        (1, m.level.into()),
        (2, m.hp.into()),
        (3, m.mob.hp.into()),
        (6, m.pos.x.into()),
        (7, m.pos.y.into()),
        (8, m.mob.speed.into()),
        (9, m.mob.mode.into()),
        (13, m.mob.id.into()),
        (43, m.mob.race.into()),
        (44, m.mob.element.into()),
        (45, m.mob.element_level.into()),
    ]
}

impl Map {
    /// Changes HP and SP by an amount; can kill.
    pub(crate) fn heal(&mut self, id: u32, hp: i64, sp: i64) {
        let Some(player) = self.players.get_mut(&id).filter(|p| !p.is_dead()) else {
            return;
        };
        let before = (player.saved.character.hp, player.saved.character.sp);
        player.heal(hp, sp);
        let after = (player.saved.character.hp, player.saved.character.sp);
        for (kind, old, new) in [(5, before.0, after.0), (7, before.1, after.1)] {
            if new > old {
                player.send(play::healed(kind, new - old));
            }
        }
        if after.0 == 0 {
            return self.die(id, 0);
        }
        player.sync(&self.game.data);
    }

    pub(crate) fn change_job(&mut self, id: u32, job: i64) -> Result<(), String> {
        let game = self.game.clone();
        let jobs = &game.data.jobs;
        let new =
            u16::try_from(job).ok().filter(|j| jobs.exists(*j)).ok_or_else(|| format!("job {job} does not exist"))?;
        let player = self.players.get_mut(&id).ok_or(NO_PLAYER)?;
        let c = &mut player.saved.character;
        c.job = new;
        c.job_level = 1;
        c.job_exp = 0;
        // Take off what the new job cannot wear.
        let level = c.base_level;
        let fits = |s: &Stack| {
            let item = game.data.items.get(s.item);
            item.is_some_and(|i| i.level_min <= level && status::may_use(jobs, i, new))
        };
        let slots = (0u16..).zip(&player.saved.inventory);
        let off: Vec<u16> =
            slots.filter(|(_, s)| s.as_ref().is_some_and(|s| s.worn != 0 && !fits(s))).map(|(slot, _)| slot).collect();
        off.into_iter().for_each(|slot| crate::item::take_off(player, slot));
        self.dress(id);
        self.show_looks(id, play::part::JOB, new.into(), 0);
        Ok(())
    }

    /// Sets a property that scripts treat like a variable.
    pub(crate) fn set_param(&mut self, id: u32, param: u32, value: i64) -> Result<(), String> {
        const HP: u32 = 5;
        const SP: u32 = 7;
        if self.is_ruled(id) && !matches!(param, HP | SP) {
            // Going on without having paid would make things free.
            let done = self.set_rule_param(id, param, value);
            return if done { Ok(()) } else { Err(format!("parameter {param} cannot be {value}")) };
        }
        let game = self.game.clone();
        let jobs = &game.data.jobs;
        let player = self.players.get_mut(&id).ok_or(NO_PLAYER)?;
        let c = &mut player.saved.character;
        let job = jobs.get(c.job);
        let level = |max: u16| value.clamp(1, max.into()) as u16;
        let exp = |next: Option<u64>| (value.max(0) as u64).min(next.map_or(0, |n| n - 1));
        match param {
            1 => c.base_exp = exp(job.next_base_exp(c.base_level)),
            2 => c.job_exp = exp(job.next_job_exp(c.job_level)),
            5 | 7 => {
                let old = if param == 5 { c.hp } else { c.sp };
                let by = value.clamp(0, i32::MAX.into()) - i64::from(old);
                let (hp, sp) = if param == 5 { (by, 0) } else { (0, by) };
                self.heal(id, hp, sp);
                return Ok(());
            }
            9 => c.status_points = cell(value),
            11 => {
                let new = level(job.max_base_level);
                let points = jobs.status_points(new).saturating_sub(jobs.status_points(c.base_level));
                c.status_points = c.status_points.saturating_add(points.min(u16::MAX.into()) as u16);
                (c.base_level, c.base_exp) = (new, 0);
            }
            12 => c.skill_points = cell(value),
            13..=18 => c.stats[param as usize - 13] = value.clamp(1, 255) as u8,
            19 => return self.change_job(id, value),
            20 => c.zeny = value.clamp(0, crate::pc::MAX_ZENY.into()) as u32,
            55 => {
                let new = level(job.max_job_level);
                c.skill_points = c.skill_points.saturating_add(new.saturating_sub(c.job_level));
                (c.job_level, c.job_exp) = (new, 0);
            }
            other if self.set_rule_param(id, other, value) => return Ok(()),
            other => return Err(format!("parameter {other} cannot be changed")),
        }
        if matches!(param, 11 | 13..=18 | 55) {
            self.dress(id);
        } else {
            player.sync(&game.data);
        }
        Ok(())
    }
}
