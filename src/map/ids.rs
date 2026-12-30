//! Tables with numbers the server gave out as their keys.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

pub type IdMap<V, K = u32> = HashMap<K, V, BuildHasherDefault<Ids>>;
pub type IdSet = HashSet<u32, BuildHasherDefault<Ids>>;

/// The standard one protects against keys that somebody chose to be slow.
/// Nobody chooses these, and in a crowd they are looked up millions of times
/// per second.
#[derive(Default)]
pub struct Ids(u64);

impl Hasher for Ids {
    fn finish(&self) -> u64 {
        // The table uses the lowest and the highest bits.
        self.0.rotate_left(26)
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|byte| self.write_u64((*byte).into()));
    }

    fn write_u8(&mut self, value: u8) {
        self.write_u64(value.into());
    }

    fn write_u16(&mut self, value: u16) {
        self.write_u64(value.into());
    }

    fn write_u32(&mut self, value: u32) {
        self.write_u64(value.into());
    }

    fn write_i64(&mut self, value: i64) {
        self.write_u64(value as u64);
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0xf135_7aea_2e62_a9c5);
    }
}
