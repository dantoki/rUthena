//! Wire format of the Ragnarok Online client dated 2025-07-16 (main branch).
//!
//! Layouts follow rAthena's packet structures and are checked in
//! `tests/reference.rs` against bytes recorded from a real rAthena server.

pub mod client;
pub mod frame;
pub mod play;
pub mod pos;
pub mod server;
pub mod wire;

pub use bytes::{Bytes, BytesMut};
pub use pos::Pos;

pub const CLIENT_DATE: u32 = 20250716;
pub const NAME_LEN: usize = 24;
pub const MAP_NAME_LEN: usize = 16;
