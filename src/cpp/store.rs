//! What rules hold on to: structs, lists, maps and texts, laid out the way
//! rAthena's headers declare them.
//!
//! There are three places. `Fixed` holds the tables that all maps share,
//! `Live` what belongs to one map, and `Temp` what a running rule made; the
//! last one is emptied when the rule is done.

use std::collections::HashMap;
use std::sync::Arc;

use crate::ast::Ty;
use crate::names::Sym;
use crate::vm::Value;

pub type TypeId = u32;

/// What a variable, field or list entry can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Pointers, enums, and types nothing is known about.
    Any,
    Num(Ty),
    /// A bit field: how many bits and whether it has a sign.
    Bits(u8, bool),
    Text,
    /// A text with room for as many bytes as the constant with this number says.
    Chars(u32),
    Record(Sym),
    List(TypeId),
    /// A list whose length is the constant with this number.
    Sized(TypeId, u32),
    /// `std::set`, a list that keeps its order.
    Set(TypeId),
    Map(TypeId, Order),
}

/// How the entries of a map are sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Order {
    /// `std::unordered_map`: C++ promises none, here it is that of insertion.
    #[default]
    None,
    Number,
    /// Numbers of 64 bits without a sign.
    Unsigned,
    Text,
}

/// Type 0 is always [`Kind::Any`].
pub const ANY: TypeId = 0;

#[derive(Debug, Default)]
pub struct Types {
    pub kinds: Vec<Kind>,
    ids: HashMap<Kind, TypeId, Plain>,
    /// Filled when the constants are known.
    pub lengths: Vec<u32>,
    pub layouts: Vec<Layout>,
    pub by_class: HashMap<Sym, u32, Plain>,
}

#[derive(Debug, Default)]
pub struct Layout {
    pub class: Sym,
    pub fields: Vec<(Sym, TypeId)>,
    pub index: HashMap<Sym, u16, Plain>,
    /// The number of the field in the host's list, plus one, if its value
    /// is kept by the host and not here.
    pub hosted: Vec<u16>,
}

/// Names are small numbers already; mixing the bits a little is enough.
#[derive(Debug, Clone, Copy, Default)]
pub struct Plain(u64);

impl std::hash::BuildHasher for Plain {
    type Hasher = Self;
    fn build_hasher(&self) -> Self {
        Self(0)
    }
}

impl std::hash::Hasher for Plain {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }
    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }
    fn write_i64(&mut self, value: i64) {
        self.write_u64(value as u64);
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Types {
    pub fn new() -> Self {
        let mut types = Self::default();
        types.add(Kind::Any);
        types
    }

    pub fn add(&mut self, kind: Kind) -> TypeId {
        *self.ids.entry(kind).or_insert_with(|| {
            self.kinds.push(kind);
            self.kinds.len() as TypeId - 1
        })
    }

    pub fn kind(&self, ty: TypeId) -> Kind {
        self.kinds[ty as usize]
    }

    /// Whether values of this type are part of what holds them.
    pub fn inside(&self, ty: TypeId) -> bool {
        !matches!(self.kind(ty), Kind::Any | Kind::Num(_) | Kind::Bits(..))
    }

    pub fn layout(&self, class: Sym) -> Option<u32> {
        self.by_class.get(&class).copied()
    }

    /// The start value of a type that is not [`inside`](Self::inside).
    pub fn start(&self, ty: TypeId) -> Value {
        match self.kind(ty) {
            Kind::Num(Ty::Float | Ty::Single) => Value::Float(0.0),
            Kind::Num(_) | Kind::Bits(..) => Value::Int(0),
            _ => Value::Null,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Fixed,
    Live,
    Temp,
}

/// A struct, list, map or text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Obj {
    /// The place in the top two bits, then the slot.
    packed: u32,
    /// Changes when the slot is used again, so that old references to it
    /// are noticed.
    age: u32,
}

impl Obj {
    fn new(place: Place, at: u32, age: u32) -> Self {
        assert!(at < 1 << 30, "too many objects");
        Self { packed: (place as u32) << 30 | at, age }
    }

    pub fn place(self) -> Place {
        match self.packed >> 30 {
            0 => Place::Fixed,
            1 => Place::Live,
            _ => Place::Temp,
        }
    }

    /// A number no other object has at the same time.
    pub fn identity(self) -> i64 {
        i64::from(self.age & 0x3fff_ffff) << 32 | 1 << 62 | i64::from(self.packed)
    }

    pub(crate) fn at(self) -> usize {
        (self.packed & ((1 << 30) - 1)) as usize
    }
}

#[derive(Debug, Clone, Default)]
pub enum Node {
    #[default]
    Free,
    Record {
        layout: u32,
        values: Box<[Value]>,
    },
    /// Something without a declaration.
    Loose(Vec<(Sym, Value)>),
    List {
        of: TypeId,
        values: Vec<Value>,
    },
    /// Boxed, since maps are rare and would make every other node larger.
    Map(Box<Map>),
    Text(String),
    /// A `va_list` and how far it was read.
    Args(Vec<Value>, u32),
    /// A buffer of bytes seen as numbers of `width` bytes, each at any place.
    Wide {
        list: Obj,
        start: u32,
        width: u8,
    },
}

impl Node {
    fn each_value(&self, mut act: impl FnMut(&Value)) {
        match self {
            Self::Record { values, .. } => values.iter().for_each(act),
            Self::List { values, .. } | Self::Args(values, _) => values.iter().for_each(act),
            Self::Loose(fields) => fields.iter().for_each(|f| act(&f.1)),
            Self::Map(map) => map.entries.iter().for_each(|e| act(&e.1)),
            Self::Text(_) | Self::Free | Self::Wide { .. } => {}
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Map {
    pub of: TypeId,
    order: Order,
    pub entries: Vec<(i64, Value)>,
    /// What the keys stand for if they are texts.
    pub texts: HashMap<i64, Box<str>, Plain>,
    /// Only for large ones; few entries are found faster one by one.
    index: HashMap<i64, u32, Plain>,
}

const SMALL: usize = 24;

impl Map {
    pub fn new(of: TypeId, order: Order) -> Self {
        Self { of, order, ..Self::default() }
    }

    /// An empty one of the same kind.
    pub fn like(other: &Self) -> Self {
        Self::new(other.of, other.order)
    }

    /// Where a key is or belongs in a sorted map.
    fn sorted(&self, key: i64) -> Result<usize, usize> {
        match self.order {
            Order::Unsigned => self.entries.binary_search_by_key(&(key as u64), |e| e.0 as u64),
            Order::Text => {
                let text = |key: i64| self.texts.get(&key).map_or("", |t| &**t);
                self.entries.binary_search_by(|e| text(e.0).cmp(text(key)))
            }
            _ => self.entries.binary_search_by_key(&key, |e| e.0),
        }
    }

    pub fn find(&self, key: i64) -> Option<usize> {
        if matches!(self.order, Order::Number | Order::Unsigned) {
            self.sorted(key).ok()
        } else if self.entries.len() <= SMALL {
            self.entries.iter().position(|e| e.0 == key)
        } else {
            self.index.get(&key).map(|i| *i as usize)
        }
    }

    /// The text of a key has to be in `texts` already.
    pub fn insert(&mut self, key: i64, value: Value) -> usize {
        if let Some(at) = self.find(key) {
            self.entries[at].1 = value;
            return at;
        }
        if self.order != Order::None {
            let at = self.sorted(key).unwrap_or_else(|at| at);
            self.entries.insert(at, (key, value));
            if self.order == Order::Text {
                self.sort_out();
            }
            return at;
        }
        self.entries.push((key, value));
        if self.entries.len() == SMALL + 1 {
            self.sort_out();
        } else if self.entries.len() > SMALL {
            self.index.insert(key, self.entries.len() as u32 - 1);
        }
        self.entries.len() - 1
    }

    pub fn remove(&mut self, at: usize) {
        self.entries.remove(at);
        self.sort_out();
    }

    /// Makes the index anew.
    fn sort_out(&mut self) {
        self.index.clear();
        if self.entries.len() > SMALL && matches!(self.order, Order::None | Order::Text) {
            self.index = self.entries.iter().enumerate().map(|(i, e)| (e.0, i as u32)).collect();
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
        self.texts.clear();
    }
}

#[derive(Debug, Clone, Default)]
pub struct Slot {
    age: u32,
    /// Which unit it is a part of; given on to everything inside it.
    pub owner: u32,
    marked: bool,
    /// A list without a length, which grows when it is used.
    pub open: bool,
    /// A `std::set`.
    pub sorted: bool,
    pub node: Node,
}

#[derive(Default)]
pub struct Store {
    fixed: Arc<Vec<Slot>>,
    live: Vec<Slot>,
    free: Vec<u32>,
    temp: Vec<Slot>,
    /// Numbers in tables that rules count up, like what a group of items has
    /// given out. Each map has its own.
    own: HashMap<u32, Slot, Plain>,
    /// One bit for each table entry in `own`; empty as long as that is.
    owned: Vec<u64>,
}

impl Store {
    pub fn with_tables(tables: Arc<Vec<Slot>>) -> Self {
        Self { fixed: tables, ..Self::default() }
    }

    /// Makes everything that is live a table for all maps.
    pub fn into_tables(mut self, globals: &mut HashMap<u32, Value, Plain>) -> Arc<Vec<Slot>> {
        let fix = |value: &mut Value| {
            if let Value::Obj(obj) | Value::Iter(obj, _) | Value::Field(obj, _) = value {
                *obj = Obj::new(Place::Fixed, obj.at() as u32, 0);
            }
        };
        for slot in &mut self.live {
            slot.age = 0;
            match &mut slot.node {
                Node::Record { values, .. } => values.iter_mut().for_each(fix),
                Node::List { values, .. } | Node::Args(values, _) => values.iter_mut().for_each(fix),
                Node::Loose(fields) => fields.iter_mut().for_each(|f| fix(&mut f.1)),
                Node::Map(map) => map.entries.iter_mut().for_each(|e| fix(&mut e.1)),
                Node::Text(_) | Node::Free | Node::Wide { .. } => {}
            }
        }
        globals.values_mut().for_each(fix);
        Arc::new(self.live)
    }

    pub fn add(&mut self, place: Place, owner: u32, node: Node) -> Obj {
        if place != Place::Temp {
            if let Some(at) = self.free.pop() {
                let slot = &mut self.live[at as usize];
                (slot.owner, slot.node, slot.open, slot.sorted) = (owner, node, false, false);
                return Obj::new(Place::Live, at, slot.age);
            }
            self.live.push(Slot { owner, node, ..Slot::default() });
            return Obj::new(Place::Live, self.live.len() as u32 - 1, 0);
        }
        self.temp.push(Slot { owner, node, ..Slot::default() });
        Obj::new(place, self.temp.len() as u32 - 1, 0)
    }

    pub fn slot(&self, obj: Obj) -> Option<&Slot> {
        let list = match obj.place() {
            Place::Fixed => {
                let at = obj.at();
                if self.owned.get(at / 64).is_some_and(|bits| bits >> (at % 64) & 1 != 0) {
                    return self.own.get(&(at as u32));
                }
                &self.fixed
            }
            Place::Live => &self.live,
            Place::Temp => &self.temp,
        };
        list.get(obj.at()).filter(|s| s.age == obj.age)
    }

    pub fn node(&self, obj: Obj) -> Option<&Node> {
        self.slot(obj).map(|s| &s.node).filter(|n| !matches!(n, Node::Free))
    }

    /// This map's own copy of an entry in a table.
    fn own_node(&mut self, obj: Obj) -> Option<&mut Node> {
        let at = obj.at();
        if obj.place() != Place::Fixed || at >= self.fixed.len() {
            return None;
        }
        if self.owned.is_empty() {
            self.owned = vec![0; self.fixed.len().div_ceil(64)];
        }
        let fixed = &self.fixed[at];
        let slot = self.own.entry(at as u32).or_insert_with(|| fixed.clone());
        self.owned[at / 64] |= 1 << (at % 64);
        Some(&mut slot.node)
    }

    /// This map's own copy of a whole table, to add or remove entries.
    pub fn own_map(&mut self, obj: Obj) -> Option<&mut Map> {
        if obj.place() != Place::Fixed {
            return None;
        }
        if !matches!(self.node(obj), Some(Node::Map(_))) {
            return None;
        }
        match self.own_node(obj) {
            Some(Node::Map(map)) => Some(map),
            _ => None,
        }
    }

    /// The same for a struct without a class.
    pub fn set_loose_in_table(&mut self, obj: Obj, name: Sym, value: i64) -> bool {
        let Some(Node::Loose(fields)) = self.own_node(obj) else { return false };
        match fields.iter_mut().find(|f| f.0 == name) {
            Some(field) => field.1 = Value::Int(value),
            None => fields.push((name, Value::Int(value))),
        }
        true
    }

    /// Changes a number in a table for this map only.
    pub fn set_in_table(&mut self, obj: Obj, field: usize, value: i64) -> bool {
        let Some(node) = self.own_node(obj) else { return false };
        match node {
            Node::Record { values, .. } => {
                values[field] = Value::Int(value);
                true
            }
            Node::List { values, .. } if field < values.len() => {
                values[field] = Value::Int(value);
                true
            }
            _ => false,
        }
    }

    /// To change it. Of an entry in a table, the map gets its own copy.
    pub fn node_mut(&mut self, obj: Obj) -> Option<&mut Node> {
        let list = match obj.place() {
            Place::Fixed => return self.own_node(obj),
            Place::Live => &mut self.live,
            Place::Temp => &mut self.temp,
        };
        let slot = list.get_mut(obj.at()).filter(|s| s.age == obj.age)?;
        (!matches!(slot.node, Node::Free)).then_some(&mut slot.node)
    }

    /// What is special about a new list.
    pub fn set_kind(&mut self, obj: Obj, open: bool, sorted: bool) {
        let list = match obj.place() {
            Place::Fixed => return,
            Place::Live => &mut self.live,
            Place::Temp => &mut self.temp,
        };
        if let Some(slot) = list.get_mut(obj.at()) {
            (slot.open, slot.sorted) = (open, sorted);
        }
    }

    pub fn set_owner(&mut self, obj: Obj, owner: u32) {
        if obj.place() == Place::Live
            && let Some(slot) = self.live.get_mut(obj.at())
        {
            slot.owner = owner;
        }
    }

    pub fn remove(&mut self, obj: Obj) {
        if obj.place() == Place::Live && self.node(obj).is_some() {
            self.drop_slot(obj.at() as u32);
        }
    }

    fn drop_slot(&mut self, at: u32) {
        let slot = &mut self.live[at as usize];
        slot.node = Node::Free;
        slot.age += 1;
        self.free.push(at);
    }

    pub fn clear_temp(&mut self) {
        self.temp.clear();
    }

    /// How many temporary objects there are, for [`cut_temp`](Self::cut_temp).
    pub fn temp_count(&self) -> usize {
        self.temp.len()
    }

    /// Drops the temporary objects made since then.
    pub fn cut_temp(&mut self, count: usize) {
        self.temp.truncate(count);
    }

    pub fn live_count(&self) -> usize {
        self.live.len() - self.free.len()
    }

    /// Frees what cannot be reached from `roots` any more.
    pub fn collect(&mut self, roots: impl Iterator<Item = Value>) {
        let mut open: Vec<u32> = Vec::new();
        let live = &mut self.live;
        let reach = |live: &mut Vec<Slot>, open: &mut Vec<u32>, value: &Value| {
            if let Value::Obj(obj) | Value::Iter(obj, _) = value
                && obj.place() == Place::Live
                && let Some(slot) = live.get_mut(obj.at())
                && slot.age == obj.age
                && !slot.marked
            {
                slot.marked = true;
                open.push(obj.at() as u32);
            }
        };
        roots.for_each(|v| reach(live, &mut open, &v));
        for slot in self.own.values() {
            slot.node.each_value(|v| reach(live, &mut open, v));
        }
        while let Some(at) = open.pop() {
            let node = std::mem::take(&mut live[at as usize].node);
            node.each_value(|v| reach(live, &mut open, v));
            live[at as usize].node = node;
        }
        for at in 0..self.live.len() {
            let slot = &mut self.live[at];
            if !std::mem::take(&mut slot.marked) && !matches!(slot.node, Node::Free) {
                self.drop_slot(at as u32);
            }
        }
    }
}
