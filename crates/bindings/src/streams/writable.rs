//! <https://streams.spec.whatwg.org/#ws-class> and
//! <https://streams.spec.whatwg.org/#ws-default-controller-class>

use super::strategy::{Queue, Strategy, chunk_size};
use super::writer::{self, Writer};
use super::{
    callback, crossing, data, invoke, new_promise, object_argument, promise_of, range_error, react, reject,
    rejected_type, resolve, resolved, transform,
};
use crate::dom::abort;
use crate::files::Writing;
use crate::html::websocket_stream;
use crate::webidl::Member::{Async, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Writable,
    /// About to fail once nothing is being written, with the reason.
    Erroring(Value),
    Closed,
    Errored(Value),
}

/// <https://streams.spec.whatwg.org/#pending-abort-request>
#[derive(Clone, Copy)]
struct Abort {
    promise: Value,
    reason: Value,
    was_erroring: bool,
}

#[derive(Default)]
pub struct Writable {
    pub state: Cell<Status>,
    /// Undefined unless the stream is locked.
    pub writer: Cell<Value>,
    pub controller: Cell<Value>,
    pub backpressure: Cell<bool>,
    /// The promises of writes that wait.
    writes: RefCell<VecDeque<Value>>,
    /// The promise of the write that the sink does now.
    writing: Cell<Value>,
    /// The promise of a close that waits.
    close: Cell<Value>,
    /// The promise of the close that the sink does now.
    closing: Cell<Value>,
    abort: Cell<Option<Abort>>,
}

impl State for Writable {
    fn trace(&self, tracer: &mut Tracer) {
        for value in [&self.writer, &self.controller, &self.writing, &self.close, &self.closing] {
            tracer.value(value.get());
        }
        self.writes.borrow().iter().for_each(|v| tracer.value(*v));
        if let Status::Erroring(reason) | Status::Errored(reason) = self.state.get() {
            tracer.value(reason);
        }
        if let Some(abort) = self.abort.get() {
            tracer.value(abort.promise);
            tracer.value(abort.reason);
        }
    }
}

impl Writable {
    /// Whether the stream was closed, though that may not be done yet.
    pub fn is_closing(&self) -> bool {
        !(self.close.get().is_undefined() && self.closing.get().is_undefined())
    }

    fn is_busy(&self) -> bool {
        !(self.writing.get().is_undefined() && self.closing.get().is_undefined())
    }

    fn set_backpressure(&self, cx: &mut Cx, backpressure: bool) {
        if self.backpressure.replace(backpressure) == backpressure {
            return;
        }
        if let Some(writer) = cx.state_of::<Writer>(self.writer.get()) {
            if backpressure {
                writer.ready.set(new_promise(cx));
            } else {
                resolve(cx, writer.ready.get(), Value::Undefined);
            }
        }
    }
}

/// Where chunks go: <https://streams.spec.whatwg.org/#underlying-sink-api>
#[derive(Clone, Default)]
pub enum Sink {
    #[default]
    None,
    /// An object of a script and its methods, which may be undefined.
    Script { object: Value, write: Value, close: Value, abort: Value },
    /// The readable side of a `TransformStream`.
    Transform(Value),
    /// A `WebSocketStream`.
    Socket(Value),
    /// Where it goes to another window or worker.
    Crossing(Value),
    /// A file of the site.
    File(Rc<Writing>),
}

impl Sink {
    fn trace(&self, tracer: &mut Tracer) {
        match self {
            Self::None | Self::File(_) => {}
            Self::Script { object, write, close, abort } => {
                [object, write, close, abort].into_iter().for_each(|v| tracer.value(*v));
            }
            Self::Transform(value) | Self::Socket(value) | Self::Crossing(value) => tracer.value(*value),
        }
    }

    fn write(&self, cx: &mut Cx, controller: Value, chunk: Value) -> Value {
        match self {
            Self::None => resolved(cx, Value::Undefined),
            Self::Script { object, write, .. } => invoke(cx, *write, *object, &[chunk, controller]),
            Self::Transform(stream) => transform::write(cx, *stream, chunk),
            Self::Crossing(crossing) => crossing::write(cx, *crossing, chunk),
            Self::File(file) => file.write(cx, chunk),
            Self::Socket(socket) => {
                let result = websocket_stream::write(cx, *socket, chunk);
                promise_of(cx, result)
            }
        }
    }

    fn close(&self, cx: &mut Cx) -> Value {
        match self {
            Self::None => resolved(cx, Value::Undefined),
            Self::Script { object, close, .. } => invoke(cx, *close, *object, &[]),
            Self::Transform(stream) => transform::close(cx, *stream),
            Self::Crossing(crossing) => crossing::close(cx, *crossing),
            Self::File(file) => file.close(cx),
            Self::Socket(socket) => websocket_stream::finish(cx, *socket),
        }
    }

    fn abort(&self, cx: &mut Cx, reason: Value) -> Value {
        match self {
            Self::None => resolved(cx, Value::Undefined),
            Self::Script { object, abort, .. } => invoke(cx, *abort, *object, &[reason]),
            Self::Transform(stream) => transform::abort(cx, *stream, reason),
            Self::Crossing(crossing) => crossing::give_up(cx, *crossing, reason),
            Self::File(file) => file.abort(cx),
            Self::Socket(socket) => websocket_stream::abandon(cx, *socket, reason),
        }
    }
}

/// Stands in the queue for the end.
const CLOSE: Value = Value::Empty;

#[derive(Default)]
struct Controller {
    stream: Value,
    sink: RefCell<Sink>,
    size: Cell<Value>,
    high_water_mark: f64,
    queue: Queue,
    started: Cell<bool>,
    signal: Value,
}

impl State for Controller {
    fn trace(&self, tracer: &mut Tracer) {
        [self.stream, self.size.get(), self.signal].into_iter().for_each(|v| tracer.value(v));
        self.sink.borrow().trace(tracer);
        self.queue.trace(tracer);
    }
}

impl Controller {
    fn desired_size(&self) -> f64 {
        self.high_water_mark - self.queue.total.get()
    }

    /// Forgets the algorithms, so that they can be collected.
    fn clear_algorithms(&self) {
        self.sink.take();
        self.size.take();
    }
}

pub fn is_locked(cx: &Cx, stream: Value) -> bool {
    !data::<Writable>(cx, stream).writer.get().is_undefined()
}

/// Writes the sink hasn't received yet, excluding a queued close.
pub fn has_queued_writes(cx: &Cx, stream: Value) -> bool {
    !data::<Writable>(cx, stream).writes.borrow().is_empty()
}

/// `None` if nothing can be written.
pub fn desired_size(cx: &Cx, stream: Value) -> Option<f64> {
    let state = data::<Writable>(cx, stream);
    match state.state.get() {
        Status::Writable => Some(data::<Controller>(cx, state.controller.get()).desired_size()),
        Status::Closed => Some(0.0),
        Status::Erroring(_) | Status::Errored(_) => None,
    }
}

/// A stream whose chunks go to the browser. It is ready once `start` is settled.
pub fn create(cx: &mut Cx, sink: Sink, high_water_mark: f64, size: Value, started: Value) -> JsResult {
    create_as(cx, "WritableStream", sink, high_water_mark, size, started)
}

/// The same for an interface that extends `WritableStream`.
pub fn create_as(
    cx: &mut Cx,
    interface: &str,
    sink: Sink,
    high_water_mark: f64,
    size: Value,
    started: Value,
) -> JsResult {
    let stream = cx.create(interface, Writable::default())?;
    let controller = create_controller(cx, stream, sink, high_water_mark, size)?;
    start(cx, controller, started);
    Ok(stream)
}

fn create_controller(cx: &mut Cx, stream: Value, sink: Sink, mark: f64, size: Value) -> JsResult {
    let signal = abort::new_signal(cx)?;
    let controller = Controller {
        stream,
        sink: RefCell::new(sink),
        size: Cell::new(size),
        high_water_mark: mark,
        signal,
        ..Controller::default()
    };
    let backpressure = controller.desired_size() <= 0.0;
    let controller = cx.create("WritableStreamDefaultController", controller)?;
    let state = data::<Writable>(cx, stream);
    state.controller.set(controller);
    state.set_backpressure(cx, backpressure);
    Ok(controller)
}

fn start(cx: &mut Cx, controller: Value, result: Value) {
    let started = resolved(cx, result);
    react(cx, started, &[controller], |cx, values, result| {
        let state = data::<Controller>(cx, values[0]);
        state.started.set(true);
        match result {
            Ok(_) => advance(cx, values[0]),
            Err(reason) => deal_with_rejection(cx, state.stream, reason),
        }
        Ok(Value::Undefined)
    });
}

/// <https://streams.spec.whatwg.org/#writable-stream-abort>
pub fn abort(cx: &mut Cx, stream: Value, reason: Value) -> Value {
    let state = data::<Writable>(cx, stream);
    let is_over = || matches!(state.state.get(), Status::Closed | Status::Errored(_));
    if is_over() {
        return resolved(cx, Value::Undefined);
    }
    let signal = data::<Controller>(cx, state.controller.get()).signal;
    let signal_reason = match reason {
        Value::Undefined => cx.new_exception("AbortError", "The stream was aborted"),
        reason => reason,
    };
    abort::abort(cx, signal, signal_reason);
    // That may have run scripts.
    if is_over() {
        return resolved(cx, Value::Undefined);
    }
    if let Some(abort) = state.abort.get() {
        return abort.promise;
    }
    let was_erroring = state.state.get() != Status::Writable;
    let promise = new_promise(cx);
    let reason = if was_erroring { Value::Undefined } else { reason };
    state.abort.set(Some(Abort { promise, reason, was_erroring }));
    if !was_erroring {
        start_erroring(cx, stream, reason);
    }
    promise
}

/// <https://streams.spec.whatwg.org/#writable-stream-close>
pub fn close(cx: &mut Cx, stream: Value) -> Value {
    let state = data::<Writable>(cx, stream);
    if matches!(state.state.get(), Status::Closed | Status::Errored(_)) {
        return rejected_type(cx, "The stream is closed already");
    }
    let promise = new_promise(cx);
    state.close.set(promise);
    if state.backpressure.get() && state.state.get() == Status::Writable {
        resolve(cx, data::<Writer>(cx, state.writer.get()).ready.get(), Value::Undefined);
    }
    let controller = state.controller.get();
    // The size is fine.
    let _ = data::<Controller>(cx, controller).queue.push(cx, CLOSE, 0.0);
    advance(cx, controller);
    promise
}

/// <https://streams.spec.whatwg.org/#writable-stream-deal-with-rejection>
fn deal_with_rejection(cx: &mut Cx, stream: Value, reason: Value) {
    if data::<Writable>(cx, stream).state.get() == Status::Writable {
        start_erroring(cx, stream, reason);
    } else {
        finish_erroring(cx, stream);
    }
}

/// <https://streams.spec.whatwg.org/#writable-stream-start-erroring>
fn start_erroring(cx: &mut Cx, stream: Value, reason: Value) {
    let state = data::<Writable>(cx, stream);
    state.state.set(Status::Erroring(reason));
    writer::reject_ready(cx, state.writer.get(), reason);
    if !state.is_busy() && data::<Controller>(cx, state.controller.get()).started.get() {
        finish_erroring(cx, stream);
    }
}

/// <https://streams.spec.whatwg.org/#writable-stream-finish-erroring>
fn finish_erroring(cx: &mut Cx, stream: Value) {
    let state = data::<Writable>(cx, stream);
    let Status::Erroring(error) = state.state.get() else { return };
    state.state.set(Status::Errored(error));
    let controller = data::<Controller>(cx, state.controller.get());
    controller.queue.reset();
    for write in state.writes.take() {
        reject(cx, write, error);
    }
    let Some(abort) = state.abort.take() else { return reject_closed(cx, &state, error) };
    if abort.was_erroring {
        reject(cx, abort.promise, error);
        return reject_closed(cx, &state, error);
    }
    cx.hold(&[abort.promise, abort.reason]);
    let sink = controller.sink.take();
    let aborted = sink.abort(cx, abort.reason);
    controller.clear_algorithms();
    react(cx, aborted, &[stream, abort.promise, error], |cx, values, result| {
        match result {
            Ok(_) => resolve(cx, values[1], Value::Undefined),
            Err(reason) => reject(cx, values[1], reason),
        }
        let state = data::<Writable>(cx, values[0]);
        reject_closed(cx, &state, values[2]);
        Ok(Value::Undefined)
    });
}

/// <https://streams.spec.whatwg.org/#writable-stream-reject-close-and-closed-promise-if-needed>
fn reject_closed(cx: &mut Cx, state: &Writable, error: Value) {
    reject(cx, state.close.take(), error);
    writer::reject_closed(cx, state.writer.get(), error);
}

/// <https://streams.spec.whatwg.org/#writable-stream-default-controller-error>
fn error(cx: &mut Cx, controller: Value, reason: Value) {
    let state = data::<Controller>(cx, controller);
    if data::<Writable>(cx, state.stream).state.get() == Status::Writable {
        state.clear_algorithms();
        start_erroring(cx, state.stream, reason);
    }
}

pub fn error_stream(cx: &mut Cx, stream: Value, reason: Value) {
    let controller = data::<Writable>(cx, stream).controller.get();
    error(cx, controller, reason);
}

/// <https://streams.spec.whatwg.org/#writable-stream-default-controller-get-chunk-size>
pub fn size_of(cx: &mut Cx, stream: Value, chunk: Value) -> f64 {
    let controller = data::<Writable>(cx, stream).controller.get();
    match chunk_size(cx, data::<Controller>(cx, controller).size.get(), chunk) {
        Ok(size) => size,
        Err(Error::Exception(reason)) => {
            error(cx, controller, reason);
            1.0
        }
        Err(Error::Terminated) => 1.0,
    }
}

/// Puts a chunk in the queue. Returns a promise for when it is written.
pub fn write(cx: &mut Cx, stream: Value, chunk: Value, size: f64) -> Value {
    let state = data::<Writable>(cx, stream);
    let promise = new_promise(cx);
    state.writes.borrow_mut().push_back(promise);
    let controller = state.controller.get();
    let pushed = data::<Controller>(cx, controller).queue.push(cx, chunk, size);
    if let Err(Error::Exception(reason)) = pushed {
        error(cx, controller, reason);
        return promise;
    }
    update_backpressure(cx, &state);
    advance(cx, controller);
    promise
}

fn update_backpressure(cx: &mut Cx, state: &Writable) {
    if !state.is_closing() && state.state.get() == Status::Writable {
        let size = data::<Controller>(cx, state.controller.get()).desired_size();
        state.set_backpressure(cx, size <= 0.0);
    }
}

/// <https://streams.spec.whatwg.org/#writable-stream-default-controller-advance-queue-if-needed>
fn advance(cx: &mut Cx, controller: Value) {
    let state = data::<Controller>(cx, controller);
    let stream = data::<Writable>(cx, state.stream);
    if !state.started.get() || !stream.writing.get().is_undefined() {
        return;
    }
    match stream.state.get() {
        Status::Writable => {}
        Status::Erroring(_) => return finish_erroring(cx, state.stream),
        Status::Closed | Status::Errored(_) => return,
    }
    match state.queue.peek() {
        None => {}
        Some(CLOSE) => process_close(cx, controller),
        Some(chunk) => process_write(cx, controller, chunk),
    }
}

/// <https://streams.spec.whatwg.org/#writable-stream-default-controller-process-close>
fn process_close(cx: &mut Cx, controller: Value) {
    let state = data::<Controller>(cx, controller);
    let stream = data::<Writable>(cx, state.stream);
    stream.closing.set(stream.close.take());
    state.queue.pop(cx);
    let sink = state.sink.borrow().clone();
    let closed = sink.close(cx);
    state.clear_algorithms();
    react(cx, closed, &[state.stream], |cx, values, result| {
        let state = data::<Writable>(cx, values[0]);
        let (closing, abort) = (state.closing.take(), state.abort.take());
        match result {
            Ok(_) => {
                resolve(cx, closing, Value::Undefined);
                if let Some(abort) = abort {
                    resolve(cx, abort.promise, Value::Undefined);
                }
                state.state.set(Status::Closed);
                resolve(cx, data::<Writer>(cx, state.writer.get()).closed.get(), Value::Undefined);
            }
            Err(reason) => {
                reject(cx, closing, reason);
                if let Some(abort) = abort {
                    reject(cx, abort.promise, reason);
                }
                deal_with_rejection(cx, values[0], reason);
            }
        }
        Ok(Value::Undefined)
    });
}

/// <https://streams.spec.whatwg.org/#writable-stream-default-controller-process-write>
fn process_write(cx: &mut Cx, controller: Value, chunk: Value) {
    let state = data::<Controller>(cx, controller);
    let stream = data::<Writable>(cx, state.stream);
    let promise = stream.writes.borrow_mut().pop_front();
    stream.writing.set(promise.unwrap_or_default());
    let sink = state.sink.borrow().clone();
    let written = sink.write(cx, controller, chunk);
    react(cx, written, &[controller], |cx, values, result| {
        let state = data::<Controller>(cx, values[0]);
        let stream = data::<Writable>(cx, state.stream);
        let writing = stream.writing.take();
        match result {
            Ok(_) => {
                resolve(cx, writing, Value::Undefined);
                state.queue.pop(cx);
                update_backpressure(cx, &stream);
                advance(cx, values[0]);
            }
            Err(reason) => {
                if stream.state.get() == Status::Writable {
                    state.clear_algorithms();
                }
                reject(cx, writing, reason);
                deal_with_rejection(cx, state.stream, reason);
            }
        }
        Ok(Value::Undefined)
    });
}

fn construct(cx: &mut Cx) -> JsResult {
    let object = object_argument(cx, 0)?;
    let strategy = Strategy::from_argument(cx, 1)?;
    let abort = callback(cx, object, "abort")?;
    let close = callback(cx, object, "close")?;
    let start_method = callback(cx, object, "start")?;
    if cx.member(object, "type")?.is_some() {
        return range_error(cx, "The type of the sink is not known");
    }
    let write = callback(cx, object, "write")?;
    let mark = strategy.high_water_mark(cx, 1.0)?;
    let object = object.map_or(Value::Null, Value::Object);
    let stream = cx.construct(Writable::default())?;
    let sink = Sink::Script { object, write, close, abort };
    let controller = create_controller(cx, stream, sink, mark, strategy.size)?;
    let result = if start_method.is_undefined() {
        start_method
    } else {
        cx.vm.call(start_method, object, &[controller])?
    };
    start(cx, controller, result);
    Ok(stream)
}

pub const WRITABLE_STREAM: Interface =
    interface("WritableStream").everywhere().constructor(0, construct).members(&[
        Get("locked", |cx| Ok(is_locked(cx, cx.this).into())),
        Async("abort", 0, |cx| {
            if is_locked(cx, cx.this) {
                return cx.type_error("The stream is locked to a writer");
            }
            Ok(abort(cx, cx.this, cx.arg(0)))
        }),
        Async("close", 0, |cx| {
            if is_locked(cx, cx.this) {
                return cx.type_error("The stream is locked to a writer");
            }
            if cx.state::<Writable>()?.is_closing() {
                return cx.type_error("The stream is closed already");
            }
            Ok(close(cx, cx.this))
        }),
        Method("getWriter", 0, |cx| writer::acquire(cx, cx.this)),
    ]);

pub const WRITABLE_CONTROLLER: Interface =
    interface("WritableStreamDefaultController").everywhere().members(&[
        Get("signal", |cx| Ok(cx.state::<Controller>()?.signal)),
        Method("error", 0, |cx| {
            error(cx, cx.this, cx.arg(0));
            Ok(Value::Undefined)
        }),
    ]);
