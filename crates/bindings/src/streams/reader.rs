//! <https://streams.spec.whatwg.org/#default-reader-class> and
//! <https://streams.spec.whatwg.org/#byob-reader-class>

use super::bytes::{self, View};
use super::controller::{self, Controller};
use super::readable::{Readable, Status, cancel};
use super::{
    collect, data, new_promise, new_result, new_type_error, pipe, range_error, reject, rejected, resolve,
    resolved, set_handled, tee, whole_number,
};
use crate::webidl::Member::{self, Async, AsyncGet, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// Who waits for a chunk.
#[derive(Clone, Copy)]
pub enum ReadRequest {
    /// The promise of a `read` method.
    Read(Value),
    /// The promise of an iterator, and its reader.
    Next(Value, Value),
    Tee(Value),
    /// The same with a buffer of one of the branches.
    TeeInto(Value, usize),
    Pipe(Value),
    Collect(Value),
}

/// Stands for the end where a value of an iterator would be.
pub const END: Value = Value::Empty;

impl ReadRequest {
    fn values(&self) -> [Value; 2] {
        match self {
            Self::Next(promise, reader) => [*promise, *reader],
            Self::Read(value)
            | Self::Tee(value)
            | Self::TeeInto(value, _)
            | Self::Pipe(value)
            | Self::Collect(value) => [*value, Value::Undefined],
        }
    }

    pub fn chunk(self, cx: &mut Cx, chunk: Value) {
        match self {
            Self::Read(promise) => {
                let result = new_result(cx, chunk, false);
                resolve(cx, promise, result);
            }
            Self::Next(promise, _) => resolve(cx, promise, chunk),
            Self::Tee(tee) => tee::chunk(cx, tee, chunk),
            Self::TeeInto(tee, branch) => tee::chunk_into(cx, tee, branch, chunk),
            Self::Pipe(pipe) => pipe::chunk(cx, pipe, chunk),
            Self::Collect(collect) => collect::chunk(cx, collect, chunk),
        }
    }

    /// `chunk` is an empty view on a buffer to give back, or undefined.
    pub fn close(self, cx: &mut Cx, chunk: Value) {
        match self {
            Self::Read(promise) => {
                let result = new_result(cx, chunk, true);
                resolve(cx, promise, result);
            }
            Self::Next(promise, reader) => {
                release(cx, reader);
                resolve(cx, promise, END);
            }
            Self::Tee(tee) => tee::close(cx, tee),
            Self::TeeInto(tee, branch) => tee::close_into(cx, tee, branch, chunk),
            // A pipe sees by itself how its streams are doing.
            Self::Pipe(_) => {}
            Self::Collect(collect) => collect::finish(cx, collect, None),
        }
    }

    pub fn error(self, cx: &mut Cx, reason: Value) {
        match self {
            Self::Read(promise) => reject(cx, promise, reason),
            Self::Next(promise, reader) => {
                release(cx, reader);
                reject(cx, promise, reason);
            }
            Self::Tee(tee) | Self::TeeInto(tee, _) => tee::failed(cx, tee),
            Self::Pipe(_) => {}
            Self::Collect(collect) => collect::finish(cx, collect, Some(reason)),
        }
    }
}

#[derive(Default)]
pub struct Reader {
    /// Undefined once released.
    pub stream: Cell<Value>,
    /// The promise for the end of the stream.
    pub closed: Cell<Value>,
    requests: RefCell<VecDeque<ReadRequest>>,
    pub is_byob: bool,
}

impl State for Reader {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.stream.get());
        tracer.value(self.closed.get());
        self.requests.borrow().iter().flat_map(ReadRequest::values).for_each(|v| tracer.value(v));
    }
}

impl Reader {
    fn new(is_byob: bool) -> Self {
        Self { is_byob, ..Self::default() }
    }

    pub fn take_requests(&self, cx: &mut Cx) -> VecDeque<ReadRequest> {
        let requests = self.requests.take();
        requests.iter().for_each(|request| cx.hold(&request.values()));
        requests
    }

    pub fn take_request(&self, cx: &mut Cx) -> Option<ReadRequest> {
        let request = self.requests.borrow_mut().pop_front()?;
        cx.hold(&request.values());
        Some(request)
    }
}

/// How many requests the reader of a stream has.
pub fn waiting(cx: &Cx, stream: Value) -> usize {
    data::<Reader>(cx, data::<Readable>(cx, stream).reader.get()).requests.borrow().len()
}

pub fn add(cx: &mut Cx, stream: Value, request: ReadRequest) {
    let reader = data::<Readable>(cx, stream).reader.get();
    data::<Reader>(cx, reader).requests.borrow_mut().push_back(request);
}

/// <https://streams.spec.whatwg.org/#readable-stream-fulfill-read-request>
pub fn fulfill(cx: &mut Cx, stream: Value, chunk: Value, done: bool) {
    let reader = data::<Readable>(cx, stream).reader.get();
    match data::<Reader>(cx, reader).take_request(cx) {
        Some(request) if done => request.close(cx, chunk),
        Some(request) => request.chunk(cx, chunk),
        None => {}
    }
}

/// Locks a stream to a new reader.
pub fn acquire(cx: &mut Cx, stream: Value, is_byob: bool) -> JsResult {
    check(cx, stream, is_byob)?;
    let interface = if is_byob { "ReadableStreamBYOBReader" } else { "ReadableStreamDefaultReader" };
    let reader = cx.create(interface, Reader::new(is_byob))?;
    lock(cx, reader, stream);
    Ok(reader)
}

fn check(cx: &mut Cx, stream: Value, is_byob: bool) -> JsResult<()> {
    let Some(state) = cx.state_of::<Readable>(stream) else {
        return cx.type_error("The argument is not a ReadableStream");
    };
    if !state.reader.get().is_undefined() {
        return cx.type_error("The stream is locked to a reader already");
    }
    if is_byob && data::<Controller>(cx, state.controller.get()).bytes.is_none() {
        return cx.type_error("The stream is not a byte stream");
    }
    Ok(())
}

/// <https://streams.spec.whatwg.org/#readable-stream-reader-generic-initialize>
fn lock(cx: &mut Cx, reader: Value, stream: Value) {
    let state = data::<Reader>(cx, reader);
    let stream_state = data::<Readable>(cx, stream);
    state.stream.set(stream);
    stream_state.reader.set(reader);
    let closed = match stream_state.state.get() {
        Status::Readable => new_promise(cx),
        Status::Closed => resolved(cx, Value::Undefined),
        Status::Errored(reason) => rejected(cx, reason),
    };
    if stream_state.state.get() != Status::Readable {
        set_handled(cx, closed);
    }
    state.closed.set(closed);
}

/// <https://streams.spec.whatwg.org/#readable-stream-default-reader-read>
pub fn read(cx: &mut Cx, reader: Value, request: ReadRequest) {
    let stream = data::<Reader>(cx, reader).stream.get();
    let state = data::<Readable>(cx, stream);
    state.disturbed.set(true);
    match state.state.get() {
        Status::Closed => request.close(cx, Value::Undefined),
        Status::Errored(reason) => request.error(cx, reason),
        Status::Readable => controller::pull_steps(cx, state.controller.get(), request),
    }
}

/// <https://streams.spec.whatwg.org/#readable-stream-byob-reader-read>
pub fn read_into(cx: &mut Cx, reader: Value, view: &View, min: usize, request: ReadRequest) {
    let stream = data::<Reader>(cx, reader).stream.get();
    let state = data::<Readable>(cx, stream);
    state.disturbed.set(true);
    match state.state.get() {
        Status::Errored(reason) => request.error(cx, reason),
        _ => bytes::pull_into(cx, state.controller.get(), view, min, request),
    }
}

/// <https://streams.spec.whatwg.org/#readable-stream-reader-generic-release>
pub fn release(cx: &mut Cx, reader: Value) {
    let state = data::<Reader>(cx, reader);
    let stream = data::<Readable>(cx, state.stream.get());
    let error = new_type_error(cx, "The reader was released");
    if stream.state.get() == Status::Readable {
        reject(cx, state.closed.get(), error);
    } else {
        state.closed.set(rejected(cx, error));
    }
    set_handled(cx, state.closed.get());
    if let Some(bytes) = &data::<Controller>(cx, stream.controller.get()).bytes {
        bytes.release();
    }
    stream.reader.take();
    state.stream.take();
    for request in state.take_requests(cx) {
        request.error(cx, error);
    }
}

/// The stream, if the reader still has it.
fn active(cx: &mut Cx) -> JsResult {
    let stream = cx.state::<Reader>()?.stream.get();
    if stream.is_undefined() { cx.type_error("The reader was released already") } else { Ok(stream) }
}

const COMMON: &[Member] = &[
    AsyncGet("closed", |cx| Ok(cx.state::<Reader>()?.closed.get())),
    Async("cancel", 0, |cx| {
        let stream = active(cx)?;
        Ok(cancel(cx, stream, cx.arg(0)))
    }),
    Method("releaseLock", 0, |cx| {
        if !cx.state::<Reader>()?.stream.get().is_undefined() {
            release(cx, cx.this);
        }
        Ok(Value::Undefined)
    }),
];

fn construct(cx: &mut Cx, is_byob: bool) -> JsResult {
    let stream = cx.arg(0);
    check(cx, stream, is_byob)?;
    let reader = cx.construct(Reader::new(is_byob))?;
    // Making it may have run a script.
    check(cx, stream, is_byob)?;
    lock(cx, reader, stream);
    Ok(reader)
}

pub const DEFAULT_READER: Interface = interface("ReadableStreamDefaultReader")
    .everywhere()
    .constructor(1, |cx| construct(cx, false))
    .members(&[Async("read", 0, |cx| {
        active(cx)?;
        let promise = new_promise(cx);
        read(cx, cx.this, ReadRequest::Read(promise));
        Ok(promise)
    })])
    .mixins(&[COMMON]);

pub const BYOB_READER: Interface = interface("ReadableStreamBYOBReader")
    .everywhere()
    .constructor(1, |cx| construct(cx, true))
    .members(&[Async("read", 1, |cx| {
        let view = View::new(cx, cx.arg(0))?;
        let options = cx.dict(1)?;
        let min = match cx.member(options, "min")? {
            Some(min) => whole_number(cx, min)?,
            None => 1,
        };
        if view.length == 0 {
            return cx.type_error("The view is empty");
        }
        if min == 0 {
            return cx.type_error("The least number of elements is 0");
        }
        if min > view.length / view.size {
            return range_error(cx, "The view is smaller than the least number of elements");
        }
        active(cx)?;
        let promise = new_promise(cx);
        read_into(cx, cx.this, &view, min, ReadRequest::Read(promise));
        Ok(promise)
    })])
    .mixins(&[COMMON]);
