//! Operators whose callbacks select another Observable. FlatMap waits for each
//! inner subscription to complete, switchMap replaces it, and catch switches
//! just once, on an error. An inner stream can itself be a synchronous chain.

use super::{End, Observer, Operator, abort, active, close, from, next, operators, subscribe, world_of};
use crate::webidl::Cx;
use spook_js::{Error, HostData, JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Flat,
    Switch,
    Catch,
}

pub(super) fn derive(cx: &mut Cx, mode: Mode) -> JsResult {
    let mapper = cx.function(0)?;
    operators::derive(cx, Operator::Nested(mode, mapper))
}

struct Chain {
    mode: Mode,
    out: Value,
    signal: Value,
    mapper: Value,
    index: Cell<u64>,
    done: Cell<bool>,
    current: Cell<Option<Inner>>,
    pending: RefCell<VecDeque<Value>>,
    draining: Cell<bool>,
}

/// Only switchMap needs a signal distinct from the output's. The generation
/// distinguishes callbacks still on the stack after a reentrant switch.
#[derive(Clone, Copy)]
struct Inner {
    generation: u64,
    signal: Value,
    abort_key: Option<u64>,
}

impl HostData for Chain {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.out);
        tracer.value(self.signal);
        tracer.value(self.mapper);
        if let Some(inner) = self.current.get() {
            tracer.value(inner.signal);
        }
        let pending = self.pending.borrow();
        tracer.add_bytes(pending.capacity() * size_of::<Value>());
        pending.iter().for_each(|value| tracer.value(*value));
    }
}

pub(super) fn start(
    cx: &mut Cx,
    out: Value,
    signal: Value,
    input: Value,
    mode: Mode,
    mapper: Value,
) -> JsResult<()> {
    let chain = Chain {
        mode,
        out,
        signal,
        mapper,
        index: Cell::default(),
        done: Cell::default(),
        current: Cell::default(),
        pending: RefCell::default(),
        draining: Cell::default(),
    };
    let object = cx.vm.new_host_object(None, 0, Some(Rc::new(chain)), None);
    let observer = observer(cx, object.into(), None);
    subscribe(cx, input, observer, signal)
}

#[derive(Clone, Copy)]
enum Notice {
    Next,
    Error,
    Complete,
}

/// Use traced native callbacks at the boundary between streams selected by
/// scripts. Unlike a static operator chain, their nesting is not known up front;
/// each call must pass the VM's stack check.
fn observer(cx: &mut Cx, object: Value, generation: Option<u64>) -> Observer {
    let mut callback = |notice| {
        let function = cx.vm.new_function_with("", 1, object, move |vm, call| {
            let object = vm.function_data(call.callee.into()).unwrap_or_default();
            let value = call.arg(vm, 0);
            let Some(chain) = vm.host_object_data::<Chain>(object) else { return Ok(Value::Undefined) };
            let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
            let cx = &mut Cx::new(vm, &world);
            if active(cx, chain.out) {
                let result = match generation {
                    None => chain.outer(cx, object, notice, value),
                    Some(id) => chain.inner(cx, object, id, notice, value),
                };
                match result {
                    Err(Error::Exception(error)) => close(cx, chain.out, End::Error(error))?,
                    other => other?,
                }
            }
            Ok(Value::Undefined)
        });
        Value::Object(function)
    };
    Observer::Script {
        next: callback(Notice::Next),
        error: callback(Notice::Error),
        complete: callback(Notice::Complete),
    }
}

impl Chain {
    fn outer(&self, cx: &mut Cx, object: Value, notice: Notice, value: Value) -> JsResult<()> {
        match notice {
            Notice::Next if self.mode == Mode::Catch => next(cx, self.out, value),
            Notice::Next if self.mode == Mode::Switch => self.open(cx, object, value),
            Notice::Next => {
                {
                    let mut pending = self.pending.borrow_mut();
                    let before = pending.capacity();
                    pending.push_back(value);
                    cx.vm.add_external_bytes((pending.capacity() - before) * size_of::<Value>());
                }
                self.drain(cx, object)
            }
            Notice::Error if self.mode == Mode::Catch => {
                self.done.set(true);
                self.open(cx, object, value)
            }
            Notice::Error => close(cx, self.out, End::Error(value)),
            Notice::Complete => {
                self.done.set(true);
                self.drain(cx, object)
            }
        }
    }

    fn inner(&self, cx: &mut Cx, object: Value, id: u64, notice: Notice, value: Value) -> JsResult<()> {
        let Some(inner) = self.current.get().filter(|inner| inner.generation == id) else { return Ok(()) };
        if matches!(notice, Notice::Next) {
            return next(cx, self.out, value);
        }
        self.current.set(None);
        if let Some(key) = inner.abort_key {
            abort::forget(cx, self.signal, key);
        }
        match notice {
            Notice::Error => close(cx, self.out, End::Error(value)),
            _ => self.drain(cx, object),
        }
    }

    /// A synchronous inner completion just lets this loop continue. A backlog
    /// of thousands of values never becomes thousands of nested calls.
    fn drain(&self, cx: &mut Cx, object: Value) -> JsResult<()> {
        if self.draining.replace(true) {
            return Ok(());
        }
        let mark = cx.vm.value_count();
        while self.current.get().is_none() && active(cx, self.out) {
            let Some(value) = self.pending.borrow_mut().pop_front() else { break };
            cx.hold(&[value]);
            if self.index.get().is_multiple_of(256) {
                cx.vm.check_budget()?;
            }
            cx.vm.give_way()?;
            self.open(cx, object, value)?;
            cx.vm.forget_values(mark);
        }
        self.draining.set(false);
        if self.done.get() && self.current.get().is_none() {
            close(cx, self.out, End::Complete)?;
        }
        Ok(())
    }

    fn open(&self, cx: &mut Cx, object: Value, value: Value) -> JsResult<()> {
        let generation = self.index.get();
        self.index.set(generation + 1);
        let mut inner = Inner { generation, signal: self.signal, abort_key: None };
        if self.mode == Mode::Switch {
            inner.signal = abort::new_signal(cx)?;
            let values = vec![self.signal, inner.signal];
            inner.abort_key = abort::on_abort(cx, self.signal, values, |cx, values| {
                let reason = abort::reason(cx, values[0]).unwrap_or_default();
                abort::abort(cx, values[1], reason);
            });
        }
        if let Some(old) = self.current.replace(Some(inner))
            && let Some(key) = old.abort_key
        {
            cx.hold(&[old.signal]);
            abort::forget(cx, self.signal, key);
            let reason = cx.new_exception("AbortError", "The inner subscription was replaced");
            abort::abort(cx, old.signal, reason);
        }
        // Cancelling an old inner, running the mapper and reading an iterator
        // method can each synchronously cause a newer outer emission.
        let current = |cx: &Cx| {
            active(cx, self.out) && self.current.get().is_some_and(|inner| inner.generation == generation)
        };
        if !current(cx) {
            return Ok(());
        }
        let args = [value, (generation as f64).into()];
        let count = if self.mode == Mode::Catch { 1 } else { 2 };
        let mapped = cx.vm.call(self.mapper, Value::Undefined, &args[..count])?;
        if current(cx) {
            let input = from::of(cx, mapped)?;
            if current(cx) {
                let observer = observer(cx, object, Some(generation));
                subscribe(cx, input, observer, inner.signal)?;
            }
        }
        Ok(())
    }
}
