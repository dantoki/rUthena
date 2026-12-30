//! Packets sent by the client.

use crate::play::slot_of;
use crate::pos::{Pos, decode_pos};
use crate::wire::{Reader, ShortPacket, until_zero};

pub const KEEPALIVE_LOGIN: u16 = 0x0200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginRequest {
    Credentials {
        user: Vec<u8>,
        password: Vec<u8>,
    },
    /// Keep-alive or file hash; no answer needed.
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    pub account_id: u32,
    pub login_id1: u32,
    pub login_id2: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCharacter {
    pub name: Vec<u8>,
    pub slot: u8,
    pub hair_color: u16,
    pub hair_style: u16,
    pub job: u32,
    pub sex: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CharRequest {
    Enter(Ticket),
    Select {
        slot: u8,
    },
    Create(NewCharacter),
    List,
    DeleteReserve {
        char_id: u32,
    },
    Delete {
        char_id: u32,
        birth_date: Vec<u8>,
    },
    DeleteCancel {
        char_id: u32,
    },
    /// Digits as they were sent; see `pin_digits`.
    PinEnter([u8; 4]),
    PinNew([u8; 4]),
    PinChange {
        old: [u8; 4],
        new: [u8; 4],
    },
    PinWindow,
    Other(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapTicket {
    pub account_id: u32,
    pub char_id: u32,
    pub login_id1: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapRequest {
    Enter(MapTicket),
    Loaded,
    Tick,
    Walk(Pos),
    Turn {
        head: u16,
        body: u8,
    },
    /// Raw `Name : message` text.
    Chat(Vec<u8>),
    Name {
        id: u32,
    },
    Attack {
        target: u32,
        /// Keep attacking until told otherwise.
        repeat: bool,
    },
    Sit(bool),
    PickUp {
        id: u32,
    },
    /// Item positions are inventory slots from zero.
    Drop {
        slot: u16,
        amount: u16,
    },
    UseItem {
        slot: u16,
    },
    Equip {
        slot: u16,
        location: u32,
    },
    Unequip {
        slot: u16,
    },
    /// 13 (strength) to 18 (luck).
    RaiseStat {
        stat: u16,
        by: u8,
    },
    Emotion(u8),
    Npc {
        id: u32,
    },
    NpcNext {
        id: u32,
    },
    NpcClose {
        id: u32,
    },
    /// From one; 255 is cancel.
    NpcMenu {
        id: u32,
        choice: u8,
    },
    NpcNumber {
        id: u32,
        value: i32,
    },
    NpcText {
        id: u32,
        text: Vec<u8>,
    },
    ShopOpen {
        id: u32,
        sell: bool,
    },
    /// Item and amount.
    ShopBuy(Vec<(u32, u16)>),
    /// Slot and amount.
    ShopSell(Vec<(u16, u16)>),
    ProgressDone,
    Respawn,
    CharacterSelect,
    Quit,
    /// A packet that the imported rules handle.
    Other(Vec<u8>),
}

fn split(packet: &[u8]) -> Result<(u16, Reader<'_>), ShortPacket> {
    let mut r = Reader::new(packet);
    Ok((r.u16()?, r))
}

pub fn login(packet: &[u8]) -> Result<LoginRequest, ShortPacket> {
    let (id, mut r) = split(packet)?;
    Ok(match id {
        0x0064 => {
            r.u32()?;
            LoginRequest::Credentials { user: r.text(24)?.to_vec(), password: r.text(24)?.to_vec() }
        }
        // Token login: patched clients put the password in the token.
        0x0825 => {
            r.bytes(2 + 4 + 1)?;
            let user = r.text(24)?.to_vec();
            r.bytes(27 + 17 + 15)?;
            LoginRequest::Credentials { user, password: until_zero(r.rest()).to_vec() }
        }
        _ => LoginRequest::Ignored,
    })
}

pub fn character(packet: &[u8]) -> Result<CharRequest, ShortPacket> {
    let (id, mut r) = split(packet)?;
    Ok(match id {
        0x0065 => CharRequest::Enter(Ticket { account_id: r.u32()?, login_id1: r.u32()?, login_id2: r.u32()? }),
        0x0066 => CharRequest::Select { slot: r.u8()? },
        0x0a39 => CharRequest::Create(NewCharacter {
            name: r.text(24)?.to_vec(),
            slot: r.u8()?,
            hair_color: r.u16()?,
            hair_style: r.u16()?,
            job: r.u32()?,
            sex: r.u8()?,
        }),
        0x09a1 => CharRequest::List,
        0x0827 => CharRequest::DeleteReserve { char_id: r.u32()? },
        0x0829 => CharRequest::Delete { char_id: r.u32()?, birth_date: r.text(6)?.to_vec() },
        0x082b => CharRequest::DeleteCancel { char_id: r.u32()? },
        0x08b8 => CharRequest::PinEnter(pin(&mut r, true)?),
        0x08ba => CharRequest::PinNew(pin(&mut r, true)?),
        0x08be => CharRequest::PinChange { old: pin(&mut r, true)?, new: pin(&mut r, false)? },
        0x08c5 => CharRequest::PinWindow,
        other => CharRequest::Other(other),
    })
}

fn pin(r: &mut Reader<'_>, account_first: bool) -> Result<[u8; 4], ShortPacket> {
    if account_first {
        r.u32()?;
    }
    let digits = r.bytes(4)?;
    Ok([digits[0], digits[1], digits[2], digits[3]])
}

/// What each key of the client's PIN window stands for, which depends on the
/// number it was given last.
pub fn pin_keys(mut seed: u32) -> [u8; 10] {
    let mut keys = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
    for i in 1..10 {
        seed = seed.wrapping_mul(0x3498).wrapping_add(0x88_1234);
        keys.swap(i, seed as usize % (i + 1));
    }
    keys
}

/// The digits the player meant; `None` if there are others than digits.
pub fn pin_digits(sent: [u8; 4], seed: u32) -> Option<[u8; 4]> {
    let keys = pin_keys(seed);
    let digits = sent.map(|d| d.checked_sub(b'0').and_then(|d| keys.get(usize::from(d))).map(|d| d + b'0'));
    Some([digits[0]?, digits[1]?, digits[2]?, digits[3]?])
}

pub fn map(packet: &[u8]) -> Result<MapRequest, ShortPacket> {
    let (id, mut r) = split(packet)?;
    Ok(match id {
        0x0436 => MapRequest::Enter(MapTicket { account_id: r.u32()?, char_id: r.u32()?, login_id1: r.u32()? }),
        0x007d => MapRequest::Loaded,
        0x0360 => MapRequest::Tick,
        0x035f => {
            let b = r.bytes(3)?;
            MapRequest::Walk(decode_pos([b[0], b[1], b[2]]).0)
        }
        0x0361 => MapRequest::Turn { head: r.u16()?, body: r.u8()? },
        0x00f3 => {
            r.u16()?;
            MapRequest::Chat(until_zero(r.rest()).to_vec())
        }
        0x0437 => {
            let target = r.u32()?;
            match r.u8()? {
                0 => MapRequest::Attack { target, repeat: false },
                7 => MapRequest::Attack { target, repeat: true },
                2 => MapRequest::Sit(true),
                3 => MapRequest::Sit(false),
                _ => MapRequest::Other(packet.to_vec()),
            }
        }
        0x0362 => MapRequest::PickUp { id: r.u32()? },
        0x0363 => slot(r.u16()?, packet, r.u16()?, |slot, amount| MapRequest::Drop { slot, amount }),
        0x0439 => slot(r.u16()?, packet, (), |slot, ()| MapRequest::UseItem { slot }),
        0x0998 => slot(r.u16()?, packet, r.u32()?, |slot, location| MapRequest::Equip { slot, location }),
        0x00ab => slot(r.u16()?, packet, (), |slot, ()| MapRequest::Unequip { slot }),
        0x00bb => MapRequest::RaiseStat { stat: r.u16()?, by: r.u8()? },
        0x00bf => MapRequest::Emotion(r.u8()?),
        0x0090 => MapRequest::Npc { id: r.u32()? },
        0x00b9 => MapRequest::NpcNext { id: r.u32()? },
        0x0146 => MapRequest::NpcClose { id: r.u32()? },
        0x00b8 => MapRequest::NpcMenu { id: r.u32()?, choice: r.u8()? },
        0x0143 => MapRequest::NpcNumber { id: r.u32()?, value: r.u32()? as i32 },
        0x01d5 => {
            r.u16()?;
            MapRequest::NpcText { id: r.u32()?, text: until_zero(r.rest()).to_vec() }
        }
        0x00c5 => MapRequest::ShopOpen { id: r.u32()?, sell: r.u8()? != 0 },
        0x00c8 => {
            r.u16()?;
            let rows = r.rest().chunks_exact(6);
            MapRequest::ShopBuy(
                rows.map(|c| (u32::from_le_bytes([c[2], c[3], c[4], c[5]]), u16::from_le_bytes([c[0], c[1]])))
                    .collect(),
            )
        }
        0x00c9 => {
            r.u16()?;
            let rows = r.rest().chunks_exact(4).map(|c| (u16::from_le_bytes([c[0], c[1]]), [c[2], c[3]]));
            MapRequest::ShopSell(rows.filter_map(|(index, n)| Some((slot_of(index)?, u16::from_le_bytes(n)))).collect())
        }
        0x02f1 => MapRequest::ProgressDone,
        0x0368 => MapRequest::Name { id: r.u32()? },
        0x00b2 => match r.u8()? {
            0 => MapRequest::Respawn,
            1 => MapRequest::CharacterSelect,
            _ => MapRequest::Other(packet.to_vec()),
        },
        0x018a => MapRequest::Quit,
        _ => MapRequest::Other(packet.to_vec()),
    })
}

/// Requests about an inventory slot; numbers below the first slot are invalid.
fn slot<T>(index: u16, packet: &[u8], rest: T, make: impl FnOnce(u16, T) -> MapRequest) -> MapRequest {
    slot_of(index).map_or(MapRequest::Other(packet.to_vec()), |slot| make(slot, rest))
}
