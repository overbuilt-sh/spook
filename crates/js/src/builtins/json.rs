use super::*;
use std::rc::Rc;

use crate::compiler::{Cache, Site};
use crate::hash::FastMap;
use crate::heap::{Atom, Elements, ShapeId};
use crate::string::StringBuilder;
use crate::vm::ErrorKind;

pub(super) fn set_up(vm: &mut Vm) {
    let json = vm.new_object();
    vm.methods(
        json,
        &[
            ("isRawJSON", 1, |vm, call| {
                let is_raw =
                    matches!(call.arg(vm, 0), Value::Object(id) if matches!(vm.heap[id].kind, Kind::RawJson));
                Ok(is_raw.into())
            }),
            ("parse", 2, parse),
            ("rawJSON", 1, raw_json),
            ("stringify", 3, stringify),
        ],
    );
    vm.tag(json, "JSON");
    vm.define_global("JSON", json.into());
    vm.intrinsics_mut().json = json;
}

/// What was parsed, for a reviver that wants to see the source text.
enum Snapshot {
    Primitive { value: Value, start: usize, end: usize },
    Array(Vec<Snapshot>),
    Object(Vec<(PropertyKey, Snapshot)>),
}

struct Parser<'a> {
    vm: &'a mut Vm,
    text: &'a JsString,
    at: usize,
    keeps_source: bool,
    /// Names of properties found before, by their first and last unit and length.
    /// Most texts repeat a few of them.
    known: [Option<Atom>; KNOWN],
}

const KNOWN: usize = 64;

type Parsed = (Value, Option<Snapshot>);

impl<'a> Parser<'a> {
    fn new(vm: &'a mut Vm, text: &'a JsString, keeps_source: bool) -> Self {
        Self { vm, text, at: 0, keeps_source, known: [None; KNOWN] }
    }

    /// The name of a property and the colon after it.
    fn key(&mut self) -> JsResult<PropertyKey> {
        let start = self.at + 1;
        let mut place = None;
        if self.peek() == Some(b'"')
            && let end = self.text.next_escaped(start)
            && end > start + 1
            && self.text.at(end) == Some(0x22)
            && let Some((first, last)) = self.text.at(start).zip(self.text.at(end - 1))
        {
            let hash = usize::from(first) ^ usize::from(last) << 2 ^ (end - start) << 1;
            place = Some(hash % KNOWN);
            if let Some(atom) = self.known[hash % KNOWN]
                && self.text.is_at(start..end, &self.vm.heap[atom].text)
            {
                self.at = end + 1;
                return Ok(atom.into());
            }
        }
        #[cfg(test)]
        tests::NAMED.set(tests::NAMED.get() + 1);
        let name = self.string()?;
        if let Some(index) = name.as_index() {
            return Ok(PropertyKey::Index(index));
        }
        let atom = self.vm.heap.intern(&name);
        if let Some(place) = place {
            self.known[place] = Some(atom);
        }
        Ok(atom.into())
    }

    fn peek(&self) -> Option<u8> {
        // Anything outside Latin-1 is unexpected wherever this is used.
        self.text.at(self.at).map(|u| u8::try_from(u).unwrap_or(0))
    }

    fn skip_space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.at += 1;
        }
    }

    fn fail<T>(&mut self) -> JsResult<T> {
        let message = match self.text.code_point_at(self.at) {
            None => "Unexpected end of JSON input".to_owned(),
            Some((point, _)) => {
                let c = char::from_u32(point).unwrap_or(char::REPLACEMENT_CHARACTER);
                format!("Unexpected token '{c}' in JSON at position {}", self.at)
            }
        };
        self.vm.throw(ErrorKind::Syntax, &message)
    }

    fn expect(&mut self, byte: u8) -> JsResult<()> {
        if self.peek() != Some(byte) {
            return self.fail();
        }
        self.at += 1;
        Ok(())
    }

    fn document(&mut self) -> JsResult<Parsed> {
        let result = self.value()?;
        self.skip_space();
        if self.at < self.text.len() { self.fail() } else { Ok(result) }
    }

    fn value(&mut self) -> JsResult<Parsed> {
        self.vm.tick()?;
        self.skip_space();
        let start = self.at;
        let value = match self.peek() {
            Some(b'{') => return self.object(),
            Some(b'[') => return self.array(),
            Some(b'"') => {
                let text = self.string()?;
                self.vm.new_js_string(text)
            }
            Some(b't') => self.word("true", Value::TRUE)?,
            Some(b'f') => self.word("false", Value::FALSE)?,
            Some(b'n') => self.word("null", Value::Null)?,
            Some(b'-' | b'0'..=b'9') => self.number()?,
            _ => return self.fail(),
        };
        let snapshot = self.keeps_source.then_some(Snapshot::Primitive { value, start, end: self.at });
        Ok((value, snapshot))
    }

    fn word(&mut self, word: &str, value: Value) -> JsResult {
        for byte in word.bytes() {
            self.expect(byte)?;
        }
        Ok(value)
    }

    fn digits(&mut self) -> JsResult<()> {
        if !matches!(self.peek(), Some(b'0'..=b'9')) {
            return self.fail();
        }
        while let Some(b'0'..=b'9') = self.peek() {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> JsResult {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        if self.peek() == Some(b'0') {
            self.at += 1
        } else {
            self.digits()?
        }
        let mut is_integer = true;
        if self.peek() == Some(b'.') {
            is_integer = false;
            self.at += 1;
            self.digits()?;
        }
        if let Some(b'e' | b'E') = self.peek() {
            is_integer = false;
            self.at += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.at += 1;
            }
            self.digits()?;
        }
        if is_integer && self.at - start < 16 {
            let is_negative = self.text.at(start) == Some(u16::from(b'-'));
            let digits = start + usize::from(is_negative)..self.at;
            let value = digits.fold(0u64, |n, i| n * 10 + u64::from(self.text.at(i).unwrap_or(48) - 48));
            return Ok(Value::Number(if is_negative { -(value as f64) } else { value as f64 }));
        }
        let text = self.text.slice(start, self.at).to_string();
        Ok(Value::Number(text.parse().unwrap_or(f64::NAN)))
    }

    /// The contents of the string literal that starts here.
    fn string(&mut self) -> JsResult<JsString> {
        self.expect(b'"')?;
        let mut out: Option<StringBuilder> = None;
        let mut start = self.at;
        loop {
            self.at = self.text.next_escaped(self.at);
            let Some(unit) = self.text.at(self.at) else { return self.fail() };
            match unit {
                0x22 => {
                    let end = self.at;
                    self.at += 1;
                    let Some(mut out) = out else { return Ok(self.text.slice(start, end)) };
                    out.push_range(self.text, start, end);
                    return Ok(out.finish());
                }
                0x5C => {
                    let out = out.get_or_insert_default();
                    out.push_range(self.text, start, self.at);
                    self.at += 1;
                    let unit = match self.peek() {
                        Some(c @ (b'"' | b'\\' | b'/')) => u16::from(c),
                        Some(b'b') => 8,
                        Some(b'f') => 12,
                        Some(b'n') => 10,
                        Some(b'r') => 13,
                        Some(b't') => 9,
                        Some(b'u') => {
                            let mut value = 0;
                            for _ in 0..4 {
                                self.at += 1;
                                let digit = self.peek().and_then(|c| char::from(c).to_digit(16));
                                let Some(digit) = digit else { return self.fail() };
                                value = value * 16 + digit as u16;
                            }
                            value
                        }
                        _ => return self.fail(),
                    };
                    out.push_unit(unit);
                    self.at += 1;
                    start = self.at;
                }
                _ => return self.fail(),
            }
        }
    }

    fn array(&mut self) -> JsResult<Parsed> {
        self.vm.check_native_stack()?;
        self.at += 1;
        let mut values = Vec::new();
        let mut snapshots = Vec::new();
        self.skip_space();
        if self.peek() == Some(b']') {
            self.at += 1;
        } else {
            loop {
                let (value, snapshot) = self.value()?;
                values.push(value.into());
                snapshots.extend(snapshot);
                self.skip_space();
                if self.peek() == Some(b',') {
                    self.at += 1;
                    continue;
                }
                self.expect(b']')?;
                break;
            }
        }
        let array = self.vm.new_packed_array(values);
        Ok((array.into(), self.keeps_source.then_some(Snapshot::Array(snapshots))))
    }

    fn object(&mut self) -> JsResult<Parsed> {
        self.vm.check_native_stack()?;
        self.at += 1;
        let object = self.vm.new_object();
        let mut snapshots = Vec::new();
        self.skip_space();
        if self.peek() == Some(b'}') {
            self.at += 1;
        } else {
            loop {
                self.skip_space();
                let key = self.key()?;
                self.skip_space();
                self.expect(b':')?;
                let (value, snapshot) = self.value()?;
                self.vm.heap.put(object, key, value, Flags::ALL);
                if let Some(snapshot) = snapshot {
                    snapshots.retain(|(k, _)| *k != key);
                    snapshots.push((key, snapshot));
                }
                self.skip_space();
                if self.peek() == Some(b',') {
                    self.at += 1;
                    continue;
                }
                self.expect(b'}')?;
                break;
            }
        }
        Ok((object.into(), self.keeps_source.then_some(Snapshot::Object(snapshots))))
    }
}

impl Vm {
    pub(crate) fn parse_json(&mut self, text: &JsString) -> JsResult {
        Ok(Parser::new(self, text, false).document()?.0)
    }
}

fn parse(vm: &mut Vm, call: &Call) -> JsResult {
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let reviver = call.arg(vm, 1);
    if !vm.is_callable(reviver) {
        return vm.parse_json(&text);
    }
    let (value, snapshot) = Parser::new(vm, &text, true).document()?;
    let root = vm.new_object();
    let empty = vm.names.empty;
    vm.heap.put(root, empty, value, Flags::ALL);
    revive(vm, root, empty.into(), reviver, snapshot.as_ref(), &text)
}

/// `InternalizeJSONProperty`
fn revive(
    vm: &mut Vm,
    holder: ObjectId,
    key: PropertyKey,
    reviver: Value,
    snapshot: Option<&Snapshot>,
    text: &JsString,
) -> JsResult {
    vm.check_native_stack()?;
    let value = vm.get(holder, key)?;
    let context = vm.new_object();
    if let Value::Object(object) = value {
        if vm.is_array(value)? {
            let parts = match snapshot {
                Some(Snapshot::Array(parts)) => parts.as_slice(),
                _ => &[],
            };
            let length = vm.length_of(object)?;
            let mut position = 0.0;
            while position < length {
                vm.tick()?;
                let key = vm.position_key(position);
                revive_property(vm, object, key, reviver, parts.get(position as usize), text)?;
                position += 1.0;
            }
        } else {
            let parts = match snapshot {
                Some(Snapshot::Object(parts)) => parts.as_slice(),
                _ => &[],
            };
            let mut keys = Vec::new();
            for key in vm.own_keys(object)? {
                if !vm.heap.is_symbol(key)
                    && vm.get_own_property(object, key)?.is_some_and(|p| p.flags.enumerable())
                {
                    keys.push(key);
                }
            }
            for key in keys {
                let part = parts.iter().find(|(k, _)| *k == key).map(|(_, part)| part);
                revive_property(vm, object, key, reviver, part, text)?;
            }
        }
    } else if let Some(Snapshot::Primitive { value: original, start, end }) = snapshot
        && vm.same_value(*original, value)
    {
        let source = vm.new_js_string(text.slice(*start, *end));
        vm.heap.put(context, vm.names.source, source, Flags::ALL);
    }
    let name = vm.heap.key_value(key);
    vm.call(reviver, holder.into(), &[name, value, context.into()])
}

fn revive_property(
    vm: &mut Vm,
    object: ObjectId,
    key: PropertyKey,
    reviver: Value,
    snapshot: Option<&Snapshot>,
    text: &JsString,
) -> JsResult<()> {
    let value = revive(vm, object, key, reviver, snapshot, text)?;
    if value.is_undefined() {
        vm.delete(object, key)?;
    } else {
        vm.create_property(object, key, value)?;
    }
    Ok(())
}

fn raw_json(vm: &mut Vm, call: &Call) -> JsResult {
    let string = vm.to_string_id(call.arg(vm, 0))?;
    let text = vm.heap.string(string);
    let is_space = |u: Option<u16>| matches!(u, None | Some(9 | 10 | 13 | 32));
    if is_space(text.at(0)) || is_space(text.at(text.len().wrapping_sub(1))) {
        return vm.throw(ErrorKind::Syntax, "Invalid text for JSON.rawJSON");
    }
    if vm.parse_json(&text)?.is_object() {
        return vm.throw(ErrorKind::Syntax, "JSON.rawJSON does not accept objects or arrays");
    }
    let object = vm.heap.new_object(None, Kind::RawJson);
    vm.heap.put(object, vm.names.raw_json, string.into(), Flags::ALL);
    vm.set_integrity(object, true)?;
    Ok(object.into())
}

struct Serializer {
    replacer: Value,
    /// The only properties to include.
    allowed: Option<Vec<PropertyKey>>,
    gap: JsString,
    indent: StringBuilder,
    stack: Vec<ObjectId>,
    out: StringBuilder,
    /// What objects of a shape have to be written, once one was.
    layouts: FastMap<ShapeId, Rc<[Entry]>>,
    /// Remembers where `toJSON` is, or that it is not, for some shapes.
    to_json: [Site; 8],
}

/// A property of all objects of a shape.
struct Entry {
    key: Atom,
    /// With quotes and the colon.
    quoted: JsString,
    /// Where its value is, unless a getter knows it.
    slot: Option<usize>,
}

fn stringify(vm: &mut Vm, call: &Call) -> JsResult {
    let replacer = call.arg(vm, 1);
    let mut allowed = None;
    if !vm.is_callable(replacer) && vm.is_array(replacer)? {
        let mut keys: Vec<PropertyKey> = Vec::new();
        let list = vm.to_object(replacer)?;
        let length = vm.length_of(list)?;
        let mut position = 0.0;
        while position < length {
            vm.tick()?;
            let item = vm.get_position(list, position)?;
            position += 1.0;
            let is_name = match item {
                Value::String(_) | Value::Number(_) => true,
                Value::Object(id) => matches!(vm.heap[id].kind, Kind::String(_) | Kind::Number(_)),
                _ => false,
            };
            if is_name {
                let name = vm.to_string_id(item)?;
                let key = vm.heap.string_key(name);
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        allowed = Some(keys);
    }
    let mut space = call.arg(vm, 2);
    if let Value::Object(id) = space {
        match vm.heap[id].kind {
            Kind::Number(_) => space = Value::Number(vm.to_number(space)?),
            Kind::String(_) => space = vm.to_string_id(space)?.into(),
            _ => {}
        }
    }
    let gap = match space {
        Value::Number(_) => {
            let count = vm.to_integer(space)?.clamp(0.0, 10.0);
            JsString::from(" ".repeat(count as usize).as_str())
        }
        Value::String(s) => vm.heap.string(s).slice(0, 10),
        _ => JsString::empty(),
    };
    let replacer = if vm.is_callable(replacer) { replacer } else { Value::Undefined };
    let mut serializer = Serializer {
        replacer,
        allowed,
        gap,
        indent: StringBuilder::new(),
        stack: Vec::new(),
        out: StringBuilder::new(),
        layouts: FastMap::default(),
        to_json: std::array::from_fn(|_| Site { key: vm.names.to_json, cache: Cache::EMPTY.into() }),
    };
    let wrapper = vm.new_object();
    let empty = vm.names.empty;
    vm.heap.put(wrapper, empty, call.arg(vm, 0), Flags::ALL);
    let value = call.arg(vm, 0);
    let Some(value) = serializer.prepare(vm, wrapper, empty.into(), value)? else {
        return Ok(Value::Undefined);
    };
    serializer.write(vm, value)?;
    Ok(vm.new_js_string(serializer.out.finish()))
}

impl Serializer {
    /// Applies `toJSON` and the replacer. `None` if the value cannot be written.
    fn prepare(
        &mut self,
        vm: &mut Vm,
        holder: ObjectId,
        key: PropertyKey,
        mut value: Value,
    ) -> JsResult<Option<Value>> {
        if matches!(value, Value::Object(_) | Value::BigInt(_)) {
            let place = value.as_object().map_or(0, |id| vm.heap[id].shape.index() % self.to_json.len());
            let site = &self.to_json[place];
            let to_json = match vm.cached_get(value.into(), site) {
                Some(found) => found.get(),
                None => vm.get_at_site(value, site)?,
            };
            if vm.is_callable(to_json) {
                let name = vm.heap.key_value(key);
                value = vm.call(to_json, value, &[name])?;
            }
        }
        if !self.replacer.is_undefined() {
            let name = vm.heap.key_value(key);
            value = vm.call(self.replacer, holder.into(), &[name, value])?;
        }
        if let Value::Object(id) = value {
            match vm.heap[id].kind {
                Kind::Number(_) => value = Value::Number(vm.to_number(value)?),
                Kind::String(_) => value = vm.to_string_id(value)?.into(),
                Kind::Boolean(b) => value = b.into(),
                Kind::BigInt(b) => value = Value::BigInt(b),
                _ => {}
            }
        }
        let is_unwritable = matches!(value, Value::Undefined | Value::Symbol(_)) || vm.is_callable(value);
        Ok((!is_unwritable).then_some(vm.keep(value)))
    }

    fn write(&mut self, vm: &mut Vm, value: Value) -> JsResult<()> {
        vm.tick()?;
        match value {
            Value::Bool(b) => self.out.push_str(if b { "true" } else { "false" }),
            Value::Number(n) if n.is_finite() => self.out.push_str(&crate::numeric::number_to_string(n)),
            Value::String(s) => {
                let text = vm.heap.string(s);
                quote(&mut self.out, &text);
            }
            Value::BigInt(_) => return vm.throw_type("Do not know how to serialize a BigInt"),
            Value::Object(object) => {
                if let Kind::RawJson = vm.heap[object].kind {
                    let raw = vm.get(object, vm.names.raw_json)?;
                    self.out.push(&vm.to_js_string(raw)?);
                    return Ok(());
                }
                if self.stack.contains(&object) {
                    return vm.throw_type("Converting circular structure to JSON");
                }
                vm.check_native_stack()?;
                self.stack.push(object);
                let is_array = vm.is_array(value)?;
                let outer = self.indent.len();
                self.indent.push(&self.gap);
                if is_array {
                    self.array(vm, object)?
                } else {
                    self.object(vm, object)?
                };
                if !self.gap.is_empty() {
                    let indent = std::mem::take(&mut self.indent).finish();
                    self.indent.push(&indent.slice(0, outer));
                }
                self.stack.pop();
            }
            _ => self.out.push_str("null"),
        }
        if self.out.len() > crate::heap::MAX_STRING {
            return vm.throw_range("Invalid string length");
        }
        Ok(())
    }

    fn new_line(&mut self, inner: bool) {
        if !self.gap.is_empty() {
            self.out.push_str("\n");
            let indent = self.indent.clone().finish();
            let length = if inner { indent.len() } else { indent.len() - self.gap.len() };
            self.out.push_range(&indent, 0, length);
        }
    }

    fn array(&mut self, vm: &mut Vm, array: ObjectId) -> JsResult<()> {
        let length = vm.length_of(array)?;
        self.out.push_str("[");
        let mut position = 0.0;
        while position < length {
            if position > 0.0 {
                self.out.push_str(",");
            }
            self.new_line(true);
            let key = vm.position_key(position);
            let value = match (&vm.heap[array].kind, &vm.heap[array].elements, key) {
                (Kind::Array { .. }, Elements::Dense(values, flags), PropertyKey::Index(index))
                    if !flags.is_accessor()
                        && let Some(value) = values.get(index as usize)
                        && !value.is_empty() =>
                {
                    value.get()
                }
                _ => vm.get(array, key)?,
            };
            match self.prepare(vm, array, key, value)? {
                Some(value) => self.write(vm, value)?,
                None => self.out.push_str("null"),
            }
            position += 1.0;
        }
        if length > 0.0 {
            self.new_line(false);
        }
        self.out.push_str("]");
        Ok(())
    }

    /// The properties of an object without a will of its own, if it is one.
    fn layout(&mut self, vm: &mut Vm, object: ObjectId) -> Option<Rc<[Entry]>> {
        let object = &vm.heap[object];
        let is_plain = matches!(object.kind, Kind::Ordinary)
            && matches!(&object.elements, Elements::Dense(values, _) if values.is_empty());
        if !is_plain || self.allowed.is_some() || !self.gap.is_empty() {
            return None;
        }
        if let Some(layout) = self.layouts.get(&object.shape) {
            return Some(Rc::clone(layout));
        }
        let shape = object.shape;
        let mut entries = Vec::new();
        for (slot, (key, flags)) in vm.heap.shapes[shape].entries.iter().enumerate() {
            if let Some(key) = *key
                && flags.enumerable()
                && !vm.heap.is_symbol(key.into())
            {
                let mut quoted = StringBuilder::new();
                quote(&mut quoted, &vm.heap[key].text);
                quoted.push_str(":");
                let slot = (!flags.is_accessor()).then_some(slot);
                entries.push(Entry { key, quoted: quoted.finish(), slot });
            }
        }
        // A getter or `toJSON` could remove a property whose name nobody else has.
        for entry in &entries {
            let name = vm.heap.key_value(entry.key.into());
            vm.keep(name);
        }
        let layout = Rc::from(entries);
        self.layouts.insert(shape, Rc::clone(&layout));
        Some(layout)
    }

    fn plain_object(&mut self, vm: &mut Vm, object: ObjectId, layout: &[Entry]) -> JsResult<()> {
        let shape = vm.heap[object].shape;
        self.out.push_str("{");
        let mut is_empty = true;
        for entry in layout {
            vm.tick()?;
            // Writing a value can run code that changes the object.
            let data = &vm.heap[object];
            let value = match entry.slot.map(|slot| data.slots[slot]) {
                Some(value) if data.shape == shape && !value.is_empty() => value.get(),
                _ => vm.get(object, entry.key)?,
            };
            let Some(value) = self.prepare(vm, object, entry.key.into(), value)? else { continue };
            if !is_empty {
                self.out.push_str(",");
            }
            is_empty = false;
            self.out.push(&entry.quoted);
            self.write(vm, value)?;
        }
        self.out.push_str("}");
        Ok(())
    }

    fn object(&mut self, vm: &mut Vm, object: ObjectId) -> JsResult<()> {
        if let Some(layout) = self.layout(vm, object) {
            return self.plain_object(vm, object, &layout);
        }
        let keys = match &self.allowed {
            Some(keys) => keys.clone(),
            None => {
                let mut keys = Vec::new();
                for key in vm.own_keys(object)? {
                    if !vm.heap.is_symbol(key)
                        && vm.get_own_property(object, key)?.is_some_and(|p| p.flags.enumerable())
                    {
                        keys.push(key);
                    }
                }
                keys
            }
        };
        self.out.push_str("{");
        let mut is_empty = true;
        for key in keys {
            vm.tick()?;
            let value = vm.get(object, key)?;
            let Some(value) = self.prepare(vm, object, key, value)? else { continue };
            if !is_empty {
                self.out.push_str(",");
            }
            is_empty = false;
            self.new_line(true);
            quote(&mut self.out, &vm.heap.key_text(key));
            self.out.push_str(if self.gap.is_empty() { ":" } else { ": " });
            self.write(vm, value)?;
        }
        if !is_empty {
            self.new_line(false);
        }
        self.out.push_str("}");
        Ok(())
    }
}

/// `QuoteJSONString`
fn quote(out: &mut StringBuilder, text: &JsString) {
    out.push_str("\"");
    let mut start = 0;
    // Latin-1 has no surrogates, which would have to be looked at one by one.
    let mut at = if text.is_latin1() { text.next_escaped(0) } else { 0 };
    while let Some((point, size)) = text.code_point_at(at) {
        let escape = match point {
            0x08 => "\\b",
            0x09 => "\\t",
            0x0A => "\\n",
            0x0C => "\\f",
            0x0D => "\\r",
            0x22 => "\\\"",
            0x5C => "\\\\",
            0..0x20 | 0xD800..0xE000 => "",
            _ => {
                at += size;
                continue;
            }
        };
        out.push_range(text, start, at);
        if escape.is_empty() {
            out.push_str(&format!("\\u{point:04x}"))
        } else {
            out.push_str(escape)
        }
        at += size;
        start = at;
        if text.is_latin1() {
            at = text.next_escaped(at);
        }
    }
    out.push_range(text, start, text.len());
    out.push_str("\"");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits, NoHooks};
    use std::cell::Cell;

    thread_local! {
        /// How many names of properties were not known from before.
        pub static NAMED: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn names_are_known_in_any_text() {
        for title in ["plain", "\u{fc}ber", "\u{65e5}\u{672c}\u{8a9e} \u{1f600}"] {
            let item = |n: usize| format!(r#"{{"title":"{title}{n}","id":{n},"{title}":[true]}}"#);
            let text = format!("[{}]", (0..50).map(item).collect::<Vec<_>>().join(","));
            let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
            NAMED.set(0);
            let value = vm.parse_json(&JsString::from(&*text)).ok().unwrap();
            assert_eq!(NAMED.get(), 3, "{title}");
            let Value::Object(list) = value else { panic!() };
            let Value::Object(last) = vm.get_position(list, 49.0).ok().unwrap() else { panic!() };
            let keys = vm.own_keys(last).ok().unwrap();
            let names: Vec<_> = keys.iter().map(|key| vm.heap.key_text(*key).to_string()).collect();
            assert_eq!(names, ["title", "id", title]);
            let value = vm.get(last, keys[0]).ok().unwrap();
            assert_eq!(vm.to_js_string(value).ok().unwrap().to_string(), format!("{title}49"));
        }
    }

    #[test]
    fn escapes_are_found_at_every_place() {
        for filler in ["a", "\u{e9}", "\u{3042}"] {
            for length in 0..70 {
                for end in ["\"", "\\", "\u{1f}", "\0"] {
                    let text =
                        JsString::from(&*format!("{}{end}{}", filler.repeat(length), filler.repeat(20)));
                    for start in [0, length / 2, length] {
                        assert_eq!(text.next_escaped(start), length, "{filler} {length} {start}");
                    }
                    assert_eq!(text.next_escaped(length + 1), length + 21);
                }
            }
        }
    }
}
