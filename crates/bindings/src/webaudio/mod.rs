//! The parts of Web Audio that scripts see and that need no sound card yet:
//! <https://webaudio.github.io/web-audio-api/#OfflineAudioContext>
//!
//! Every node is an object of [`spook_webaudio::Graph`]; the objects here hold
//! that graph and forward to it. Objects that scripts see are the same object
//! whenever they ask again (`destination`, `gain.gain`, ...).

mod buffer;
mod nodes;
mod param;

pub use buffer::AUDIO_BUFFER;
pub use nodes::{
    AUDIO_DESTINATION_NODE, AUDIO_NODE, AUDIO_SCHEDULED_SOURCE_NODE, CONSTANT_SOURCE_NODE, GAIN_NODE,
};
pub use param::AUDIO_PARAM;

use crate::dom::events;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, JsResult, Tracer, Value};
use spook_webaudio::{AudioBuffer, Fault, Kind as FaultKind, NodeId, Offline, ParamIndex, Step};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What the JS objects of one context share.
pub struct Context {
    pub graph: Rc<RefCell<spook_webaudio::Graph>>,
    pub offline: Rc<RefCell<Offline>>,
    /// The `OfflineAudioContext` object itself, for `node.context` and events.
    pub object: Rc<Cell<Value>>,
    /// Node objects by graph id, to send `ended` events.
    pub nodes: RefCell<Vec<(NodeId, Value)>>,
    pub start_promise: RefCell<Option<Value>>,
    pub suspends: RefCell<Vec<(u64, Value)>>,
    pub last_state: Cell<&'static str>,
    pub driving: Cell<bool>,
}

impl State for Context {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.object.get());
        if let Some(promise) = *self.start_promise.borrow() {
            tracer.value(promise);
        }
        for (_, value) in self.suspends.borrow().iter() {
            tracer.value(*value);
        }
        for (_, value) in self.nodes.borrow().iter() {
            tracer.value(*value);
        }
    }
}

impl Context {
    pub fn register(&self, id: NodeId, value: Value) {
        self.nodes.borrow_mut().push((id, value));
    }
}

/// Turns a fault of the audio engine into the exception scripts expect.
pub fn fault_value(cx: &mut Cx, fault: &Fault) -> Value {
    match fault.kind {
        FaultKind::Type => cx.vm.new_error_named("TypeError", fault.message).into(),
        FaultKind::Range => cx.vm.new_error_named("RangeError", fault.message).into(),
        _ => cx.new_exception(fault.kind.name(), fault.message),
    }
}

/// The same, as a `JsResult` error.
pub fn fault_error(cx: &mut Cx, fault: Fault) -> Error {
    Error::Exception(fault_value(cx, &fault))
}

/// Converts the result of the audio engine, or throws.
pub fn finish<T>(cx: &mut Cx, result: spook_webaudio::Result<T>) -> JsResult<T> {
    match result {
        Ok(value) => Ok(value),
        Err(fault) => Err(fault_error(cx, fault)),
    }
}

/// A WebIDL `float` argument: finite and in the range of single precision.
pub fn float_of(cx: &mut Cx, value: Value) -> JsResult<f32> {
    let number = cx.vm.to_number(value)?;
    let single = number as f32;
    if !number.is_finite() || !single.is_finite() {
        return cx.type_error("The value is not a finite float");
    }
    Ok(single)
}

pub fn float_arg(cx: &mut Cx, index: usize) -> JsResult<f32> {
    let value = cx.arg(index);
    float_of(cx, value)
}

/// A WebIDL `double` argument, which may not be NaN or infinite.
pub fn double_arg(cx: &mut Cx, index: usize) -> JsResult<f64> {
    let value = cx.arg(index);
    cx.finite(value)
}

/// An unsigned long argument, as the number itself.
pub fn ulong_arg(cx: &mut Cx, index: usize) -> JsResult<u32> {
    cx.ulong(index)
}

/// The context that an argument is a `BaseAudioContext` of.
pub fn context_of(cx: &mut Cx, value: Value) -> JsResult<Rc<Context>> {
    match cx.state_of::<Context>(value) {
        Some(context) => Ok(context),
        None => cx.type_error("The argument is not a BaseAudioContext"),
    }
}

pub fn context_arg(cx: &mut Cx, index: usize) -> JsResult<Rc<Context>> {
    let value = cx.arg(index);
    context_of(cx, value)
}

/// The context of `this`, which is a `BaseAudioContext` or a node.
pub fn this_context(cx: &mut Cx) -> JsResult<Rc<Context>> {
    match cx.state::<Context>() {
        Ok(context) => Ok(context),
        Err(_) => match cx.state::<nodes::ScriptNode>() {
            Ok(node) => Ok(node.context.clone()),
            Err(error) => Err(error),
        },
    }
}

/// Makes an `AudioParam` object for one parameter of a node.
pub fn param_object(cx: &mut Cx, context: Rc<Context>, node: NodeId, index: ParamIndex) -> JsResult<Value> {
    cx.create("AudioParam", param::ScriptParam { context, node, index })
}

/// Queues a task to run for this window, keeping a value alive until then.
pub fn queue(cx: &mut Cx, value: Value, run: impl FnOnce(&mut Cx, Rc<Context>) + 'static) {
    cx.queue(vec![value], move |cx, values| {
        if let Some(context) = cx.state_of::<Context>(values[0]) {
            run(cx, context);
        }
    });
}

/// Sends `statechange` if the state of the context changed.
pub fn publish_state(cx: &mut Cx, context: &Rc<Context>) {
    let state = context.offline.borrow().state();
    if context.last_state.get() == state {
        return;
    }
    context.last_state.set(state);
    let target = context.object.get();
    if target.is_object() {
        let event = events::create(cx, "Event", "statechange", [false; 3], &[]);
        events::dispatch(cx, target, event);
    }
}

fn dispatch_ended(cx: &mut Cx, context: &Rc<Context>, ended: Vec<NodeId>) {
    for id in ended {
        let value = {
            let mut nodes = context.nodes.borrow_mut();
            if let Some(index) = nodes.iter().position(|(known, _)| *known == id) {
                nodes.remove(index).1
            } else {
                continue;
            }
        };
        let event = events::create(cx, "Event", "ended", [false; 3], &[]);
        events::dispatch(cx, value, event);
    }
}

/// Renders a few quanta, then queues itself again, so that the page's thread
/// is never held for long.
pub fn drive(cx: &mut Cx, context: Rc<Context>) {
    if context.driving.replace(true) {
        return;
    }
    publish_state(cx, &context);
    let step = context.offline.borrow_mut().advance(8);
    let ended = context.offline.borrow().take_ended();
    context.driving.set(false);
    publish_state(cx, &context);
    dispatch_ended(cx, &context, ended);
    match step {
        Step::More => {
            let value = context.object.get();
            queue(cx, value, drive);
        }
        Step::Suspended(frame) => {
            let promise = {
                let mut suspends = context.suspends.borrow_mut();
                suspends.iter().position(|(known, _)| *known == frame).map(|index| suspends.remove(index).1)
            };
            if let Some(promise) = promise {
                cx.queue(vec![promise], |cx, values| {
                    crate::streams::resolve(cx, values[0], Value::Undefined);
                });
            }
        }
        Step::Finished => finish_rendering(cx, &context),
        Step::Closed => {
            if let Some(promise) = context.start_promise.borrow_mut().take() {
                let error = cx.new_exception("InvalidStateError", "The context was closed");
                crate::streams::reject(cx, promise, error);
            }
        }
        Step::Idle => {}
    }
}

fn finish_rendering(cx: &mut Cx, context: &Rc<Context>) {
    let result = context.offline.borrow_mut().take_result();
    let Some(result) = result else { return };
    let buffer = match buffer::make(cx, result) {
        Ok(buffer) => buffer,
        Err(_) => return,
    };
    if let Some(promise) = context.start_promise.borrow_mut().take() {
        crate::streams::resolve(cx, promise, buffer);
    }
    let target = context.object.get();
    if target.is_object() {
        let event = events::create(
            cx,
            "OfflineAudioCompletionEvent",
            "complete",
            [false; 3],
            &[("renderedBuffer", buffer)],
        );
        events::dispatch(cx, target, event);
    }
}

fn destination_object(cx: &mut Cx, context: &Rc<Context>) -> JsResult<Value> {
    let id = context.graph.borrow().destination();
    nodes::make(cx, "AudioDestinationNode", context.clone(), id)
}

pub const OFFLINE_COMPLETION_EVENT: Interface = events::event(
    "OfflineAudioCompletionEvent",
    &[crate::webidl::Member::Field("renderedBuffer", crate::webidl::Field::Required)],
);

pub const BASE_AUDIO_CONTEXT: Interface = interface("BaseAudioContext").members(&[
    Get("destination", |cx| {
        let context = this_context(cx)?;
        let value = cx.cached("destination", |cx| destination_object(cx, &context))?;
        Ok(value)
    }),
    Get("sampleRate", |cx| {
        let context = this_context(cx)?;
        Ok(f64::from(context.graph.borrow().sample_rate()).into())
    }),
    Get("currentTime", |cx| {
        let context = this_context(cx)?;
        let time = context.offline.borrow().current_time();
        Ok(time.into())
    }),
    Get("state", |cx| {
        let context = this_context(cx)?;
        let state = context.offline.borrow().state();
        cx.new_string(state)
    }),
    Handler("onstatechange"),
    Method("createGain", 0, |cx| {
        let context = this_context(cx)?;
        let id = context.graph.borrow_mut().create_gain(1.0);
        nodes::make(cx, "GainNode", context, id)
    }),
    Method("createConstantSource", 0, |cx| {
        let context = this_context(cx)?;
        let id = context.graph.borrow_mut().create_constant_source(1.0);
        nodes::make(cx, "ConstantSourceNode", context, id)
    }),
    Method("createBuffer", 3, |cx| {
        let channels = ulong_arg(cx, 0)? as usize;
        let length = ulong_arg(cx, 1)? as usize;
        let sample_rate = float_arg(cx, 2)?;
        let buffer = finish(cx, AudioBuffer::new(channels, length, sample_rate))?;
        buffer::make(cx, buffer)
    }),
]);

fn construct_offline(cx: &mut Cx) -> JsResult<Value> {
    let (channels, length, sample_rate) = if cx.arg(0).is_object() {
        let options = cx.dict(0)?;
        let channels = match cx.member(options, "numberOfChannels")? {
            Some(value) => cx.vm.to_uint32(value)? as usize,
            None => 1,
        };
        let length = match cx.member(options, "length")? {
            Some(value) if value != Value::Null => cx.vm.to_uint32(value)? as usize,
            _ => return cx.throw("NotSupportedError", "Rendering without a length is not supported"),
        };
        let sample_rate = match cx.member(options, "sampleRate")? {
            Some(value) => float_of(cx, value)?,
            None => return cx.type_error("options.sampleRate is required"),
        };
        (channels, length, sample_rate)
    } else {
        let channels = ulong_arg(cx, 0)? as usize;
        let length = ulong_arg(cx, 1)? as usize;
        let sample_rate = float_arg(cx, 2)?;
        (channels, length, sample_rate)
    };
    let offline = match Offline::new(channels, length, sample_rate) {
        Ok(offline) => offline,
        Err(fault) => return Err(fault_error(cx, fault)),
    };
    let graph = offline.graph();
    let object = Rc::new(Cell::new(Value::Undefined));
    let context = Context {
        graph,
        offline: Rc::new(RefCell::new(offline)),
        object: object.clone(),
        nodes: RefCell::default(),
        start_promise: RefCell::default(),
        suspends: RefCell::default(),
        last_state: Cell::new("suspended"),
        driving: Cell::new(false),
    };
    let value = cx.construct(context)?;
    object.set(value);
    Ok(value)
}

fn start_rendering(cx: &mut Cx) -> JsResult<Value> {
    let context = this_context(cx)?;
    let promise = crate::streams::new_promise(cx);
    let started = context.offline.borrow_mut().start();
    if let Err(fault) = started {
        let error = fault_value(cx, &fault);
        crate::streams::reject(cx, promise, error);
        return Ok(promise);
    }
    *context.start_promise.borrow_mut() = Some(promise);
    let value = context.object.get();
    queue(cx, value, drive);
    Ok(promise)
}

fn suspend(cx: &mut Cx) -> JsResult<Value> {
    let context = this_context(cx)?;
    let suspend_time = double_arg(cx, 0)?;
    let promise = crate::streams::new_promise(cx);
    match context.offline.borrow_mut().suspend(suspend_time) {
        Ok(frame) => {
            context.suspends.borrow_mut().push((frame, promise));
            Ok(promise)
        }
        Err(fault) => {
            let error = fault_value(cx, &fault);
            crate::streams::reject(cx, promise, error);
            Ok(promise)
        }
    }
}

fn resume(cx: &mut Cx) -> JsResult<Value> {
    let context = this_context(cx)?;
    let promise = crate::streams::new_promise(cx);
    if let Err(fault) = context.offline.borrow_mut().resume() {
        let error = fault_value(cx, &fault);
        crate::streams::reject(cx, promise, error);
        return Ok(promise);
    }
    let value = context.object.get();
    cx.queue(vec![value, promise], |cx, values| {
        crate::streams::resolve(cx, values[1], Value::Undefined);
        if let Some(context) = cx.state_of::<Context>(values[0]) {
            publish_state(cx, &context);
            drive(cx, context);
        }
    });
    Ok(promise)
}

fn close(cx: &mut Cx) -> JsResult<Value> {
    let context = this_context(cx)?;
    let promise = crate::streams::new_promise(cx);
    if let Err(fault) = context.offline.borrow_mut().close() {
        let error = fault_value(cx, &fault);
        crate::streams::reject(cx, promise, error);
        return Ok(promise);
    }
    let value = context.object.get();
    cx.queue(vec![value, promise], |cx, values| {
        crate::streams::resolve(cx, values[1], Value::Undefined);
        if let Some(context) = cx.state_of::<Context>(values[0]) {
            publish_state(cx, &context);
        }
    });
    Ok(promise)
}

pub const OFFLINE_AUDIO_CONTEXT: Interface = interface("OfflineAudioContext")
    .extends("BaseAudioContext")
    .constructor(1, construct_offline)
    .members(&[
        Get("length", |cx| {
            let context = this_context(cx)?;
            let length = context.offline.borrow().length();
            Ok((length as f64).into())
        }),
        Handler("oncomplete"),
        Method("startRendering", 0, start_rendering),
        Method("suspend", 1, suspend),
        Method("resume", 0, resume),
        Method("close", 0, close),
    ]);
