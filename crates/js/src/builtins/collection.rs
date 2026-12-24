use super::*;
use crate::heap::{IterationKind, MapData, MapIterator, MapKey};
use crate::vm::{Error, IteratorRecord};

pub(super) fn set_up(vm: &mut Vm) {
    set_up_map(vm);
    set_up_set(vm);
}

impl Vm {
    /// How a `Map` identifies a value.
    pub(super) fn map_key(&mut self, value: Value) -> MapKey {
        match value {
            Value::Undefined | Value::Empty => MapKey::Undefined,
            Value::Null => MapKey::Null,
            Value::Bool(b) => MapKey::Bool(b),
            Value::Number(n) if n.is_nan() => MapKey::Number(f64::NAN.to_bits()),
            // Adding zero turns -0 into 0.
            Value::Number(n) => MapKey::Number((n + 0.0).to_bits()),
            Value::String(s) => MapKey::String(self.heap.string(s)),
            Value::Symbol(s) => MapKey::Symbol(s),
            Value::BigInt(b) => MapKey::BigInt(self.heap[b].clone()),
            Value::Object(o) => MapKey::Object(o),
        }
    }

    fn collection(&mut self, this: Value, is_set: bool, method: &str) -> JsResult<&mut MapData> {
        let found = match this {
            Value::Object(id) => match self.heap[id].kind {
                Kind::Map(_) => !is_set,
                Kind::Set(_) => is_set,
                _ => false,
            },
            _ => false,
        };
        if !found {
            let name = if is_set { "Set" } else { "Map" };
            return self.wrong_receiver(&format!("{name}.prototype.{method}"), this);
        }
        match this.as_object().map(|id| &mut self.heap[id].kind) {
            Some(Kind::Map(data) | Kind::Set(data)) => Ok(data),
            _ => Err(Error::Terminated),
        }
    }

    fn collection_set(&mut self, this: Value, key: Value, value: Value, is_set: bool) -> JsResult<()> {
        let key = if key == Value::Number(0.0) { Value::Number(0.0) } else { key };
        let value = if is_set { key } else { value };
        let map_key = self.map_key(key);
        let method = if is_set { "add" } else { "set" };
        self.collection(this, is_set, method)?.set(map_key, key, value);
        self.heap.allocated += 64;
        Ok(())
    }

    fn collection_delete(&mut self, this: Value, key: Value, is_set: bool) -> JsResult<bool> {
        let key = self.map_key(key);
        let data = self.collection(this, is_set, "delete")?;
        let deleted = data.delete(&key);
        if data.should_compact() {
            let gaps = data.compact();
            let iterators = std::mem::take(&mut data.iterators);
            for iterator in &iterators {
                if let Kind::MapIterator(state) = &mut self.heap[*iterator].kind {
                    let before = gaps.get(state.position as usize).or(gaps.last()).copied().unwrap_or(0);
                    state.position -= before;
                }
            }
            self.collection(this, is_set, "delete")?.iterators = iterators;
        }
        Ok(deleted)
    }

    fn collection_clear(&mut self, this: Value, is_set: bool) -> JsResult<()> {
        let data = self.collection(this, is_set, "clear")?;
        data.clear();
        for iterator in data.iterators.clone() {
            if let Kind::MapIterator(state) = &mut self.heap[iterator].kind {
                state.position = 0;
            }
        }
        Ok(())
    }

    /// The next entry at or after `position`, with the position after it.
    fn next_entry(&self, object: ObjectId, position: usize) -> Option<((Value, Value), usize)> {
        let (Kind::Map(data) | Kind::Set(data)) = &self.heap[object].kind else { return None };
        let rest = data.entries.get(position..)?;
        let offset = rest.iter().position(Option::is_some)?;
        Some((rest[offset]?, position + offset + 1))
    }

    /// Starts an iteration that keeps its place when entries are removed.
    fn new_map_iterator(&mut self, map: ObjectId, kind: IterationKind, is_set: bool) -> ObjectId {
        let intrinsics = self.intrinsics();
        let prototype =
            if is_set { intrinsics.set_iterator_prototype } else { intrinsics.map_iterator_prototype };
        let state = MapIterator { map: Some(map), position: 0, kind, is_set };
        let iterator = self.heap.new_object(Some(prototype), Kind::MapIterator(state));
        if let Kind::Map(data) | Kind::Set(data) = &mut self.heap[map].kind {
            data.iterators.push(iterator);
        }
        iterator
    }

    fn step_map_iterator(&mut self, iterator: ObjectId) -> Option<(Value, Value)> {
        let Kind::MapIterator(state) = self.heap[iterator].kind else { return None };
        let map = state.map?;
        let next = self.next_entry(map, state.position as usize);
        if let Kind::MapIterator(state) = &mut self.heap[iterator].kind {
            match next {
                Some((_, position)) => state.position = position as u32,
                None => state.map = None,
            }
        }
        if next.is_none()
            && let Kind::Map(data) | Kind::Set(data) = &mut self.heap[map].kind
        {
            data.iterators.retain(|i| *i != iterator);
        }
        next.map(|(entry, _)| entry)
    }
}

fn map_iterator_next(vm: &mut Vm, call: &Call, want_set: bool) -> JsResult {
    let state = match call.this() {
        Value::Object(id) => match vm.heap[id].kind {
            Kind::MapIterator(state) if state.is_set == want_set => Some((id, state)),
            _ => None,
        },
        _ => None,
    };
    let Some((id, state)) = state else { return vm.wrong_receiver("next", call.this()) };
    let Some((key, value)) = vm.step_map_iterator(id) else {
        return Ok(vm.iterator_object(Value::Undefined, true));
    };
    let item = match state.kind {
        IterationKind::Keys => key,
        IterationKind::Values => value,
        IterationKind::Entries => vm.new_array(vec![key, value]).into(),
    };
    Ok(vm.iterator_object(item, false))
}

fn iterator(vm: &mut Vm, call: &Call, kind: IterationKind, is_set: bool) -> JsResult {
    vm.collection(call.this(), is_set, "values")?;
    let map = vm.to_object(call.this())?;
    Ok(vm.new_map_iterator(map, kind, is_set).into())
}

fn for_each(vm: &mut Vm, call: &Call, is_set: bool) -> JsResult {
    vm.collection(call.this(), is_set, "forEach")?;
    let (function, this) = (call.arg(vm, 0), call.arg(vm, 1));
    vm.require_callable(function)?;
    let map = vm.to_object(call.this())?;
    let iterator = vm.new_map_iterator(map, IterationKind::Entries, is_set);
    while let Some((key, value)) = vm.step_map_iterator(iterator) {
        vm.tick()?;
        vm.call(function, this, &[value, key, call.this()])?;
    }
    Ok(Value::Undefined)
}

/// Fills a new collection from the constructor's argument, through its public
/// `set` or `add` method.
pub(super) fn fill(vm: &mut Vm, collection: ObjectId, items: Value, is_set: bool) -> JsResult {
    if items.is_nullish() {
        return Ok(collection.into());
    }
    let name = if is_set { vm.names.add } else { vm.names.set };
    let adder = vm.get(collection, name)?;
    vm.require_callable(adder)?;
    let intrinsics = vm.intrinsics();
    let builtin = if is_set { intrinsics.set_add } else { intrinsics.map_set };
    let is_builtin = adder == Value::Object(builtin);
    let record = vm.get_iterator(items)?;
    vm.iterate(record, |vm, item| {
        if is_set {
            if is_builtin {
                return vm.collection_set(collection.into(), item, item, true);
            }
            vm.call(adder, collection.into(), &[item])?;
        } else {
            let (key, value) = vm.entry_parts(item)?;
            if is_builtin {
                return vm.collection_set(collection.into(), key, value, false);
            }
            vm.call(adder, collection.into(), &[key, value])?;
        }
        Ok(())
    })?;
    Ok(collection.into())
}

fn set_up_map(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let map = vm.constructor(
        "Map",
        0,
        |vm, call| {
            vm.require_new(call, "Map")?;
            let map = vm.create_from(call.new_target(), |i| i.map_prototype, Kind::Map(Box::default()))?;
            fill(vm, map, call.arg(vm, 0), false)
        },
        prototype,
    );
    vm.species_getter(map);
    vm.methods(
        map,
        &[("groupBy", 2, |vm, call| {
            let groups = vm.group(call.arg(vm, 0), call.arg(vm, 1), false)?;
            let prototype = vm.intrinsics().map_prototype;
            let map = vm.heap.new_object(Some(prototype), Kind::Map(Box::default()));
            for (key, values) in groups {
                let values = vm.new_array(values);
                vm.collection_set(map.into(), key, values.into(), false)?;
            }
            Ok(map.into())
        })],
    );
    vm.methods(
        prototype,
        &[
            ("clear", 0, |vm, call| {
                vm.collection_clear(call.this(), false)?;
                Ok(Value::Undefined)
            }),
            ("delete", 1, |vm, call| Ok(vm.collection_delete(call.this(), call.arg(vm, 0), false)?.into())),
            ("forEach", 1, |vm, call| for_each(vm, call, false)),
            ("get", 1, |vm, call| {
                let key = vm.map_key(call.arg(vm, 0));
                Ok(vm.collection(call.this(), false, "get")?.get(&key).unwrap_or_default())
            }),
            ("getOrInsert", 2, |vm, call| {
                let key = vm.map_key(call.arg(vm, 0));
                if let Some(value) = vm.collection(call.this(), false, "getOrInsert")?.get(&key) {
                    return Ok(value);
                }
                let value = call.arg(vm, 1);
                vm.collection_set(call.this(), call.arg(vm, 0), value, false)?;
                Ok(value)
            }),
            ("getOrInsertComputed", 2, |vm, call| {
                let key = vm.map_key(call.arg(vm, 0));
                vm.collection(call.this(), false, "getOrInsertComputed")?;
                vm.require_callable(call.arg(vm, 1))?;
                if let Some(value) = vm.collection(call.this(), false, "getOrInsertComputed")?.get(&key) {
                    return Ok(value);
                }
                let name = call.arg(vm, 0);
                let name = if name == Value::Number(0.0) { Value::Number(0.0) } else { name };
                let value = vm.call(call.arg(vm, 1), Value::Undefined, &[name])?;
                vm.collection_set(call.this(), name, value, false)?;
                Ok(value)
            }),
            ("has", 1, |vm, call| {
                let key = vm.map_key(call.arg(vm, 0));
                Ok(vm.collection(call.this(), false, "has")?.contains(&key).into())
            }),
            ("keys", 0, |vm, call| iterator(vm, call, IterationKind::Keys, false)),
            ("values", 0, |vm, call| iterator(vm, call, IterationKind::Values, false)),
        ],
    );
    let set = vm.method(prototype, "set", 2, |vm, call| {
        vm.collection_set(call.this(), call.arg(vm, 0), call.arg(vm, 1), false)?;
        Ok(call.this())
    });
    vm.getter(prototype, "size", |vm, call| {
        Ok(Value::from(vm.collection(call.this(), false, "size")?.len()))
    });
    let entries =
        vm.method(prototype, "entries", 0, |vm, call| iterator(vm, call, IterationKind::Entries, false));
    vm.heap.put(prototype, vm.names.sym_iterator, entries.into(), Flags::HIDDEN);
    vm.tag(prototype, "Map");

    let parent = vm.intrinsics().iterator_prototype;
    let iterator_prototype = vm.heap.new_object(Some(parent), Kind::Ordinary);
    vm.method(iterator_prototype, "next", 0, |vm, call| map_iterator_next(vm, call, false));
    vm.tag(iterator_prototype, "Map Iterator");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.map = map;
    intrinsics.map_prototype = prototype;
    intrinsics.map_set = set;
    intrinsics.map_iterator_prototype = iterator_prototype;
}

fn set_up_set(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let set = vm.constructor(
        "Set",
        0,
        |vm, call| {
            vm.require_new(call, "Set")?;
            let set = vm.create_from(call.new_target(), |i| i.set_prototype, Kind::Set(Box::default()))?;
            fill(vm, set, call.arg(vm, 0), true)
        },
        prototype,
    );
    vm.species_getter(set);
    vm.methods(
        prototype,
        &[
            ("clear", 0, |vm, call| {
                vm.collection_clear(call.this(), true)?;
                Ok(Value::Undefined)
            }),
            ("delete", 1, |vm, call| Ok(vm.collection_delete(call.this(), call.arg(vm, 0), true)?.into())),
            ("difference", 1, difference),
            ("entries", 0, |vm, call| iterator(vm, call, IterationKind::Entries, true)),
            ("forEach", 1, |vm, call| for_each(vm, call, true)),
            ("has", 1, |vm, call| {
                let key = vm.map_key(call.arg(vm, 0));
                Ok(vm.collection(call.this(), true, "has")?.contains(&key).into())
            }),
            ("intersection", 1, intersection),
            ("isDisjointFrom", 1, is_disjoint_from),
            ("isSubsetOf", 1, is_subset_of),
            ("isSupersetOf", 1, is_superset_of),
            ("symmetricDifference", 1, symmetric_difference),
            ("union", 1, union),
        ],
    );
    let add = vm.method(prototype, "add", 1, |vm, call| {
        let value = call.arg(vm, 0);
        vm.collection_set(call.this(), value, value, true)?;
        Ok(call.this())
    });
    vm.getter(prototype, "size", |vm, call| Ok(Value::from(vm.collection(call.this(), true, "size")?.len())));
    let values =
        vm.method(prototype, "values", 0, |vm, call| iterator(vm, call, IterationKind::Values, true));
    let (keys, symbol) = (vm.names.keys, vm.names.sym_iterator);
    vm.heap.put(prototype, keys, values.into(), Flags::HIDDEN);
    vm.heap.put(prototype, symbol, values.into(), Flags::HIDDEN);
    vm.tag(prototype, "Set");

    let parent = vm.intrinsics().iterator_prototype;
    let iterator_prototype = vm.heap.new_object(Some(parent), Kind::Ordinary);
    vm.method(iterator_prototype, "next", 0, |vm, call| map_iterator_next(vm, call, true));
    vm.tag(iterator_prototype, "Set Iterator");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.set = set;
    intrinsics.set_prototype = prototype;
    intrinsics.set_add = add;
    intrinsics.set_iterator_prototype = iterator_prototype;
}

// Operations on two sets.

/// `Set Record`: anything that looks enough like a set.
struct SetRecord {
    object: Value,
    size: f64,
    has: Value,
    keys: Value,
}

impl SetRecord {
    fn has(&self, vm: &mut Vm, value: Value) -> JsResult<bool> {
        let result = vm.call(self.has, self.object, &[value])?;
        Ok(vm.to_boolean(result))
    }

    fn keys(&self, vm: &mut Vm) -> JsResult<IteratorRecord> {
        let iterator = vm.call(self.keys, self.object, &[])?;
        let Value::Object(object) = iterator else {
            return vm.throw_type("The keys method must return an iterator");
        };
        let next = vm.get(object, vm.names.next)?;
        Ok(IteratorRecord { iterator, next })
    }
}

/// Checks the receiver and the argument of a set operation. Returns the
/// receiver's size too.
fn operands(vm: &mut Vm, call: &Call, method: &str) -> JsResult<(ObjectId, usize, SetRecord)> {
    let size = vm.collection(call.this(), true, method)?.len();
    let this = vm.to_object(call.this())?;
    let value = call.arg(vm, 0);
    let Value::Object(object) = value else { return vm.throw_type("The argument is not a set") };
    let other_size = vm.get(object, vm.names.size)?;
    let other_size = vm.to_number(other_size)?;
    if other_size.is_nan() {
        return vm.throw_type("The 'size' property must be a number");
    }
    let other_size = other_size.trunc();
    if other_size < 0.0 {
        return vm.throw_range("The 'size' property must not be negative");
    }
    let has = vm.get(object, vm.names.has)?;
    vm.require_callable(has)?;
    let keys = vm.get(object, vm.names.keys)?;
    vm.require_callable(keys)?;
    Ok((this, size, SetRecord { object: value, size: other_size, has, keys }))
}

fn copy_of(vm: &mut Vm, set: ObjectId) -> ObjectId {
    let mut data = MapData::default();
    let mut position = 0;
    while let Some(((value, _), next)) = vm.next_entry(set, position) {
        let key = vm.map_key(value);
        data.set(key, value, value);
        position = next;
    }
    new_set(vm, data)
}

fn new_set(vm: &mut Vm, data: MapData) -> ObjectId {
    let prototype = vm.intrinsics().set_prototype;
    vm.heap.allocated += data.entries.len() * 64;
    vm.heap.new_object(Some(prototype), Kind::Set(Box::new(data)))
}

/// Visits the values of a set while callbacks may change it.
fn each(
    vm: &mut Vm,
    set: ObjectId,
    mut body: impl FnMut(&mut Vm, Value) -> JsResult<bool>,
) -> JsResult<bool> {
    let iterator = vm.new_map_iterator(set, IterationKind::Values, true);
    while let Some((value, _)) = vm.step_map_iterator(iterator) {
        vm.tick()?;
        if !body(vm, value)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn union(vm: &mut Vm, call: &Call) -> JsResult {
    let (this, _, other) = operands(vm, call, "union")?;
    let keys = other.keys(vm)?;
    let result = copy_of(vm, this);
    while let Some(value) = vm.iterator_step(keys)? {
        vm.tick()?;
        vm.collection_set(result.into(), value, value, true)?;
    }
    Ok(result.into())
}

fn intersection(vm: &mut Vm, call: &Call) -> JsResult {
    let (this, size, other) = operands(vm, call, "intersection")?;
    let result = new_set(vm, MapData::default());
    if size as f64 <= other.size {
        each(vm, this, |vm, value| {
            if other.has(vm, value)? {
                vm.collection_set(result.into(), value, value, true)?;
            }
            Ok(true)
        })?;
    } else {
        let keys = other.keys(vm)?;
        while let Some(value) = vm.iterator_step(keys)? {
            vm.tick()?;
            let key = vm.map_key(value);
            if vm.collection(call.this(), true, "has")?.contains(&key) {
                vm.collection_set(result.into(), value, value, true)?;
            }
        }
    }
    Ok(result.into())
}

fn difference(vm: &mut Vm, call: &Call) -> JsResult {
    let (this, size, other) = operands(vm, call, "difference")?;
    if size as f64 <= other.size {
        let result = copy_of(vm, this);
        each(vm, result, |vm, value| {
            if other.has(vm, value)? {
                vm.collection_delete(result.into(), value, true)?;
            }
            Ok(true)
        })?;
        return Ok(result.into());
    }
    let keys = other.keys(vm)?;
    let result = copy_of(vm, this);
    while let Some(value) = vm.iterator_step(keys)? {
        vm.tick()?;
        vm.collection_delete(result.into(), value, true)?;
    }
    Ok(result.into())
}

fn symmetric_difference(vm: &mut Vm, call: &Call) -> JsResult {
    let (this, _, other) = operands(vm, call, "symmetricDifference")?;
    let keys = other.keys(vm)?;
    let result = copy_of(vm, this);
    while let Some(value) = vm.iterator_step(keys)? {
        vm.tick()?;
        let key = vm.map_key(value);
        if vm.collection(call.this(), true, "has")?.contains(&key) {
            vm.collection_delete(result.into(), value, true)?;
        } else {
            vm.collection_set(result.into(), value, value, true)?;
        }
    }
    Ok(result.into())
}

fn is_subset_of(vm: &mut Vm, call: &Call) -> JsResult {
    let (this, size, other) = operands(vm, call, "isSubsetOf")?;
    if size as f64 > other.size {
        return Ok(Value::FALSE);
    }
    Ok(each(vm, this, |vm, value| other.has(vm, value))?.into())
}

/// Whether the receiver's answer for every key of `other` is `expected`.
fn all_keys(vm: &mut Vm, call: &Call, other: &SetRecord, expected: bool) -> JsResult {
    let keys = other.keys(vm)?;
    while let Some(value) = vm.iterator_step(keys)? {
        vm.tick()?;
        let key = vm.map_key(value);
        if vm.collection(call.this(), true, "has")?.contains(&key) != expected {
            vm.iterator_close(keys.iterator)?;
            return Ok(Value::FALSE);
        }
    }
    Ok(Value::TRUE)
}

fn is_superset_of(vm: &mut Vm, call: &Call) -> JsResult {
    let (_, size, other) = operands(vm, call, "isSupersetOf")?;
    if (size as f64) < other.size {
        return Ok(Value::FALSE);
    }
    all_keys(vm, call, &other, true)
}

fn is_disjoint_from(vm: &mut Vm, call: &Call) -> JsResult {
    let (this, size, other) = operands(vm, call, "isDisjointFrom")?;
    if size as f64 <= other.size {
        return Ok(each(vm, this, |vm, value| Ok(!other.has(vm, value)?))?.into());
    }
    all_keys(vm, call, &other, false)
}
