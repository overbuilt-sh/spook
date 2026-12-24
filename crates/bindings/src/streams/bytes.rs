//! <https://streams.spec.whatwg.org/#rbs-controller-class>

use super::byob::ByobRequest;
use super::controller::{Controller, clear_and_close, error, pull_if_needed};
use super::readable::{Readable, Status};
use super::reader::{self, ReadRequest, Reader};
use super::{data, new_type_error, number_or_null, range_error};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{Error, JsResult, ObjectId, Shape, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// A typed array or `DataView` that a script gave.
pub struct View {
    kind: &'static str,
    pub buffer: ObjectId,
    pub offset: usize,
    /// In bytes.
    pub length: usize,
    /// How many bytes an element has.
    pub size: usize,
}

impl View {
    pub fn new(cx: &mut Cx, value: Value) -> JsResult<Self> {
        let shape = value.as_object().map(|object| cx.vm.shape(object));
        let Some(Shape::View(kind, buffer, offset, _)) = shape else {
            return cx.type_error("The argument is not a view on a buffer");
        };
        if !cx.vm.is_plain_buffer(buffer) {
            return cx.type_error("The buffer is shared or resizable");
        }
        let length = cx.vm.buffer_source_range(value).map_or(0, |(_, _, length)| length);
        let size = match kind {
            "Int16Array" | "Uint16Array" | "Float16Array" => 2,
            "Int32Array" | "Uint32Array" | "Float32Array" => 4,
            "Float64Array" | "BigInt64Array" | "BigUint64Array" => 8,
            _ => 1,
        };
        Ok(Self { kind, buffer, offset, length, size })
    }

    /// All of a new buffer with these bytes.
    pub fn of_bytes(cx: &mut Cx, bytes: Vec<u8>) -> Self {
        let length = bytes.len();
        cx.vm.add_external_bytes(length);
        let buffer = cx.vm.new_array_buffer(bytes);
        Self { kind: "Uint8Array", buffer, offset: 0, length, size: 1 }
    }
}

/// A part of a buffer that waits to be read.
#[derive(Clone, Copy)]
struct Entry {
    buffer: ObjectId,
    offset: usize,
    length: usize,
}

/// Who a buffer is filled for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    Default,
    Byob,
    /// The reader was released.
    Nobody,
}

/// <https://streams.spec.whatwg.org/#pull-into-descriptor>
#[derive(Clone, Copy)]
struct PullInto {
    buffer: ObjectId,
    buffer_length: usize,
    offset: usize,
    length: usize,
    filled: usize,
    /// How much has to be filled before the reader gets it.
    minimum: usize,
    size: usize,
    kind: &'static str,
    reader: For,
}

#[derive(Default)]
pub struct Bytes {
    auto_allocate: Option<usize>,
    /// The current `ReadableStreamBYOBRequest`, if a script asked for it.
    request: Cell<Value>,
    pull_intos: RefCell<VecDeque<PullInto>>,
    queue: RefCell<VecDeque<Entry>>,
}

impl Bytes {
    pub fn new(auto_allocate: Option<usize>) -> Self {
        Self { auto_allocate, ..Self::default() }
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.request.get());
        self.pull_intos.borrow().iter().for_each(|p| tracer.object(p.buffer));
        self.queue.borrow().iter().for_each(|entry| tracer.object(entry.buffer));
    }

    /// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-clear-pending-pull-intos>
    pub fn reset(&self, cx: &Cx) {
        self.invalidate_request(cx);
        self.pull_intos.take();
        self.queue.take();
    }

    /// The `[[ReleaseSteps]]`
    pub fn release(&self) {
        let mut pull_intos = self.pull_intos.borrow_mut();
        pull_intos.truncate(1);
        if let Some(first) = pull_intos.front_mut() {
            first.reader = For::Nobody;
        }
    }

    fn invalidate_request(&self, cx: &Cx) {
        if let Some(request) = cx.state_of::<ByobRequest>(self.request.take()) {
            request.controller.take();
            request.view.set(Value::Null);
        }
    }

    fn first(&self) -> Option<PullInto> {
        self.pull_intos.borrow().front().copied()
    }

    fn set_first(&self, pull_into: PullInto) {
        if let Some(first) = self.pull_intos.borrow_mut().front_mut() {
            *first = pull_into;
        }
    }

    fn shift(&self, cx: &mut Cx) -> Option<PullInto> {
        let first = self.pull_intos.borrow_mut().pop_front()?;
        cx.hold(&[first.buffer.into()]);
        Some(first)
    }

    pub fn has_pull_intos(&self) -> bool {
        !self.pull_intos.borrow().is_empty()
    }
}

/// The state of a controller of a byte stream, split in two.
macro_rules! state {
    ($cx:expr, $controller:expr, $state:ident, $bytes:ident) => {
        let $state = data::<Controller>($cx, $controller);
        let nothing = Bytes::default();
        let $bytes = $state.bytes.as_ref().unwrap_or(&nothing);
    };
}

fn stream_state(cx: &Cx, state: &Controller) -> Status {
    data::<Readable>(cx, state.stream).state.get()
}

/// Whether the stream has a reader of a kind.
fn has_reader(cx: &Cx, state: &Controller, is_byob: bool) -> bool {
    let reader = data::<Readable>(cx, state.stream).reader.get();
    cx.state_of::<Reader>(reader).is_some_and(|reader| reader.is_byob == is_byob)
}

pub fn has_pull_intos(cx: &Cx, controller: Value) -> bool {
    data::<Controller>(cx, controller).bytes.as_ref().is_some_and(Bytes::has_pull_intos)
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-close>
pub fn close(cx: &mut Cx, controller: Value) -> JsResult<()> {
    state!(cx, controller, state, bytes);
    if !state.is_open(cx) {
        return Ok(());
    }
    if state.queue.total.get() > 0.0 {
        state.close_requested.set(true);
        return Ok(());
    }
    if bytes.first().is_some_and(|first| first.filled % first.size != 0) {
        let reason = new_type_error(cx, "The stream ends within an element");
        error(cx, controller, reason);
        return Err(Error::Exception(reason));
    }
    clear_and_close(cx, &state);
    Ok(())
}

/// Gives a buffer to the reader that waits for it.
/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-commit-pull-into-descriptor>
fn commit(cx: &mut Cx, state: &Controller, pull_into: &PullInto) -> JsResult<()> {
    let is_done = stream_state(cx, state) == Status::Closed;
    let view = filled_view(cx, pull_into)?;
    reader::fulfill(cx, state.stream, view, is_done);
    Ok(())
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-convert-pull-into-descriptor>
fn filled_view(cx: &mut Cx, pull_into: &PullInto) -> JsResult {
    let buffer = cx.vm.transfer_array_buffer(pull_into.buffer)?;
    let length = pull_into.filled / pull_into.size;
    Ok(cx.vm.new_view(pull_into.kind, buffer, pull_into.offset, length).into())
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-enqueue>
pub fn enqueue(cx: &mut Cx, controller: Value, view: &View) -> JsResult<()> {
    state!(cx, controller, state, bytes);
    if !state.is_open(cx) {
        return Ok(());
    }
    let buffer = cx.vm.transfer_array_buffer(view.buffer)?;
    let entry = Entry { buffer, offset: view.offset, length: view.length };
    if let Some(mut first) = bytes.first() {
        first.buffer = cx.vm.transfer_array_buffer(first.buffer)?;
        bytes.invalidate_request(cx);
        bytes.set_first(first);
        if first.reader == For::Nobody {
            enqueue_released(cx, &state, bytes, &first);
        }
    }
    if has_reader(cx, &state, false) {
        let reader = data::<Reader>(cx, data::<Readable>(cx, state.stream).reader.get());
        while state.queue.total.get() > 0.0
            && let Some(request) = reader.take_request(cx)
        {
            fill_request(cx, controller, request);
        }
        if reader::waiting(cx, state.stream) == 0 {
            push(&state, bytes, entry);
        } else {
            bytes.shift(cx);
            let view = cx.vm.new_view("Uint8Array", buffer, entry.offset, entry.length);
            reader::fulfill(cx, state.stream, view.into(), false);
        }
    } else {
        push(&state, bytes, entry);
        if has_reader(cx, &state, true) {
            for filled in fill_pull_intos(cx, &state, bytes) {
                commit(cx, &state, &filled)?;
            }
        }
    }
    pull_if_needed(cx, controller);
    Ok(())
}

fn push(state: &Controller, bytes: &Bytes, entry: Entry) {
    bytes.queue.borrow_mut().push_back(entry);
    state.queue.total.set(state.queue.total.get() + entry.length as f64);
}

/// Puts a copy of some bytes in the queue.
fn push_copy(cx: &mut Cx, state: &Controller, bytes: &Bytes, buffer: ObjectId, offset: usize, length: usize) {
    let copy = cx.vm.array_buffer_bytes(buffer.into()).and_then(|memory| {
        let memory = memory.borrow();
        memory.get(offset..offset + length).map(<[u8]>::to_vec)
    });
    if let Some(copy) = copy {
        cx.vm.add_external_bytes(length);
        let buffer = cx.vm.new_array_buffer(copy);
        push(state, bytes, Entry { buffer, offset: 0, length });
    }
}

/// What was filled for a reader that is gone is for the next one.
/// <https://streams.spec.whatwg.org/#abstract-opdef-readablebytestreamcontrollerenqueuedetachedpullintotoqueue>
fn enqueue_released(cx: &mut Cx, state: &Controller, bytes: &Bytes, pull_into: &PullInto) {
    if pull_into.filled > 0 {
        push_copy(cx, state, bytes, pull_into.buffer, pull_into.offset, pull_into.filled);
    }
    bytes.shift(cx);
}

/// Moves bytes from the queue to a buffer. Returns whether that is enough for the reader.
/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-fill-pull-into-descriptor-from-queue>
fn fill(cx: &Cx, state: &Controller, bytes: &Bytes, pull_into: &mut PullInto) -> bool {
    let most = (state.queue.total.get() as usize).min(pull_into.length - pull_into.filled);
    let filled = pull_into.filled + most;
    let aligned = filled - filled % pull_into.size;
    let is_ready = aligned >= pull_into.minimum;
    let mut left = if is_ready { aligned - pull_into.filled } else { most };
    let target = cx.vm.array_buffer_bytes(pull_into.buffer.into());
    let mut queue = bytes.queue.borrow_mut();
    while left > 0
        && let Some(entry) = queue.front_mut()
    {
        let count = left.min(entry.length);
        let start = pull_into.offset + pull_into.filled;
        let source = cx.vm.array_buffer_bytes(entry.buffer.into());
        if let (Some(source), Some(target)) = (source, &target)
            && !source.is_same(target)
            && let Some(source) = source.borrow().get(entry.offset..entry.offset + count)
            && let Some(target) = target.borrow_mut().get_mut(start..start + count)
        {
            target.copy_from_slice(source);
        }
        entry.offset += count;
        entry.length -= count;
        if entry.length == 0 {
            queue.pop_front();
        }
        state.queue.total.set(state.queue.total.get() - count as f64);
        pull_into.filled += count;
        left -= count;
    }
    is_ready
}

/// Fills waiting buffers from the queue. Returns those that are ready.
/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-process-pull-into-descriptors-using-queue>
fn fill_pull_intos(cx: &mut Cx, state: &Controller, bytes: &Bytes) -> Vec<PullInto> {
    let mut ready = Vec::new();
    while state.queue.total.get() > 0.0
        && let Some(mut first) = bytes.first()
    {
        if fill(cx, state, bytes, &mut first) {
            bytes.shift(cx);
            ready.push(first);
        } else {
            bytes.set_first(first);
        }
    }
    ready
}

/// <https://streams.spec.whatwg.org/#abstract-opdef-readablebytestreamcontrollerfillreadrequestfromqueue>
fn fill_request(cx: &mut Cx, controller: Value, request: ReadRequest) {
    state!(cx, controller, state, bytes);
    let Some(entry) = bytes.queue.borrow_mut().pop_front() else { return };
    cx.hold(&[entry.buffer.into()]);
    state.queue.total.set(state.queue.total.get() - entry.length as f64);
    queue_drained(cx, controller);
    let view = cx.vm.new_view("Uint8Array", entry.buffer, entry.offset, entry.length);
    request.chunk(cx, view.into());
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-handle-queue-drain>
fn queue_drained(cx: &mut Cx, controller: Value) {
    let state = data::<Controller>(cx, controller);
    if state.queue.total.get() == 0.0 && state.close_requested.get() {
        clear_and_close(cx, &state);
    } else {
        pull_if_needed(cx, controller);
    }
}

pub fn pull_steps(cx: &mut Cx, controller: Value, request: ReadRequest) {
    state!(cx, controller, state, bytes);
    if state.queue.total.get() > 0.0 {
        return fill_request(cx, controller, request);
    }
    if let Some(length) = bytes.auto_allocate {
        let made = new_empty_buffer(cx, length);
        let buffer = match made {
            Ok(buffer) => buffer,
            Err(Error::Exception(reason)) => return request.error(cx, reason),
            Err(Error::Terminated) => return,
        };
        bytes.pull_intos.borrow_mut().push_back(PullInto {
            buffer,
            buffer_length: length,
            offset: 0,
            length,
            filled: 0,
            minimum: 1,
            size: 1,
            kind: "Uint8Array",
            reader: For::Default,
        });
    }
    reader::add(cx, state.stream, request);
    pull_if_needed(cx, controller);
}

fn new_empty_buffer(cx: &mut Cx, length: usize) -> JsResult<ObjectId> {
    let bytes = cx.vm.zeroed(length)?;
    Ok(cx.vm.new_array_buffer(bytes))
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-pull-into>
pub fn pull_into(cx: &mut Cx, controller: Value, view: &View, min: usize, request: ReadRequest) {
    state!(cx, controller, state, bytes);
    let buffer = match cx.vm.transfer_array_buffer(view.buffer) {
        Ok(buffer) => buffer,
        Err(Error::Exception(reason)) => return request.error(cx, reason),
        Err(Error::Terminated) => return,
    };
    let buffer_length = cx.vm.array_buffer_bytes(buffer.into()).map_or(0, |memory| memory.borrow().len());
    let mut pull_into = PullInto {
        buffer,
        buffer_length,
        offset: view.offset,
        length: view.length,
        filled: 0,
        minimum: min * view.size,
        size: view.size,
        kind: view.kind,
        reader: For::Byob,
    };
    if !bytes.has_pull_intos() {
        if stream_state(cx, &state) == Status::Closed {
            let empty = cx.vm.new_view(view.kind, buffer, view.offset, 0);
            return request.close(cx, empty.into());
        }
        if state.queue.total.get() > 0.0 {
            if fill(cx, &state, bytes, &mut pull_into) {
                let filled = filled_view(cx, &pull_into).unwrap_or_default();
                queue_drained(cx, controller);
                return request.chunk(cx, filled);
            }
            if state.close_requested.get() {
                let reason = new_type_error(cx, "The stream ends within an element");
                error(cx, controller, reason);
                return request.error(cx, reason);
            }
        }
    }
    let is_first = !bytes.has_pull_intos();
    bytes.pull_intos.borrow_mut().push_back(pull_into);
    reader::add(cx, state.stream, request);
    if is_first {
        pull_if_needed(cx, controller);
    }
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-get-byob-request>
pub fn byob_request(cx: &mut Cx, controller: Value) -> JsResult {
    state!(cx, controller, _state, bytes);
    if bytes.request.get().is_undefined()
        && let Some(first) = bytes.first()
    {
        let (offset, length) = (first.offset + first.filled, first.length - first.filled);
        let view = cx.vm.new_view("Uint8Array", first.buffer, offset, length);
        let request = ByobRequest { controller: Cell::new(controller), view: Cell::new(view.into()) };
        bytes.request.set(cx.create("ReadableStreamBYOBRequest", request)?);
    }
    let request = bytes.request.get();
    Ok(if request.is_undefined() { Value::Null } else { request })
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-respond>
pub fn respond(cx: &mut Cx, controller: Value, count: usize) -> JsResult<()> {
    state!(cx, controller, state, bytes);
    let Some(mut first) = bytes.first() else { return Ok(()) };
    check_count(cx, &state, &first, count)?;
    first.buffer = cx.vm.transfer_array_buffer(first.buffer)?;
    respond_with(cx, controller, first, count)
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-respond-with-new-view>
pub fn respond_with_new_view(cx: &mut Cx, controller: Value, view: &View) -> JsResult<()> {
    state!(cx, controller, state, bytes);
    let Some(mut first) = bytes.first() else { return Ok(()) };
    let buffer_length =
        cx.vm.array_buffer_bytes(view.buffer.into()).map_or(0, |memory| memory.borrow().len());
    let fits = first.offset + first.filled == view.offset && first.buffer_length == buffer_length;
    if (view.length == 0) == (stream_state(cx, &state) == Status::Closed) && !fits {
        return range_error(cx, "The view is not on the same part of the buffer");
    }
    check_count(cx, &state, &first, view.length)?;
    first.buffer = cx.vm.transfer_array_buffer(view.buffer)?;
    respond_with(cx, controller, first, view.length)
}

/// Whether so many bytes can have been written.
fn check_count(cx: &mut Cx, state: &Controller, first: &PullInto, count: usize) -> JsResult<()> {
    if stream_state(cx, state) == Status::Closed {
        if count > 0 {
            return cx.type_error("The stream is closed");
        }
    } else if count == 0 {
        return cx.type_error("No bytes were written");
    } else if count > first.length - first.filled {
        return range_error(cx, "The buffer has not that many bytes");
    }
    Ok(())
}

/// <https://streams.spec.whatwg.org/#readable-byte-stream-controller-respond-internal>
fn respond_with(cx: &mut Cx, controller: Value, mut first: PullInto, count: usize) -> JsResult<()> {
    state!(cx, controller, state, bytes);
    bytes.invalidate_request(cx);
    bytes.set_first(first);
    if stream_state(cx, &state) == Status::Closed {
        if first.reader == For::Nobody {
            bytes.shift(cx);
        }
        if has_reader(cx, &state, true) {
            let waiting = reader::waiting(cx, state.stream);
            let done: Vec<_> = (0..waiting).map_while(|_| bytes.shift(cx)).collect();
            for pull_into in done {
                commit(cx, &state, &pull_into)?;
            }
        }
    } else {
        first.filled += count;
        bytes.set_first(first);
        if first.reader == For::Nobody {
            enqueue_released(cx, &state, bytes, &first);
            for filled in fill_pull_intos(cx, &state, bytes) {
                commit(cx, &state, &filled)?;
            }
        } else if first.filled >= first.minimum {
            bytes.shift(cx);
            // What is less than an element is for the next one.
            let rest = first.filled % first.size;
            first.filled -= rest;
            if rest > 0 {
                push_copy(cx, &state, bytes, first.buffer, first.offset + first.filled, rest);
            }
            let ready = fill_pull_intos(cx, &state, bytes);
            commit(cx, &state, &first)?;
            for filled in ready {
                commit(cx, &state, &filled)?;
            }
        }
    }
    pull_if_needed(cx, controller);
    Ok(())
}

/// How much of the bytes that are there already a stream gets at once.
const PIECE: usize = 64 * 1024;

/// <https://streams.spec.whatwg.org/#readablestream-pull-from-bytes>
pub fn pull_from(cx: &mut Cx, controller: Value, all: &[u8], taken: &Cell<usize>) -> JsResult<()> {
    state!(cx, controller, _state, bytes);
    let left = &all[taken.get().min(all.len())..];
    if let Some(first) = bytes.first() {
        let (start, room) = (first.offset + first.filled, first.length - first.filled);
        let count = left.len().min(room);
        if let Some(memory) = cx.vm.array_buffer_bytes(first.buffer.into())
            && let Some(target) = memory.borrow_mut().get_mut(start..start + count)
        {
            target.copy_from_slice(&left[..count]);
        }
        taken.set(taken.get() + count);
        respond(cx, controller, count)?;
    } else {
        let count = left.len().min(PIECE);
        cx.vm.add_external_bytes(count);
        let buffer = cx.vm.new_array_buffer(left[..count].to_vec());
        taken.set(taken.get() + count);
        enqueue(cx, controller, &View { kind: "Uint8Array", buffer, offset: 0, length: count, size: 1 })?;
    }
    if taken.get() >= all.len() {
        close(cx, controller)?;
        if has_pull_intos(cx, controller) {
            respond(cx, controller, 0)?;
        }
    }
    Ok(())
}

pub const BYTE_CONTROLLER: Interface = interface("ReadableByteStreamController").everywhere().members(&[
    Get("byobRequest", |cx| byob_request(cx, cx.this)),
    Get("desiredSize", |cx| Ok(number_or_null(cx.state::<Controller>()?.desired_size(cx)))),
    Method("close", 0, |cx| {
        if !cx.state::<Controller>()?.is_open(cx) {
            return cx.type_error("The stream is closed already");
        }
        close(cx, cx.this)?;
        Ok(Value::Undefined)
    }),
    Method("enqueue", 1, |cx| {
        let view = View::new(cx, cx.arg(0))?;
        if view.length == 0 {
            return cx.type_error("The chunk is empty");
        }
        if !cx.state::<Controller>()?.is_open(cx) {
            return cx.type_error("The stream is closed already");
        }
        enqueue(cx, cx.this, &view)?;
        Ok(Value::Undefined)
    }),
    Method("error", 0, |cx| {
        error(cx, cx.this, cx.arg(0));
        Ok(Value::Undefined)
    }),
]);
