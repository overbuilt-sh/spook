//! <https://streams.spec.whatwg.org/#rs-class>

use super::bytes::Bytes;
use super::controller;
use super::iterator;
use super::reader::{self, Reader};
use super::source::Source;
use super::strategy::Strategy;
use super::transform::sides;
use super::writable::{self, Writable};
use super::{
    callback, data, iterable, object_argument, pipe, range_error, reject, rejected, resolve, resolved,
    set_handled, tee, without_value,
};
use crate::fetch::arriving::Arriving;
use crate::webidl::Member::{Async, AsyncIterable, Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Readable,
    Closed,
    /// With the reason.
    Errored(Value),
}

#[derive(Default)]
pub struct Readable {
    pub state: Cell<Status>,
    /// Undefined unless the stream is locked.
    pub reader: Cell<Value>,
    pub controller: Cell<Value>,
    pub disturbed: Cell<bool>,
    /// How many streams this is a branch of, one in the other.
    pub depth: Cell<u32>,
}

impl State for Readable {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.reader.get());
        tracer.value(self.controller.get());
        if let Status::Errored(reason) = self.state.get() {
            tracer.value(reason);
        }
    }
}

pub fn is_readable(cx: &Cx, value: Value) -> bool {
    cx.state_of::<Readable>(value).is_some()
}

pub fn is_locked(cx: &Cx, stream: Value) -> bool {
    !data::<Readable>(cx, stream).reader.get().is_undefined()
}

pub fn is_disturbed(cx: &Cx, stream: Value) -> bool {
    data::<Readable>(cx, stream).disturbed.get()
}

/// A stream whose chunks come from the browser. It asks for them once `started`
/// is settled.
pub fn create(cx: &mut Cx, source: Source, high_water_mark: f64, size: Value, started: Value) -> JsResult {
    let stream = cx.create("ReadableStream", Readable::default())?;
    let controller = controller::create(cx, stream, source, high_water_mark, size, None)?;
    controller::start(cx, controller, started);
    Ok(stream)
}

pub fn create_bytes(cx: &mut Cx, source: Source) -> JsResult {
    let stream = cx.create("ReadableStream", Readable::default())?;
    let controller = controller::create(cx, stream, source, 0.0, Value::Undefined, Some(Bytes::default()))?;
    controller::start(cx, controller, Value::Undefined);
    Ok(stream)
}

/// A byte stream over something that is there already.
pub fn from_bytes(cx: &mut Cx, bytes: std::sync::Arc<[u8]>) -> JsResult {
    let is_empty = bytes.is_empty();
    let stream = create_bytes(cx, Source::Bytes(bytes, Default::default()))?;
    if is_empty {
        super::bytes::close(cx, data::<Readable>(cx, stream).controller.get())?;
    }
    Ok(stream)
}

/// A byte stream over something that is on its way.
pub fn arriving(cx: &mut Cx, body: Rc<Arriving>) -> JsResult {
    create_bytes(cx, Source::Arriving(body))
}

/// Adds bytes to a byte stream of the browser.
pub fn feed(cx: &mut Cx, stream: Value, bytes: Vec<u8>) -> JsResult<()> {
    let view = super::bytes::View::of_bytes(cx, bytes);
    super::bytes::enqueue(cx, data::<Readable>(cx, stream).controller.get(), &view)
}

/// Ends such a stream, if it is still open.
pub fn end(cx: &mut Cx, stream: Value) {
    let state = data::<Readable>(cx, stream);
    if matches!(state.state.get(), Status::Readable) {
        let controller = state.controller.get();
        let mut result = super::bytes::close(cx, controller);
        if result.is_ok() && super::bytes::has_pull_intos(cx, controller) {
            result = super::bytes::respond(cx, controller, 0);
        }
        cx.check(result.map(|()| Value::Undefined));
    }
}

pub fn is_open(cx: &Cx, stream: Value) -> bool {
    matches!(data::<Readable>(cx, stream).state.get(), Status::Readable)
}

pub fn controller(cx: &Cx, stream: Value) -> Value {
    data::<Readable>(cx, stream).controller.get()
}

/// Ends a stream of the browser with an error.
pub fn fail(cx: &mut Cx, stream: Value, reason: Value) {
    controller::error(cx, data::<Readable>(cx, stream).controller.get(), reason);
}

/// <https://streams.spec.whatwg.org/#readable-stream-cancel>
pub fn cancel(cx: &mut Cx, stream: Value, reason: Value) -> Value {
    let state = data::<Readable>(cx, stream);
    state.disturbed.set(true);
    match state.state.get() {
        Status::Closed => return resolved(cx, Value::Undefined),
        Status::Errored(reason) => return rejected(cx, reason),
        Status::Readable => {}
    }
    close(cx, stream);
    let reader = data::<Reader>(cx, state.reader.get());
    if reader.is_byob {
        for request in reader.take_requests(cx) {
            request.close(cx, Value::Undefined);
        }
    }
    let cancelled = controller::cancel_steps(cx, state.controller.get(), reason);
    without_value(cx, cancelled)
}

/// <https://streams.spec.whatwg.org/#readable-stream-close>
pub fn close(cx: &mut Cx, stream: Value) {
    let state = data::<Readable>(cx, stream);
    state.state.set(Status::Closed);
    let reader = data::<Reader>(cx, state.reader.get());
    resolve(cx, reader.closed.get(), Value::Undefined);
    if !reader.is_byob {
        for request in reader.take_requests(cx) {
            request.close(cx, Value::Undefined);
        }
    }
}

/// <https://streams.spec.whatwg.org/#readable-stream-error>
pub fn error(cx: &mut Cx, stream: Value, reason: Value) {
    let state = data::<Readable>(cx, stream);
    state.state.set(Status::Errored(reason));
    let reader = data::<Reader>(cx, state.reader.get());
    reject(cx, reader.closed.get(), reason);
    set_handled(cx, reader.closed.get());
    for request in reader.take_requests(cx) {
        request.error(cx, reason);
    }
}

/// <https://streams.spec.whatwg.org/#readablestream-tee>
pub fn tee(cx: &mut Cx, stream: Value, clones: bool) -> JsResult<[Value; 2]> {
    tee::tee(cx, stream, clones)
}

/// Locks a stream and says that it was read.
pub fn use_up(cx: &mut Cx, stream: Value) -> JsResult<()> {
    data::<Readable>(cx, stream).disturbed.set(true);
    reader::acquire(cx, stream, false).map(|_| ())
}

/// Pipes a stream to a transform. Returns the readable side of that.
pub fn pipe_through(cx: &mut Cx, stream: Value, transform: Value) -> JsResult {
    let (readable, writable) = sides(cx, transform);
    let done = pipe::pipe(cx, stream, writable, pipe::Options::default())?;
    set_handled(cx, done);
    Ok(readable)
}

fn construct(cx: &mut Cx) -> JsResult {
    let object = object_argument(cx, 0)?;
    let strategy = Strategy::from_argument(cx, 1)?;
    let auto_allocate = match cx.member(object, "autoAllocateChunkSize")? {
        Some(size) => Some(cx.whole(size)?),
        None => None,
    };
    let cancel = callback(cx, object, "cancel")?;
    let pull = callback(cx, object, "pull")?;
    let start = callback(cx, object, "start")?;
    let bytes = match cx.member_string(object, "type")?.as_deref() {
        Some("bytes") => Some(Bytes::new(auto_allocate)),
        Some(_) => return cx.type_error("The type of the source is not known"),
        None => None,
    };
    let object = object.map_or(Value::Null, Value::Object);
    let source = Source::Script { object, pull, cancel };
    let stream = cx.construct(Readable::default())?;
    let controller = if bytes.is_some() {
        if !strategy.size.is_undefined() {
            return range_error(cx, "Byte streams measure chunks by themselves");
        }
        let mark = strategy.high_water_mark(cx, 0.0)?;
        if auto_allocate == Some(0) {
            return cx.type_error("The size of new chunks is 0");
        }
        controller::create(cx, stream, source, mark, Value::Undefined, bytes)?
    } else {
        let mark = strategy.high_water_mark(cx, 1.0)?;
        controller::create(cx, stream, source, mark, strategy.size, None)?
    };
    let result = if start.is_undefined() { start } else { cx.vm.call(start, object, &[controller])? };
    controller::start(cx, controller, result);
    Ok(stream)
}

pub const READABLE_STREAM: Interface =
    interface("ReadableStream").everywhere().constructor(0, construct).members(&[
        Static("from", 1, |cx| iterable::from(cx, cx.arg(0))),
        Get("locked", |cx| Ok(is_locked(cx, cx.this).into())),
        Async("cancel", 0, |cx| {
            if is_locked(cx, cx.this) {
                return cx.type_error("The stream is locked to a reader");
            }
            Ok(cancel(cx, cx.this, cx.arg(0)))
        }),
        Method("getReader", 0, |cx| {
            let options = cx.dict(0)?;
            match cx.member_string(options, "mode")?.as_deref() {
                None => reader::acquire(cx, cx.this, false),
                Some("byob") => reader::acquire(cx, cx.this, true),
                Some(_) => cx.type_error("The mode is not known"),
            }
        }),
        Method("pipeThrough", 1, |cx| {
            let pair = cx.dict(0)?;
            let readable = cx.member(pair, "readable")?.unwrap_or_default();
            if !is_readable(cx, readable) {
                return cx.type_error("The member 'readable' is not a ReadableStream");
            }
            cx.hold(&[readable]);
            let writable = cx.member(pair, "writable")?.unwrap_or_default();
            if cx.state_of::<Writable>(writable).is_none() {
                return cx.type_error("The member 'writable' is not a WritableStream");
            }
            cx.hold(&[writable]);
            let options = pipe::Options::from_argument(cx, 1)?;
            if is_locked(cx, cx.this) || writable::is_locked(cx, writable) {
                return cx.type_error("The stream is locked");
            }
            let done = pipe::pipe(cx, cx.this, writable, options)?;
            set_handled(cx, done);
            Ok(readable)
        }),
        Async("pipeTo", 1, |cx| {
            let target = cx.arg(0);
            if cx.state_of::<Writable>(target).is_none() {
                return cx.type_error("The argument is not a WritableStream");
            }
            let options = pipe::Options::from_argument(cx, 1)?;
            if is_locked(cx, cx.this) || writable::is_locked(cx, target) {
                return cx.type_error("The stream is locked");
            }
            pipe::pipe(cx, cx.this, target, options)
        }),
        Method("tee", 0, |cx| {
            let branches = tee(cx, cx.this, false)?;
            Ok(cx.vm.new_array(branches.to_vec()).into())
        }),
        AsyncIterable(iterator::values),
    ]);
