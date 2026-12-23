//! <https://webassembly.github.io/spec/js-api/#memories>

use super::{Machine, address, count, state_of, throw};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_js::{JsResult, ObjectId, Tracer, Value, Vm};
use spook_wasm::{Limits, Memory, MemoryType, PAGE, Reached, limits};
use std::cell::Cell;
use std::rc::Rc;

pub struct MemoryState {
    machine: Rc<Machine>,
    pub memory: Memory,
    /// Undefined until a script asks for it.
    buffer: Cell<Value>,
}

impl State for MemoryState {
    fn trace(&self, tracer: &mut Tracer) {
        self.machine.trace(Reached::Memory(self.memory), tracer);
        tracer.value(self.buffer.get());
    }
}

/// The object for a memory, always the same one.
pub fn object(cx: &mut Cx, memory: Memory) -> JsResult {
    let machine = cx.world.wasm.clone();
    let reached = Reached::Memory(memory);
    if let Some(object) = machine.object(cx.vm, reached) {
        return Ok(object);
    }
    let state = MemoryState { machine: machine.clone(), memory, buffer: Cell::default() };
    let object = cx.create("Memory", state)?;
    machine.set_object(reached, object);
    Ok(object)
}

impl MemoryState {
    fn ty(&self) -> MemoryType {
        self.machine.store.borrow().memory_type(self.memory)
    }

    fn new_buffer(&self, vm: &mut Vm, max_length: Option<usize>) -> Value {
        let bytes = Rc::clone(self.machine.store.borrow().memory_bytes(self.memory));
        let is_shared = self.ty().is_shared;
        let buffer = vm.new_buffer_over(bytes, max_length, is_shared);
        if is_shared {
            // <https://webassembly.github.io/threads/js-api/#create-a-fixed-length-memory-buffer>
            _ = vm.prevent_extensions(buffer);
        }
        self.buffer.set(buffer.into());
        buffer.into()
    }

    fn buffer(&self, vm: &mut Vm) -> Value {
        match self.buffer.get() {
            Value::Undefined => self.new_buffer(vm, None),
            buffer => buffer,
        }
    }

    fn known_buffer(&self) -> Option<ObjectId> {
        self.buffer.get().as_object()
    }

    fn is_resizable(&self, vm: &Vm) -> bool {
        self.known_buffer().is_some_and(|buffer| vm.is_resizable_buffer(buffer))
    }

    /// Takes the memory away from the buffer that scripts have.
    fn drop_buffer(&self, vm: &mut Vm) {
        if let Some(buffer) = self.known_buffer().filter(|_| !self.ty().is_shared) {
            vm.detach_array_buffer(buffer);
        }
        self.buffer.set(Value::Undefined);
    }

    /// <https://webassembly.github.io/spec/js-api/#refresh-the-memory-buffer>
    fn refresh(&self, vm: &mut Vm) {
        // One that is resizable has the new length already.
        if !self.is_resizable(vm) {
            self.drop_buffer(vm);
        }
    }

    /// <https://webassembly.github.io/spec/js-api/#grow-the-memory-buffer>
    fn grow(&self, vm: &mut Vm, delta: u64) -> JsResult<u64> {
        let grow = || self.machine.store.borrow_mut().grow_memory(self.memory, delta);
        let old = grow().or_else(|| {
            // Garbage may have what is missing.
            let limits = self.ty().limits;
            let is_allowed = limits
                .min
                .checked_add(delta)
                .is_some_and(|new| new <= limits.max.unwrap_or(limits::MEMORY_32));
            if is_allowed {
                vm.collect_garbage();
            }
            grow().filter(|_| is_allowed)
        });
        let Some(old) = old else { return vm.throw_range("The memory cannot grow by that much") };
        refresh_grown(vm, &self.machine);
        Ok(old)
    }
}

/// Gives scripts new buffers for memories that grew.
pub fn refresh_grown(vm: &mut Vm, machine: &Rc<Machine>) {
    let grown = machine.store.borrow_mut().take_grown();
    for memory in grown {
        let object = machine.objects.borrow().get(&Reached::Memory(memory)).copied();
        if let Some(state) = object.and_then(|object| state_of::<MemoryState>(vm, object.into())) {
            state.refresh(vm);
        }
    }
}

/// What happens as a script resizes a buffer of a memory:
/// <https://webassembly.github.io/spec/js-api/#abstract-opdef-hostresizearraybuffer>
pub fn resize(vm: &mut Vm, buffer: ObjectId, length: usize) -> JsResult<()> {
    let Some(world) = world_of(vm) else { return Ok(()) };
    let machine = &world.wasm;
    let objects: Vec<ObjectId> = machine.objects.borrow().values().copied().collect();
    let states = objects.into_iter().filter_map(|object| state_of::<MemoryState>(vm, object.into()));
    let state = states.into_iter().find(|state| state.known_buffer() == Some(buffer));
    let Some(state) = state else { return vm.throw_type("The buffer has no memory any more") };
    let current = state.ty().limits.min * PAGE;
    match (length as u64).checked_sub(current) {
        Some(delta) if delta.is_multiple_of(PAGE) => state.grow(vm, delta / PAGE).map(|_| ()),
        _ => vm.throw_range("Memories only grow, and by whole pages"),
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let descriptor = address::descriptor(cx)?;
    let is_64 = address::is_64(cx, descriptor)?;
    let Limits { min, max } = address::limits(cx, descriptor, is_64)?;
    let is_shared = cx.member_bool(Some(descriptor), "shared")?;
    if is_shared && max.is_none() {
        return cx.type_error("A shared memory needs a maximum");
    }
    let most = if is_64 { limits::MEMORY_64 } else { limits::MEMORY_32 };
    if max.unwrap_or(min) < min || max.unwrap_or(min) > most {
        return cx.vm.throw_range("The memory cannot be that large");
    }
    let machine = cx.world.wasm.clone();
    let ty = MemoryType { limits: Limits { min, max }, is_64, is_shared };
    let make = || machine.store.borrow_mut().new_memory(ty);
    let memory = make().or_else(|| {
        cx.vm.collect_garbage();
        make()
    });
    let Some(memory) = memory else {
        return throw(cx.vm, "RangeError", "There is not enough memory");
    };
    count(cx.vm, (min * PAGE) as usize);
    machine.scope(|| {
        // Looking for the prototype may run a script.
        machine.hold(Reached::Memory(memory));
        let state = MemoryState { machine: machine.clone(), memory, buffer: Cell::default() };
        let object = cx.construct(state)?;
        machine.set_object(Reached::Memory(memory), object);
        Ok(object)
    })
}

pub const MEMORY: Interface =
    interface("Memory").in_namespace("WebAssembly").constructor(1, construct).members(&[
        Method("grow", 1, |cx| {
            let state = cx.state::<MemoryState>()?;
            let is_64 = state.ty().is_64;
            let delta = address::read(cx, cx.arg(0), is_64)?;
            let old = state.grow(cx.vm, delta)?;
            count(cx.vm, delta.saturating_mul(PAGE) as usize);
            Ok(address::write(cx.vm, old, is_64))
        }),
        Method("toFixedLengthBuffer", 0, |cx| {
            let state = cx.state::<MemoryState>()?;
            if state.is_resizable(cx.vm) {
                state.drop_buffer(cx.vm);
            }
            Ok(state.buffer(cx.vm))
        }),
        Method("toResizableBuffer", 0, |cx| {
            let state = cx.state::<MemoryState>()?;
            let Some(max) = state.ty().limits.max else {
                return cx.type_error("The memory has no maximum");
            };
            if state.is_resizable(cx.vm) {
                return Ok(state.buffer.get());
            }
            state.drop_buffer(cx.vm);
            Ok(state.new_buffer(cx.vm, Some(max.saturating_mul(PAGE) as usize)))
        }),
        // <https://github.com/WebAssembly/js-types>
        Method("type", 0, |cx| {
            let ty = cx.state::<MemoryState>()?.ty();
            let object = address::limits_object(cx, ty.limits, ty.is_64);
            cx.put(object, "shared", ty.is_shared.into());
            Ok(object.into())
        }),
        Get("buffer", |cx| Ok(cx.state::<MemoryState>()?.buffer(cx.vm))),
    ]);
