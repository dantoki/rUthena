//! Map coordinates packed into 3 bytes (position) or 6 bytes (movement).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Pos {
    pub x: u16,
    pub y: u16,
}

impl Pos {
    pub const fn new(x: u16, y: u16) -> Self {
        Self { x, y }
    }
}

pub fn encode_pos(p: Pos, dir: u8) -> [u8; 3] {
    [(p.x >> 2) as u8, ((p.x << 6) | ((p.y >> 4) & 0x3f)) as u8, ((p.y << 4) as u8) | (dir & 0x0f)]
}

pub fn decode_pos(b: [u8; 3]) -> (Pos, u8) {
    let [a, b, c] = b.map(u16::from);
    (Pos::new((a << 2) | (b >> 6), ((b & 0x3f) << 4) | (c >> 4)), (c & 0x0f) as u8)
}

/// Sub-cell offsets are always 8, the middle of the cell.
pub fn encode_move(from: Pos, to: Pos) -> [u8; 6] {
    [
        (from.x >> 2) as u8,
        ((from.x << 6) | ((from.y >> 4) & 0x3f)) as u8,
        ((from.y << 4) | ((to.x >> 6) & 0x0f)) as u8,
        ((to.x << 2) | ((to.y >> 8) & 0x03)) as u8,
        to.y as u8,
        0x88,
    ]
}

pub fn decode_move(b: [u8; 6]) -> (Pos, Pos) {
    let [a, b, c, d, e, _] = b.map(u16::from);
    (
        Pos::new((a << 2) | (b >> 6), ((b & 0x3f) << 4) | (c >> 4)),
        Pos::new(((c & 0x0f) << 6) | (d >> 2), ((d & 0x03) << 8) | e),
    )
}
