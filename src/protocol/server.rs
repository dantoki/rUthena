//! Packets sent by the server.

use std::net::Ipv4Addr;

use bytes::Bytes;

use crate::pos::{Pos, encode_move, encode_pos};
use crate::wire::Writer;
use crate::{MAP_NAME_LEN, NAME_LEN};

pub const TOKEN_LEN: usize = 17;
const NO_HP_BAR: u32 = u32::MAX;

/// Reasons for `notify_ban`.
pub mod ban {
    pub const SERVER_CLOSED: u8 = 1;
    pub const LOGGED_IN_ELSEWHERE: u8 = 2;
    pub const STILL_ONLINE: u8 = 8;
    pub const KICKED: u8 = 15;
}

/// Reasons for `login_refused`.
pub mod refuse {
    pub const UNKNOWN_ACCOUNT: u32 = 0;
    pub const WRONG_PASSWORD: u32 = 1;
    pub const REJECTED: u32 = 3;
    pub const BLOCKED: u32 = 4;
    pub const BANNED_UNTIL: u32 = 6;
}

/// Parameter ids for `param`.
pub mod param {
    pub const SPEED: u16 = 0;
    pub const HP: u16 = 5;
    pub const MAX_HP: u16 = 6;
    pub const SP: u16 = 7;
    pub const MAX_SP: u16 = 8;
    pub const STATUS_POINT: u16 = 9;
    pub const BASE_LEVEL: u16 = 11;
    pub const SKILL_POINT: u16 = 12;
    pub const ZENY: u16 = 20;
    pub const BASE_EXP: u16 = 1;
    pub const JOB_EXP: u16 = 2;
    pub const NEXT_BASE_EXP: u16 = 22;
    pub const NEXT_JOB_EXP: u16 = 23;
    pub const WEIGHT: u16 = 24;
    pub const MAX_WEIGHT: u16 = 25;
    pub const FIRST_STAT: u16 = 13;
    pub const FIRST_COST: u16 = 32;
    pub const FIRST_DERIVED: u16 = 41;
    pub const JOB_LEVEL: u16 = 55;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Vanish {
    OutOfSight = 0,
    Died = 1,
    LoggedOut = 2,
    Teleported = 3,
}

/// Everything about a character the client can see or list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Character {
    pub id: u32,
    pub account_id: u32,
    pub slot: u8,
    pub name: Vec<u8>,
    pub job: u16,
    pub male: bool,
    pub base_level: u16,
    pub job_level: u16,
    pub base_exp: u64,
    pub job_exp: u64,
    pub zeny: u32,
    pub hp: u32,
    pub max_hp: u32,
    pub sp: u32,
    pub max_sp: u32,
    pub status_points: u16,
    pub skill_points: u16,
    /// Strength, agility, vitality, intelligence, dexterity, luck.
    pub stats: [u8; 6],
    pub hair_style: u16,
    pub hair_color: u16,
    pub clothes_color: u16,
    pub map: String,
    pub speed: u16,
    /// What the equipment looks like.
    pub weapon: u32,
    pub shield: u32,
    pub head_top: u16,
    pub head_mid: u16,
    pub head_low: u16,
    /// Conditions others can see: frozen, poisoned, hidden and the like.
    pub body_state: u16,
    pub health_state: u16,
    pub effect_state: u32,
    pub party: u32,
    pub guild: u32,
    /// The number of the guild's emblem, which goes up when it changes.
    pub emblem: u16,
    pub ap: u32,
    /// Seconds until the player may delete the character; zero if not asked for.
    pub deletes_in: u32,
}

fn map_file(map: &str) -> Vec<u8> {
    format!("{map}.gat").into_bytes()
}

fn character_info(w: Writer, c: &Character) -> Writer {
    w.u32(c.id)
        .u64(c.base_exp)
        .u32(c.zeny)
        .u64(c.job_exp)
        .u32(c.job_level.into())
        .zeros(4 * 5) // body, health and effect state, virtue, honor
        .u16(c.status_points)
        .u64(c.hp.into())
        .u64(c.max_hp.into())
        .u64(c.sp.into())
        .u64(c.max_sp.into())
        .u16(c.speed)
        .u16(c.job)
        .u16(c.hair_style)
        .u16(c.job) // body style; the base job when no costume is worn
        .u16(c.weapon as u16)
        .u16(c.base_level)
        .u16(c.skill_points)
        .u16(c.head_low)
        .u16(c.shield as u16)
        .u16(c.head_top)
        .u16(c.head_mid)
        .u16(c.hair_color)
        .u16(c.clothes_color)
        .text(&c.name, NAME_LEN)
        .raw(&c.stats)
        .u8(c.slot)
        .u8(c.hair_color as u8)
        .u16(1) // no pending rename
        .text(&map_file(&c.map), MAP_NAME_LEN)
        .u32(c.deletes_in)
        .zeros(4 * 3) // robe, slot changes, name changes
        .u8(c.male.into())
}

// Login

pub struct WorldEntry<'a> {
    pub ip: Ipv4Addr,
    pub port: u16,
    pub name: &'a str,
    pub players: u16,
}

pub fn login_accepted(
    account_id: u32,
    login_ids: (u32, u32),
    male: bool,
    token: &str,
    world: &WorldEntry<'_>,
) -> Bytes {
    Writer::variable(0x0ac4)
        .u32(login_ids.0)
        .u32(account_id)
        .u32(login_ids.1)
        .zeros(4 + 26) // last ip and last login, unused by the client
        .u8(male.into())
        .text(token.as_bytes(), TOKEN_LEN)
        .raw(&world.ip.octets())
        .u16(world.port)
        .text(world.name.as_bytes(), 20)
        .u16(world.players)
        .zeros(2 + 2 + 128) // type, "new" flag, unknown
        .finish()
}

pub fn login_refused(reason: u32) -> Bytes {
    login_banned(reason, "")
}

/// `until` is shown to the player.
pub fn login_banned(reason: u32, until: &str) -> Bytes {
    Writer::fixed(0x083e).u32(reason).text(until.as_bytes(), 20).finish()
}

pub fn notify_ban(reason: u8) -> Bytes {
    Writer::fixed(0x0081).u8(reason).finish()
}

// Character selection

/// What the client does next about the PIN code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Pin {
    Passed = 0,
    Ask = 1,
    New = 4,
    TooSimple = 5,
    Wrong = 8,
}

/// The client mixes up the digits with `seed` before it sends them.
pub fn pin(state: Pin, account_id: u32, seed: u32) -> Bytes {
    Writer::fixed(0x08b9).u32(seed).u32(account_id).u16(state as u16).finish()
}

/// Everything sent once after a client enters character selection.
/// The first four bytes are the bare account id, without a packet id.
pub fn char_enter(account_id: u32, slots: u8, pin_state: Pin, seed: u32) -> Vec<Bytes> {
    let pages = u32::from(slots / 3).max(1);
    vec![
        Bytes::copy_from_slice(&account_id.to_le_bytes()),
        Writer::variable(0x082d).raw(&[slots, 0, 0, slots, slots]).zeros(20).finish(),
        // The characters themselves follow on request (0x09a1).
        Writer::variable(0x006b).raw(&[slots; 3]).zeros(20).finish(),
        Writer::fixed(0x09a0).u32(pages).finish(),
        Writer::variable(0x020d).finish(),
        pin(pin_state, account_id, seed),
    ]
}

pub fn char_list(characters: &[Character]) -> Vec<Bytes> {
    let list = characters.iter().fold(Writer::variable(0x0b72), character_info).finish();
    // The client only finishes loading on a page that does not hold exactly 3.
    if characters.len() == 3 { vec![list, Writer::variable(0x0b72).finish()] } else { vec![list] }
}

/// Characters that may not play yet, and until when: `2026-01-31 23:59:00`.
pub fn chars_banned(banned: &[(u32, String)]) -> Bytes {
    let add = |w: Writer, (id, until): &(u32, String)| w.u32(*id).text(until.as_bytes(), 20);
    banned.iter().fold(Writer::variable(0x020d), add).finish()
}

pub fn char_created(c: &Character) -> Bytes {
    character_info(Writer::fixed(0x0b6f), c).finish()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CreateError {
    NameTaken = 0x00,
    BadSlot = 0x03,
    Denied = 0xff,
}

pub fn char_create_refused(reason: CreateError) -> Bytes {
    Writer::fixed(0x006e).u8(reason as u8).finish()
}

pub fn char_refused() -> Bytes {
    Writer::fixed(0x006c).u8(0).finish()
}

/// Results for `char_delete_reserved`.
pub mod reserve {
    pub const ALREADY: u32 = 0;
    pub const OK: u32 = 1;
    pub const UNKNOWN: u32 = 3;
    pub const IN_GUILD: u32 = 4;
    pub const IN_PARTY: u32 = 5;
}

pub fn char_delete_reserved(char_id: u32, result: u32, seconds: u32) -> Bytes {
    Writer::fixed(0x0828).u32(char_id).u32(result).u32(seconds).finish()
}

/// Results for `char_deleted`.
pub mod delete {
    pub const OK: u32 = 1;
    pub const NOT_ALLOWED: u32 = 2;
    pub const UNKNOWN: u32 = 3;
    pub const TOO_EARLY: u32 = 4;
    pub const WRONG_BIRTH_DATE: u32 = 5;
}

pub fn char_deleted(char_id: u32, result: u32) -> Bytes {
    Writer::fixed(0x082a).u32(char_id).u32(result).finish()
}

pub fn char_delete_cancelled(char_id: u32, ok: bool) -> Bytes {
    Writer::fixed(0x082c).u32(char_id).u32(if ok { 1 } else { 2 }).finish()
}

pub fn map_server(char_id: u32, map: &str, ip: Ipv4Addr, port: u16) -> Bytes {
    Writer::fixed(0x0ac5)
        .u32(char_id)
        .text(&map_file(map), MAP_NAME_LEN)
        .raw(&ip.octets())
        .u16(port)
        .zeros(128)
        .finish()
}

// Map

pub fn map_account(account_id: u32) -> Bytes {
    Writer::fixed(0x0283).u32(account_id).finish()
}

/// By how many places an inventory has grown.
pub fn inventory_expansion(places: u16) -> Bytes {
    Writer::fixed(0x0b18).u16(places).finish()
}

pub fn map_accepted(tick: u32, pos: Pos, dir: u8) -> Bytes {
    Writer::fixed(0x02eb).u32(tick).raw(&encode_pos(pos, dir)).raw(&[5, 5]).u16(0).finish()
}

pub fn friends_empty() -> Bytes {
    Writer::variable(0x0201).finish()
}

pub fn change_map(map: &str, pos: Pos) -> Bytes {
    Writer::fixed(0x0091).text(&map_file(map), MAP_NAME_LEN).u16(pos.x).u16(pos.y).finish()
}

pub fn param(id: u16, value: u32) -> Bytes {
    Writer::fixed(0x00b0).u16(id).u32(value).finish()
}

pub fn param_zeny(value: u32) -> Bytes {
    Writer::fixed(0x00b1).u16(param::ZENY).u32(value).finish()
}

/// Points needed to raise a stat; `id` starts at `param::FIRST_COST`.
pub fn stat_cost(id: u16, cost: u8) -> Bytes {
    Writer::fixed(0x00be).u16(id).u8(cost).finish()
}

pub fn param_long(id: u16, value: u64) -> Bytes {
    Writer::fixed(0x0acb).u16(id).u64(value).finish()
}

/// `id` is 13 (strength) to 18 (luck).
pub fn base_stat(id: u16, base: u32, bonus: u32) -> Bytes {
    Writer::fixed(0x0141).u32(id.into()).u32(base).u32(bonus).finish()
}

/// Values the status window derives from stats and equipment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Derived {
    pub attack: (u16, u16),
    pub magic_attack: (u16, u16),
    pub defense: (u16, u16),
    pub magic_defense: (u16, u16),
    pub hit: u16,
    pub flee: (u16, u16),
    pub critical: u16,
    /// Milliseconds per attack, halved; the client shows it as attack speed.
    pub attack_motion: u16,
}

impl Derived {
    /// In the order of the parameter ids from `param::FIRST_DERIVED`.
    pub fn list(&self) -> [u16; 13] {
        let (magic_low, magic_high) = self.magic_attack;
        let d = self;
        [
            d.attack.0,
            d.attack.1,
            magic_low,
            magic_high,
            d.defense.0,
            d.defense.1,
            d.magic_defense.0,
            d.magic_defense.1,
            d.hit,
            d.flee.0,
            d.flee.1,
            d.critical,
            d.attack_motion,
        ]
    }
}

pub fn status_window(c: &Character, d: &Derived) -> Bytes {
    Writer::fixed(0x00bd)
        .u16(c.status_points)
        .with(|w| c.stats.iter().fold(w, |w, s| w.u8(*s).u8(raise_cost(*s))))
        .u16(d.attack.0)
        .u16(d.attack.1)
        .u16(d.magic_attack.1)
        .u16(d.magic_attack.0)
        .u16(d.defense.0)
        .u16(d.defense.1)
        .u16(d.magic_defense.0)
        .u16(d.magic_defense.1)
        .u16(d.hit)
        .u16(d.flee.0)
        .u16(d.flee.1)
        .u16(d.critical)
        .u16(d.attack_motion)
        .u16(0)
        .finish()
}

/// Status points needed to raise a stat, as shown in the window.
pub fn raise_cost(stat: u8) -> u8 {
    1 + stat.div_ceil(10)
}

pub fn attack_range(cells: u16) -> Bytes {
    Writer::fixed(0x013a).u16(cells).finish()
}

pub fn skills_empty() -> Bytes {
    Writer::variable(0x010f).finish()
}

pub fn hotkeys_empty(tab: u16) -> Bytes {
    Writer::fixed(0x0b20).u8(0).u16(tab).zeros(38 * 7).finish()
}

pub fn map_property_normal() -> Bytes {
    Writer::fixed(0x099b).u16(0).u32(0x600).finish()
}

pub fn tick(now: u32) -> Bytes {
    Writer::fixed(0x007f).u32(now).finish()
}

pub fn walk_accepted(tick: u32, from: Pos, to: Pos) -> Bytes {
    Writer::fixed(0x0087).u32(tick).raw(&encode_move(from, to)).finish()
}

#[derive(Debug, Clone, Copy)]
pub enum Look {
    /// Standing in view.
    Idle {
        pos: Pos,
        dir: u8,
    },
    /// Just appeared on the map.
    Spawn {
        pos: Pos,
        dir: u8,
    },
    Walk {
        from: Pos,
        to: Pos,
        tick: u32,
    },
}

pub fn player(c: &Character, head_dir: u16, sitting: bool, look: Look) -> Bytes {
    unit(
        &Unit {
            kind: 0,
            id: c.account_id,
            char_id: c.id,
            speed: c.speed,
            job: c.job,
            hair_style: c.hair_style,
            hair_color: c.hair_color,
            clothes_color: c.clothes_color,
            head_dir,
            male: c.male,
            size: 5,
            level: c.base_level,
            body: c.job,
            name: &c.name,
            weapon: c.weapon,
            shield: c.shield,
            head_top: c.head_top,
            head_mid: c.head_mid,
            head_low: c.head_low,
            state: (c.body_state, c.health_state, c.effect_state),
            guild: (c.guild, c.emblem),
            sitting,
            ..Unit::default()
        },
        look,
    )
}

const WARP_SPRITE: u16 = 45;

pub fn warp_portal(id: u32, name: &[u8], pos: Pos) -> Bytes {
    let portal = Unit { kind: 6, id, speed: 200, job: WARP_SPRITE, name, ..Unit::default() };
    unit(&portal, Look::Idle { pos, dir: 0 })
}

#[derive(Default)]
pub(crate) struct Unit<'a> {
    pub kind: u8,
    pub id: u32,
    pub char_id: u32,
    pub speed: u16,
    pub job: u16,
    pub hair_style: u16,
    pub hair_color: u16,
    pub clothes_color: u16,
    pub head_dir: u16,
    pub male: bool,
    pub size: u8,
    pub level: u16,
    pub body: u16,
    pub name: &'a [u8],
    pub weapon: u32,
    pub shield: u32,
    pub head_top: u16,
    pub head_mid: u16,
    pub head_low: u16,
    pub robe: u16,
    pub state: (u16, u16, u32),
    /// The number of the guild and of its emblem.
    pub guild: (u32, u16),
    pub sitting: bool,
    pub hp: Option<(u32, u32)>,
    pub boss: bool,
}

pub(crate) fn unit(u: &Unit<'_>, look: Look) -> Bytes {
    let id = match look {
        Look::Idle { .. } => 0x09ff,
        Look::Spawn { .. } => 0x09fe,
        Look::Walk { .. } => 0x09fd,
    };
    Writer::variable(id)
        .u8(u.kind)
        .u32(u.id)
        .u32(u.char_id)
        .u16(u.speed)
        .u16(u.state.0)
        .u16(u.state.1)
        .u32(u.state.2)
        .u16(u.job)
        .u16(u.hair_style)
        .u32(u.weapon)
        .u32(u.shield)
        .u16(u.head_low)
        .with(|w| match look {
            Look::Walk { tick, .. } => w.u32(tick),
            _ => w,
        })
        .u16(u.head_top)
        .u16(u.head_mid)
        .u16(u.hair_color)
        .u16(u.clothes_color)
        .u16(u.head_dir)
        .u16(u.robe)
        .u32(u.guild.0)
        .u16(u.guild.1)
        .zeros(2 + 4 + 1) // honor, virtue, pk
        .u8(u.male.into())
        .with(|w| match look {
            Look::Idle { pos, dir } | Look::Spawn { pos, dir } => w.raw(&encode_pos(pos, dir)),
            Look::Walk { from, to, .. } => w.raw(&encode_move(from, to)),
        })
        .raw(&[u.size, u.size])
        .with(|w| match look {
            Look::Idle { .. } => w.u8(if u.sitting { 2 } else { 0 }),
            _ => w,
        })
        .u16(u.level)
        .u16(0) // font
        .u32(u.hp.map_or(NO_HP_BAR, |(_, max)| max))
        .u32(u.hp.map_or(NO_HP_BAR, |(now, _)| now))
        .u8(u.boss.into())
        .u16(u.body)
        .text(u.name, NAME_LEN)
        .finish()
}

pub fn vanish(id: u32, how: Vanish) -> Bytes {
    Writer::fixed(0x0080).u32(id).u8(how as u8).finish()
}

/// Ends a walk early, at this cell.
pub fn stopped(id: u32, pos: Pos) -> Bytes {
    Writer::fixed(0x0088).u32(id).u16(pos.x).u16(pos.y).finish()
}

pub fn turned(id: u32, head: u16, body: u8) -> Bytes {
    Writer::fixed(0x009c).u32(id).u16(head).u8(body).finish()
}

pub fn chat_from(id: u32, text: &[u8]) -> Bytes {
    Writer::variable(0x008d).u32(id).raw(text).u8(0).finish()
}

/// The speaker's own copy; also used for server messages.
pub fn chat_own(text: &[u8]) -> Bytes {
    Writer::variable(0x008e).raw(text).u8(0).finish()
}

pub fn player_name(id: u32, name: &[u8]) -> Bytes {
    Writer::fixed(0x0a30)
        .u32(id)
        .text(name, NAME_LEN)
        .zeros(NAME_LEN * 3 + 4) // party, guild, position, title
        .finish()
}

pub fn back_to_char_select() -> Bytes {
    Writer::fixed(0x00b3).u8(1).finish()
}

pub fn quit_accepted() -> Bytes {
    Writer::fixed(0x018b).u16(0).finish()
}
