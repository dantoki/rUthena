//! Structs as the bytes a client sees. Packets have no gaps between their
//! fields, and that is the only place where the size of something matters.

use crate::ast::{Expr, Ty};
use crate::names::Sym;
use crate::program::Program;
use crate::store::{Kind, Node, Obj, Place, TypeId};
use crate::vm::{END, Frame, Tail, Value, View};
use crate::{Error, Host, Result};

/// Views of a buffer that a rule can use as lists at the same time.
const MOST_VIEWS: usize = 64;

/// A text of the rules has one character per byte, whatever the alphabet of
/// the client is.
pub fn text_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| *b as char).collect()
}

pub fn bytes_of(text: &str) -> Vec<u8> {
    if text.is_ascii() {
        return text.as_bytes().to_vec();
    }
    let mut out = Vec::with_capacity(text.len());
    for char in text.chars() {
        match u8::try_from(char as u32) {
            Ok(byte) => out.push(byte),
            Err(_) => out.extend_from_slice(char.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out
}

/// The first `count` characters.
pub(crate) fn cut(text: &mut String, count: usize) {
    if let Some((end, _)) = text.char_indices().nth(count) {
        text.truncate(end);
    }
}

pub(crate) fn length(text: &str) -> usize {
    if text.is_ascii() { text.len() } else { text.chars().count() }
}

const POINTER: u32 = 8;

fn width(ty: Ty) -> u32 {
    match ty {
        Ty::Bool => 1,
        Ty::Int(bits, _) => u32::from(bits / 8),
        Ty::Single | Ty::Any => 4,
        Ty::Float => 8,
    }
}

impl Program {
    pub(crate) fn size(&self, ty: TypeId) -> u32 {
        match self.types.kind(ty) {
            Kind::Any => 4,
            Kind::Num(ty) => width(ty),
            Kind::Bits(bits, _) => u32::from(bits.div_ceil(8)),
            Kind::Text => 32,
            Kind::Chars(length) => self.types.lengths[length as usize],
            Kind::Sized(of, length) => self.size(of) * self.types.lengths[length as usize],
            Kind::List(_) | Kind::Set(_) | Kind::Map(..) => POINTER,
            Kind::Record(class) => match self.types.layout(class) {
                Some(layout) => self.size_of_fields(layout),
                None => POINTER,
            },
        }
    }

    fn size_of_fields(&self, layout: u32) -> u32 {
        let (mut size, mut bits) = (0, 0);
        for (_, ty) in &self.types.layouts[layout as usize].fields {
            if let Kind::Bits(count, _) = self.types.kind(*ty) {
                bits += u32::from(count);
            } else {
                size += std::mem::take(&mut bits).div_ceil(8) + self.size(*ty);
            }
        }
        size + bits.div_ceil(8)
    }

    /// `sizeof` of a value, without making anything that is not there yet.
    pub(crate) fn size_of<H: Host>(&self, host: &mut H, frame: Frame, expr: &Expr) -> Result<u32> {
        match expr {
            Expr::Index(on, _) => {
                let on = self.evaluate(host, frame, on)?;
                if let Value::Obj(obj) | Value::Iter(obj, _) = on {
                    match host.state().store.node(obj) {
                        Some(Node::List { of, .. }) => return Ok(self.size(*of)),
                        Some(Node::Text(_)) => return Ok(1),
                        _ => {}
                    }
                }
                return Ok(4);
            }
            Expr::Field(on, name) => {
                let on = self.evaluate(host, frame, on)?;
                let on = if let Value::Iter(..) = on { self.load(host, on)? } else { on };
                if let Value::Obj(obj) = on
                    && let Some(Node::Record { layout, .. }) = host.state().store.node(obj)
                    && let Some(at) = self.types.layouts[*layout as usize].index.get(name)
                {
                    return Ok(self.size(self.types.layouts[*layout as usize].fields[*at as usize].1));
                }
            }
            Expr::Name(name) => {
                if let Some(size @ 1..) = self.type_of_global(*name).map(|ty| self.size(ty)) {
                    return Ok(size);
                }
            }
            _ => {}
        }
        let value = self.evaluate(host, frame, expr)?;
        let Value::Obj(obj) = value else { return Ok(4) };
        Ok(match host.state().store.node(obj) {
            Some(Node::List { of, values }) => self.size(*of) * values.len() as u32,
            Some(Node::Record { layout, .. }) => self.size_of_fields(*layout),
            // Only used as a limit for texts.
            Some(Node::Text(_)) => 256,
            _ => POINTER,
        })
    }

    /// The first `length` bytes of a struct or buffer.
    pub fn bytes<H: Host>(&self, host: &mut H, value: Value, length: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(length.min(1 << 16));
        match value {
            // `&number`
            Value::Local(_) | Value::Field(..) => {
                let number = self.load(host, value)?;
                self.write_bytes(host, crate::store::ANY, number, length, &mut out)?;
                if let Value::Int(number) = number {
                    out = number.to_le_bytes()[..length.min(8)].to_vec();
                }
            }
            Value::Iter(list, start) => {
                if start != END
                    && let Some(values) = host.state().list(list)
                {
                    let values = values.iter().skip(start as usize).take(length);
                    out.extend(values.map(|v| v.int().unwrap_or(0) as u8));
                }
            }
            value => {
                self.write_bytes(host, crate::store::ANY, value, length, &mut out)?;
                self.write_tail(host, value, length, &mut out)?;
            }
        }
        out.resize(length, 0);
        Ok(out)
    }

    /// The buffer behind a struct that a packet goes on in.
    pub(crate) fn tail<H: Host>(&self, host: &mut H, record: Obj) -> Obj {
        if let Some(tail) = host.state().tails.iter().find(|t| t.record == record) {
            return tail.buffer;
        }
        let byte = |k: &Kind| matches!(k, Kind::Num(Ty::Int(8, false)));
        let of = self.types.kinds.iter().position(byte).unwrap_or_default() as u32;
        let buffer = host.state().store.add(Place::Temp, 0, Node::List { of, values: Vec::new() });
        host.state().tails.push(Tail { record, buffer, parts: Vec::new() });
        buffer
    }

    fn write_tail<H: Host>(&self, host: &mut H, value: Value, end: usize, out: &mut Vec<u8>) -> Result<()> {
        let Some(tail) = host.state().tails.iter().find(|t| Value::Obj(t.record) == value) else { return Ok(()) };
        let (buffer, parts) = (tail.buffer, tail.parts.clone());
        let own = out.len();
        let behind = host.state().list(buffer).map_or(&[][..], |v| v).iter().take(end).skip(own);
        out.extend(behind.map(|v| v.int().unwrap_or(0) as u8));
        for (at, part) in parts {
            let mut bytes = Vec::new();
            self.write_bytes(host, crate::store::ANY, Value::Obj(part), end, &mut bytes)?;
            let at = at as usize;
            if out.len() < at + bytes.len() {
                out.resize(at + bytes.len(), 0);
            }
            out[at..at + bytes.len()].copy_from_slice(&bytes);
        }
        Ok(())
    }

    fn write_bytes<H: Host>(
        &self,
        host: &mut H,
        ty: TypeId,
        value: Value,
        end: usize,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        if out.len() >= end {
            return Ok(());
        }
        let start = out.len();
        let Value::Obj(obj) = value else {
            let size = self.size(ty) as usize;
            if let (Kind::Num(Ty::Single), Value::Float(value)) = (self.types.kind(ty), value) {
                out.extend_from_slice(&(value as f32).to_le_bytes());
            } else if let (Kind::Num(Ty::Float), Value::Float(value)) = (self.types.kind(ty), value) {
                out.extend_from_slice(&value.to_le_bytes());
            } else if let Kind::Chars(_) | Kind::Text = self.types.kind(ty) {
                out.extend(bytes_of(&self.string(host, value)?));
            } else if !matches!(value, Value::Null) {
                out.extend_from_slice(&value.int()?.to_le_bytes()[..size.min(8)]);
            }
            out.resize(start + size, 0);
            return Ok(());
        };
        match host.state().store.node(obj) {
            Some(Node::Text(text)) => {
                out.extend(bytes_of(text));
                if let Kind::Chars(_) = self.types.kind(ty)
                    && let size @ 1.. = self.size(ty) as usize
                {
                    out.resize(start + size, 0);
                }
            }
            Some(Node::List { of, values }) => {
                let (of, values) = (*of, values.clone());
                for value in values {
                    self.write_bytes(host, of, value, end, out)?;
                }
            }
            Some(Node::Record { layout, values }) => {
                let (layout, values) = (&self.types.layouts[*layout as usize], values.clone());
                // Bit fields next to each other share their bytes.
                let mut bits = Bits::default();
                for (field, value) in layout.fields.iter().zip(values) {
                    if let Kind::Bits(count, _) = self.types.kind(field.1) {
                        bits.push(out, value.int().unwrap_or(0) as u64, count);
                        continue;
                    }
                    bits.end(out);
                    self.write_bytes(host, field.1, value, end, out)?;
                }
                bits.end(out);
            }
            _ => return Err(Error::new("this has no bytes")),
        }
        Ok(())
    }

    /// `reinterpret_cast<struct*>(buffer)`: a struct with what the buffer
    /// says. Later changes do not reach the buffer.
    pub(crate) fn view<H: Host>(&self, host: &mut H, class: Sym, value: Value) -> Result<Value> {
        let (list, start) = match value {
            Value::Obj(list) => (list, 0),
            Value::Iter(list, start) => (list, start),
            _ => return Ok(value),
        };
        let Some(layout) = self.types.layout(class) else { return Ok(value) };
        let size = self.size_of_fields(layout);
        // Only a list at the end has all that follows.
        let open = self.types.layouts[layout as usize].fields.last().is_some_and(|f| match self.types.kind(f.1) {
            Kind::Num(_) | Kind::Bits(..) => false,
            Kind::Chars(length) | Kind::Sized(_, length) => self.types.lengths[length as usize] == 0,
            _ => true,
        });
        let most = if open { usize::MAX } else { size as usize };
        let mut left = 0;
        let bytes: Vec<u8> = match host.state().store.node(list) {
            Some(Node::List { of, values }) if matches!(self.types.kind(*of), Kind::Num(Ty::Int(8, _))) => {
                left = values.len().saturating_sub(start as usize);
                values.iter().skip(start as usize).take(most).map(|v| v.int().unwrap_or(0) as u8).collect()
            }
            // `char buffer[100]`
            Some(Node::Text(text)) => bytes_of(text),
            _ => return Ok(value),
        };
        let made = self.make(host, class, Place::Temp, 0)?;
        let first = made.obj()?;
        self.read_record(host, first, &mut &bytes[..])?;
        if let Some(tail) = host.state().tails.iter_mut().find(|t| t.buffer == list) {
            tail.parts.push((start, first));
        }
        if size > 0 && !open && left >= 2 * size as usize {
            let views = &mut host.state().views;
            if views.len() >= MOST_VIEWS {
                views.remove(0);
            }
            views.push(View { first, class, list, start, size, others: Vec::new() });
        }
        Ok(made)
    }

    /// `entries[3]` where `entries` is a [`view`](Self::view): the buffer has
    /// several structs one after the other.
    pub(crate) fn view_beside<H: Host>(&self, host: &mut H, first: Obj, by: i64) -> Result<Value> {
        let find = |view: &&mut View| view.first == first;
        let none = || Error::new("this is not a list");
        let view = host.state().views.iter_mut().rfind(find).ok_or_else(none)?;
        if let Some((_, other)) = view.others.iter().find(|(at, _)| *at == by) {
            return Ok(Value::Obj(*other));
        }
        let (class, list) = (view.class, view.list);
        let start = u32::try_from(i64::from(view.start) + by * i64::from(view.size)).map_err(|_| none())?;
        let made = self.view(host, class, Value::Iter(list, start))?;
        if let Some(view) = host.state().views.iter_mut().rfind(find) {
            view.others.push((by, made.obj()?));
        }
        Ok(made)
    }

    fn read_record<H: Host>(&self, host: &mut H, record: Obj, bytes: &mut &[u8]) -> Result<()> {
        let Some(Node::Record { layout, .. }) = host.state().store.node(record) else { return Ok(()) };
        let mut bits = Bits::default();
        for (at, (_, ty)) in self.types.layouts[*layout as usize].fields.iter().enumerate() {
            let value = if let Kind::Bits(count, signed) = self.types.kind(*ty) {
                let value = bits.take(bytes, count);
                let shift = 64 - u32::from(count.clamp(1, 64));
                Value::Int(if signed { (value << shift) as i64 >> shift } else { value as i64 })
            } else {
                bits = Bits::default();
                self.read_value(host, *ty, bytes)?
            };
            if let Some(Node::Record { values, .. }) = host.state().store.node_mut(record) {
                values[at] = value;
            }
        }
        Ok(())
    }

    fn read_value<H: Host>(&self, host: &mut H, ty: TypeId, bytes: &mut &[u8]) -> Result<Value> {
        let size = self.size(ty) as usize;
        Ok(match self.types.kind(ty) {
            Kind::Num(Ty::Single) => Value::Float(f32::from_bits(take_number(bytes, Ty::Single) as u32).into()),
            Kind::Num(Ty::Float) => Value::Float(f64::from_bits(take_number(bytes, Ty::Float) as u64)),
            Kind::Num(number) => Value::Int(take_number(bytes, number)),
            Kind::Chars(_) | Kind::Text => {
                let part = take(bytes, if size == 0 { bytes.len() } else { size });
                let end = part.iter().position(|b| *b == 0).unwrap_or(part.len());
                self.new_text(host, text_of(&part[..end]))
            }
            Kind::Record(class) => {
                let made = self.make(host, class, Place::Temp, 0)?;
                self.read_record(host, made.obj()?, bytes)?;
                made
            }
            Kind::Sized(of, length) => {
                let mut values = Vec::new();
                let length = self.types.lengths[length as usize] as usize;
                let size = self.size(of) as usize;
                // Like in lists that nothing was written to yet.
                let plain = size > 0
                    && matches!(self.types.kind(of), Kind::Record(class) if !self.constructors.contains_key(&class));
                // One without a length takes what is left.
                while values.len() < length || length == 0 && !bytes.is_empty() {
                    if plain && bytes.get(..size).is_some_and(|b| b.iter().all(|b| *b == 0)) {
                        take(bytes, size);
                        values.push(Value::Null);
                        continue;
                    }
                    values.push(self.read_value(host, of, bytes)?);
                }
                Value::Obj(host.state().store.add(Place::Temp, 0, Node::List { of, values }))
            }
            _ => {
                take(bytes, size);
                self.types.start(ty)
            }
        })
    }

    /// `*(uint16*)(buffer + place)`, to read or to write.
    pub(crate) fn wide<H: Host>(&self, host: &mut H, buffer: Value, width: Value) -> Result<Value> {
        let (list, start) = match buffer {
            Value::Obj(list) => (list, 0),
            Value::Iter(list, END) => (list, self.count(host, list)?),
            Value::Iter(list, start) => (list, start),
            _ => return Err(Error::new("not a buffer")),
        };
        // A list of numbers has whole ones already.
        if let Some(Node::List { of, .. }) = host.state().store.node(list)
            && !matches!(self.types.kind(*of), Kind::Num(Ty::Int(8, _)))
        {
            return Ok(buffer);
        }
        let node = Node::Wide { list, start, width: width.int()? as u8 };
        Ok(Value::Obj(host.state().store.add(Place::Temp, 0, node)))
    }

    pub(crate) fn read_wide<H: Host>(&self, host: &mut H, list: Obj, at: usize, width: u8) -> i64 {
        let values = host.state().list(list).map_or(&[][..], |v| v);
        (0..usize::from(width).min(8)).fold(0, |sum, i| {
            let byte = values.get(at + i).and_then(|v| v.int().ok()).unwrap_or(0) as u8;
            sum | i64::from(byte) << (8 * i)
        })
    }

    /// A `char buffer[256]` starts as a text. One that takes numbers has bytes.
    pub(crate) fn text_to_bytes<H: Host>(&self, host: &mut H, list: Obj) {
        let byte = |k: &Kind| matches!(k, Kind::Num(Ty::Int(8, false)));
        let of = self.types.kinds.iter().position(byte).unwrap_or_default() as u32;
        if let Some(node @ Node::Text(_)) = host.state().store.node_mut(list) {
            let Node::Text(text) = node else { return };
            let values = bytes_of(text).into_iter().map(|b| Value::Int(b.into())).collect();
            *node = Node::List { of, values };
        }
    }

    /// Writes bytes into a buffer, which grows if needed.
    pub fn write_buffer<H: Host>(&self, host: &mut H, list: Obj, at: usize, bytes: &[u8]) -> Result<()> {
        const MOST: usize = 1 << 17;
        self.text_to_bytes(host, list);
        let Some(Node::List { values, .. }) = host.state().store.node_mut(list) else {
            return Err(Error::new("not a buffer"));
        };
        let end = at + bytes.len();
        if end > MOST {
            return Err(Error::new("a buffer is too long"));
        }
        if values.len() < end {
            values.resize(end, Value::Int(0));
        }
        for (place, byte) in values[at..end].iter_mut().zip(bytes) {
            *place = Value::Int((*byte).into());
        }
        Ok(())
    }

    /// Whether this is a place inside of a list of bytes.
    pub(crate) fn in_buffer<H: Host>(&self, host: &mut H, value: Value) -> Option<(Obj, usize)> {
        let (list, at) = match value {
            Value::Obj(list) => (list, Some(0)),
            Value::Iter(list, at) => (list, (at != END).then_some(at as usize)),
            _ => return None,
        };
        match host.state().store.node(list) {
            Some(Node::List { of, values }) if matches!(self.types.kind(*of), Kind::Num(Ty::Int(8, _))) => {
                Some((list, at.unwrap_or(values.len())))
            }
            _ => None,
        }
    }
}

/// Bit fields that share bytes, the first one in the lowest bits.
#[derive(Default)]
struct Bits {
    held: u128,
    count: u8,
}

impl Bits {
    fn push(&mut self, out: &mut Vec<u8>, value: u64, count: u8) {
        self.held |= (u128::from(value) & ((1 << count) - 1)) << self.count;
        self.count += count;
        while self.count >= 8 {
            self.shift_out(out);
        }
    }

    fn end(&mut self, out: &mut Vec<u8>) {
        if self.count > 0 {
            self.shift_out(out);
        }
    }

    fn shift_out(&mut self, out: &mut Vec<u8>) {
        out.push(self.held as u8);
        self.held >>= 8;
        self.count = self.count.saturating_sub(8);
    }

    fn take(&mut self, bytes: &mut &[u8], count: u8) -> u64 {
        while self.count < count {
            self.held |= u128::from(take(bytes, 1).first().copied().unwrap_or(0)) << self.count;
            self.count += 8;
        }
        let value = (self.held & ((1 << count) - 1)) as u64;
        self.held >>= count;
        self.count -= count;
        value
    }
}

fn take<'a>(bytes: &mut &'a [u8], count: usize) -> &'a [u8] {
    let (part, rest) = bytes.split_at(count.min(bytes.len()));
    *bytes = rest;
    part
}

fn take_number(bytes: &mut &[u8], ty: Ty) -> i64 {
    let part = take(bytes, width(ty) as usize);
    let sum = part.iter().enumerate().fold(0u64, |sum, (i, b)| sum | u64::from(*b) << (8 * i));
    match ty {
        Ty::Int(bits, true) if bits < 64 => {
            let shift = 64 - u32::from(bits);
            (sum << shift) as i64 >> shift
        }
        _ => sum as i64,
    }
}
