//! <https://streams.spec.whatwg.org/#rs-default-controller-class>, and what it
//! has in common with [`super::bytes`].

use super::bytes::{self, Bytes};
use super::readable::{self, Readable, Status};
use super::reader::{self, ReadRequest};
use super::source::Source;
use super::strategy::{Queue, chunk_size};
use super::{data, number_or_null, react, resolved};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};

#[derive(Default)]
pub struct Controller {
    pub stream: Value,
    pub source: RefCell<Source>,
    /// See `Strategy::size`.
    size: Cell<Value>,
    high_water_mark: f64,
    /// For byte streams, only the total is used.
    pub queue: Queue,
    started: Cell<bool>,
    pub close_requested: Cell<bool>,
    pulling: Cell<bool>,
    pull_again: Cell<bool>,
    /// What byte streams have besides.
    pub bytes: Option<Bytes>,
}

impl State for Controller {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.stream);
        tracer.value(self.size.get());
        self.source.borrow().trace(tracer);
        self.queue.trace(tracer);
        if let Some(bytes) = &self.bytes {
            bytes.trace(tracer);
        }
    }
}

impl Controller {
    pub fn is_open(&self, cx: &Cx) -> bool {
        !self.close_requested.get() && data::<Readable>(cx, self.stream).state.get() == Status::Readable
    }

    /// `None` once there was an error.
    pub fn desired_size(&self, cx: &Cx) -> Option<f64> {
        match data::<Readable>(cx, self.stream).state.get() {
            Status::Errored(_) => None,
            Status::Closed => Some(0.0),
            Status::Readable => Some(self.high_water_mark - self.queue.total.get()),
        }
    }

    fn should_pull(&self, cx: &Cx) -> bool {
        self.is_open(cx)
            && self.started.get()
            && (reader::waiting(cx, self.stream) > 0 || self.desired_size(cx).is_some_and(|size| size > 0.0))
    }

    pub fn has_backpressure(&self, cx: &Cx) -> bool {
        !self.should_pull(cx)
    }

    /// Forgets the algorithms, so that they can be collected.
    pub fn clear_algorithms(&self) {
        self.source.take();
        self.size.take();
    }
}

/// The controller of a new stream.
pub fn create(
    cx: &mut Cx,
    stream: Value,
    source: Source,
    high_water_mark: f64,
    size: Value,
    bytes: Option<Bytes>,
) -> JsResult {
    let interface =
        if bytes.is_some() { "ReadableByteStreamController" } else { "ReadableStreamDefaultController" };
    let controller = Controller {
        stream,
        source: RefCell::new(source),
        size: Cell::new(size),
        high_water_mark,
        bytes,
        ..Controller::default()
    };
    let controller = cx.create(interface, controller)?;
    data::<Readable>(cx, stream).controller.set(controller);
    Ok(controller)
}

/// The rest of setting up a controller, with what the source's start returned.
pub fn start(cx: &mut Cx, controller: Value, result: Value) {
    let started = resolved(cx, result);
    react(cx, started, &[controller], |cx, values, result| {
        match result {
            Ok(_) => {
                data::<Controller>(cx, values[0]).started.set(true);
                pull_if_needed(cx, values[0]);
            }
            Err(reason) => error(cx, values[0], reason),
        }
        Ok(Value::Undefined)
    });
}

/// <https://streams.spec.whatwg.org/#readable-stream-default-controller-call-pull-if-needed>
pub fn pull_if_needed(cx: &mut Cx, controller: Value) {
    let state = data::<Controller>(cx, controller);
    if !state.should_pull(cx) {
        return;
    }
    if state.pulling.replace(true) {
        state.pull_again.set(true);
        return;
    }
    let source = state.source.borrow().clone();
    let pulled = source.pull(cx, controller);
    react(cx, pulled, &[controller], |cx, values, result| {
        match result {
            Ok(_) => {
                let state = data::<Controller>(cx, values[0]);
                state.pulling.set(false);
                if state.pull_again.take() {
                    pull_if_needed(cx, values[0]);
                }
            }
            Err(reason) => error(cx, values[0], reason),
        }
        Ok(Value::Undefined)
    });
}

/// <https://streams.spec.whatwg.org/#readable-stream-default-controller-error>
pub fn error(cx: &mut Cx, controller: Value, reason: Value) {
    let state = data::<Controller>(cx, controller);
    if data::<Readable>(cx, state.stream).state.get() != Status::Readable {
        return;
    }
    if let Some(bytes) = &state.bytes {
        bytes.reset(cx);
    }
    state.queue.reset();
    state.clear_algorithms();
    readable::error(cx, state.stream, reason);
}

/// <https://streams.spec.whatwg.org/#readable-stream-default-controller-close>
pub fn close(cx: &mut Cx, controller: Value) {
    let state = data::<Controller>(cx, controller);
    if !state.is_open(cx) {
        return;
    }
    state.close_requested.set(true);
    if state.queue.is_empty() {
        clear_and_close(cx, &state);
    }
}

pub fn clear_and_close(cx: &mut Cx, state: &Controller) {
    state.clear_algorithms();
    readable::close(cx, state.stream);
}

/// <https://streams.spec.whatwg.org/#readable-stream-default-controller-enqueue>
pub fn enqueue(cx: &mut Cx, controller: Value, chunk: Value) -> JsResult<()> {
    let state = data::<Controller>(cx, controller);
    if !state.is_open(cx) {
        return Ok(());
    }
    if reader::waiting(cx, state.stream) > 0 {
        reader::fulfill(cx, state.stream, chunk, false);
    } else {
        let size = chunk_size(cx, state.size.get(), chunk);
        let result = size.and_then(|size| state.queue.push(cx, chunk, size));
        if let Err(Error::Exception(reason)) = result {
            error(cx, controller, reason);
        }
        result?;
    }
    pull_if_needed(cx, controller);
    Ok(())
}

// What streams ask of their controllers.

pub fn cancel_steps(cx: &mut Cx, controller: Value, reason: Value) -> Value {
    let state = data::<Controller>(cx, controller);
    if let Some(bytes) = &state.bytes {
        bytes.reset(cx);
    }
    state.queue.reset();
    let source = state.source.borrow().clone();
    let result = source.cancel(cx, reason);
    state.clear_algorithms();
    result
}

pub fn pull_steps(cx: &mut Cx, controller: Value, request: ReadRequest) {
    let state = data::<Controller>(cx, controller);
    if state.bytes.is_some() {
        return bytes::pull_steps(cx, controller, request);
    }
    let Some(chunk) = state.queue.pop(cx) else {
        reader::add(cx, state.stream, request);
        return pull_if_needed(cx, controller);
    };
    if state.close_requested.get() && state.queue.is_empty() {
        clear_and_close(cx, &state);
    } else {
        pull_if_needed(cx, controller);
    }
    request.chunk(cx, chunk);
}

pub const DEFAULT_CONTROLLER: Interface =
    interface("ReadableStreamDefaultController").everywhere().members(&[
        Get("desiredSize", |cx| Ok(number_or_null(cx.state::<Controller>()?.desired_size(cx)))),
        Method("close", 0, |cx| {
            if !cx.state::<Controller>()?.is_open(cx) {
                return cx.type_error("The stream is closed already");
            }
            close(cx, cx.this);
            Ok(Value::Undefined)
        }),
        Method("enqueue", 0, |cx| {
            if !cx.state::<Controller>()?.is_open(cx) {
                return cx.type_error("The stream is closed already");
            }
            enqueue(cx, cx.this, cx.arg(0))?;
            Ok(Value::Undefined)
        }),
        Method("error", 0, |cx| {
            error(cx, cx.this, cx.arg(0));
            Ok(Value::Undefined)
        }),
    ]);
