//! <https://streams.spec.whatwg.org/#readablestreamdefaultreader-read-all-bytes>

use super::readable::cancel;
use super::reader::{self, ReadRequest, Reader};
use super::{data, hidden, new_hidden, new_type_error};
use crate::webidl::Cx;
use spook_js::{HostData, JsResult, Shape, Tracer, Value};
use std::cell::{Cell, RefCell};

type Finish = dyn FnOnce(&mut Cx, &[Value], Result<Vec<u8>, Value>);

/// Gathers all bytes of a stream.
#[derive(Default)]
struct Collect {
    reader: Value,
    bytes: RefCell<Vec<u8>>,
    /// Whether to read on, as a chunk came.
    again: Cell<bool>,
    reading: Cell<bool>,
    values: Vec<Value>,
    finish: RefCell<Option<Box<Finish>>>,
}

impl HostData for Collect {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.reader);
        self.values.iter().for_each(|v| tracer.value(*v));
        tracer.add_bytes(self.bytes.borrow().len());
    }
}

/// Reads a stream to its end and calls `f` with what there was, and with values
/// that are kept until then.
pub fn collect(
    cx: &mut Cx,
    stream: Value,
    values: Vec<Value>,
    f: impl FnOnce(&mut Cx, &[Value], Result<Vec<u8>, Value>) + 'static,
) -> JsResult<()> {
    let reader = reader::acquire(cx, stream, false)?;
    let finish: Box<Finish> = Box::new(f);
    let collect = Collect { reader, values, finish: RefCell::new(Some(finish)), ..Collect::default() };
    let collect = new_hidden(cx, collect);
    read_on(cx, collect);
    Ok(())
}

fn read_on(cx: &mut Cx, collect: Value) {
    let state = hidden::<Collect>(cx, collect);
    state.again.set(true);
    // Chunks that are there already come while this reads.
    if state.reading.replace(true) {
        return;
    }
    while state.again.take() {
        reader::read(cx, state.reader, ReadRequest::Collect(collect));
    }
    state.reading.set(false);
}

pub fn chunk(cx: &mut Cx, collect: Value, chunk: Value) {
    let is_bytes = chunk.as_object().is_some_and(|o| matches!(cx.vm.shape(o), Shape::View("Uint8Array", ..)));
    let bytes = cx.vm.buffer_source_bytes(chunk).filter(|_| is_bytes);
    let Some(bytes) = bytes else {
        let reason = new_type_error(cx, "The stream has a chunk that is not a Uint8Array");
        let stream = data::<Reader>(cx, hidden::<Collect>(cx, collect).reader).stream.get();
        cancel(cx, stream, reason);
        return finish(cx, collect, Some(reason));
    };
    cx.vm.add_external_bytes(bytes.len());
    hidden::<Collect>(cx, collect).bytes.borrow_mut().extend(bytes);
    read_on(cx, collect);
}

pub fn finish(cx: &mut Cx, collect: Value, error: Option<Value>) {
    let state = hidden::<Collect>(cx, collect);
    let finish = state.finish.take();
    if let Some(finish) = finish {
        cx.hold(&state.values);
        let bytes = state.bytes.take();
        finish(cx, &state.values, error.map_or(Ok(bytes), Err));
    }
}
