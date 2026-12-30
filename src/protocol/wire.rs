//! Bounds-checked reading and writing of little-endian packet data.

use bytes::{Bytes, BytesMut};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("packet ended early")]
pub struct ShortPacket;

/// Reads fields in order. Running past the end is an error, never a panic.
pub struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { rest: data }
    }

    pub fn bytes(&mut self, len: usize) -> Result<&'a [u8], ShortPacket> {
        let (head, tail) = self.rest.split_at_checked(len).ok_or(ShortPacket)?;
        self.rest = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], ShortPacket> {
        let (head, tail) = self.rest.split_first_chunk::<N>().ok_or(ShortPacket)?;
        self.rest = tail;
        Ok(*head)
    }

    pub fn u8(&mut self) -> Result<u8, ShortPacket> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16, ShortPacket> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32, ShortPacket> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// A fixed-width field holding text that ends at the first zero byte.
    pub fn text(&mut self, width: usize) -> Result<&'a [u8], ShortPacket> {
        Ok(until_zero(self.bytes(width)?))
    }

    pub fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.rest)
    }
}

pub fn until_zero(data: &[u8]) -> &[u8] {
    data.split(|b| *b == 0).next().unwrap_or_default()
}

/// Builds one packet. Variable-length packets get their length on `finish`.
pub struct Writer {
    buf: BytesMut,
    variable: bool,
}

impl Writer {
    pub fn fixed(id: u16) -> Self {
        let mut buf = BytesMut::with_capacity(64);
        buf.extend_from_slice(&id.to_le_bytes());
        Self { buf, variable: false }
    }

    pub fn variable(id: u16) -> Self {
        let mut w = Self::fixed(id);
        w.variable = true;
        w.u16(0)
    }

    pub fn u8(mut self, v: u8) -> Self {
        self.buf.extend_from_slice(&[v]);
        self
    }

    pub fn u16(mut self, v: u16) -> Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(mut self, v: u32) -> Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u64(mut self, v: u64) -> Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn raw(mut self, data: &[u8]) -> Self {
        self.buf.extend_from_slice(data);
        self
    }

    pub fn zeros(mut self, len: usize) -> Self {
        self.buf.resize(self.buf.len() + len, 0);
        self
    }

    /// Fixed-width text, cut so that it always ends with a zero byte.
    pub fn text(self, text: &[u8], width: usize) -> Self {
        let text = until_zero(text);
        let len = text.len().min(width.saturating_sub(1));
        self.raw(&text[..len]).zeros(width - len)
    }

    pub fn with(self, f: impl FnOnce(Self) -> Self) -> Self {
        f(self)
    }

    pub fn finish(mut self) -> Bytes {
        if self.variable {
            let len = u16::try_from(self.buf.len()).expect("server packet exceeds 64 KiB");
            self.buf[2..4].copy_from_slice(&len.to_le_bytes());
        }
        self.buf.freeze()
    }
}
