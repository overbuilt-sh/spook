//! <https://streams.spec.whatwg.org/#default-writer-class>

use super::writable::{Status, Writable, abort, close, desired_size, size_of, write as write_chunk};
use super::{
    data, is_pending, new_promise, new_type_error, number_or_null, reject, rejected, rejected_type, resolved,
    set_handled,
};
use crate::webidl::Member::{Async, AsyncGet, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;

#[derive(Default)]
pub struct Writer {
    /// Undefined once released.
    pub stream: Cell<Value>,
    pub ready: Cell<Value>,
    pub closed: Cell<Value>,
}

impl State for Writer {
    fn trace(&self, tracer: &mut Tracer) {
        [&self.stream, &self.ready, &self.closed].into_iter().for_each(|v| tracer.value(v.get()));
    }
}

/// Locks a stream to a new writer.
pub fn acquire(cx: &mut Cx, stream: Value) -> JsResult {
    check(cx, stream)?;
    let writer = cx.create("WritableStreamDefaultWriter", Writer::default())?;
    lock(cx, writer, stream);
    Ok(writer)
}

fn check(cx: &mut Cx, stream: Value) -> JsResult<()> {
    match cx.state_of::<Writable>(stream) {
        None => cx.type_error("The argument is not a WritableStream"),
        Some(state) if !state.writer.get().is_undefined() => {
            cx.type_error("The stream is locked to a writer already")
        }
        Some(_) => Ok(()),
    }
}

/// <https://streams.spec.whatwg.org/#set-up-writable-stream-default-writer>
fn lock(cx: &mut Cx, writer: Value, stream: Value) {
    let (state, stream_state) = (data::<Writer>(cx, writer), data::<Writable>(cx, stream));
    state.stream.set(stream);
    stream_state.writer.set(writer);
    let status = stream_state.state.get();
    state.ready.set(match status {
        Status::Writable if stream_state.backpressure.get() && !stream_state.is_closing() => new_promise(cx),
        Status::Writable | Status::Closed => resolved(cx, Value::Undefined),
        Status::Erroring(reason) | Status::Errored(reason) => rejected(cx, reason),
    });
    state.closed.set(match status {
        Status::Writable | Status::Erroring(_) => new_promise(cx),
        Status::Closed => resolved(cx, Value::Undefined),
        Status::Errored(reason) => rejected(cx, reason),
    });
    if matches!(status, Status::Erroring(_) | Status::Errored(_)) {
        set_handled(cx, state.ready.get());
    }
    if matches!(status, Status::Errored(_)) {
        set_handled(cx, state.closed.get());
    }
}

/// Rejects a promise, or replaces it with a rejected one.
fn ensure_rejected(cx: &mut Cx, promise: &Cell<Value>, reason: Value) {
    if is_pending(cx, promise.get()) {
        reject(cx, promise.get(), reason);
    } else {
        promise.set(rejected(cx, reason));
    }
    set_handled(cx, promise.get());
}

pub fn reject_ready(cx: &mut Cx, writer: Value, reason: Value) {
    if let Some(writer) = cx.state_of::<Writer>(writer) {
        ensure_rejected(cx, &writer.ready, reason);
    }
}

pub fn reject_closed(cx: &mut Cx, writer: Value, reason: Value) {
    if let Some(writer) = cx.state_of::<Writer>(writer) {
        reject(cx, writer.closed.get(), reason);
        set_handled(cx, writer.closed.get());
    }
}

/// <https://streams.spec.whatwg.org/#writable-stream-default-writer-release>
pub fn release(cx: &mut Cx, writer: Value) {
    let state = data::<Writer>(cx, writer);
    let error = new_type_error(cx, "The writer was released");
    ensure_rejected(cx, &state.ready, error);
    ensure_rejected(cx, &state.closed, error);
    data::<Writable>(cx, state.stream.take()).writer.take();
}

/// <https://streams.spec.whatwg.org/#writable-stream-default-writer-write>
pub fn write(cx: &mut Cx, writer: Value, chunk: Value) -> Value {
    let state = data::<Writer>(cx, writer);
    let stream = state.stream.get();
    let size = size_of(cx, stream, chunk);
    // Measuring may have run a script.
    if state.stream.get() != stream {
        return rejected_type(cx, "The writer was released");
    }
    let stream_state = data::<Writable>(cx, stream);
    match stream_state.state.get() {
        Status::Errored(reason) => rejected(cx, reason),
        _ if stream_state.is_closing() => rejected_type(cx, "The stream is closed already"),
        Status::Closed => rejected_type(cx, "The stream is closed already"),
        Status::Erroring(reason) => rejected(cx, reason),
        Status::Writable => write_chunk(cx, stream, chunk, size),
    }
}

/// The stream, if the writer still has it.
fn active(cx: &mut Cx) -> JsResult {
    let stream = cx.state::<Writer>()?.stream.get();
    if stream.is_undefined() { cx.type_error("The writer was released already") } else { Ok(stream) }
}

pub const WRITER: Interface = interface("WritableStreamDefaultWriter")
    .everywhere()
    .constructor(1, |cx| {
        let stream = cx.arg(0);
        check(cx, stream)?;
        let writer = cx.construct(Writer::default())?;
        // Making it may have run a script.
        check(cx, stream)?;
        lock(cx, writer, stream);
        Ok(writer)
    })
    .members(&[
        AsyncGet("closed", |cx| Ok(cx.state::<Writer>()?.closed.get())),
        Get("desiredSize", |cx| {
            let stream = active(cx)?;
            Ok(number_or_null(desired_size(cx, stream)))
        }),
        AsyncGet("ready", |cx| Ok(cx.state::<Writer>()?.ready.get())),
        Async("abort", 0, |cx| {
            let stream = active(cx)?;
            Ok(abort(cx, stream, cx.arg(0)))
        }),
        Async("close", 0, |cx| {
            let stream = active(cx)?;
            if data::<Writable>(cx, stream).is_closing() {
                return cx.type_error("The stream is closed already");
            }
            Ok(close(cx, stream))
        }),
        Method("releaseLock", 0, |cx| {
            if !cx.state::<Writer>()?.stream.get().is_undefined() {
                release(cx, cx.this);
            }
            Ok(Value::Undefined)
        }),
        Async("write", 0, |cx| {
            active(cx)?;
            Ok(write(cx, cx.this, cx.arg(0)))
        }),
    ]);
