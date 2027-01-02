//! What scripts see of <https://webaudio.github.io/web-audio-api/>. The nodes
//! themselves are in the [`Graph`](spook_webaudio::Graph) of their context, which
//! other threads render.

mod buffer;
mod decode;
mod engine;
mod live;
mod nodes;
mod offline;
mod param;
mod route;
mod tracks;
mod worklet;

pub use buffer::AUDIO_BUFFER;
pub use live::{AUDIO_CONTEXT, Contexts, activated, look_at_frames};
pub use nodes::kinds::{
    ANALYSER, BIQUAD_FILTER, BUFFER_SOURCE, CHANNEL_MERGER, CHANNEL_SPLITTER, CONSTANT_SOURCE, CONVOLVER,
    DELAY, DYNAMICS_COMPRESSOR, ELEMENT_SOURCE, GAIN, IIR_FILTER, LISTENER, OSCILLATOR, PANNER,
    PERIODIC_WAVE, SCRIPT_PROCESSOR, STEREO_PANNER, WAVE_SHAPER,
};
pub use nodes::{AUDIO_NODE, DESTINATION, SCHEDULED_SOURCE};
pub use offline::OFFLINE_CONTEXT;
pub use param::AUDIO_PARAM;
pub use route::Route;
pub use tracks::{STREAM_DESTINATION, STREAM_SOURCE};
pub use worklet::{
    AUDIO_WORKLET, GLOBAL as WORKLET_GLOBAL, PARAM_MAP, PROCESSOR, SCOPE as WORKLET_SCOPE, Scope, WORKLET,
    WORKLET_NODE,
};

use crate::dom::events;
use crate::html::media::Media;
use crate::webidl::Member::{Async, Field, Get, Handler, Method, Secure};
use crate::webidl::{self, Cx, Interface, State, interface};
use crate::window::Window;
use nodes::kinds;
use spook_js::{Error, JsResult, ObjectId, Tracer, Value};
use spook_webaudio::{Fault, Graph, Handle, NodeId, Shared, check_buffer};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::DerefMut;
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub const SUSPENDED: &str = "suspended";
pub const RUNNING: &str = "running";
pub const CLOSED: &str = "closed";

/// What a context and its nodes share.
pub struct Context {
    pub shared: Arc<Shared>,
    window: Weak<Window>,
    /// The object that scripts have for this.
    object: Cell<Value>,
    rate: f32,
    destination: Rc<Handle>,
    listener: Rc<Handle>,
    /// What scripts were told last.
    state: Cell<&'static str>,
    /// Whether scripts closed this, which `state` says only later.
    is_closed: Cell<bool>,
    /// The objects of sources that still have to tell when they end.
    sources: RefCell<HashMap<NodeId, Value>>,
    /// The objects of connected script processors.
    scripts: RefCell<HashMap<NodeId, Value>>,
    /// The elements whose sound goes here instead of the mixer.
    elements: RefCell<Vec<Weak<Media>>>,
    /// Nodes of streams.
    ties: RefCell<Vec<tracks::Tie>>,
    worklet: worklet::Stage,
    driver: Driver,
}

/// Who asks for the next quantum.
enum Driver {
    Offline(offline::Rendering),
    Live(live::Live),
}

impl State for Context {
    fn trace(&self, tracer: &mut Tracer) {
        self.sources.borrow().values().for_each(|value| tracer.value(*value));
        self.scripts.borrow().values().for_each(|value| tracer.value(*value));
        self.ties.borrow().iter().for_each(|tie| tie.trace(tracer));
        self.worklet.trace(tracer);
        match &self.driver {
            Driver::Offline(rendering) => rendering.trace(tracer),
            Driver::Live(live) => live.trace(tracer),
        }
    }
}

impl Context {
    fn create(cx: &mut Cx, mut graph: Graph, driver: impl FnOnce(&Arc<Shared>) -> Driver) -> JsResult {
        let (rate, destination, listener) = (graph.rate(), graph.destination(), graph.listener());
        let shared = Arc::new(Shared::new(graph));
        let context = Self {
            window: Rc::downgrade(&cx.window()),
            object: Cell::new(Value::Undefined),
            rate,
            destination: Rc::new(destination),
            listener: Rc::new(listener),
            driver: driver(&shared),
            shared,
            state: Cell::new(SUSPENDED),
            is_closed: Cell::new(false),
            sources: RefCell::default(),
            scripts: RefCell::default(),
            elements: RefCell::default(),
            ties: RefCell::default(),
            worklet: worklet::Stage::default(),
        };
        let object = cx.construct(context)?;
        if let Some(context) = cx.state_of::<Self>(object) {
            context.object.set(object);
        }
        Ok(object)
    }

    /// The graph at the time that it is, for a moment.
    pub fn graph(&self) -> impl DerefMut<Target = Graph> + '_ {
        let mut graph = self.shared.lock();
        if let Driver::Live(live) = &self.driver {
            live.catch_up(&mut graph);
        }
        graph
    }

    /// Whether the time goes on although nothing is rendered.
    fn is_idle(&self) -> bool {
        self.live().is_some_and(live::Live::is_idle)
    }

    /// Whether its document is gone.
    fn is_gone(&self) -> bool {
        self.window.upgrade().is_none_or(|window| window.is_closed.get())
    }

    fn state(&self) -> &'static str {
        if self.is_gone() { CLOSED } else { self.state.get() }
    }

    fn offline(&self) -> Option<&offline::Rendering> {
        match &self.driver {
            Driver::Offline(rendering) => Some(rendering),
            Driver::Live(_) => None,
        }
    }

    fn live(&self) -> Option<&live::Live> {
        match &self.driver {
            Driver::Offline(_) => None,
            Driver::Live(live) => Some(live),
        }
    }

    /// Something may be heard now that was not before.
    fn wake(&self) {
        if let Driver::Live(live) = &self.driver {
            live.wake();
        }
    }
}

/// Runs something with a context in a task of its window.
fn later(
    cx: &Cx,
    context: &Context,
    values: &[Value],
    run: impl FnOnce(&mut Cx, Rc<Context>, &[Value]) + 'static,
) {
    let Some(window) = context.window.upgrade().filter(|window| !window.is_closed.get()) else { return };
    let values = std::iter::once(context.object.get()).chain(values.iter().copied()).collect();
    cx.world.queue_for(Some(&window), values, move |cx, values| {
        if let Some(context) = cx.state_of::<Context>(values[0]) {
            run(cx, context, &values[1..]);
        }
    });
}

/// Tells scripts of a new state.
fn set_state(cx: &Cx, context: &Context, state: &'static str) {
    if context.state.replace(state) != state {
        later(cx, context, &[], |cx, context, _| fire(cx, context.object.get(), "statechange"));
    }
}

fn fire(cx: &mut Cx, target: Value, kind: &str) {
    events::fire(cx, target, kind, false, false);
}

/// Tells the sources that have ended.
fn tell_ended(cx: &mut Cx, context: &Rc<Context>) {
    let ended = context.graph().take_ended();
    for id in ended {
        let object = context.sources.borrow_mut().remove(&id);
        if let Some(object) = object {
            cx.hold(&[object]);
            fire(cx, object, "ended");
        }
    }
}

/// Has script processors make what they were asked for.
fn answer_requests(cx: &mut Cx, context: &Rc<Context>) {
    let requests = context.graph().take_requests();
    for (id, request) in requests {
        let object = context.scripts.borrow().get(&id).copied();
        let made = match object {
            Some(object) => nodes::kinds::ask(cx, context, id, object, request),
            None => Ok(Vec::new()),
        };
        context.graph().answer(id, made.unwrap_or_default());
    }
}

// Values.

fn fault_value(cx: &mut Cx, fault: &Fault) -> Value {
    match fault.kind.name() {
        name @ ("TypeError" | "RangeError") => cx.vm.new_error_named(name, fault.message).into(),
        name => cx.new_exception(name, fault.message),
    }
}

/// The result of the graph, or an exception.
fn check<T>(cx: &mut Cx, result: spook_webaudio::Result<T>) -> JsResult<T> {
    result.map_err(|fault| Error::Exception(fault_value(cx, &fault)))
}

fn to_float(cx: &mut Cx, value: Value) -> JsResult<f32> {
    let single = cx.finite(value)? as f32;
    if single.is_finite() { Ok(single) } else { cx.type_error("The value is not a finite float") }
}

fn float(cx: &mut Cx, index: usize) -> JsResult<f32> {
    let value = cx.arg(index);
    to_float(cx, value)
}

/// An `unsigned long` argument that may be missing.
fn count_or(cx: &mut Cx, index: usize, default: usize) -> JsResult<usize> {
    if cx.has(index) { Ok(cx.ulong(index)? as usize) } else { Ok(default) }
}

fn float_option(cx: &mut Cx, options: Option<ObjectId>, name: &str, default: f32) -> JsResult<f32> {
    match cx.member(options, name)? {
        Some(value) => to_float(cx, value),
        None => Ok(default),
    }
}

fn double_option(cx: &mut Cx, options: Option<ObjectId>, name: &str, default: f64) -> JsResult<f64> {
    match cx.member(options, name)? {
        Some(value) => cx.finite(value),
        None => Ok(default),
    }
}

fn count_option(cx: &mut Cx, options: Option<ObjectId>, name: &str, default: usize) -> JsResult<usize> {
    match cx.member(options, name)? {
        Some(value) => Ok(cx.vm.to_uint32(value)? as usize),
        None => Ok(default),
    }
}

/// One of the words of an enumeration.
fn word_option<T: Copy>(
    cx: &mut Cx,
    options: Option<ObjectId>,
    name: &str,
    all: &[T],
    name_of: fn(T) -> &'static str,
) -> JsResult<Option<T>> {
    let Some(word) = cx.member_string(options, name)? else { return Ok(None) };
    match all.iter().copied().find(|one| name_of(*one) == word) {
        Some(one) => Ok(Some(one)),
        None => cx.type_error(&format!("There is no such {name}")),
    }
}

/// The same for an attribute, where unknown words are ignored:
/// <https://webidl.spec.whatwg.org/#dfn-attribute-setter>
fn word<T: Copy>(cx: &mut Cx, all: &[T], name_of: fn(T) -> &'static str) -> JsResult<Option<T>> {
    let word = cx.string(0)?;
    Ok(all.iter().copied().find(|one| name_of(*one) == word))
}

/// `renderSizeHint` as a number of samples, if it is one.
fn size_hint(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<Option<usize>> {
    match cx.member(options, "renderSizeHint")? {
        None => Ok(None),
        Some(value @ Value::String(_)) => match cx.text(value)?.as_str() {
            "default" | "hardware" => Ok(None),
            _ => cx.type_error("There is no such renderSizeHint"),
        },
        Some(value) => Ok(Some(cx.vm.to_uint32(value)? as usize)),
    }
}

/// Fails if the current window has no document that is shown.
fn check_window(cx: &mut Cx) -> JsResult<()> {
    let window = cx.world.window_in(cx.vm.current_realm());
    if window.is_none_or(|window| window.is_closed.get()) {
        return cx.throw("InvalidStateError", "The document of this context is gone");
    }
    Ok(())
}

/// The context that something is called on, if its document is there.
fn living(cx: &mut Cx) -> JsResult<Rc<Context>> {
    let context = cx.state::<Context>()?;
    if context.is_gone() {
        return cx.throw("InvalidStateError", "The document of this context is gone");
    }
    Ok(context)
}

/// The same, if it can still make sound.
fn open(cx: &mut Cx) -> JsResult<Rc<Context>> {
    let context = living(cx)?;
    if context.is_closed.get() {
        return cx.throw("InvalidStateError", "The context is closed");
    }
    Ok(context)
}

pub const COMPLETION_EVENT: Interface =
    events::event("OfflineAudioCompletionEvent", &[Field("renderedBuffer", webidl::Field::Required)]);

pub const PROCESSING_EVENT: Interface = events::event(
    "AudioProcessingEvent",
    &[
        Field("playbackTime", webidl::Field::Double(0.0)),
        Field("inputBuffer", webidl::Field::Required),
        Field("outputBuffer", webidl::Field::Required),
    ],
);

pub const BASE_CONTEXT: Interface = interface("BaseAudioContext").extends("EventTarget").members(&[
    Get("destination", |cx| {
        let context = cx.state::<Context>()?;
        cx.cached("destination", |cx| {
            let handle = context.destination.clone();
            nodes::wrap(cx, &context, "AudioDestinationNode", handle)
        })
    }),
    Get("sampleRate", |cx| Ok(f64::from(cx.state::<Context>()?.rate).into())),
    Get("currentTime", |cx| Ok(cx.state::<Context>()?.graph().time().into())),
    Get("listener", |cx| {
        let context = cx.state::<Context>()?;
        cx.cached("listener", |cx| {
            let handle = context.listener.clone();
            nodes::wrap(cx, &context, "AudioListener", handle)
        })
    }),
    Get("state", |cx| {
        let state = cx.state::<Context>()?.state();
        cx.new_string(state)
    }),
    Get("renderQuantumSize", |cx| Ok((cx.state::<Context>()?.graph().quantum() as f64).into())),
    Secure(&Get("audioWorklet", worklet::of_context)),
    Handler("onstatechange"),
    Method("createAnalyser", 0, |cx| nodes::create(cx, kinds::analyser)),
    Method("createBiquadFilter", 0, |cx| nodes::create(cx, kinds::biquad)),
    Method("createBuffer", 3, |cx| {
        let (channels, frames) = (cx.ulong(0)? as usize, cx.ulong(1)? as usize);
        let rate = float(cx, 2)?;
        let result = check_buffer(channels, frames, rate);
        check(cx, result)?;
        buffer::empty(cx, channels, frames, rate)
    }),
    Method("createBufferSource", 0, |cx| nodes::create(cx, kinds::player)),
    Method("createChannelMerger", 0, |cx| nodes::create(cx, kinds::merger)),
    Method("createChannelSplitter", 0, |cx| nodes::create(cx, kinds::splitter)),
    Method("createConstantSource", 0, |cx| nodes::create(cx, kinds::constant)),
    Method("createConvolver", 0, |cx| nodes::create(cx, kinds::convolver)),
    Method("createDelay", 0, |cx| nodes::create(cx, kinds::delay)),
    Method("createDynamicsCompressor", 0, |cx| nodes::create(cx, kinds::compressor)),
    Method("createGain", 0, |cx| nodes::create(cx, kinds::gain)),
    Method("createIIRFilter", 2, |cx| nodes::create(cx, kinds::iir)),
    Method("createOscillator", 0, |cx| nodes::create(cx, kinds::oscillator)),
    Method("createPanner", 0, |cx| nodes::create(cx, kinds::panner)),
    Method("createPeriodicWave", 2, kinds::create_wave),
    Method("createScriptProcessor", 0, |cx| nodes::create(cx, kinds::script)),
    Method("createStereoPanner", 0, |cx| nodes::create(cx, kinds::stereo_panner)),
    Method("createWaveShaper", 0, |cx| nodes::create(cx, kinds::shaper)),
    Async("decodeAudioData", 1, decode::decode),
]);
