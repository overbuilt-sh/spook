//! <https://streams.spec.whatwg.org/#readable-stream-pipe-to>

use super::readable::{self, Readable};
use super::reader::{self, ReadRequest, Reader};
use super::writable::{self, Status, Writable};
use super::writer::{self, Writer};
use super::{
    data, hidden, new_hidden, new_promise, new_type_error, queue_microtask, react, reject, rejected, resolve,
    resolved, set_handled,
};
use crate::dom::abort;
use crate::webidl::Cx;
use spook_js::{HostData, JsResult, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, Default)]
pub struct Options {
    prevent_close: bool,
    prevent_abort: bool,
    prevent_cancel: bool,
    /// Undefined without one.
    signal: Value,
}

impl Options {
    pub fn from_argument(cx: &mut Cx, index: usize) -> JsResult<Self> {
        let dict = cx.dict(index)?;
        let prevent_abort = cx.member_bool(dict, "preventAbort")?;
        let prevent_cancel = cx.member_bool(dict, "preventCancel")?;
        let prevent_close = cx.member_bool(dict, "preventClose")?;
        let signal = cx.member(dict, "signal")?.unwrap_or_default();
        if !(signal.is_undefined() || cx.is(signal, "AbortSignal")) {
            return cx.type_error("The signal is not an AbortSignal");
        }
        cx.hold(&[signal]);
        Ok(Self { prevent_close, prevent_abort, prevent_cancel, signal })
    }
}

/// What a pipe does with its streams at the end, given the reason.
#[derive(Clone, Copy, Default)]
enum Action {
    #[default]
    None,
    Abort,
    Cancel,
    Close,
    /// What a signal asks for.
    Both,
}

#[derive(Default)]
struct Pipe {
    source: Value,
    target: Value,
    reader: Value,
    writer: Value,
    options: Options,
    /// What `pipeTo` returned.
    promise: Value,
    abort_id: Cell<Option<u64>>,
    reading: Cell<bool>,
    /// A chunk that was read and not written yet.
    chunk: Cell<Option<Value>>,
    /// The promise of the last write.
    written: Cell<Value>,
    shutting_down: Cell<bool>,
    error: Cell<Option<Value>>,
}

impl HostData for Pipe {
    fn trace(&self, tracer: &mut Tracer) {
        for value in [self.source, self.target, self.reader, self.writer, self.options.signal, self.promise] {
            tracer.value(value);
        }
        for value in [self.chunk.get(), self.error.get()].into_iter().flatten() {
            tracer.value(value);
        }
        tracer.value(self.written.get());
    }
}

/// Neither stream may be locked.
pub fn pipe(cx: &mut Cx, source: Value, target: Value, options: Options) -> JsResult {
    let reader = reader::acquire(cx, source, false)?;
    let writer = writer::acquire(cx, target)?;
    data::<Readable>(cx, source).disturbed.set(true);
    let promise = new_promise(cx);
    let pipe = Pipe { source, target, reader, writer, options, promise, ..Pipe::default() };
    let pipe = new_hidden(cx, pipe);
    if !options.signal.is_undefined() {
        if abort::is_aborted(cx, options.signal) {
            stop(cx, pipe);
            return Ok(promise);
        }
        let id = abort::on_abort(cx, options.signal, vec![pipe], |cx, values| stop(cx, values[0]));
        hidden::<Pipe>(cx, pipe).abort_id.set(id);
    }
    // The first time in the order of the specification, and later whatever is first.
    if !check(cx, pipe) {
        let ends = [data::<Reader>(cx, reader).closed.get(), data::<Writer>(cx, writer).closed.get()];
        for end in ends {
            react(cx, end, &[pipe], |cx, values, _| {
                check(cx, values[0]);
                Ok(Value::Undefined)
            });
        }
        step(cx, pipe);
    }
    Ok(promise)
}

/// The signal was aborted.
fn stop(cx: &mut Cx, pipe: Value) {
    let signal = hidden::<Pipe>(cx, pipe).options.signal;
    let reason = abort::reason(cx, signal).unwrap_or_default();
    shut_down(cx, pipe, Action::Both, Some(reason));
}

/// Shuts down if one of the streams is at its end. Returns whether it did.
fn check(cx: &mut Cx, pipe: Value) -> bool {
    let state = hidden::<Pipe>(cx, pipe);
    let (source, target) = (data::<Readable>(cx, state.source), data::<Writable>(cx, state.target));
    let options = state.options;
    let unless = |prevented: bool, action| if prevented { Action::None } else { action };
    if let readable::Status::Errored(reason) = source.state.get() {
        shut_down(cx, pipe, unless(options.prevent_abort, Action::Abort), Some(reason));
    } else if let Status::Errored(reason) = target.state.get() {
        shut_down(cx, pipe, unless(options.prevent_cancel, Action::Cancel), Some(reason));
    } else if source.state.get() == readable::Status::Closed {
        shut_down(cx, pipe, unless(options.prevent_close, Action::Close), None);
    } else if target.is_closing() || target.state.get() == Status::Closed {
        let reason = new_type_error(cx, "The stream to write to is closed");
        shut_down(cx, pipe, unless(options.prevent_cancel, Action::Cancel), Some(reason));
    } else {
        return false;
    }
    true
}

/// Reads the next chunk, or waits until the target wants one.
fn step(cx: &mut Cx, pipe: Value) {
    let state = hidden::<Pipe>(cx, pipe);
    if state.shutting_down.get() || state.reading.get() || check(cx, pipe) {
        return;
    }
    if writable::desired_size(cx, state.target).is_some_and(|size| size > 0.0) {
        state.reading.set(true);
        reader::read(cx, state.reader, ReadRequest::Pipe(pipe));
        return;
    }
    let ready = data::<Writer>(cx, state.writer).ready.get();
    react(cx, ready, &[pipe], |cx, values, result| {
        if result.is_ok() {
            step(cx, values[0]);
        }
        Ok(Value::Undefined)
    });
}

/// Writing runs scripts, which whoever enqueued the chunk does not expect, so it
/// happens a little later.
pub fn chunk(cx: &mut Cx, pipe: Value, chunk: Value) {
    let state = hidden::<Pipe>(cx, pipe);
    state.chunk.set(Some(chunk));
    queue_microtask(cx, vec![pipe], |cx, values| {
        let state = hidden::<Pipe>(cx, values[0]);
        write(cx, &state);
        state.reading.set(false);
        step(cx, values[0]);
    });
}

fn write(cx: &mut Cx, state: &Pipe) {
    if let Some(chunk) = state.chunk.take() {
        cx.hold(&[chunk]);
        let written = writer::write(cx, state.writer, chunk);
        set_handled(cx, written);
        state.written.set(written);
    }
}

fn shut_down(cx: &mut Cx, pipe: Value, action: Action, error: Option<Value>) {
    let state = hidden::<Pipe>(cx, pipe);
    if state.shutting_down.replace(true) {
        return;
    }
    state.error.set(error);
    let target = data::<Writable>(cx, state.target);
    if target.state.get() == Status::Writable && !target.is_closing() {
        write(cx, &state);
        if state.written.get().is_undefined() {
            state.written.set(resolved(cx, Value::Undefined));
        }
        react(cx, state.written.get(), &[pipe], move |cx, values, _| {
            act(cx, values[0], action);
            Ok(Value::Undefined)
        });
    } else {
        act(cx, pipe, action);
    }
}

fn act(cx: &mut Cx, pipe: Value, action: Action) {
    let state = hidden::<Pipe>(cx, pipe);
    let reason = state.error.get().unwrap_or_default();
    let done = match action {
        Action::None => return finalize(cx, pipe),
        Action::Abort => writable::abort(cx, state.target, reason),
        Action::Cancel => readable::cancel(cx, state.source, reason),
        Action::Close => close(cx, state.target),
        Action::Both => {
            let mut actions = Vec::new();
            let is_writable = data::<Writable>(cx, state.target).state.get() == Status::Writable;
            if !state.options.prevent_abort && is_writable {
                actions.push(writable::abort(cx, state.target, reason));
            }
            let is_readable = data::<Readable>(cx, state.source).state.get() == readable::Status::Readable;
            if !state.options.prevent_cancel && is_readable {
                actions.push(readable::cancel(cx, state.source, reason));
            }
            wait_for_all(cx, &actions)
        }
    };
    react(cx, done, &[pipe], |cx, values, result| {
        if let Err(reason) = result {
            hidden::<Pipe>(cx, values[0]).error.set(Some(reason));
        }
        finalize(cx, values[0]);
        Ok(Value::Undefined)
    });
}

/// <https://streams.spec.whatwg.org/#writable-stream-default-writer-close-with-error-propagation>
fn close(cx: &mut Cx, target: Value) -> Value {
    let state = data::<Writable>(cx, target);
    match state.state.get() {
        _ if state.is_closing() => resolved(cx, Value::Undefined),
        Status::Closed => resolved(cx, Value::Undefined),
        Status::Errored(reason) => rejected(cx, reason),
        Status::Writable | Status::Erroring(_) => writable::close(cx, target),
    }
}

fn wait_for_all(cx: &mut Cx, promises: &[Value]) -> Value {
    if promises.is_empty() {
        return resolved(cx, Value::Undefined);
    }
    let all = new_promise(cx);
    let left = Rc::new(Cell::new(promises.len()));
    for promise in promises {
        let left = left.clone();
        react(cx, *promise, &[all], move |cx, values, result| {
            left.set(left.get() - 1);
            match result {
                Err(reason) => reject(cx, values[0], reason),
                Ok(_) if left.get() == 0 => resolve(cx, values[0], Value::Undefined),
                Ok(_) => {}
            }
            Ok(Value::Undefined)
        });
    }
    all
}

fn finalize(cx: &mut Cx, pipe: Value) {
    let state = hidden::<Pipe>(cx, pipe);
    writer::release(cx, state.writer);
    reader::release(cx, state.reader);
    if let Some(id) = state.abort_id.take() {
        abort::forget(cx, state.options.signal, id);
    }
    match state.error.get() {
        Some(reason) => reject(cx, state.promise, reason),
        None => resolve(cx, state.promise, Value::Undefined),
    }
}
