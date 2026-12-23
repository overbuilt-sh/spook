//! `Atomics`. A runtime has a single thread, so the operations are ordinary
//! ones, and nothing could wake a thread that blocks in `wait`.

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::buffer::Element;
use super::*;
use crate::heap::{ElementType, View};

pub(super) fn set_up(vm: &mut Vm) {
    let atomics = vm.new_object();
    vm.methods(
        atomics,
        &[
            ("add", 3, |vm, call| update(vm, call, u64::wrapping_add)),
            ("and", 3, |vm, call| update(vm, call, |a, b| a & b)),
            ("compareExchange", 4, compare_exchange),
            ("exchange", 3, |vm, call| update(vm, call, |_, b| b)),
            ("isLockFree", 1, |vm, call| {
                let size = vm.to_integer(call.arg(vm, 0))?;
                Ok([1.0, 2.0, 4.0, 8.0].contains(&size).into())
            }),
            ("load", 2, |vm, call| {
                let (view, index) = position(vm, call, false, false)?;
                revalidate(vm, &view, index)?;
                let bits = read(vm, &view, index);
                Ok(value_of(vm, view.element, bits))
            }),
            ("notify", 3, notify),
            ("or", 3, |vm, call| update(vm, call, |a, b| a | b)),
            ("pause", 0, |vm, call| {
                let count = call.arg(vm, 0);
                if !count.is_undefined()
                    && !count.as_number().is_some_and(|n| n.is_finite() && n.fract() == 0.0)
                {
                    return vm.throw_type("Atomics.pause needs an integer");
                }
                Ok(Value::Undefined)
            }),
            ("store", 3, |vm, call| {
                let (view, index) = position(vm, call, false, true)?;
                let value = call.arg(vm, 2);
                let (value, element) = if view.element.is_bigint() {
                    let value = vm.to_bigint(value)?;
                    let value = vm.heap.new_bigint(value);
                    (value, vm.to_element(view.element, value)?)
                } else {
                    let value = Value::Number(vm.to_integer(value)?);
                    (value, vm.to_element(view.element, value)?)
                };
                revalidate(vm, &view, index)?;
                write(vm, &view, index, view.element.encode(element));
                Ok(value)
            }),
            ("sub", 3, |vm, call| update(vm, call, u64::wrapping_sub)),
            ("wait", 4, |vm, call| wait(vm, call, false)),
            ("waitAsync", 4, |vm, call| wait(vm, call, true)),
            ("xor", 3, |vm, call| update(vm, call, |a, b| a ^ b)),
        ],
    );
    vm.tag(atomics, "Atomics");
    vm.define_global("Atomics", atomics.into());
    vm.intrinsics_mut().atomics = atomics;
}

/// `ValidateIntegerTypedArray` and `ValidateAtomicAccess`
fn position(vm: &mut Vm, call: &Call, waitable: bool, writes: bool) -> JsResult<(View, usize)> {
    use ElementType::{F16, F32, F64, I32, I64, U8Clamped};
    let view = match call.arg(vm, 0) {
        Value::Object(id) if let Kind::TypedArray(view) = &vm.heap[id].kind => **view,
        _ => return vm.throw_type("Atomics operations need an integer typed array"),
    };
    let is_allowed = if waitable {
        matches!(view.element, I32 | I64)
    } else {
        !matches!(view.element, F16 | F32 | F64 | U8Clamped)
    };
    if !is_allowed {
        return vm.throw_type("Atomics operations need an integer typed array");
    }
    if writes && vm.buffer(view.buffer).is_some_and(|b| b.is_immutable) {
        return vm.throw_type("The typed array is immutable");
    }
    let Some(length) = vm.view_length(&view) else { return throw_out_of_bounds(vm) };
    if waitable && writes && !vm.buffer(view.buffer).is_some_and(|b| b.is_shared) {
        return vm.throw_type("Atomics.wait needs shared memory");
    }
    let index = vm.to_index(call.arg(vm, 1))?;
    if index >= length {
        return throw_bad_index(vm);
    }
    Ok((view, index))
}

fn throw_out_of_bounds<T>(vm: &mut Vm) -> JsResult<T> {
    vm.throw_type("The typed array is detached or out of bounds")
}

fn throw_bad_index<T>(vm: &mut Vm) -> JsResult<T> {
    vm.throw_range("Invalid atomic access index")
}

/// `RevalidateAtomicAccess`: conversions of arguments may have detached or
/// shrunk the buffer.
fn revalidate(vm: &mut Vm, view: &View, index: usize) -> JsResult<()> {
    match vm.view_length(view) {
        None => throw_out_of_bounds(vm),
        Some(length) if index >= length => throw_bad_index(vm),
        Some(_) => Ok(()),
    }
}

/// The bits of an element, zero-extended.
fn read(vm: &Vm, view: &View, index: usize) -> u64 {
    let size = view.element.size();
    let at = view.offset + index * size;
    let mut bytes = [0; 8];
    if let Some(buffer) = vm.buffer_bytes(view.buffer)
        && let Some(part) = buffer.borrow().get(at..at + size)
    {
        bytes[..size].copy_from_slice(part);
    }
    u64::from_le_bytes(bytes)
}

fn write(vm: &Vm, view: &View, index: usize, bytes: [u8; 8]) {
    let size = view.element.size();
    let at = view.offset + index * size;
    if let Some(buffer) = vm.buffer_bytes(view.buffer)
        && let Some(part) = buffer.borrow_mut().get_mut(at..at + size)
    {
        part.copy_from_slice(&bytes[..size]);
    }
}

fn value_of(vm: &mut Vm, element: ElementType, bits: u64) -> Value {
    let value = element.read(&bits.to_le_bytes()).unwrap_or(Element::Number(0.0));
    vm.element_value(value)
}

/// An argument converted like a value to store, as bits.
fn operand(vm: &mut Vm, view: &View, value: Value) -> JsResult<u64> {
    let element = if view.element.is_bigint() {
        vm.to_element(view.element, value)?
    } else {
        Element::Number(vm.to_integer(value)?)
    };
    Ok(u64::from_le_bytes(view.element.encode(element)))
}

/// `AtomicReadModifyWrite`
fn update(vm: &mut Vm, call: &Call, combine: fn(u64, u64) -> u64) -> JsResult {
    let (view, index) = position(vm, call, false, true)?;
    let operand = operand(vm, &view, call.arg(vm, 2))?;
    revalidate(vm, &view, index)?;
    let old = read(vm, &view, index);
    write(vm, &view, index, combine(old, operand).to_le_bytes());
    Ok(value_of(vm, view.element, old))
}

fn compare_exchange(vm: &mut Vm, call: &Call) -> JsResult {
    let (view, index) = position(vm, call, false, true)?;
    let expected = operand(vm, &view, call.arg(vm, 2))?;
    let replacement = operand(vm, &view, call.arg(vm, 3))?;
    revalidate(vm, &view, index)?;
    let old = read(vm, &view, index);
    let mask = u64::MAX >> (64 - 8 * view.element.size());
    if old == expected & mask {
        write(vm, &view, index, replacement.to_le_bytes());
    }
    Ok(value_of(vm, view.element, old))
}

fn wait(vm: &mut Vm, call: &Call, is_async: bool) -> JsResult {
    let (view, index) = position(vm, call, true, true)?;
    let value = if view.element == ElementType::I64 {
        vm.to_element(view.element, call.arg(vm, 2))?
    } else {
        Element::Number(f64::from(vm.to_int32(call.arg(vm, 2))?))
    };
    let expected = u64::from_le_bytes(view.element.encode(value));
    let timeout = vm.to_number(call.arg(vm, 3))?;
    if !is_async && !vm.limits.can_block {
        return vm.throw_type("Atomics.wait cannot be called in this context");
    }
    let mask = u64::MAX >> (64 - 8 * view.element.size());
    let mut result = None;
    if read(vm, &view, index) != expected & mask {
        result = Some("not-equal");
    } else if timeout <= 0.0 {
        result = Some("timed-out");
    }
    if !is_async {
        if result.is_none() {
            vm.sleep(timeout)?;
        }
        return Ok(vm.new_string(result.unwrap_or("timed-out")));
    }
    let object = vm.new_object();
    let value = match result {
        Some(text) => vm.new_string(text),
        None => {
            let promise = vm.new_promise();
            if let Some(bytes) = vm.buffer_bytes(view.buffer) {
                let bytes = Rc::clone(bytes);
                vm.waiters.push((bytes, view.offset + index * view.element.size(), promise));
            }
            promise.into()
        }
    };
    vm.heap.put(object, vm.names.async_, result.is_none().into(), Flags::ALL);
    vm.heap.put(object, vm.names.value, value, Flags::ALL);
    Ok(object.into())
}

impl Vm {
    /// Whether `Atomics.wait` may block the thread.
    pub fn can_block(&self) -> bool {
        self.limits.can_block
    }

    /// Waits for so many milliseconds, or for ever if that is infinite. Nothing
    /// can wake a sleeping runtime but the time and its host.
    pub fn sleep(&mut self, milliseconds: f64) -> JsResult<()> {
        let start = Instant::now();
        loop {
            self.check_interrupt()?;
            let left = milliseconds - start.elapsed().as_secs_f64() * 1000.0;
            // Also for NaN, which stands for no limit.
            if left <= 0.0 {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs_f64(left.min(5.0) / 1000.0));
        }
    }

    /// Wakes up to `count` of those that wait for a position in shared memory.
    /// Returns how many there were.
    pub fn wake(&mut self, bytes: &crate::heap::SharedBytes, at: usize, count: f64) -> f64 {
        let mut woken = 0.0;
        while woken < count {
            let waiter = self.waiters.iter().position(|(b, a, _)| Rc::ptr_eq(b, bytes) && *a == at);
            let Some(waiter) = waiter else { break };
            let (.., promise) = self.waiters.remove(waiter);
            let ok = self.new_string("ok");
            self.resolve_promise(promise, ok);
            woken += 1.0;
        }
        woken
    }
}

fn notify(vm: &mut Vm, call: &Call) -> JsResult {
    let (view, index) = position(vm, call, true, false)?;
    let count = call.arg(vm, 2);
    let count = if count.is_undefined() { f64::INFINITY } else { vm.to_integer(count)?.max(0.0) };
    let Some(bytes) = vm.buffer_bytes(view.buffer).cloned() else { return Ok(Value::Number(0.0)) };
    let at = view.offset + index * view.element.size();
    Ok(Value::Number(vm.wake(&bytes, at, count)))
}
