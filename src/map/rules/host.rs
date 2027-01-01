//! The functions of rAthena that the map brings itself, because it knows
//! better (where units are), does them faster (searching the map), or because
//! they lead out of the map.

use chrono::{Datelike, Local, Timelike};
use rand::RngExt;
use rusthena_cpp::{Error, Host, Node, Obj, Place, Program, Result, State, Value};
use rusthena_protocol::Pos;
use rusthena_script::{Symbol, Value as Script};

use super::AUTOTRADE;
use super::engine::{NO_TIMER, Thing};
use super::names::{self, Native, native};
use crate::cells::Cells;
use crate::map::{Effect, Floor, Map, sees};
use crate::path::line_is_clear;
use crate::pc::Player;
use crate::script::ScriptHost;

/// Stands for the connection to the hub.
const HUB: u32 = 0x7fff_ffff;

type Area = (i64, i64, i64, i64);

fn number(args: &[Value], at: usize) -> Result<i64> {
    args.get(at).copied().unwrap_or(Value::Null).int()
}

fn object(args: &[Value], at: usize) -> Result<Obj> {
    args.get(at).copied().unwrap_or(Value::Null).obj()
}

/// Positions outside the map become ones that nothing stands on.
fn cell(x: i64, y: i64) -> Pos {
    let part = |v: i64| u16::try_from(v).unwrap_or(u16::MAX);
    Pos::new(part(x), part(y))
}

/// Ends a command, which goes on where the player is.
fn elsewhere() -> Error {
    Error::new("the player is on another map")
}

fn unit_id(value: i64) -> u32 {
    u32::try_from(value).unwrap_or(0)
}

/// rAthena's client distance is round, unlike all others.
fn client_distance(dx: i64, dy: i64) -> i64 {
    (((dx * dx + dy * dy) as f64).sqrt() - 0.1).max(0.0) as i64
}

fn towards(from: Pos, to: Pos, otherwise: i64) -> i64 {
    crate::path::Dir::towards(from, to).map_or(otherwise, |d| d as i64)
}

impl Map {
    fn place_of(&mut self, unit: Obj) -> Pos {
        cell(self.int(unit, "x"), self.int(unit, "y"))
    }

    fn id_of(&mut self, unit: Obj) -> u32 {
        unit_id(self.int(unit, "id"))
    }

    /// Everything of some kinds inside an area.
    pub(crate) fn inside(&mut self, area: Area, kinds: i64) -> Vec<(u32, Pos)> {
        let (x0, y0) = (area.0.min(area.2).max(0), area.1.min(area.3).max(0));
        let (x1, y1) = (area.0.max(area.2).max(0), area.1.max(area.3).max(0));
        let middle = cell((x0 + x1) / 2, (y0 + y1) / 2);
        let reach = ((x1 - x0).max(y1 - y0) / 2 + 1).clamp(0, 1000) as u16;
        let within = |p: Pos| (x0..=x1).contains(&p.x.into()) && (y0..=y1).contains(&p.y.into());
        let known = self.engine.kinds;
        let mut found = Vec::new();
        if kinds & !(known.player | known.monster) != 0 {
            let near = self.engine.grid.around(middle, reach).filter_map(|id| Some((id, self.engine.things.get(&id)?)));
            let fits = near.filter(|(_, t)| t.kind & kinds != 0).filter_map(|(id, t)| Some((id, t.pos?)));
            found.extend(fits.filter(|(_, p)| within(*p)));
        }
        if kinds & known.player != 0 {
            let near = self.player_grid.around(middle, reach).filter_map(|id| self.players.get(&id));
            found.extend(near.filter(|p| p.loaded && within(p.pos())).map(|p| (p.id(), p.pos())));
        }
        if kinds & known.item != 0 {
            let near = self.item_grid.around(middle, reach).filter_map(|id| self.items.get(&id));
            found.extend(near.filter(|i| within(i.pos)).map(|i| (i.id, i.pos)));
        }
        if kinds & known.monster != 0 {
            let near = self.monster_grid.around(middle, reach).filter_map(|id| self.monsters.get(&id));
            found.extend(near.filter(|m| within(m.pos)).map(|m| (m.id, m.pos)));
        }
        found
    }

    /// Calls a rule for each unit that is still there when its turn comes.
    fn for_each(
        &mut self,
        program: &Program,
        function: Value,
        found: Vec<(u32, Pos)>,
        rest: &[Value],
        most: i64,
    ) -> Result<Value> {
        let mut sum = 0;
        for (id, _) in found {
            let Some(unit) = self.unit(id).or_else(|| self.item_record(id)) else { continue };
            let list = self.engine.state.store.add(Place::Temp, 0, Node::Args(rest.to_vec(), 0));
            sum += program.call_value(self, function, &mut [Value::Obj(unit), Value::Obj(list)])?.int()?;
            if most > 0 && sum >= most {
                break;
            }
        }
        Ok(Value::Int(sum))
    }

    pub(crate) fn clear_line(&self, from: Pos, to: Pos) -> bool {
        from == to || line_is_clear(&self.cells, from, to)
    }

    /// An item on the floor as the rules see it.
    fn item_record(&mut self, id: u32) -> Option<Obj> {
        let item = self.items.get(&id)?;
        let (pos, stack) = (item.pos, item.stack.clone());
        let program = self.program()?;
        let made = program.make(self, program.name("flooritem_data")?, Place::Temp, 0).ok()?.obj().ok()?;
        let (number, kind) = (self.map_number(), self.engine.kinds.item);
        for (name, value) in
            [("id", i64::from(id)), ("m", number), ("x", pos.x.into()), ("y", pos.y.into()), ("type", kind)]
        {
            self.set(made, name, Value::Int(value));
        }
        self.set(made, "prev", Value::Obj(made));
        if let Some(part) = self.part(made, "item") {
            self.write_item(part, Some(&stack));
        }
        Some(made)
    }

    fn walkable_line(&mut self, from: Pos, to: Pos) -> Option<Vec<crate::path::Dir>> {
        self.with_paths(|map, paths| paths.search(&map.cells, from, to))
    }

    /// `map_getcell`: what is asked for is one of rAthena's `CELL_*`.
    fn cell_answer(&self, program: &Program, map: i64, x: i64, y: i64, what: i64) -> i64 {
        let is = |name: &str| program.constant(name) == Some(what);
        let number = u16::try_from(map).ok().filter(|n| Some(*n) != self.number());
        let other = number.and_then(|n| self.game.cells_of(&self.game.map_name(n)?));
        let cells = other.as_ref().unwrap_or(&self.cells);
        let (width, height) = (i64::from(cells.width()), i64::from(cells.height()));
        let blocked = is("CELL_CHKNOPASS") || is("CELL_CHKNOREACH");
        if x < 0 || y < 0 || x >= width - 1 || y >= height - 1 {
            return is("CELL_CHKNOPASS").into();
        }
        let kind = cells.kind(x as i32, y as i32).unwrap_or(1);
        let walkable = kind != 1 && kind != 5;
        if blocked {
            return (!walkable).into();
        }
        if is("CELL_CHKPASS") || is("CELL_CHKREACH") {
            return walkable.into();
        }
        for (name, answer) in [
            ("CELL_GETTYPE", i64::from(kind)),
            ("CELL_CHKWALL", (kind == 1).into()),
            ("CELL_CHKWATER", (kind == 3).into()),
            ("CELL_CHKCLIFF", (kind == 5).into()),
        ] {
            if is(name) {
                return answer;
            }
        }
        let marks = self.engine.marks.get(&cell(x, y)).copied().unwrap_or(0);
        if marks == 0 || other.is_some() {
            return 0;
        }
        for mark in ["NPC", "BASILICA", "LANDPROTECTOR", "NOVENDING", "NOCHAT", "MAELSTROM", "ICEWALL", "NOBUYINGSTORE"]
        {
            if is(&format!("CELL_CHK{mark}")) {
                let bit = program.constant(&format!("CELL_{mark}")).unwrap_or(0);
                return (marks & 1 << bit != 0).into();
            }
        }
        0
    }

    // Packets

    /// Sends the bytes of a packet to those rAthena's target means. Returns
    /// false for targets that only the rules can work out.
    fn deliver(&mut self, program: &Program, bytes: Vec<u8>, unit: Option<Obj>, target: i64) -> bool {
        let name = |wanted: &str| program.constant(wanted) == Some(target);
        let packet: rusthena_protocol::Bytes = bytes.into();
        let id = unit.map_or(0, |u| self.id_of(u));
        if name("SELF") {
            self.send_to(id, &packet);
        } else if name("AREA") || name("AREA_WOS") || name("AREA_WOC") || name("AREA_WOSC") || name("AREA_CHAT_WOC") {
            let Some(unit) = unit else { return true };
            let pos = self.place_of(unit);
            let except = if name("AREA") || name("AREA_WOC") { 0 } else { id };
            // Signs of shops, spheres and devotion.
            const MARKS: [u16; 6] = [0x0131, 0x0814, 0x01d0, 0x01e1, 0x0b73, 0x01cf];
            if MARKS.iter().any(|m| packet.starts_with(&m.to_le_bytes())) && self.players.contains_key(&id) {
                self.engine.marked.insert(id);
            }
            // Somebody who loads the map is not among those who are there.
            let alone = (name("AREA") || name("AREA_WOSC")) && self.players.get(&id).is_some_and(|p| !p.loaded);
            if alone {
                self.send_to(id, &packet);
            }
            self.show(pos, except, &packet);
        } else if name("ALL_SAMEMAP") {
            self.players.values().for_each(|p| p.send(packet.clone()));
        } else if name("ALL_CLIENT") && self.engine.from_hub {
            self.players.values().for_each(|p| p.send(packet.clone()));
        } else if name("ALL_CLIENT") {
            self.effects.push(Effect::Everyone(packet));
        } else {
            return self.deliver_to_group(program, &packet, id, unit, target);
        }
        true
    }

    /// Packets for parties and guilds. Members on other maps get them there.
    fn deliver_to_group(
        &mut self,
        program: &Program,
        packet: &rusthena_protocol::Bytes,
        id: u32,
        unit: Option<Obj>,
        target: i64,
    ) -> bool {
        let is = |name: &str| program.constant(name) == Some(target);
        for (kind, prefix) in [(Group::Party, "PARTY"), (Group::Guild, "GUILD")] {
            for (suffix, reach, itself) in [
                ("", Reach::Everywhere, true),
                ("_WOS", Reach::Everywhere, false),
                ("_SAMEMAP", Reach::Map, true),
                ("_SAMEMAP_WOS", Reach::Map, false),
                ("_AREA", Reach::Area, true),
                ("_AREA_WOS", Reach::Area, false),
                ("_NOBG", Reach::Everywhere, true),
            ] {
                if !is(&format!("{prefix}{suffix}")) {
                    continue;
                }
                let Some(unit) = unit else { return true };
                let group = match self.players.get(&id) {
                    Some(p) => kind.of(p),
                    None => unit_id(self.rule(kind.getter(), &mut [Value::Obj(unit)]).int().unwrap_or(0)),
                };
                if group == 0 {
                    return true;
                }
                let pos = self.place_of(unit);
                self.members(kind, group)
                    .filter(|p| (itself || p.id() != id) && (reach != Reach::Area || sees(p.pos(), pos)))
                    .for_each(|p| p.send(packet.clone()));
                if reach == Reach::Everywhere {
                    self.spies(kind, group).filter(|p| p.id() != id).for_each(|p| p.send(packet.clone()));
                }
                if reach == Reach::Everywhere && !self.engine.from_hub {
                    let from = self.name.clone();
                    self.effects.push(Effect::Group { kind, group, from, packet: packet.clone() });
                }
                return true;
            }
        }
        false
    }

    /// Shows a unit that has just appeared.
    pub(super) fn show_spawn(&mut self, id: u32) -> bool {
        if let Some(monster) = self.monsters.get(&id) {
            self.show(monster.pos, 0, &monster.look(self.clock, true));
            return true;
        }
        self.players.contains_key(&id)
    }

    /// Runs an item or combo script for the player who wears or uses it.
    pub(super) fn run_rule_script(&mut self, script: i64, player: u32) {
        let Some(program) = self.rule_script(script) else { return };
        let game = self.game.clone();
        let npc = game.npcs.system();
        let mut thread = rusthena_script::Thread::new(program, 0);
        let now = self.clock;
        let player = Some(player).filter(|id| self.players.contains_key(id));
        let mut host = ScriptHost::new(self, now, player, npc);
        if let Err(e) = thread.run(&mut host)
            && game.note_problem(&e.to_string())
        {
            tracing::warn!("{e}");
        }
    }

    fn player_of(&mut self, record: Value) -> Option<u32> {
        let id = self.id_of(record.obj().ok()?);
        self.players.contains_key(&id).then_some(id)
    }

    fn script_value(&mut self, value: Value) -> Script {
        match value {
            Value::Int(value) => Script::Int(value),
            Value::Float(value) => Script::Int(value as i64),
            Value::Null => Script::Int(0),
            text => Script::text(String::from_utf8_lossy(&self.text(text))),
        }
    }

    /// Puts the value of a variable in place of its name, like `get_val`.
    fn resolve(&mut self, program: &Program, args: &[Value]) -> Result<Script> {
        let entry = object(args, 1)?;
        let place = self.part(entry, "u").ok_or_else(|| Error::new("not a script value"))?;
        let kind = |name: &str| Value::Int(program.constant(name).unwrap_or(0));
        let now = self.get(entry, "type");
        if now == kind("C_NAME") {
            let player = args.get(2).and_then(|p| self.player_of(*p));
            let uid = self.int(place, "num");
            let value = self.read_var(uid, player);
            match &value {
                Script::Str(text) => {
                    let text = program.new_text(self, rusthena_cpp::text_of(text.as_bytes()));
                    self.set(place, "str", text);
                    self.set(entry, "type", kind("C_STR"));
                }
                value => {
                    self.set(place, "num", Value::Int(value.as_int()));
                    self.set(entry, "type", kind("C_INT"));
                }
            }
            return Ok(value);
        }
        if now == kind("C_STR") || now == kind("C_CONSTSTR") {
            let text = self.get(place, "str");
            return Ok(Script::text(String::from_utf8_lossy(&self.text(text))));
        }
        Ok(Script::Int(self.int(place, "num")))
    }

    fn random(low: i64, high: i64) -> i64 {
        rand::rng().random_range(low.min(high)..=low.max(high))
    }
}

/// Players that belong together, also across maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    Party,
    Guild,
}

#[derive(PartialEq, Clone, Copy)]
enum Reach {
    Area,
    Map,
    Everywhere,
}

impl Group {
    pub(crate) fn of(self, player: &Player) -> u32 {
        match self {
            Self::Party => player.saved.character.party,
            Self::Guild => player.saved.character.guild,
        }
    }

    fn getter(self) -> &'static str {
        match self {
            Self::Party => "status_get_party_id",
            Self::Guild => "status_get_guild_id",
        }
    }
}

impl Host for Map {
    fn state(&mut self) -> &mut State {
        &mut self.engine.state
    }

    /// rAthena calls much that has no meaning here, such as its log tables.
    fn missing(&mut self, name: &str) -> Result<Value> {
        let problem = format!("rules: {name} does nothing yet");
        if self.game.note_problem(&problem) {
            // A field that is not there is read by the original as well.
            if name.contains(' ') { tracing::debug!("{problem}") } else { tracing::warn!("{problem}") }
        }
        Ok(Value::Null)
    }

    #[allow(clippy::too_many_lines)]
    fn call(&mut self, program: &Program, function: usize, args: &mut [Value]) -> Result<Value> {
        use Native::*;
        let native = native(function);
        let int = |at: usize| number(args, at);
        Ok(match native {
            // Time and chance.
            Tick => Value::Int(self.clock as i64),
            Time => {
                let now = Value::Int(chrono::Utc::now().timestamp());
                if let Some(place) = args.first().copied() {
                    match place {
                        Value::Null | Value::Int(_) => args[0] = now,
                        place => program.save(self, place, now)?,
                    }
                }
                now
            }
            Year => Value::Int(Local::now().year().into()),
            Month => Value::Int(Local::now().month().into()),
            DayOfMonth => Value::Int(Local::now().day().into()),
            DayOfWeek => Value::Int(Local::now().weekday().num_days_from_sunday().into()),
            DayOfYear => Value::Int(Local::now().ordinal0().into()),
            Hour => Value::Int(Local::now().hour().into()),
            Minute => Value::Int(Local::now().minute().into()),
            Second => Value::Int(Local::now().second().into()),
            Random => Value::Int(Self::random(0, i32::MAX.into())),
            NewSerial => Value::Int(crate::pc::Stack::new_unique() as i64),
            RandomValue => Value::Int(Self::random(int(0)?, int(1)?)),
            RandomChance => (Self::random(1, int(1)?.max(1)) <= int(0)?).into(),
            RandomOfficial => (Self::random(0, 20_000) % int(1)?.max(1) < int(0)?).into(),
            RandomEntry => {
                let entries = program.entries(self, args[0])?;
                if entries.is_empty() {
                    return Ok(Value::Null);
                }
                let entry = entries[Self::random(0, entries.len() as i64 - 1) as usize];
                match program.name("second") {
                    Some(second) if matches!(entry, Value::Iter(..)) => program.get(self, entry, second)?,
                    _ => entry,
                }
            }
            FreeLock => Value::Null,

            // Scripts and their variables.
            AddName => {
                let name = String::from_utf8_lossy(&self.text(args[0])).into_owned();
                Value::Int(Symbol::new(&name).number().into())
            }
            NameOf => {
                let name = Symbol::from_number(int(0)? as u32).map(|s| s.name().to_string());
                program.new_text(self, name.unwrap_or_default())
            }
            ScriptValue => {
                self.resolve(program, args)?;
                args[1]
            }
            ScriptNumber => Value::Int(self.resolve(program, args)?.as_int()),
            ScriptText => {
                let value = self.resolve(program, args)?;
                let text = program.new_text(self, rusthena_cpp::text_of(value.as_text().as_bytes()));
                let (entry, kind) = (object(args, 1)?, program.constant("C_STR").unwrap_or(0));
                self.set(entry, "type", Value::Int(kind));
                if let Some(place) = self.part(entry, "u") {
                    self.set(place, "str", text);
                }
                text
            }
            SetVariable => {
                let (player, value) = (self.player_of(args[1]), self.script_value(args[4]));
                self.write_var(int(2)?, player, value);
                true.into()
            }
            ClearVariable => {
                let player = self.player_of(args[1]);
                self.write_var(int(2)?, player, Script::Int(0));
                true.into()
            }
            ReadPlayerNumber => {
                let player = self.player_of(args[0]);
                Value::Int(self.read_var(int(1)?, player).as_int())
            }
            ReadPlayerText => {
                let player = self.player_of(args[0]);
                let value = self.read_var(int(1)?, player);
                program.new_text(self, rusthena_cpp::text_of(value.as_text().as_bytes()))
            }
            WritePlayerVariable => {
                let (player, value) = (self.player_of(args[0]), self.script_value(args[2]));
                self.write_var(int(1)?, player, value);
                true.into()
            }
            ReadServerNumber => Value::Int(self.read_var(int(0)?, None).as_int()),
            ReadServerText => {
                let value = self.read_var(int(0)?, None);
                program.new_text(self, rusthena_cpp::text_of(value.as_text().as_bytes()))
            }
            WriteServerVariable => {
                let value = self.script_value(args[1]);
                self.write_var(int(0)?, None, value);
                true.into()
            }
            ArrayLength => {
                let (player, name) = (self.player_of(args[1]), self.text(args[2]));
                Value::Int(self.var_length(&String::from_utf8_lossy(&name), player).into())
            }
            ArrayUpkeep => Value::Null,
            ParseScript => {
                let text = self.text(args[0]);
                match self.add_script(&String::from_utf8_lossy(&text)) {
                    0 => Value::Null,
                    number => Value::Int(number),
                }
            }
            Shuffle => {
                let list = object(args, 0)?;
                if let Some(Node::List { values, .. }) = self.engine.state.store.node_mut(list) {
                    use rand::seq::SliceRandom;
                    values.shuffle(&mut rand::rng());
                }
                Value::Null
            }
            Percentage => Value::Int(if int(1)? == 0 { 0 } else { int(0)?.saturating_mul(100) / int(1)? }),
            Logarithm => Value::Float((int(0)?.max(1) as f64).log2()),

            // Timers.
            AddTimer | AddTimerInterval => {
                let every = if native == AddTimerInterval { int(4)?.max(1) as u64 } else { 0 };
                let data = args.get(3).copied().unwrap_or(Value::Null);
                Value::Int(self.add_timer(int(0)?.max(0) as u64, args[1], int(2)?, data, every))
            }
            DeleteTimer => Value::Int(if self.remove_timer(int(0)?).is_some() { 0 } else { NO_TIMER }),
            GetTimer => {
                let id = int(0)?;
                let Some(at) = self.engine.due.get(&id).copied() else { return Ok(Value::Null) };
                let Some(timer) = self.engine.timers.get(&(at, id)) else { return Ok(Value::Null) };
                let values = vec![
                    Value::Int(at as i64),
                    timer.function,
                    Value::Null,
                    Value::Null,
                    Value::Int(timer.unit),
                    timer.data,
                ];
                let class = program.name("TimerData").ok_or_else(|| Error::new("no timers"))?;
                program.record(self, class, values)?
            }
            MoveTimer | SetTimer => {
                let Some(timer) = self.remove_timer(int(0)?) else { return Ok(Value::Int(NO_TIMER)) };
                let at = int(1)?;
                let at = at.max(0) as u64;
                self.engine.due.insert(timer.id, at);
                self.engine.timers.insert((at, timer.id), timer);
                Value::Int(at as i64)
            }

            // Finding units.
            UnitById | UnitExists => {
                let id = unit_id(int(0)?);
                let found = self.unit(id).or_else(|| self.item_record(id)).or_else(|| self.shop(id));
                if native == UnitExists { found.is_some().into() } else { found.into() }
            }
            PlayerById => {
                let id = unit_id(int(0)?);
                if self.reaches(id) { self.unit(id).into() } else { Value::Null }
            }
            MonsterById => {
                let id = unit_id(int(0)?);
                if self.monsters.contains_key(&id) { self.unit(id).into() } else { Value::Null }
            }
            ThingById => {
                let kind = program.constant(match names::name(function) {
                    "map_id2hd" => "BL_HOM",
                    "map_id2mc" => "BL_MER",
                    "map_id2pd" => "BL_PET",
                    "map_id2ed" => "BL_ELEM",
                    _ => "BL_CHAT",
                });
                let thing = self.engine.things.get(&unit_id(int(0)?));
                thing.filter(|t| Some(t.kind) == kind).map(|t| t.object).into()
            }
            NpcById => self.shop(unit_id(int(0)?)).into(),
            ShopByName => {
                let name = self.text(args[0]);
                let id = self.game.npc_named(&String::from_utf8_lossy(&name)).map(|n| n.id);
                id.and_then(|id| self.shop(id)).into()
            }
            ForgetTrade => {
                if !self.engine.stopping {
                    let (kind, id) = (AUTOTRADE.to_owned(), unit_id(int(0)?));
                    self.engine.records.push(crate::worker::Record { kind, id, data: None });
                }
                Value::Null
            }
            RecallTrade => {
                let shop = self.exits.as_ref().and_then(|e| e.stocks.recall(int(0).ok()? as u32));
                let Some(shop) = shop else { return Ok(false.into()) };
                program.thaw(self, object(args, 1)?, &shop)?;
                true.into()
            }
            ShopNote => {
                let shop = args[1].obj().ok().map(|shop| program.freeze(self, shop));
                if let Some(exits) = &self.exits {
                    exits.vendors.set(unit_id(int(0)?), shop);
                }
                Value::Null
            }
            ShopNumber => Value::Int(self.exits.as_ref().map_or(0, |e| e.vendors.number()).into()),
            ShopRead => {
                let id = unit_id(int(0)?);
                let Some(shop) = self.exits.as_ref().and_then(|e| e.vendors.get(id)) else { return Ok(false.into()) };
                program.thaw(self, object(args, 1)?, &shop)?;
                true.into()
            }
            ShopFind => {
                let items = match self.engine.state.store.node(object(args, 2)?) {
                    Some(Node::List { values, .. }) => values.iter().filter_map(|v| v.int().ok()).collect(),
                    _ => Vec::new(),
                };
                let (kind, map) = (int(0)?, int(1)?);
                let found = self.exits.as_ref().map_or_else(Vec::new, |e| e.vendors.with(kind, map, &items));
                if let Some(Node::List { values, .. }) = self.engine.state.store.node_mut(object(args, 3)?) {
                    *values = found.into_iter().map(|id| Value::Int(id.into())).collect();
                }
                Value::Null
            }
            SaleLook => {
                let sale = self.exits.as_ref().and_then(|e| e.sales.get(int(0).ok()? as u32));
                let numbers = sale.map(|s| [s.start, s.end, s.amount]);
                Value::Int(numbers.map_or(-1, |n| n.get(int(1).unwrap_or(0) as usize).copied().unwrap_or(-1)))
            }
            SaleAdd => {
                let (item, sale) = (int(0)? as u32, [int(1)?, int(2)?, int(3)?]);
                let Some(exits) = &self.exits else { return Ok(false.into()) };
                exits.sales.add(item, sale, |r| exits.save_record(r)).into()
            }
            SaleRemove => {
                let item = int(0)? as u32;
                self.exits.as_ref().is_some_and(|e| e.sales.remove(item, |r| e.save_record(r))).into()
            }
            SaleTake => {
                let (item, amount) = (int(0)? as u32, int(1)?);
                self.exits.as_ref().is_some_and(|e| e.sales.take(item, amount, |r| e.save_record(r))).into()
            }
            SaleSettle => {
                let (item, left) = (int(0)? as u32, int(1)?);
                if let Some(exits) = &self.exits {
                    exits.sales.settle(item, left, |r| exits.save_record(r));
                }
                Value::Null
            }
            SalesRunning => {
                let running = self.exits.as_ref().map_or_else(Vec::new, |e| e.sales.running());
                if let Some(Node::List { values, .. }) = self.engine.state.store.node_mut(object(args, 0)?) {
                    *values = running.into_iter().map(|id| Value::Int(id.into())).collect();
                }
                Value::Null
            }
            TellStock => {
                let unit = object(args, 0)?;
                self.tell_stock(unit);
                Value::Null
            }
            GroundSpares => {
                let (unit, target, now) = (object(args, 0)?, object(args, 1)?, int(2)?);
                let key = (self.ground_group(unit), self.id_of(target));
                self.engine.spared.get(&key).is_some_and(|until| now < *until).into()
            }
            GroundSpare => {
                let (unit, target, until) = (object(args, 0)?, object(args, 1)?, int(2)?);
                let key = (self.ground_group(unit), self.id_of(target));
                self.engine.spared.insert(key, until);
                Value::Null
            }
            GroundIdle => {
                let unit = object(args, 0)?;
                let now = int(1)?;
                self.ground_idle(unit, now).into()
            }
            NpcNear => {
                let (at, range) =
                    (rusthena_protocol::Pos::new(int(0)? as u16, int(1)? as u16), int(2)?.clamp(0, 64) as u16);
                let near =
                    |s: &crate::talk::Standing| s.npc.sprite.is_some() && crate::map::distance(s.pos, at) <= range;
                self.npcs.values().any(near).into()
            }
            PlayerByAccount => {
                let wanted = unit_id(int(0)?);
                self.player_with_account(wanted).map_err(|()| elsewhere())?.into()
            }
            PlayerByCharacter => {
                let wanted = unit_id(int(0)?);
                self.player_with_character(wanted).map_err(|()| elsewhere())?.into()
            }
            PlayerByName => {
                let name = self.text(args[0]);
                let partial = args.get(1).is_some_and(|a| a.truth()) && self.setting("partial_name_scan") != 0;
                self.player_named(&name, partial).map_err(|()| elsewhere())?.into()
            }
            NewId => Value::Int(self.engine.next_object.take().unwrap_or_else(|| self.game.new_id()).into()),
            AddId => {
                let unit = object(args, 0)?;
                let (id, kind) = (self.id_of(unit), self.int(unit, "type"));
                if kind != self.engine.kinds.player && kind != self.engine.kinds.monster {
                    self.engine.things.insert(id, Thing { object: unit, kind, pos: None });
                    if kind & self.engine.kinds.companions != 0 {
                        self.note_unit(id);
                    }
                } else if kind == self.engine.kinds.monster && self.engine.next_object.is_none() {
                    self.engine.newborn.insert(id, unit);
                }
                Value::Null
            }
            RemoveId => {
                let id = {
                    let unit = object(args, 0)?;
                    self.id_of(unit)
                };
                if let Some(thing) = self.engine.things.remove(&id) {
                    if thing.kind & self.engine.kinds.companions != 0 {
                        self.forget_unit(id);
                    }
                    if let Some(pos) = thing.pos {
                        self.engine.grid.remove(id, pos);
                    }
                }
                if !self.players.contains_key(&id) {
                    self.engine.units.remove(&id);
                }
                Value::Null
            }

            // Being on the map.
            AddBlock => {
                let unit = object(args, 0)?;
                self.set(unit, "prev", Value::Obj(unit));
                if self.engine.moving {
                    return Ok(Value::Int(0));
                }
                let (id, kind, pos) = (self.id_of(unit), self.int(unit, "type"), self.place_of(unit));
                if kind == self.engine.kinds.monster {
                    self.put_monster(id, unit, pos);
                } else if let Some(thing) = self.engine.things.get_mut(&id) {
                    if let Some(old) = thing.pos.replace(pos) {
                        self.engine.grid.remove(id, old);
                    }
                    self.engine.grid.add(id, pos);
                } else if kind != self.engine.kinds.player {
                    self.engine.things.insert(id, Thing { object: unit, kind, pos: Some(pos) });
                    self.engine.grid.add(id, pos);
                }
                Value::Int(0)
            }
            RemoveBlock => {
                if self.engine.moving {
                    return Ok(Value::Int(0));
                }
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                if !self.players.contains_key(&id) {
                    self.set(unit, "prev", Value::Null);
                }
                if let Some(pos) = self.engine.things.get_mut(&id).and_then(|t| t.pos.take()) {
                    self.engine.grid.remove(id, pos);
                } else if self.monsters.contains_key(&id) {
                    self.pull(id);
                    if let Some(monster) = self.take_monster(id) {
                        self.engine.limbo.insert(id, monster);
                    }
                }
                Value::Int(0)
            }
            MoveBlock => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                let to = cell(int(1)?, int(2)?);
                let native = self.players.contains_key(&id) || self.monsters.contains_key(&id);
                if native && !self.engine.moving {
                    self.relocate(id, to);
                    self.engine.moving = true;
                    let result = program.call(self, "map_moveblock", args);
                    self.engine.moving = false;
                    self.push(id);
                    return result;
                }
                if self.npcs.contains_key(&id) {
                    self.step_npc(id, to);
                }
                if let Some(thing) = self.engine.things.get_mut(&id) {
                    let old = thing.pos.replace(to);
                    match old {
                        Some(old) => self.engine.grid.shift(id, old, to),
                        None => self.engine.grid.add(id, to),
                    }
                }
                let before = std::mem::replace(&mut self.engine.moving, true);
                let result = program.call(self, "map_moveblock", args);
                self.engine.moving = before;
                return result;
            }

            // Searching the map.
            InRange | InAllRange | InShootRange | CountInRange => {
                let center = object(args, 1)?;
                let (at, range) = (self.place_of(center), int(2)?);
                let count = usize::from(native == CountInRange);
                let kinds = int(3 + count)?;
                let (x, y) = (i64::from(at.x), i64::from(at.y));
                let mut found = self.inside((x - range, y - range, x + range, y + range), kinds);
                if native == InShootRange || (native != InAllRange && self.wall_check()) {
                    found.retain(|(_, p)| self.clear_line(at, *p));
                }
                let most = if count == 1 { int(3)? } else { 0 };
                let rest = args[4 + count..].to_vec();
                return self.for_each(program, args[0], found, &rest, most);
            }
            InArea | InAllArea | InShootArea | CountInArea => {
                let area = (int(2)?, int(3)?, int(4)?, int(5)?);
                let count = usize::from(native == CountInArea);
                let mut found = self.inside(area, int(6 + count)?);
                if native == InShootArea || (native != InAllArea && self.wall_check()) {
                    let middle = cell((area.0 + area.2) / 2, (area.1 + area.3) / 2);
                    found.retain(|(_, p)| self.clear_line(middle, *p));
                }
                let most = if count == 1 { int(6)? } else { 0 };
                let rest = args[7 + count..].to_vec();
                return self.for_each(program, args[0], found, &rest, most);
            }
            InMoveArea => {
                let center = object(args, 1)?;
                let (at, range, dx, dy) = (self.place_of(center), int(2)?, int(3)?, int(4)?);
                let (x, y) = (i64::from(at.x), i64::from(at.y));
                if dx == 0 && dy == 0 {
                    return Ok(Value::Int(0));
                }
                let mut found = self.inside((x - range, y - range, x + range, y + range), int(5)?);
                let far = |p: Pos| (i64::from(p.x) - x - dx).abs().max((i64::from(p.y) - y - dy).abs()) > range;
                found.retain(|(_, p)| far(*p));
                let rest = args[6..].to_vec();
                return self.for_each(program, args[0], found, &rest, 0);
            }
            InCell => {
                let (x, y) = (int(2)?, int(3)?);
                let found = self.inside((x, y, x, y), int(4)?);
                let rest = args[5..].to_vec();
                return self.for_each(program, args[0], found, &rest, 0);
            }
            InMap => {
                let all = (0, 0, i64::from(self.cells.width()), i64::from(self.cells.height()));
                let found = self.inside(all, int(2)?);
                let rest = args[3..].to_vec();
                return self.for_each(program, args[0], found, &rest, 0);
            }
            InPath => {
                let (x0, y0, x1, y1) = (int(2)?, int(3)?, int(4)?, int(5)?);
                let (range, length) = (int(6)?, int(7)?);
                let found = self.on_line((x0, y0, x1, y1), range, length, int(8)?);
                let rest = args[9..].to_vec();
                return self.for_each(program, args[0], found, &rest, 0);
            }
            InDirection => {
                let line = (int(2)?, int(3)?, int(4)?, int(5)?);
                let found = self.in_direction(line, int(6)?, int(7)?, int(8)?, int(9)?);
                let rest = args[10..].to_vec();
                return self.for_each(program, args[0], found, &rest, 0);
            }
            EachPlayer | EachMonster | EachRegenerating => {
                let known = self.engine.kinds;
                let ids: Vec<u32> = match native {
                    // Those who load the map as well, as in rAthena.
                    EachPlayer => self.players.keys().copied().collect(),
                    EachMonster => self.monsters.keys().copied().collect(),
                    _ => {
                        let things = self.engine.things.iter();
                        let kinds = program.constant("BL_REGEN").unwrap_or(known.player);
                        let things = things.filter(|(_, t)| t.kind & kinds != 0 && t.pos.is_some()).map(|(id, _)| *id);
                        let players = self
                            .players
                            .values()
                            .filter(|p| p.loaded && (p.recovers() || self.engine.busy.contains(&p.id())))
                            .map(Player::id);
                        things.chain(players).collect()
                    }
                };
                let found = ids.into_iter().map(|id| (id, Pos::default())).collect();
                let rest = args[1..].to_vec();
                return self.for_each(program, args[0], found, &rest, 0);
            }
            CountOnCell => {
                let (x, y) = (int(1)?, int(2)?);
                let resting = int(4)? & 1 != 0;
                let found = self.inside((x, y, x, y), int(3)?);
                let still = |id: &u32| {
                    let walks = self.players.get(id).map(|p| p.walk.is_some());
                    !walks.or_else(|| self.monsters.get(id).map(|m| m.walk.is_some())).unwrap_or(false)
                };
                Value::Int(found.iter().filter(|(id, _)| !resting || still(id)).count() as i64)
            }
            GroundOnCell => {
                let (x, y, skill, flag) = (int(1)?, int(2)?, int(3)?, int(5)?);
                let except = args.get(4).copied().unwrap_or(Value::Null);
                for (id, _) in self.inside((x, y, x, y), self.engine.kinds.ground) {
                    let Some(unit) = self.unit(id).filter(|u| Value::Obj(*u) != except) else { continue };
                    if self.int(unit, "alive") == 0 {
                        continue;
                    }
                    let Some(group) = self.part(unit, "group") else { continue };
                    if self.int(group, "skill_id") != skill {
                        continue;
                    }
                    let wanted = Value::Int(self.int(group, "target_flag"));
                    let hostile = || Value::Obj(unit);
                    if flag & 1 == 0
                        || program.call(self, "battle_check_target", &mut [hostile(), args[0], wanted])?.int()? > 0
                    {
                        return Ok(Value::Obj(unit));
                    }
                }
                Value::Null
            }

            // Cells and ways.
            MapData => self.map_record(int(0).unwrap_or(0)).into(),
            MapNumber => {
                let name = self.text(args[0]);
                let name = String::from_utf8_lossy(&name);
                Value::Int(self.game.map_number(&name).map_or(-1, i64::from))
            }
            MapName | MapShown => {
                let wanted = int(0)?;
                let name = u16::try_from(wanted).ok().and_then(|n| self.game.map_name(n)).unwrap_or_default();
                // Players see the name of the map that an instance copies.
                let source = |map: &str| Some(self.game.dungeons.of_map(map)?.place(map)?.source.clone());
                let shown = if native == MapShown { source(&name) } else { None };
                program.new_text(self, shown.unwrap_or(name))
            }
            CellAnswer => Value::Int(self.cell_answer(program, int(0)?, int(1)?, int(2)?, int(3)?)),
            MarkCell => {
                let (at, bit) = (cell(int(1)?, int(2)?), int(3)?);
                let marks = self.engine.marks.entry(at).or_default();
                let mask = 1u32.wrapping_shl(bit as u32);
                *marks = if args[4].truth() { *marks | mask } else { *marks & !mask };
                if *marks == 0 {
                    self.engine.marks.remove(&at);
                }
                Value::Null
            }
            ChangeCell => {
                let kind = int(3)?;
                std::sync::Arc::<Cells>::make_mut(&mut self.cells).change(cell(int(1)?, int(2)?), kind as u8);
                Value::Null
            }
            Way => {
                let (from, to) = (cell(int(2)?, int(3)?), cell(int(4)?, int(5)?));
                let Some(way) = self.walkable_line(from, to) else {
                    return Ok(false.into());
                };
                if let Ok(data) = object(args, 0) {
                    self.set(data, "path_len", Value::Int(way.len() as i64));
                    self.set(data, "path_pos", Value::Int(0));
                    if let Some(path) = self.part(data, "path") {
                        for (at, dir) in way.iter().enumerate().take(32) {
                            self.set_entry(path, at, Value::Int(*dir as i64));
                        }
                    }
                }
                true.into()
            }
            ShotWay => {
                let (from, to) = (cell(int(2)?, int(3)?), cell(int(4)?, int(5)?));
                self.clear_line(from, to).into()
            }
            BlownTo => {
                let (mut x, mut y, mut dx, mut dy) = (int(1)?, int(2)?, int(3)?.signum(), int(4)?.signum());
                let free = |x: i64, y: i64| self.cells.walkable(x as i32, y as i32);
                for _ in 0..int(5)?.clamp(0, 25) {
                    if !free(x + dx, y + dy) {
                        let (along, across) = (dx != 0 && free(x + dx, y), dy != 0 && free(x, y + dy));
                        if along && across {
                            if Self::random(0, 1) == 0 { dx = 0 } else { dy = 0 }
                        }
                        dx = if along { dx } else { 0 };
                        dy = if across { dy } else { 0 };
                    }
                    if dx == 0 && dy == 0 {
                        break;
                    }
                    (x, y) = (x + dx, y + dy);
                }
                Value::Int(x << 16 | y)
            }
            Near => (int(0)?.abs().max(int(1)?.abs()) <= int(2)?).into(),
            NearForClient => (client_distance(int(0)?, int(1)?) <= int(2)?.max(0)).into(),
            Distance => Value::Int(int(0)?.abs().max(int(1)?.abs())),
            DistanceForClient => Value::Int(client_distance(int(0)?, int(1)?)),
            Diagonal => (int(0)? & 1 == 1 && int(0)? < 8).into(),
            DirectionTo => {
                let unit = object(args, 0)?;
                let from = self.place_of(unit);
                let to = cell(int(1)?, int(2)?);
                let own = if from == to { self.rule("unit_getdir", &mut [args[0]]).int()? } else { 0 };
                Value::Int(towards(from, to, own))
            }
            DirectionBetween => Value::Int(towards(cell(int(0)?, int(1)?), cell(int(2)?, int(3)?), int(4)?)),

            // Walking.
            WalkTo => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                if !self.is_native(id) {
                    return program.call(self, "unit_walktoxy", args);
                }
                let to = cell(int(1)?, int(2)?);
                let flag = int(3)?;
                let forced = flag & 2 != 0;
                if flag & 4 != 0 {
                    program.call(self, "unit_unattackable", &mut [args[0]])?;
                    program.call(self, "unit_stop_attack", &mut [args[0]])?;
                    if self.players.get(&id).is_some_and(|p| self.clock < p.move_ready) {
                        return Ok(self.walk_natively(id, to).into());
                    }
                }
                if !forced && !program.call(self, "unit_can_move", &mut [args[0]])?.truth() {
                    return Ok(Value::Int(0));
                }
                let mut done = false;
                self.settle(id, |map| done = map.walk_natively(id, to));
                done.into()
            }
            WalkToUnit => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                if !self.is_native(id) {
                    return program.call(self, "unit_walktobl", args);
                }
                let target = object(args, 1)?;
                let to = self.place_of(target);
                let mut done = false;
                self.settle(id, |map| done = map.walk_natively(id, to));
                done.into()
            }
            StopWalk | StopWalkSoon => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                if !self.is_native(id) {
                    return program.call(self, names::name(function), args);
                }
                let delay = if native == StopWalk { int(2)? } else { 0 };
                let mut walked = false;
                let now = self.clock;
                self.settle(id, |map| {
                    walked = map.stop_natively(id);
                    if delay > 0 {
                        map.hold(id, now + delay as u64);
                    }
                });
                walked.into()
            }
            WalkTime => Value::Int({
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                self.walk_time(id) as i64
            }),

            // The client.
            Send => {
                let length = int(1)?.clamp(0, 1 << 16) as usize;
                let (unit, target) = (args[2].obj().ok(), int(3)?);
                let bytes = program.bytes(self, args[0], length)?;
                if !self.deliver(program, bytes, unit, target) {
                    return program.call(self, "clif_send", args);
                }
                Value::Int(0)
            }
            SendBuffer => {
                let (to, length) = (unit_id(int(0)?), int(1)?.clamp(0, 1 << 16) as usize);
                let buffer = program.global(self, "packet_out")?;
                let bytes = program.bytes(self, buffer, length)?;
                if to == HUB {
                    // A letter takes items along, so its sender is saved first.
                    const SEND_MAIL: u16 = 0x304d;
                    if bytes.starts_with(&SEND_MAIL.to_le_bytes())
                        && let Some(sender) = bytes.get(4..8).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
                    {
                        self.engine.saves.push(sender);
                    }
                    self.engine.to_hub.push(bytes);
                } else {
                    self.send_to(to, &bytes.into());
                }
                Value::Int(0)
            }
            SavePlayer => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                self.engine.saves.push(id);
                Value::Null
            }
            WriteRecord => {
                let (kind, id) = (program.string(self, args[0])?, unit_id(int(1)?));
                let data = program.freeze(self, object(args, 2)?).to_string();
                self.engine.records.push(crate::worker::Record { kind, id, data: Some(data.into()) });
                Value::Null
            }
            Everywhere => {
                let rule = program.string(self, args[0])?;
                let numbers = [int(1)?, int(2)?, int(3)?, int(4)?];
                let text = program.string(self, args[5])?;
                self.effects.push(Effect::Everywhere { rule, numbers, text });
                Value::Null
            }
            ScriptConstant => {
                let name = program.string(self, args[0])?;
                match super::load::constant(&self.game.data.names, program, &name) {
                    Some(value) => {
                        args[1] = Value::Int(value);
                        true.into()
                    }
                    None => false.into(),
                }
            }
            ConfigSwitch => {
                let text = program.string(self, args[0])?;
                Value::Int(super::load::config_switch(&text))
            }
            Ask => {
                let what = program.string(self, args[0])?;
                let (a, b, text) = (int(1)?, int(2)?, self.text(args[3]));
                Value::Int(self.ask(&what, a, b, text))
            }
            AskText => {
                let what = program.string(self, args[0])?;
                let text = self.ask_text(&what, int(1)?);
                program.new_text(self, text)
            }
            Account => {
                let what = program.string(self, args[0])?;
                let order = crate::worker::AccountOrder {
                    what,
                    by: unit_id(int(1)?),
                    group: unit_id(int(2)?),
                    number: int(3)?,
                    name: self.text(args[4]),
                    text: self.text(args[5]),
                };
                self.tell_outside(crate::worker::WorldEvent::Account(order));
                Value::Null
            }
            Audit => {
                tracing::info!(target: "audit", "{}", program.string(self, args[0])?);
                Value::Null
            }
            Rights => {
                // Kept with the player, or the next map would not know of it.
                let (id, group) = (args[0].int()?, args[1].int()?);
                if let Some(player) = self.players.get_mut(&(id as u32)) {
                    player.saved.group = group.clamp(0, u32::MAX.into()) as u32;
                }
                Value::Null
            }
            EventDo => {
                let name = String::from_utf8_lossy(&self.text(args[0])).into_owned();
                match name.strip_prefix("::") {
                    Some(label) => self.effects.push(Effect::EventAll(label.to_owned())),
                    None if name.contains("::") => self.run_event_named(None, &name),
                    None => self.effects.push(Effect::EventAll(name)),
                }
                Value::Int(1)
            }
            MakeInstance => {
                let entry = object(args, 0)?;
                let is = |map: &mut Self, name| map.int(entry, name) != 0;
                let seconds = |map: &mut Self, name, never| if is(map, never) { 0 } else { map.int(entry, name) };
                let enter = self.part(entry, "enter").map(|e| self.int(e, "map"));
                let others = self.part(entry, "maplist").and_then(|l| self.engine.state.list(l).cloned());
                let others = others.into_iter().flatten().filter_map(|m| m.int().ok());
                let name = |number| u16::try_from(number).ok().and_then(|n| self.game.map_name(n)).unwrap_or_default();
                let maps = enter.into_iter().chain(others).map(name).collect();
                let order = crate::dungeon::Order {
                    kind: self.int(entry, "id"),
                    mode: int(1)?,
                    owner: unit_id(int(2)?),
                    limit: seconds(self, "limit", "infinite_limit"),
                    timeout: seconds(self, "timeout", "infinite_timeout"),
                    maps,
                    npcs: !is(self, "nonpc"),
                    flags: !is(self, "nomapflag"),
                };
                Value::Int(match self.make_instance(order) {
                    Ok(id) => id.into(),
                    Err(why) => why,
                })
            }
            EndInstance => {
                let id = unit_id(int(0)?);
                let dungeon = self.game.dungeons.get(id).filter(|d| d.end());
                if dungeon.is_some() {
                    self.game.dungeons.note(id);
                    self.effects.push(Effect::EndInstance(id, crate::dungeon::End::Asked));
                }
                dungeon.is_some().into()
            }
            ReadInstance => {
                let Some(dungeon) = self.game.dungeons.get(unit_id(int(0)?)) else { return Ok(false.into()) };
                let mut numbers =
                    vec![dungeon.kind, dungeon.mode, dungeon.owner.into(), dungeon.ends, dungeon.deserted()];
                for place in &dungeon.places {
                    numbers.push(place.number.into());
                    numbers.push(self.game.map_number(&place.source).unwrap_or(0).into());
                }
                if let Some(Node::List { values, .. }) = self.engine.state.store.node_mut(object(args, 1)?) {
                    *values = numbers.into_iter().map(Value::Int).collect();
                }
                true.into()
            }
            InstanceOfNpc => {
                let npc = unit_id(int(0)?);
                let here = self.npcs.get(&npc).map(|s| s.npc.instance);
                Value::Int(here.or_else(|| self.game.npc(npc).map(|n| n.instance)).unwrap_or(0).into())
            }
            TellCastle => {
                let change = [int(0)?, int(1)?, int(2)?];
                let exits = self.exits.as_ref();
                exits.is_none_or(|e| e.castles.set(change[0], change[1], change[2])).into()
            }
            Battle => {
                let what = program.string(self, args[0])?;
                let numbers = [int(1)?, int(2)?, int(3)?, int(4)?];
                let text = program.string(self, args[5])?;
                Value::Int(self.battle(&what, numbers, &text))
            }
            BattleLook => {
                if self.look_at_battles() {
                    // The others would only hear of it with their next rule.
                    let (rule, numbers, text) = ("host_bg_wake".to_owned(), [0; 4], String::new());
                    self.effects.push(Effect::Everywhere { rule, numbers, text });
                }
                Value::Null
            }
            ListensNpc => {
                let event = format!("{}::OnWhisperGlobal", String::from_utf8_lossy(&self.text(args[0])));
                self.game.npc_event(&event).is_some().into()
            }
            ShowEmblem => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                self.note_emblem(id, unit);
                return program.call(self, names::name(function), args);
            }
            // `decode_zip(to, &size, from, length)`: `size` is what fits, and
            // then what there was.
            Unzip => {
                use std::io::Read;
                const MOST: i64 = 1 << 16;
                let packed = program.bytes(self, args[2], int(3)?.clamp(0, MOST) as usize)?;
                let room = program.load(self, args[1])?.int()?.clamp(0, MOST) as u64;
                let mut out = Vec::new();
                let read = flate2::read::ZlibDecoder::new(&packed[..]).take(room + 1).read_to_end(&mut out);
                if read.is_err() || out.len() as u64 > room {
                    return Ok(Value::Int(-1));
                }
                let to = args[0].obj()?;
                program.write_buffer(self, to, 0, &out)?;
                // Stored behind the pointer after the call.
                args[1] = Value::Int(out.len() as i64);
                Value::Int(0)
            }
            CloseGuildStorage => {
                let unit = object(args, 0)?;
                let status = self.part(unit, "status").ok_or_else(|| Error::new("not a player"))?;
                let [guild, account] = ["guild_id", "account_id"].map(|n| Value::Int(self.int(status, n)));
                let using = self.part(unit, "state").map_or(0, |s| self.int(s, "storage_flag"));
                let result = program.call(self, names::name(function), args);
                const GUILD: i64 = 2;
                if using == GUILD {
                    program.call(self, "host_storage_closed", &mut [guild, account])?;
                }
                return result;
            }
            IsConnected if int(0)? == i64::from(HUB) => true.into(),
            IsConnected => self.reaches(unit_id(int(0)?)).into(),
            Disconnect => {
                if let Some(player) = self.players.get(&unit_id(int(0)?)) {
                    player.link.outbox.disconnect();
                }
                Value::Null
            }
            UpdateStatus => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                if self.players.contains_key(&id) {
                    let kind = int(1)?;
                    let simple = ["SP_HP", "SP_SP", "SP_ZENY", "SP_BASEEXP", "SP_JOBEXP"];
                    if !simple.iter().any(|n| program.constant(n) == Some(kind)) && !self.engine.outdated.contains(&id)
                    {
                        self.engine.outdated.push(id);
                    }
                    if program.constant("SP_AP") == Some(kind) || program.constant("SP_MAXAP") == Some(kind) {
                        return program.call(self, "clif_updatestatus", args);
                    }
                }
                Value::Null
            }
            SkillTree => return self.skill_tree(program, args),
            // Asked for two hundred times whenever a player changes.
            StatusEntry => {
                let kind = int(1)?;
                let data = program.name("data").ok_or_else(|| Error::new("no effects"))?;
                let all = program.get(self, args[0], data)?;
                match self.engine.state.store.node(all.obj()?) {
                    Some(Node::Map(entries)) => match entries.find(kind).map(|at| entries.entries[at].1) {
                        None => Value::Null,
                        Some(Value::Null) => program.at_index(self, all, Value::Int(kind))?,
                        Some(entry) => entry,
                    },
                    _ => Value::Null,
                }
            }
            Spawned => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                if self.is_native(id) {
                    self.pull(id);
                    self.reread_monster(id);
                    self.show_spawn(id);
                    return Ok(Value::Int(0));
                }
                return program.call(self, "clif_spawn", args);
            }
            Message => {
                let number = int(args.len() - 1)?;
                let text = self.engine.rules.as_ref().and_then(|r| r.texts.messages.get(&number).cloned());
                program.new_text(self, text.unwrap_or_else(|| "??".into()))
            }

            // The life of units.
            MonsterDied => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                let killer = args[1].obj().ok().map_or(0, |by| self.id_of(by));
                self.pull(id);
                let result = program.call(self, "mob_dead", args)?;
                self.monster_died(id, killer);
                return Ok(result);
            }
            PlayerDied => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                let killer = args[1].obj().ok().map_or(0, |by| self.id_of(by));
                let result = program.call(self, "pc_dead", args)?;
                if result.truth() {
                    self.settle(id, |map| map.player_died(id, killer));
                }
                return Ok(result);
            }
            DropRate => {
                let rate = program.call(self, "mob_getdroprate", args)?.int()?;
                if !self.plugins.has(rusthena_plugins::Hook::BeforeDrop) {
                    return Ok(Value::Int(rate));
                }
                // The rules do not say here which item it is about.
                let who = args[0].obj().ok().map_or(0, |unit| self.id_of(unit));
                Value::Int(self.adjust(rusthena_plugins::Hook::BeforeDrop, &[who, 0, 0], rate as u32).into())
            }
            ChangeMap => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                let wanted = int(1)?;
                let name = u16::try_from(wanted).ok().and_then(|n| self.game.map_name(n));
                let Some(name) = name.filter(|n| self.game.has_map(n)) else {
                    return Ok(Value::Int(program.constant("SETPOS_MAPINDEX").unwrap_or(1)));
                };
                Value::Int(self.warp(id, name, cell(int(2)?, int(3)?)))
            }
            GainItem | LoseItem | WearItem | TakeOffItem | ShowWorn => {
                let result = program.call(self, names::name(function), args);
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                self.engine.touched_items.push(id);
                return result;
            }
            DropOnFloor => {
                let Some(stack) = args[0].obj().ok().and_then(|item| self.read_item(item)) else {
                    return Ok(Value::Int(0));
                };
                let amount = int(1)?.clamp(0, u16::MAX.into()) as u16;
                let pos = cell(int(3)?, int(4)?);
                let mut owners = Vec::new();
                for at in 5..8 {
                    let wanted = unit_id(int(at)?);
                    owners.extend(self.players.values().find(|p| p.saved.character.id == wanted).map(Player::id));
                }
                let stack = crate::pc::Stack { amount, worn: 0, ..stack };
                let now = self.clock;
                Value::Int(self.drop_item(Floor { stack, pos, owners }, now).into())
            }
            ClearFloor => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                self.remove_item(id);
                Value::Null
            }
            PickUp => {
                let (player, item) = (object(args, 0)?, object(args, 1)?);
                let (player, item) = (self.id_of(player), self.id_of(item));
                let now = self.clock;
                let there = self.items.contains_key(&item);
                self.settle(player, |map| map.pick_up(player, item, now));
                (there && !self.items.contains_key(&item)).into()
            }
            RunScript => {
                let script = int(0)?;
                if self.engine.item_script == Some((script, None)) {
                    let strength = program.global(self, "potion_flag")?.int()?;
                    self.engine.item_script = Some((script, Some(strength)));
                    return Ok(Value::Null);
                }
                let id = unit_id(int(2)?);
                // Scripts ask the player for levels and the like.
                self.pull(id);
                self.run_rule_script(script, id);
                Value::Null
            }
            NpcEvent => {
                let name = self.text(args[1]);
                let id = args[0].obj().ok().map(|unit| self.id_of(unit));
                self.run_event_named(id, &String::from_utf8_lossy(&name));
                Value::Int(0)
            }
            PlayerEvent => {
                let unit = object(args, 0)?;
                let id = self.id_of(unit);
                let kind = int(1)?;
                for (constant, label) in [
                    ("NPCE_LOGIN", "OnPCLoginEvent"),
                    ("NPCE_LOGOUT", "OnPCLogoutEvent"),
                    ("NPCE_BASELVUP", "OnPCBaseLvUpEvent"),
                    ("NPCE_JOBLVUP", "OnPCJobLvUpEvent"),
                    ("NPCE_KILLPC", "OnPCKillEvent"),
                    ("NPCE_KILLNPC", "OnNPCKillEvent"),
                ] {
                    if program.constant(constant) == Some(kind) {
                        self.player_events(id, label);
                    }
                }
                Value::Int(0)
            }

            Strike => {
                use rusthena_plugins::Hook::BeforeDamage;
                let result = program.call(self, "battle_calc_attack", args)?;
                if self.plugins.has(BeforeDamage)
                    && let (Ok(result), Ok(from), Ok(to)) = (result.obj(), object(args, 1), object(args, 2))
                {
                    let (from, to, damage) = (self.id_of(from), self.id_of(to), self.int(result, "damage"));
                    if damage > 0 {
                        let damage = self.adjust(BeforeDamage, &[from, to], damage.min(u32::MAX.into()) as u32);
                        self.set(result, "damage", Value::Int(damage.into()));
                    }
                }
                return Ok(result);
            }
            CountHunt => {
                let (player, monster) = (object(args, 0)?, object(args, 1)?);
                let (player, pos) = (self.id_of(player), self.place_of(monster));
                let mob = self.int(monster, "mob_id");
                let mob = u32::try_from(mob).ok().and_then(|mob| self.game.data.mobs.get(mob)).cloned();
                if let Some(mob) = mob {
                    self.count_hunt(&[(player, 1)], &mob, pos, self.clock);
                }
                Value::Null
            }

            // Known from loading; the same here.
            MapOfIndex => args[0],
            MapIndex => {
                let name = self.text(args[0]);
                let name = String::from_utf8_lossy(&name);
                Value::Int(self.game.map_number(&name).unwrap_or(0).into())
            }
            ShowError | ShowWarning | ShowFatal => {
                let text = program.format(self, args)?;
                // Numbers would make each of them another problem.
                let mut same = String::new();
                for char in text.trim().chars() {
                    match char {
                        '0'..='9' if same.ends_with('#') => {}
                        '0'..='9' => same.push('#'),
                        char => same.push(char),
                    }
                }
                if self.game.note_problem(&format!("rules say: {same}")) {
                    tracing::warn!("rules say: {}", text.trim());
                }
                Value::Null
            }
            ShowInfo | ShowStatus | ShowDebug => Value::Null,
            _ => return Err(Error::new("only for reading tables")),
        })
    }
}
