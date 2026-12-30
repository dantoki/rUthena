//! Splits a TCP byte stream into packets using a table of known lengths.

use std::collections::HashMap;

use bytes::{Bytes, BytesMut};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Length {
    Fixed(usize),
    /// The length follows the id as a 16-bit number.
    Variable,
}

/// All of these leave the stream unusable, so the connection must be closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("unknown packet {0:#06x}")]
    Unknown(u16),
    #[error("packet {id:#06x} declares invalid length {len}")]
    BadLength { id: u16, len: usize },
}

/// No legitimate client packet comes close to this.
pub const MAX_CLIENT_PACKET: usize = 8 * 1024;

#[derive(Debug, Clone, Default)]
pub struct LengthTable(HashMap<u16, Length>);

impl LengthTable {
    pub fn new(entries: impl IntoIterator<Item = (u16, Length)>) -> Self {
        Self(entries.into_iter().collect())
    }

    pub fn login() -> Self {
        use Length::*;
        Self::new([(0x0064, Fixed(55)), (0x0200, Fixed(26)), (0x0204, Fixed(18)), (0x0825, Variable)])
    }

    pub fn character() -> Self {
        use Length::*;
        Self::new([
            (0x0065, Fixed(17)),
            (0x0066, Fixed(3)),
            (0x0187, Fixed(6)),
            (0x01fb, Fixed(56)),
            (0x028d, Fixed(34)),
            (0x0827, Fixed(6)),
            (0x0829, Fixed(12)),
            (0x082b, Fixed(6)),
            (0x0841, Fixed(4)),
            (0x08b8, Fixed(10)),
            (0x08ba, Fixed(10)),
            (0x08be, Fixed(14)),
            (0x08c5, Fixed(6)),
            (0x08d4, Fixed(8)),
            (0x08fc, Fixed(30)),
            (0x09a1, Fixed(2)),
            (0x0a39, Fixed(36)),
        ])
    }

    pub fn map() -> Self {
        let entries = include_str!("packets/map_20250716.txt").lines().filter(|l| !l.starts_with('#')).map(|l| {
            let (id, len) = l.split_once(' ').expect("packet table: two columns");
            let id = u16::from_str_radix(id, 16).expect("packet table: hex id");
            let len: i32 = len.trim().parse().expect("packet table: length");
            (id, usize::try_from(len).map_or(Length::Variable, Length::Fixed))
        });
        Self::new(entries)
    }

    /// Takes the next whole packet, or `None` when more data is needed.
    pub fn next(&self, buf: &mut BytesMut) -> Result<Option<Bytes>, FrameError> {
        let Some(id) = buf.first_chunk::<2>().map(|b| u16::from_le_bytes(*b)) else {
            return Ok(None);
        };
        let len = match self.0.get(&id) {
            None => return Err(FrameError::Unknown(id)),
            Some(Length::Fixed(len)) => *len,
            Some(Length::Variable) => {
                let Some(b) = buf.first_chunk::<4>() else {
                    return Ok(None);
                };
                let len = usize::from(u16::from_le_bytes([b[2], b[3]]));
                if !(4..=MAX_CLIENT_PACKET).contains(&len) {
                    return Err(FrameError::BadLength { id, len });
                }
                len
            }
        };
        Ok((buf.len() >= len).then(|| buf.split_to(len).freeze()))
    }
}
