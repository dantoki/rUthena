//! Structs as text that outlives a map: to save them, or to hand them to
//! another map. Only what differs from the start value is written, by name,
//! so a struct that gains or loses a field with an update can still be read.

use serde_json::{Map as Fields, Value as Json};

use crate::bytes::bytes_of;
use crate::store::{Kind, Node, Obj, Place};
use crate::vm::Value;
use crate::{Error, Host, Program, Result};

/// How deep structs may be inside of each other.
const DEEPEST: u32 = 32;

impl Program {
    /// Everything that is part of this object. What it only points to is not.
    pub fn freeze<H: Host>(&self, host: &mut H, object: Obj) -> Json {
        self.frozen(host, object, DEEPEST)
    }

    fn frozen<H: Host>(&self, host: &mut H, object: Obj, depth: u32) -> Json {
        let Some(depth) = depth.checked_sub(1) else { return Json::Null };
        match host.state().store.node(object).cloned() {
            Some(Node::Record { layout, values }) => {
                let layout = &self.types.layouts[layout as usize];
                let mut fields = Fields::new();
                for ((name, ty), value) in layout.fields.iter().zip(&values) {
                    let value = self.frozen_value(host, *value, self.types.inside(*ty), depth);
                    if !value.is_null() {
                        fields.insert(self.text(*name).to_owned(), value);
                    }
                }
                if fields.is_empty() { Json::Null } else { Json::Object(fields) }
            }
            Some(Node::List { of, values }) => {
                let inside = self.types.inside(of);
                let mut list: Vec<Json> = Vec::with_capacity(values.len());
                for value in values {
                    list.push(self.frozen_value(host, value, inside, depth));
                }
                while list.last().is_some_and(Json::is_null) {
                    list.pop();
                }
                if list.is_empty() { Json::Null } else { Json::Array(list) }
            }
            Some(Node::Map(map)) => {
                let inside = self.types.inside(map.of);
                let mut fields = Fields::new();
                for (key, value) in &map.entries {
                    let value = self.frozen_value(host, *value, inside, depth);
                    // An entry counts even if it is zero.
                    let key = map.texts.get(key).map_or_else(|| key.to_string(), |text| format!("={text}"));
                    fields.insert(key, value);
                }
                if fields.is_empty() { Json::Null } else { Json::Object(fields) }
            }
            Some(Node::Text(text)) if !text.is_empty() => Json::String(text),
            _ => Json::Null,
        }
    }

    fn frozen_value<H: Host>(&self, host: &mut H, value: Value, inside: bool, depth: u32) -> Json {
        match value {
            Value::Int(0) => Json::Null,
            Value::Int(value) => value.into(),
            Value::Float(value) if value != 0.0 => value.into(),
            Value::Str(text) if inside => self.text(text).into(),
            Value::Obj(object) if inside => self.frozen(host, object, depth),
            _ => Json::Null,
        }
    }

    /// Puts back what [`freeze`](Self::freeze) wrote. What there is no field
    /// for any more is left out, all else keeps its value.
    pub fn thaw<H: Host>(&self, host: &mut H, into: Obj, from: &Json) -> Result<()> {
        match from {
            Json::Object(fields) => match host.state().store.node(into) {
                Some(Node::Record { layout, .. }) => {
                    let layout = &self.types.layouts[*layout as usize];
                    for (name, value) in fields {
                        let Some(at) = self.name(name).and_then(|n| layout.index.get(&n)) else { continue };
                        let (name, ty) = layout.fields[*at as usize];
                        match value {
                            Json::Object(_) | Json::Array(_) | Json::String(_) if self.types.inside(ty) => {
                                let part = self.get(host, Value::Obj(into), name)?.obj()?;
                                self.thaw(host, part, value)?;
                            }
                            value => {
                                if let Some(value) = number(value) {
                                    self.set(host, Value::Obj(into), name, value)?;
                                }
                            }
                        }
                    }
                    Ok(())
                }
                Some(Node::Map(map)) => {
                    let inside = self.types.inside(map.of);
                    for (key, value) in fields {
                        let key = match key.strip_prefix('=') {
                            Some(text) => self.new_text(host, text.to_owned()),
                            None => Value::Int(key.parse().map_err(|_| Error::new("a key is not a number"))?),
                        };
                        self.thaw_entry(host, into, key, value, inside)?;
                    }
                    Ok(())
                }
                // It was something else before an update.
                _ => Ok(()),
            },
            Json::Array(list) => {
                let Some(Node::List { of, values }) = host.state().store.node(into) else { return Ok(()) };
                let (inside, length) = (self.types.inside(*of), values.len());
                for (at, value) in list.iter().enumerate() {
                    if !value.is_null() || at >= length {
                        self.thaw_entry(host, into, Value::Int(at as i64), value, inside)?;
                    }
                }
                Ok(())
            }
            Json::String(text) => {
                if matches!(host.state().store.node(into), Some(Node::Text(_))) {
                    let text = self.new_text(host, text.clone());
                    self.fill(host, into, text)?;
                } else if let Some((list, at)) = self.in_buffer(host, Value::Obj(into)) {
                    // Bytes may be written as a text, one character each.
                    let bytes = bytes_of(text);
                    let room = self.count(host, list)? as usize;
                    self.write_buffer(host, list, at, &bytes[..bytes.len().min(room)])?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn thaw_entry<H: Host>(&self, host: &mut H, into: Obj, key: Value, value: &Json, inside: bool) -> Result<()> {
        if inside {
            // Looking at a new place in a list or map makes the entry.
            if let Some(Node::List { of, values }) = host.state().store.node(into)
                && let Value::Int(at) = key
                && at as usize >= values.len()
            {
                let of = *of;
                if matches!(self.types.kind(of), Kind::Any) {
                    return Ok(());
                }
                let place = if into.place() == Place::Live { Place::Live } else { Place::Temp };
                let made = self.new_value(host, of, place, 0)?;
                if let Some(Node::List { values, .. }) = host.state().store.node_mut(into) {
                    values.push(made);
                }
            }
            let part = self.at_index(host, Value::Obj(into), key)?;
            if let Value::Obj(part) = part {
                self.thaw(host, part, value)?;
            }
        } else {
            self.put(host, into, key, number(value).unwrap_or(Value::Int(0)))?;
        }
        Ok(())
    }
}

fn number(value: &Json) -> Option<Value> {
    match value {
        Json::Number(number) => match number.as_i64() {
            Some(number) => Some(Value::Int(number)),
            None => number.as_f64().map(Value::Float),
        },
        Json::Bool(value) => Some((*value).into()),
        _ => None,
    }
}
