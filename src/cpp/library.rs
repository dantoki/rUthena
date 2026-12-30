//! The parts of the C and C++ libraries, and of rAthena's `util`, that rules
//! use.

use crate::ast::{Op, Ty};
use crate::bytes::{bytes_of, cut, length};
use crate::names::Sym;
use crate::program::{Method, Program, fit};
use crate::scan::{Scanned, is_space, scan};
use crate::store::{ANY, Kind, Node, Obj, Place};
use crate::vm::{END, Value, binary, number};
use crate::{Error, Host, Result};

macro_rules! names {
    ($kind:ident { $($entry:ident: $($text:literal)|+),* $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum $kind { $($entry),* }
        impl $kind {
            pub const ALL: &[(&str, Self)] = &[$($(($text, Self::$entry)),+),*];
        }
    };
}

names!(Function {
    Min: "min" | "umin" | "i16min" | "i32min" | "i64min" | "u16min" | "u32min" | "u64min",
    Max: "max" | "umax" | "i16max" | "i32max" | "i64max" | "u16max" | "u32max" | "u64max",
    Abs: "abs" | "labs" | "llabs",
    Floor: "floor",
    Ceil: "ceil",
    Round: "round",
    Sqrt: "sqrt",
    Pow: "pow",
    Log: "log",
    Log10: "log10",
    Swap: "swap",
    Memset: "memset",
    MemsetFrom: "memset from",
    Memcpy: "memcpy" | "memmove",
    MemcpyFrom: "memcpy from",
    MoveEntries: "memmove list",
    Nothing: "va_end" | "assert" | "static_assert",
    VaCopy: "va_copy",
    Free: "aFree" | "map_freeblock",
    ErsFree: "ers_free",
    Memcmp: "memcmp",
    Strstr: "strstr" | "strchr",
    Stristr: "stristr",
    Strcmp: "strcmp" | "strcmpi" | "stricmp" | "strcasecmp" | "strncmp" | "strncmpi" | "strncasecmp",
    Strlen: "strlen" | "safestrnlen" | "strnlen",
    Strcpy: "strcpy" | "safestrncpy",
    Strncpy: "strncpy",
    Strcat: "strcat" | "strncat",
    Print: "sprintf" | "vsprintf",
    PrintSized: "snprintf" | "safesnprintf" | "vsnprintf",
    Atoi: "atoi" | "atou" | "atol" | "atoll" | "stoi" | "stol" | "stoul" | "stoll",
    Strtol: "strtol" | "strtoul" | "strtoll" | "strtoull",
    Atof: "atof" | "strtod" | "strtof",
    Scan: "sscanf",
    ToString: "to_string" | "string" | "aStrdup",
    Same: "move"
        | "static_pointer_cast"
        | "dynamic_pointer_cast"
        | "make_pair"
        | "pair"
        | "ref"
        | "c_str"
        | "to_csubstr",
    Find: "umap_find" | "map_find",
    Exists: "umap_exists" | "map_exists",
    Get: "umap_get" | "map_get",
    Remove: "umap_erase" | "map_erase",
    VectorExists: "vector_exists",
    VectorErase: "vector_erase_if_exists",
    VectorGet: "vector_get",
    EraseAt: "erase_at",
    FindIf: "find_if",
    AnyOf: "any_of",
    AllOf: "all_of",
    RemoveIf: "remove_if" | "stable_partition",
    RemoveValue: "remove",
    EraseIf: "erase_if",
    ListFrom: "list from",
    NoneOf: "none_of",
    CountIf: "count_if",
    StdFind: "find",
    Sort: "sort" | "stable_sort",
    SortList: "qsort",
    Fill: "fill",
    FillAll: "fill_n",
    Advance: "advance" | "next",
    Distance: "distance",
    Begin: "begin",
    End: "end",
    AddCapped: "safe_addition_cap",
    IsDigit: "isdigit" | "ISDIGIT",
    IsLetter: "isalpha" | "ISALPHA",
    IsLetterOrDigit: "isalnum" | "ISALNUM",
    IsSpace: "isspace" | "ISSPACE",
    IsHex: "isxdigit" | "ISXDIGIT",
    IsUpper: "isupper" | "ISUPPER",
    IsLower: "islower" | "ISLOWER",
    IsPrintable: "isprint" | "ISPRINT",
    ToLower: "tolower" | "TOLOWER",
    ToUpper: "toupper" | "TOUPPER",
    Wide: "wire",
    At: "wire_at",
});

names!(Named {
    Size: "size" | "length" | "capacity",
    Empty: "empty",
    Any: "any",
    All: "all",
    None: "none",
    Count: "count",
    Clear: "clear",
    Reset: "reset",
    Set: "set",
    Test: "test",
    Push: "push_back" | "emplace_back",
    Pop: "pop_back",
    PopFront: "pop_front",
    Replace: "replace",
    Front: "front",
    Back: "back",
    At: "at",
    Resize: "resize",
    Room: "reserve" | "shrink_to_fit",
    Begin: "begin" | "cbegin",
    End: "end" | "cend",
    BackBegin: "rbegin",
    BackEnd: "rend",
    Erase: "erase",
    Insert: "insert",
    Emplace: "emplace" | "insert_or_assign",
    Find: "find",
    Text: "c_str" | "data" | "get" | "lock",
    Append: "append",
    Exists: "exists" | "contains",
    Put: "put",
    Loaded: "load" | "reload" | "loadingFinished",
    Substring: "substr",
    Compare: "compare",
    Fill: "fill",
});

/// Sorts by a comparison that can fail and may contradict itself. What is the
/// same stays in order, as with `qsort` of Linux.
fn merge_sort(values: &mut Vec<Value>, less: &mut dyn FnMut(Value, Value) -> Result<bool>) -> Result<()> {
    if values.len() < 2 {
        return Ok(());
    }
    let mut right = values.split_off(values.len() / 2);
    merge_sort(values, less)?;
    merge_sort(&mut right, less)?;
    // Often it is sorted already.
    if !less(right[0], values[values.len() - 1])? {
        values.append(&mut right);
        return Ok(());
    }
    let mut out = Vec::with_capacity(values.len() + right.len());
    let (mut a, mut b) = (0, 0);
    while a < values.len() && b < right.len() {
        let second = less(right[b], values[a])?;
        out.push(if second { right[b] } else { values[a] });
        (a, b) = (a + usize::from(!second), b + usize::from(second));
    }
    out.extend_from_slice(&values[a..]);
    out.extend_from_slice(&right[b..]);
    *values = out;
    Ok(())
}

/// The number a text begins with, and where it ends, like `strtol`, or
/// `strtoul` for one without a sign. A `long` has 64 bits, as on Linux.
fn whole(text: &str, base: u32, unsigned: bool) -> (i64, usize) {
    let trimmed = text.trim_start_matches(is_space);
    let (minus, digits) = match trimmed.strip_prefix(['-', '+']) {
        Some(digits) => (trimmed.starts_with('-'), digits),
        None => (false, trimmed),
    };
    let hex = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X"));
    let hex = hex.filter(|rest| rest.starts_with(|c: char| c.is_ascii_hexdigit()));
    let (base, digits) = match (base, hex) {
        (0 | 16, Some(rest)) => (16, rest),
        (0, None) if digits.starts_with('0') => (8, digits),
        (0, None) => (10, digits),
        (base, _) => (base.clamp(2, 36), digits),
    };
    let count = digits.chars().take_while(|c| c.is_digit(base)).count();
    if count == 0 {
        return (0, 0);
    }
    let end = text.len() - digits.len() + count;
    let value = u64::from_str_radix(&digits[..count], base);
    // One that is too large becomes the largest there is.
    let value = match (value, unsigned, minus) {
        (Err(_), true, _) => -1,
        (Ok(value), true, false) => value as i64,
        (Ok(value), true, true) => (value as i64).wrapping_neg(),
        (value, false, false) => value.ok().and_then(|v| v.try_into().ok()).unwrap_or(i64::MAX),
        (value, false, true) => value.ok().and_then(|v| 0i64.checked_sub_unsigned(v)).unwrap_or(i64::MIN),
    };
    (value, end)
}

fn two(args: &[Value]) -> Result<(Value, Value)> {
    match args {
        [a, b, ..] => Ok((*a, *b)),
        _ => Err(Error::new("needs two values")),
    }
}

fn one(args: &[Value]) -> Result<Value> {
    args.first().copied().ok_or_else(|| Error::new("needs a value"))
}

impl Program {
    pub(crate) fn built_in<H: Host>(&self, host: &mut H, name: Sym, args: &mut [Value]) -> Result<Value> {
        let Some(function) = self.library[name as usize] else {
            return host.missing(self.text(name));
        };
        Ok(match function {
            Function::Min | Function::Max => {
                let (a, b) = two(args)?;
                let (low, high) = if binary(Op::Lt, b, a)?.truth() { (b, a) } else { (a, b) };
                if function == Function::Min { low } else { high }
            }
            Function::Abs => match one(args)? {
                Value::Float(value) => Value::Float(value.abs()),
                value => Value::Int(value.int()?.wrapping_abs()),
            },
            Function::Floor => Value::Float(number(one(args)?)?.floor()),
            Function::Ceil => Value::Float(number(one(args)?)?.ceil()),
            Function::Round => Value::Float(number(one(args)?)?.round()),
            Function::Sqrt => Value::Float(number(one(args)?)?.sqrt()),
            Function::Pow => {
                let (a, b) = two(args)?;
                Value::Float(number(a)?.powf(number(b)?))
            }
            Function::Log => Value::Float(number(one(args)?)?.ln()),
            Function::Log10 => Value::Float(number(one(args)?)?.log10()),
            Function::Swap => {
                if let (Value::Obj(a), Value::Obj(b)) = two(args)? {
                    // Structs change places as a whole.
                    let old = [a, b].map(|obj| self.copy(host, Value::Obj(obj), Place::Temp, 0));
                    let [old_a, old_b] = old;
                    self.fill(host, a, old_b?)?;
                    self.fill(host, b, old_a?)?;
                    return Ok(Value::Null);
                }
                args.swap(0, 1);
                Value::Null
            }
            Function::Memset => {
                match one(args)? {
                    Value::Iter(list, at) if at != END => {
                        let count = args.get(2).map_or(Ok(0), |v| v.int())?.clamp(0, 1 << 16) as usize;
                        let value = args.get(1).map_or(Ok(0), |v| v.int())? as u8;
                        self.write_buffer(host, list, at as usize, &vec![value; count])?;
                    }
                    Value::Obj(obj) => {
                        let [value, count] = [1, 2].map(|n| args.get(n).map_or(Ok(0), |v| v.int()));
                        self.set_bytes(host, obj, value? as u8, count?.max(0) as u32)?;
                    }
                    place @ (Value::Local(_) | Value::Field(..)) => {
                        // `memset(&flag, …)` where `flag` is a pointer that
                        // points to a struct clears the struct.
                        match self.load(host, place)? {
                            Value::Obj(obj) => self.clear(host, obj, 0)?,
                            _ => self.save(host, place, Value::Int(0))?,
                        }
                    }
                    _ => {}
                }
                Value::Null
            }
            Function::MemsetFrom => {
                match one(args)? {
                    Value::Field(obj, at) => self.clear(host, obj, at as usize)?,
                    Value::Obj(obj) => self.clear(host, obj, 0)?,
                    _ => return Err(Error::new("memset of this is not supported")),
                }
                Value::Null
            }
            Function::Memcpy | Function::MemcpyFrom => {
                let (to, from) = two(args)?;
                if let (Function::MemcpyFrom, Value::Field(to, start), Value::Field(from, _)) = (function, to, from) {
                    self.fill_from(host, to, from, start as usize)?;
                } else if let (Function::MemcpyFrom, Value::Obj(to), Value::Obj(_)) = (function, to, from)
                    && self.in_buffer(host, Value::Obj(to)).is_none()
                {
                    // A text or a list, copied as a whole.
                    self.fill(host, to, from)?;
                } else if let (Some((list, at)), Some(count)) = (self.in_buffer(host, to), args.get(2)) {
                    let count = count.int()?.clamp(0, 1 << 16) as usize;
                    let bytes = self.bytes(host, from, count)?;
                    self.write_buffer(host, list, at, &bytes)?;
                } else if let (Value::Obj(to), Some((list, at))) = (to, self.in_buffer(host, from))
                    && let Some(class) = self.class_of(host, to)
                {
                    let made = self.view(host, class, Value::Iter(list, at as u32))?;
                    self.fill(host, to, made)?;
                } else if let (Value::Obj(to), Some((list, at)), Some(count)) =
                    (to, self.in_buffer(host, from), args.get(2))
                    && let Some(Node::List { of, .. }) = host.state().store.node(to)
                    && let Kind::Record(class) = self.types.kind(*of)
                {
                    // Structs one after the other.
                    let size = self.size(*of).max(1);
                    let count = (count.int()?.max(0) as u32 / size).min(self.count(host, to)?);
                    for n in 0..count {
                        let made = self.view(host, class, Value::Iter(list, at as u32 + n * size))?;
                        let entry = self.at_index(host, Value::Obj(to), Value::Int(n.into()))?.obj()?;
                        self.fill(host, entry, made)?;
                    }
                } else if matches!((to, from), (Value::Iter(..), _) | (_, Value::Iter(..)))
                    && let Some(count) = args.get(2).copied()
                {
                    let start = |value: Value| match value {
                        Value::Iter(list, at) => (Value::Obj(list), Value::Int(at.into())),
                        list => (list, Value::Int(0)),
                    };
                    let ((to, start), (from, first)) = (start(to), start(from));
                    self.move_entries(host, [to, start, from, first, count])?;
                } else {
                    self.save(host, to, from)?;
                }
                Value::Null
            }
            Function::MoveEntries => {
                let args = <[Value; 5]>::try_from(&*args).map_err(|_| Error::new("not enough arguments"))?;
                self.move_entries(host, args)?;
                Value::Null
            }
            Function::Nothing => Value::Null,
            Function::VaCopy => {
                let (_, from) = two(args)?;
                args[0] = self.copy(host, from, Place::Temp, 0)?;
                Value::Null
            }
            // What nobody knows any more goes with the next collection.
            // Rules often still look at what they just freed.
            Function::Free | Function::ErsFree => Value::Null,
            Function::Memcmp => {
                let [a, b, count] = [0, 1, 2].map(|n| args.get(n).copied().unwrap_or(Value::Null));
                if self.same(&host.state().store, a, b, 0) {
                    return Ok(Value::Int(0));
                }
                let count = count.int()?.clamp(0, 1 << 16) as usize;
                let (a, b) = (self.bytes(host, a, count)?, self.bytes(host, b, count)?);
                Value::Int(a.cmp(&b) as i64)
            }
            Function::Strstr | Function::Stristr => {
                let (text, part) = two(args)?;
                let all = self.string(host, text)?;
                // `strchr` looks for one character.
                let part = match part {
                    Value::Int(character) => char::from(character as u8).to_string(),
                    part => self.string(host, part)?,
                };
                let found = if function == Function::Strstr {
                    all.find(&part)
                } else {
                    all.to_ascii_lowercase().find(&part.to_ascii_lowercase())
                };
                match found {
                    None => Value::Null,
                    Some(at) => {
                        let at = all[..at].chars().count() as i64;
                        match text {
                            Value::Iter(text, start) => self.moved(host, text, start, at)?,
                            Value::Obj(text) => self.moved(host, text, 0, at)?,
                            _ => {
                                let made = self.new_text(host, all).obj()?;
                                self.moved(host, made, 0, at)?
                            }
                        }
                    }
                }
            }
            Function::Strcmp => {
                let (a, b) = two(args)?;
                let (mut a, mut b) = (self.string(host, a)?, self.string(host, b)?);
                let name = self.text(name);
                if let ("strncmp" | "strncmpi" | "strncasecmp", Some(count)) = (name, args.get(2)) {
                    let count = count.int()?.max(0) as usize;
                    a = a.chars().take(count).collect();
                    b = b.chars().take(count).collect();
                }
                // Letters of other alphabets are bytes that stay as they are.
                if name != "strcmp" && name != "strncmp" {
                    (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
                }
                Value::Int(a.cmp(&b) as i64)
            }
            Function::Strlen => {
                let known = length(&self.string(host, one(args)?)?) as i64;
                Value::Int(args.get(1).map_or(Ok(known), |most| most.int().map(|most| known.min(most.max(0))))?)
            }
            Function::Wide => {
                let (buffer, width) = two(args)?;
                self.wide(host, buffer, width)?
            }
            Function::At => {
                let (buffer, by) = two(args)?;
                let buffer = match buffer {
                    Value::Obj(record) if matches!(host.state().store.node(record), Some(Node::Record { .. })) => {
                        Value::Obj(self.tail(host, record))
                    }
                    buffer => buffer,
                };
                if let Value::Obj(list) | Value::Iter(list, _) = buffer {
                    self.text_to_bytes(host, list);
                }
                let (list, at) = self.in_buffer(host, buffer).ok_or_else(|| Error::new("not a buffer"))?;
                Value::Iter(list, u32::try_from(at as i64 + by.int()?).map_err(|_| Error::new("before a buffer"))?)
            }
            Function::Strcat => {
                let (to, from) = two(args)?;
                let mut more = self.string(host, from)?;
                if let Some(most) = args.get(2) {
                    cut(&mut more, most.int()?.max(0) as usize);
                }
                let text = self.string(host, to)? + &more;
                self.write_text(host, to, text)?;
                to
            }
            Function::Strcpy | Function::Strncpy => {
                let (to, from) = two(args)?;
                let mut text = self.string(host, from)?;
                if let Some(limit) = args.get(2) {
                    // Only the safe one keeps room for the end.
                    let end = usize::from(function == Function::Strcpy);
                    let limit = (limit.int()?.max(0) as usize).saturating_sub(end);
                    cut(&mut text, limit);
                }
                if let Some((list, at)) = self.in_buffer(host, to) {
                    // The rest of the room is cleared, as the original does.
                    let mut bytes = bytes_of(&text);
                    bytes.resize(
                        args.get(2).map_or(Ok(bytes.len() as i64 + 1), |v| v.int())?.clamp(1, 1 << 16) as usize,
                        0,
                    );
                    self.write_buffer(host, list, at, &bytes)?;
                    return Ok(to);
                }
                self.write_text(host, to, text)?;
                to
            }
            Function::Print | Function::PrintSized => {
                let skip = 1 + (function == Function::PrintSized) as usize;
                let mut text = self.format(host, args.get(skip..).unwrap_or(&[]))?;
                let mut count = length(&text) as i64;
                if function == Function::PrintSized {
                    let room = args[1].int()?.max(0);
                    if count >= room {
                        cut(&mut text, room.max(1) as usize - 1);
                        // The one of rAthena says that it did not fit.
                        if self.text(name) == "safesnprintf" {
                            count = -1;
                        }
                    }
                }
                self.write_text(host, one(args)?, text)?;
                Value::Int(count)
            }
            Function::Atoi => {
                let text = self.string(host, one(args)?)?;
                let kind = self.text(name);
                let value = whole(&text, 10, kind == "stoul").0;
                Value::Int(if let "atoi" | "stoi" = kind { i64::from(value as i32) } else { value })
            }
            Function::Strtol => {
                let text = self.string(host, one(args)?)?;
                let base = args.get(2).map_or(Ok(10), |v| v.int())?;
                let unsigned = matches!(self.text(name), "strtoul" | "strtoull");
                let (value, end) = whole(&text, base as u32, unsigned);
                if let Some(place @ (Value::Local(_) | Value::Field(..))) = args.get(1).copied() {
                    let rest = self.new_text(host, text[end..].to_owned());
                    self.save(host, place, rest)?;
                }
                Value::Int(value)
            }
            Function::Atof => {
                let text = self.string(host, one(args)?)?;
                match scan(&text, "%f").1.first() {
                    Some(Scanned::Float(value)) => Value::Float(*value),
                    _ => Value::Float(0.0),
                }
            }
            Function::Scan => {
                let (text, format) = two(args)?;
                let (text, format) = (self.string(host, text)?, self.string(host, format)?);
                let (count, found) = scan(&text, &format);
                for (value, place) in found.into_iter().zip(args.iter().skip(2)) {
                    match value {
                        Scanned::Int(value) => self.save(host, *place, Value::Int(value))?,
                        Scanned::Float(value) => self.save(host, *place, Value::Float(value))?,
                        Scanned::Text(text) => self.write_text(host, *place, text)?,
                    }
                }
                Value::Int(count.map_or(-1, |c| c as i64))
            }
            Function::ToString => {
                let text = match one(args)? {
                    Value::Int(value) => value.to_string(),
                    Value::Float(value) => value.to_string(),
                    other => self.string(host, other)?,
                };
                self.new_text(host, text)
            }
            Function::Same if args.len() == 2 => {
                let list = Node::List { of: ANY, values: args.to_vec() };
                Value::Obj(host.state().store.add(Place::Temp, 0, list))
            }
            Function::Same => one(args)?,
            Function::Find => {
                let (map, key) = two(args)?;
                let wanted = self.key(host, key)?;
                self.lookup(host, map.obj()?, wanted)?
            }
            Function::Exists => {
                let (map, key) = two(args)?;
                let wanted = self.key(host, key)?;
                (self.place_of(host, map.obj()?, wanted)? != END).into()
            }
            Function::Get => {
                let (map, key) = two(args)?;
                let wanted = self.key(host, key)?;
                if self.place_of(host, map.obj()?, wanted)? == END {
                    return args.get(2).copied().ok_or_else(|| Error::new("needs a default"));
                }
                self.lookup(host, map.obj()?, wanted)?
            }
            Function::Remove => {
                let (map, key) = two(args)?;
                let wanted = self.key(host, key)?;
                let at = self.place_of(host, map.obj()?, wanted)?;
                self.remove_at(host, map.obj()?, at)?;
                Value::Null
            }
            Function::VectorExists | Function::VectorErase | Function::VectorGet => {
                let (list, value) = two(args)?;
                let list = list.obj()?;
                let at = self.position(host, list, value)?;
                match function {
                    Function::VectorExists => (at != END).into(),
                    Function::VectorGet => Value::Iter(list, at),
                    _ => {
                        self.remove_at(host, list, at)?;
                        (at != END).into()
                    }
                }
            }
            Function::EraseAt => {
                let (list, at) = two(args)?;
                self.remove_at(host, list.obj()?, at.int()? as u32)?;
                Value::Null
            }
            Function::StdFind => {
                let (Value::Iter(list, _), Some(value)) = (one(args)?, args.get(2)) else {
                    return Err(Error::new("needs a range and a value"));
                };
                Value::Iter(list, self.position(host, list, *value)?)
            }
            Function::FindIf | Function::AnyOf | Function::AllOf | Function::NoneOf | Function::CountIf => {
                let (Value::Iter(list, start), Some(test)) = (one(args)?, args.get(2).copied()) else {
                    return Err(Error::new("needs a range and a function"));
                };
                let (mut count, mut first) = (0, END);
                let total = self.count(host, list)?;
                for at in start.min(total)..total {
                    let value = self.element(host, list, at)?;
                    if self.call_value(host, test, &mut [value])?.truth() {
                        count += 1;
                        first = first.min(at);
                    }
                }
                match function {
                    Function::FindIf => Value::Iter(list, first),
                    Function::AnyOf => (count > 0).into(),
                    Function::NoneOf => (count == 0).into(),
                    Function::AllOf => (count == total.saturating_sub(start)).into(),
                    _ => Value::Int(count.into()),
                }
            }
            // Moves what stays to the front and tells where that ends.
            Function::RemoveIf | Function::RemoveValue => {
                let (Value::Iter(list, start), Some(test)) = (one(args)?, args.get(2).copied()) else {
                    return Err(Error::new("needs a range and a test"));
                };
                let end = if let Some(Value::Iter(_, end)) = args.get(1) { *end } else { END };
                let stay = self.divide(host, list, start, end, test, function == Function::RemoveIf)?;
                Value::Iter(list, if stay >= self.count(host, list)? { END } else { stay })
            }
            Function::EraseIf => {
                let (list, test) = two(args)?;
                let list = list.obj()?;
                let (before, mut stay) = (self.count(host, list)?, 0);
                if let Some(Node::Map(_)) = host.state().store.node(list) {
                    while stay < self.count(host, list)? {
                        if self.call_value(host, test, &mut [Value::Iter(list, stay)])?.truth() {
                            self.remove_at(host, list, stay)?;
                        } else {
                            stay += 1;
                        }
                    }
                } else {
                    stay = self.divide(host, list, 0, END, test, true)?;
                    for at in (stay..before).rev() {
                        self.remove_at(host, list, at)?;
                    }
                }
                Value::Int(i64::from(before - stay))
            }
            // `std::vector<int32> list(…)`
            Function::ListFrom => {
                let values = match *args {
                    // A copy, which is made when it is stored.
                    [list @ Value::Obj(_)] => return Ok(list),
                    [Value::Iter(list, start), Value::Iter(_, end)] => {
                        if let Some(Node::Map(_)) = host.state().store.node(list) {
                            return Ok(Value::Obj(list));
                        }
                        let count = self.count(host, list)?;
                        let range = start.min(count)..end.min(count);
                        range.map(|at| self.element(host, list, at)).collect::<Result<_>>()?
                    }
                    [count, ref value @ ..] => {
                        let value = value.first().copied().unwrap_or(Value::Null);
                        vec![value; count.int()?.clamp(0, 1 << 17) as usize]
                    }
                    [] => Vec::new(),
                };
                Value::Obj(host.state().store.add(Place::Temp, 0, Node::List { of: ANY, values }))
            }
            Function::Sort => {
                let Value::Iter(list, from) = one(args)? else { return Err(Error::new("needs a range")) };
                // `rbegin` to `rend`
                let backwards = from == END && matches!(args.get(1), Some(Value::Iter(_, 0)));
                let count = self.count(host, list)?;
                let mut values = Vec::with_capacity(count as usize);
                for at in 0..count {
                    values.push(self.element(host, list, at)?);
                }
                let test = args.get(2).copied();
                merge_sort(&mut values, &mut |a, b| {
                    Ok(match test {
                        Some(test) => self.call_value(host, test, &mut [a, b])?.truth(),
                        None if self.is_text(host, a) => self.string(host, a)? < self.string(host, b)?,
                        None => binary(Op::Lt, a, b)?.truth(),
                    })
                })?;
                if backwards {
                    values.reverse();
                }
                if let Some(Node::List { values: old, .. }) = host.state().store.node_mut(list) {
                    *old = values;
                }
                Value::Null
            }
            Function::SortList => {
                let [on, count, _, test] = *args else { return Err(Error::new("not enough arguments")) };
                let (list, start) = match on {
                    Value::Iter(list, at) => (list, at as usize),
                    on => (on.obj()?, 0),
                };
                let count = count.int()?.clamp(0, i64::from(self.count(host, list)?)) as usize;
                let of = match host.state().store.node(list) {
                    Some(Node::List { of, .. }) => *of,
                    _ => return Err(Error::new("this is not a list")),
                };
                let mut values = Vec::with_capacity(count);
                for at in start..start + count {
                    values.push(self.element(host, list, at as u32)?);
                }
                merge_sort(&mut values, &mut |a, b| {
                    let pair = Node::List { of, values: vec![a, b] };
                    let pair = host.state().store.add(Place::Temp, 0, pair);
                    let order = self.call_value(host, test, &mut [Value::Iter(pair, 0), Value::Iter(pair, 1)])?;
                    // It returns an `int`.
                    Ok((order.int()? as i32) < 0)
                })?;
                if let Some(Node::List { values: old, .. }) = host.state().store.node_mut(list) {
                    values.into_iter().enumerate().for_each(|(i, v)| old[start + i] = v);
                }
                Value::Null
            }
            Function::Fill => {
                let (Value::Iter(list, start), Some(value)) = (one(args)?, args.get(2).copied()) else {
                    return Err(Error::new("needs a range and a value"));
                };
                let count = self.count(host, list)?;
                for at in start.min(count)..count {
                    self.put(host, list, Value::Int(at.into()), value)?;
                }
                Value::Null
            }
            Function::FillAll => {
                let [list, _, value] = *args else { return Err(Error::new("not enough arguments")) };
                self.fill_leaves(host, list, value)?;
                Value::Null
            }
            Function::Advance => {
                let Value::Iter(list, at) = one(args)? else { return Err(Error::new("needs an iterator")) };
                let by = args.get(1).map_or(Ok(1), |v| v.int())?;
                let at = i64::from(at) + by;
                let at = if at >= i64::from(self.count(host, list)?) { END } else { at.max(0) as u32 };
                args[0] = Value::Iter(list, at);
                args[0]
            }
            Function::Distance => match two(args)? {
                (Value::Iter(list, a), Value::Iter(_, b)) => {
                    let count = self.count(host, list)?;
                    Value::Int(i64::from(b.min(count)) - i64::from(a.min(count)))
                }
                _ => return Err(Error::new("needs two iterators")),
            },
            Function::Begin => self.method_of(host, one(args)?, Named::Begin, &mut [])?,
            Function::End => self.method_of(host, one(args)?, Named::End, &mut [])?,
            Function::AddCapped => {
                let (a, b) = two(args)?;
                let cap = args.get(2).map_or(Ok(i64::MAX), |v| v.int())?;
                Value::Int(a.int()?.saturating_add(b.int()?).min(cap))
            }
            Function::IsDigit => (one(args)?.int()? as u8).is_ascii_digit().into(),
            Function::IsLetter => (one(args)?.int()? as u8).is_ascii_alphabetic().into(),
            Function::IsLetterOrDigit => (one(args)?.int()? as u8).is_ascii_alphanumeric().into(),
            Function::IsSpace => matches!(one(args)?.int()? as u8, b' ' | b'\t'..=b'\r').into(),
            Function::IsHex => (one(args)?.int()? as u8).is_ascii_hexdigit().into(),
            Function::IsUpper => (one(args)?.int()? as u8).is_ascii_uppercase().into(),
            Function::IsLower => (one(args)?.int()? as u8).is_ascii_lowercase().into(),
            Function::IsPrintable => matches!(one(args)?.int()? as u8, b' '..=b'~').into(),
            Function::ToLower | Function::ToUpper => match one(args)? {
                // The one of rAthena changes a text in place.
                Value::Obj(text) => {
                    let old = self.string(host, args[0])?;
                    let lower = function == Function::ToLower;
                    let new = if lower { old.to_ascii_lowercase() } else { old.to_ascii_uppercase() };
                    let new = self.new_text(host, new);
                    self.fill(host, text, new)?;
                    Value::Null
                }
                letter if function == Function::ToLower => {
                    Value::Int((letter.int()? as u8).to_ascii_lowercase().into())
                }
                letter => Value::Int((letter.int()? as u8).to_ascii_uppercase().into()),
            },
        })
    }

    /// `memset` of a list, a struct or a text.
    fn set_bytes<H: Host>(&self, host: &mut H, obj: Obj, byte: u8, count: u32) -> Result<()> {
        let Some(node) = host.state().store.node(obj) else { return self.clear(host, obj, 0) };
        let (ty, width) = match node {
            Node::Text(_) if byte != 0 => {
                let text = char::from(byte).to_string().repeat(count.min(1 << 16) as usize);
                return self.write_text(host, Value::Obj(obj), text);
            }
            // Enums that are filled like this have one byte each.
            Node::List { of, .. } if self.types.kind(*of) == Kind::Any && byte != 0 => (Ty::Int(8, true), 4),
            Node::List { of, .. } => match self.types.kind(*of) {
                Kind::Num(ty @ (Ty::Int(..) | Ty::Bool)) => (ty, self.size(*of).max(1)),
                _ if byte == 0 => return self.clear(host, obj, 0),
                _ => return Err(Error::new("memset with this value is not supported")),
            },
            _ if byte == 0 => return self.clear(host, obj, 0),
            _ => return Err(Error::new("memset with this value is not supported")),
        };
        let value = fit(ty, Value::Int(i64::from_le_bytes([byte; 8])));
        if let Some(Node::List { values, .. }) = host.state().store.node_mut(obj) {
            values.iter_mut().take((count / width) as usize).for_each(|v| *v = value);
        }
        Ok(())
    }

    /// Puts the entries for which `test` does not hold before the others.
    /// Returns where the others start.
    fn divide<H: Host>(&self, host: &mut H, list: Obj, start: u32, end: u32, test: Value, call: bool) -> Result<u32> {
        let end = end.min(self.count(host, list)?);
        let start = start.min(end);
        let (mut stay, mut go) = (Vec::new(), Vec::new());
        for at in start..end {
            let value = self.element(host, list, at)?;
            let goes = if call {
                self.call_value(host, test, &mut [value])?.truth()
            } else if self.is_text(host, value) {
                self.string(host, value)? == self.string(host, test)?
            } else {
                value == test
            };
            if goes { go.push(value) } else { stay.push(value) }
        }
        let middle = start + stay.len() as u32;
        if !go.is_empty()
            && let Some(Node::List { values, .. }) = host.state().store.node_mut(list)
        {
            for (place, value) in values[start as usize..].iter_mut().zip(stay.into_iter().chain(go)) {
                *place = value;
            }
        }
        Ok(middle)
    }

    fn fill_leaves<H: Host>(&self, host: &mut H, list: Value, value: Value) -> Result<()> {
        let obj = list.obj()?;
        for at in 0..self.count(host, obj)? {
            let at = Value::Int(at.into());
            match self.at_index(host, list, at)? {
                inner @ Value::Obj(_) => self.fill_leaves(host, inner, value)?,
                _ => {
                    self.put(host, obj, at, value)?;
                }
            }
        }
        Ok(())
    }

    /// Puts a text where another one is, or behind the first characters of it.
    fn write_text<H: Host>(&self, host: &mut H, to: Value, text: String) -> Result<()> {
        if let Value::Iter(old, at) = to
            && let Some(Node::Text(old)) = host.state().store.node_mut(old)
        {
            cut(old, at as usize);
            old.push_str(&text);
            return Ok(());
        }
        let text = self.new_text(host, text);
        self.fill(host, to.obj()?, text)
    }

    /// `printf` with the few formats that rules use.
    pub fn format<H: Host>(&self, host: &mut H, args: &[Value]) -> Result<String> {
        let format = self.string(host, one(args)?)?;
        // What a function with `...` got and hands on.
        let mut args = args.to_vec();
        if let Some(Value::Obj(list)) = args.last()
            && let Some(Node::Args(list, at)) = host.state().store.node(*list)
        {
            let more: Vec<Value> = list.iter().skip(*at as usize).copied().collect();
            args.pop();
            args.extend(more);
        }
        let mut rest = args[1..].iter();
        let mut out = String::with_capacity(format.len());
        let mut chars = format.chars().peekable();
        while let Some(char) = chars.next() {
            if char != '%' {
                out.push(char);
                continue;
            }
            let (mut zeros, mut left, mut plus, mut width, mut most) = (false, false, false, 0, None);
            // How many bits of a number count.
            let mut bits = 32;
            loop {
                match chars.next() {
                    Some('0') if width == 0 && most.is_none() => zeros = true,
                    Some(digit @ '0'..='9') => {
                        let to = most.as_mut().unwrap_or(&mut width);
                        *to = (*to * 10 + digit as usize - 48).min(4096);
                    }
                    Some('.') => most = Some(0),
                    Some('*') => {
                        let given = rest.next().copied().unwrap_or(Value::Null).int()?;
                        *most.as_mut().unwrap_or(&mut width) = given.clamp(0, 4096) as usize;
                    }
                    Some('-') => left = true,
                    Some('+') => plus = true,
                    Some('l' | 'z' | 'j' | 't') => bits = 64,
                    Some('h') => bits /= 2,
                    Some(' ' | '#') => {}
                    Some('%') => {
                        out.push('%');
                        break;
                    }
                    Some(kind) => {
                        let value = rest.next().copied().unwrap_or(Value::Null);
                        let whole = |signed| fit(Ty::Int(bits, signed), value).int();
                        let text = match (kind, value) {
                            ('x', _) => format!("{:x}", whole(false)? as u64),
                            ('X', _) => format!("{:X}", whole(false)? as u64),
                            ('o', _) => format!("{:o}", whole(false)? as u64),
                            ('u', _) => (whole(false)? as u64).to_string(),
                            ('c', value) => (value.int()? as u8 as char).to_string(),
                            ('f', value) => match most {
                                Some(most) => format!("{:.*}", most, number(value)?),
                                None => format!("{:.6}", number(value)?),
                            },
                            ('s', value) => {
                                let text = self.string(host, value)?;
                                most.map_or(text.clone(), |most| text.chars().take(most).collect())
                            }
                            _ => {
                                let value = whole(true)?;
                                if plus && value >= 0 { format!("+{value}") } else { value.to_string() }
                            }
                        };
                        if zeros && !left && kind != 's' && text.starts_with(['-', '+']) {
                            // The sign comes before the zeros.
                            out.push_str(&text[..1]);
                            let digits = width.saturating_sub(1);
                            out.push_str(&format!("{:0>digits$}", &text[1..]));
                            break;
                        }
                        let missing = width.saturating_sub(text.chars().count());
                        let blanks = std::iter::repeat_n(if zeros && !left { '0' } else { ' ' }, missing);
                        if left {
                            out.push_str(&text);
                            out.extend(blanks);
                        } else {
                            out.extend(blanks);
                            out.push_str(&text);
                        }
                        break;
                    }
                    None => return Ok(out),
                }
            }
        }
        Ok(out)
    }

    // Lists and maps.

    pub fn count<H: Host>(&self, host: &mut H, obj: Obj) -> Result<u32> {
        match host.state().store.node(obj) {
            Some(Node::List { values, .. }) => Ok(values.len() as u32),
            Some(Node::Map(map)) => Ok(map.entries.len() as u32),
            Some(Node::Text(text)) => Ok(length(text) as u32),
            _ => Err(Error::new("this has no length")),
        }
    }

    /// The entry an iterator stands on.
    fn element<H: Host>(&self, host: &mut H, obj: Obj, at: u32) -> Result<Value> {
        match host.state().store.node(obj) {
            Some(Node::Map(_)) => Ok(Value::Iter(obj, at)),
            _ => self.at_index(host, Value::Obj(obj), Value::Int(at.into())),
        }
    }

    /// The number an entry of a map is kept under. Texts stand for a hash,
    /// which is long enough that two never meet.
    pub fn key<H: Host>(&self, host: &mut H, value: Value) -> Result<i64> {
        use std::hash::Hasher;
        let text = match value {
            Value::Str(text) => self.text(text),
            Value::Obj(obj) => match host.state().store.node(obj) {
                Some(Node::Text(text)) => text,
                _ => return Ok(obj.identity()),
            },
            Value::Iter(obj, _) if matches!(host.state().store.node(obj), Some(Node::Text(_))) => {
                &self.string(host, value)?
            }
            other => return other.int(),
        };
        let mut hash = std::hash::DefaultHasher::new();
        hash.write(text.as_bytes());
        Ok(hash.finish() as i64)
    }

    fn position<H: Host>(&self, host: &mut H, list: Obj, value: Value) -> Result<u32> {
        let value = match (value, host.state().store.node(list)) {
            (Value::Str(_) | Value::Obj(_), Some(Node::Map(_))) => Value::Int(self.key(host, value)?),
            _ => value,
        };
        // Texts are the same when they say the same.
        let texts = if self.is_text(host, value) { host.state().list(list).cloned() } else { None };
        if let Some(texts) = texts {
            let wanted = self.string(host, value)?;
            for (at, text) in texts.into_iter().enumerate() {
                if self.is_text(host, text) && self.string(host, text)? == wanted {
                    return Ok(at as u32);
                }
            }
            return Ok(END);
        }
        match host.state().store.node(list) {
            Some(Node::List { values, .. }) => Ok(values.iter().position(|v| *v == value).map_or(END, |i| i as u32)),
            Some(Node::Map(map)) => Ok(map.find(value.int()?).map_or(END, |i| i as u32)),
            _ => Err(Error::new("this is not a list")),
        }
    }

    pub(crate) fn is_text<H: Host>(&self, host: &mut H, value: Value) -> bool {
        match value {
            Value::Str(_) => true,
            Value::Obj(obj) => matches!(host.state().store.node(obj), Some(Node::Text(_))),
            _ => false,
        }
    }

    fn place_of<H: Host>(&self, host: &mut H, map: Obj, key: i64) -> Result<u32> {
        self.position(host, map, Value::Int(key))
    }

    /// The value of a key: a pointer if it is kept in the map itself.
    fn lookup<H: Host>(&self, host: &mut H, map: Obj, key: i64) -> Result<Value> {
        match self.place_of(host, map, key)? {
            END => Ok(Value::Null),
            _ => self.at_index(host, Value::Obj(map), Value::Int(key)),
        }
    }

    /// Runs the destructors of what leaves a list; some stop a timer.
    fn destroy<H: Host>(&self, host: &mut H, going: &[Value]) -> Result<()> {
        if !host.destroys() {
            return Ok(());
        }
        for value in going {
            // What is in the tables is there for all maps.
            if let Value::Obj(obj) = *value
                && obj.place() != Place::Fixed
                && let Some(class) = self.class_of(host, obj)
                && let Some(function) = self.destructors.get(&class)
            {
                self.invoke(host, *function, Some(obj), &mut [])?;
            }
        }
        Ok(())
    }

    /// All entries of a list or map leave it.
    fn destroy_all<H: Host>(&self, host: &mut H, obj: Obj) -> Result<()> {
        if self.destructors.is_empty() {
            return Ok(());
        }
        let going: Vec<Value> = match host.state().store.node(obj) {
            Some(Node::List { values, .. }) => values.clone(),
            Some(Node::Map(map)) => map.entries.iter().map(|e| e.1).collect(),
            _ => return Ok(()),
        };
        self.destroy(host, &going)
    }

    fn remove_at<H: Host>(&self, host: &mut H, obj: Obj, at: u32) -> Result<()> {
        let at = at as usize;
        let mut old = Value::Null;
        let mut inside = false;
        let going = match host.state().store.node(obj) {
            Some(Node::List { values, .. }) => values.get(at).copied(),
            Some(Node::Map(map)) => map.entries.get(at).map(|e| e.1),
            _ => None,
        };
        self.destroy(host, going.as_slice())?;
        if let Some(map) = host.state().store.own_map(obj) {
            if at < map.entries.len() {
                map.remove(at);
            }
            return Ok(());
        }
        match host.state().store.node_mut(obj) {
            Some(Node::List { of, values }) if at < values.len() => {
                inside = self.types.inside(*of);
                old = values.remove(at);
            }
            Some(Node::Map(map)) if at < map.entries.len() => {
                inside = self.types.inside(map.of);
                old = map.entries[at].1;
                map.remove(at);
            }
            Some(_) => {}
            None => return Err(Error::new("a table cannot be changed")),
        }
        if let (true, Value::Obj(old)) = (inside, old) {
            host.state().store.remove(old);
        }
        Ok(())
    }

    pub(crate) fn method<H: Host>(&self, host: &mut H, on: Value, name: Sym, args: &mut [Value]) -> Result<Value> {
        let on = match on {
            Value::Iter(..) | Value::Field(..) | Value::Local(_) => self.load(host, on)?,
            other => other,
        };
        if on.is_null() {
            return Err(Error::new("a method of nothing"));
        }
        if let Value::Obj(obj) = on
            && let Some(class) = self.class_of(host, obj)
        {
            if let Some(method) = self.choose_method(host, class, name, args) {
                return self.call_method(host, obj, method, args);
            }
            // Of a shared pointer.
            if matches!(self.text(name), "get" | "lock") {
                return Ok(on);
            }
            // A field that holds a function.
            if let Some(layout) = self.types.layout(class)
                && self.types.layouts[layout as usize].index.contains_key(&name)
            {
                let function = self.get(host, on, name)?;
                return self.call_value(host, function, args);
            }
            return self.table_method(host, obj, class, name, args);
        }
        let Some(method) = self.named_methods[name as usize] else {
            return Err(Error::new(format!("unknown method {}", self.text(name))));
        };
        self.method_of(host, on, method, args)
    }

    /// What every table can do with its `data`.
    /// Copies parts of a list, `count` bytes long, also within itself.
    fn move_entries<H: Host>(&self, host: &mut H, [to, start, from, first, count]: [Value; 5]) -> Result<()> {
        let (start, first) = (start.int()?, first.int()?);
        let size = match host.state().store.node(from.obj()?) {
            Some(Node::List { of, .. }) => self.size(*of).max(1),
            _ => 1,
        };
        let mut moved = Vec::new();
        for at in 0..count.int()? / i64::from(size) {
            let entry = self.at_index(host, from, Value::Int(first + at))?;
            moved.push(self.copy(host, entry, Place::Temp, 0)?);
        }
        for (at, entry) in moved.into_iter().enumerate() {
            self.put(host, to.obj()?, Value::Int(start + at as i64), entry)?;
        }
        Ok(())
    }

    pub(crate) fn table_method<H: Host>(
        &self,
        host: &mut H,
        on: Obj,
        class: Sym,
        name: Sym,
        args: &mut [Value],
    ) -> Result<Value> {
        let has_data =
            self.types.layout(class).is_some_and(|l| self.types.layouts[l as usize].index.contains_key(&self.data));
        let Some(method) = self.named_methods[name as usize].filter(|_| has_data) else {
            return Err(Error::new(format!("{} has no method {}", self.text(class), self.text(name))));
        };
        let data = self.get(host, Value::Obj(on), self.data)?;
        match method {
            // Tables give the entry itself, not a place.
            Named::Find => {
                let key = self.key(host, one(args)?)?;
                self.lookup(host, data.obj()?, key)
            }
            Named::Loaded => Ok(Value::Null),
            _ => self.method_of(host, data, method, args),
        }
    }

    pub(crate) fn call_method<H: Host>(
        &self,
        host: &mut H,
        this: Obj,
        method: Method,
        args: &mut [Value],
    ) -> Result<Value> {
        match method {
            Method::Rule(function) => self.invoke(host, function, Some(this), args),
            Method::Native(native) => {
                let mut full = Vec::with_capacity(args.len() + 1);
                full.push(Value::Obj(this));
                full.extend_from_slice(args);
                let result = host.call(self, native as usize, &mut full);
                args.copy_from_slice(&full[1..]);
                result
            }
        }
    }

    fn method_of<H: Host>(&self, host: &mut H, on: Value, method: Named, args: &mut [Value]) -> Result<Value> {
        let fail = || Err(Error::new(format!("{method:?} does not work with this")));
        let obj = match on {
            Value::Obj(obj) => obj,
            Value::Str(text) => {
                let text = self.text(text).to_owned();
                self.new_text(host, text).obj()?
            }
            _ if method == Named::Text => return Ok(on),
            _ => return fail(),
        };
        // Things that work for all of them.
        match method {
            Named::Size => return Ok(Value::Int(self.count(host, obj)?.into())),
            Named::Empty => return Ok((self.count(host, obj)? == 0).into()),
            Named::Begin => {
                let empty = self.count(host, obj)? == 0;
                return Ok(Value::Iter(obj, if empty { END } else { 0 }));
            }
            Named::End | Named::BackBegin => return Ok(Value::Iter(obj, END)),
            Named::BackEnd => return Ok(Value::Iter(obj, 0)),
            Named::Room | Named::Loaded => return Ok(Value::Null),
            Named::Text => return Ok(on),
            Named::Exists => {
                let at = self.position(host, obj, one(args)?)?;
                return Ok((at != END).into());
            }
            _ => {}
        }
        match host.state().store.node(obj) {
            Some(Node::List { of, .. }) => {
                let of = *of;
                self.list_method(host, obj, of, method, args)
            }
            Some(Node::Map(map)) => {
                let of = map.of;
                match method {
                    Named::Find => {
                        let at = self.position(host, obj, one(args)?)?;
                        Ok(Value::Iter(obj, at))
                    }
                    Named::Count => {
                        let at = self.position(host, obj, one(args)?)?;
                        Ok((at != END).into())
                    }
                    Named::Clear => {
                        self.destroy_all(host, obj)?;
                        self.clear(host, obj, 0)?;
                        Ok(Value::Null)
                    }
                    Named::At => self.at_index(host, on, one(args)?),
                    Named::Erase => {
                        let at = match one(args)? {
                            Value::Iter(_, at) => at,
                            // By its key: says how many there were.
                            key => {
                                let at = self.position(host, obj, key)?;
                                self.remove_at(host, obj, at)?;
                                return Ok((at != END).into());
                            }
                        };
                        self.remove_at(host, obj, at)?;
                        let end = at >= self.count(host, obj)?;
                        Ok(Value::Iter(obj, if end { END } else { at }))
                    }
                    // Everything between two iterators; what is there stays.
                    Named::Insert if let [Value::Iter(from, start), Value::Iter(_, end)] = *args => {
                        let count = self.count(host, from)?;
                        for at in start.min(count)..end.min(count) {
                            let entry = Value::Iter(from, at);
                            let key = self.get(host, entry, self.first)?;
                            if self.position(host, obj, key)? == END {
                                let value = self.get(host, entry, self.second)?;
                                self.put(host, obj, key, value)?;
                            }
                        }
                        Ok(Value::Null)
                    }
                    Named::Insert | Named::Emplace | Named::Put => {
                        let (key, value) = match *args {
                            [key, value, ..] => (key, value),
                            [pair] => {
                                (self.at_index(host, pair, Value::Int(0))?, self.at_index(host, pair, Value::Int(1))?)
                            }
                            _ => return fail(),
                        };
                        self.put(host, obj, key, value)?;
                        let _ = of;
                        Ok(Value::Null)
                    }
                    _ => fail(),
                }
            }
            Some(Node::Text(text)) => match method {
                Named::At => self.at_index(host, on, one(args)?),
                Named::Clear => {
                    self.clear(host, obj, 0)?;
                    Ok(Value::Null)
                }
                Named::Append => {
                    let mut text = text.clone();
                    text.push_str(&self.string(host, one(args)?)?);
                    let text = self.new_text(host, text);
                    self.fill(host, obj, text)?;
                    Ok(on)
                }
                Named::Push => {
                    let character = char::from(one(args)?.int()? as u8);
                    if let Some(Node::Text(text)) = host.state().store.node_mut(obj) {
                        text.push(character);
                    }
                    Ok(Value::Null)
                }
                Named::Resize => {
                    let length = one(args)?.int()?.max(0) as usize;
                    if let Some(Node::Text(text)) = host.state().store.node_mut(obj) {
                        let end = (0..=text.len().min(length)).rev().find(|e| text.is_char_boundary(*e)).unwrap_or(0);
                        text.truncate(end);
                    }
                    Ok(Value::Null)
                }
                // `(place, length, text)` or `(place, length, count, character)`.
                Named::Replace => {
                    let characters: Vec<char> = text.chars().collect();
                    let [place, length] = [0, 1].map(|n| args.get(n).map_or(Ok(0), |v| v.int()));
                    let place = place?.clamp(0, characters.len() as i64) as usize;
                    let end = place + length?.clamp(0, (characters.len() - place) as i64) as usize;
                    let new = match (args.get(2).copied(), args.get(3)) {
                        (Some(count), Some(character)) => {
                            let character = char::from(character.int()? as u8);
                            character.to_string().repeat(count.int()?.clamp(0, 1 << 16) as usize)
                        }
                        (Some(new), None) => self.string(host, new)?,
                        _ => String::new(),
                    };
                    let before = characters[..place].iter();
                    let text = before.copied().chain(new.chars()).chain(characters[end..].iter().copied()).collect();
                    let text = self.new_text(host, text);
                    self.fill(host, obj, text)?;
                    Ok(on)
                }
                Named::Substring => {
                    let start = one(args)?.int()?.max(0) as usize;
                    let count = args.get(1).map_or(Ok(i64::MAX), |v| v.int())?.max(0) as usize;
                    let text = text.chars().skip(start).take(count).collect();
                    Ok(self.new_text(host, text))
                }
                Named::Compare => {
                    let text = text.clone();
                    let other = self.string(host, one(args)?)?;
                    Ok(Value::Int(text.cmp(&other) as i64))
                }
                Named::Find => {
                    let text = text.clone();
                    let what = match one(args)? {
                        Value::Int(char) => (char as u8 as char).to_string(),
                        other => self.string(host, other)?,
                    };
                    let start = args.get(1).map_or(Ok(0), |v| v.int())?.max(0) as usize;
                    // Places are counted in letters, as everywhere here.
                    let from = text.char_indices().nth(start).map_or(text.len(), |(at, _)| at);
                    let found = text[from..].find(&what).map(|at| text[..from + at].chars().count());
                    Ok(Value::Int(found.map_or(-1, |at| at as i64)))
                }
                _ => fail(),
            },
            Some(_) => fail(),
            None => Err(Error::new("this object does not exist any more")),
        }
    }

    /// Moves the last entry of a `std::set` where it belongs.
    fn sort_last<H: Host>(&self, host: &mut H, set: Obj) -> Result<()> {
        if !host.state().store.slot(set).is_some_and(|s| s.sorted) {
            return Ok(());
        }
        let Some((last, others)) = host.state().list(set).and_then(|l| l.split_last()) else { return Ok(()) };
        let (last, others) = (*last, others.to_vec());
        let texts = self.is_text(host, last);
        let mut at = others.len();
        while at > 0 {
            let other = others[at - 1];
            let less = match texts {
                true => self.string(host, last)? < self.string(host, other)?,
                false => binary(Op::Lt, last, other)?.truth(),
            };
            if !less {
                break;
            }
            at -= 1;
        }
        if let Some(Node::List { values, .. }) = host.state().store.node_mut(set) {
            values[at..].rotate_right(1);
        }
        Ok(())
    }

    fn list_method<H: Host>(
        &self,
        host: &mut H,
        obj: Obj,
        of: u32,
        method: Named,
        args: &mut [Value],
    ) -> Result<Value> {
        let on = Value::Obj(obj);
        let bits = matches!(self.types.kind(of), Kind::Num(crate::ast::Ty::Bool));
        let values = match host.state().store.node(obj) {
            Some(Node::List { values, .. }) => values,
            _ => return Err(Error::new("this is not a list")),
        };
        Ok(match method {
            Named::Any => values.iter().any(|v| v.truth()).into(),
            Named::None => (!values.iter().any(|v| v.truth())).into(),
            Named::All => values.iter().all(|v| v.truth()).into(),
            Named::Count => match args.first() {
                None => Value::Int(values.iter().filter(|v| v.truth()).count() as i64),
                Some(value) => Value::Int(values.iter().filter(|v| *v == value).count() as i64),
            },
            Named::Front => self.at_index(host, on, Value::Int(0))?,
            Named::Back => {
                let last = values.len() as i64 - 1;
                self.at_index(host, on, Value::Int(last))?
            }
            Named::At | Named::Test => self.at_index(host, on, one(args)?)?,
            Named::Set if args.is_empty() => {
                if let Some(Node::List { values, .. }) = host.state().store.node_mut(obj) {
                    values.iter_mut().for_each(|v| *v = Value::Int(1));
                }
                on
            }
            Named::Set => {
                let value = args.get(1).is_none_or(|v| v.truth());
                self.put(host, obj, args[0], value.into())?;
                on
            }
            Named::Reset if !args.is_empty() => {
                self.put(host, obj, args[0], Value::Int(0))?;
                on
            }
            Named::Reset => {
                self.clear(host, obj, 0)?;
                on
            }
            Named::Clear => {
                self.destroy_all(host, obj)?;
                self.clear(host, obj, 0)?;
                if let Some(Node::List { values, .. }) = host.state().store.node_mut(obj)
                    && !bits
                {
                    values.clear();
                }
                Value::Null
            }
            Named::Push => {
                let end = values.len() as i64;
                match args.first() {
                    Some(value) => {
                        self.put(host, obj, Value::Int(end), *value)?;
                    }
                    None => {
                        if let Some(Node::List { values, .. }) = host.state().store.node_mut(obj) {
                            values.push(self.types.start(of));
                        }
                    }
                }
                self.at_index(host, on, Value::Int(end))?
            }
            Named::Fill => {
                let count = values.len();
                for at in 0..count {
                    self.put(host, obj, Value::Int(at as i64), one(args)?)?;
                }
                Value::Null
            }
            Named::Pop => {
                let last = values.len() as u32;
                self.remove_at(host, obj, last.wrapping_sub(1))?;
                Value::Null
            }
            Named::Resize => {
                let length = one(args)?.int()?.clamp(0, 1 << 17) as usize;
                let start = match args.get(1) {
                    Some(value) => fit(crate::ast::Ty::Any, *value),
                    None => self.types.start(of),
                };
                if let Some(Node::List { values, .. }) = host.state().store.node_mut(obj) {
                    values.resize(length, start);
                }
                Value::Null
            }
            Named::PopFront => {
                if !values.is_empty() {
                    self.remove_at(host, obj, 0)?;
                }
                Value::Null
            }
            Named::Erase if args.len() == 2 => {
                let (Value::Iter(_, from), Value::Iter(_, to)) = two(args)? else {
                    return Err(Error::new("needs a range"));
                };
                let end = values.len() as u32;
                for at in (from.min(end)..to.min(end)).rev() {
                    self.remove_at(host, obj, at)?;
                }
                Value::Iter(obj, if from >= self.count(host, obj)? { END } else { from })
            }
            Named::Erase => {
                let at = match one(args)? {
                    Value::Iter(_, at) => at,
                    value => {
                        let at = self.position(host, obj, value)?;
                        self.remove_at(host, obj, at)?;
                        return Ok((at != END).into());
                    }
                };
                self.remove_at(host, obj, at)?;
                let end = at >= self.count(host, obj)?;
                Value::Iter(obj, if end { END } else { at })
            }
            Named::Find => Value::Iter(obj, self.position(host, obj, one(args)?)?),
            Named::Insert => {
                match *args {
                    // Everything between two iterators.
                    [_, Value::Iter(from, start), Value::Iter(..)] => {
                        for at in start.min(self.count(host, from)?)..self.count(host, from)? {
                            let value = self.element(host, from, at)?;
                            let end = self.count(host, obj)?;
                            self.put(host, obj, Value::Int(end.into()), value)?;
                        }
                    }
                    [Value::Iter(_, at), value] => {
                        let end = self.count(host, obj)?;
                        self.put(host, obj, Value::Int(end.into()), value)?;
                        if let Some(Node::List { values, .. }) = host.state().store.node_mut(obj)
                            && at < end
                        {
                            values[at as usize..].rotate_right(1);
                        }
                    }
                    // A set.
                    [value] if self.position(host, obj, value)? == END => {
                        let end = self.count(host, obj)?;
                        self.put(host, obj, Value::Int(end.into()), value)?;
                        self.sort_last(host, obj)?;
                    }
                    _ => {}
                }
                Value::Null
            }
            _ => return Err(Error::new(format!("{method:?} does not work with a list"))),
        })
    }
}
