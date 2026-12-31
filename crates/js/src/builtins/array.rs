use std::cmp::Ordering;

use super::*;
use crate::heap::{Elements, IterationKind};
use crate::string::StringBuilder;
use crate::value::{Packed, pack};

/// 2^53 - 1, the largest length of an array-like.
const MAX_LENGTH: f64 = 9_007_199_254_740_991.0;
/// `map` takes the room for this many results at once.
const MAX_RESERVED: usize = 1024;

pub(super) fn set_up(vm: &mut Vm) {
    let parent = vm.intrinsics().object_prototype;
    let prototype = vm.heap.new_object(Some(parent), Kind::Array { length: 0, length_writable: true });
    vm.intrinsics_mut().array_prototype = prototype;
    let array = vm.constructor("Array", 1, construct, prototype);
    vm.methods(
        array,
        &[
            ("from", 1, from),
            ("fromAsync", 1, super::iterator::array_from_async),
            ("isArray", 1, |vm, call| Ok(vm.is_array(call.arg(vm, 0))?.into())),
            ("of", 0, of),
        ],
    );
    vm.species_getter(array);
    if let Some((slot, _)) = vm.heap.find_property(array, vm.names.sym_species)
        && let Some(species) = vm.heap[array].slots[slot].as_object()
    {
        vm.intrinsics_mut().array_species = species;
    }
    vm.methods(
        prototype,
        &[
            ("at", 1, at),
            ("concat", 1, concat),
            ("copyWithin", 2, copy_within),
            ("entries", 0, |vm, call| iterator(vm, call, IterationKind::Entries)),
            ("every", 1, |vm, call| {
                let found = search(vm, call, false, false)?;
                Ok(found.is_none().into())
            }),
            ("fill", 1, fill),
            ("filter", 1, filter),
            ("find", 1, |vm, call| find(vm, call, false, false)),
            ("findIndex", 1, |vm, call| find(vm, call, false, true)),
            ("findLast", 1, |vm, call| find(vm, call, true, false)),
            ("findLastIndex", 1, |vm, call| find(vm, call, true, true)),
            ("flat", 0, flat),
            ("flatMap", 1, flat_map),
            ("forEach", 1, for_each),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("join", 1, join),
            ("keys", 0, |vm, call| iterator(vm, call, IterationKind::Keys)),
            ("lastIndexOf", 1, last_index_of),
            ("map", 1, map),
            ("pop", 0, pop),
            ("push", 1, push),
            ("reduce", 1, |vm, call| reduce(vm, call, false)),
            ("reduceRight", 1, |vm, call| reduce(vm, call, true)),
            ("reverse", 0, reverse),
            ("shift", 0, shift),
            ("slice", 2, slice),
            ("some", 1, |vm, call| {
                let found = search(vm, call, true, false)?;
                Ok(found.is_some().into())
            }),
            ("sort", 1, sort),
            ("splice", 2, splice),
            ("toLocaleString", 0, to_locale_string),
            ("toReversed", 0, to_reversed),
            ("toSorted", 1, to_sorted),
            ("toSpliced", 2, to_spliced),
            ("unshift", 1, unshift),
            ("with", 2, with),
        ],
    );
    let to_string = vm.method(prototype, "toString", 0, to_string);
    let values = vm.method(prototype, "values", 0, |vm, call| iterator(vm, call, IterationKind::Values));
    let symbol = vm.names.sym_iterator;
    vm.heap.put(prototype, symbol, values.into(), Flags::HIDDEN);
    let hidden = vm.heap.new_object(None, Kind::Ordinary);
    for name in [
        "at",
        "copyWithin",
        "entries",
        "fill",
        "find",
        "findIndex",
        "findLast",
        "findLastIndex",
        "flat",
        "flatMap",
        "includes",
        "keys",
        "toReversed",
        "toSorted",
        "toSpliced",
        "values",
    ] {
        vm.put_value(hidden, name, Value::TRUE);
    }
    let unscopables = vm.names.sym_unscopables;
    vm.heap.put(prototype, unscopables, hidden.into(), Flags::CONFIGURABLE);
    let intrinsics = vm.intrinsics_mut();
    intrinsics.array = array;
    intrinsics.array_values = values;
    intrinsics.array_to_string = to_string;
}

/// How elements become text, if not as usual.
type ToText<'a> = &'a dyn Fn(&mut Vm, Value) -> JsResult<JsString>;

impl Vm {
    /// `ArrayCreate`
    pub(super) fn array_with_length(
        &mut self,
        length: f64,
        prototype: Option<ObjectId>,
    ) -> JsResult<ObjectId> {
        if length > f64::from(u32::MAX) {
            return self.throw_range("Invalid array length");
        }
        let prototype = prototype.unwrap_or(self.intrinsics().array_prototype);
        Ok(self.heap.new_array(prototype, length as u32, 0))
    }

    /// The elements of a plain array without holes, which can be read and
    /// changed directly.
    fn plain_elements(&mut self, object: ObjectId) -> Option<&mut Vec<Packed>> {
        self.dense_elements(object).filter(|values| values.iter().all(|v| !v.is_empty()))
    }

    /// Appending does not need to read positions below the current length.
    /// In particular, the prefix may contain holes.
    fn dense_elements(&mut self, object: ObjectId) -> Option<&mut Vec<Packed>> {
        let data = &mut self.heap[object];
        let Kind::Array { length, length_writable: true } = data.kind else { return None };
        match &mut data.elements {
            Elements::Dense(values, Flags::ALL) if data.extensible && values.len() == length as usize => {
                Some(values)
            }
            _ => None,
        }
    }

    /// Where a value is between two positions of a plain array, if it is there.
    /// `None` if the array is not plain, or shorter by now.
    fn find_plain(
        &mut self,
        object: ObjectId,
        wanted: Value,
        start: f64,
        end: f64,
        is_equal: fn(&mut Self, Value, Value) -> bool,
    ) -> Option<Option<usize>> {
        if (self.plain_elements(object)?.len() as f64) < end {
            return None;
        }
        let (start, end) = (start as usize, end as usize);
        for index in start..end {
            let Elements::Dense(values, _) = &self.heap[object].elements else { return None };
            // Only these have to be looked into.
            if matches!(wanted, Value::Number(_) | Value::String(_) | Value::BigInt(_)) {
                let value = values[index].get();
                if is_equal(self, value, wanted) {
                    return Some(Some(index));
                }
            } else {
                let wanted = Packed::new(wanted);
                return Some(values[start..end].iter().position(|v| *v == wanted).map(|at| start + at));
            }
        }
        Some(None)
    }

    /// Writes the length of an array back after its elements were changed directly.
    fn sync_length(&mut self, object: ObjectId) {
        let data = &mut self.heap[object];
        if let (Kind::Array { length, .. }, Elements::Dense(values, _)) = (&mut data.kind, &data.elements) {
            *length = values.len() as u32;
        }
    }

    /// `Set(object, position, value, true)`
    pub(super) fn set_position(&mut self, object: ObjectId, position: f64, value: Value) -> JsResult<()> {
        let key = self.position_key(position);
        self.set(object, key, value)
    }

    fn set_length(&mut self, object: ObjectId, length: f64) -> JsResult<()> {
        self.set(object, self.names.length, Value::Number(length))
    }

    /// The value at a position, or `None` if there is none.
    fn get_if_present(&mut self, object: ObjectId, position: f64) -> JsResult<Option<Value>> {
        Ok(self.packed_if_present(object, position)?.map(Packed::get))
    }

    fn packed_if_present(&mut self, object: ObjectId, position: f64) -> JsResult<Option<Packed>> {
        // Usually it is right there.
        if position < f64::from(u32::MAX)
            && !matches!(self.heap[object].kind, Kind::TypedArray(_))
            && let Some(value) = self.fast_element(Packed::object(object), position as u32)
        {
            return Ok(Some(self.keep_packed(value)));
        }
        let key = self.position_key(position);
        if self.has_property(object, key)? { Ok(Some(self.get(object, key)?.into())) } else { Ok(None) }
    }

    /// Defines an element of an array that a built-in function is filling.
    fn fill_position(&mut self, target: ObjectId, position: f64, value: Packed) -> JsResult<()> {
        let object = &mut self.heap[target];
        if let Kind::Array { length, .. } = object.kind
            && object.extensible
            && position < f64::from(length)
            && let Elements::Dense(values, Flags::ALL) = &mut object.elements
            && values.len() as f64 == position
        {
            values.push(value);
            self.heap.allocated += size_of::<Packed>();
            return Ok(());
        }
        let key = self.position_key(position);
        self.create_property_or_throw(target, key, value.get())
    }

    /// The same for one that grows with each element.
    fn append(&mut self, target: ObjectId, position: f64, value: Packed) -> JsResult<()> {
        let object = &mut self.heap[target];
        if let Kind::Array { length, length_writable: true } = &mut object.kind
            && object.extensible
            && f64::from(*length) == position
            && *length < u32::MAX
            && let Elements::Dense(values, Flags::ALL) = &mut object.elements
            && values.len() == *length as usize
        {
            values.push(value);
            *length += 1;
            self.heap.allocated += size_of::<Packed>();
            return Ok(());
        }
        let key = self.position_key(position);
        self.create_property_or_throw(target, key, value.get())
    }

    pub(super) fn get_position(&mut self, object: ObjectId, position: f64) -> JsResult {
        let key = self.position_key(position);
        self.get(object, key)
    }

    fn move_position(&mut self, object: ObjectId, from: f64, to: f64) -> JsResult<()> {
        match self.get_if_present(object, from)? {
            Some(value) => self.set_position(object, to, value),
            None => {
                let key = self.position_key(to);
                self.delete_or_throw(object, key)
            }
        }
    }

    /// Whether the usual constructor makes usual arrays.
    fn has_usual_species(&self) -> bool {
        let array = self.intrinsics().array;
        self.heap.find_property(array, self.names.sym_species).is_some_and(|(slot, _)| {
            self.heap[array].slots[slot] == Packed::object(self.intrinsics().array_species)
        })
    }

    /// `ArraySpeciesCreate`
    fn array_species_create(&mut self, original: ObjectId, length: f64) -> JsResult<ObjectId> {
        if !self.is_array(original.into())? {
            return self.array_with_length(length, None);
        }
        let mut constructor = self.get_known(original.into(), self.names.constructor)?;
        if constructor == Value::Object(self.intrinsics().array) && self.has_usual_species() {
            return self.array_with_length(length, None);
        }
        if let Value::Object(c) = constructor {
            if self.is_constructor(constructor) {
                let realm = self.function_realm(c)?;
                if realm != self.realm && self.realms[realm as usize].intrinsics.array == c {
                    constructor = Value::Undefined;
                }
            }
            if let Value::Object(c) = constructor {
                constructor = self.get(c, self.names.sym_species)?;
                if constructor == Value::Null {
                    constructor = Value::Undefined;
                }
            }
        }
        if constructor.is_undefined() || constructor == Value::Object(self.intrinsics().array) {
            return self.array_with_length(length, None);
        }
        if !self.is_constructor(constructor) {
            return self.throw_type("object.constructor[Symbol.species] is not a constructor");
        }
        let result = self.construct(constructor, &[Value::Number(length)], constructor)?;
        self.to_object(result)
    }

    /// Merge sort, as the comparison can throw and be inconsistent.
    pub(super) fn sort_values(
        &mut self,
        values: Vec<Value>,
        compare: &mut dyn FnMut(&mut Self, Value, Value) -> JsResult<Ordering>,
    ) -> JsResult<Vec<Value>> {
        // The callback may drop the last reference from elsewhere.
        self.heap.recent.extend(values.iter().map(|v| Packed::new(*v)));
        let mut from = values;
        let mut to = Vec::with_capacity(from.len());
        let mut width = 1;
        while width < from.len() {
            to.clear();
            for chunk in from.chunks(width * 2) {
                let (mut left, mut right) = chunk.split_at(width.min(chunk.len()));
                while let ([a, ..], [b, ..]) = (left, right) {
                    self.tick()?;
                    if compare(self, *a, *b)? == Ordering::Greater {
                        to.push(*b);
                        right = &right[1..];
                    } else {
                        to.push(*a);
                        left = &left[1..];
                    }
                }
                to.extend_from_slice(left);
                to.extend_from_slice(right);
            }
            std::mem::swap(&mut from, &mut to);
            width *= 2;
        }
        Ok(from)
    }

    /// Sorts like `Array.prototype.sort`: undefined goes last, and without a
    /// function everything else is compared as strings.
    fn sort_like_array(&mut self, mut values: Vec<Value>, function: Value) -> JsResult<Vec<Value>> {
        let total = values.len();
        values.retain(|v| !v.is_undefined());
        let mut sorted = if function.is_undefined() {
            let mut keyed = Vec::with_capacity(values.len());
            self.heap.recent.extend(values.iter().map(|v| Packed::new(*v)));
            for value in values {
                keyed.push((self.to_js_string(value)?, value));
            }
            keyed.sort_by(|(a, _), (b, _)| a.cmp(b));
            keyed.into_iter().map(|(_, value)| value).collect()
        } else {
            self.sort_values(values, &mut |vm, a, b| {
                let order = vm.call(function, Value::Undefined, &[a, b])?;
                Ok(vm.to_number(order)?.partial_cmp(&0.0).unwrap_or(Ordering::Equal))
            })?
        };
        sorted.resize(total, Value::Undefined);
        Ok(sorted)
    }
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    let new_target = if call.is_construct() { call.new_target() } else { call.callee.into() };
    let prototype = vm.prototype_for(new_target, |i| i.array_prototype)?;
    if call.len() == 1 {
        let length = call.arg(vm, 0);
        if let Value::Number(n) = length {
            if n < 0.0 || n.fract() != 0.0 || !n.is_finite() {
                return vm.throw_range("Invalid array length");
            }
            return Ok(vm.array_with_length(n, Some(prototype))?.into());
        }
    }
    let array = vm.array_with_length(call.len() as f64, Some(prototype))?;
    vm.heap[array].elements = Elements::from_vec(pack(&call.args(vm)));
    Ok(array.into())
}

fn from(vm: &mut Vm, call: &Call) -> JsResult {
    let (items, function, this) = (call.arg(vm, 0), call.arg(vm, 1), call.arg(vm, 2));
    if !function.is_undefined() {
        vm.require_callable(function)?;
    }
    let method = vm.get_method(items, vm.names.sym_iterator)?;
    let is_constructor = vm.is_constructor(call.this());
    if method.is_undefined() {
        let source = vm.to_object(items)?;
        let length = vm.length_of(source)?;
        let target = if is_constructor {
            let target = vm.construct(call.this(), &[Value::Number(length)], call.this())?;
            vm.to_object(target)?
        } else {
            vm.array_with_length(length, None)?
        };
        let mut position = 0.0;
        while position < length {
            vm.tick()?;
            let mut value = vm.get_position(source, position)?;
            if !function.is_undefined() {
                value = vm.call(function, this, &[value, Value::Number(position)])?;
            }
            vm.fill_position(target, position, value.into())?;
            position += 1.0;
        }
        vm.set_length(target, length)?;
        return Ok(target.into());
    }
    let target = if is_constructor {
        let target = vm.construct(call.this(), &[], call.this())?;
        vm.to_object(target)?
    } else {
        vm.new_array(Vec::new())
    };
    let record = vm.iterator_from_method(items, method)?;
    let mut position = 0.0;
    vm.iterate(record, |vm, mut value| {
        if !function.is_undefined() {
            value = vm.call(function, this, &[value, Value::Number(position)])?;
        }
        vm.append(target, position, value.into())?;
        position += 1.0;
        Ok(())
    })?;
    vm.set_length(target, position)?;
    Ok(target.into())
}

fn of(vm: &mut Vm, call: &Call) -> JsResult {
    let length = Value::from(call.len());
    let target = if vm.is_constructor(call.this()) {
        let target = vm.construct(call.this(), &[length], call.this())?;
        vm.to_object(target)?
    } else {
        vm.new_array(Vec::new())
    };
    for index in 0..call.len() {
        let value = call.arg(vm, index);
        vm.create_property_or_throw(target, index as u32, value)?;
    }
    vm.set_length(target, call.len() as f64)?;
    Ok(target.into())
}

fn iterator(vm: &mut Vm, call: &Call, kind: IterationKind) -> JsResult {
    let object = vm.to_object(call.this())?;
    Ok(vm.new_array_iterator(object, kind))
}

fn at(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let index = vm.to_integer(call.arg(vm, 0))?;
    let position = if index < 0.0 { length + index } else { index };
    if position < 0.0 || position >= length {
        return Ok(Value::Undefined);
    }
    vm.get_position(object, position)
}

fn is_concat_spreadable(vm: &mut Vm, value: Value) -> JsResult<bool> {
    if !value.is_object() {
        return Ok(false);
    }
    let spreadable = vm.get_known(value, vm.names.sym_is_concat_spreadable)?;
    if spreadable.is_undefined() { vm.is_array(value) } else { Ok(vm.to_boolean(spreadable)) }
}

fn concat(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let target = vm.array_species_create(object, 0.0)?;
    let mut position = 0.0;
    for index in 0..=call.len() {
        let item = if index == 0 { object.into() } else { call.arg(vm, index - 1) };
        if !is_concat_spreadable(vm, item)? {
            if position >= MAX_LENGTH {
                return vm.throw_type("Array is too long");
            }
            vm.append(target, position, item.into())?;
            position += 1.0;
            continue;
        }
        let Value::Object(source) = item else { continue };
        let length = vm.length_of(source)?;
        if position + length > MAX_LENGTH {
            return vm.throw_type("Array is too long");
        }
        // Only the source needs a hole check (an inherited value may be
        // visible). Rescanning the growing output makes many inputs quadratic.
        if source != target
            && position + length <= f64::from(u32::MAX)
            && let Some(out) = vm.dense_elements(target)
            && out.len() as f64 == position
        {
            let mut out = std::mem::take(out);
            let values = vm.plain_elements(source);
            let is_plain = values.is_some();
            out.extend_from_slice(values.map_or(&[], |values| values));
            if let Elements::Dense(values, _) = &mut vm.heap[target].elements {
                *values = out;
            }
            if is_plain {
                vm.heap.allocated += length as usize * size_of::<Packed>();
                vm.sync_length(target);
                position += length;
                continue;
            }
        }
        each_present(vm, source, length, |vm, offset, value| {
            let key = vm.position_key(position + offset);
            vm.create_property_or_throw(target, key, value)
        })?;
        position += length;
    }
    let has_length = matches!(vm.heap[target].kind, Kind::Array { length, length_writable: true } if f64::from(length) == position);
    if !has_length {
        vm.set_length(target, position)?;
    }
    Ok(target.into())
}

/// Visits the elements that exist, in order. Long and mostly empty arrays are
/// walked by the elements they have.
fn each_present(
    vm: &mut Vm,
    source: ObjectId,
    length: f64,
    mut body: impl FnMut(&mut Vm, f64, Value) -> JsResult<()>,
) -> JsResult<()> {
    let mut position = 0.0;
    while position < length {
        // A getter or a write to the concat result can add later elements,
        // including inherited ones. Skip only holes we can prove are still empty.
        if let Elements::Sparse(map) = &vm.heap[source].elements
            && matches!(vm.heap[source].kind, Kind::Array { .. })
            && !vm.inherits_elements(source)
        {
            let Some((&index, _)) = map.range(position as u32..).next() else { break };
            position = f64::from(index);
            if position >= length {
                break;
            }
        }
        vm.tick()?;
        if let Some(value) = vm.get_if_present(source, position)? {
            body(vm, position, value)?;
        }
        position += 1.0;
    }
    Ok(())
}

fn copy_within(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let to = vm.relative_index(call.arg(vm, 0), length, 0.0)?;
    let from = vm.relative_index(call.arg(vm, 1), length, 0.0)?;
    let end = vm.relative_index(call.arg(vm, 2), length, length)?;
    let count = (end - from).min(length - to);
    let backwards = from < to && to < from + count;
    let mut done = 0.0;
    while done < count {
        vm.tick()?;
        let offset = if backwards { count - 1.0 - done } else { done };
        vm.move_position(object, from + offset, to + offset)?;
        done += 1.0;
    }
    Ok(object.into())
}

fn fill(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let value = call.arg(vm, 0);
    let mut position = vm.relative_index(call.arg(vm, 1), length, 0.0)?;
    let end = vm.relative_index(call.arg(vm, 2), length, length)?;
    while position < end {
        vm.tick()?;
        vm.set_position(object, position, value)?;
        position += 1.0;
    }
    Ok(object.into())
}

/// The first element for which the callback's result is `wanted`.
fn search(vm: &mut Vm, call: &Call, wanted: bool, with_holes: bool) -> JsResult<Option<(f64, Value)>> {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let (function, this) = (call.arg(vm, 0), call.arg(vm, 1));
    vm.require_callable(function)?;
    let mut position = 0.0;
    while position < length {
        vm.tick()?;
        let value = if with_holes {
            Some(vm.get_position(object, position)?)
        } else {
            vm.get_if_present(object, position)?
        };
        if let Some(value) = value {
            let result = vm.call(function, this, &[value, Value::Number(position), object.into()])?;
            if vm.to_boolean(result) == wanted {
                return Ok(Some((position, value)));
            }
        }
        position += 1.0;
    }
    Ok(None)
}

fn find(vm: &mut Vm, call: &Call, from_end: bool, want_index: bool) -> JsResult {
    let found = if from_end { search_backwards(vm, call)? } else { search(vm, call, true, true)? };
    Ok(match (found, want_index) {
        (Some((position, _)), true) => Value::Number(position),
        (Some((_, value)), false) => value,
        (None, true) => Value::Number(-1.0),
        (None, false) => Value::Undefined,
    })
}

fn search_backwards(vm: &mut Vm, call: &Call) -> JsResult<Option<(f64, Value)>> {
    let object = vm.to_object(call.this())?;
    let mut position = vm.length_of(object)?;
    let (function, this) = (call.arg(vm, 0), call.arg(vm, 1));
    vm.require_callable(function)?;
    while position > 0.0 {
        position -= 1.0;
        vm.tick()?;
        let value = vm.get_position(object, position)?;
        let result = vm.call(function, this, &[value, Value::Number(position), object.into()])?;
        if vm.to_boolean(result) {
            return Ok(Some((position, value)));
        }
    }
    Ok(None)
}

/// Calls the callback for each existing element.
fn visit(
    vm: &mut Vm,
    call: &Call,
    object: ObjectId,
    length: f64,
    mut body: impl FnMut(&mut Vm, f64, Packed, Packed) -> JsResult<()>,
) -> JsResult<()> {
    let (function, this) = (call.arg(vm, 0).into(), call.arg(vm, 1).into());
    let mut position = 0.0;
    while position < length {
        vm.tick()?;
        if let Some(value) = vm.packed_if_present(object, position)? {
            let result =
                vm.call_packed(function, this, &[value, Packed::number(position), Packed::object(object)])?;
            body(vm, position, value, result)?;
        }
        position += 1.0;
    }
    Ok(())
}

fn for_each(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    vm.require_callable(call.arg(vm, 0))?;
    visit(vm, call, object, length, |_, _, _, _| Ok(()))?;
    Ok(Value::Undefined)
}

fn map(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    vm.require_callable(call.arg(vm, 0))?;
    let target = vm.array_species_create(object, length)?;
    if let Elements::Dense(values, _) = &mut vm.heap[target].elements
        && values.is_empty()
    {
        values.reserve_exact((length as usize).min(MAX_RESERVED));
    }
    visit(vm, call, object, length, |vm, position, _, result| vm.fill_position(target, position, result))?;
    Ok(target.into())
}

fn filter(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    vm.require_callable(call.arg(vm, 0))?;
    let target = vm.array_species_create(object, 0.0)?;
    let mut to = 0.0;
    visit(vm, call, object, length, |vm, _, value, result| {
        if vm.is_truthy(result) {
            vm.append(target, to, value)?;
            to += 1.0;
        }
        Ok(())
    })?;
    Ok(target.into())
}

/// `FlattenIntoArray`. Returns the next free position.
fn flatten(
    vm: &mut Vm,
    target: ObjectId,
    source: ObjectId,
    length: f64,
    mut to: f64,
    depth: f64,
    mapper: Option<(Value, Value)>,
) -> JsResult<f64> {
    vm.check_native_stack()?;
    let mut position = 0.0;
    while position < length {
        vm.tick()?;
        if let Some(mut value) = vm.get_if_present(source, position)? {
            if let Some((function, this)) = mapper {
                value = vm.call(function, this, &[value, Value::Number(position), source.into()])?;
            }
            if depth > 0.0
                && vm.is_array(value)?
                && let Value::Object(inner) = value
            {
                let inner_length = vm.length_of(inner)?;
                to = flatten(vm, target, inner, inner_length, to, depth - 1.0, None)?;
            } else {
                if to >= MAX_LENGTH {
                    return vm.throw_type("Array is too long");
                }
                vm.append(target, to, value.into())?;
                to += 1.0;
            }
        }
        position += 1.0;
    }
    Ok(to)
}

fn flat(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let depth = call.arg(vm, 0);
    let depth = if depth.is_undefined() { 1.0 } else { vm.to_integer(depth)? };
    let target = vm.array_species_create(object, 0.0)?;
    flatten(vm, target, object, length, 0.0, depth, None)?;
    Ok(target.into())
}

fn flat_map(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let (function, this) = (call.arg(vm, 0), call.arg(vm, 1));
    vm.require_callable(function)?;
    let target = vm.array_species_create(object, 0.0)?;
    flatten(vm, target, object, length, 0.0, 1.0, Some((function, this)))?;
    Ok(target.into())
}

fn includes(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    if length == 0.0 {
        return Ok(Value::FALSE);
    }
    let wanted = call.arg(vm, 0);
    let mut position = vm.relative_index(call.arg(vm, 1), length, 0.0)?;
    if let Some(found) = vm.find_plain(object, wanted, position, length, Vm::same_value_zero) {
        return Ok(found.is_some().into());
    }
    while position < length {
        vm.tick()?;
        let value = vm.get_position(object, position)?;
        if vm.same_value_zero(value, wanted) {
            return Ok(Value::TRUE);
        }
        position += 1.0;
    }
    Ok(Value::FALSE)
}

fn index_of(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    if length == 0.0 {
        return Ok(Value::Number(-1.0));
    }
    let wanted = call.arg(vm, 0);
    let mut position = vm.relative_index(call.arg(vm, 1), length, 0.0)?;
    if let Some(found) = vm.find_plain(object, wanted, position, length, Vm::strict_equals) {
        return Ok(found.map_or(Value::Number(-1.0), Value::from));
    }
    while position < length {
        vm.tick()?;
        if let Some(value) = vm.get_if_present(object, position)?
            && vm.strict_equals(value, wanted)
        {
            return Ok(Value::Number(position));
        }
        position += 1.0;
    }
    Ok(Value::Number(-1.0))
}

fn last_index_of(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    if length == 0.0 {
        return Ok(Value::Number(-1.0));
    }
    let wanted = call.arg(vm, 0);
    let from = if call.len() > 1 { vm.to_integer(call.arg(vm, 1))? } else { length - 1.0 };
    let mut position = if from >= 0.0 { from.min(length - 1.0) } else { length + from };
    while position >= 0.0 {
        vm.tick()?;
        if let Some(value) = vm.get_if_present(object, position)?
            && vm.strict_equals(value, wanted)
        {
            return Ok(Value::Number(position));
        }
        position -= 1.0;
    }
    Ok(Value::Number(-1.0))
}

impl Vm {
    /// Joins the converted elements of an array-like. An array inside itself counts as empty.
    pub(super) fn join_elements(
        &mut self,
        object: ObjectId,
        length: f64,
        separator: &JsString,
        convert: Option<ToText<'_>>,
    ) -> JsResult {
        if self.joining.contains(&object) {
            return Ok(self.new_string(""));
        }
        self.check_native_stack()?;
        self.joining.push(object);
        let result = self.join_inner(object, length, separator, convert);
        self.joining.pop();
        result
    }

    /// Joins the elements of an array if they are all strings with one byte per
    /// unit, or nothing, which runs no scripts.
    fn join_latin1(&self, array: ObjectId, length: f64, separator: &JsString) -> Option<JsString> {
        let (Kind::Array { .. }, Elements::Dense(values, _)) =
            (&self.heap[array].kind, &self.heap[array].elements)
        else {
            return None;
        };
        let JsString::Latin1(separator) = separator else { return None };
        if values.is_empty() || values.len() as f64 != length {
            return None;
        }
        let text = |value: &Packed| match value.get() {
            Value::Undefined | Value::Null => Some(&[][..]),
            Value::String(id) => match self.heap.flat(id) {
                Some(JsString::Latin1(text)) => Some(&text[..]),
                _ => None,
            },
            _ => None,
        };
        let mut len = separator.len() * (values.len() - 1);
        for value in values {
            len += text(value)?.len();
        }
        if len > crate::heap::MAX_STRING {
            return None;
        }
        JsString::write_latin1(len, |mut out| {
            for (index, value) in values.iter().enumerate() {
                let separator = if index == 0 { &[][..] } else { &separator[..] };
                for part in [separator, text(value)?] {
                    let (place, rest) = out.split_at_mut(part.len());
                    place.copy_from_slice(part);
                    out = rest;
                }
            }
            Some(())
        })
    }

    fn join_inner(
        &mut self,
        object: ObjectId,
        length: f64,
        separator: &JsString,
        convert: Option<ToText<'_>>,
    ) -> JsResult {
        if convert.is_none()
            && let Some(text) = self.join_latin1(object, length, separator)
        {
            return Ok(self.new_js_string(text));
        }
        let mut out = StringBuilder::new();
        let mut position = 0.0;
        while position < length {
            self.tick()?;
            if position > 0.0 {
                out.push(separator);
            }
            let value = self.get_position(object, position)?;
            match (value, convert) {
                (Value::Undefined | Value::Null, _) => {}
                (value, Some(convert)) => out.push(&convert(self, value)?),
                (Value::Number(n), None) => out.push_str(&crate::numeric::number_to_string(n)),
                (value, None) => {
                    let text = self.to_string_id(value)?;
                    match self.heap.flat(text) {
                        Some(text) => out.push(text),
                        None => out.push(&self.heap.string(text)),
                    }
                }
            }
            if out.len() > crate::heap::MAX_STRING {
                return self.throw_range("Invalid string length");
            }
            position += 1.0;
        }
        Ok(self.new_js_string(out.finish()))
    }
}

fn join(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let separator = call.arg(vm, 0);
    let separator = if separator.is_undefined() { JsString::from(",") } else { vm.to_js_string(separator)? };
    vm.join_elements(object, length, &separator, None)
}

fn to_string(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let join = vm.get(object, vm.names.join)?;
    let function = if vm.is_callable(join) { join } else { vm.intrinsics().object_to_string.into() };
    vm.call(function, object.into(), &[])
}

/// Joins elements as they are written in the locales of a call.
pub(super) fn join_locale_strings(vm: &mut Vm, call: &Call, object: ObjectId, length: f64) -> JsResult {
    let arguments = [call.arg(vm, 0), call.arg(vm, 1)];
    vm.join_elements(
        object,
        length,
        &JsString::from(","),
        Some(&|vm: &mut Vm, value| {
            let name = vm.heap.intern(&JsString::from("toLocaleString"));
            let result = vm.invoke(value, name, &arguments)?;
            vm.to_js_string(result)
        }),
    )
}

fn to_locale_string(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    join_locale_strings(vm, call, object, length)
}

fn pop(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    if let Kind::Array { length: length @ 1.., length_writable: true } = &mut vm.heap[object].kind {
        let last = *length - 1;
        if let Elements::Dense(values, Flags::ALL) = &mut vm.heap[object].elements
            && values.len() == last as usize + 1
            && values.last().is_some_and(|v| !v.is_empty())
        {
            let value = values.pop().unwrap_or_default();
            vm.sync_length(object);
            return Ok(value.get());
        }
    }
    let length = vm.length_of(object)?;
    if length == 0.0 {
        vm.set_length(object, 0.0)?;
        return Ok(Value::Undefined);
    }
    let value = vm.get_position(object, length - 1.0)?;
    let key = vm.position_key(length - 1.0);
    vm.delete_or_throw(object, key)?;
    vm.set_length(object, length - 1.0)?;
    Ok(value)
}

fn push(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let data = &vm.heap[object];
    if let Kind::Array { length, length_writable: true } = data.kind
        && let Elements::Dense(values, Flags::ALL) = &data.elements
        && data.extensible
        && values.len() == length as usize
        && length < u32::MAX - call.len() as u32
        && !vm.inherits_elements(object)
    {
        for index in 0..call.len() {
            let value = call.arg(vm, index);
            if let Elements::Dense(values, _) = &mut vm.heap[object].elements {
                values.push(value.into());
            }
        }
        vm.heap.allocated += call.len() * size_of::<Packed>();
        vm.sync_length(object);
        return Ok(Value::from(length + call.len() as u32));
    }
    let length = vm.length_of(object)?;
    if length + call.len() as f64 > MAX_LENGTH {
        return vm.throw_type("Array is too long");
    }
    for index in 0..call.len() {
        let value = call.arg(vm, index);
        vm.set_position(object, length + index as f64, value)?;
    }
    let length = length + call.len() as f64;
    vm.set_length(object, length)?;
    Ok(Value::Number(length))
}

fn reduce(vm: &mut Vm, call: &Call, from_end: bool) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let function = call.arg(vm, 0);
    vm.require_callable(function)?;
    let mut result = (call.len() > 1).then(|| Packed::new(call.arg(vm, 1)));
    let mut count = 0.0;
    while count < length {
        vm.tick()?;
        let position = if from_end { length - 1.0 - count } else { count };
        count += 1.0;
        let Some(value) = vm.packed_if_present(object, position)? else { continue };
        result = Some(match result {
            None => value,
            Some(result) => {
                let arguments = [result, value, Packed::number(position), Packed::object(object)];
                vm.call_packed(function.into(), Packed::UNDEFINED, &arguments)?
            }
        });
    }
    match result {
        Some(result) => Ok(result.get()),
        None => vm.throw_type("Reduce of empty array with no initial value"),
    }
}

fn reverse(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    if let Some(values) = vm.plain_elements(object) {
        values.reverse();
        return Ok(object.into());
    }
    let length = vm.length_of(object)?;
    let mut lower = 0.0;
    while lower < (length / 2.0).floor() {
        vm.tick()?;
        let upper = length - 1.0 - lower;
        let low = vm.get_if_present(object, lower)?;
        let high = vm.get_if_present(object, upper)?;
        for (position, value) in [(lower, high), (upper, low)] {
            match value {
                Some(value) => vm.set_position(object, position, value)?,
                None if low.is_some() || high.is_some() => {
                    let key = vm.position_key(position);
                    vm.delete_or_throw(object, key)?;
                }
                None => {}
            }
        }
        lower += 1.0;
    }
    Ok(object.into())
}

fn shift(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    if let Some(values) = vm.plain_elements(object)
        && !values.is_empty()
    {
        let value = values.remove(0);
        vm.sync_length(object);
        return Ok(value.get());
    }
    let length = vm.length_of(object)?;
    if length == 0.0 {
        vm.set_length(object, 0.0)?;
        return Ok(Value::Undefined);
    }
    let first = vm.get_position(object, 0.0)?;
    let mut position = 1.0;
    while position < length {
        vm.tick()?;
        vm.move_position(object, position, position - 1.0)?;
        position += 1.0;
    }
    let key = vm.position_key(length - 1.0);
    vm.delete_or_throw(object, key)?;
    vm.set_length(object, length - 1.0)?;
    Ok(first)
}

fn unshift(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let arguments = call.args(vm);
    if !vm.inherits_elements(object)
        && let Some(values) = vm.plain_elements(object)
    {
        values.splice(0..0, pack(&arguments));
        let length = values.len();
        vm.heap.allocated += call.len() * size_of::<Packed>();
        vm.sync_length(object);
        return Ok(Value::from(length));
    }
    let length = vm.length_of(object)?;
    let count = arguments.len() as f64;
    if count > 0.0 {
        if length + count > MAX_LENGTH {
            return vm.throw_type("Array is too long");
        }
        let mut position = length;
        while position > 0.0 {
            vm.tick()?;
            position -= 1.0;
            vm.move_position(object, position, position + count)?;
        }
        for (index, value) in arguments.into_iter().enumerate() {
            vm.set_position(object, index as f64, value)?;
        }
    }
    vm.set_length(object, length + count)?;
    Ok(Value::Number(length + count))
}

fn slice(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let start = vm.relative_index(call.arg(vm, 0), length, 0.0)?;
    let end = vm.relative_index(call.arg(vm, 1), length, length)?;
    let count = (end - start).max(0.0);
    let target = vm.array_species_create(object, count)?;
    if vm.is_fresh_array(target, count)
        && let Some(values) = vm.plain_elements(object)
        && end as usize <= values.len()
    {
        let values = values[start as usize..(start + count) as usize].to_vec();
        vm.heap.allocated += values.len() * size_of::<Packed>();
        vm.heap[target].elements = Elements::from_vec(values);
        return Ok(target.into());
    }
    let mut to = 0.0;
    while to < count {
        vm.tick()?;
        if let Some(value) = vm.get_if_present(object, start + to)? {
            let key = vm.position_key(to);
            vm.create_property_or_throw(target, key, value)?;
        }
        to += 1.0;
    }
    vm.set_length(target, count)?;
    Ok(target.into())
}

impl Vm {
    /// Whether this is an array of the given length that nothing was stored in yet.
    fn is_fresh_array(&self, object: ObjectId, count: f64) -> bool {
        let data = &self.heap[object];
        matches!(data.kind, Kind::Array { length, length_writable: true } if f64::from(length) == count)
            && data.elements.is_empty()
            && data.extensible
    }
}

fn sort(vm: &mut Vm, call: &Call) -> JsResult {
    let function = call.arg(vm, 0);
    if !function.is_undefined() {
        vm.require_callable(function)?;
    }
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    if length <= 1.0 {
        return Ok(object.into());
    }
    let mut values = Vec::new();
    each_present(vm, object, length, |_, _, value| {
        values.push(value);
        Ok(())
    })?;
    let count = values.len() as f64;
    let sorted = vm.sort_like_array(values, function)?;
    if let Some(values) = vm.plain_elements(object)
        && values.len() == sorted.len()
        && values.len() as f64 == length
    {
        *values = pack(&sorted);
        return Ok(object.into());
    }
    for (index, value) in sorted.into_iter().enumerate() {
        vm.tick()?;
        vm.set_position(object, index as f64, value)?;
    }
    if let Kind::Array { .. } = vm.heap[object].kind {
        // Only what exists can make a difference.
        for index in vm.heap[object].elements.indices() {
            if f64::from(index) >= count && f64::from(index) < length {
                vm.delete_or_throw(object, index)?;
            }
        }
        return Ok(object.into());
    }
    let mut position = count;
    while position < length {
        vm.tick()?;
        let key = vm.position_key(position);
        vm.delete_or_throw(object, key)?;
        position += 1.0;
    }
    Ok(object.into())
}

/// The start and the number of deleted elements that `splice` was asked for.
fn splice_range(vm: &mut Vm, call: &Call, length: f64) -> JsResult<(f64, f64)> {
    let start = vm.relative_index(call.arg(vm, 0), length, 0.0)?;
    let count = match call.len() {
        0 => 0.0,
        1 => length - start,
        _ => vm.to_integer(call.arg(vm, 1))?.clamp(0.0, length - start),
    };
    Ok((start, count))
}

fn splice(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let (start, delete) = splice_range(vm, call, length)?;
    let items = call.args_from(vm, 2);
    let added = items.len() as f64;
    if length + added - delete > MAX_LENGTH {
        return vm.throw_type("Array is too long");
    }
    let target = vm.array_species_create(object, delete)?;
    if vm.is_fresh_array(target, delete)
        && !vm.inherits_elements(object)
        && let Some(values) = vm.plain_elements(object)
        && values.len() as f64 == length
    {
        let range = start as usize..(start + delete) as usize;
        let removed: Vec<Packed> = values.splice(range, pack(&items)).collect();
        vm.heap.allocated += (removed.len() + added as usize) * size_of::<Packed>();
        vm.sync_length(object);
        vm.heap[target].elements = Elements::from_vec(removed);
        return Ok(target.into());
    }
    let mut position = 0.0;
    while position < delete {
        vm.tick()?;
        if let Some(value) = vm.get_if_present(object, start + position)? {
            let key = vm.position_key(position);
            vm.create_property_or_throw(target, key, value)?;
        }
        position += 1.0;
    }
    vm.set_length(target, delete)?;
    if added < delete {
        let mut position = start;
        while position < length - delete {
            vm.tick()?;
            vm.move_position(object, position + delete, position + added)?;
            position += 1.0;
        }
        let mut position = length;
        while position > length - delete + added {
            vm.tick()?;
            position -= 1.0;
            let key = vm.position_key(position);
            vm.delete_or_throw(object, key)?;
        }
    } else if added > delete {
        let mut position = length - delete;
        while position > start {
            vm.tick()?;
            position -= 1.0;
            vm.move_position(object, position + delete, position + added)?;
        }
    }
    for (index, value) in items.into_iter().enumerate() {
        vm.set_position(object, start + index as f64, value)?;
    }
    vm.set_length(object, length - delete + added)?;
    Ok(target.into())
}

/// All elements, with holes read as whatever `get` gives.
fn all_elements(vm: &mut Vm, object: ObjectId, from: f64, to: f64) -> JsResult<Vec<Value>> {
    let mut values = Vec::new();
    let mut position = from;
    while position < to {
        vm.tick()?;
        values.push(vm.get_position(object, position)?);
        position += 1.0;
    }
    Ok(values)
}

fn checked_length(vm: &mut Vm, length: f64) -> JsResult<()> {
    if length > f64::from(u32::MAX) { vm.throw_range("Invalid array length") } else { Ok(()) }
}

fn to_reversed(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    checked_length(vm, length)?;
    let mut values = Vec::new();
    let mut position = length;
    while position > 0.0 {
        vm.tick()?;
        position -= 1.0;
        values.push(vm.get_position(object, position)?);
    }
    Ok(vm.new_array(values).into())
}

fn to_sorted(vm: &mut Vm, call: &Call) -> JsResult {
    let function = call.arg(vm, 0);
    if !function.is_undefined() {
        vm.require_callable(function)?;
    }
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    checked_length(vm, length)?;
    let values = all_elements(vm, object, 0.0, length)?;
    let sorted = vm.sort_like_array(values, function)?;
    Ok(vm.new_array(sorted).into())
}

fn to_spliced(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let (start, delete) = splice_range(vm, call, length)?;
    let items = call.args_from(vm, 2);
    let new_length = length + items.len() as f64 - delete;
    if new_length > MAX_LENGTH {
        return vm.throw_type("Array is too long");
    }
    checked_length(vm, new_length)?;
    let mut values = all_elements(vm, object, 0.0, start)?;
    values.extend(items);
    values.extend(all_elements(vm, object, start + delete, length)?);
    Ok(vm.new_array(values).into())
}

fn with(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.this())?;
    let length = vm.length_of(object)?;
    let index = vm.to_integer(call.arg(vm, 0))?;
    let position = if index < 0.0 { length + index } else { index };
    if position < 0.0 || position >= length {
        return vm.throw_range("Invalid index");
    }
    checked_length(vm, length)?;
    let mut values = all_elements(vm, object, 0.0, position)?;
    values.push(call.arg(vm, 1));
    values.extend(all_elements(vm, object, position + 1.0, length)?);
    Ok(vm.new_array(values).into())
}
