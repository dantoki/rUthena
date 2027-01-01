//! One running map: who is on it, movement, visibility and portals. Fighting,
//! items, monsters and scripts are in modules of their own.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rusthena_cpp::Value;
use rusthena_plugins::Hook;
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::play::{self, FloorItemView};
use rusthena_protocol::server::{self, Look, Vanish, param};
use rusthena_protocol::{Bytes, Pos};
use rusthena_script::Vars;
use tracing::info;

use crate::Outbox;
use crate::battle::Fighter;
use crate::cells::Cells;
use crate::dungeon::{Dungeon, End};
use crate::fight::Impact;
use crate::game::Game;
use crate::ids::{IdMap, IdSet};
use crate::metrics::Times;
use crate::mob::{Monster, THINK_MS, Wave};
use crate::npc::{Kind, Npc, Setup, Spawn};
use crate::path::{Dir, PathFinder};
use crate::pc::{ADMIN, Player, Saved, Stack, Walk};
use crate::plugins::Instances;
use crate::rules::command::{BY_PLAYER, Master, Visit};
use crate::rules::{Engine, Group};
use crate::talk::{Event, Running, Standing, Wait};
use crate::waiting::{Address, Reply};
use crate::worker::LeaveReason;

/// Players see this many cells in each direction.
pub const SIGHT: u16 = 14;
const MAX_CHAT: usize = 255;
/// Chat lines a player may send at once, regaining one per interval.
pub(crate) const CHAT_BURST: u32 = 6;
const CHAT_REFILL_MS: u64 = 500;
/// Ids of items on the floor; monsters and players use others.
const FLOOR_IDS: std::ops::Range<u32> = 2..1_999_999;

/// Something that has to happen outside this map.
#[derive(Debug)]
pub enum Effect {
    Leave {
        account_id: u32,
        reason: LeaveReason,
    },
    Warp {
        account_id: u32,
        map: String,
        pos: Pos,
    },
    /// For the worker that runs `map`.
    Order {
        map: String,
        order: Order,
    },
    /// To every player on the server.
    Everyone(Bytes),
    /// Runs this label on every NPC that has it.
    EventAll(String),
    /// To the members of a party or guild on other maps.
    Group {
        kind: Group,
        group: u32,
        /// The map that has told its own players already.
        from: String,
        packet: Bytes,
    },
    /// Runs a rule on every map, this one included.
    Everywhere {
        rule: String,
        numbers: [i64; 4],
        text: String,
    },
    /// Makes the maps of a new instance, on the worker that runs this.
    OpenInstance(u32),
    EndInstance(u32, End),
    /// Sends a script command to the map it is about.
    Errand(Box<crate::errand::Errand>),
    /// Sends an `@command` to the map of the one it is about.
    Visit(Visit),
    /// A script on this map asks the database.
    Ask(Address, String),
    /// Something on this map has an answer for a script on another one.
    Answer(Address, Reply),
    /// Scripts changed items or monsters.
    ChangeTables,
    /// Runs an `@command` on all maps and adds up the answers.
    Gather(Master, Vec<u8>),
    /// Loads plugins again and tells this client how it went.
    ReloadPlugins(Outbox),
    /// Reads files again, for a command and what follows it.
    Reload {
        answer: Outbox,
        command: String,
        about: String,
    },
}

/// What scripts can do to a map, possibly one on another worker.
#[derive(Debug, Clone)]
pub enum Order {
    Event {
        npc: u32,
        label: u32,
    },
    Npc {
        id: u32,
        change: NpcChange,
    },
    Monsters(Wave),
    /// `None` kills all.
    KillMonsters {
        event: Option<Arc<str>>,
    },
    Show(Bytes),
    /// To those between two corners.
    ShowIn((Pos, Pos), Bytes),
    /// Moves everyone inside the corners away.
    WarpAll {
        area: Option<(Pos, Pos)>,
        map: String,
        pos: Pos,
    },
    Flag {
        name: String,
        value: Option<String>,
    },
    DropItem {
        item: Stack,
        pos: Pos,
    },
    /// NPCs and monsters that came while the server runs. Whether their
    /// `OnInit` has to run.
    Add(Box<Setup>, bool),
    RemoveNpc(u32),
    /// Wakes the scripts of an NPC that sleep.
    Wake(u32),
    /// Lets players of this map run a script as well.
    Join(Box<crate::waiting::Joining>),
    /// Takes away the monsters of a script file.
    RemoveSpawns(Arc<str>),
    /// A monster comes from another map.
    Arrive(Box<crate::rules::travel::Traveller>),
    /// One of this map died on another.
    Respawn {
        spawn: usize,
        mob: u32,
    },
}

#[derive(Debug, Clone)]
pub enum NpcChange {
    Enable(bool),
    Hide(bool),
    Cloak(bool),
    Look {
        name: Option<String>,
        sprite: Option<u16>,
    },
    Move(Pos, Option<u8>),
    StartTimer {
        from: Option<u64>,
    },
    StopTimer,
    /// Events of its timer are about this player from now on.
    AttachTimer(Option<u32>),
    SetTimer(u64),
    /// Shows the emblem of this guild, or none for 0.
    Flag(u32),
}

/// An item on the floor before it has a place.
pub(crate) struct Floor {
    pub stack: Stack,
    pub pos: Pos,
    /// Who may pick it up first, best first.
    pub owners: Vec<u32>,
}

pub(crate) struct FloorItem {
    pub id: u32,
    pub stack: Stack,
    pub pos: Pos,
    pub sub: (u8, u8),
    pub kind: u8,
    pub owners: Vec<u32>,
    pub dropped: u64,
}

impl FloorItem {
    fn view(&self) -> FloorItemView {
        FloorItemView {
            id: self.id,
            item: self.stack.item,
            kind: self.kind,
            identified: self.stack.identified,
            pos: self.pos,
            sub: self.sub,
            amount: self.stack.amount,
        }
    }
}

pub struct Map {
    pub name: String,
    pub(crate) game: Arc<Game>,
    /// The instance it belongs to.
    pub(crate) dungeon: Option<Arc<Dungeon>>,
    pub(crate) plugins: Arc<Instances>,
    pub(crate) engine: Engine,
    /// The time of the request or tick that is being handled.
    pub(crate) clock: u64,
    pub(crate) cells: Arc<Cells>,
    pub(crate) players: IdMap<Player>,
    pub(crate) player_grid: crate::grid::Grid<Outbox>,
    pub(crate) monsters: IdMap<Monster>,
    pub(crate) monster_grid: crate::grid::Grid,
    pub(crate) npcs: IdMap<Standing>,
    pub(crate) npc_grid: crate::grid::Grid,
    /// NPCs and portals that react to being stepped on.
    pub(crate) touchable: Vec<u32>,
    pub(crate) items: IdMap<FloorItem>,
    pub(crate) item_grid: crate::grid::Grid,
    item_ages: VecDeque<(u64, u32)>,
    next_item: u32,

    pub(crate) spawns: Vec<Spawn>,
    /// Time and spawn line of monsters that are due.
    pub(crate) respawns: BinaryHeap<Reverse<(u64, usize)>>,
    /// Time and id of monsters that reach their next cell.
    pub(crate) steps: BinaryHeap<Reverse<(u64, u32)>>,
    pub(crate) fighters: HashMap<(u32, u16), Arc<Fighter>>,
    next_think: u64,
    /// Hits on their way, by time.
    pub(crate) impacts: BTreeMap<(u64, u64), Impact>,
    pub(crate) impact_count: u64,

    pub(crate) flags: HashMap<String, String>,
    pub(crate) instance_vars: Vars,
    /// Scripts without a player that wait for a time.
    pub(crate) sleeping: Vec<(u64, Running)>,
    /// Players who are to run a script that others run already.
    pub(crate) joining: Vec<(u32, Running)>,
    /// NPCs that are there for one player.
    pub(crate) guides: Vec<crate::copies::Guide>,
    pub(crate) events: VecDeque<Event>,
    /// NPCs whose timer runs.
    pub(crate) timers: IdSet,
    pub effects: Vec<Effect>,
    pub(crate) ticks: Arc<Times>,
    /// The player on another map that a script command was about.
    pub(crate) elsewhere: Option<u32>,
    /// The player leaves, so scripts cannot wait for anything.
    pub(crate) hurried: bool,
    /// How many events run inside each other.
    pub(crate) nested: u8,
    pub(crate) exits: Option<Arc<crate::worker::Exits>>,
    /// Which side is tried first when someone has to make room.
    east_first: bool,
}

pub(crate) fn distance(a: Pos, b: Pos) -> u16 {
    a.x.abs_diff(b.x).max(a.y.abs_diff(b.y))
}

pub(crate) fn sees(a: Pos, b: Pos) -> bool {
    distance(a, b) <= SIGHT
}

pub(crate) fn step_time(speed: u16, dir: Dir) -> u64 {
    let speed = u64::from(speed);
    if dir.is_diagonal() { speed * 14 / 10 } else { speed }
}

impl Map {
    pub fn new(name: String, cells: Arc<Cells>, game: Arc<Game>, setup: Setup) -> Self {
        let Setup { npcs, spawns, flags } = setup;
        // Everything is due at once; it appears when the first player comes.
        let due = spawns.iter().enumerate().flat_map(|(index, s)| (0..s.count).map(move |_| Reverse((0, index))));
        let mut map = Self {
            ticks: game.maps.get(&name).map(|info| info.ticks.clone()).unwrap_or_default(),
            dungeon: game.dungeons.of_map(&name),
            name,
            game,
            plugins: Arc::default(),
            engine: Engine::default(),
            clock: 0,
            cells,
            players: HashMap::default(),
            player_grid: Default::default(),
            monsters: HashMap::default(),
            monster_grid: Default::default(),
            npcs: HashMap::default(),
            npc_grid: Default::default(),
            touchable: Vec::new(),
            items: HashMap::default(),
            item_grid: Default::default(),
            item_ages: VecDeque::new(),
            next_item: FLOOR_IDS.start,
            respawns: due.collect(),
            spawns,
            steps: BinaryHeap::new(),
            fighters: HashMap::default(),
            next_think: 0,
            impacts: BTreeMap::new(),
            impact_count: 0,
            flags,
            instance_vars: Vars::default(),
            sleeping: Vec::new(),
            joining: Vec::new(),
            guides: Vec::new(),
            events: VecDeque::new(),
            timers: HashSet::default(),
            effects: Vec::new(),
            elsewhere: None,
            hurried: false,
            nested: 0,
            exits: None,
            east_first: false,
        };
        npcs.into_iter().for_each(|npc| map.place_npc(npc));
        if let Some(rules) = map.game.rules.clone() {
            map.start_rules(rules);
        }
        map
    }

    pub(crate) fn place_npc(&mut self, npc: Arc<Npc>) {
        self.npc_grid.add(npc.id, npc.pos);
        if npc.touch.is_some() {
            self.touchable.push(npc.id);
        }
        self.npcs.insert(npc.id, Standing::new(npc));
    }

    /// Whether anything can happen here without a request.
    pub fn is_active(&self) -> bool {
        let waits =
            !(self.sleeping.is_empty() && self.joining.is_empty() && self.events.is_empty() && self.timers.is_empty());
        waits || !self.players.is_empty() || !self.guides.is_empty()
    }

    pub fn player(&self, id: u32) -> Option<&Player> {
        self.players.get(&id)
    }

    pub fn players(&self) -> impl Iterator<Item = &Player> {
        self.players.values()
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        self.flags.contains_key(flag)
    }

    /// Adds a player whose client still has to load the map.
    pub fn enter(&mut self, mut player: Player, now: u64) {
        let wanted = player.saved.pos;
        // Scripts use 0,0 for "anywhere".
        let anywhere = if wanted == Pos::default() { self.random_cell(Default::default()) } else { None };
        player.saved.pos = anywhere.or_else(|| self.cells.nearest_walkable(wanted)).unwrap_or(wanted);
        player.ruled = self.has_rules();
        player.stale = player.ruled;
        player.walk = None;
        player.resume = None;
        player.attack = None;
        player.pickup = None;
        player.loaded = false;
        player.sitting = false;
        player.touching = None;
        player.shop = None;
        player.cloaks.clear();
        player.asleep.iter_mut().for_each(|running| running.dialogue = false);
        // The client closes its windows when the map changes.
        if let Some(running) = &mut player.script {
            running.dialogue = false;
            if matches!(running.wait, Wait::Close) {
                player.script = None;
            }
        }
        player.saved.character.map.clone_from(&self.name);
        player.moved = std::mem::replace(&mut player.loading, true);
        if !player.greeted && !player.moved {
            player.recalculate(&self.game.data);
            let pos = player.pos();
            player.send(server::map_account(player.id()));
            player.send(server::inventory_expansion((player.places - crate::pc::SLOTS) as u16));
            player.send(server::map_accepted(now as u32, pos, player.dir as u8));
            if !player.ruled {
                player.send(server::friends_empty());
            }
        }
        if !player.moved {
            player.send(self.way_here(player.pos()));
        }
        let id = player.id();
        self.players.insert(id, player);
        self.note_talk(id);
        self.count_players();
    }

    pub fn leave(&mut self, id: u32, how: Vanish) -> Option<Player> {
        // Even if the rules crash, the player leaves with what is known.
        let left = crate::reload::guarded("leaving", &self.name.clone(), || {
            self.leave_rules(id, how == Vanish::LoggedOut);
        });
        if left.is_none() {
            self.recover();
            self.engine.units.remove(&id);
            self.engine.marked.remove(&id);
            self.engine.saves.retain(|saved| *saved != id);
            self.drop_timers(id);
        }
        if let Some(exits) = &self.exits {
            exits.vendors.set(id, None);
        }
        let mut player = self.players.remove(&id)?;
        if player.loaded {
            self.player_grid.remove(id, player.pos());
            self.show(player.pos(), id, &server::vanish(id, how));
        }
        player.walk = None;
        player.loaded = false;
        if how == Vanish::LoggedOut {
            if let Some(exits) = &self.exits {
                exits.battlegrounds.forget(id);
            }
            self.dismiss_guides_of(player.saved.character.id);
            self.choose_return(&mut player.saved);
            if let Some((map, pos)) = player.returns.take() {
                (player.saved.character.map, player.saved.pos) = (map, pos);
            }
        }
        self.count_players();
        Some(player)
    }

    /// Tells a client to load this map.
    fn way_here(&self, pos: Pos) -> Bytes {
        // Clients only know the map that an instance copies.
        let source = self.dungeon.as_ref().and_then(|d| d.place(&self.name)).map(|p| p.source.as_str());
        server::change_map(source.unwrap_or(&self.name), pos)
    }

    /// On some maps, players who log out do not come back to the same place.
    fn choose_return(&self, saved: &mut Saved) {
        let away = match self.flags.get("nosave") {
            Some(place) => {
                let mut words = place.split(',').map(str::trim);
                let map = words.next().filter(|m| self.game.maps.contains_key(*m));
                let mut number = || words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                Some(map.map(|map| (map.to_owned(), Pos::new(number(), number()))))
            }
            None if self.dungeon.is_some() && !self.engine.returns => Some(None),
            None => None,
        };
        if let Some(place) = away {
            let (map, pos) = place.unwrap_or_else(|| (saved.home_map.clone(), saved.home));
            (saved.character.map, saved.pos) = (map, pos);
        }
    }

    fn count_players(&self) {
        let count = self.players.len() as u32;
        self.game.map_info(&self.name, |info| info.players.store(count, Ordering::Relaxed));
    }

    pub fn request(&mut self, id: u32, request: MapRequest, now: u64, paths: &mut PathFinder) {
        self.clock = now;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        match request {
            MapRequest::Tick => return player.send(server::tick(now as u32)),
            MapRequest::Quit => {
                return self.effects.push(Effect::Leave { account_id: id, reason: LeaveReason::Quit });
            }
            MapRequest::CharacterSelect => {
                return self.effects.push(Effect::Leave { account_id: id, reason: LeaveReason::CharacterSelect });
            }
            MapRequest::Loaded if !player.loaded => return self.loaded(id, now),
            // Everything below acts on the map, so the map must be loaded.
            _ if !player.loaded => return,
            _ => {}
        }
        // Requests that work in any state.
        match request {
            MapRequest::Chat(text) => return self.chat(id, &text, now),
            MapRequest::Name { id: other } => return self.tell_name(id, other),
            MapRequest::Respawn => return self.revive_at_home(id),
            MapRequest::NpcNext { .. }
            | MapRequest::NpcClose { .. }
            | MapRequest::NpcMenu { .. }
            | MapRequest::NpcNumber { .. }
            | MapRequest::NpcText { .. }
            | MapRequest::ProgressDone => return self.answer(id, request, now),
            MapRequest::Other(packet) => {
                return self.rule_request(id, &packet, now);
            }
            _ => {}
        }
        if matches!(request, MapRequest::Walk(_)) {
            self.cancel_progress(id);
        }
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        // The rest needs a living player who is not in a conversation.
        if player.is_dead() || player.script.is_some() {
            return;
        }
        if player.blocked != 0 && !matches!(request, MapRequest::Turn { .. } | MapRequest::Emotion(_)) {
            return;
        }
        let pos = player.pos();
        let ruled = self.has_rules();
        match request {
            MapRequest::Walk(to) => self.walk_request(id, to, now, paths),
            MapRequest::Turn { head, body } => self.turn(id, head, body),
            MapRequest::Attack { target, repeat } if ruled => {
                self.sit_by_rules(id, if repeat { 7 } else { 0 }, target);
            }
            MapRequest::Sit(down) if ruled => self.sit_by_rules(id, if down { 2 } else { 3 }, 0),
            MapRequest::Attack { target, repeat } => self.attack_request(id, target, repeat, now),
            MapRequest::Sit(down) => self.sit(id, down, now),
            MapRequest::PickUp { .. } | MapRequest::Drop { .. } | MapRequest::Npc { .. }
                if ruled && !self.may(id, &request) => {}
            MapRequest::ShopOpen { .. } | MapRequest::ShopBuy(_) | MapRequest::ShopSell(_) if ruled => {
                self.shop_by_rules(id, request);
            }
            MapRequest::PickUp { id: item } => self.pick_up(id, item, now),
            MapRequest::Drop { slot, amount } => self.throw(id, slot, amount, now),
            MapRequest::UseItem { slot } if ruled => self.use_by_rules(id, slot),
            MapRequest::UseItem { slot } => self.use_item(id, slot, now),
            MapRequest::Equip { slot, location } if ruled => {
                self.equip_by_rules(id, slot, location);
            }
            MapRequest::Unequip { slot } if ruled => self.unequip_by_rules(id, slot),
            MapRequest::Equip { slot, location } => self.equip(id, slot, location),
            MapRequest::Unequip { slot } => self.unequip(id, slot),
            MapRequest::RaiseStat { stat, by } => self.raise_stat(id, stat, by),
            MapRequest::Emotion(kind) if ruled => {
                const EMOTION: u16 = 0x00bf;
                let [low, high] = EMOTION.to_le_bytes();
                self.rule_request(id, &[low, high, kind], now);
            }
            MapRequest::Emotion(kind) => {
                self.show(pos, 0, &play::emotion(id, kind));
            }
            MapRequest::Npc { id: npc } => self.click(id, npc, now),
            MapRequest::ShopOpen { id: npc, sell } => self.shop_open(id, npc, sell),
            MapRequest::ShopBuy(list) => self.shop_buy(id, &list),
            MapRequest::ShopSell(list) => self.shop_sell(id, &list),
            _ => {}
        }
    }

    fn loaded(&mut self, id: u32, now: u64) {
        let game = self.game.clone();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if std::mem::take(&mut player.moved) {
            let way = self.way_here(self.players[&id].pos());
            return self.players[&id].send(way);
        }
        player.loaded = true;
        player.loading = false;
        self.put_player(id);
        self.recalculate_stale();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        greet(player, &game);
        let first = !std::mem::replace(&mut player.greeted, true);
        let pos = player.pos();
        self.player_grid.add_with(id, pos, player.link.outbox.clone());

        let Some(player) = self.players.get(&id) else {
            return;
        };
        let spawn = Look::Spawn { pos, dir: player.dir as u8 };
        self.show(pos, id, &server::player(&player.saved.character, player.head, false, spawn));
        let others: Vec<&Player> = self.near(pos).filter(|p| p.id() != id).collect();
        others.iter().for_each(|p| player.send(p.look(now)));
        let met: Vec<u32> = others.iter().map(|p| p.id()).filter(|_| !self.engine.marked.is_empty()).collect();
        self.show_marks(id, &met);
        self.respawn(now);
        self.show_surroundings(id, None, pos, now);
        self.show_things(id, None, pos);
        self.arrived(id, first);
        // Whoever dies on the way has to choose where to go from here.
        if let Some(player) = self.players.get(&id).filter(|p| p.is_dead()) {
            player.send(server::vanish(id, Vanish::Died));
        }
        let renewed = self.players.get_mut(&id).is_some_and(|p| std::mem::take(&mut p.reopens));
        if first || renewed {
            self.reopen_shop(id, renewed);
        }
        if first {
            self.player_events(id, "OnPCLoginEvent");
            self.after(Hook::AfterLogin, &[id], "");
        }
        self.after(Hook::AfterMapChange, &[id], &self.name.clone());
        if self.has_flag("loadevent") {
            self.player_events(id, "OnPCLoadMapEvent");
        }
        self.touch(id);
        self.follow_on(id);
    }

    // Movement

    fn walk_request(&mut self, id: u32, to: Pos, now: u64, paths: &mut PathFinder) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.attack = None;
        player.pickup = None;
        if player.sitting || self.walk_by_rules(id, to) {
            return;
        }
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if now < player.move_ready {
            // Still in an attack or hit; go as soon as possible.
            player.resume = Some(to);
            return;
        }
        self.walk(id, to, now, paths);
    }

    pub(crate) fn walk(&mut self, id: u32, to: Pos, now: u64, paths: &mut PathFinder) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let pos = player.pos();
        // The client expects no answer to a step west onto an occupied cell.
        let one_west = pos.y == to.y && pos.x.checked_sub(1) == Some(to.x);
        if one_west && self.standing(to) > 0 {
            return;
        }
        let Some(path) = paths.walk(&self.cells, pos, to) else {
            return;
        };
        if let Some(walk) = self.players.get_mut(&id).and_then(|p| p.walk.as_mut()) {
            walk.redirect = Some(to);
            return;
        }
        self.start_walk(id, path, to, now);
    }

    pub(crate) fn start_walk(&mut self, id: u32, path: Vec<Dir>, to: Pos, now: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.head = 0;
        player.send(server::walk_accepted(now as u32, player.pos(), to));
        let Some(first) = path.first() else {
            player.walk = None;
            return;
        };
        let due = now + step_time(player.saved.character.speed, *first);
        player.walk = Some(Walk { path, done: 0, due, to, redirect: None });
        let look = player.look(now);
        let pos = player.pos();
        self.show(pos, id, &look);
    }

    /// Ends a walk on the current cell and tells everyone.
    pub(crate) fn stop_walk(&mut self, id: u32) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.resume = None;
        if player.walk.take().is_some() {
            let pos = player.pos();
            self.show(pos, 0, &server::stopped(id, pos));
        }
    }

    pub fn tick(&mut self, now: u64, paths: &mut PathFinder) {
        self.clock = now;
        self.run_events(now);
        self.run_timers(now);
        if self.players.is_empty() {
            return;
        }
        self.recalculate_stale();
        self.run_rules(now);
        self.step_players(now, paths);
        self.step_monsters(now);
        self.land_impacts(now);
        self.act(now, paths);
        if now >= self.next_think {
            self.next_think = now + THINK_MS;
            self.respawn(now);
            self.think(now, paths);
            if !self.has_rules() {
                self.regenerate(now);
            }
            self.expire_items(now);
        }
    }

    fn step_players(&mut self, now: u64, paths: &mut PathFinder) {
        let moving =
            |p: &&Player| p.walk.as_ref().is_some_and(|w| w.due <= now) || (p.resume.is_some() && p.move_ready <= now);
        let walking: Vec<u32> = self.players.values().filter(moving).map(Player::id).collect();
        for id in walking {
            if let Some(player) = self.players.get_mut(&id).filter(|p| p.move_ready <= now)
                && let Some(to) = player.resume.take()
                && !player.is_dead()
                && player.script.is_none()
            {
                self.walk(id, to, now, paths);
            }
            // A late tick can cover more than one cell.
            while let Some(due) = self.players.get(&id).and_then(|p| p.walk.as_ref()).map(|w| w.due) {
                if due > now {
                    break;
                }
                self.step(id, due, paths);
            }
        }
    }

    fn step(&mut self, id: u32, now: u64, paths: &mut PathFinder) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let from = player.pos();
        let Some(walk) = player.walk.as_mut() else {
            return;
        };
        let dir = walk.path[walk.done];
        let to = dir.step(from);
        walk.done += 1;
        let redirect = walk.redirect.take();
        let next = walk.path.get(walk.done).copied();
        player.dir = dir;
        player.saved.pos = to;
        self.player_grid.shift(id, from, to);
        self.update_sight(id, from, to, now);
        self.show_things(id, Some(from), to);
        self.stepped(id, from);
        self.mind_devotion(id);
        if self.touch(id) {
            return;
        }
        if let Some(target) = redirect {
            if let Some(path) = paths.redirect(&self.cells, to, target) {
                self.start_walk(id, path, target, now);
            } else {
                // The last step made the new destination unreachable.
                self.stop_walk(id);
            }
            return;
        }
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let speed = player.saved.character.speed;
        if let (Some(next), Some(walk)) = (next, player.walk.as_mut()) {
            walk.due = now + step_time(speed, next);
            self.act_on_step(id);
            return;
        }
        player.walk = None;
        if self.standing(to) > 1
            && let Some(free) = self.free_neighbour(to)
            && let Some(path) = paths.walk(&self.cells, to, free)
        {
            // What the player wanted waits for this step too.
            self.start_walk(id, path, free, now);
            return;
        }
        self.act_on_step(id);
    }

    /// Shoves a player in a direction until something is in the way.
    pub(crate) fn shove(&mut self, id: u32, dir: u8, cells: u16, now: u64) {
        self.stop_walk(id);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let (from, dir) = (player.pos(), Dir::numbered(dir));
        let (dx, dy) = dir.offset();
        let mut to = from;
        for _ in 0..cells {
            if !self.cells.walkable(i32::from(to.x) + dx, i32::from(to.y) + dy) {
                break;
            }
            to = dir.step(to);
        }
        player.saved.pos = to;
        self.player_grid.shift(id, from, to);
        self.show(to, 0, &server::stopped(id, to));
        self.update_sight(id, from, to, now);
        self.show_things(id, Some(from), to);
        self.stepped(id, from);
        self.touch(id);
    }

    /// Sends a player to a map, unless the rules say no: the number is one of
    /// rAthena's `e_setpos`, 0 if all is well.
    pub(crate) fn warp(&mut self, id: u32, map: String, pos: Pos) -> i64 {
        if self.players.contains_key(&id)
            && let Some(number) = self.game.map_number(&map)
        {
            let refused = self.with_rules(|here| {
                let Some(unit) = here.unit(id) else { return 0 };
                let args = &mut [Value::Obj(unit), Value::Int(number.into())];
                here.rule("host_may_leave", args).int().unwrap_or(0)
            });
            if refused != 0 {
                return refused;
            }
        }
        self.effects.push(Effect::Warp { account_id: id, map, pos });
        0
    }

    /// Triggers portals and touch areas. Returns whether the walk ends here.
    pub(crate) fn touch(&mut self, id: u32) -> bool {
        let Some(player) = self.players.get(&id).filter(|p| !p.is_dead()) else {
            return false;
        };
        let pos = player.pos();
        let hit = self.touchable.iter().filter_map(|npc| self.npcs.get(npc)).find(|s| {
            let (dx, dy) = s.npc.touch.unwrap_or_default();
            s.pos.x.abs_diff(pos.x) <= dx && s.pos.y.abs_diff(pos.y) <= dy && s.visible_to(player)
        });
        let hit = hit.map(|s| s.npc.clone());
        let Some(npc) = hit else {
            if let Some(player) = self.players.get_mut(&id) {
                player.touching = None;
            }
            return false;
        };
        if let Kind::Portal { map, to } = &npc.kind {
            if player.script.is_some() {
                return false;
            }
            self.warp(id, map.clone(), *to);
            if let Some(player) = self.players.get_mut(&id) {
                player.walk = None;
            }
            return true;
        }
        let label = npc.label("OnTouch").or_else(|| npc.label("OnTouch_"));
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        // Somebody who is busy gets the event afterwards.
        if player.touching.replace(npc.id) == Some(npc.id) {
            return false;
        }
        let Some(label) = label else {
            return false;
        };
        self.stop_walk(id);
        self.player_event(id, Event { npc, label });
        true
    }

    /// How many players, NPCs and portals stand on a cell. People walking over
    /// it do not count.
    fn standing(&self, pos: Pos) -> usize {
        let players = self.player_grid.around(pos, 0).filter_map(|id| self.players.get(&id));
        let players = players.filter(|p| p.pos() == pos && p.walk.is_none());
        let npcs = self.npc_grid.around(pos, 0).filter_map(|id| self.npcs.get(&id));
        players.count() + npcs.filter(|s| s.pos == pos && s.npc.sprite.is_some()).count()
    }

    /// An empty cell next to `pos` for someone who stopped on an occupied one.
    /// Alternates between rAthena's two search orders, which it picks at random.
    fn free_neighbour(&mut self, pos: Pos) -> Option<Pos> {
        use Dir::*;
        const EAST: [Dir; 8] = [NorthEast, East, SouthEast, South, North, SouthWest, West, NorthWest];
        const WEST: [Dir; 8] = [SouthWest, West, NorthWest, North, South, NorthEast, East, SouthEast];
        self.east_first = !self.east_first;
        let order = if self.east_first { EAST } else { WEST };
        order
            .into_iter()
            .filter(|dir| {
                let (dx, dy) = dir.offset();
                self.cells.walkable(i32::from(pos.x) + dx, i32::from(pos.y) + dy)
            })
            .map(|dir| dir.step(pos))
            .find(|cell| self.standing(*cell) == 0)
    }

    // Visibility

    /// Tells both sides who came into view and who left it.
    pub(crate) fn update_sight(&mut self, id: u32, from: Pos, to: Pos, now: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let mut look = None;
        let mut met = Vec::new();
        for other in self.player_grid.near(to, SIGHT).filter(|p| p.id != id && !sees(p.pos, from)) {
            other.with.send(look.get_or_insert_with(|| player.look(now)));
            if let Some(other) = self.players.get(&other.id) {
                player.send(other.look(now));
            }
            if !self.engine.marked.is_empty() {
                met.push(other.id);
            }
        }
        for other in self.player_grid.near(from, SIGHT).filter(|p| p.id != id && !sees(p.pos, to)) {
            other.with.send(&server::vanish(id, Vanish::OutOfSight));
            player.send(server::vanish(other.id, Vanish::OutOfSight));
        }
        self.show_surroundings(id, Some(from), to, now);
        self.show_marks(id, &met);
    }

    /// NPCs, monsters and items that come into view of a player who was at
    /// `from`, or was not here before.
    pub(crate) fn show_surroundings(&self, id: u32, from: Option<Pos>, to: Pos, now: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let change = |pos: Pos| (from.is_some_and(|from| sees(pos, from)), sees(pos, to));
        let gone = |id: u32| player.send(server::vanish(id, Vanish::OutOfSight));
        // One search finds both sides when it reaches as far as the player moved.
        let reach = SIGHT + from.map_or(0, |from| distance(from, to));
        for npc in self.npc_grid.around(to, reach).filter_map(|id| self.npcs.get(&id)) {
            match change(npc.pos) {
                (false, true) if npc.visible_to(player) => npc.look(now).into_iter().for_each(|p| player.send(p)),
                (true, false) if npc.visible_to(player) => gone(npc.npc.id),
                _ => {}
            }
        }
        for monster in self.monster_grid.around(to, reach).filter_map(|id| self.monsters.get(&id)) {
            match change(monster.pos) {
                (false, true) => player.send(monster.look(now, false)),
                (true, false) => gone(monster.id),
                _ => {}
            }
        }
        for item in self.item_grid.around(to, reach).filter_map(|id| self.items.get(&id)) {
            match change(item.pos) {
                (false, true) => player.send(play::item_on_floor(&item.view())),
                (true, false) => player.send(play::item_gone(item.id)),
                _ => {}
            }
        }
    }

    /// Loaded players who can see `pos`.
    pub(crate) fn near(&self, pos: Pos) -> impl Iterator<Item = &Player> {
        self.player_grid.around(pos, SIGHT).filter_map(|id| self.players.get(&id))
    }

    /// Sends a packet to everyone who sees `pos`, except one player.
    pub(crate) fn show(&self, pos: Pos, except: u32, packet: &Bytes) {
        self.player_grid.near(pos, SIGHT).filter(|p| p.id != except).for_each(|p| p.with.send(packet));
    }

    /// Shows a player again after its looks changed.
    pub(crate) fn show_looks(&self, id: u32, part: u8, value: u32, second: u32) {
        if let Some(player) = self.players.get(&id).filter(|p| p.loaded) {
            self.show(player.pos(), 0, &play::look_changed(id, part, value, second));
        }
    }

    fn turn(&mut self, id: u32, head: u16, body: u8) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if body > 7 || head > 2 {
            return;
        }
        player.dir = Dir::numbered(body);
        player.head = head;
        let pos = player.pos();
        self.show(pos, id, &server::turned(id, head, body));
    }

    fn tell_name(&mut self, id: u32, other: u32) {
        let Some(me) = self.players.get(&id) else {
            return;
        };
        let player = self.players.get(&other).filter(|p| p.loaded).map(Player::pos);
        let known = player.or_else(|| self.engine.things.get(&other).and_then(|t| t.pos));
        if let Some(pos) = known.filter(|_| self.has_rules()) {
            // The rules know the guild and title of players, and pets and the like.
            if sees(pos, me.pos()) {
                self.unit_rule("host_name", id, &[Value::Int(other.into())]);
            }
        } else if let Some(p) = self.players.get(&other).filter(|p| p.loaded && sees(p.pos(), me.pos())) {
            me.send(server::player_name(other, &p.saved.character.name));
        } else if let Some(m) = self.monsters.get(&other).filter(|m| sees(m.pos, me.pos())) {
            me.send(play::unit_name(other, m.name.as_bytes()));
        } else if let Some(s) = self.npcs.get(&other).filter(|s| sees(s.pos, me.pos()) && s.visible_to(me)) {
            me.send(play::unit_name(other, s.shown_name().as_bytes()));
        }
    }

    fn chat(&mut self, id: u32, text: &[u8], now: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        // The client writes the speaker's name itself, so it has to be checked.
        let message = text.strip_prefix(&player.saved.character.name[..]).and_then(|rest| rest.strip_prefix(b" : "));
        let Some(message) = message else {
            info!("{} sent chat under another name", String::from_utf8_lossy(&player.saved.character.name));
            player.link.outbox.disconnect();
            return;
        };
        let refill = now.saturating_sub(player.chat_refilled) / CHAT_REFILL_MS;
        if refill > 0 {
            player.chat_tokens = CHAT_BURST.min(player.chat_tokens.saturating_add(refill as u32));
            player.chat_refilled = now;
        }
        if message.is_empty() || message.len() > MAX_CHAT || player.chat_tokens == 0 {
            return;
        }
        // A game master may be in a hurry.
        if player.saved.group < ADMIN {
            player.chat_tokens -= 1;
        }
        if message.starts_with(b"@") || message.starts_with(b"#") {
            let message = message.to_vec();
            self.clock = now;
            if self.command(id, &message, BY_PLAYER) {
                return;
            }
        }
        let mut text = text.to_vec();
        if self.plugins.has(Hook::BeforeChat) {
            let name = text.len() - message.len();
            let Some(message) = self.plugins_hear(id, &text[name..]).filter(|m| !m.is_empty()) else {
                return;
            };
            text.truncate(name);
            text.extend_from_slice(&message[..message.len().min(MAX_CHAT)]);
        }
        let Some(player) = self.players.get(&id) else {
            return;
        };
        player.send(server::chat_own(&text));
        self.show(player.pos(), id, &server::chat_from(id, &text));
        self.listen(id, &text, now);
    }

    // Items on the floor

    /// Returns the item's id on the floor.
    pub(crate) fn drop_item(&mut self, floor: Floor, now: u64) -> u32 {
        const SPREAD: [(i32, i32); 9] = [(0, 0), (1, 0), (0, -1), (-1, 0), (0, 1), (1, 1), (1, -1), (-1, -1), (-1, 1)];
        const ON_THE_FLOOR: usize = 5000;
        // Oldest items make room, so a flood of drops cannot fill the memory.
        if self.items.len() >= ON_THE_FLOOR
            && let Some((_, oldest)) = self.item_ages.pop_front()
        {
            self.remove_item(oldest);
        }
        let Floor { stack, pos, owners } = floor;
        let turn = self.next_item as usize;
        let around = (0..9).map(|i| SPREAD[(turn + i) % 9]);
        let free = around
            .map(|(dx, dy)| (i32::from(pos.x) + dx, i32::from(pos.y) + dy))
            .find(|(x, y)| self.cells.walkable(*x, *y));
        let pos = free.map_or(pos, |(x, y)| Pos::new(x as u16, y as u16));
        while self.items.contains_key(&self.next_item) {
            self.next_item += 1;
            if !FLOOR_IDS.contains(&self.next_item) {
                self.next_item = FLOOR_IDS.start;
            }
        }
        let id = self.next_item;
        self.next_item = if FLOOR_IDS.contains(&(id + 1)) { id + 1 } else { FLOOR_IDS.start };
        let place = |n: usize| (n % 4 * 3 + 3) as u8;
        let kind = self.game.data.items.get(stack.item).map_or(3, |i| i.kind as u8);
        let item = FloorItem { id, stack, pos, sub: (place(turn), place(turn / 4)), kind, owners, dropped: now };
        self.show(pos, 0, &play::item_dropped(&item.view()));
        self.item_grid.add(id, pos);
        self.item_ages.push_back((now, id));
        self.items.insert(id, item);
        id
    }

    pub(crate) fn remove_item(&mut self, id: u32) -> Option<FloorItem> {
        let item = self.items.remove(&id)?;
        self.item_grid.remove(id, item.pos);
        self.show(item.pos, 0, &play::item_gone(id));
        Some(item)
    }

    fn expire_items(&mut self, now: u64) {
        const LIFETIME_MS: u64 = 60_000;
        while let Some((dropped, id)) = self.item_ages.front().copied().filter(|(t, _)| t + LIFETIME_MS <= now) {
            self.item_ages.pop_front();
            // Ids are used again, so make sure it is the same item.
            if self.items.get(&id).is_some_and(|i| i.dropped == dropped) {
                self.remove_item(id);
            }
        }
    }

    // Orders from scripts

    pub fn order(&mut self, order: Order, now: u64) {
        self.clock = now;
        match order {
            Order::Event { npc, label } => {
                let here = self.npcs.get(&npc).map(|s| s.npc.clone());
                if let Some(npc) = here.or_else(|| self.game.npc(npc)) {
                    self.events.push_back(Event { npc, label });
                }
            }
            Order::Npc { id, change } => self.change_npc(id, change, now),
            Order::Wake(npc) => self.wake(npc),
            Order::Join(joining) => self.join(&joining),
            Order::Monsters(wave) => {
                self.add_wave(&wave, now);
            }
            Order::KillMonsters { event } => {
                let hit = |m: &&Monster| event.is_none() || m.event == event;
                let ids: Vec<u32> = self.monsters.values().filter(hit).map(|m| m.id).collect();
                for id in ids {
                    self.end_slaves(id);
                    self.remove_monster(id, Vanish::Died, now);
                }
            }
            Order::ShowIn((a, b), packet) => {
                let inside = |p: &&Player| (a.x..=b.x).contains(&p.pos().x) && (a.y..=b.y).contains(&p.pos().y);
                self.players.values().filter(|p| p.loaded).filter(inside).for_each(|p| p.send(packet.clone()));
            }
            Order::Show(packet) => self.players.values().for_each(|p| p.send(packet.clone())),
            Order::WarpAll { area, map, pos } => {
                let inside = |p: &&Player| {
                    let at = p.pos();
                    area.is_none_or(|(a, b)| (a.x..=b.x).contains(&at.x) && (a.y..=b.y).contains(&at.y))
                };
                let ids: Vec<u32> = self.players.values().filter(inside).map(Player::id).collect();
                for id in ids {
                    self.warp(id, map.clone(), pos);
                }
            }
            Order::Add(setup, starts) => {
                let npcs = setup.npcs.clone();
                self.add_setup(*setup, now, true);
                if starts {
                    let start = |npc: &Arc<Npc>| Some(Event { label: npc.label("OnInit")?, npc: npc.clone() });
                    self.events.extend(npcs.iter().filter_map(start));
                }
            }
            Order::RemoveNpc(id) => self.remove_npc(id),
            Order::Arrive(monster) => self.receive_monster(*monster, now),
            Order::Respawn { spawn, mob } => {
                // The scripts may have been read again meanwhile.
                if self.spawns.get(spawn).is_some_and(|s| s.mob.id == mob) {
                    self.respawn_later(spawn, now);
                }
            }
            Order::RemoveSpawns(file) => self.remove_spawns(&file, now),
            Order::DropItem { item: stack, pos } => {
                self.drop_item(Floor { stack, pos, owners: vec![] }, now);
            }
            Order::Flag { name, value: Some(value) } => {
                self.tell_flag(&name, Some(&value));
                self.game.flags.change(&self.name, &name, Some(&value));
                self.flags.insert(name, value);
            }
            Order::Flag { name, value: None } => {
                self.tell_flag(&name, None);
                self.game.flags.change(&self.name, &name, None);
                self.flags.remove(&name);
            }
        }
    }
}

/// Fills the client's windows after a map has loaded, in rAthena's order.
fn greet(player: &mut Player, game: &Game) {
    player.forget_sent();
    player.send_inventory(&game.data);
    player.send(server::param(param::WEIGHT, player.weight));
    player.send(server::param(param::MAX_WEIGHT, player.stats.max_weight));
    // The rules say these themselves.
    if !player.ruled {
        player.send(server::map_property_normal());
    }
    if !player.greeted {
        if !player.ruled {
            player.send(server::skills_empty());
            player.send(server::hotkeys_empty(0));
            player.send(server::hotkeys_empty(1));
        }
        player.send(server::status_window(&player.saved.character, &player.stats.derived));
        player.send_quests(&game.data);
    }
    player.sync(&game.data);
}
