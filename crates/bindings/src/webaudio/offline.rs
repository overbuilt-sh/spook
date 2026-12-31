//! Rendering into buffers instead of a sound card:
//! <https://webaudio.github.io/web-audio-api/#OfflineAudioContext>
//!
//! Other threads render for a moment at a time. In between, the page hears what
//! happened and may change the graph.

use super::{
    CLOSED, Context, Driver, RUNNING, SUSPENDED, answer_requests, buffer, check, check_window, count_option,
    float, later, open, set_state, size_hint, tell_ended, to_float,
};
use crate::dom::events;
use crate::jobs;
use crate::streams;
use crate::webidl::Member::{Async, Get, Handler};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Tracer, Value};
use spook_webaudio::{Graph, Offline, Pause, check_buffer};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

/// How long a thread renders before the page hears of it.
const SLICE: Duration = Duration::from_millis(20);
/// The usual size of a render quantum.
pub const QUANTUM: usize = 128;

pub struct Rendering {
    channels: usize,
    length: Option<usize>,
    /// How many samples the calls so far asked for, and how many are done.
    committed: Cell<usize>,
    rendered: Cell<usize>,
    /// Calls that have no result yet.
    calls: RefCell<VecDeque<Call>>,
    /// What the first of them has so far, unless a thread works on it.
    samples: RefCell<Option<Offline>>,
    /// The promises of suspensions to come, by their frames.
    suspends: RefCell<BTreeMap<u64, Value>>,
    is_rendering: Cell<bool>,
    is_paused: Cell<bool>,
}

struct Call {
    promise: Value,
    length: usize,
}

impl Rendering {
    fn new(channels: usize, length: Option<usize>) -> Self {
        Self {
            channels,
            length,
            committed: Cell::new(0),
            rendered: Cell::new(0),
            calls: RefCell::default(),
            samples: RefCell::default(),
            suspends: RefCell::default(),
            is_rendering: Cell::new(false),
            is_paused: Cell::new(false),
        }
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        self.calls.borrow().iter().for_each(|call| tracer.value(call.promise));
        self.suspends.borrow().values().for_each(|promise| tracer.value(*promise));
    }
}

/// Lets a thread go on, if there is something to do.
fn drive(cx: &mut Cx, context: &Rc<Context>) {
    let Some(rendering) = context.offline() else { return };
    if rendering.is_rendering.get() || rendering.is_paused.get() || context.is_closed.get() {
        return;
    }
    let mut offline = loop {
        let Some(length) = rendering.calls.borrow().front().map(|call| call.length) else { return };
        let known = rendering.samples.take();
        if let Some(offline) = known.or_else(|| Offline::new(rendering.channels, length)) {
            break offline;
        }
        fail(cx, rendering, "NotSupportedError", "There is not enough memory for the result");
    };
    rendering.is_rendering.set(true);
    let stop = rendering.suspends.borrow().keys().next().copied();
    let shared = context.shared.clone();
    let work = move || {
        let pause = offline.render(&shared, stop, SLICE);
        (offline, pause)
    };
    jobs::start(cx, vec![context.object.get()], work, |cx, values, result| {
        if let Some(context) = cx.state_of::<Context>(values[0]) {
            pause(cx, &context, result);
        }
    });
}

/// Fails the call that is being worked on.
fn fail(cx: &mut Cx, rendering: &Rendering, name: &str, message: &str) {
    let call = rendering.calls.borrow_mut().pop_front();
    if let Some(call) = call {
        let error = cx.new_exception(name, message);
        streams::reject(cx, call.promise, error);
    }
}

/// Sees to what made a thread pause.
fn pause(cx: &mut Cx, context: &Rc<Context>, result: Option<(Offline, Pause)>) {
    let Some(rendering) = context.offline() else { return };
    rendering.is_rendering.set(false);
    if context.is_closed.get() {
        return;
    }
    let Some((offline, pause)) = result else {
        fail(cx, rendering, "OperationError", "Rendering failed");
        return drive(cx, context);
    };
    rendering.samples.replace(Some(offline));
    tell_ended(cx, context);
    answer_requests(cx, context);
    // Scripts may have closed it just now.
    if context.is_closed.get() {
        return;
    }
    match pause {
        Pause::Break | Pause::Request => {}
        // This may never end, so it must not take a thread from others.
        Pause::Script => return wait_for_script(cx, context, rendering),
        Pause::Stop => {
            let next = rendering.suspends.borrow_mut().pop_first();
            if let Some((_, promise)) = next {
                rendering.is_paused.set(true);
                set_state(cx, context, SUSPENDED);
                streams::resolve(cx, promise, Value::Undefined);
            }
        }
        Pause::Finished => finish(cx, context, rendering),
    }
    drive(cx, context);
}

/// Goes on once the script of a worklet is done.
fn wait_for_script(cx: &Cx, context: &Rc<Context>, rendering: &Rendering) {
    rendering.is_rendering.set(true);
    let tell = jobs::expect(cx, vec![context.object.get()], |cx, values, ()| {
        let Some(context) = cx.state_of::<Context>(values[0]) else { return };
        if let Some(rendering) = context.offline() {
            rendering.is_rendering.set(false);
        }
        drive(cx, &context);
    });
    if let Some(offline) = &*rendering.samples.borrow() {
        offline.when_ready(move || tell(()));
    }
}

/// Gives the first call its result.
fn finish(cx: &mut Cx, context: &Rc<Context>, rendering: &Rendering) {
    let Some(offline) = rendering.samples.take() else { return };
    let Some(call) = rendering.calls.borrow_mut().pop_front() else { return };
    let Ok(result) = buffer::filled(cx, offline.into_samples(), context.rate) else { return };
    cx.hold(&[result, call.promise]);
    rendering.rendered.set(rendering.rendered.get() + call.length);
    // This looks for a method `then`, so scripts may do anything here.
    streams::resolve(cx, call.promise, result);
    let is_over = rendering.length.is_some_and(|length| rendering.rendered.get() >= length);
    if is_over && !context.is_closed.replace(true) {
        rendering.suspends.take();
        set_state(cx, context, CLOSED);
        later(cx, context, &[result], |cx, context, values| {
            let values = [("renderedBuffer", values[0])];
            let event = events::create(cx, "OfflineAudioCompletionEvent", "complete", [false; 3], &values);
            events::dispatch(cx, context.object.get(), event);
        });
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let (channels, length, rate, hint);
    if cx.arg_count() == 1 {
        let options = cx.dict(0)?;
        length = match cx.member(options, "length")? {
            None | Some(Value::Null) => None,
            Some(value) => Some(cx.vm.to_uint32(value)? as usize),
        };
        channels = count_option(cx, options, "numberOfChannels", 1)?;
        hint = size_hint(cx, options)?;
        rate = match cx.member(options, "sampleRate")? {
            Some(value) => to_float(cx, value)?,
            None => return cx.type_error("The option sampleRate is missing"),
        };
    } else if cx.arg_count() == 2 {
        return cx.type_error("There are too few arguments");
    } else {
        channels = cx.ulong(0)? as usize;
        length = Some(cx.ulong(1)? as usize);
        rate = float(cx, 2)?;
        hint = None;
    }
    check_window(cx)?;
    if length == Some(0) {
        return cx.throw("NotSupportedError", "There would be nothing to render");
    }
    let graph = check(cx, Graph::new(rate, hint.unwrap_or(QUANTUM), channels, true))?;
    Context::create(cx, graph, |_| Driver::Offline(Rendering::new(channels, length)))
}

/// The context that a method is called on, which has to be offline.
fn rendering_context(cx: &mut Cx, context: Rc<Context>) -> JsResult<Rc<Context>> {
    if context.offline().is_some() { Ok(context) } else { cx.type_error("Illegal invocation") }
}

/// <https://webaudio.github.io/web-audio-api/#dom-offlineaudiocontext-startrendering>
fn start_rendering(cx: &mut Cx) -> JsResult {
    let context = open(cx)?;
    let context = rendering_context(cx, context)?;
    let chunk = if cx.arg(0).is_nullish() { None } else { Some(cx.ulong(0)? as usize) };
    let Some(rendering) = context.offline() else { return Ok(Value::Undefined) };
    let quantum = context.graph().quantum();
    let committed = rendering.committed.get();
    let left = rendering.length.map(|length| length.saturating_sub(committed));
    if left == Some(0) {
        return cx.throw("InvalidStateError", "All of the length is being rendered already");
    }
    let length = match (chunk, left) {
        (Some(chunk), Some(left)) => chunk.next_multiple_of(quantum).min(left),
        (Some(chunk), None) => chunk.next_multiple_of(quantum),
        (None, Some(left)) => left,
        (None, None) => quantum,
    };
    check(cx, check_buffer(rendering.channels, length, context.rate))?;
    rendering.committed.set(committed.saturating_add(length));
    let promise = streams::new_promise(cx);
    rendering.calls.borrow_mut().push_back(Call { promise, length });
    if !rendering.is_paused.get() {
        set_state(cx, &context, RUNNING);
    }
    later(cx, &context, &[], |cx, context, _| drive(cx, &context));
    Ok(promise)
}

/// <https://webaudio.github.io/web-audio-api/#dom-offlineaudiocontext-suspend>
fn suspend(cx: &mut Cx) -> JsResult {
    let context = open(cx)?;
    let context = rendering_context(cx, context)?;
    let time = cx.double(0)?;
    let Some(rendering) = context.offline() else { return Ok(Value::Undefined) };
    if time < 0.0 {
        return cx.throw("InvalidStateError", "The time is negative");
    }
    let (now, quantum) = {
        let graph = context.graph();
        (graph.frame(), graph.quantum() as f64)
    };
    // Times are quotients of frames more often than not, which are not exact.
    let quanta = time * f64::from(context.rate) / quantum;
    let quanta = if (quanta - quanta.round()).abs() < 1e-6 { quanta.round() } else { quanta.ceil() };
    let frame = (quanta * quantum) as u64;
    if frame < now {
        return cx.throw("InvalidStateError", "This time has passed");
    }
    if rendering.length.is_some_and(|length| frame >= length as u64) {
        return cx.throw("InvalidStateError", "This time is after the end");
    }
    if rendering.suspends.borrow().contains_key(&frame) {
        return cx.throw("InvalidStateError", "There is another suspension at this time");
    }
    let promise = streams::new_promise(cx);
    rendering.suspends.borrow_mut().insert(frame, promise);
    Ok(promise)
}

/// <https://webaudio.github.io/web-audio-api/#dom-offlineaudiocontext-resume>
fn resume(cx: &mut Cx) -> JsResult {
    let context = open(cx)?;
    let context = rendering_context(cx, context)?;
    if context.offline().is_none_or(|rendering| rendering.committed.get() == 0) {
        return cx.throw("InvalidStateError", "Rendering has not started");
    }
    let promise = streams::new_promise(cx);
    later(cx, &context, &[promise], |cx, context, values| {
        if !context.is_closed.get()
            && let Some(rendering) = context.offline()
        {
            rendering.is_paused.set(false);
            set_state(cx, &context, RUNNING);
        }
        streams::resolve(cx, values[0], Value::Undefined);
        drive(cx, &context);
    });
    Ok(promise)
}

/// <https://webaudio.github.io/web-audio-api/#dom-offlineaudiocontext-close>
fn close(cx: &mut Cx) -> JsResult {
    let context = open(cx)?;
    let context = rendering_context(cx, context)?;
    context.is_closed.set(true);
    let promise = streams::new_promise(cx);
    later(cx, &context, &[promise], |cx, context, values| {
        let Some(rendering) = context.offline() else { return };
        rendering.samples.take();
        // Before its scripts stop, as a thread may wait for them and go on.
        context.shared.end();
        context.worklet.close();
        let (calls, suspends) = (rendering.calls.take(), rendering.suspends.take());
        context.sources.take();
        context.scripts.take();
        let promises = calls.iter().map(|call| call.promise).chain(suspends.into_values());
        let promises: Vec<Value> = promises.collect();
        cx.hold(&promises);
        set_state(cx, &context, CLOSED);
        for (index, promise) in promises.into_iter().enumerate() {
            let name = if index < calls.len() { "AbortError" } else { "InvalidStateError" };
            let error = cx.new_exception(name, "The context was closed");
            streams::reject(cx, promise, error);
        }
        streams::resolve(cx, values[0], Value::Undefined);
    });
    Ok(promise)
}

pub const OFFLINE_CONTEXT: Interface =
    interface("OfflineAudioContext").extends("BaseAudioContext").constructor(1, construct).members(&[
        Async("startRendering", 0, start_rendering),
        Async("resume", 0, resume),
        Async("suspend", 1, suspend),
        Async("close", 0, close),
        Get("length", |cx| {
            let context = cx.state::<Context>()?;
            let length = context.offline().and_then(|rendering| rendering.length);
            Ok(length.map_or(Value::Null, Value::from))
        }),
        Handler("oncomplete"),
    ]);
