use std::cmp::Ordering;

use super::buffer::Element;
use super::*;
use crate::heap::{Buffer, ElementType, IterationKind, View};
use crate::numeric::{number_to_string, string_to_number, to_int32};
use crate::value::Packed;
use crate::vm::Intrinsics;

pub(super) const ELEMENTS: [(&str, ElementType); 12] = [
    ("Int8Array", ElementType::I8),
    ("Uint8Array", ElementType::U8),
    ("Uint8ClampedArray", ElementType::U8Clamped),
    ("Int16Array", ElementType::I16),
    ("Uint16Array", ElementType::U16),
    ("Int32Array", ElementType::I32),
    ("Uint32Array", ElementType::U32),
    ("Float16Array", ElementType::F16),
    ("Float32Array", ElementType::F32),
    ("Float64Array", ElementType::F64),
    ("BigInt64Array", ElementType::I64),
    ("BigUint64Array", ElementType::U64),
];

impl Intrinsics {
    /// The constructor and prototype of a kind of typed array.
    fn typed_array_of(&mut self, element: ElementType) -> (&mut ObjectId, &mut ObjectId) {
        match element {
            ElementType::I8 => (&mut self.int8_array, &mut self.int8_array_prototype),
            ElementType::U8 => (&mut self.uint8_array, &mut self.uint8_array_prototype),
            ElementType::U8Clamped => {
                (&mut self.uint8_clamped_array, &mut self.uint8_clamped_array_prototype)
            }
            ElementType::I16 => (&mut self.int16_array, &mut self.int16_array_prototype),
            ElementType::U16 => (&mut self.uint16_array, &mut self.uint16_array_prototype),
            ElementType::I32 => (&mut self.int32_array, &mut self.int32_array_prototype),
            ElementType::U32 => (&mut self.uint32_array, &mut self.uint32_array_prototype),
            ElementType::F16 => (&mut self.float16_array, &mut self.float16_array_prototype),
            ElementType::F32 => (&mut self.float32_array, &mut self.float32_array_prototype),
            ElementType::F64 => (&mut self.float64_array, &mut self.float64_array_prototype),
            ElementType::I64 => (&mut self.bigint64_array, &mut self.bigint64_array_prototype),
            ElementType::U64 => (&mut self.biguint64_array, &mut self.biguint64_array_prototype),
        }
    }
}

fn default_prototype(element: ElementType) -> fn(&Intrinsics) -> ObjectId {
    match element {
        ElementType::I8 => |i| i.int8_array_prototype,
        ElementType::U8 => |i| i.uint8_array_prototype,
        ElementType::U8Clamped => |i| i.uint8_clamped_array_prototype,
        ElementType::I16 => |i| i.int16_array_prototype,
        ElementType::U16 => |i| i.uint16_array_prototype,
        ElementType::I32 => |i| i.int32_array_prototype,
        ElementType::U32 => |i| i.uint32_array_prototype,
        ElementType::F16 => |i| i.float16_array_prototype,
        ElementType::F32 => |i| i.float32_array_prototype,
        ElementType::F64 => |i| i.float64_array_prototype,
        ElementType::I64 => |i| i.bigint64_array_prototype,
        ElementType::U64 => |i| i.biguint64_array_prototype,
    }
}

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let constructor = vm.hidden_constructor(
        "TypedArray",
        0,
        |vm, _| vm.throw_type("Abstract class TypedArray not directly constructable"),
        prototype,
    );
    vm.species_getter(constructor);
    vm.methods(constructor, &[("from", 1, from), ("of", 0, of)]);
    vm.getter(prototype, "buffer", |vm, call| Ok(this_view(vm, call)?.1.buffer.into()));
    vm.getter(prototype, "byteLength", |vm, call| {
        let (_, view) = this_view(vm, call)?;
        Ok(Value::from(vm.view_length(&view).unwrap_or(0) * view.element.size()))
    });
    vm.getter(prototype, "byteOffset", |vm, call| {
        let (_, view) = this_view(vm, call)?;
        Ok(Value::from(vm.view_length(&view).map_or(0, |_| view.offset)))
    });
    vm.intrinsics_mut().typed_array_length = vm.getter(prototype, "length", |vm, call| {
        let (_, view) = this_view(vm, call)?;
        Ok(Value::from(vm.view_length(&view).unwrap_or(0)))
    });
    let tag = vm.names.sym_to_string_tag;
    vm.getter(prototype, tag, |vm, call| {
        if let Value::Object(id) = call.this()
            && let Kind::TypedArray(view) = &vm.heap[id].kind
        {
            let name = ELEMENTS.iter().find(|(_, e)| *e == view.element).map_or("", |(name, _)| name);
            return Ok(vm.new_string(name));
        }
        Ok(Value::Undefined)
    });
    vm.methods(
        prototype,
        &[
            ("at", 1, |vm, call| {
                let (id, _, length) = valid(vm, call)?;
                let index = vm.to_integer(call.arg(vm, 0))?;
                let index = if index < 0.0 { length as f64 + index } else { index };
                if index < 0.0 {
                    return Ok(Value::Undefined);
                }
                Ok(vm.typed_array_get(id, Some(index as usize)).unwrap_or_default())
            }),
            ("copyWithin", 2, copy_within),
            ("entries", 0, |vm, call| iterator(vm, call, IterationKind::Entries)),
            ("every", 1, |vm, call| Ok(search(vm, call, false, false)?.is_none().into())),
            ("fill", 1, fill),
            ("filter", 1, filter),
            ("find", 1, |vm, call| Ok(search(vm, call, true, false)?.map_or(Value::Undefined, |(_, v)| v))),
            ("findIndex", 1, |vm, call| Ok(position(search(vm, call, true, false)?))),
            (
                "findLast",
                1,
                |vm, call| Ok(search(vm, call, true, true)?.map_or(Value::Undefined, |(_, v)| v)),
            ),
            ("findLastIndex", 1, |vm, call| Ok(position(search(vm, call, true, true)?))),
            ("forEach", 1, |vm, call| {
                visit(vm, call, |_, _, _, _| Ok(()))?;
                Ok(Value::Undefined)
            }),
            ("includes", 1, |vm, call| {
                let (id, _, length) = valid(vm, call)?;
                if length == 0 {
                    return Ok(Value::FALSE);
                }
                let wanted = call.arg(vm, 0);
                let start = vm.relative_index(call.arg(vm, 1), length as f64, 0.0)? as usize;
                for index in start..length {
                    vm.tick()?;
                    let value = vm.typed_array_get(id, Some(index)).unwrap_or_default();
                    if vm.same_value_zero(value, wanted) {
                        return Ok(Value::TRUE);
                    }
                }
                Ok(Value::FALSE)
            }),
            ("indexOf", 1, |vm, call| index_of(vm, call, false)),
            ("join", 1, |vm, call| {
                let (id, _, length) = valid(vm, call)?;
                let separator = call.arg(vm, 0);
                let separator =
                    if separator.is_undefined() { JsString::from(",") } else { vm.to_js_string(separator)? };
                vm.join_elements(id, length as f64, &separator, None)
            }),
            ("keys", 0, |vm, call| iterator(vm, call, IterationKind::Keys)),
            ("lastIndexOf", 1, |vm, call| index_of(vm, call, true)),
            ("map", 1, |vm, call| {
                let (id, _, length) = valid(vm, call)?;
                vm.require_callable(call.arg(vm, 0))?;
                let target = species_create(vm, id, &[Value::from(length)])?;
                visit_first(vm, call, id, length, |vm, index, _, result| {
                    vm.set(target, index as u32, result)
                })?;
                Ok(target.into())
            }),
            ("reduce", 1, |vm, call| reduce(vm, call, false)),
            ("reduceRight", 1, |vm, call| reduce(vm, call, true)),
            ("reverse", 0, |vm, call| {
                let (id, view, length) = writable(vm, call)?;
                let mut elements = read_all(vm, &view, length);
                elements.reverse();
                write_all(vm, &view, 0, &elements);
                Ok(id.into())
            }),
            ("set", 1, set),
            ("slice", 2, slice),
            ("some", 1, |vm, call| Ok(search(vm, call, true, false)?.is_some().into())),
            ("sort", 1, |vm, call| {
                let function = call.arg(vm, 0);
                if !function.is_undefined() {
                    vm.require_callable(function)?;
                }
                let (id, view, length) = writable(vm, call)?;
                let sorted = sorted(vm, &view, length, function)?;
                write_all(vm, &view, 0, &sorted);
                Ok(id.into())
            }),
            ("subarray", 2, subarray),
            ("toLocaleString", 0, |vm, call| {
                let (id, _, length) = valid(vm, call)?;
                super::array::join_locale_strings(vm, call, id, length as f64)
            }),
            ("toReversed", 0, |vm, call| {
                let (_, view, length) = valid(vm, call)?;
                let mut elements = read_all(vm, &view, length);
                elements.reverse();
                from_elements(vm, view.element, &elements)
            }),
            ("toSorted", 1, |vm, call| {
                let function = call.arg(vm, 0);
                if !function.is_undefined() {
                    vm.require_callable(function)?;
                }
                let (_, view, length) = valid(vm, call)?;
                let sorted = sorted(vm, &view, length, function)?;
                from_elements(vm, view.element, &sorted)
            }),
            ("with", 2, with),
        ],
    );
    let to_string = vm.intrinsics().array_to_string;
    vm.heap.put(prototype, vm.names.to_string, to_string.into(), Flags::HIDDEN);
    let values = vm.method(prototype, "values", 0, |vm, call| iterator(vm, call, IterationKind::Values));
    vm.heap.put(prototype, vm.names.sym_iterator, values.into(), Flags::HIDDEN);
    let intrinsics = vm.intrinsics_mut();
    intrinsics.typed_array = constructor;
    intrinsics.typed_array_prototype = prototype;

    set_up_kinds(vm, constructor, prototype);
}

fn set_up_kinds(vm: &mut Vm, parent: ObjectId, parent_prototype: ObjectId) {
    // Function pointers cannot capture, so each kind gets its own function.
    fn construct_kind<const INDEX: usize>(vm: &mut Vm, call: &Call) -> JsResult {
        let (name, element) = ELEMENTS[INDEX];
        construct(vm, call, name, element)
    }
    let constructors: [Native; 12] = [
        construct_kind::<0>,
        construct_kind::<1>,
        construct_kind::<2>,
        construct_kind::<3>,
        construct_kind::<4>,
        construct_kind::<5>,
        construct_kind::<6>,
        construct_kind::<7>,
        construct_kind::<8>,
        construct_kind::<9>,
        construct_kind::<10>,
        construct_kind::<11>,
    ];
    for ((name, element), function) in ELEMENTS.into_iter().zip(constructors) {
        let prototype = vm.heap.new_object(Some(parent_prototype), Kind::Ordinary);
        let constructor = vm.constructor(name, 3, function, prototype);
        vm.heap.set_prototype(constructor, Some(parent));
        let size = Value::from(element.size());
        vm.constant(constructor, "BYTES_PER_ELEMENT", size);
        vm.constant(prototype, "BYTES_PER_ELEMENT", size);
        let (constructor_slot, prototype_slot) = vm.intrinsics_mut().typed_array_of(element);
        *constructor_slot = constructor;
        *prototype_slot = prototype;
    }
}

// What the object model needs.

impl Vm {
    /// Whether a key names an element: `Some(None)` is a number that cannot be
    /// an index, such as "-1" or "1.5".
    #[inline]
    pub(crate) fn typed_array_index(&mut self, key: PropertyKey) -> Option<Option<usize>> {
        let atom = match key {
            PropertyKey::Index(index) => return Some(Some(index as usize)),
            PropertyKey::Atom(atom) => atom,
        };
        let data = &self.heap[atom];
        if data.kind != crate::heap::AtomKind::String
            || !matches!(data.text.at(0), Some(0x2D | 0x30..=0x39 | 0x49 | 0x4E))
        {
            return None;
        }
        // `CanonicalNumericIndexString`
        if data.text.is("-0") {
            return Some(None);
        }
        let text = data.text.to_string();
        let number = string_to_number(&text);
        if number_to_string(number) != text {
            return None;
        }
        Some((number >= 0.0 && number.fract() == 0.0 && number.is_finite()).then_some(number as usize))
    }

    #[inline]
    pub(crate) fn typed_array_get(&mut self, id: ObjectId, index: Option<usize>) -> Option<Value> {
        let index = index?;
        let Kind::TypedArray(view) = &self.heap[id].kind else { return None };
        if index >= self.view_length(view)? {
            return None;
        }
        let at = view.offset + index * view.element.size();
        let element = self.buffer_bytes(view.buffer)?.read(|bytes| view.element.read(bytes.get(at..)?))?;
        Some(match element {
            Element::Number(n) => Value::Number(n),
            element => self.element_value(element),
        })
    }

    /// An element that is a number. `None` if there is none, or if it is not one.
    pub(crate) fn typed_number(&self, view: &View, index: usize) -> Option<Packed> {
        self.buffer_bytes(view.buffer)?.read(|bytes| {
            let bytes = bytes.get(view.offset..)?;
            macro_rules! read {
                ($type:ty) => {{
                    const SIZE: usize = size_of::<$type>();
                    // A fixed length counts only while the buffer has room for all of it.
                    let elements = match view.length {
                        Some(length) => bytes.get(..length * SIZE)?,
                        None => bytes,
                    };
                    <$type>::from_le_bytes(*elements.get(index * SIZE..)?.first_chunk()?)
                }};
            }
            Some(Packed::number(match view.element {
                ElementType::I8 => read!(i8).into(),
                ElementType::U8 | ElementType::U8Clamped => read!(u8).into(),
                ElementType::I16 => read!(i16).into(),
                ElementType::U16 => read!(u16).into(),
                ElementType::I32 => read!(i32).into(),
                ElementType::U32 => read!(u32).into(),
                ElementType::F32 => read!(f32).into(),
                ElementType::F64 => read!(f64),
                ElementType::F16 | ElementType::I64 | ElementType::U64 => return None,
            }))
        })
    }

    /// Stores a number. Says if it did: there may be no such element, or not one
    /// that is a number.
    pub(crate) fn set_typed_number(&self, view: &View, index: usize, n: f64) -> bool {
        let Some(Buffer { bytes: Some(bytes), is_immutable: false, .. }) = self.buffer(view.buffer) else {
            return false;
        };
        let written = bytes.write(|bytes| {
            let bytes = bytes.get_mut(view.offset..)?;
            macro_rules! write {
                ($type:ty, $value:expr) => {{
                    const SIZE: usize = size_of::<$type>();
                    let elements = match view.length {
                        Some(length) => bytes.get_mut(..length * SIZE)?,
                        None => bytes,
                    };
                    let value: $type = $value;
                    *elements.get_mut(index * SIZE..)?.first_chunk_mut()? = value.to_le_bytes();
                }};
            }
            match view.element {
                ElementType::I8 | ElementType::U8 => write!(u8, to_int32(n) as u8),
                ElementType::U8Clamped => write!(u8, n.round_ties_even() as u8),
                ElementType::I16 | ElementType::U16 => write!(u16, to_int32(n) as u16),
                ElementType::I32 | ElementType::U32 => write!(i32, to_int32(n)),
                ElementType::F32 => write!(f32, n as f32),
                ElementType::F64 => write!(f64, n),
                ElementType::F16 | ElementType::I64 | ElementType::U64 => return None,
            }
            Some(())
        });
        written.is_some()
    }

    /// `TypedArraySetElement`: converts even if there is no such element.
    pub(crate) fn typed_array_set(
        &mut self,
        id: ObjectId,
        index: Option<usize>,
        value: Value,
    ) -> JsResult<()> {
        let Kind::TypedArray(view) = &self.heap[id].kind else { return Ok(()) };
        let view = **view;
        let element = self.to_element(view.element, value)?;
        if let Some(index) = index
            && self.view_length(&view).is_some_and(|length| index < length)
            && let Some(Buffer { bytes: Some(bytes), is_immutable: false, .. }) = self.buffer(view.buffer)
        {
            let (size, encoded) = (view.element.size(), view.element.encode(element));
            let at = view.offset + index * size;
            bytes.write(|bytes| {
                if let Some(place) = bytes.get_mut(at..at + size) {
                    place.copy_from_slice(&encoded[..size]);
                }
            });
        }
        Ok(())
    }

    /// The length, or `None` if the array is detached or out of bounds.
    pub(crate) fn typed_array_length(&self, id: ObjectId) -> Option<usize> {
        match &self.heap[id].kind {
            Kind::TypedArray(view) => self.view_length(view),
            _ => None,
        }
    }

    pub(crate) fn typed_array_is_immutable(&self, id: ObjectId) -> bool {
        let Kind::TypedArray(view) = &self.heap[id].kind else { return false };
        self.buffer(view.buffer).is_some_and(|b| b.is_immutable)
    }

    /// Whether the length can never change.
    pub(crate) fn typed_array_is_fixed(&self, id: ObjectId) -> bool {
        let Kind::TypedArray(view) = &self.heap[id].kind else { return true };
        let buffer = self.buffer(view.buffer);
        view.length.is_some() && buffer.is_some_and(|b| b.max_length.is_none() || b.is_shared)
    }
}

fn read_all(vm: &Vm, view: &View, length: usize) -> Vec<Element> {
    let Some(bytes) = vm.buffer_bytes(view.buffer) else { return Vec::new() };
    let bytes = bytes.borrow();
    let size = view.element.size();
    let end = (view.offset + length * size).min(bytes.len());
    let part = bytes.get(view.offset..end).unwrap_or_default();
    part.chunks_exact(size).filter_map(|chunk| view.element.read(chunk)).collect()
}

/// Writes elements from index `start` on, as far as there is room.
fn write_all(vm: &Vm, view: &View, start: usize, elements: &[Element]) {
    let Some(buffer) = vm.buffer(view.buffer).filter(|b| !b.is_immutable) else { return };
    let (Some(bytes), Some(length)) = (&buffer.bytes, vm.view_length(view)) else { return };
    let mut bytes = bytes.borrow_mut();
    let size = view.element.size();
    for (index, element) in (start..length).zip(elements) {
        let at = view.offset + index * size;
        bytes[at..at + size].copy_from_slice(&view.element.encode(*element)[..size]);
    }
}

// Creating.

fn throw_out_of_bounds<T>(vm: &mut Vm) -> JsResult<T> {
    vm.throw_type("The typed array is detached or out of bounds")
}

impl Vm {
    fn allocate_typed_array(
        &mut self,
        element: ElementType,
        length: usize,
        prototype: ObjectId,
    ) -> JsResult<ObjectId> {
        let bytes = self.zeroed(length.saturating_mul(element.size()))?;
        let buffer = self.new_array_buffer(bytes);
        let view = View { buffer, offset: 0, length: Some(length), element };
        Ok(self.heap.new_object(Some(prototype), Kind::TypedArray(Box::new(view))))
    }

    /// A new `Uint8Array` with these bytes.
    pub fn new_uint8_array(&mut self, bytes: Vec<u8>) -> ObjectId {
        self.heap.allocated += bytes.len();
        let length = Some(bytes.len());
        let buffer = self.new_array_buffer(bytes);
        let view = View { buffer, offset: 0, length, element: ElementType::U8 };
        let prototype = self.intrinsics().uint8_array_prototype;
        self.heap.new_object(Some(prototype), Kind::TypedArray(Box::new(view)))
    }

    /// A typed array over a part of a buffer, or a `DataView` for any other
    /// `kind`. The offset is in bytes, the length in elements.
    pub fn new_view(&mut self, kind: &str, buffer: ObjectId, offset: usize, length: usize) -> ObjectId {
        let element = ELEMENTS.iter().find(|(name, _)| *name == kind).map(|(_, element)| *element);
        let view = View { buffer, offset, length: Some(length), element: element.unwrap_or(ElementType::U8) };
        let (prototype, kind) = match element {
            Some(element) => {
                (default_prototype(element)(self.intrinsics()), Kind::TypedArray(Box::new(view)))
            }
            None => (self.intrinsics().data_view_prototype, Kind::DataView(Box::new(view))),
        };
        self.heap.new_object(Some(prototype), kind)
    }
}

fn from_elements(vm: &mut Vm, element: ElementType, elements: &[Element]) -> JsResult {
    let prototype = default_prototype(element)(vm.intrinsics());
    let array = vm.allocate_typed_array(element, elements.len(), prototype)?;
    if let Kind::TypedArray(view) = &vm.heap[array].kind {
        write_all(vm, view, 0, elements);
    }
    Ok(array.into())
}

fn construct(vm: &mut Vm, call: &Call, name: &str, element: ElementType) -> JsResult {
    vm.require_new(call, name)?;
    let source = call.arg(vm, 0);
    let Value::Object(object) = source else {
        let length = vm.to_index(source)?;
        let prototype = vm.prototype_for(call.new_target(), default_prototype(element))?;
        return Ok(vm.allocate_typed_array(element, length, prototype)?.into());
    };
    let prototype = vm.prototype_for(call.new_target(), default_prototype(element))?;
    if vm.buffer(object).is_some() {
        return view_buffer(vm, call, object, element, prototype);
    }
    if let Kind::TypedArray(view) = &vm.heap[object].kind {
        let view = **view;
        let Some(length) = vm.view_length(&view) else { return throw_out_of_bounds(vm) };
        let array = vm.allocate_typed_array(element, length, prototype)?;
        if view.element.is_bigint() != element.is_bigint() {
            return vm.throw_type("Cannot mix BigInt and other types");
        }
        let elements = read_all(vm, &view, length);
        if let Kind::TypedArray(target) = &vm.heap[array].kind {
            write_all(vm, target, 0, &elements);
        }
        return Ok(array.into());
    }
    let method = vm.get_method(source, vm.names.sym_iterator)?;
    let mut values = None;
    if !method.is_undefined() {
        let record = vm.iterator_from_method(source, method)?;
        let mut list = Vec::new();
        while let Some(value) = vm.iterator_step(record)? {
            vm.tick()?;
            list.push(value);
        }
        values = Some(list);
    }
    let length = match &values {
        Some(values) => values.len(),
        None => vm.length_of(object)? as usize,
    };
    let array = vm.allocate_typed_array(element, length, prototype)?;
    for index in 0..length {
        vm.tick()?;
        let value = match &values {
            Some(values) => values[index],
            None => vm.get_position(object, index as f64)?,
        };
        vm.typed_array_set(array, Some(index), value)?;
    }
    Ok(array.into())
}

/// A view on an existing buffer.
fn view_buffer(
    vm: &mut Vm,
    call: &Call,
    buffer: ObjectId,
    element: ElementType,
    prototype: ObjectId,
) -> JsResult {
    let size = element.size();
    let offset = vm.to_index(call.arg(vm, 1))?;
    if offset % size != 0 {
        return vm.throw_range(&format!("start offset of the array should be a multiple of {size}"));
    }
    let length = call.arg(vm, 2);
    let length = if length.is_undefined() { None } else { Some(vm.to_index(length)?) };
    let Some(data) = vm.buffer(buffer).filter(|b| b.bytes.is_some()) else {
        return vm.throw_type("Cannot perform Construct on a detached ArrayBuffer");
    };
    let available = data.length();
    let resizable = vm.buffer(buffer).is_some_and(|b| b.max_length.is_some());
    let length = match length {
        Some(length) => {
            if offset.saturating_add(length.saturating_mul(size)) > available {
                return vm.throw_range("Invalid typed array length");
            }
            Some(length)
        }
        None if offset > available => {
            return vm.throw_range("Start offset is outside the bounds of the buffer");
        }
        None if resizable => None,
        None if available % size != 0 => {
            return vm.throw_range(&format!("byte length of the array should be a multiple of {size}"));
        }
        None => Some((available - offset) / size),
    };
    let view = View { buffer, offset, length, element };
    Ok(vm.heap.new_object(Some(prototype), Kind::TypedArray(Box::new(view))).into())
}

/// `TypedArrayCreateFromConstructor`, with the checks a method's result needs.
fn create(vm: &mut Vm, constructor: Value, arguments: &[Value]) -> JsResult<ObjectId> {
    let result = vm.construct(constructor, arguments, constructor)?;
    let Value::Object(id) = result else { return vm.throw_type("this is not a typed array.") };
    let Kind::TypedArray(view) = &vm.heap[id].kind else {
        return vm.throw_type("this is not a typed array.");
    };
    let (length, is_immutable) =
        (vm.view_length(view), vm.buffer(view.buffer).is_some_and(|b| b.is_immutable));
    let Some(length) = length else { return throw_out_of_bounds(vm) };
    if let [Value::Number(wanted)] = arguments {
        if is_immutable {
            return vm.throw_type("The new typed array is immutable");
        }
        if (length as f64) < *wanted {
            return vm.throw_type("The new typed array is too short");
        }
    }
    Ok(id)
}

fn species_create(vm: &mut Vm, original: ObjectId, arguments: &[Value]) -> JsResult<ObjectId> {
    let Kind::TypedArray(view) = &vm.heap[original].kind else { return throw_out_of_bounds(vm) };
    let element = view.element;
    let default = *vm.intrinsics_mut().typed_array_of(element).0;
    let constructor = vm.species(original, default)?;
    let new = create(vm, constructor, arguments)?;
    if let Kind::TypedArray(view) = &vm.heap[new].kind
        && view.element.is_bigint() != element.is_bigint()
    {
        return vm.throw_type("Content type of the new typed array differs");
    }
    Ok(new)
}

fn from(vm: &mut Vm, call: &Call) -> JsResult {
    if !vm.is_constructor(call.this()) {
        let what = vm.describe(call.this());
        return vm.throw_type(&format!("{what} is not a constructor"));
    }
    let (source, function, this) = (call.arg(vm, 0), call.arg(vm, 1), call.arg(vm, 2));
    if !function.is_undefined() {
        vm.require_callable(function)?;
    }
    let method = vm.get_method(source, vm.names.sym_iterator)?;
    let mut values = None;
    let mut object = None;
    let length = if method.is_undefined() {
        let id = vm.to_object(source)?;
        object = Some(id);
        vm.length_of(id)?
    } else {
        let record = vm.iterator_from_method(source, method)?;
        let mut list = Vec::new();
        while let Some(value) = vm.iterator_step(record)? {
            vm.tick()?;
            list.push(value);
        }
        let length = list.len() as f64;
        values = Some(list);
        length
    };
    let target = create(vm, call.this(), &[Value::Number(length)])?;
    for index in 0..length as usize {
        vm.tick()?;
        let mut value = match (&values, object) {
            (Some(values), _) => values[index],
            (None, Some(object)) => vm.get_position(object, index as f64)?,
            _ => Value::Undefined,
        };
        if !function.is_undefined() {
            value = vm.call(function, this, &[value, Value::from(index)])?;
        }
        vm.set_position(target, index as f64, value)?;
    }
    Ok(target.into())
}

fn of(vm: &mut Vm, call: &Call) -> JsResult {
    if !vm.is_constructor(call.this()) {
        let what = vm.describe(call.this());
        return vm.throw_type(&format!("{what} is not a constructor"));
    }
    let target = create(vm, call.this(), &[Value::from(call.len())])?;
    for index in 0..call.len() {
        vm.set(target, index as u32, call.arg(vm, index))?;
    }
    Ok(target.into())
}

// Methods.

fn this_view(vm: &mut Vm, call: &Call) -> JsResult<(ObjectId, View)> {
    if let Value::Object(id) = call.this()
        && let Kind::TypedArray(view) = &vm.heap[id].kind
    {
        return Ok((id, **view));
    }
    vm.throw_type("this is not a typed array.")
}

/// `ValidateTypedArray`
fn valid(vm: &mut Vm, call: &Call) -> JsResult<(ObjectId, View, usize)> {
    let (id, view) = this_view(vm, call)?;
    match vm.view_length(&view) {
        Some(length) => Ok((id, view, length)),
        None => throw_out_of_bounds(vm),
    }
}

fn writable(vm: &mut Vm, call: &Call) -> JsResult<(ObjectId, View, usize)> {
    let (id, view) = this_view(vm, call)?;
    if vm.buffer(view.buffer).is_some_and(|b| b.is_immutable) {
        return vm.throw_type("The typed array is immutable");
    }
    match vm.view_length(&view) {
        Some(length) => Ok((id, view, length)),
        None => throw_out_of_bounds(vm),
    }
}

fn iterator(vm: &mut Vm, call: &Call, kind: IterationKind) -> JsResult {
    let (id, ..) = valid(vm, call)?;
    Ok(vm.new_array_iterator(id, kind))
}

fn position(found: Option<(usize, Value)>) -> Value {
    found.map_or(Value::Number(-1.0), |(index, _)| Value::from(index))
}

fn search(vm: &mut Vm, call: &Call, wanted: bool, from_end: bool) -> JsResult<Option<(usize, Value)>> {
    let (id, _, length) = valid(vm, call)?;
    let (function, this) = (call.arg(vm, 0), call.arg(vm, 1));
    vm.require_callable(function)?;
    for count in 0..length {
        vm.tick()?;
        let index = if from_end { length - 1 - count } else { count };
        let value = vm.typed_array_get(id, Some(index)).unwrap_or_default();
        let result = vm.call(function, this, &[value, Value::from(index), id.into()])?;
        if vm.to_boolean(result) == wanted {
            return Ok(Some((index, value)));
        }
    }
    Ok(None)
}

fn visit(
    vm: &mut Vm,
    call: &Call,
    body: impl FnMut(&mut Vm, usize, Value, Value) -> JsResult<()>,
) -> JsResult<()> {
    let (id, _, length) = valid(vm, call)?;
    visit_first(vm, call, id, length, body)
}

/// Like [`visit`], but the array may have changed since it had this length.
fn visit_first(
    vm: &mut Vm,
    call: &Call,
    id: ObjectId,
    length: usize,
    mut body: impl FnMut(&mut Vm, usize, Value, Value) -> JsResult<()>,
) -> JsResult<()> {
    let (function, this) = (call.arg(vm, 0), call.arg(vm, 1));
    vm.require_callable(function)?;
    for index in 0..length {
        vm.tick()?;
        let value = vm.typed_array_get(id, Some(index)).unwrap_or_default();
        let result = vm.call(function, this, &[value, Value::from(index), id.into()])?;
        body(vm, index, value, result)?;
    }
    Ok(())
}

fn filter(vm: &mut Vm, call: &Call) -> JsResult {
    let mut kept = Vec::new();
    visit(vm, call, |vm, _, value, result| {
        if vm.to_boolean(result) {
            kept.push(value);
        }
        Ok(())
    })?;
    let (id, _) = this_view(vm, call)?;
    let target = species_create(vm, id, &[Value::from(kept.len())])?;
    for (index, value) in kept.into_iter().enumerate() {
        vm.set(target, index as u32, value)?;
    }
    Ok(target.into())
}

fn reduce(vm: &mut Vm, call: &Call, from_end: bool) -> JsResult {
    let (id, _, length) = valid(vm, call)?;
    let function = call.arg(vm, 0);
    vm.require_callable(function)?;
    let mut result = (call.len() > 1).then(|| call.arg(vm, 1));
    for count in 0..length {
        vm.tick()?;
        let index = if from_end { length - 1 - count } else { count };
        let value = vm.typed_array_get(id, Some(index)).unwrap_or_default();
        result = Some(match result {
            None => value,
            Some(result) => {
                vm.call(function, Value::Undefined, &[result, value, Value::from(index), id.into()])?
            }
        });
    }
    match result {
        Some(result) => Ok(result),
        None => vm.throw_type("Reduce of empty array with no initial value"),
    }
}

fn index_of(vm: &mut Vm, call: &Call, last: bool) -> JsResult {
    let (id, _, length) = valid(vm, call)?;
    let missing = Ok(Value::Number(-1.0));
    if length == 0 {
        return missing;
    }
    let wanted = call.arg(vm, 0);
    let size = length as f64;
    let range = if last {
        let from = if call.len() > 1 { vm.to_integer(call.arg(vm, 1))? } else { size - 1.0 };
        let from = if from < 0.0 { size + from } else { from.min(size - 1.0) };
        if from < 0.0 {
            return missing;
        }
        0..from as usize + 1
    } else {
        vm.relative_index(call.arg(vm, 1), size, 0.0)? as usize..length
    };
    for count in 0..range.len() {
        vm.tick()?;
        let index = if last { range.end - 1 - count } else { range.start + count };
        if let Some(value) = vm.typed_array_get(id, Some(index))
            && vm.strict_equals(value, wanted)
        {
            return Ok(Value::from(index));
        }
    }
    missing
}

fn fill(vm: &mut Vm, call: &Call) -> JsResult {
    let (id, view, length) = writable(vm, call)?;
    let element = vm.to_element(view.element, call.arg(vm, 0))?;
    let start = vm.relative_index(call.arg(vm, 1), length as f64, 0.0)? as usize;
    let end = vm.relative_index(call.arg(vm, 2), length as f64, length as f64)? as usize;
    // The conversions may have detached or shrunk it.
    let Some(length) = vm.view_length(&view) else { return throw_out_of_bounds(vm) };
    let count = end.min(length).saturating_sub(start);
    write_all(vm, &view, start, &vec![element; count]);
    Ok(id.into())
}

fn copy_within(vm: &mut Vm, call: &Call) -> JsResult {
    let (id, view, length) = writable(vm, call)?;
    let size = length as f64;
    let to = vm.relative_index(call.arg(vm, 0), size, 0.0)? as usize;
    let from = vm.relative_index(call.arg(vm, 1), size, 0.0)? as usize;
    let end = vm.relative_index(call.arg(vm, 2), size, size)? as usize;
    let count = end.saturating_sub(from).min(length - to);
    if count == 0 {
        return Ok(id.into());
    }
    let Some(new_length) = vm.view_length(&view) else { return throw_out_of_bounds(vm) };
    let count = count.min(new_length.saturating_sub(from.max(to)));
    let size = view.element.size();
    if let Some(bytes) = vm.buffer_bytes(view.buffer) {
        let from = view.offset + from * size;
        if count > 0 {
            bytes.borrow_mut().copy_within(from..from + count * size, view.offset + to * size);
        }
    }
    Ok(id.into())
}

fn set(vm: &mut Vm, call: &Call) -> JsResult {
    let (id, view) = this_view(vm, call)?;
    if vm.buffer(view.buffer).is_some_and(|b| b.is_immutable) {
        return vm.throw_type("The typed array is immutable");
    }
    let offset = vm.to_integer(call.arg(vm, 1))?;
    if offset < 0.0 {
        return vm.throw_range("offset is out of bounds");
    }
    let Some(length) = vm.view_length(&view) else { return throw_out_of_bounds(vm) };
    let source = call.arg(vm, 0);
    if let Value::Object(source) = source
        && let Kind::TypedArray(other) = &vm.heap[source].kind
    {
        let other = **other;
        let Some(count) = vm.view_length(&other) else { return throw_out_of_bounds(vm) };
        if other.element.is_bigint() != view.element.is_bigint() {
            return vm.throw_type("Cannot mix BigInt and other types");
        }
        if count as f64 + offset > length as f64 {
            return vm.throw_range("offset is out of bounds");
        }
        copy_elements(vm, &other, 0, &view, offset as usize, count);
        return Ok(Value::Undefined);
    }
    let source = vm.to_object(source)?;
    let count = vm.length_of(source)?;
    if count + offset > length as f64 {
        return vm.throw_range("offset is out of bounds");
    }
    for index in 0..count as usize {
        vm.tick()?;
        let value = vm.get_position(source, index as f64)?;
        vm.typed_array_set(id, Some(offset as usize + index), value)?;
    }
    Ok(Value::Undefined)
}

/// Copies elements, byte by byte if both sides have the same type.
fn copy_elements(vm: &Vm, from: &View, start: usize, to: &View, at: usize, count: usize) {
    let part = View { offset: from.offset + start * from.element.size(), ..*from };
    if from.element != to.element {
        return write_all(vm, to, at, &read_all(vm, &part, count));
    }
    let size = from.element.size();
    let (Some(source), Some(target)) = (vm.buffer_bytes(from.buffer), vm.buffer_bytes(to.buffer)) else {
        return;
    };
    let bytes = source.borrow().get(part.offset..).map(|b| b[..b.len().min(count * size)].to_vec());
    let bytes = bytes.unwrap_or_default();
    let start = to.offset + at * size;
    if let Some(target) = target.borrow_mut().get_mut(start..) {
        // Byte by byte in order, as the ranges may overlap in a visible way.
        let count = bytes.len().min(target.len());
        target[..count].copy_from_slice(&bytes[..count]);
    }
}

fn slice(vm: &mut Vm, call: &Call) -> JsResult {
    let (id, view, length) = valid(vm, call)?;
    let start = vm.relative_index(call.arg(vm, 0), length as f64, 0.0)? as usize;
    let end = vm.relative_index(call.arg(vm, 1), length as f64, length as f64)? as usize;
    let count = end.saturating_sub(start);
    let target = species_create(vm, id, &[Value::from(count)])?;
    if count == 0 {
        return Ok(target.into());
    }
    let Some(length) = vm.view_length(&view) else { return throw_out_of_bounds(vm) };
    let count = end.min(length).saturating_sub(start);
    let Kind::TypedArray(target_view) = &vm.heap[target].kind else { return Ok(target.into()) };
    let target_view = **target_view;
    let count = count.min(vm.view_length(&target_view).unwrap_or(0));
    if target_view.element == view.element && target_view.buffer == view.buffer {
        // The specification copies single bytes upwards, which shows when they overlap.
        let size = view.element.size();
        if let Some(bytes) = vm.buffer_bytes(view.buffer) {
            let mut bytes = bytes.borrow_mut();
            for offset in 0..count * size {
                bytes[target_view.offset + offset] = bytes[view.offset + start * size + offset];
            }
        }
    } else {
        copy_elements(vm, &view, start, &target_view, 0, count);
    }
    Ok(target.into())
}

fn subarray(vm: &mut Vm, call: &Call) -> JsResult {
    let (id, view) = this_view(vm, call)?;
    let length = vm.view_length(&view).unwrap_or(0) as f64;
    let start = vm.relative_index(call.arg(vm, 0), length, 0.0)?;
    let end = call.arg(vm, 1);
    let offset = Value::Number(view.offset as f64 + start * view.element.size() as f64);
    if view.length.is_none() && end.is_undefined() {
        return Ok(species_create(vm, id, &[view.buffer.into(), offset])?.into());
    }
    let end = vm.relative_index(end, length, length)?;
    let count = Value::Number((end - start).max(0.0));
    Ok(species_create(vm, id, &[view.buffer.into(), offset, count])?.into())
}

fn sorted(vm: &mut Vm, view: &View, length: usize, function: Value) -> JsResult<Vec<Element>> {
    let mut elements = read_all(vm, view, length);
    if function.is_undefined() {
        // The total order of floats puts -0 before 0; NaNs of either sign go last.
        elements.sort_by(|a, b| match (a, b) {
            (Element::Number(a), Element::Number(b)) => match (a.is_nan(), b.is_nan()) {
                (false, false) => a.total_cmp(b),
                (a, b) => a.cmp(&b),
            },
            (Element::Signed(a), Element::Signed(b)) => a.cmp(b),
            (Element::Unsigned(a), Element::Unsigned(b)) => a.cmp(b),
            _ => Ordering::Equal,
        });
        return Ok(elements);
    }
    let values: Vec<Value> = elements.into_iter().map(|e| vm.element_value(e)).collect();
    let sorted = vm.sort_values(values, &mut |vm, a, b| {
        let order = vm.call(function, Value::Undefined, &[a, b])?;
        Ok(vm.to_number(order)?.partial_cmp(&0.0).unwrap_or(Ordering::Equal))
    })?;
    sorted.into_iter().map(|value| vm.to_element(view.element, value)).collect()
}

fn with(vm: &mut Vm, call: &Call) -> JsResult {
    let (_, view, length) = valid(vm, call)?;
    let index = vm.to_integer(call.arg(vm, 0))?;
    let index = if index < 0.0 { length as f64 + index } else { index };
    let value = vm.to_element(view.element, call.arg(vm, 1))?;
    if index < 0.0 || vm.view_length(&view).is_none_or(|length| index >= length as f64) {
        return vm.throw_range("Invalid typed array index");
    }
    // Elements that a conversion took away read as undefined.
    let mut elements = read_all(vm, &view, length);
    if view.element.is_bigint() && elements.len() < length {
        return vm.throw_type("Cannot convert undefined to a BigInt");
    }
    elements.resize(length, Element::Number(f64::NAN));
    if let Some(slot) = elements.get_mut(index as usize) {
        *slot = value;
    }
    from_elements(vm, view.element, &elements)
}
