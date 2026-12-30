//! Server packets for items, fighting, NPCs and shops.

use bytes::Bytes;

use crate::NAME_LEN;
use crate::pos::Pos;
use crate::server::{Look, Unit, unit};
use crate::wire::Writer;

// Units

/// What a monster or an NPC wears that looks like a player, or like another
/// monster.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dress {
    pub class: u16,
    pub hair_style: u16,
    pub hair_color: u16,
    pub clothes_color: u16,
    pub weapon: u32,
    pub shield: u32,
    pub head_low: u16,
    pub head_top: u16,
    pub head_mid: u16,
    pub robe: u16,
    pub body: u16,
    pub male: bool,
    pub sitting: bool,
}

impl Dress {
    fn unit(&self) -> Unit<'static> {
        Unit {
            job: self.class,
            hair_style: self.hair_style,
            hair_color: self.hair_color,
            clothes_color: self.clothes_color,
            weapon: self.weapon,
            shield: self.shield,
            head_low: self.head_low,
            head_top: self.head_top,
            head_mid: self.head_mid,
            robe: self.robe,
            body: self.body,
            male: self.male,
            sitting: self.sitting,
            ..Unit::default()
        }
    }
}

pub struct MobView<'a> {
    pub id: u32,
    pub class: u16,
    pub name: &'a [u8],
    pub speed: u16,
    pub level: u16,
    /// Current and highest health, once damaged.
    pub hp: Option<(u32, u32)>,
    pub boss: bool,
    /// Body, health and effect state.
    pub state: (u16, u16, u32),
    /// The guild it fights for and the number of its emblem.
    pub guild: (u32, u16),
    pub dress: Option<&'a Dress>,
}

pub fn mob(m: &MobView<'_>, look: Look) -> Bytes {
    unit(
        &Unit {
            kind: 5,
            id: m.id,
            speed: m.speed,
            level: m.level,
            name: m.name,
            hp: m.hp,
            boss: m.boss,
            state: m.state,
            guild: m.guild,
            ..m.dress.map_or(Unit { job: m.class, ..Unit::default() }, Dress::unit)
        },
        look,
    )
}

/// Flags show the emblem of a guild: its number and that of the emblem.
pub fn npc(
    id: u32,
    sprite: u16,
    name: &[u8],
    speed: u16,
    guild: (u32, u16),
    dress: Option<&Dress>,
    look: Look,
) -> Bytes {
    let unit_look = dress.map_or(Unit { job: sprite, ..Unit::default() }, Dress::unit);
    unit(&Unit { kind: 6, id, speed, name, guild, ..unit_look }, look)
}

/// The guild or the emblem of someone in sight changed.
pub fn emblem(id: u32, guild: u32, emblem: u16) -> Bytes {
    Writer::fixed(0x0b47).u32(guild).u32(emblem.into()).u32(id).finish()
}

/// Name of a monster or NPC.
pub fn unit_name(id: u32, name: &[u8]) -> Bytes {
    Writer::fixed(0x0adf).u32(id).u32(0).text(name, NAME_LEN).zeros(NAME_LEN).finish()
}

pub fn unit_hp(id: u32, hp: u32, max_hp: u32) -> Bytes {
    Writer::fixed(0x0977).u32(id).u32(hp).u32(max_hp).finish()
}

/// Changes one part of how a unit looks.
pub fn look_changed(id: u32, part: u8, value: u32, second: u32) -> Bytes {
    Writer::fixed(0x01d7).u32(id).u8(part).u32(value).u32(second).finish()
}

pub mod part {
    pub const JOB: u8 = 0;
    pub const HAIR_STYLE: u8 = 1;
    pub const WEAPON: u8 = 2;
    pub const HEAD_LOW: u8 = 3;
    pub const HEAD_TOP: u8 = 4;
    pub const HEAD_MID: u8 = 5;
    pub const HAIR_COLOR: u8 = 6;
    pub const CLOTHES_COLOR: u8 = 7;
    pub const SHIELD: u8 = 8;
}

// Fighting

/// What `action` shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Action {
    Hit = 0,
    PickUp = 1,
    Sit = 2,
    Stand = 3,
    Critical = 10,
    LuckyDodge = 11,
}

pub struct Blow {
    pub from: u32,
    pub to: u32,
    pub tick: u32,
    pub attack_motion: u32,
    pub damage_motion: u32,
    /// Zero shows a miss.
    pub damage: u32,
    pub action: Action,
}

pub fn action(b: &Blow) -> Bytes {
    Writer::fixed(0x08c8)
        .u32(b.from)
        .u32(b.to)
        .u32(b.tick)
        .u32(b.attack_motion)
        .u32(b.damage_motion)
        .u32(b.damage)
        .u8(0) // not SP damage
        .u16(1)
        .u8(b.action as u8)
        .u32(0) // left hand
        .finish()
}

/// The target is out of reach; the client walks closer and tries again.
pub fn too_far(target: u32, at: Pos, own: Pos, range: u16) -> Bytes {
    Writer::fixed(0x0139).u32(target).u16(at.x).u16(at.y).u16(own.x).u16(own.y).u16(range).finish()
}

pub fn mvp(id: u32) -> Bytes {
    Writer::fixed(0x010c).u32(id).finish()
}

pub fn mvp_exp(amount: u32) -> Bytes {
    Writer::fixed(0x010b).u32(amount).finish()
}

/// `kind` is a parameter id: 1 for base, 2 for job experience.
pub fn exp_gained(account_id: u32, amount: u64, kind: u16, quest: bool) -> Bytes {
    Writer::fixed(0x0acc).u32(account_id).u64(amount).u16(kind).u16(u16::from(quest && kind != 2)).finish()
}

pub fn effect(id: u32, effect: u32) -> Bytes {
    Writer::fixed(0x01f3).u32(id).u32(effect).finish()
}

#[derive(Debug, Clone, Copy)]
#[repr(u32)]
pub enum LevelUp {
    Base = 0,
    Job = 1,
}

pub fn level_up(id: u32, which: LevelUp) -> Bytes {
    Writer::fixed(0x019b).u32(id).u32(which as u32).finish()
}

pub fn resurrected(id: u32) -> Bytes {
    Writer::fixed(0x0148).u32(id).u16(0).finish()
}

/// `kind` is the parameter id of health (5) or spell points (7).
pub fn healed(kind: u16, amount: u32) -> Bytes {
    Writer::fixed(0x0a27).u16(kind).u32(amount).finish()
}

pub fn stat_raised(stat: u16, ok: bool, value: u8) -> Bytes {
    Writer::fixed(0x00bc).u16(stat).u8(ok.into()).u8(value).finish()
}

pub fn emotion(id: u32, kind: u8) -> Bytes {
    Writer::fixed(0x00c0).u32(id).u8(kind).finish()
}

// Items

#[derive(Debug, Clone, Default)]
pub struct ItemView {
    /// Position in the inventory, from zero.
    pub slot: u16,
    pub id: u32,
    pub kind: u8,
    pub amount: u16,
    /// Where it can be worn.
    pub location: u32,
    /// Where it is worn now.
    pub worn: u32,
    pub identified: bool,
    pub damaged: bool,
    pub refine: u8,
    pub cards: [u32; 4],
    pub sprite: u16,
}

const FIRST_INDEX: u16 = 2;
const OPTIONS: usize = 5 * 5;

/// The client numbers inventory slots from two.
pub fn slot_of(index: u16) -> Option<u16> {
    index.checked_sub(FIRST_INDEX)
}

fn cards(w: Writer, cards: [u32; 4]) -> Writer {
    cards.into_iter().fold(w, Writer::u32)
}

/// The whole inventory. Long lists are split to stay below the packet limit.
pub fn inventory(stacks: &[ItemView], equipment: &[ItemView]) -> Vec<Bytes> {
    const PER_PACKET: usize = 400;
    let mut out = vec![Writer::variable(0x0b08).zeros(2).finish()];
    for part in stacks.chunks(PER_PACKET) {
        out.push(
            part.iter()
                .fold(Writer::variable(0x0b09).u8(0), |w, i| {
                    cards(w.u16(i.slot + FIRST_INDEX).u32(i.id).u8(i.kind).u16(i.amount).u32(i.worn), i.cards)
                        .u32(0) // no expiry
                        .u8(i.identified.into())
                })
                .finish(),
        );
    }
    for part in equipment.chunks(PER_PACKET) {
        out.push(
            part.iter()
                .fold(Writer::variable(0x0b39).u8(0), |w, i| {
                    cards(w.u16(i.slot + FIRST_INDEX).u32(i.id).u8(i.kind).u32(i.location).u32(i.worn), i.cards)
                        .u32(0)
                        .u16(0) // not bound
                        .u16(i.sprite)
                        .u8(0)
                        .zeros(OPTIONS)
                        .u8(i.refine)
                        .u8(0) // grade
                        .u8(u8::from(i.identified) | u8::from(i.damaged) << 1)
                })
                .finish(),
        );
    }
    out.push(Writer::fixed(0x0b0b).zeros(2).finish());
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PickUp {
    Ok = 0,
    Failed = 1,
    TooHeavy = 2,
    NoSpace = 4,
    TooMany = 5,
}

/// Something was added to the inventory, or could not be.
pub fn item_added(i: &ItemView, result: PickUp) -> Bytes {
    let w = Writer::fixed(0x0b41)
        .u16(i.slot + FIRST_INDEX)
        .u16(i.amount)
        .u32(i.id)
        .u8(i.identified.into())
        .u8(i.damaged.into());
    cards(w, i.cards)
        .u32(i.location)
        .u8(i.kind)
        .u8(result as u8)
        .u32(0)
        .u16(0)
        .zeros(OPTIONS)
        .u8(0)
        .u16(i.sprite)
        .u8(i.refine)
        .u8(0)
        .finish()
}

/// `reason`: 0 for normal, 1 for used by a skill, 6 for moved, 7 for sold.
pub fn item_removed(slot: u16, amount: u16, reason: u16) -> Bytes {
    Writer::fixed(0x07fa).u16(reason).u16(slot + FIRST_INDEX).u16(amount).finish()
}

/// Answers an attempt to drop an item; zero means it was refused.
pub fn item_thrown(slot: u16, amount: u16) -> Bytes {
    Writer::fixed(0x00af).u16(slot + FIRST_INDEX).u16(amount).finish()
}

pub fn item_used(slot: u16, id: u32, account_id: u32, left: u16, ok: bool) -> Bytes {
    Writer::fixed(0x01c8).u16(slot + FIRST_INDEX).u32(id).u32(account_id).u16(left).u8(ok.into()).finish()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Equip {
    Ok = 0,
    LevelTooLow = 1,
    Refused = 2,
}

pub fn equipped(slot: u16, location: u32, sprite: u16, result: Equip) -> Bytes {
    Writer::fixed(0x0999).u16(slot + FIRST_INDEX).u32(location).u16(sprite).u8(result as u8).finish()
}

pub fn unequipped(slot: u16, location: u32, ok: bool) -> Bytes {
    Writer::fixed(0x099a).u16(slot + FIRST_INDEX).u32(location).u8(u8::from(!ok)).finish()
}

pub fn arrow_equipped(slot: u16) -> Bytes {
    Writer::fixed(0x013c).u16(slot + FIRST_INDEX).finish()
}

/// `reason` 0: arrows are missing.
pub fn cannot_attack(reason: u16) -> Bytes {
    Writer::fixed(0x013b).u16(reason).finish()
}

pub struct FloorItemView {
    pub id: u32,
    pub item: u32,
    pub kind: u8,
    pub identified: bool,
    pub pos: Pos,
    /// Place inside the cell.
    pub sub: (u8, u8),
    pub amount: u16,
}

/// An item falls to the ground.
pub fn item_dropped(i: &FloorItemView) -> Bytes {
    Writer::fixed(0x0add)
        .u32(i.id)
        .u32(i.item)
        .u16(i.kind.into())
        .u8(i.identified.into())
        .u16(i.pos.x)
        .u16(i.pos.y)
        .raw(&[i.sub.0, i.sub.1])
        .u16(i.amount)
        .u8(0) // no light pillar
        .u16(0xffff)
        .finish()
}

/// An item already on the ground comes into view.
pub fn item_on_floor(i: &FloorItemView) -> Bytes {
    Writer::fixed(0x009d)
        .u32(i.id)
        .u32(i.item)
        .u8(i.identified.into())
        .u16(i.pos.x)
        .u16(i.pos.y)
        .u16(i.amount)
        .raw(&[i.sub.0, i.sub.1])
        .finish()
}

pub fn item_gone(id: u32) -> Bytes {
    Writer::fixed(0x00a1).u32(id).finish()
}

// NPCs

pub fn say(npc: u32, text: &[u8]) -> Bytes {
    Writer::variable(0x00b4).u32(npc).raw(text).u8(0).finish()
}

pub fn wait_next(npc: u32) -> Bytes {
    Writer::fixed(0x00b5).u32(npc).finish()
}

pub fn wait_close(npc: u32) -> Bytes {
    Writer::fixed(0x00b6).u32(npc).finish()
}

/// Options are separated by `:`.
pub fn menu(npc: u32, options: &[u8]) -> Bytes {
    Writer::variable(0x00b7).u32(npc).raw(options).u8(0).finish()
}

pub fn ask_number(npc: u32) -> Bytes {
    Writer::fixed(0x0142).u32(npc).finish()
}

pub fn ask_text(npc: u32) -> Bytes {
    Writer::fixed(0x01d4).u32(npc).finish()
}

pub fn clear_dialogue(npc: u32) -> Bytes {
    Writer::fixed(0x08d6).u32(npc).finish()
}

/// Shows a picture; an empty name removes it.
pub fn cutin(image: &[u8], position: u8) -> Bytes {
    Writer::fixed(0x01b3).text(image, 64).u8(position).finish()
}

pub fn compass(npc: u32, kind: u32, x: u32, y: u32, id: u8, color: u32) -> Bytes {
    Writer::fixed(0x0144).u32(npc).u32(kind).u32(x).u32(y).u8(id).u32(color).finish()
}

pub fn announce(text: &[u8], blue: bool) -> Bytes {
    Writer::variable(0x009a).raw(if blue { b"blue" } else { b"" }).raw(text).u8(0).finish()
}

pub fn announce_colored(text: &[u8], color: u32, size: u16) -> Bytes {
    Writer::variable(0x01c3).u32(color).u16(400).u16(size).u16(0).u16(0).raw(text).u8(0).finish()
}

/// Coloured text above a unit.
pub fn unit_says(id: u32, color: u32, text: &[u8]) -> Bytes {
    let swapped = (color & 0xff) << 16 | (color & 0xff00) | (color >> 16 & 0xff);
    Writer::variable(0x02c1).u32(id).u32(swapped).raw(text).u8(0).finish()
}

pub fn sound(name: &[u8], kind: u8, term: u32, from: u32) -> Bytes {
    Writer::fixed(0x01d3).text(name, NAME_LEN).u8(kind).u32(term).u32(from).finish()
}

pub fn progress_bar(color: u32, seconds: u32) -> Bytes {
    Writer::fixed(0x02f0).u32(color).u32(seconds).finish()
}

pub fn progress_cancelled() -> Bytes {
    Writer::fixed(0x02f2).finish()
}

// Shops

pub fn shop_choice(npc: u32) -> Bytes {
    Writer::fixed(0x00c4).u32(npc).finish()
}

pub struct Offer {
    pub item: u32,
    pub price: u32,
    pub discounted: u32,
    pub kind: u8,
    pub sprite: u16,
    pub location: u32,
}

pub fn shop_buy_list(offers: &[Offer]) -> Bytes {
    let list = offers.iter().fold(Writer::variable(0x0b77), |w, o| {
        w.u32(o.item).u32(o.price).u32(o.discounted).u8(o.kind).u16(o.sprite).u32(o.location)
    });
    list.finish()
}

/// Slot, price and price with skills for everything the player can sell.
pub fn shop_sell_list(items: &[(u16, u32, u32)]) -> Bytes {
    let list = items
        .iter()
        .fold(Writer::variable(0x00c7), |w, (slot, price, better)| w.u16(slot + FIRST_INDEX).u32(*price).u32(*better));
    list.finish()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Bought {
    Ok = 0,
    NoMoney = 1,
    TooHeavy = 2,
    NoSpace = 3,
}

pub fn shop_bought(result: Bought) -> Bytes {
    Writer::fixed(0x00ca).u8(result as u8).finish()
}

pub fn shop_sold(ok: bool) -> Bytes {
    Writer::fixed(0x00cb).u8(u8::from(!ok)).finish()
}

// Quests

pub struct Objective<'a> {
    pub mob: u32,
    pub name: &'a [u8],
    pub done: u16,
    pub needed: u16,
}

pub struct QuestView<'a> {
    pub id: u32,
    pub active: bool,
    pub started: u32,
    pub ends: u32,
    pub objectives: Vec<Objective<'a>>,
}

fn hunt(id: u32, number: usize) -> u32 {
    id.wrapping_mul(1000).wrapping_add(number as u32)
}

pub fn quest_list(quests: &[QuestView<'_>]) -> Bytes {
    quests
        .iter()
        .fold(Writer::variable(0x09f8).u32(quests.len() as u32), |w, q| {
            let w = w.u32(q.id).u8(q.active.into()).u32(q.started).u32(q.ends).u16(q.objectives.len() as u16);
            q.objectives.iter().enumerate().fold(w, |w, (n, o)| {
                w.u32(hunt(q.id, n)).u32(0).u32(o.mob).zeros(4).u16(o.done).u16(o.needed).text(o.name, NAME_LEN)
            })
        })
        .finish()
}

pub fn quest_added(q: &QuestView<'_>) -> Bytes {
    const OBJECTIVES: usize = 3;
    const SIZE: usize = 18 + NAME_LEN;
    let count = q.objectives.len().min(OBJECTIVES);
    let w = Writer::fixed(0x09f9).u32(q.id).u8(q.active.into()).u32(q.started).u32(q.ends).u16(count as u16);
    q.objectives[..count]
        .iter()
        .enumerate()
        .fold(w, |w, (n, o)| w.u32(hunt(q.id, n)).u32(0).u32(o.mob).zeros(4).u16(o.done).text(o.name, NAME_LEN))
        .zeros((OBJECTIVES - count) * SIZE)
        .finish()
}

pub fn quest_removed(id: u32) -> Bytes {
    Writer::fixed(0x02b4).u32(id).finish()
}

pub fn quest_progress(q: &QuestView<'_>) -> Bytes {
    let w = Writer::variable(0x09fa).u16(q.objectives.len() as u16);
    let list = q.objectives.iter().enumerate();
    list.fold(w, |w, (n, o)| w.u32(q.id).u32(hunt(q.id, n)).u16(o.needed).u16(o.done)).finish()
}
