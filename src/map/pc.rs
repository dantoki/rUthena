//! A player's saved and temporary state.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use rusthena_cpp::Json;
use rusthena_data::{GameData, Item, ItemType};
use rusthena_protocol::play::{self, ItemView};
use rusthena_protocol::server::{self, Character, Look, param};
use rusthena_protocol::{Bytes, Pos};
use rusthena_script::Vars;

use crate::clif::ClientLink;
use crate::path::Dir;
use crate::status::{self, Stats};
use crate::talk::{Event, Running};

pub const SLOTS: usize = 100;
/// With all expansions.
pub const MOST_SLOTS: usize = 200;
pub const MAX_STACK: u16 = 30_000;
pub const MAX_ZENY: u32 = 2_147_483_647;

/// One kind of item, or one piece of equipment, in an inventory slot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stack {
    pub item: u32,
    pub amount: u16,
    /// `EQP_*` bits of where it is worn; zero when it is not.
    pub worn: u32,
    pub identified: bool,
    pub damaged: bool,
    pub refine: u8,
    pub cards: [u32; 4],
    pub grade: u8,
    /// Random options: which, how much, and a parameter.
    pub options: [(i16, i16, u8); 5],
    /// To whom it is bound; zero for nobody.
    pub bound: u8,
    /// Unix time when a rented item goes away.
    pub expires: u32,
    pub unique: u64,
}

impl Stack {
    pub fn new(item: u32, amount: u16) -> Self {
        Self { item, amount, identified: true, ..Self::default() }
    }

    /// A number no other item has, to follow a copied item to where it came
    /// from. The database and the rules keep it with a sign.
    pub(crate) fn new_unique() -> u64 {
        rand::random_range(1..=i64::MAX as u64)
    }

    fn same_kind(&self, other: &Self) -> bool {
        (self.item, self.identified, self.cards, self.bound, self.expires, self.unique)
            == (other.item, other.identified, other.cards, other.bound, other.expires, other.unique)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Quest {
    pub id: u32,
    pub state: QuestState,
    /// Unix time; zero without a limit.
    pub ends: u32,
    pub counts: Vec<u16>,
}

/// Numbers are rAthena's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum QuestState {
    Inactive = 0,
    #[default]
    Active = 1,
    Complete = 2,
}

/// A learned skill; `flag` is rAthena's `SKILL_FLAG_*`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skill {
    pub id: u16,
    pub level: u8,
    pub flag: u8,
}

/// Everything that is written to the database.
#[derive(Debug, Clone, Default)]
pub struct Saved {
    pub character: Character,
    pub pos: Pos,
    /// Where the character returns to after dying.
    pub home_map: String,
    pub home: Pos,
    pub inventory: Vec<Option<Stack>>,
    pub cart: Vec<Option<Stack>>,
    /// Shared by all characters of the account.
    pub storage: Vec<Option<Stack>>,
    pub quests: Vec<Quest>,
    pub skills: Vec<Skill>,
    /// Status effects: which, milliseconds left (or -1), and four values.
    pub effects: Vec<[i64; 6]>,
    /// Skills that cannot be used yet, and for how many milliseconds.
    pub cooldowns: Vec<(u16, u64)>,
    /// What only the rules know of a character, such as hotkeys and friends.
    pub status: Json,
    /// What they know while it is online, like settings and spirit spheres.
    /// Not written to the database.
    pub session: Json,
    pub vars: Vars,
    pub account_vars: Vars,
    /// What the account may do: a group of `conf/groups.yml`.
    pub group: u32,
}

/// The group that may do everything.
pub const ADMIN: u32 = 99;

pub(crate) struct Walk {
    pub path: Vec<Dir>,
    pub done: usize,
    /// When the next cell is reached.
    pub due: u64,
    pub to: Pos,
    /// A new destination, applied on reaching the next cell.
    pub redirect: Option<Pos>,
}

/// An order to attack.
#[derive(Clone, Copy)]
pub(crate) struct Attack {
    pub target: u32,
    pub repeat: bool,
}

pub struct Player {
    pub saved: Saved,
    pub link: ClientLink,
    pub dir: Dir,
    pub(crate) head: u16,
    pub(crate) walk: Option<Walk>,
    /// The client finished loading; only then do others see the player.
    pub(crate) loaded: bool,
    /// The client loads a map, this one or one before it.
    pub(crate) loading: bool,
    /// The place changed while the client loaded a map. It hears of that when
    /// it is done, as in rAthena.
    pub(crate) moved: bool,
    /// The one-time packets after login were sent.
    pub(crate) greeted: bool,
    /// A reload closed the player's shop, which opens again after it.
    pub(crate) reopens: bool,
    pub(crate) chat_tokens: u32,
    pub(crate) chat_refilled: u64,

    pub(crate) stats: Stats,
    pub(crate) weight: u32,
    /// How many different items fit into the inventory.
    pub(crate) places: usize,
    /// The rules work out the stats, and have not done so since a change.
    pub(crate) ruled: bool,
    pub(crate) stale: bool,
    /// Last value sent for each parameter, so only changes are sent.
    sent: HashMap<u16, u64>,
    pub(crate) sitting: bool,
    pub(crate) attack: Option<Attack>,
    pub(crate) attack_ready: u64,
    pub(crate) move_ready: u64,
    /// Where to walk on to after a hit stopped the player.
    pub(crate) resume: Option<Pos>,
    pub(crate) item_ready: u64,
    pub(crate) pickup: Option<u32>,
    pub(crate) next_hp: u64,
    pub(crate) next_sp: u64,

    pub(crate) temp: Vars,
    pub(crate) script: Option<Running>,
    /// Scripts in `sleep2`. The player is free meanwhile.
    pub(crate) asleep: Vec<Running>,
    /// A conversation that a script which woke up interrupts with its own.
    pub(crate) beneath: Option<Box<Running>>,
    /// Waits until the running script ends.
    pub(crate) events: VecDeque<Event>,
    /// `addtimer`: when, and the event to run.
    pub(crate) timers: Vec<(u64, String)>,
    pub(crate) shop: Option<u32>,
    /// The NPC in whose touch area the player stands.
    pub(crate) touching: Option<u32>,
    /// Where somebody who quits a battleground comes back.
    pub(crate) returns: Option<(String, Pos)>,
    /// Whom to follow after the next change of the map.
    pub(crate) follows: Option<u32>,
    /// The party and the guild a game master listens to.
    pub(crate) spies: [u32; 2],
    /// NPCs this player sees differently from others: shown or not.
    /// Whether `@commands` work while it talks to an NPC, if the script says so.
    pub(crate) talks_commands: Option<bool>,
    pub(crate) cloaks: HashMap<u32, bool>,
    pub(crate) blocked: i64,
    pub(crate) killer: u32,
    pub(crate) killed: u32,
}

/// What the rules saved about expansions.
fn places_of(saved: &Saved) -> usize {
    let bought = saved.status.get("character").and_then(|c| c.get("inventory_slots")).and_then(Json::as_u64);
    bought.map_or(SLOTS, |places| (places as usize).clamp(SLOTS, MOST_SLOTS))
}

impl Player {
    pub fn new(saved: Saved, link: ClientLink) -> Self {
        let mut player = Self {
            places: places_of(&saved),
            saved,
            link,
            dir: Dir::South,
            head: 0,
            returns: None,
            walk: None,
            loaded: false,
            loading: false,
            moved: false,
            greeted: false,
            reopens: false,
            chat_tokens: crate::map::CHAT_BURST,
            chat_refilled: 0,
            stats: Stats::default(),
            weight: 0,
            ruled: false,
            stale: false,
            sent: HashMap::new(),
            sitting: false,
            attack: None,
            attack_ready: 0,
            move_ready: 0,
            resume: None,
            item_ready: 0,
            pickup: None,
            next_hp: 0,
            next_sp: 0,
            temp: Vars::default(),
            script: None,
            asleep: Vec::new(),
            beneath: None,
            events: VecDeque::new(),
            timers: Vec::new(),
            shop: None,
            touching: None,
            follows: None,
            spies: [0; 2],
            talks_commands: None,
            cloaks: HashMap::new(),
            blocked: 0,
            killer: 0,
            killed: 0,
        };
        player.forget_sent();
        player
    }

    /// Players are known by their account; the character has its own id.
    #[allow(clippy::misnamed_getters)]
    pub fn id(&self) -> u32 {
        self.saved.character.account_id
    }

    pub fn pos(&self) -> Pos {
        self.saved.pos
    }

    pub fn is_dead(&self) -> bool {
        self.saved.character.hp == 0
    }

    pub(crate) fn send(&self, packet: Bytes) {
        self.link.outbox.send(&packet);
    }

    pub(crate) fn look(&self, now: u64) -> Bytes {
        let look = match &self.walk {
            Some(w) => Look::Walk { from: self.pos(), to: w.to, tick: now as u32 },
            None => Look::Idle { pos: self.pos(), dir: self.dir as u8 },
        };
        server::player(&self.saved.character, self.head, self.sitting, look)
    }

    /// Text from the server in the chat window.
    pub(crate) fn tell(&self, text: impl AsRef<str>) {
        self.send(server::chat_own(text.as_ref().as_bytes()));
    }

    // Stats

    /// Call after anything that changes stats: levels, points, equipment, job.
    /// Returns whether others see a difference.
    pub(crate) fn recalculate(&mut self, data: &GameData) -> bool {
        let known = self.stats.max_hp > 0;
        if !self.ruled || !known {
            self.stats = status::of_player(data, &self.saved);
        }
        self.weigh(data);
        let changed = self.dress_up(data);
        let c = &mut self.saved.character;
        if self.ruled {
            // The rules know better, and do so shortly.
            self.stale = true;
            return changed;
        }
        c.max_hp = self.stats.max_hp;
        c.max_sp = self.stats.max_sp;
        c.hp = c.hp.min(c.max_hp);
        c.sp = c.sp.min(c.max_sp);
        c.speed = self.stats.speed;
        changed
    }

    /// Notes what the equipment looks like; true if that is new.
    pub(crate) fn dress_up(&mut self, data: &GameData) -> bool {
        let look = status::looks(data, &self.saved.inventory);
        let c = &mut self.saved.character;
        let before = (c.weapon, c.shield, c.head_top, c.head_mid, c.head_low);
        (c.weapon, c.shield, c.head_top, c.head_mid, c.head_low) = look;
        before != look
    }

    pub(crate) fn weigh(&mut self, data: &GameData) {
        self.weight = self.saved.inventory.iter().flatten().map(|s| weight_of(data, s.item, s.amount)).sum();
    }

    /// Whether time changes this player's health or status effects.
    pub(crate) fn recovers(&self) -> bool {
        let c = &self.saved.character;
        !self.is_dead() && (c.hp < c.max_hp || c.sp < c.max_sp)
    }

    /// Sends every parameter that differs from what the client was told.
    pub(crate) fn sync(&mut self, data: &GameData) {
        let c = &self.saved.character;
        let job = data.jobs.get(c.job);
        let hp = match c.hp {
            0 if c.job == 0 => c.max_hp / 2, // the client expects at least this
            0 => 1,
            hp => hp,
        };
        let mut all: Vec<(u16, u64)> = Vec::with_capacity(48);
        all.extend([
            (param::BASE_EXP, c.base_exp),
            (param::NEXT_BASE_EXP, job.next_base_exp(c.base_level).unwrap_or(0)),
            (param::JOB_EXP, c.job_exp),
            (param::NEXT_JOB_EXP, job.next_job_exp(c.job_level).unwrap_or(0)),
            (param::WEIGHT, self.weight.into()),
            (param::MAX_WEIGHT, self.stats.max_weight.into()),
            (param::SPEED, c.speed.into()),
            (param::MAX_HP, c.max_hp.into()),
            (param::HP, hp.into()),
            (param::MAX_SP, c.max_sp.into()),
            (param::SP, c.sp.into()),
            (param::BASE_LEVEL, c.base_level.into()),
            (param::JOB_LEVEL, c.job_level.into()),
            (param::STATUS_POINT, c.status_points.into()),
            (param::SKILL_POINT, c.skill_points.into()),
            (param::ZENY, c.zeny.into()),
            (ATTACK_RANGE, self.stats.fighter.range.into()),
        ]);
        for (i, stat) in (0u16..).zip(c.stats) {
            let bonus = self.stats.fighter.stats[usize::from(i)] - i32::from(stat);
            all.push((param::FIRST_STAT + i, u64::from(stat) | u64::from(bonus as u32) << 32));
            all.push((param::FIRST_COST + i, server::raise_cost(stat).into()));
        }
        all.extend((param::FIRST_DERIVED..).zip(self.stats.derived.list().map(u64::from)));
        for (id, value) in all {
            if self.sent.insert(id, value) == Some(value) {
                continue;
            }
            self.send(match id {
                param::BASE_EXP | param::NEXT_BASE_EXP | param::JOB_EXP | param::NEXT_JOB_EXP => {
                    server::param_long(id, value)
                }
                param::ZENY => server::param_zeny(value as u32),
                ATTACK_RANGE => server::attack_range(value as u16),
                13..=18 => server::base_stat(id, value as u32, (value >> 32) as u32),
                32..=37 => server::stat_cost(id, value as u8),
                _ => server::param(id, value as u32),
            });
        }
    }

    /// The client starts from nothing, for example on a new map. Only its
    /// levels it knows already, from the list of characters: newer clients
    /// celebrate a level whenever they hear of it.
    pub(crate) fn forget_sent(&mut self) {
        let c = &self.saved.character;
        let levels = [(param::BASE_LEVEL, c.base_level), (param::JOB_LEVEL, c.job_level)];
        let levels = levels.map(|(id, now)| (id, self.sent.get(&id).copied().unwrap_or(now.into())));
        self.sent = levels.into_iter().collect();
    }

    // Inventory

    pub(crate) fn stack(&self, slot: u16) -> Option<&Stack> {
        self.saved.inventory.get(usize::from(slot))?.as_ref()
    }

    pub(crate) fn count(&self, item: u32) -> u32 {
        self.saved.inventory.iter().flatten().filter(|s| s.item == item).map(|s| u32::from(s.amount)).sum()
    }

    /// Whether these items fit, counting weight and slots together.
    pub(crate) fn has_room(&self, data: &GameData, items: &[(u32, u32)]) -> bool {
        let mut free = self.places.saturating_sub(self.saved.inventory.iter().flatten().count());
        let mut weight = u64::from(self.weight);
        for (id, amount) in items {
            let Some(item) = data.items.get(*id) else {
                return false;
            };
            weight += u64::from(item.weight) * u64::from(*amount);
            let needed = if item.kind.stacks() {
                let held = self.count(*id);
                if held + amount > MAX_STACK.into() {
                    return false;
                }
                usize::from(held == 0)
            } else {
                *amount as usize
            };
            match free.checked_sub(needed) {
                Some(left) => free = left,
                None => return false,
            }
        }
        weight <= u64::from(self.stats.max_weight)
    }

    /// Adds all or nothing and tells the client.
    pub(crate) fn give(&mut self, data: &GameData, mut new: Stack) -> Result<(), play::PickUp> {
        let item = data.items.get(new.item).ok_or(play::PickUp::Failed)?;
        let weight = weight_of(data, new.item, new.amount);
        if new.amount == 0 {
            return Err(play::PickUp::Failed);
        }
        if u64::from(self.weight) + u64::from(weight) > u64::from(self.stats.max_weight) {
            return Err(play::PickUp::TooHeavy);
        }
        if new.unique == 0 && item.separate {
            new.unique = Stack::new_unique();
        }
        let inventory = &mut self.saved.inventory;
        inventory.resize(self.places.max(inventory.len()), None);
        let same = inventory.iter().position(|s| s.as_ref().is_some_and(|s| item.kind.stacks() && s.same_kind(&new)));
        let slot = match same {
            Some(slot) => {
                let stack = inventory[slot].as_mut().ok_or(play::PickUp::Failed)?;
                let sum = stack.amount.checked_add(new.amount).filter(|sum| *sum <= MAX_STACK);
                stack.amount = sum.ok_or(play::PickUp::TooMany)?;
                slot
            }
            None => {
                let pieces = if item.kind.stacks() { 1 } else { usize::from(new.amount) };
                let free: Vec<usize> = (0..self.places).filter(|i| inventory[*i].is_none()).take(pieces).collect();
                if free.len() < pieces || new.amount > MAX_STACK {
                    return Err(play::PickUp::NoSpace);
                }
                let amount = if item.kind.stacks() { new.amount } else { 1 };
                for slot in &free {
                    // Things that were there before serials get one now.
                    let unique = if item.kind.stacks() || new.unique != 0 { new.unique } else { Stack::new_unique() };
                    inventory[*slot] = Some(Stack { amount, worn: 0, unique, ..new.clone() });
                }
                for slot in &free[1..] {
                    let view = view(data, *slot as u16, self.saved.inventory[*slot].as_ref());
                    self.send(play::item_added(&view, play::PickUp::Ok));
                }
                free[0]
            }
        };
        self.weight += weight;
        let added = if item.kind.stacks() { new.amount } else { 1 };
        let view = view(data, slot as u16, self.saved.inventory[slot].as_ref());
        let view = ItemView { amount: added, ..view.item };
        self.send(play::item_added(&view, play::PickUp::Ok));
        Ok(())
    }

    /// Takes from one slot. The caller checked that it holds enough.
    pub(crate) fn take(&mut self, data: &GameData, slot: u16, amount: u16, reason: u16) -> Option<Stack> {
        let place = self.saved.inventory.get_mut(usize::from(slot))?;
        let stack = place.as_mut().filter(|s| s.amount >= amount)?;
        let taken = Stack { amount, worn: 0, ..stack.clone() };
        stack.amount -= amount;
        if stack.amount == 0 {
            *place = None;
        }
        self.weight = self.weight.saturating_sub(weight_of(data, taken.item, amount));
        self.send(play::item_removed(slot, amount, reason));
        Some(taken)
    }

    /// Takes items of one kind from anywhere; worn ones last. All or nothing.
    pub(crate) fn take_kind(&mut self, data: &GameData, item: u32, amount: u32) -> bool {
        if self.count(item) < amount {
            return false;
        }
        let mut slots: Vec<(bool, u16, u16)> = (0u16..)
            .zip(&self.saved.inventory)
            .filter_map(|(slot, s)| s.as_ref().map(|s| (slot, s)))
            .filter(|(_, s)| s.item == item)
            .map(|(slot, s)| (s.worn != 0, slot, s.amount))
            .collect();
        slots.sort_unstable();
        let mut left = amount;
        for (_, slot, held) in slots {
            let part = left.min(held.into()) as u16;
            if part > 0 {
                self.take(data, slot, part, 0);
                left -= u32::from(part);
            }
        }
        true
    }

    /// The slot worn at one of these places.
    pub(crate) fn worn_at(&self, places: u32) -> Option<u16> {
        let at = self.saved.inventory.iter().position(|s| s.as_ref().is_some_and(|s| s.worn & places != 0))?;
        Some(at as u16)
    }

    pub(crate) fn send_inventory(&self, data: &GameData) {
        let mut stacks = Vec::new();
        let mut equipment = Vec::new();
        for (slot, stack) in (0u16..).zip(&self.saved.inventory) {
            if stack.is_some() {
                let v = view(data, slot, stack.as_ref());
                let list = if v.stackable { &mut stacks } else { &mut equipment };
                list.push(v.item);
            }
        }
        play::inventory(&stacks, &equipment).into_iter().for_each(|p| self.send(p));
        if let Some(slot) = self.worn_at(status::place::AMMO) {
            self.send(play::arrow_equipped(slot));
        }
    }

    /// Adds or takes zeny, staying within limits.
    pub(crate) fn change_zeny(&mut self, by: i64) {
        let zeny = i64::from(self.saved.character.zeny).saturating_add(by);
        self.saved.character.zeny = zeny.clamp(0, MAX_ZENY.into()) as u32;
    }

    pub(crate) fn heal(&mut self, hp: i64, sp: i64) {
        let c = &mut self.saved.character;
        if c.hp == 0 {
            return;
        }
        let apply = |now: u32, by: i64, low: i64, max: u32| (i64::from(now) + by).clamp(low, max.into()) as u32;
        c.hp = apply(c.hp, hp, 0, c.max_hp);
        c.sp = apply(c.sp, sp, 0, c.max_sp);
    }
}

/// Not a parameter of the client; shares the list of sent values.
const ATTACK_RANGE: u16 = 1000;

fn weight_of(data: &GameData, item: u32, amount: u16) -> u32 {
    data.items.get(item).map_or(0, |i| i.weight.saturating_mul(amount.into()))
}

pub(crate) struct SlotView {
    item: ItemView,
    stackable: bool,
}

impl std::ops::Deref for SlotView {
    type Target = ItemView;

    fn deref(&self) -> &ItemView {
        &self.item
    }
}

fn view(data: &GameData, slot: u16, stack: Option<&Stack>) -> SlotView {
    let missing = Arc::new(Item::default());
    let Some(s) = stack else {
        return SlotView { item: ItemView { slot, ..ItemView::default() }, stackable: true };
    };
    let item = data.items.get(s.item).unwrap_or(&missing);
    let view = ItemView {
        slot,
        id: s.item,
        kind: item.kind as u8,
        amount: s.amount,
        location: item.locations,
        worn: s.worn,
        identified: s.identified,
        damaged: s.damaged,
        refine: s.refine,
        cards: s.cards,
        sprite: item.view,
    };
    SlotView { item: view, stackable: item.kind.stacks() && item.kind != ItemType::PetEgg }
}

/// Answers a request to pick something up that failed.
pub(crate) fn pickup_failed(reason: play::PickUp) -> Bytes {
    play::item_added(&ItemView::default(), reason)
}
