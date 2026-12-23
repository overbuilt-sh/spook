//! <https://streams.spec.whatwg.org/#abstract-opdef-readablestreamtee>

use super::bytes::{self, View, byob_request, has_pull_intos, respond, respond_with_new_view};
use super::controller::{self, Controller};
use super::readable::{self, Readable};
use super::reader::{self, ReadRequest, Reader};
use super::source::Source;
use super::{data, hidden, new_hidden, new_promise, queue_microtask, range_error, react, resolve, resolved};
use crate::html::structured_clone;
use crate::webidl::Cx;
use spook_js::{Error, HostData, JsResult, Tracer, Value};
use std::cell::Cell;

#[derive(Default)]
struct Tee {
    stream: Value,
    /// For byte streams, this changes with what the branches need.
    reader: Cell<Value>,
    is_bytes: bool,
    /// Whether the second branch gets copies.
    clones: bool,
    reading: Cell<bool>,
    /// Whether a branch wants more while there is a read already.
    again: [Cell<bool>; 2],
    cancelled: [Cell<bool>; 2],
    reasons: [Cell<Value>; 2],
    branches: [Cell<Value>; 2],
    /// The promise that cancelling a branch returns.
    done: Value,
}

impl HostData for Tee {
    fn trace(&self, tracer: &mut Tracer) {
        [self.stream, self.reader.get(), self.done].into_iter().for_each(|v| tracer.value(v));
        self.reasons.iter().chain(&self.branches).for_each(|v| tracer.value(v.get()));
    }
}

impl Tee {
    fn controller(&self, cx: &Cx, branch: usize) -> Value {
        data::<Readable>(cx, self.branches[branch].get()).controller.get()
    }

    fn is_cancelled(&self, branch: usize) -> bool {
        self.cancelled[branch].get()
    }

    /// The branches that somebody still wants.
    fn active(&self) -> impl Iterator<Item = usize> {
        let active = [0, 1].map(|branch| !self.is_cancelled(branch));
        (0..2).filter(move |branch| active[*branch])
    }

    fn fail(&self, cx: &mut Cx, reason: Value) {
        for branch in 0..2 {
            let controller = self.controller(cx, branch);
            controller::error(cx, controller, reason);
        }
    }

    fn settle(&self, cx: &mut Cx) {
        if self.active().next().is_some() {
            resolve(cx, self.done, Value::Undefined);
        }
    }

    fn enqueue(&self, cx: &mut Cx, branch: usize, chunk: Value) {
        let controller = self.controller(cx, branch);
        // An error is in the branch already.
        let _ = if self.is_bytes {
            View::new(cx, chunk).and_then(|view| bytes::enqueue(cx, controller, &view))
        } else {
            controller::enqueue(cx, controller, chunk)
        };
    }

    /// A copy of a chunk, or `None` if that failed and both branches know.
    fn copy(&self, cx: &mut Cx, chunk: Value) -> Option<Value> {
        let copy = if self.is_bytes {
            let bytes = cx.vm.buffer_source_bytes(chunk).unwrap_or_default();
            crate::html::encoding::new_bytes(cx, bytes)
        } else {
            structured_clone::store(cx, chunk, &[]).and_then(|stored| structured_clone::load(cx, &stored))
        };
        match copy {
            Ok(copy) => {
                cx.hold(&[copy]);
                Some(copy)
            }
            Err(Error::Exception(reason)) => {
                self.fail(cx, reason);
                let cancelled = readable::cancel(cx, self.stream, reason);
                resolve(cx, self.done, cancelled);
                None
            }
            Err(Error::Terminated) => None,
        }
    }

    /// Changes the kind of the reader. Nothing waits for the old one.
    fn use_reader(&self, cx: &mut Cx, tee: Value, is_byob: bool) {
        if data::<Reader>(cx, self.reader.get()).is_byob == is_byob {
            return;
        }
        reader::release(cx, self.reader.get());
        if let Ok(reader) = reader::acquire(cx, self.stream, is_byob) {
            self.reader.set(reader);
            forward_errors(cx, tee, reader);
        }
    }
}

/// How often a branch can be teed again. All of the streams react at once to
/// what happens to the first, one within the other.
const DEEPEST: u32 = 100;

pub fn tee(cx: &mut Cx, stream: Value, clones: bool) -> JsResult<[Value; 2]> {
    let depth = data::<Readable>(cx, stream).depth.get() + 1;
    if depth > DEEPEST {
        return range_error(cx, "The stream is a branch of too many streams");
    }
    let reader = reader::acquire(cx, stream, false)?;
    let controller = data::<Readable>(cx, stream).controller.get();
    let is_bytes = data::<Controller>(cx, controller).bytes.is_some();
    let done = new_promise(cx);
    let tee = Tee { stream, reader: Cell::new(reader), is_bytes, clones, done, ..Tee::default() };
    let tee = new_hidden(cx, tee);
    let mut branches = [Value::Undefined; 2];
    for (index, branch) in branches.iter_mut().enumerate() {
        let source = Source::Tee(tee, index);
        *branch = if is_bytes {
            readable::create_bytes(cx, source)?
        } else {
            readable::create(cx, source, 1.0, Value::Undefined, Value::Undefined)?
        };
        data::<Readable>(cx, *branch).depth.set(depth);
        hidden::<Tee>(cx, tee).branches[index].set(*branch);
    }
    forward_errors(cx, tee, reader);
    Ok(branches)
}

fn forward_errors(cx: &mut Cx, tee: Value, reader: Value) {
    let closed = data::<Reader>(cx, reader).closed.get();
    react(cx, closed, &[tee, reader], |cx, values, result| {
        let state = hidden::<Tee>(cx, values[0]);
        if let Err(reason) = result
            && state.reader.get() == values[1]
        {
            state.fail(cx, reason);
            state.settle(cx);
        }
        Ok(Value::Undefined)
    });
}

pub fn pull(cx: &mut Cx, tee: Value, branch: usize) -> Value {
    let state = hidden::<Tee>(cx, tee);
    if state.reading.replace(true) {
        state.again[branch].set(true);
        return resolved(cx, Value::Undefined);
    }
    let controller = state.controller(cx, branch);
    let request = if state.is_bytes { byob_request(cx, controller) } else { Ok(Value::Null) };
    let view = cx.state_of::<super::byob::ByobRequest>(request.unwrap_or_default()).map(|r| r.view.get());
    match view.map(|view| View::new(cx, view)) {
        Some(Ok(view)) => {
            state.use_reader(cx, tee, true);
            reader::read_into(cx, state.reader.get(), &view, 1, ReadRequest::TeeInto(tee, branch));
        }
        _ => {
            state.use_reader(cx, tee, false);
            reader::read(cx, state.reader.get(), ReadRequest::Tee(tee));
        }
    }
    resolved(cx, Value::Undefined)
}

pub fn cancel(cx: &mut Cx, tee: Value, branch: usize, reason: Value) -> Value {
    let state = hidden::<Tee>(cx, tee);
    state.cancelled[branch].set(true);
    state.reasons[branch].set(reason);
    if state.active().next().is_none() {
        let reasons = state.reasons.each_ref().map(Cell::get);
        let reasons = cx.vm.new_array(reasons.to_vec());
        let cancelled = readable::cancel(cx, state.stream, reasons.into());
        resolve(cx, state.done, cancelled);
    }
    state.done
}

/// The branches get the chunk a little later, so that an error of the stream
/// can be there before.
pub fn chunk(cx: &mut Cx, tee: Value, chunk: Value) {
    queue_microtask(cx, vec![tee, chunk], |cx, values| {
        let (state, chunk) = (hidden::<Tee>(cx, values[0]), values[1]);
        state.again.iter().for_each(|again| again.set(false));
        let mut second = chunk;
        let copies = if state.is_bytes { state.active().count() == 2 } else { state.clones };
        if copies && !state.is_cancelled(1) {
            match state.copy(cx, chunk) {
                Some(copy) => second = copy,
                None => return,
            }
        }
        for (branch, chunk) in [chunk, second].into_iter().enumerate() {
            if !state.is_cancelled(branch) {
                state.enqueue(cx, branch, chunk);
            }
        }
        go_on(cx, values[0]);
    });
}

fn go_on(cx: &mut Cx, tee: Value) {
    let state = hidden::<Tee>(cx, tee);
    state.reading.set(false);
    if let Some(branch) = state.again.iter().position(Cell::get) {
        pull(cx, tee, branch);
    }
}

/// The same for a chunk that is in the buffer of one branch.
pub fn chunk_into(cx: &mut Cx, tee: Value, branch: usize, chunk: Value) {
    queue_microtask(cx, vec![tee, chunk], move |cx, values| {
        let (state, chunk) = (hidden::<Tee>(cx, values[0]), values[1]);
        state.again.iter().for_each(|again| again.set(false));
        let other = 1 - branch;
        let mut copy = None;
        if !state.is_cancelled(other) {
            copy = state.copy(cx, chunk);
            if copy.is_none() {
                return;
            }
        }
        if !state.is_cancelled(branch) {
            give_back(cx, &state, branch, chunk);
        }
        if let Some(copy) = copy {
            state.enqueue(cx, other, copy);
        }
        go_on(cx, values[0]);
    });
}

fn give_back(cx: &mut Cx, state: &Tee, branch: usize, chunk: Value) {
    let controller = state.controller(cx, branch);
    // This cannot fail, as the buffer is the one that the branch gave.
    let _ = View::new(cx, chunk).and_then(|view| respond_with_new_view(cx, controller, &view));
}

pub fn close(cx: &mut Cx, tee: Value) {
    let state = hidden::<Tee>(cx, tee);
    state.reading.set(false);
    for branch in state.active() {
        close_branch(cx, &state, branch);
    }
    if state.is_bytes {
        for branch in 0..2 {
            let controller = state.controller(cx, branch);
            if has_pull_intos(cx, controller) {
                let _ = respond(cx, controller, 0);
            }
        }
    }
    state.settle(cx);
}

fn close_branch(cx: &mut Cx, state: &Tee, branch: usize) {
    let controller = state.controller(cx, branch);
    if state.is_bytes {
        // An error is in the branch already.
        let _ = bytes::close(cx, controller);
    } else {
        controller::close(cx, controller);
    }
}

pub fn close_into(cx: &mut Cx, tee: Value, branch: usize, chunk: Value) {
    let state = hidden::<Tee>(cx, tee);
    state.reading.set(false);
    for branch in [branch, 1 - branch] {
        if !state.is_cancelled(branch) {
            close_branch(cx, &state, branch);
        }
    }
    if !chunk.is_undefined() {
        if !state.is_cancelled(branch) {
            give_back(cx, &state, branch, chunk);
        }
        let other = state.controller(cx, 1 - branch);
        if !state.is_cancelled(1 - branch) && has_pull_intos(cx, other) {
            let _ = respond(cx, other, 0);
        }
    }
    state.settle(cx);
}

/// The branches hear of the error from the promise of the reader.
pub fn failed(cx: &mut Cx, tee: Value) {
    hidden::<Tee>(cx, tee).reading.set(false);
}
