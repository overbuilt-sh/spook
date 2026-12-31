//! Everything scripts can create: objects, strings, environments and so on.
//!
//! Values refer to it by generational handles. Collection happens only when
//! the VM asks for it, see `gc.rs` and `Heap::recent`.

mod arena;
mod gc;
mod map;
mod memory;
mod object;
mod shape;
mod slots;

use std::ops::{Index, IndexMut};

pub use arena::{Arena, Handle};
pub use gc::{Marker, Trace};
pub use map::{MapData, MapKey};
pub(crate) use memory::Waiting;
pub use memory::Waker;
pub use memory::{Memory, SharedBytes, SharedMemory};
pub use object::*;
pub use shape::{Flags, Shape, ShapeId};
pub use slots::Slots;

use crate::hash::FastMap;
use crate::string::{JsString, StringBuilder};
use crate::value::{Packed, Value};
use shape::MAX_SHARED;

pub type ObjectId = Handle<Object>;
pub type StringId = Handle<StringCell>;
pub type Atom = Handle<AtomData>;
pub type EnvironmentId = Handle<Environment>;
pub type BigIntId = Handle<num_bigint::BigInt>;

/// The longest string scripts can make, in code units.
pub const MAX_STRING: usize = (1 << 29) - 24;
/// Shorter concatenations are copied right away.
const MIN_ROPE: usize = 24;

/// An interned string, symbol or private name: anything that names a property.
#[derive(Debug)]
pub struct AtomData {
    pub text: JsString,
    pub kind: AtomKind,
    /// The string value for a string atom, made on first use.
    string: Option<StringId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomKind {
    String,
    Symbol {
        has_description: bool,
        /// Made by `Symbol.for`.
        registered: bool,
    },
    Private,
}

impl Default for AtomData {
    fn default() -> Self {
        Self { text: JsString::empty(), kind: AtomKind::Private, string: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PropertyKey {
    /// An array index, up to 2^32 - 2.
    Index(u32),
    Atom(Atom),
}

impl From<Atom> for PropertyKey {
    fn from(atom: Atom) -> Self {
        Self::Atom(atom)
    }
}

impl From<u32> for PropertyKey {
    fn from(index: u32) -> Self {
        Self::Index(index)
    }
}

#[derive(Debug)]
enum StringData {
    Flat(JsString),
    /// A concatenation that nobody has looked at yet.
    Rope(StringId, StringId, usize),
}

#[derive(Debug)]
pub struct StringCell {
    data: StringData,
    /// The property this string names, once asked for.
    key: Option<PropertyKey>,
}

impl Default for StringCell {
    fn default() -> Self {
        Self { data: StringData::Flat(JsString::empty()), key: None }
    }
}

/// Variables that outlive their function's stack frame.
#[derive(Debug, Default)]
pub struct Environment {
    pub parent: Option<EnvironmentId>,
    pub slots: Slots,
}

/// Objects that are always made with the same properties.
#[derive(Clone, Copy, Debug)]
pub enum Layout {
    Function,
    Constructor,
    AsyncFunction,
    Generator,
    AsyncGenerator,
    IteratorResult,
    SloppyArguments,
    StrictArguments,
}

const LAYOUTS: usize = Layout::StrictArguments as usize + 1;

#[derive(Debug, Default)]
pub struct Heap {
    pub objects: Arena<Object>,
    pub shapes: Arena<Shape>,
    strings: Arena<StringCell>,
    atoms: Arena<AtomData>,
    pub environments: Arena<Environment>,
    bigints: Arena<num_bigint::BigInt>,
    atom_table: FastMap<JsString, Atom>,
    /// `Symbol.for` symbols.
    pub registry: FastMap<JsString, Atom>,
    /// Shapes without properties, by prototype and rules. Objects with other
    /// rules never share shapes, so what is remembered about a shape never
    /// applies to the wrong ones.
    root_shapes: FastMap<(Option<ObjectId>, Rules), ShapeId>,
    /// Some of these again, without an exotic one, where a new object finds them faster.
    recent_roots: [Option<(ObjectId, ShapeId)>; 16],
    /// Shapes that new functions start with, by what properties they have.
    layouts: [Option<(ObjectId, ShapeId)>; LAYOUTS],
    /// One-unit Latin-1 strings.
    units: Vec<StringId>,
    /// How many full collections there were.
    pub collections: u32,
    /// Everything allocated since the last safe point of the running code.
    /// Native code may hold these without rooting them any other way.
    pub recent: Vec<Packed>,
    /// Approximate bytes allocated since the last collection.
    pub allocated: usize,
    /// Approximate bytes that survived the last collection.
    pub live: usize,
    /// Bytes allocated between the last full collection and the last one. Older
    /// things may have grown by that much, which `live` does not know.
    pub since_full: usize,
    /// Objects like `document.all`, which pass for `undefined` in conditions. Hardly any page has one.
    pub undetectable: Vec<ObjectId>,
    /// Old objects of the host.
    hosts: Vec<ObjectId>,
    /// Changes when an object that is someone's prototype changes its layout.
    pub prototype_epoch: u32,
}

impl Index<ObjectId> for Heap {
    type Output = Object;
    #[inline]
    fn index(&self, id: ObjectId) -> &Object {
        &self.objects[id]
    }
}

impl IndexMut<ObjectId> for Heap {
    #[inline]
    fn index_mut(&mut self, id: ObjectId) -> &mut Object {
        &mut self.objects[id]
    }
}

impl Index<Atom> for Heap {
    type Output = AtomData;
    fn index(&self, id: Atom) -> &AtomData {
        &self.atoms[id]
    }
}

impl Index<BigIntId> for Heap {
    type Output = num_bigint::BigInt;
    fn index(&self, id: BigIntId) -> &num_bigint::BigInt {
        &self.bigints[id]
    }
}

impl Heap {
    pub fn new() -> Self {
        let mut heap = Self { shapes: Arena::with_many_generations(), ..Self::default() };
        for unit in 0..=255u8 {
            let id = heap.new_string(JsString::from_latin1(&[unit]));
            heap.units.push(id);
        }
        heap.recent.clear();
        heap
    }

    // Strings.

    fn insert_string(&mut self, data: StringData, bytes: usize) -> StringId {
        self.allocated += bytes + 48;
        let id = self.strings.insert(StringCell { data, key: None });
        self.recent.push(Value::String(id).into());
        id
    }

    pub fn new_string(&mut self, string: JsString) -> StringId {
        if string.len() == 1
            && let Some(id) = string.at(0).and_then(|u| self.units.get(usize::from(u)))
        {
            return *id;
        }
        let bytes = string.len() * if string.is_latin1() { 1 } else { 2 };
        self.insert_string(StringData::Flat(string), bytes)
    }

    pub fn string_len(&self, id: StringId) -> usize {
        match &self.strings[id].data {
            StringData::Flat(s) => s.len(),
            StringData::Rope(_, _, len) => *len,
        }
    }

    /// A string of one unit.
    #[inline]
    pub fn unit_string(&mut self, unit: u16) -> StringId {
        match self.units.get(usize::from(unit)) {
            Some(id) => *id,
            None => self.new_string(JsString::from_units(&[unit])),
        }
    }

    /// The contents of a string value, unless it is still in parts.
    #[inline]
    pub fn flat(&self, id: StringId) -> Option<&JsString> {
        match &self.strings[id].data {
            StringData::Flat(string) => Some(string),
            StringData::Rope(..) => None,
        }
    }

    #[inline]
    pub fn unit_at(&mut self, id: StringId, index: usize) -> Option<u16> {
        if let Some(string) = self.flat(id) {
            return string.at(index);
        }
        self.flatten(id).at(index)
    }

    pub fn equal_strings(&mut self, left: StringId, right: StringId) -> bool {
        if left == right {
            return true;
        }
        // Those that named a property before have the same key if they are equal.
        if let (Some(left), Some(right)) = (self.strings[left].key, self.strings[right].key) {
            return left == right;
        }
        if self.string_len(left) != self.string_len(right) {
            return false;
        }
        match (self.flat(left), self.flat(right)) {
            (Some(left), Some(right)) => left == right,
            _ => self.string(left) == self.string(right),
        }
    }

    /// The contents of a string value.
    #[inline]
    pub fn string(&mut self, id: StringId) -> JsString {
        if let StringData::Flat(s) = &self.strings[id].data {
            return s.clone();
        }
        self.flatten(id)
    }

    fn flatten(&mut self, id: StringId) -> JsString {
        let string = self.flatten_latin1(id).unwrap_or_else(|| {
            let mut out = StringBuilder::new();
            let mut pending = vec![id];
            while let Some(id) = pending.pop() {
                match &self.strings[id].data {
                    StringData::Flat(s) => out.push(s),
                    StringData::Rope(left, right, _) => pending.extend([*right, *left]),
                }
            }
            out.finish()
        });
        self.allocated += string.len();
        self.strings[id].data = StringData::Flat(string.clone());
        string
    }

    /// The same if all parts have one byte per unit, as nearly all have.
    fn flatten_latin1(&self, id: StringId) -> Option<JsString> {
        JsString::write_latin1(self.string_len(id), |mut out| {
            let mut pending = vec![id];
            while let Some(id) = pending.pop() {
                match &self.strings[id].data {
                    StringData::Flat(JsString::Latin1(part)) => {
                        let (place, rest) = out.split_at_mut(part.len());
                        place.copy_from_slice(part);
                        out = rest;
                    }
                    StringData::Flat(JsString::Utf16(_)) => return None,
                    StringData::Rope(left, right, _) => pending.extend([*right, *left]),
                }
            }
            Some(())
        })
    }

    /// Joins two strings whose combined length has been checked.
    pub fn concat(&mut self, left: StringId, right: StringId) -> StringId {
        let (left_len, right_len) = (self.string_len(left), self.string_len(right));
        if left_len == 0 {
            return right;
        }
        if right_len == 0 {
            return left;
        }
        let len = left_len + right_len;
        if len >= MIN_ROPE {
            return self.insert_string(StringData::Rope(left, right, len), 0);
        }
        if let (StringData::Flat(JsString::Latin1(left)), StringData::Flat(JsString::Latin1(right))) =
            (&self.strings[left].data, &self.strings[right].data)
        {
            let mut joined = [0; MIN_ROPE];
            joined[..left_len].copy_from_slice(left);
            joined[left_len..len].copy_from_slice(right);
            return self.new_string(JsString::from_latin1(&joined[..len]));
        }
        let mut out = StringBuilder::new();
        out.push(&self.string(left));
        out.push(&self.string(right));
        self.new_string(out.finish())
    }

    pub fn new_bigint(&mut self, value: num_bigint::BigInt) -> Value {
        self.allocated += 48 + (value.bits() / 8) as usize;
        let value = Value::BigInt(self.bigints.insert(value));
        self.recent.push(value.into());
        value
    }

    // Atoms and property keys.

    pub fn intern(&mut self, text: &JsString) -> Atom {
        if let Some(atom) = self.atom_table.get(text) {
            // The table does not keep atoms alive, so whoever asked has to.
            self.recent.extend(self.atoms[*atom].string.map(|id| Packed::new(Value::String(id))));
            return *atom;
        }
        self.allocated += 96 + text.len();
        let atom = self.atoms.insert(AtomData { text: text.clone(), kind: AtomKind::String, string: None });
        self.atom_table.insert(text.clone(), atom);
        // Keeps the atom alive until something uses it.
        let string = self.insert_string(StringData::Flat(text.clone()), 0);
        self.strings[string].key = Some(PropertyKey::Atom(atom));
        self.atoms[atom].string = Some(string);
        atom
    }

    pub fn new_symbol(&mut self, description: Option<JsString>, kind: AtomKind) -> Atom {
        self.allocated += 96;
        let text = description.unwrap_or_else(JsString::empty);
        let atom = self.atoms.insert(AtomData { text, kind, string: None });
        self.recent.push(Value::Symbol(atom).into());
        atom
    }

    pub fn string_key(&mut self, id: StringId) -> PropertyKey {
        if let Some(key) = self.strings[id].key {
            return key;
        }
        let text = self.string(id);
        let key = match text.as_index() {
            Some(index) => PropertyKey::Index(index),
            None => PropertyKey::Atom(self.intern(&text)),
        };
        self.strings[id].key = Some(key);
        key
    }

    /// The key as scripts see it: a string or symbol.
    pub fn key_value(&mut self, key: PropertyKey) -> Value {
        match key {
            PropertyKey::Index(index) => {
                let text = index.to_string();
                Value::String(self.new_string(JsString::from_latin1(text.as_bytes())))
            }
            PropertyKey::Atom(atom) => {
                let data = &self.atoms[atom];
                match (data.kind, data.string) {
                    (AtomKind::String, Some(string)) => Value::String(string),
                    (AtomKind::String, None) => {
                        let text = data.text.clone();
                        Value::String(self.new_string(text))
                    }
                    _ => Value::Symbol(atom),
                }
            }
        }
    }

    /// The key's text, or a symbol's description.
    pub fn key_text(&self, key: PropertyKey) -> JsString {
        match key {
            PropertyKey::Index(index) => JsString::from_latin1(index.to_string().as_bytes()),
            PropertyKey::Atom(atom) => self.atoms[atom].text.clone(),
        }
    }

    pub fn is_symbol(&self, key: PropertyKey) -> bool {
        matches!(key, PropertyKey::Atom(a) if self.atoms[a].kind != AtomKind::String)
    }

    pub fn is_private(&self, atom: Atom) -> bool {
        self.atoms[atom].kind == AtomKind::Private
    }

    // Objects.

    pub fn root_shape(&mut self, prototype: Option<ObjectId>, rules: Rules) -> ShapeId {
        if let Some(shape) = self.root_shapes.get(&(prototype, rules)) {
            return *shape;
        }
        let shape = self.shapes.insert(Shape::new(prototype));
        self.root_shapes.insert((prototype, rules), shape);
        if let Some(id) = prototype {
            self.objects[id].is_prototype = true;
        }
        shape
    }

    pub fn new_object(&mut self, prototype: Option<ObjectId>, kind: Kind) -> ObjectId {
        self.new_object_with(prototype, kind, Slots::default())
    }

    /// Creates an object with room for its properties.
    pub fn new_object_with(&mut self, prototype: Option<ObjectId>, kind: Kind, slots: Slots) -> ObjectId {
        let shape = self.first_shape(prototype, kind.rules());
        self.insert_object(shape, |object| {
            object.kind = kind;
            object.slots = slots;
        })
    }

    /// Creates an ordinary object with all values that belong to a shape.
    #[inline]
    pub fn new_object_like(&mut self, shape: ShapeId, slots: Slots) -> ObjectId {
        self.allocated += slots.len() * size_of::<Packed>();
        self.insert_object(shape, |object| {
            object.kind = Kind::Ordinary;
            object.slots = slots;
        })
    }

    /// Creates an empty array with room for its elements. It is made where it
    /// stays, as the processor waits when parts just written are moved together.
    pub fn new_array(&mut self, prototype: ObjectId, length: u32, room: usize) -> ObjectId {
        let shape = self.first_shape(Some(prototype), Rules::Usual);
        self.insert_object(shape, |object| {
            object.kind = Kind::Array { length, length_writable: true };
            if let Elements::Dense(values, _) = &mut object.elements {
                values.reserve_exact(room);
            }
        })
    }

    /// The shape of an object without properties.
    #[inline]
    fn first_shape(&mut self, prototype: Option<ObjectId>, rules: Rules) -> ShapeId {
        match prototype {
            Some(prototype) if rules == Rules::Usual => {
                let place = prototype.index() % self.recent_roots.len();
                match self.recent_roots[place] {
                    Some((known, shape)) if known == prototype => shape,
                    _ => {
                        let shape = self.root_shape(Some(prototype), rules);
                        self.recent_roots[place] = Some((prototype, shape));
                        shape
                    }
                }
            }
            _ => self.root_shape(prototype, rules),
        }
    }

    #[inline]
    fn insert_object(&mut self, shape: ShapeId, fill: impl FnOnce(&mut Object)) -> ObjectId {
        self.allocated += size_of::<Object>() + 32;
        let id = self.objects.insert_with(|object| {
            object.shape = shape;
            fill(object);
        });
        self.recent.push(Packed::object(id));
        id
    }

    /// Creates an object with the same properties as all others of a layout.
    pub fn new_object_of(
        &mut self,
        layout: Layout,
        prototype: ObjectId,
        kind: Kind,
        properties: &[(Atom, Value, Flags)],
    ) -> ObjectId {
        if let Some((known, shape)) = self.layouts[layout as usize]
            && known == prototype
        {
            self.allocated += properties.len() * size_of::<Packed>();
            return self.insert_object(shape, |object| {
                object.kind = kind;
                properties.iter().for_each(|(_, value, _)| object.slots.push(Packed::new(*value)));
            });
        }
        let slots = Slots::with_capacity(properties.len());
        let object = self.new_object_with(Some(prototype), kind, slots);
        for (key, value, flags) in properties {
            self.add_property(object, *key, *value, *flags);
        }
        self.layouts[layout as usize] = Some((prototype, self.objects[object].shape));
        object
    }

    /// Gives an object without properties those of another one, if both are
    /// ordinary and it takes no more than a copy. Says whether it did.
    pub fn copy_layout(&mut self, target: ObjectId, source: ObjectId) -> bool {
        let (to, from) = (&self.objects[target], &self.objects[source]);
        let (Some(old), Some(new)) = (self.shapes.get(to.shape), self.shapes.get(from.shape)) else {
            return false;
        };
        let is_plain =
            |object: &Object| matches!(object.kind, Kind::Ordinary) && object.elements.dense_len() == 0;
        if !is_plain(to)
            || !is_plain(from)
            || matches!(from.elements, Elements::Sparse(_))
            || !old.entries.is_empty()
            || !old.is_shared
            || !new.is_shared
            || old.prototype != new.prototype
            || to.is_prototype
            || !to.extensible
            || new.entries.iter().any(|(key, flags)| *flags != Flags::ALL || key.is_none())
        {
            return false;
        }
        let (shape, slots) = (from.shape, from.slots.clone());
        self.allocated += slots.len() * size_of::<Packed>();
        let target = &mut self.objects[target];
        (target.shape, target.slots) = (shape, slots);
        true
    }

    pub fn prototype(&self, id: ObjectId) -> Option<ObjectId> {
        self.shapes[self.objects[id].shape].prototype
    }

    fn layout_changed(&mut self, id: ObjectId) {
        if self.objects[id].is_prototype {
            self.prototype_epoch = self.prototype_epoch.wrapping_add(1);
        }
    }

    pub fn set_prototype(&mut self, id: ObjectId, prototype: Option<ObjectId>) {
        let old = self.objects[id].shape;
        if self.shapes[old].prototype == prototype {
            return;
        }
        if let Some(prototype) = prototype {
            self.objects[prototype].is_prototype = true;
        }
        let shape = if self.shapes[old].entries.is_empty() {
            self.root_shape(prototype, self.objects[id].kind.rules())
        } else {
            let shape = self.own_shape(id);
            self.shapes[shape].prototype = prototype;
            shape
        };
        self.objects[id].shape = shape;
        self.layout_changed(id);
    }

    /// Makes sure no other object has `id`'s shape and that nothing remembered
    /// about it stays valid, so that it can be changed in place.
    pub fn own_shape(&mut self, id: ObjectId) -> ShapeId {
        let old = self.objects[id].shape;
        let shape = if self.shapes[old].is_shared {
            let unique = self.shapes[old].to_unique();
            self.allocated += unique.entries.len() * 32 + 128;
            self.shapes.insert(unique)
        } else {
            self.shapes.renew(old)
        };
        self.objects[id].shape = shape;
        shape
    }

    #[inline]
    pub fn find_property(&self, id: ObjectId, key: Atom) -> Option<(usize, Flags)> {
        self.shapes[self.objects[id].shape].find(key)
    }

    /// Appends the values of an array or of `arguments`, if reading them one by
    /// one would find just these. Says whether it did.
    pub fn append_list(&self, id: ObjectId, length_name: Atom, out: &mut Vec<Packed>, most: usize) -> bool {
        let object = &self.objects[id];
        let Elements::Dense(values, flags) = &object.elements else { return false };
        let length = match &object.kind {
            Kind::Array { length, .. } => Some(f64::from(*length)),
            Kind::Arguments(_) => match self.find_property(id, length_name) {
                Some((slot, flags)) if !flags.is_accessor() => object.slots[slot].as_number(),
                _ => None,
            },
            _ => None,
        };
        if length != Some(values.len() as f64)
            || flags.is_accessor()
            || values.len() > most
            || values.iter().any(|v| v.is_empty())
        {
            return false;
        }
        let first = out.len();
        out.extend_from_slice(values);
        if let Kind::Arguments(Some(mapped)) = &object.kind {
            let slots = &self.environments[mapped.environment].slots;
            for (value, slot) in out[first..].iter_mut().zip(&mapped.slots) {
                if let Some(slot) = slot {
                    *value = slots[*slot as usize];
                }
            }
        }
        true
    }

    /// Adds a property the object does not have.
    pub fn add_property(&mut self, id: ObjectId, key: Atom, value: Value, flags: Flags) {
        self.allocated += size_of::<Packed>();
        let old = self.objects[id].shape;
        let shape = &self.shapes[old];
        if shape.is_shared && shape.entries.len() < MAX_SHARED {
            let next = match shape.transitions.get(&(key, flags)) {
                Some(next) => *next,
                None => {
                    let mut next = shape.to_unique();
                    next.is_shared = true;
                    next.push(key, flags);
                    self.allocated += next.entries.len() * 16 + 128;
                    let next = self.shapes.insert(next);
                    self.shapes[old].transitions.insert((key, flags), next);
                    next
                }
            };
            self.objects[id].shape = next;
        } else {
            let shape = self.own_shape(id);
            self.shapes[shape].push(key, flags);
        }
        self.objects[id].slots.push(value.into());
        self.layout_changed(id);
    }

    pub fn set_property_flags(&mut self, id: ObjectId, slot: usize, flags: Flags) {
        let shape = self.objects[id].shape;
        if self.shapes[shape].entries[slot].1 == flags {
            return;
        }
        let shape = self.own_shape(id);
        self.shapes[shape].entries[slot].1 = flags;
        self.layout_changed(id);
    }

    pub fn remove_property(&mut self, id: ObjectId, slot: usize) {
        let shape_id = self.own_shape(id);
        let object = &mut self.objects[id];
        let shape = &mut self.shapes[shape_id];
        shape.delete(slot);
        object.slots[slot] = Packed::UNDEFINED;
        if shape.deleted > 8 && shape.deleted as usize * 2 > shape.entries.len() {
            let old = std::mem::take(&mut object.slots);
            let mut old = old.iter().copied();
            let mut kept = Slots::with_capacity(shape.entries.len() - shape.deleted as usize);
            shape.entries.retain(|(key, _)| {
                let value = old.next().unwrap_or_default();
                if key.is_some() {
                    kept.push(value);
                }
                key.is_some()
            });
            object.slots = kept;
            shape.deleted = 0;
            shape.rebuild_index();
        }
        self.layout_changed(id);
    }

    /// Defines or replaces a named or indexed property, without any checks.
    pub fn put(&mut self, id: ObjectId, key: impl Into<PropertyKey>, value: Value, flags: Flags) {
        match key.into() {
            PropertyKey::Index(index) => {
                let object = &mut self.objects[id];
                let before = object.elements.dense_len();
                object.elements.insert(index, value, flags);
                let grown = object.elements.dense_len().saturating_sub(before).max(1);
                self.allocated += grown * size_of::<Packed>();
                if let Kind::Array { length, .. } = &mut object.kind {
                    *length = (*length).max(index + 1);
                }
            }
            PropertyKey::Atom(atom) => match self.find_property(id, atom) {
                Some((slot, _)) => {
                    self.objects[id].slots[slot] = value.into();
                    self.set_property_flags(id, slot, flags);
                }
                None => self.add_property(id, atom, value, flags),
            },
        }
    }

    /// The value of an own data property, if it is one.
    pub fn own_value(&self, id: ObjectId, key: Atom) -> Option<Value> {
        let (slot, flags) = self.find_property(id, key)?;
        (!flags.is_accessor()).then(|| self.objects[id].slots[slot].get())
    }

    #[inline]
    pub fn is_undetectable(&self, id: ObjectId) -> bool {
        !self.undetectable.is_empty() && self.undetectable.contains(&id)
    }

    // Environments.

    #[inline]
    pub fn new_environment(&mut self, parent: Option<EnvironmentId>, slots: Slots) -> EnvironmentId {
        self.allocated += 48 + slots.len() * size_of::<Packed>();
        self.environments.insert_with(|environment| {
            environment.parent = parent;
            environment.slots = slots;
        })
    }
}
