//! The essential internal methods of objects and what is built on them.

use super::property::{Property, Slot};
use super::*;
use crate::heap::{AtomKind, Elements, PropertyKey, Rules};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreferredType {
    Default,
    Number,
    String,
}

/// A possibly incomplete property descriptor.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Descriptor {
    pub value: Option<Value>,
    pub get: Option<Value>,
    pub set: Option<Value>,
    pub writable: Option<bool>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
}

impl Descriptor {
    pub fn data(value: Value, flags: Flags) -> Self {
        Self {
            value: Some(value),
            writable: Some(flags.writable()),
            enumerable: Some(flags.enumerable()),
            configurable: Some(flags.configurable()),
            ..Self::default()
        }
    }

    pub fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    pub fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }
}

impl From<Property> for Descriptor {
    fn from(property: Property) -> Self {
        let flags = property.flags;
        match property.slot {
            Slot::Data(value) => Self::data(value, flags),
            Slot::Accessor { get, set } => Self {
                get: Some(get),
                set: Some(set),
                enumerable: Some(flags.enumerable()),
                configurable: Some(flags.configurable()),
                ..Self::default()
            },
        }
    }
}

impl Vm {
    /// Protects a value that native code may hold while scripts run.
    #[inline]
    pub fn keep(&mut self, value: Value) -> Value {
        self.keep_packed(value.into());
        value
    }

    #[inline(always)]
    pub(crate) fn keep_packed(&mut self, value: Packed) -> Packed {
        if value.is_in_heap() {
            self.heap.recent.push(value);
        }
        value
    }

    /// From now on scripts cannot change what an object and those behind it
    /// inherit from.
    pub fn settle_prototypes(&mut self, object: ObjectId) {
        let mut next = Some(object);
        while let Some(object) = next {
            self.heap[object].is_settled = true;
            next = self.heap.prototype(object);
        }
    }

    fn is_fixed(&self, object: ObjectId) -> bool {
        matches!(&self.heap[object].kind, Kind::Host(host) if host.class.as_ref().is_some_and(|c| c.is_fixed()))
    }

    /// The object that a host object stands for, if any.
    fn stand_in(&mut self, object: ObjectId) -> Option<ObjectId> {
        match &self.heap[object].kind {
            Kind::Host(host)
                if host.rules == Rules::Own
                    && let Some(class) = &host.class =>
            {
                Rc::clone(class).stands_for(self, object)
            }
            _ => None,
        }
    }

    // [[GetOwnProperty]]

    /// Whether an object has a property of its own, and if scripts can list it.
    pub(crate) fn own_property_flags(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
    ) -> JsResult<Option<Flags>> {
        if let PropertyKey::Atom(name) = key
            && name != self.names.length
            && self.heap[object].has_only_usual_names()
        {
            return Ok(self.heap.find_property(object, name).map(|(_, flags)| flags));
        }
        Ok(self.get_own_property(object, key)?.map(|property| property.flags))
    }

    pub(crate) fn get_own_property(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
    ) -> JsResult<Option<Property>> {
        match &self.heap[object].kind {
            Kind::Proxy(_) => return self.proxy_get_own_property(object, key),
            Kind::Namespace(_) => return self.namespace_property(object, key),
            Kind::TypedArray(_) => {
                if let Some(index) = self.typed_array_index(key) {
                    let is_immutable = self.typed_array_is_immutable(object);
                    let flags = if is_immutable { Flags::ENUMERABLE } else { Flags::ALL };
                    let value = self.typed_array_get(object, index);
                    return Ok(value.map(|v| Property::data(v, flags)));
                }
            }
            Kind::Host(host) if let Some(class) = host.class_for(key) => {
                let class = Rc::clone(class);
                if let Some(target) = class.stands_for(self, object) {
                    return self.get_own_property(target, key);
                }
                if let Some((value, flags)) = class.get(self, object, key)? {
                    self.keep(value);
                    return Ok(Some(Property::data(value, flags)));
                }
            }
            _ => {}
        }
        Ok(self.ordinary_own_property(object, key))
    }

    /// The same, for scripts that ask for the descriptor.
    pub(crate) fn describe_property(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
    ) -> JsResult<Option<Property>> {
        if let Kind::Host(host) = &self.heap[object].kind
            && let Some(class) = host.class_for(key)
        {
            let class = Rc::clone(class);
            if class.stands_for(self, object).is_none()
                && let Some([get, set]) = class.accessors(self, object, key)
            {
                let flags = Flags::CONFIGURABLE.with(Flags::ACCESSOR, true);
                return Ok(Some(Property { slot: Slot::Accessor { get, set }, flags }));
            }
        }
        self.get_own_property(object, key)
    }

    /// Check for an expando without invoking the host's property hooks.
    pub fn has_ordinary_own_property(&mut self, object: ObjectId, key: PropertyKey) -> bool {
        self.ordinary_own_property(object, key).is_some()
    }

    /// An own property that can be found without running any script.
    pub(crate) fn ordinary_own_property(&mut self, object: ObjectId, key: PropertyKey) -> Option<Property> {
        let (value, flags) = match key {
            PropertyKey::Index(index) => {
                let data = &self.heap[object];
                match (data.elements.get(index), &data.kind) {
                    (Some((value, flags)), Kind::Arguments(Some(mapped))) => {
                        let slot = mapped.slots.get(index as usize).copied().flatten();
                        let value = slot.map_or(value, |slot| {
                            self.heap.environments[mapped.environment].slots[slot as usize].get()
                        });
                        (value, flags)
                    }
                    (Some(found), _) => found,
                    (None, Kind::String(string)) => {
                        let string = *string;
                        let unit = self.heap.unit_at(string, index as usize)?;
                        let value = self.heap.unit_string(unit).into();
                        (value, Flags::ENUMERABLE)
                    }
                    _ => return None,
                }
            }
            PropertyKey::Atom(atom) => match self.heap.find_property(object, atom) {
                Some((slot, flags)) => {
                    let mut value = self.heap[object].slots[slot].get();
                    if value.is_empty() {
                        value = self.materialize(object, slot);
                    }
                    (value, flags)
                }
                None if atom == self.names.length => match self.heap[object].kind {
                    Kind::Array { length, length_writable } => {
                        (Value::from(length), Flags::NONE.with(Flags::WRITABLE, length_writable))
                    }
                    Kind::String(string) => (Value::from(self.heap.string_len(string)), Flags::NONE),
                    _ => return None,
                },
                None => return None,
            },
        };
        Some(self.property_from(value, flags))
    }

    pub(crate) fn property_from(&self, value: Value, flags: Flags) -> Property {
        if flags.is_accessor()
            && let Value::Object(pair) = value
            && let Kind::Accessor { get, set } = self.heap[pair].kind
        {
            return Property { slot: Slot::Accessor { get: get.get(), set: set.get() }, flags };
        }
        Property::data(value, flags)
    }

    /// Creates the value of an empty slot when it is first needed. These are the
    /// `prototype` of functions and `Temporal` of global objects.
    #[cold]
    pub(crate) fn materialize(&mut self, object: ObjectId, slot: usize) -> Value {
        if self.heap[object].kind.closure().is_some() {
            return self.materialize_prototype(object, slot);
        }
        let Some(realm) = self.realms.iter().position(|realm| realm.global == object) else {
            return Value::Undefined;
        };
        let value: Value = crate::builtins::temporal_of(self, realm as u32).into();
        self.heap[object].slots[slot] = value.into();
        value
    }

    fn materialize_prototype(&mut self, function: ObjectId, slot: usize) -> Value {
        let Some(closure) = self.heap[function].kind.closure() else { return Value::Undefined };
        let intrinsics = &self.realms[closure.realm as usize].intrinsics;
        let (is_async, is_generator) = (closure.code.is_async, closure.code.is_generator);
        let parent = match (is_generator, is_async) {
            (true, true) => intrinsics.async_generator_prototype,
            (true, false) => intrinsics.generator_prototype,
            _ => intrinsics.object_prototype,
        };
        let prototype = self.heap.new_object(Some(parent), Kind::Ordinary);
        if !is_generator {
            self.heap.put(prototype, self.names.constructor, function.into(), Flags::HIDDEN);
        }
        self.heap[function].slots[slot] = Packed::object(prototype);
        prototype.into()
    }

    // [[DefineOwnProperty]]

    pub(crate) fn define_own_property(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        descriptor: Descriptor,
    ) -> JsResult<bool> {
        match (&self.heap[object].kind, key) {
            (Kind::Proxy(_), _) => return self.proxy_define(object, key, descriptor),
            (Kind::Array { .. }, PropertyKey::Atom(atom)) if atom == self.names.length => {
                return self.define_array_length(object, descriptor);
            }
            (Kind::Array { length, length_writable }, PropertyKey::Index(index)) => {
                if index >= *length && !length_writable {
                    return Ok(false);
                }
            }
            (Kind::Arguments(Some(_)), PropertyKey::Index(index)) => {
                return Ok(self.define_mapped_argument(object, index, descriptor));
            }
            (Kind::TypedArray(_), _) => {
                if let Some(index) = self.typed_array_index(key) {
                    let Some(current) = self.typed_array_get(object, index) else { return Ok(false) };
                    if self.typed_array_is_immutable(object) {
                        return Ok(descriptor.configurable != Some(true)
                            && descriptor.enumerable != Some(false)
                            && !descriptor.is_accessor()
                            && descriptor.writable != Some(true)
                            && descriptor.value.is_none_or(|v| self.same_value(v, current)));
                    }
                    if descriptor.configurable == Some(false)
                        || descriptor.enumerable == Some(false)
                        || descriptor.is_accessor()
                        || descriptor.writable == Some(false)
                    {
                        return Ok(false);
                    }
                    if let Some(value) = descriptor.value {
                        self.typed_array_set(object, index, value)?;
                    }
                    return Ok(true);
                }
            }
            (Kind::Namespace(_), _) => {
                if self.is_private_key(key) {
                    return Ok(false);
                }
                let Some(current) = self.get_own_property(object, key)? else { return Ok(false) };
                let Slot::Data(value) = current.slot else { return Ok(false) };
                let is_symbol = self.heap.is_symbol(key);
                let same_value = descriptor.value.is_none_or(|v| self.same_value(v, value));
                return Ok(descriptor.configurable != Some(true)
                    && descriptor.enumerable.is_none_or(|e| e != is_symbol)
                    && !descriptor.is_accessor()
                    && descriptor.writable.is_none_or(|w| w != is_symbol)
                    && same_value);
            }
            (Kind::Host(host), _) if let Some(class) = host.class_for(key) => {
                let class = Rc::clone(class);
                if let Some(target) = class.stands_for(self, object) {
                    return self.define_own_property(target, key, descriptor);
                }
                if descriptor.is_accessor() {
                    // No index of a list takes any.
                    if class.only_indexes()
                        && matches!(key, PropertyKey::Index(_))
                        && let Some(done) = class.set(self, object, key, Value::Undefined)?
                    {
                        return Ok(done);
                    }
                    if class.get(self, object, key)?.is_some() {
                        return Ok(false);
                    }
                } else if let Some(done) =
                    class.set(self, object, key, descriptor.value.unwrap_or_default())?
                {
                    return Ok(done);
                }
            }
            _ => {}
        }
        Ok(self.ordinary_define(object, key, descriptor))
    }

    /// `ValidateAndApplyPropertyDescriptor`
    pub(crate) fn ordinary_define(&mut self, object: ObjectId, key: PropertyKey, new: Descriptor) -> bool {
        let Some(current) = self.ordinary_own_property(object, key) else {
            let is_private = matches!(key, PropertyKey::Atom(a) if self.heap.is_private(a));
            if !self.heap[object].extensible && !is_private {
                return false;
            }
            let flags = Flags::NONE
                .with(Flags::ENUMERABLE, new.enumerable == Some(true))
                .with(Flags::CONFIGURABLE, new.configurable == Some(true));
            if new.is_accessor() {
                let (get, set) = (new.get.unwrap_or_default(), new.set.unwrap_or_default());
                self.put_accessor(object, key, get, set, flags);
            } else {
                let flags = flags.with(Flags::WRITABLE, new.writable == Some(true));
                self.heap.put(object, key, new.value.unwrap_or_default(), flags);
            }
            return true;
        };

        let old = current.flags;
        let was_accessor = matches!(current.slot, Slot::Accessor { .. });
        if !old.configurable() {
            let changes_kind = (new.is_accessor() && !was_accessor) || (new.is_data() && was_accessor);
            if new.configurable == Some(true)
                || new.enumerable.is_some_and(|e| e != old.enumerable())
                || changes_kind
            {
                return false;
            }
            match current.slot {
                Slot::Accessor { get, set } => {
                    if new.get.is_some_and(|g| g != get) || new.set.is_some_and(|s| s != set) {
                        return false;
                    }
                }
                Slot::Data(value) if !old.writable() => {
                    if new.writable == Some(true) {
                        return false;
                    }
                    if let Some(new_value) = new.value
                        && !self.same_value(new_value, value)
                    {
                        return false;
                    }
                }
                Slot::Data(_) => {}
            }
        }
        let flags = Flags::NONE
            .with(Flags::ENUMERABLE, new.enumerable.unwrap_or(old.enumerable()))
            .with(Flags::CONFIGURABLE, new.configurable.unwrap_or(old.configurable()));
        if new.is_accessor() || (was_accessor && !new.is_data()) {
            let (old_get, old_set) = match current.slot {
                Slot::Accessor { get, set } => (get, set),
                Slot::Data(_) => (Value::Undefined, Value::Undefined),
            };
            self.put_accessor(object, key, new.get.unwrap_or(old_get), new.set.unwrap_or(old_set), flags);
        } else {
            let old_value = match current.slot {
                Slot::Data(value) => value,
                Slot::Accessor { .. } => Value::Undefined,
            };
            let writable = new.writable.unwrap_or(!was_accessor && old.writable());
            let flags = flags.with(Flags::WRITABLE, writable);
            self.heap.put(object, key, new.value.unwrap_or(old_value), flags);
        }
        true
    }

    /// Defines an accessor property without checks.
    pub(crate) fn put_accessor(
        &mut self,
        object: ObjectId,
        key: impl Into<PropertyKey>,
        get: Value,
        set: Value,
        flags: Flags,
    ) {
        let pair = self.heap.new_object(None, Kind::Accessor { get: get.into(), set: set.into() });
        let flags = flags.with(Flags::WRITABLE, false).with(Flags::ACCESSOR, true);
        self.heap.put(object, key, pair.into(), flags);
    }

    /// `ArraySetLength`
    fn define_array_length(&mut self, object: ObjectId, new: Descriptor) -> JsResult<bool> {
        let mut new_length = None;
        if let Some(value) = new.value {
            let length = self.to_uint32(value)?;
            if f64::from(length) != self.to_number(value)? {
                return self.throw_range("Invalid array length");
            }
            new_length = Some(length);
        }
        let Kind::Array { length, length_writable } = self.heap[object].kind else { return Ok(false) };
        if new.configurable == Some(true) || new.enumerable == Some(true) || new.is_accessor() {
            return Ok(false);
        }
        if !length_writable && new.writable == Some(true) {
            return Ok(false);
        }
        if let Some(new_length) = new_length
            && new_length != length
        {
            if !length_writable {
                return Ok(false);
            }
            let reached = self.truncate_array(object, new_length);
            if reached != new_length {
                self.set_array_length(object, reached, new.writable != Some(false));
                return Ok(false);
            }
        }
        let length = new_length.unwrap_or(length);
        self.set_array_length(object, length, length_writable && new.writable != Some(false));
        Ok(true)
    }

    fn set_array_length(&mut self, object: ObjectId, new: u32, writable: bool) {
        if let Kind::Array { length, length_writable } = &mut self.heap[object].kind {
            *length = new;
            *length_writable = writable;
        }
    }

    /// Deletes elements from `length` on. Returns the length it got to, which
    /// is higher if an element could not be deleted.
    fn truncate_array(&mut self, object: ObjectId, length: u32) -> u32 {
        match &mut self.heap[object].elements {
            Elements::Dense(values, flags) => {
                if values.len() > length as usize {
                    if !flags.configurable() {
                        return values.len() as u32;
                    }
                    values.truncate(length as usize);
                }
                length
            }
            Elements::Sparse(map) => {
                while let Some((index, (_, flags))) = map.last_key_value() {
                    let index = *index;
                    if index < length {
                        break;
                    }
                    if !flags.configurable() {
                        return index + 1;
                    }
                    map.remove(&index);
                }
                length
            }
        }
    }

    fn define_mapped_argument(&mut self, object: ObjectId, index: u32, new: Descriptor) -> bool {
        // Bring the stored element up to date first.
        let current = self.ordinary_own_property(object, index.into());
        let Kind::Arguments(Some(mapped)) = &mut self.heap[object].kind else { return false };
        let environment = mapped.environment;
        let slot = mapped.slots.get_mut(index as usize).and_then(Option::take);
        if let (Some(_), Some(Property { slot: Slot::Data(value), flags })) = (slot, current) {
            self.heap.put(object, index, value, flags);
        }
        let defined = self.ordinary_define(object, index.into(), new);
        let Some(slot) = slot else { return defined };
        if defined && let Some(value) = new.value {
            self.heap.environments[environment].slots[slot as usize] = value.into();
        }
        if (!defined || (!new.is_accessor() && new.writable != Some(false)))
            && let Kind::Arguments(Some(mapped)) = &mut self.heap[object].kind
        {
            mapped.slots[index as usize] = Some(slot);
        }
        defined
    }

    // [[HasProperty]]

    pub fn has_property(&mut self, object: ObjectId, key: impl Into<PropertyKey>) -> JsResult<bool> {
        let key = key.into();
        let mut next = Some(object);
        while let Some(object) = next {
            match &self.heap[object].kind {
                Kind::Proxy(_) => return self.proxy_has(object, key),
                Kind::TypedArray(_) => {
                    if let Some(index) = self.typed_array_index(key) {
                        return Ok(self.typed_array_get(object, index).is_some());
                    }
                }
                Kind::Namespace(_) => return self.namespace_has(object, key),
                Kind::Host(_) => {
                    if let Some(target) = self.stand_in(object) {
                        return self.has_property(target, key);
                    }
                }
                _ => {}
            }
            if self.get_own_property(object, key)?.is_some() {
                return Ok(true);
            }
            self.tick()?;
            next = self.heap.prototype(object);
        }
        Ok(false)
    }

    // [[Get]]

    /// Reads a property like `object.key` does.
    pub fn get(&mut self, object: ObjectId, key: impl Into<PropertyKey>) -> JsResult {
        self.get_with(object, key.into(), object.into())
    }

    /// Reads a property of any value, which must not be undefined or null.
    pub fn get_value(&mut self, value: Value, key: impl Into<PropertyKey>) -> JsResult {
        let key = key.into();
        let start = match value {
            Value::Object(object) => object,
            Value::String(string) => match key {
                PropertyKey::Index(index) if (index as usize) < self.heap.string_len(string) => {
                    let unit = self.heap.unit_at(string, index as usize).unwrap_or(0);
                    return Ok(self.heap.unit_string(unit).into());
                }
                PropertyKey::Atom(atom) if atom == self.names.length => {
                    return Ok(Value::from(self.heap.string_len(string)));
                }
                _ => self.intrinsics().string_prototype,
            },
            Value::Undefined | Value::Null | Value::Empty => {
                let what = self.describe(value);
                let key = self.heap.key_text(key);
                return self.throw_type(&format!("Cannot read properties of {what} (reading '{key}')"));
            }
            _ => self.prototype_of_primitive(value),
        };
        self.get_with(start, key, value)
    }

    pub(crate) fn prototype_of_primitive(&self, value: Value) -> ObjectId {
        let intrinsics = self.intrinsics();
        match value {
            Value::Bool(_) => intrinsics.boolean_prototype,
            Value::Number(_) => intrinsics.number_prototype,
            Value::String(_) => intrinsics.string_prototype,
            Value::Symbol(_) => intrinsics.symbol_prototype,
            Value::BigInt(_) => intrinsics.bigint_prototype,
            _ => intrinsics.object_prototype,
        }
    }

    pub(crate) fn get_with(&mut self, object: ObjectId, key: PropertyKey, receiver: Value) -> JsResult {
        if let PropertyKey::Index(index) = key
            && let Some(value) = self.fast_element(Packed::object(object), index)
        {
            return Ok(self.keep_packed(value).get());
        }
        let mut next = Some(object);
        while let Some(object) = next {
            // Most properties are ordinary values, or not there.
            if let PropertyKey::Atom(atom) = key
                && atom != self.names.length
                && self.heap[object].has_only_usual_names()
            {
                match self.heap.find_property(object, atom) {
                    Some((slot, flags)) => {
                        let value = self.heap[object].slots[slot];
                        if !flags.is_accessor() && !value.is_empty() {
                            return Ok(self.keep_packed(value).get());
                        }
                    }
                    None => {
                        self.tick()?;
                        next = self.heap.prototype(object);
                        continue;
                    }
                }
            }
            let property = if self.heap[object].is_exotic() {
                match &self.heap[object].kind {
                    Kind::Proxy(_) => return self.proxy_get(object, key, receiver),
                    Kind::TypedArray(_) => {
                        if let Some(index) = self.typed_array_index(key) {
                            return Ok(self.typed_array_get(object, index).unwrap_or_default());
                        }
                    }
                    Kind::Host(_) => {
                        if let Some(target) = self.stand_in(object) {
                            return self.get_with(target, key, receiver);
                        }
                    }
                    _ => {}
                }
                self.get_own_property(object, key)?
            } else {
                self.ordinary_own_property(object, key)
            };
            match property {
                Some(Property { slot: Slot::Data(value), .. }) => return Ok(self.keep(value)),
                Some(Property { slot: Slot::Accessor { get, .. }, .. }) => {
                    if get.is_undefined() {
                        return Ok(Value::Undefined);
                    }
                    if (key == PropertyKey::Atom(self.names.caller)
                        || key == PropertyKey::Atom(self.names.arguments))
                        && let Some(value) = self.legacy_property(get, key, receiver)
                    {
                        return Ok(value);
                    }
                    return self.call(get, receiver, &[]);
                }
                None => {}
            }
            self.tick()?;
            next = self.heap.prototype(object);
        }
        Ok(Value::Undefined)
    }

    // [[Set]]

    /// Writes a property like `object.key = value` in strict mode.
    pub fn set(&mut self, object: ObjectId, key: impl Into<PropertyKey>, value: Value) -> JsResult<()> {
        let key = key.into();
        if !self.set_with(object, key, value, object.into())? {
            return self.throw_read_only(key, object.into());
        }
        Ok(())
    }

    #[cold]
    pub(crate) fn throw_read_only<T>(&mut self, key: PropertyKey, object: Value) -> JsResult<T> {
        let what = self.describe(object);
        let name = self.heap.key_text(key);
        let exists = match object {
            Value::Object(id) => self.ordinary_own_property(id, key).is_some(),
            _ => true,
        };
        if exists {
            return self.throw_type(&format!("Cannot assign to read only property '{name}' of {what}"));
        }
        self.throw_type(&format!("Cannot add property {name}, {what} is not extensible"))
    }

    pub(crate) fn set_with(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        value: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        let mut next = Some(object);
        // For ordinary data properties nothing can run between finding the
        // slot and writing it. Keep that first lookup, even for computed keys.
        if let PropertyKey::Atom(name) = key
            && receiver == Value::Object(object)
        {
            while let Some(id) = next {
                let data = &self.heap[id];
                if !matches!(data.kind, Kind::Ordinary) {
                    break;
                }
                let Some((slot, flags)) = self.heap.find_property(id, name) else {
                    self.tick()?;
                    next = self.heap.prototype(id);
                    continue;
                };
                if flags.is_accessor() || data.slots[slot].is_empty() {
                    break;
                }
                if !flags.writable() {
                    return Ok(false);
                }
                if id == object {
                    self.heap[object].slots[slot] = value.into();
                    return Ok(true);
                }
                // A writable inherited property allows a new own one.
                next = None;
                break;
            }
            if next.is_none() {
                if !self.heap[object].extensible && !self.heap.is_private(name) {
                    return Ok(false);
                }
                self.heap.add_property(object, name, value, Flags::ALL);
                return Ok(true);
            }
        }
        // Resume at the first special object, accessor or lazy property.
        while let Some(object) = next {
            match &self.heap[object].kind {
                Kind::Proxy(_) => return self.proxy_set(object, key, value, receiver),
                Kind::Namespace(_) => return Ok(false),
                Kind::TypedArray(_) => {
                    if let Some(index) = self.typed_array_index(key) {
                        if self.typed_array_is_immutable(object) {
                            return Ok(false);
                        }
                        if receiver == Value::Object(object) {
                            self.typed_array_set(object, index, value)?;
                            return Ok(true);
                        }
                        if self.typed_array_get(object, index).is_none() {
                            return Ok(true);
                        }
                    }
                }
                Kind::Host(host) if let Some(class) = host.class_for(key) => {
                    let class = Rc::clone(class);
                    if let Some(target) = class.stands_for(self, object) {
                        return self.set_with(target, key, value, receiver);
                    }
                    if receiver == Value::Object(object)
                        && let Some(done) = class.set(self, object, key, value)?
                    {
                        return Ok(done);
                    }
                }
                _ => {}
            }
            let own = if self.heap[object].is_exotic() {
                self.get_own_property(object, key)?
            } else {
                self.ordinary_own_property(object, key)
            };
            match own {
                Some(Property { slot: Slot::Accessor { set, .. }, .. }) => {
                    if set.is_undefined() {
                        return Ok(false);
                    }
                    self.call(set, receiver, &[value])?;
                    return Ok(true);
                }
                Some(property) => {
                    if !property.flags.writable() {
                        return Ok(false);
                    }
                    break;
                }
                None => {}
            }
            self.tick()?;
            next = self.heap.prototype(object);
        }
        let Value::Object(target) = receiver else { return Ok(false) };
        match self.get_own_property(target, key)? {
            Some(Property { slot: Slot::Accessor { .. }, .. }) => Ok(false),
            Some(property) if !property.flags.writable() => Ok(false),
            Some(_) => {
                let descriptor = Descriptor { value: Some(value), ..Descriptor::default() };
                self.define_own_property(target, key, descriptor)
            }
            None => self.define_own_property(target, key, Descriptor::data(value, Flags::ALL)),
        }
    }

    // [[Delete]]

    pub fn delete(&mut self, object: ObjectId, key: PropertyKey) -> JsResult<bool> {
        match &self.heap[object].kind {
            Kind::Proxy(_) => return self.proxy_delete(object, key),
            Kind::TypedArray(_) => {
                if let Some(index) = self.typed_array_index(key) {
                    return Ok(self.typed_array_get(object, index).is_none());
                }
            }
            Kind::Namespace(_) => return Ok(!self.namespace_has(object, key)?),
            Kind::Host(host) if let Some(class) = host.class_for(key) => {
                let class = Rc::clone(class);
                if let Some(target) = class.stands_for(self, object) {
                    return self.delete(target, key);
                }
                if let Some(deleted) = class.delete(self, object, key)? {
                    return Ok(deleted);
                }
            }
            _ => {}
        }
        let Some(property) = self.ordinary_own_property(object, key) else { return Ok(true) };
        if !property.flags.configurable() {
            return Ok(false);
        }
        match key {
            PropertyKey::Index(index) => {
                let data = &mut self.heap[object];
                data.elements.remove(index);
                if let Kind::Arguments(Some(mapped)) = &mut data.kind
                    && let Some(slot) = mapped.slots.get_mut(index as usize)
                {
                    *slot = None;
                }
            }
            PropertyKey::Atom(atom) => {
                if let Some((slot, _)) = self.heap.find_property(object, atom) {
                    self.heap.remove_property(object, slot);
                }
            }
        }
        Ok(true)
    }

    // [[OwnPropertyKeys]]

    pub fn own_keys(&mut self, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let mut keys = Vec::new();
        let mut names = Vec::new();
        self.evaluate_deferred(object)?;
        match &self.heap[object].kind {
            Kind::Proxy(_) => return self.proxy_own_keys(object),
            Kind::Namespace(n) => {
                // Sorted by name already, where indices are names like any other.
                let exports: Vec<_> = n.exports.iter().map(|(name, ..)| *name).collect();
                let text = |name: crate::heap::Atom| self.heap[name].text.as_index();
                keys.extend(
                    exports.into_iter().map(|n| text(n).map_or(PropertyKey::Atom(n), PropertyKey::Index)),
                );
            }
            Kind::TypedArray(_) => {
                let length = self.typed_array_length(object).unwrap_or(0);
                keys.extend((0..length as u32).map(PropertyKey::Index));
            }
            Kind::String(string) => {
                keys.extend((0..self.heap.string_len(*string) as u32).map(PropertyKey::Index));
                names.push(PropertyKey::Atom(self.names.length));
            }
            Kind::Array { .. } => names.push(PropertyKey::Atom(self.names.length)),
            Kind::Host(host) if let Some(class) = &host.class => {
                let class = Rc::clone(class);
                if let Some(target) = class.stands_for(self, object) {
                    return self.own_keys(target);
                }
                keys = class.keys(self, object)?;
            }
            _ => {}
        }
        let data = &self.heap[object];
        keys.extend(data.elements.indices().into_iter().map(PropertyKey::Index));
        keys.append(&mut names);
        let mut symbols = Vec::new();
        for (atom, ..) in self.heap.shapes[data.shape].keys() {
            match self.heap[atom].kind {
                AtomKind::String => keys.push(PropertyKey::Atom(atom)),
                AtomKind::Symbol { .. } => symbols.push(PropertyKey::Atom(atom)),
                AtomKind::Private => {}
            }
        }
        keys.append(&mut symbols);
        Ok(keys)
    }

    // Prototype and extensibility.

    pub(crate) fn get_prototype_of(&mut self, object: ObjectId) -> JsResult<Option<ObjectId>> {
        if let Kind::Proxy(_) = self.heap[object].kind {
            return self.proxy_get_prototype_of(object);
        }
        if let Some(target) = self.stand_in(object) {
            return self.get_prototype_of(target);
        }
        Ok(self.heap.prototype(object))
    }

    pub fn set_prototype_of(&mut self, object: ObjectId, prototype: Option<ObjectId>) -> JsResult<bool> {
        if let Kind::Proxy(_) = self.heap[object].kind {
            return self.proxy_set_prototype_of(object, prototype);
        }
        if let Some(target) = self.stand_in(object) {
            return Ok(self.get_prototype_of(target)? == prototype);
        }
        if self.heap.prototype(object) == prototype {
            return Ok(true);
        }
        let is_immutable = matches!(self.heap[object].kind, Kind::Namespace(_))
            || self.heap[object].is_settled
            || self.is_fixed(object)
            || self.realms.iter().any(|r| r.intrinsics.object_prototype == object);
        if !self.heap[object].extensible || is_immutable {
            return Ok(false);
        }
        let mut next = prototype;
        while let Some(ancestor) = next {
            if ancestor == object {
                return Ok(false);
            }
            if let Kind::Proxy(_) = self.heap[ancestor].kind {
                break;
            }
            self.tick()?;
            next = self.heap.prototype(ancestor);
        }
        self.heap.set_prototype(object, prototype);
        Ok(true)
    }

    pub(crate) fn is_extensible(&mut self, object: ObjectId) -> JsResult<bool> {
        match self.heap[object].kind {
            Kind::Proxy(_) => self.proxy_is_extensible(object),
            Kind::Namespace(_) => Ok(false),
            _ => Ok(self.heap[object].extensible),
        }
    }

    pub fn prevent_extensions(&mut self, object: ObjectId) -> JsResult<bool> {
        // What a window's proxy stands for may change.
        if self.stand_in(object).is_some()
            || self.is_fixed(object)
            || self.realms.iter().any(|realm| realm.stays_extensible && realm.global == object)
        {
            return Ok(false);
        }
        match self.heap[object].kind {
            Kind::Proxy(_) => return self.proxy_prevent_extensions(object),
            // Its length may change by itself.
            Kind::TypedArray(_) if !self.typed_array_is_fixed(object) => return Ok(false),
            _ => {}
        }
        self.heap[object].extensible = false;
        Ok(true)
    }

    // Operations built on the internal methods.

    pub(crate) fn is_callable(&self, value: Value) -> bool {
        matches!(value, Value::Object(id) if self.heap[id].is_callable())
    }

    pub fn is_constructor(&self, value: Value) -> bool {
        let Value::Object(id) = value else { return false };
        match &self.heap[id].kind {
            Kind::Closure { code, .. } | Kind::Method { code, .. } => code.is_constructor(),
            Kind::Native(n) => n.is_constructor,
            Kind::Bound(b) => self.is_constructor(b.target.into()),
            Kind::Proxy(p) => p.constructor,
            _ => false,
        }
    }

    /// `GetMethod`: undefined if the property is undefined or null.
    pub(crate) fn get_method(&mut self, value: Value, key: impl Into<PropertyKey>) -> JsResult {
        let key = key.into();
        let method = match key {
            PropertyKey::Atom(name) => self.get_known(value, name)?,
            key => self.get_value(value, key)?,
        };
        if method.is_nullish() {
            return Ok(Value::Undefined);
        }
        if !self.is_callable(method) {
            let name = self.heap.key_text(key);
            return self.throw_type(&format!("{name} is not a function"));
        }
        Ok(method)
    }

    /// Calls the method `key` of `value`.
    pub(crate) fn invoke(
        &mut self,
        value: Value,
        key: impl Into<PropertyKey>,
        arguments: &[Value],
    ) -> JsResult {
        let function = self.get_value(value, key)?;
        self.call(function, value, arguments)
    }

    /// `CreateDataProperty`
    pub(crate) fn create_property(
        &mut self,
        object: ObjectId,
        key: impl Into<PropertyKey>,
        value: Value,
    ) -> JsResult<bool> {
        self.define_own_property(object, key.into(), Descriptor::data(value, Flags::ALL))
    }

    /// `CreateDataPropertyOrThrow`
    pub fn create_property_or_throw(
        &mut self,
        object: ObjectId,
        key: impl Into<PropertyKey>,
        value: Value,
    ) -> JsResult<()> {
        self.define_or_throw(object, key.into(), Descriptor::data(value, Flags::ALL))
    }

    pub(crate) fn define_or_throw(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        descriptor: Descriptor,
    ) -> JsResult<()> {
        if !self.define_own_property(object, key, descriptor)? {
            let name = self.heap.key_text(key);
            return self.throw_type(&format!("Cannot define property {name}"));
        }
        Ok(())
    }

    pub(crate) fn delete_or_throw(&mut self, object: ObjectId, key: impl Into<PropertyKey>) -> JsResult<()> {
        let key = key.into();
        if !self.delete(object, key)? {
            let name = self.heap.key_text(key);
            return self.throw_type(&format!("Cannot delete property '{name}'"));
        }
        Ok(())
    }

    /// `ToPropertyDescriptor`
    pub(crate) fn to_descriptor(&mut self, value: Value) -> JsResult<Descriptor> {
        let Value::Object(object) = value else {
            return self.throw_type("Property description must be an object");
        };
        let names = self.names;
        let field = |vm: &mut Self, name| -> JsResult<Option<Value>> {
            Ok(if vm.has_property(object, name)? { Some(vm.get(object, name)?) } else { None })
        };
        let enumerable = field(self, names.enumerable)?;
        let configurable = field(self, names.configurable)?;
        let value = field(self, names.value)?;
        let writable = field(self, names.writable)?;
        let get = field(self, names.get)?;
        if get.is_some_and(|g| !g.is_undefined() && !self.is_callable(g)) {
            return self.throw_type("Getter must be a function");
        }
        let set = field(self, names.set)?;
        if set.is_some_and(|s| !s.is_undefined() && !self.is_callable(s)) {
            return self.throw_type("Setter must be a function");
        }
        let descriptor = Descriptor {
            value,
            get,
            set,
            writable: writable.map(|v| self.to_boolean(v)),
            enumerable: enumerable.map(|v| self.to_boolean(v)),
            configurable: configurable.map(|v| self.to_boolean(v)),
        };
        if descriptor.is_accessor() && descriptor.is_data() {
            return self.throw_type("Property descriptor cannot have both accessors and a value");
        }
        Ok(descriptor)
    }

    /// `FromPropertyDescriptor`
    pub(crate) fn from_descriptor(&mut self, descriptor: Descriptor) -> Value {
        let object = self.new_object();
        let names = self.names;
        let fields = [
            (names.value, descriptor.value),
            (names.writable, descriptor.writable.map(Value::Bool)),
            (names.get, descriptor.get),
            (names.set, descriptor.set),
            (names.enumerable, descriptor.enumerable.map(Value::Bool)),
            (names.configurable, descriptor.configurable.map(Value::Bool)),
        ];
        for (name, value) in fields {
            if let Some(value) = value {
                self.heap.put(object, name, value, Flags::ALL);
            }
        }
        object.into()
    }

    /// `LengthOfArrayLike`
    pub(crate) fn length_of(&mut self, object: ObjectId) -> JsResult<f64> {
        if let Kind::Array { length, .. } = self.heap[object].kind {
            return Ok(f64::from(length));
        }
        let length = self.get(object, self.names.length)?;
        self.to_length(length)
    }

    /// The key for a position that may be beyond the array index range.
    #[inline]
    pub(crate) fn position_key(&mut self, position: f64) -> PropertyKey {
        if position < f64::from(u32::MAX) {
            return PropertyKey::Index(position as u32);
        }
        let text = crate::numeric::number_to_string(position);
        PropertyKey::Atom(self.heap.intern(&JsString::from(text.as_str())))
    }

    /// `CreateListFromArrayLike`
    pub(crate) fn list_from_array_like(&mut self, value: Value) -> JsResult<Vec<Value>> {
        let Value::Object(object) = value else {
            return self.throw_type("CreateListFromArrayLike called on non-object");
        };
        let length = self.length_of(object)?;
        if length > super::call::MAX_ARGUMENTS as f64 {
            return self.throw_range("Too many arguments");
        }
        let mut list = Vec::with_capacity(length as usize);
        for index in 0..length as u32 {
            self.tick()?;
            list.push(self.get(object, index)?);
        }
        Ok(list)
    }

    /// `IsArray`
    pub(crate) fn is_array(&mut self, value: Value) -> JsResult<bool> {
        let Value::Object(mut object) = value else { return Ok(false) };
        loop {
            match &self.heap[object].kind {
                Kind::Array { .. } => return Ok(true),
                Kind::Proxy(proxy) => match proxy.parts {
                    Some((target, _)) => object = target,
                    None => {
                        return self.throw_type("Cannot perform 'IsArray' on a proxy that has been revoked");
                    }
                },
                _ => return Ok(false),
            }
        }
    }

    /// `SpeciesConstructor`. `None` stands for the default constructor.
    pub(crate) fn species(&mut self, object: ObjectId, default: ObjectId) -> JsResult {
        let constructor = self.get(object, self.names.constructor)?;
        if constructor.is_undefined() {
            return Ok(default.into());
        }
        let Value::Object(constructor) = constructor else {
            return self.throw_type("The .constructor property is not an object");
        };
        let species = self.get(constructor, self.names.sym_species)?;
        if species.is_nullish() {
            return Ok(default.into());
        }
        if !self.is_constructor(species) {
            return self.throw_type("object.constructor[Symbol.species] is not a constructor");
        }
        Ok(species)
    }

    /// `GetFunctionRealm`
    pub(crate) fn function_realm(&mut self, mut function: ObjectId) -> JsResult<u32> {
        loop {
            match &self.heap[function].kind {
                Kind::Closure { realm, .. } | Kind::Method { realm, .. } => return Ok(*realm),
                Kind::Native(n) => return Ok(n.realm),
                Kind::Bound(b) => function = b.target,
                Kind::Proxy(p) => match p.parts {
                    Some((target, _)) => function = target,
                    None => {
                        return self.throw_type("Cannot perform 'get' on a proxy that has been revoked");
                    }
                },
                _ => return Ok(self.realm),
            }
        }
    }

    /// `GetPrototypeFromConstructor`
    pub(crate) fn prototype_for(
        &mut self,
        new_target: Value,
        default: fn(&Intrinsics) -> ObjectId,
    ) -> JsResult<ObjectId> {
        let Value::Object(constructor) = new_target else { return Ok(default(self.intrinsics())) };
        if let Value::Object(prototype) = self.get_known(new_target, self.names.prototype)? {
            return Ok(prototype);
        }
        let realm = self.function_realm(constructor)?;
        Ok(default(&self.realms[realm as usize].intrinsics))
    }

    /// `OrdinaryCreateFromConstructor`
    pub(crate) fn create_from(
        &mut self,
        new_target: Value,
        default: fn(&Intrinsics) -> ObjectId,
        kind: Kind,
    ) -> JsResult<ObjectId> {
        let prototype = self.prototype_for(new_target, default)?;
        Ok(self.heap.new_object(Some(prototype), kind))
    }

    /// The names of an object's own properties with their slots, if all are
    /// enumerable values under strings, so that reading them runs no script.
    pub(crate) fn plain_names(&self, object: ObjectId) -> Option<Vec<(crate::heap::Atom, usize)>> {
        let data = &self.heap[object];
        if !matches!(data.kind, Kind::Ordinary) || !data.elements.is_empty() {
            return None;
        }
        let entries = &self.heap.shapes[data.shape].entries;
        let mut names = Vec::with_capacity(entries.len());
        for (slot, (name, flags)) in entries.iter().enumerate() {
            // It was deleted.
            let Some(name) = *name else { continue };
            match self.heap[name].kind {
                AtomKind::Private => {}
                AtomKind::String
                    if flags.enumerable() && !flags.is_accessor() && !data.slots[slot].is_empty() =>
                {
                    names.push((name, slot));
                }
                _ => return None,
            }
        }
        Some(names)
    }

    /// `CopyDataProperties`
    pub(crate) fn copy_properties(
        &mut self,
        target: ObjectId,
        source: Value,
        excluded: &[PropertyKey],
    ) -> JsResult<()> {
        if source.is_nullish() {
            return Ok(());
        }
        let source = self.to_object(source)?;
        if excluded.is_empty() && self.heap.copy_layout(target, source) {
            return Ok(());
        }
        if let Some(names) = self.plain_names(source) {
            for (name, slot) in names {
                self.tick()?;
                if !excluded.contains(&PropertyKey::Atom(name)) {
                    let value = self.heap[source].slots[slot].get();
                    self.create_property_or_throw(target, name, value)?;
                }
            }
            return Ok(());
        }
        for key in self.own_keys(source)? {
            if excluded.contains(&key) {
                continue;
            }
            self.tick()?;
            if let Some(property) = self.get_own_property(source, key)?
                && property.flags.enumerable()
            {
                let value = match property.slot {
                    Slot::Data(value) if !matches!(self.heap[source].kind, Kind::Proxy(_)) => value,
                    _ => self.get(source, key)?,
                };
                self.create_property_or_throw(target, key, value)?;
            }
        }
        Ok(())
    }

    /// `SetIntegrityLevel`
    pub(crate) fn set_integrity(&mut self, object: ObjectId, frozen: bool) -> JsResult<bool> {
        if !self.prevent_extensions(object)? {
            return Ok(false);
        }
        // A dense array of plain elements can change all at once.
        if !self.heap[object].is_exotic()
            && !matches!(self.heap[object].kind, Kind::Arguments(Some(_)))
            && let Elements::Dense(_, flags) = &mut self.heap[object].elements
        {
            *flags = flags.with(Flags::CONFIGURABLE, false);
            if frozen {
                *flags = flags.with(Flags::WRITABLE, false);
            }
        }
        for key in self.own_keys(object)? {
            let mut descriptor = Descriptor { configurable: Some(false), ..Descriptor::default() };
            if frozen {
                let Some(current) = self.get_own_property(object, key)? else { continue };
                if let Slot::Data(_) = current.slot {
                    descriptor.writable = Some(false);
                }
                if !current.flags.configurable() && !current.flags.writable() {
                    continue;
                }
            }
            self.define_or_throw(object, key, descriptor)?;
        }
        Ok(true)
    }

    /// `TestIntegrityLevel`
    pub(crate) fn test_integrity(&mut self, object: ObjectId, frozen: bool) -> JsResult<bool> {
        if self.is_extensible(object)? {
            return Ok(false);
        }
        for key in self.own_keys(object)? {
            if let Some(property) = self.get_own_property(object, key)? {
                let writable = matches!(property.slot, Slot::Data(_)) && property.flags.writable();
                if property.flags.configurable() || (frozen && writable) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    // Module namespaces.

    fn namespace_property(&mut self, object: ObjectId, key: PropertyKey) -> JsResult<Option<Property>> {
        let PropertyKey::Atom(atom) = self.namespace_key(key) else { return Ok(None) };
        if self.is_name_of_export(object, atom) {
            self.evaluate_deferred(object)?;
        }
        let Kind::Namespace(namespace) = &self.heap[object].kind else { return Ok(None) };
        let Some((_, environment, slot)) = namespace.exports.iter().find(|(name, ..)| *name == atom) else {
            return Ok(self.ordinary_own_property(object, key));
        };
        let value = self.heap.environments[*environment].slots[*slot as usize].get();
        let value = self.dereference(value);
        if value.is_empty() {
            let name = self.heap.key_text(key);
            return self.throw_reference(&format!("Cannot access '{name}' before initialization"));
        }
        Ok(Some(Property::data(value, Flags::ENUMERABLE.with(Flags::WRITABLE, true))))
    }

    /// Runs the module of a namespace that waited for being used.
    fn evaluate_deferred(&mut self, object: ObjectId) -> JsResult<()> {
        match &self.heap[object].kind {
            Kind::Namespace(namespace) if namespace.is_deferred => {
                let module = ModuleId(namespace.module);
                self.evaluate_now(module)
            }
            _ => Ok(()),
        }
    }

    /// The opposite of `IsSymbolLikeNamespaceKey`. Promises look for `then`, which must not evaluate.
    fn is_name_of_export(&self, object: ObjectId, name: crate::heap::Atom) -> bool {
        let is_deferred = matches!(&self.heap[object].kind, Kind::Namespace(n) if n.is_deferred);
        self.heap[name].kind == AtomKind::String && !(is_deferred && name == self.names.then)
    }

    /// Exports are named by strings even if they look like indices.
    fn namespace_key(&mut self, key: PropertyKey) -> PropertyKey {
        match key {
            PropertyKey::Index(index) => {
                PropertyKey::Atom(self.heap.intern(&JsString::from(index.to_string().as_str())))
            }
            key => key,
        }
    }

    fn namespace_has(&mut self, object: ObjectId, key: PropertyKey) -> JsResult<bool> {
        let key = self.namespace_key(key);
        if let PropertyKey::Atom(atom) = key
            && self.is_name_of_export(object, atom)
        {
            self.evaluate_deferred(object)?;
        }
        let Kind::Namespace(namespace) = &self.heap[object].kind else { return Ok(false) };
        if let PropertyKey::Atom(atom) = key
            && namespace.exports.iter().any(|(name, ..)| *name == atom)
        {
            return Ok(true);
        }
        Ok(self.ordinary_own_property(object, key).is_some())
    }

    /// Follows an imported variable to its value.
    pub(crate) fn dereference(&self, value: Value) -> Value {
        if let Value::Object(id) = value
            && let Kind::Reference { environment, slot } = self.heap[id].kind
        {
            return self.heap.environments[environment].slots[slot as usize].get();
        }
        value
    }
}
