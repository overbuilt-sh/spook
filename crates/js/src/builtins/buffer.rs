//! `ArrayBuffer`, `SharedArrayBuffer`, `DataView`, and reading and writing
//! numbers in their bytes.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use num_bigint::BigInt;

use super::*;
use crate::heap::{Buffer, ElementType, Memory, SharedMemory, View};
use crate::numeric::{f16_to_f64, f64_to_f16, to_int32};

pub(super) fn set_up(vm: &mut Vm) {
    set_up_array_buffer(vm);
    set_up_shared_array_buffer(vm);
    set_up_data_view(vm);
}

/// The largest buffer, far below where the length of a `Vec` would overflow.
const MAX_BYTES: usize = 1 << 33;

/// A number on its way into or out of a buffer.
#[derive(Clone, Copy, Debug)]
pub(super) enum Element {
    Number(f64),
    Signed(i64),
    Unsigned(u64),
}

impl ElementType {
    pub fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 | Self::U8Clamped => 1,
            Self::I16 | Self::U16 | Self::F16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 | Self::I64 | Self::U64 => 8,
        }
    }

    pub fn constructor_name(self) -> &'static str {
        super::typed_array::ELEMENTS.iter().find(|(_, e)| *e == self).map_or("Uint8Array", |(name, _)| name)
    }

    pub fn is_bigint(self) -> bool {
        matches!(self, Self::I64 | Self::U64)
    }

    /// Reads the element at the start of `bytes`, which are little-endian.
    #[inline]
    pub(super) fn read(self, bytes: &[u8]) -> Option<Element> {
        macro_rules! read {
            ($type:ty) => {
                <$type>::from_le_bytes(*bytes.first_chunk()?)
            };
        }
        Some(match self {
            Self::I8 => Element::Number(f64::from(read!(i8))),
            Self::U8 | Self::U8Clamped => Element::Number(f64::from(read!(u8))),
            Self::I16 => Element::Number(f64::from(read!(i16))),
            Self::U16 => Element::Number(f64::from(read!(u16))),
            Self::I32 => Element::Number(f64::from(read!(i32))),
            Self::U32 => Element::Number(f64::from(read!(u32))),
            Self::F16 => Element::Number(f16_to_f64(read!(u16))),
            Self::F32 => Element::Number(f64::from(read!(f32))),
            Self::F64 => Element::Number(read!(f64)),
            Self::I64 => Element::Signed(read!(i64)),
            Self::U64 => Element::Unsigned(read!(u64)),
        })
    }

    /// The little-endian bytes of an element, of which `size` count.
    #[inline]
    pub(super) fn encode(self, element: Element) -> [u8; 8] {
        let n = match element {
            Element::Number(n) => n,
            Element::Signed(n) => return n.to_le_bytes(),
            Element::Unsigned(n) => return n.to_le_bytes(),
        };
        let bits = match self {
            Self::U8Clamped => u64::from(n.round_ties_even() as u8),
            Self::F16 => u64::from(f64_to_f16(n)),
            Self::F32 => u64::from((n as f32).to_bits()),
            Self::F64 => n.to_bits(),
            _ => to_int32(n) as u64,
        };
        bits.to_le_bytes()
    }
}

impl Vm {
    pub(super) fn element_value(&mut self, element: Element) -> Value {
        match element {
            Element::Number(n) => Value::Number(n),
            Element::Signed(n) => self.heap.new_bigint(BigInt::from(n)),
            Element::Unsigned(n) => self.heap.new_bigint(BigInt::from(n)),
        }
    }

    /// Converts a value to what can be stored as an element type.
    pub(super) fn to_element(&mut self, element: ElementType, value: Value) -> JsResult<Element> {
        if element.is_bigint() {
            let wrapped = crate::vm::wrap_bigint(&self.to_bigint(value)?, 64, false);
            return Ok(Element::Unsigned(u64::try_from(&wrapped).unwrap_or(0)));
        }
        Ok(Element::Number(self.to_number(value)?))
    }

    pub(super) fn buffer(&self, id: ObjectId) -> Option<&Buffer> {
        match &self.heap[id].kind {
            Kind::ArrayBuffer(buffer) => Some(buffer),
            _ => None,
        }
    }

    pub(super) fn buffer_mut(&mut self, id: ObjectId) -> Option<&mut Buffer> {
        match &mut self.heap[id].kind {
            Kind::ArrayBuffer(buffer) => Some(buffer),
            _ => None,
        }
    }

    /// The memory of a buffer, unless it is detached.
    pub(super) fn buffer_bytes(&self, id: ObjectId) -> Option<&Memory> {
        self.buffer(id)?.bytes.as_ref()
    }

    /// The current length of a view in elements, or `None` if it is detached
    /// or reaches beyond its buffer.
    #[inline]
    pub(super) fn view_length(&self, view: &View) -> Option<usize> {
        let available = self.buffer_bytes(view.buffer)?.size().checked_sub(view.offset)?;
        match view.length {
            Some(length) => (length * view.element.size() <= available).then_some(length),
            None => Some(available / view.element.size()),
        }
    }

    /// Memory for a buffer, if the limits allow it.
    pub fn zeroed(&mut self, length: usize) -> JsResult<Vec<u8>> {
        let mut bytes = Vec::new();
        if length > MAX_BYTES.min(self.limits.heap_bytes) || bytes.try_reserve_exact(length).is_err() {
            return self.throw_range("Array buffer allocation failed");
        }
        bytes.resize(length, 0);
        self.heap.allocated += length;
        Ok(bytes)
    }

    /// An `ArrayBuffer` with these bytes.
    /// Makes sure that the memory of a new typed array stays as it is.
    pub(crate) fn make_buffer_immutable(&mut self, array: ObjectId) {
        if let Kind::TypedArray(view) = &self.heap[array].kind {
            let buffer = view.buffer;
            if let Kind::ArrayBuffer(buffer) = &mut self.heap[buffer].kind {
                buffer.is_immutable = true;
            }
        }
    }

    pub fn new_array_buffer(&mut self, bytes: Vec<u8>) -> ObjectId {
        let prototype = self.intrinsics().array_buffer_prototype;
        self.heap.new_object(Some(prototype), new_buffer(bytes))
    }

    /// How long scripts can make an `ArrayBuffer`, if they can resize it.
    pub fn max_length_of(&self, buffer: ObjectId) -> Option<usize> {
        self.buffer(buffer)?.max_length
    }

    /// Lets scripts resize an `ArrayBuffer`, which nobody has used yet.
    pub fn make_resizable(&mut self, buffer: ObjectId, max_length: usize) {
        if let Some(buffer) = self.buffer_mut(buffer) {
            buffer.max_length = Some(max_length);
        }
    }

    /// Whether a view reaches beyond its buffer, as that became shorter.
    pub fn is_out_of_bounds(&self, view: ObjectId) -> bool {
        match &self.heap[view].kind {
            Kind::TypedArray(view) | Kind::DataView(view) => self.view_length(view).is_none(),
            _ => false,
        }
    }

    /// The memory of a `SharedArrayBuffer`, to give to other threads.
    pub fn shared_memory(&self, value: Value) -> Option<Arc<SharedMemory>> {
        match self.buffer_bytes(value.as_object()?)? {
            Memory::Shared(memory) => Some(Arc::clone(memory)),
            Memory::Local(_) => None,
        }
    }

    /// A `SharedArrayBuffer` over memory that may come from another thread.
    pub fn new_shared_array_buffer(&mut self, memory: Arc<SharedMemory>) -> ObjectId {
        let prototype = self.intrinsics().shared_array_buffer_prototype;
        self.heap.new_object(Some(prototype), new_shared_buffer(memory))
    }
}

fn new_shared_buffer(memory: Arc<SharedMemory>) -> Kind {
    Kind::ArrayBuffer(Box::new(Buffer {
        max_length: memory.max_length,
        bytes: Some(Memory::Shared(memory)),
        fixed_length: None,
        is_shared: true,
        is_immutable: false,
        is_pinned: false,
    }))
}

fn new_buffer(bytes: Vec<u8>) -> Kind {
    Kind::ArrayBuffer(Box::new(Buffer {
        bytes: Some(Memory::Local(Rc::new(RefCell::new(bytes)))),
        max_length: None,
        fixed_length: None,
        is_shared: false,
        is_immutable: false,
        is_pinned: false,
    }))
}

fn construct(vm: &mut Vm, call: &Call, is_shared: bool) -> JsResult {
    vm.require_new(call, if is_shared { "SharedArrayBuffer" } else { "ArrayBuffer" })?;
    let length = vm.to_index(call.arg(vm, 0))?;
    let mut max_length = None;
    if let Value::Object(options) = call.arg(vm, 1) {
        let max = vm.get(options, vm.names.max_byte_length)?;
        if !max.is_undefined() {
            max_length = Some(vm.to_index(max)?);
        }
    }
    if max_length.is_some_and(|max| length > max) {
        return vm.throw_range("Invalid array buffer max length");
    }
    let default: fn(&crate::vm::Intrinsics) -> ObjectId =
        if is_shared { |i| i.shared_array_buffer_prototype } else { |i| i.array_buffer_prototype };
    let prototype = vm.prototype_for(call.new_target(), default)?;
    if max_length.is_some_and(|max| max > MAX_BYTES) {
        return vm.throw_range("Invalid array buffer max length");
    }
    let bytes = vm.zeroed(length)?;
    if is_shared {
        let memory = Arc::new(SharedMemory::new(bytes, max_length));
        return Ok(vm.heap.new_object(Some(prototype), new_shared_buffer(memory)).into());
    }
    let object = vm.heap.new_object(Some(prototype), new_buffer(bytes));
    if let Some(buffer) = vm.buffer_mut(object) {
        buffer.max_length = max_length;
    }
    Ok(object.into())
}

fn this_buffer(vm: &mut Vm, this: Value, is_shared: bool) -> JsResult<ObjectId> {
    if let Value::Object(id) = this
        && vm.buffer(id).is_some_and(|b| b.is_shared == is_shared)
    {
        return Ok(id);
    }
    let name = if is_shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
    vm.wrong_receiver(&format!("{name}.prototype method"), this)
}

fn byte_length(vm: &Vm, id: ObjectId) -> usize {
    vm.buffer(id).map_or(0, Buffer::length)
}

fn throw_detached<T>(vm: &mut Vm) -> JsResult<T> {
    vm.throw_type("Cannot perform the operation on a detached ArrayBuffer")
}

fn set_up_array_buffer(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let constructor = vm.constructor("ArrayBuffer", 1, |vm, call| construct(vm, call, false), prototype);
    vm.species_getter(constructor);
    vm.methods(
        constructor,
        &[("isView", 1, |vm, call| {
            let is_view = matches!(call.arg(vm, 0), Value::Object(id)
            if matches!(vm.heap[id].kind, Kind::TypedArray(_) | Kind::DataView(_)));
            Ok(is_view.into())
        })],
    );
    let getters: [(&'static str, Native); 5] = [
        ("byteLength", |vm, call| {
            let id = this_buffer(vm, call.this(), false)?;
            Ok(Value::from(byte_length(vm, id)))
        }),
        ("detached", |vm, call| {
            let id = this_buffer(vm, call.this(), false)?;
            Ok(vm.buffer_bytes(id).is_none().into())
        }),
        ("immutable", |vm, call| {
            let id = this_buffer(vm, call.this(), false)?;
            Ok(vm.buffer(id).is_some_and(|b| b.is_immutable).into())
        }),
        ("maxByteLength", |vm, call| {
            let id = this_buffer(vm, call.this(), false)?;
            let length = byte_length(vm, id);
            let max = vm.buffer(id).filter(|b| b.bytes.is_some()).and_then(|b| b.max_length);
            Ok(Value::from(max.unwrap_or(length)))
        }),
        ("resizable", |vm, call| {
            let id = this_buffer(vm, call.this(), false)?;
            Ok(vm.buffer(id).is_some_and(|b| b.max_length.is_some()).into())
        }),
    ];
    for (name, function) in getters {
        vm.getter(prototype, name, function);
    }
    vm.methods(
        prototype,
        &[
            ("resize", 1, |vm, call| {
                let id = this_buffer(vm, call.this(), false)?;
                let Some(max) = vm.buffer(id).and_then(|b| b.max_length) else {
                    return vm.throw_type("The ArrayBuffer is not resizable");
                };
                let length = vm.to_index(call.arg(vm, 0))?;
                if vm.buffer_bytes(id).is_none() {
                    return throw_detached(vm);
                }
                if length > max {
                    return vm.throw_range("The new length is beyond the maximum");
                }
                resize(vm, id, length)?;
                Ok(Value::Undefined)
            }),
            ("slice", 2, |vm, call| slice(vm, call, false)),
            ("sliceToImmutable", 2, slice_to_immutable),
            ("transfer", 0, |vm, call| transfer(vm, call, Transfer::Same)),
            ("transferToFixedLength", 0, |vm, call| transfer(vm, call, Transfer::Fixed)),
            ("transferToImmutable", 0, |vm, call| transfer(vm, call, Transfer::Immutable)),
        ],
    );
    vm.tag(prototype, "ArrayBuffer");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.array_buffer = constructor;
    intrinsics.array_buffer_prototype = prototype;
}

fn set_up_shared_array_buffer(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let constructor = vm.constructor("SharedArrayBuffer", 1, |vm, call| construct(vm, call, true), prototype);
    vm.species_getter(constructor);
    vm.getter(prototype, "byteLength", |vm, call| {
        let id = this_buffer(vm, call.this(), true)?;
        Ok(Value::from(byte_length(vm, id)))
    });
    vm.getter(prototype, "growable", |vm, call| {
        let id = this_buffer(vm, call.this(), true)?;
        Ok(vm.buffer(id).is_some_and(|b| b.max_length.is_some()).into())
    });
    vm.getter(prototype, "maxByteLength", |vm, call| {
        let id = this_buffer(vm, call.this(), true)?;
        let length = byte_length(vm, id);
        Ok(Value::from(vm.buffer(id).and_then(|b| b.max_length).unwrap_or(length)))
    });
    vm.methods(
        prototype,
        &[
            ("grow", 1, |vm, call| {
                let id = this_buffer(vm, call.this(), true)?;
                let Some(max) = vm.buffer(id).and_then(|b| b.max_length) else {
                    return vm.throw_type("The SharedArrayBuffer is not growable");
                };
                let length = vm.to_index(call.arg(vm, 0))?;
                if length > max || length < byte_length(vm, id) {
                    return vm.throw_range("Invalid new length");
                }
                resize(vm, id, length)?;
                Ok(Value::Undefined)
            }),
            ("slice", 2, |vm, call| slice(vm, call, true)),
        ],
    );
    vm.tag(prototype, "SharedArrayBuffer");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.shared_array_buffer = constructor;
    intrinsics.shared_array_buffer_prototype = prototype;
}

fn resize(vm: &mut Vm, id: ObjectId, length: usize) -> JsResult<()> {
    if let (true, Some(resize)) = (vm.buffer(id).is_some_and(|b| b.is_pinned), vm.resizer) {
        return resize(vm, id, length);
    }
    let current = byte_length(vm, id);
    if length > current {
        // Checks the limits.
        vm.zeroed(length - current)?;
    }
    let is_shared = vm.buffer(id).is_some_and(|b| b.is_shared);
    if let Some(bytes) = vm.buffer_bytes(id) {
        let mut bytes = bytes.borrow_mut();
        // Another thread may have been faster.
        if !(is_shared && length < bytes.len()) {
            bytes.resize(length, 0);
            return Ok(());
        }
    }
    if is_shared { vm.throw_range("A SharedArrayBuffer cannot shrink") } else { Ok(()) }
}

fn slice(vm: &mut Vm, call: &Call, is_shared: bool) -> JsResult {
    let id = this_buffer(vm, call.this(), is_shared)?;
    if vm.buffer_bytes(id).is_none() {
        return throw_detached(vm);
    }
    let length = byte_length(vm, id) as f64;
    let start = vm.relative_index(call.arg(vm, 0), length, 0.0)? as usize;
    let end = vm.relative_index(call.arg(vm, 1), length, length)? as usize;
    let count = end.saturating_sub(start);
    let intrinsics = vm.intrinsics();
    let default = if is_shared { intrinsics.shared_array_buffer } else { intrinsics.array_buffer };
    let constructor = vm.species(id, default)?;
    let new = vm.construct(constructor, &[Value::from(count)], constructor)?;
    let new = this_buffer(vm, new, is_shared)?;
    if vm.buffer_bytes(new).is_none() {
        return throw_detached(vm);
    }
    if new == id {
        return vm.throw_type("The species constructor returned the same buffer");
    }
    if byte_length(vm, new) < count {
        return vm.throw_type("The species constructor returned a buffer that is too small");
    }
    if vm.buffer(new).is_some_and(|b| b.is_immutable) {
        return vm.throw_type("The species constructor returned an immutable buffer");
    }
    let Some(bytes) = vm.buffer_bytes(id) else { return throw_detached(vm) };
    let part: Vec<u8> = {
        let bytes = bytes.borrow();
        let start = start.min(bytes.len());
        bytes[start..(start + count).min(bytes.len())].to_vec()
    };
    if let Some(target) = vm.buffer_bytes(new) {
        target.borrow_mut()[..part.len()].copy_from_slice(&part);
    }
    Ok(new.into())
}

fn slice_to_immutable(vm: &mut Vm, call: &Call) -> JsResult {
    let id = this_buffer(vm, call.this(), false)?;
    if vm.buffer_bytes(id).is_none() {
        return throw_detached(vm);
    }
    let length = byte_length(vm, id) as f64;
    let start = vm.relative_index(call.arg(vm, 0), length, 0.0)? as usize;
    let end = vm.relative_index(call.arg(vm, 1), length, length)?.max(start as f64) as usize;
    let Some(bytes) = vm.buffer_bytes(id) else { return throw_detached(vm) };
    let Some(part) = bytes.borrow().get(start..end).map(<[u8]>::to_vec) else {
        return vm.throw_range("The buffer was resized");
    };
    let new = vm.new_array_buffer(part);
    if let Some(buffer) = vm.buffer_mut(new) {
        buffer.is_immutable = true;
    }
    Ok(new.into())
}

#[derive(PartialEq, Eq)]
enum Transfer {
    Same,
    Fixed,
    Immutable,
}

fn transfer(vm: &mut Vm, call: &Call, how: Transfer) -> JsResult {
    let id = this_buffer(vm, call.this(), false)?;
    let length = call.arg(vm, 0);
    let length = if length.is_undefined() { byte_length(vm, id) } else { vm.to_index(length)? };
    let Some(buffer) = vm.buffer(id) else { return throw_detached(vm) };
    let max_length = buffer.max_length.filter(|_| how == Transfer::Same);
    let (is_immutable, is_pinned) = (buffer.is_immutable, buffer.is_pinned);
    if buffer.bytes.is_none() {
        return throw_detached(vm);
    }
    if is_immutable || is_pinned {
        return vm.throw_type("The ArrayBuffer cannot be detached");
    }
    if max_length.is_some_and(|max| length > max) {
        return vm.throw_range("The new length is beyond the maximum");
    }
    resize(vm, id, length)?;
    let bytes = vm.detach(id);
    let new = vm.new_array_buffer(Vec::new());
    if let Some(buffer) = vm.buffer_mut(new) {
        buffer.bytes = bytes;
        buffer.max_length = max_length;
        buffer.is_immutable = how == Transfer::Immutable;
    }
    Ok(new.into())
}

impl Vm {
    /// Takes the memory away from an `ArrayBuffer`.
    pub(crate) fn detach(&mut self, id: ObjectId) -> Option<Memory> {
        self.buffer_mut(id)?.bytes.take()
    }
}

// DataView.

fn data_view(vm: &mut Vm, this: Value) -> JsResult<View> {
    if let Value::Object(id) = this
        && let Kind::DataView(view) = &vm.heap[id].kind
    {
        return Ok(**view);
    }
    vm.wrong_receiver("DataView.prototype method", this)
}

fn data_view_length(vm: &mut Vm, view: &View) -> JsResult<usize> {
    match vm.view_length(view) {
        Some(length) => Ok(length),
        None => vm.throw_type("The DataView is detached or out of bounds"),
    }
}

fn set_up_data_view(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let constructor = vm.constructor("DataView", 1, construct_data_view, prototype);
    vm.getter(prototype, "buffer", |vm, call| Ok(data_view(vm, call.this())?.buffer.into()));
    vm.getter(prototype, "byteLength", |vm, call| {
        let view = data_view(vm, call.this())?;
        Ok(Value::from(vm.view_length(&view).unwrap_or(0)))
    });
    vm.getter(prototype, "byteOffset", |vm, call| {
        let view = data_view(vm, call.this())?;
        Ok(Value::from(if vm.view_length(&view).is_some() { view.offset } else { 0 }))
    });
    macro_rules! accessors {
        ($($get:literal $set:literal $element:ident;)*) => {
            &[$(
                ($get, 1, |vm, call| get_view_value(vm, call, ElementType::$element)),
                ($set, 2, |vm, call| set_view_value(vm, call, ElementType::$element)),
            )*]
        };
    }
    vm.methods(
        prototype,
        accessors! {
            "getBigInt64" "setBigInt64" I64; "getBigUint64" "setBigUint64" U64; "getFloat16" "setFloat16" F16;
            "getFloat32" "setFloat32" F32; "getFloat64" "setFloat64" F64; "getInt8" "setInt8" I8;
            "getInt16" "setInt16" I16; "getInt32" "setInt32" I32; "getUint8" "setUint8" U8;
            "getUint16" "setUint16" U16; "getUint32" "setUint32" U32;
        },
    );
    vm.tag(prototype, "DataView");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.data_view = constructor;
    intrinsics.data_view_prototype = prototype;
}

fn construct_data_view(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "DataView")?;
    let buffer = match call.arg(vm, 0) {
        Value::Object(id) if vm.buffer(id).is_some() => id,
        _ => return vm.throw_type("First argument to DataView constructor must be an ArrayBuffer"),
    };
    let offset = vm.to_index(call.arg(vm, 1))?;
    if vm.buffer_bytes(buffer).is_none() {
        return throw_detached(vm);
    }
    let available = byte_length(vm, buffer);
    if offset > available {
        return vm.throw_range("Start offset is outside the bounds of the buffer");
    }
    let length = call.arg(vm, 2);
    let resizable = vm.buffer(buffer).is_some_and(|b| b.max_length.is_some());
    let length = if length.is_undefined() {
        if resizable { None } else { Some(available - offset) }
    } else {
        let length = vm.to_index(length)?;
        if offset.saturating_add(length) > available {
            return vm.throw_range("Invalid DataView length");
        }
        Some(length)
    };
    let prototype = vm.prototype_for(call.new_target(), |i| i.data_view_prototype)?;
    let view = View { buffer, offset, length, element: ElementType::U8 };
    // Finding the prototype may have run a script.
    if vm.buffer_bytes(buffer).is_none() {
        return throw_detached(vm);
    }
    if vm.view_length(&view).is_none() {
        return vm.throw_range("Invalid DataView length");
    }
    Ok(vm.heap.new_object(Some(prototype), Kind::DataView(Box::new(view))).into())
}

/// Where in the buffer the element at `index` of the view is.
fn view_position(vm: &mut Vm, view: &View, index: usize, element: ElementType) -> JsResult<usize> {
    let length = data_view_length(vm, view)?;
    if index.saturating_add(element.size()) > length {
        return vm.throw_range("Offset is outside the bounds of the DataView");
    }
    Ok(view.offset + index)
}

fn get_view_value(vm: &mut Vm, call: &Call, element: ElementType) -> JsResult {
    let view = data_view(vm, call.this())?;
    let index = vm.to_index(call.arg(vm, 0))?;
    let little_endian = vm.to_boolean(call.arg(vm, 1));
    let at = view_position(vm, &view, index, element)?;
    let mut bytes = [0; 8];
    let part = &mut bytes[..element.size()];
    if let Some(buffer) = vm.buffer_bytes(view.buffer) {
        part.copy_from_slice(&buffer.borrow()[at..at + element.size()]);
    }
    if !little_endian {
        part.reverse();
    }
    let value = element.read(&bytes).unwrap_or(Element::Number(0.0));
    Ok(vm.element_value(value))
}

fn set_view_value(vm: &mut Vm, call: &Call, element: ElementType) -> JsResult {
    let view = data_view(vm, call.this())?;
    if vm.buffer(view.buffer).is_some_and(|b| b.is_immutable) {
        return vm.throw_type("The ArrayBuffer is immutable");
    }
    let index = vm.to_index(call.arg(vm, 0))?;
    let value = vm.to_element(element, call.arg(vm, 1))?;
    let little_endian = vm.to_boolean(call.arg(vm, 2));
    let at = view_position(vm, &view, index, element)?;
    let mut bytes = element.encode(value);
    let part = &mut bytes[..element.size()];
    if !little_endian {
        part.reverse();
    }
    if let Some(buffer) = vm.buffer_bytes(view.buffer) {
        buffer.borrow_mut()[at..at + element.size()].copy_from_slice(part);
    }
    Ok(Value::Undefined)
}
