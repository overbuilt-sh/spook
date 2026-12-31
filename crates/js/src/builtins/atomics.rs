//! `Atomics`. Memory that several threads can use has a lock, so the
//! operations are ordinary ones that hold it: see `heap/memory.rs`.

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::buffer::Element;
use super::*;
use crate::heap::{ElementType, Memory, View, Waiting};
use crate::vm::{AsyncWaiter, Wait};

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
                let bits = access(vm, &view, index, |_| None);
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
                let bits = u64::from_le_bytes(view.element.encode(element));
                access(vm, &view, index, |_| Some(bits));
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

/// Reads the bits of an element, zero-extended, and writes others if `change`
/// gives some. Nothing comes between the two.
fn access(vm: &Vm, view: &View, index: usize, change: impl FnOnce(u64) -> Option<u64>) -> u64 {
    let size = view.element.size();
    let at = view.offset + index * size;
    let Some(buffer) = vm.buffer_bytes(view.buffer) else { return 0 };
    let mut buffer = buffer.borrow_mut();
    let Some(part) = buffer.get_mut(at..at + size) else { return 0 };
    let mut bytes = [0; 8];
    bytes[..size].copy_from_slice(part);
    let old = u64::from_le_bytes(bytes);
    if let Some(new) = change(old) {
        part.copy_from_slice(&new.to_le_bytes()[..size]);
    }
    old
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
    let old = access(vm, &view, index, |old| Some(combine(old, operand)));
    Ok(value_of(vm, view.element, old))
}

fn compare_exchange(vm: &mut Vm, call: &Call) -> JsResult {
    let (view, index) = position(vm, call, false, true)?;
    let expected = operand(vm, &view, call.arg(vm, 2))?;
    let replacement = operand(vm, &view, call.arg(vm, 3))?;
    revalidate(vm, &view, index)?;
    let mask = u64::MAX >> (64 - 8 * view.element.size());
    let old = access(vm, &view, index, |old| (old == expected & mask).then_some(replacement));
    Ok(value_of(vm, view.element, old))
}

fn wait(vm: &mut Vm, call: &Call, is_async: bool) -> JsResult {
    let (view, index) = position(vm, call, true, true)?;
    let value = if view.element == ElementType::I64 {
        vm.to_element(view.element, call.arg(vm, 2))?
    } else {
        Element::Number(f64::from(vm.to_int32(call.arg(vm, 2))?))
    };
    let expected = view.element.encode(value);
    let timeout = vm.to_number(call.arg(vm, 3))?;
    if !is_async && !vm.limits.can_block {
        return vm.throw_type("Atomics.wait cannot be called in this context");
    }
    let end = end_of(timeout);
    let size = view.element.size();
    let at = view.offset + index * size;
    let waiting = match vm.buffer_bytes(view.buffer) {
        Some(Memory::Shared(memory)) => {
            let waker = if is_async { vm.waker.clone() } else { None };
            memory.wait(at, &expected[..size], waker).map(Wait::Shared)
        }
        Some(Memory::Local(bytes)) if bytes.borrow().get(at..at + size) == Some(&expected[..size]) => {
            Some(Wait::Local(Rc::clone(bytes), at))
        }
        _ => None,
    };
    let result = match waiting {
        None => Err("not-equal"),
        Some(_) if timeout <= 0.0 => Err("timed-out"),
        Some(waiting) => Ok(waiting),
    };
    if !is_async {
        let text = match result {
            Ok(Wait::Shared(waiting)) => {
                vm.block(end, || waiting.is_woken())?;
                outcome(waiting)
            }
            Ok(Wait::Local(..)) => {
                vm.sleep(timeout)?;
                "timed-out"
            }
            Err(text) => text,
        };
        return Ok(vm.new_string(text));
    }
    let object = vm.new_object();
    vm.heap.put(object, vm.names.async_, result.is_ok().into(), Flags::ALL);
    let value = match result {
        Err(text) => vm.new_string(text),
        Ok(wait) => {
            let promise = vm.new_promise();
            vm.waiters.push(AsyncWaiter { wait, end, promise });
            promise.into()
        }
    };
    vm.heap.put(object, vm.names.value, value, Flags::ALL);
    Ok(object.into())
}

impl Vm {
    /// Whether `Atomics.wait` may block the thread.
    pub fn can_block(&self) -> bool {
        self.limits.can_block
    }

    /// Waits for so many milliseconds, or for ever if that is infinite. Nothing
    /// can wake a runtime from that but the time and its host.
    pub fn sleep(&mut self, milliseconds: f64) -> JsResult<()> {
        self.block(end_of(milliseconds), || false)
    }

    /// Blocks the thread until some time, or until something woke and unparked
    /// it. The host may want to stop the script meanwhile.
    fn block(&mut self, end: Option<Instant>, is_woken: impl Fn() -> bool) -> JsResult<()> {
        /// How often to ask a host that does not tell.
        const STEP: Duration = Duration::from_millis(5);
        // It has to know the thread before this looks whether to stop.
        let tells = self.hooks.will_block(Some(std::thread::current()));
        let result = loop {
            if let Err(error) = self.check_interrupt() {
                break Err(error);
            }
            let left = end.map(|end| end.saturating_duration_since(Instant::now()));
            if is_woken() || left.is_some_and(|left| left.is_zero()) {
                break Ok(());
            }
            match left {
                None if tells => std::thread::park(),
                Some(left) if tells => std::thread::park_timeout(left),
                left => std::thread::park_timeout(left.map_or(STEP, |left| left.min(STEP))),
            }
        };
        self.hooks.will_block(None);
        result
    }

    /// Wakes up to `count` of those that wait for a position in shared memory
    /// of this thread, which WebAssembly has.
    /// Returns how many there were.
    pub fn wake(&mut self, bytes: &crate::heap::SharedBytes, at: usize, count: f64) -> f64 {
        let mut woken = 0.0;
        while woken < count {
            let is_there =
                |w: &AsyncWaiter| matches!(&w.wait, Wait::Local(b, a) if Rc::ptr_eq(b, bytes) && *a == at);
            let Some(waiter) = self.waiters.iter().position(is_there) else { break };
            let waiter = self.waiters.remove(waiter);
            let ok = self.new_string("ok");
            self.resolve_promise(waiter.promise, ok);
            woken += 1.0;
        }
        woken
    }
}

/// Blocks the thread until something wakes it or the time is over.
/// When so many milliseconds are over. NaN stands for no limit, and the clock
/// cannot tell some others from none.
fn end_of(milliseconds: f64) -> Option<Instant> {
    let limit = Duration::try_from_secs_f64(milliseconds.max(0.0) / 1000.0).ok();
    let limit = limit.filter(|_| !milliseconds.is_nan());
    limit.and_then(|limit| Instant::now().checked_add(limit))
}

fn outcome(waiting: Waiting) -> &'static str {
    if waiting.stop() { "ok" } else { "timed-out" }
}

fn notify(vm: &mut Vm, call: &Call) -> JsResult {
    let (view, index) = position(vm, call, true, false)?;
    let count = call.arg(vm, 2);
    let count = if count.is_undefined() { f64::INFINITY } else { vm.to_integer(count)?.max(0.0) };
    let at = view.offset + index * view.element.size();
    match vm.buffer_bytes(view.buffer).cloned() {
        Some(Memory::Shared(memory)) => {
            let woken = memory.notify(at, count);
            // Those that are out of time have a task of their own for that.
            vm.settle_those(|w| w.wait.is_woken());
            Ok(Value::Number(woken))
        }
        Some(Memory::Local(bytes)) => Ok(Value::Number(vm.wake(&bytes, at, count))),
        None => Ok(Value::Number(0.0)),
    }
}

impl Vm {
    /// Resolves the promises of `Atomics.waitAsync` that another thread woke or
    /// whose time is over. For the host to call when it runs tasks.
    pub fn settle_waiters(&mut self) {
        let now = Instant::now();
        self.settle_those(|w| w.wait.is_woken() || w.end.is_some_and(|end| end <= now));
    }

    fn settle_those(&mut self, is_done: impl Fn(&AsyncWaiter) -> bool) {
        while let Some(index) = self.waiters.iter().position(&is_done) {
            let waiter = self.waiters.remove(index);
            let text = match waiter.wait {
                Wait::Shared(waiting) => outcome(waiting),
                Wait::Local(..) => "timed-out",
            };
            let text = self.new_string(text);
            self.resolve_promise(waiter.promise, text);
        }
    }

    /// Sets what another thread calls when it wakes a promise of
    /// `Atomics.waitAsync`. The host then has to call `settle_waiters` here.
    pub fn set_waker(&mut self, waker: crate::heap::Waker) {
        self.waker = Some(waker);
    }

    /// Whether promises of `Atomics.waitAsync` are pending.
    pub fn has_waiters(&self) -> bool {
        !self.waiters.is_empty()
    }

    /// When the first of the waiting promises is out of time.
    pub fn next_timeout(&self) -> Option<Instant> {
        self.waiters.iter().filter_map(|w| w.end).min()
    }
}
