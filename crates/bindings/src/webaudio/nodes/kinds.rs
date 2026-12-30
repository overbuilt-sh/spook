//! What each kind of node has of its own.

use super::{Layout, Node, Origin, construct, context, finish, param, started};
use crate::dom::events;
use crate::html::media;
use crate::webaudio::buffer::{self, Buffer, check_array, fill_array, new_array, to_bytes};
use crate::webaudio::param::{floats, to_doubles, to_floats};
use crate::webaudio::route::{Route, Stream, Tap};
use crate::webaudio::{
    Context, check, count_option, count_or, double_option, float, float_option, word, word_option,
};
use crate::webidl::Member::{Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_webaudio::{
    Analyser, Biquad, Convolver, Delay, Distance, FilterKind, Graph, Iir, Model, NodeId, Oscillator,
    Oversample, Panner, PannerSettings, Player, Processor, Request, Samples, Script, Shape, Shaper, Wave,
    check_response,
};
use std::rc::Rc;
use std::sync::Arc;

const NONE: JsResult = Ok(Value::Undefined);

/// Uses the graph and the number of this node.
fn with<T>(cx: &mut Cx, run: impl FnOnce(&mut Graph, NodeId) -> T) -> JsResult<T> {
    let node = cx.state::<Node>()?;
    let mut graph = node.context.graph();
    Ok(run(&mut graph, node.id()))
}

/// The same for the part that only one kind of node has.
macro_rules! own {
    ($cx:expr, $kind:ident, $own:pat => $run:expr) => {
        with($cx, |graph, node| match graph.processor_mut(node) {
            Processor::$kind($own) => Some($run),
            _ => None,
        })
        .and_then(|found| match found {
            Some(found) => Ok(found),
            None => $cx.type_error("Illegal invocation"),
        })
    };
}

/// Sets the first parameters of a node, as the older methods do.
fn set_params(cx: &mut Cx, first: usize, count: usize) -> JsResult {
    let values = (0..count).map(|index| float(cx, index)).collect::<JsResult<Vec<f32>>>()?;
    let result = with(cx, |graph, node| {
        let now = graph.time();
        let mut values = values.iter().enumerate();
        values.try_for_each(|(index, value)| graph.param_mut(node, first + index).set_value(*value, now))
    })?;
    check(cx, result)?;
    NONE
}

// Gain.

pub fn gain(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let layout = Layout::read(cx, origin)?;
    let gain = float_option(cx, origin.options(), "gain", 1.0)?;
    finish(cx, context, origin, "GainNode", Processor::Gain, &[gain], layout)
}

pub const GAIN: Interface = interface("GainNode")
    .extends("AudioNode")
    .constructor(1, |cx| construct(cx, gain))
    .members(&[Get("gain", |cx| param(cx, "gain", 0))]);

// Constant sources.

pub fn constant(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let offset = float_option(cx, origin.options(), "offset", 1.0)?;
    let processor = Processor::Constant(Default::default());
    finish(cx, context, origin, "ConstantSourceNode", processor, &[offset], Layout::default())
}

pub const CONSTANT_SOURCE: Interface = interface("ConstantSourceNode")
    .extends("AudioScheduledSourceNode")
    .constructor(1, |cx| construct(cx, constant))
    .members(&[Get("offset", |cx| param(cx, "offset", 0))]);

// Buffer sources.

pub fn player(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let options = origin.options();
    let buffer = cx.member(options, "buffer")?.unwrap_or_default();
    buffer::nullable(cx, buffer)?;
    let detune = float_option(cx, options, "detune", 0.0)?;
    let is_looping = cx.member_bool(options, "loop")?;
    let loop_end = double_option(cx, options, "loopEnd", 0.0)?;
    let loop_start = double_option(cx, options, "loopStart", 0.0)?;
    let speed = float_option(cx, options, "playbackRate", 1.0)?;
    let mut player = Player::default();
    (player.is_looping, player.loop_start, player.loop_end) = (is_looping, loop_start, loop_end);
    let processor = Processor::Player(player);
    let layout = Layout::default();
    let object = finish(cx, context, origin, "AudioBufferSourceNode", processor, &[speed, detune], layout)?;
    if !buffer.is_nullish()
        && let Some(node) = cx.state_of::<Node>(object)
    {
        node.is_set.set(true);
        cx.set_cached_in(object, "buffer", buffer);
    }
    Ok(object)
}

/// Gives the node the samples of its buffer, which scripts can no longer change.
fn acquire(cx: &mut Cx) -> JsResult<()> {
    let buffer = cx.cached("buffer", |_| Ok(Value::Null))?;
    let sound = cx.state_of::<Buffer>(buffer).map(|buffer| buffer.acquire(cx));
    own!(cx, Player, player => player.set_sound(sound))
}

pub const BUFFER_SOURCE: Interface = interface("AudioBufferSourceNode")
    .extends("AudioScheduledSourceNode")
    .constructor(1, |cx| construct(cx, player))
    .members(&[
        Attr(
            "buffer",
            |cx| cx.cached("buffer", |_| Ok(Value::Null)),
            |cx| {
                let (node, value) = (cx.state::<Node>()?, cx.arg(0));
                let is_there = buffer::nullable(cx, value)?.is_some();
                if is_there && node.is_set.replace(true) {
                    return cx.throw("InvalidStateError", "The buffer can only be set once");
                }
                cx.set_cached("buffer", if is_there { value } else { Value::Null });
                if node.has_started.get() {
                    acquire(cx)?;
                    node.context.wake();
                }
                NONE
            },
        ),
        Get("playbackRate", |cx| param(cx, "playbackRate", 0)),
        Get("detune", |cx| param(cx, "detune", 1)),
        Attr(
            "loop",
            |cx| Ok(own!(cx, Player, player => player.is_looping)?.into()),
            |cx| {
                let is_looping = cx.bool(0);
                own!(cx, Player, player => player.is_looping = is_looping)?;
                NONE
            },
        ),
        Attr(
            "loopStart",
            |cx| Ok(own!(cx, Player, player => player.loop_start)?.into()),
            |cx| {
                let start = cx.double(0)?;
                own!(cx, Player, player => player.loop_start = start)?;
                NONE
            },
        ),
        Attr(
            "loopEnd",
            |cx| Ok(own!(cx, Player, player => player.loop_end)?.into()),
            |cx| {
                let end = cx.double(0)?;
                own!(cx, Player, player => player.loop_end = end)?;
                NONE
            },
        ),
        Method("start", 0, |cx| {
            let node = cx.state::<Node>()?;
            let when = if cx.has(0) { cx.double(0)? } else { 0.0 };
            let offset = if cx.has(1) { cx.double(1)? } else { 0.0 };
            let duration = if cx.has(2) { Some(cx.double(2)?) } else { None };
            let now = node.context.graph().time();
            let result = own!(cx, Player, player => player.start(when, offset, duration, now))?;
            check(cx, result)?;
            acquire(cx)?;
            started(cx, &node);
            NONE
        }),
    ]);

// The sound of `<audio>` and `<video>`.

/// <https://webaudio.github.io/web-audio-api/#dom-audiocontext-createmediaelementsource>
pub fn element_source(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let element = match origin {
        Origin::New(options) => cx.member(options, "mediaElement")?.unwrap_or_default(),
        Origin::Method => cx.arg(0),
    };
    let node = cx.node_of(element).filter(|_| cx.is(element, "HTMLMediaElement"));
    let Some(node) = node else { return cx.type_error("The argument is not an HTMLMediaElement") };
    if context.live().is_none() {
        return cx.type_error("The context is not an AudioContext");
    }
    let media = media::player_of(cx, node)?;
    if media.has_route() {
        return cx.throw("InvalidStateError", "The sound of this element goes to another node already");
    }
    let tap = Arc::<Tap>::default();
    let stream = Stream::new(tap.clone(), f64::from(context.rate));
    let processor = Processor::Feed(Box::new(stream));
    let object =
        finish(cx, context, origin, "MediaElementAudioSourceNode", processor, &[], Layout::default())?;
    if let Some(node) = cx.state_of::<Node>(object) {
        let mut elements = context.elements.borrow_mut();
        elements.retain(|media| media.strong_count() > 0);
        elements.push(Rc::downgrade(&media));
        drop(elements);
        media::set_route(cx, &media, Route::new(context, node.handle.clone(), tap));
        cx.set_cached_in(object, "mediaElement", element);
    }
    Ok(object)
}

pub const ELEMENT_SOURCE: Interface = interface("MediaElementAudioSourceNode")
    .extends("AudioNode")
    .constructor(2, |cx| construct(cx, element_source))
    .members(&[Get("mediaElement", |cx| cx.cached("mediaElement", |_| Ok(Value::Null)))]);

// Oscillators and their waves.

pub struct WaveState(Arc<Wave>);

impl State for WaveState {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.0.byte_len());
    }
}

fn is_normalized(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<bool> {
    Ok(!cx.member_bool(options, "disableNormalization")?)
}

/// `context.createPeriodicWave()`
pub fn create_wave(cx: &mut Cx) -> JsResult {
    let (cosines, sines) = (floats(cx, 0)?, floats(cx, 1)?);
    let options = cx.dict(2)?;
    let is_normalized = is_normalized(cx, options)?;
    let wave = check(cx, Wave::new(&cosines, &sines, is_normalized))?;
    cx.create("PeriodicWave", WaveState(Arc::new(wave)))
}

pub const PERIODIC_WAVE: Interface = interface("PeriodicWave").constructor(1, |cx| {
    context(cx)?;
    let options = cx.dict(1)?;
    let is_normalized = is_normalized(cx, options)?;
    let mut part = |name| match cx.member(options, name)? {
        Some(value) => to_floats(cx, value).map(Some),
        None => Ok(None),
    };
    let (sines, cosines) = (part("imag")?, part("real")?);
    let (cosines, sines) = match (cosines, sines) {
        (None, None) => (vec![0.0; 2], vec![0.0, 1.0]),
        (Some(cosines), None) => {
            let sines = vec![0.0; cosines.len()];
            (cosines, sines)
        }
        (None, Some(sines)) => (vec![0.0; sines.len()], sines),
        (Some(cosines), Some(sines)) => (cosines, sines),
    };
    let wave = check(cx, Wave::new(&cosines, &sines, is_normalized))?;
    cx.construct(WaveState(Arc::new(wave)))
});

fn wave_of(cx: &mut Cx, value: Value) -> JsResult<Arc<Wave>> {
    match cx.state_of::<WaveState>(value) {
        Some(wave) => Ok(wave.0.clone()),
        None => cx.type_error("This is not a PeriodicWave"),
    }
}

pub fn oscillator(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (layout, options) = (Layout::read(cx, origin)?, origin.options());
    let detune = float_option(cx, options, "detune", 0.0)?;
    let frequency = float_option(cx, options, "frequency", 440.0)?;
    let wave = match cx.member(options, "periodicWave")? {
        Some(value) => Some(wave_of(cx, value)?),
        None => None,
    };
    let shape = word_option(cx, options, "type", &Shape::ALL, Shape::name)?.unwrap_or(Shape::Sine);
    let mut oscillator = Oscillator::default();
    match wave {
        Some(wave) => oscillator.set_wave(wave),
        None => check(cx, oscillator.set_shape(shape))?,
    }
    let processor = Processor::Oscillator(oscillator);
    finish(cx, context, origin, "OscillatorNode", processor, &[frequency, detune], layout)
}

pub const OSCILLATOR: Interface = interface("OscillatorNode")
    .extends("AudioScheduledSourceNode")
    .constructor(1, |cx| construct(cx, oscillator))
    .members(&[
        Attr(
            "type",
            |cx| {
                let shape = own!(cx, Oscillator, oscillator => oscillator.shape())?;
                cx.new_string(shape.name())
            },
            |cx| {
                let Some(shape) = word(cx, &Shape::ALL, Shape::name)? else { return NONE };
                let result = own!(cx, Oscillator, oscillator => oscillator.set_shape(shape))?;
                check(cx, result)?;
                NONE
            },
        ),
        Get("frequency", |cx| param(cx, "frequency", 0)),
        Get("detune", |cx| param(cx, "detune", 1)),
        Method("setPeriodicWave", 1, |cx| {
            let wave = cx.arg(0);
            let wave = wave_of(cx, wave)?;
            own!(cx, Oscillator, oscillator => oscillator.set_wave(wave))?;
            NONE
        }),
    ]);

// Splitters and mergers.

/// How many inputs or outputs a node is to have.
fn port_count(cx: &mut Cx, origin: Origin, name: &str) -> JsResult<usize> {
    let count = match origin {
        Origin::New(options) => count_option(cx, options, name, 6)?,
        Origin::Method => count_or(cx, 0, 6)?,
    };
    if (1..=spook_webaudio::MOST_CHANNELS).contains(&count) {
        return Ok(count);
    }
    cx.throw("IndexSizeError", &format!("The {name} is not supported"))
}

pub fn splitter(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let layout = Layout::read(cx, origin)?;
    let processor = Processor::Splitter(port_count(cx, origin, "numberOfOutputs")?);
    finish(cx, context, origin, "ChannelSplitterNode", processor, &[], layout)
}

pub const CHANNEL_SPLITTER: Interface =
    interface("ChannelSplitterNode").extends("AudioNode").constructor(1, |cx| construct(cx, splitter));

pub fn merger(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let layout = Layout::read(cx, origin)?;
    let processor = Processor::Merger(port_count(cx, origin, "numberOfInputs")?);
    finish(cx, context, origin, "ChannelMergerNode", processor, &[], layout)
}

pub const CHANNEL_MERGER: Interface =
    interface("ChannelMergerNode").extends("AudioNode").constructor(1, |cx| construct(cx, merger));

// Delays.

pub fn delay(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (layout, options) = (Layout::read(cx, origin)?, origin.options());
    // This is a double, but the parameter is not.
    let time = double_option(cx, options, "delayTime", 0.0)? as f32;
    let most = match origin {
        Origin::New(_) => double_option(cx, options, "maxDelayTime", 1.0)?,
        Origin::Method if cx.has(0) => cx.double(0)?,
        Origin::Method => 1.0,
    };
    let delay = {
        let graph = context.graph();
        Delay::new(most, f64::from(graph.rate()), graph.quantum(), graph.ledger())
    };
    let processor = Processor::Delay(Box::new(check(cx, delay)?), most as f32);
    finish(cx, context, origin, "DelayNode", processor, &[time], layout)
}

pub const DELAY: Interface = interface("DelayNode")
    .extends("AudioNode")
    .constructor(1, |cx| construct(cx, delay))
    .members(&[Get("delayTime", |cx| param(cx, "delayTime", 0))]);

// Filters.

pub fn biquad(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (layout, options) = (Layout::read(cx, origin)?, origin.options());
    let q = float_option(cx, options, "Q", 1.0)?;
    let detune = float_option(cx, options, "detune", 0.0)?;
    let frequency = float_option(cx, options, "frequency", 350.0)?;
    let gain = float_option(cx, options, "gain", 0.0)?;
    let mut filter = Biquad::default();
    if let Some(kind) = word_option(cx, options, "type", &FilterKind::ALL, FilterKind::name)? {
        filter.kind = kind;
    }
    let values = [frequency, detune, q, gain];
    finish(cx, context, origin, "BiquadFilterNode", Processor::Biquad(filter), &values, layout)
}

/// The response of a filter for the frequencies in the first argument.
fn frequency_response(cx: &mut Cx) -> JsResult {
    let arrays = [0, 1, 2].map(|index| check_array(cx, index, "Float32Array"));
    let [frequencies, sizes, angles] = arrays;
    let (frequencies, sizes, angles) = (frequencies?, sizes?, angles?);
    let bytes = cx.vm.buffer_source_bytes(frequencies).unwrap_or_default();
    let length = |cx: &Cx, array| cx.vm.buffer_source_range(array).map_or(0, |(.., length)| length);
    if length(cx, sizes) != bytes.len() || length(cx, angles) != bytes.len() {
        return cx.throw("InvalidAccessError", "The arrays do not have the same length");
    }
    let frequencies: Vec<f32> =
        bytes.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect();
    let found = with(cx, |graph, node| {
        let rate = f64::from(graph.rate());
        match graph.processor(node) {
            Processor::Biquad(filter) => filter.response(graph.params(node), rate, &frequencies),
            Processor::Iir(filter) => filter.response(rate, &frequencies),
            _ => Vec::new(),
        }
    })?;
    let (found_sizes, found_angles): (Vec<f32>, Vec<f32>) = found.into_iter().unzip();
    fill_array(cx, sizes, &to_bytes(&found_sizes));
    fill_array(cx, angles, &to_bytes(&found_angles));
    NONE
}

pub const BIQUAD_FILTER: Interface =
    interface("BiquadFilterNode").extends("AudioNode").constructor(1, |cx| construct(cx, biquad)).members(&[
        Attr(
            "type",
            |cx| {
                let kind = own!(cx, Biquad, filter => filter.kind)?;
                cx.new_string(kind.name())
            },
            |cx| {
                let Some(kind) = word(cx, &FilterKind::ALL, FilterKind::name)? else { return NONE };
                own!(cx, Biquad, filter => filter.kind = kind)?;
                NONE
            },
        ),
        Get("frequency", |cx| param(cx, "frequency", 0)),
        Get("detune", |cx| param(cx, "detune", 1)),
        Get("Q", |cx| param(cx, "Q", 2)),
        Get("gain", |cx| param(cx, "gain", 3)),
        Method("getFrequencyResponse", 3, frequency_response),
    ]);

pub fn iir(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let layout = Layout::read(cx, origin)?;
    let (back, forward) = match origin {
        Origin::Method => (None, None),
        Origin::New(options) => (cx.member(options, "feedback")?, cx.member(options, "feedforward")?),
    };
    let (forward, back) = match (origin, forward, back) {
        (Origin::Method, ..) => (cx.arg(0), cx.arg(1)),
        (_, Some(forward), Some(back)) => (forward, back),
        _ => return cx.type_error("The options need feedforward and feedback"),
    };
    let (forward, back) = (to_doubles(cx, forward)?, to_doubles(cx, back)?);
    let filter = check(cx, Iir::new(&forward, &back))?;
    finish(cx, context, origin, "IIRFilterNode", Processor::Iir(filter), &[], layout)
}

pub const IIR_FILTER: Interface = interface("IIRFilterNode")
    .extends("AudioNode")
    .constructor(2, |cx| construct(cx, iir))
    .members(&[Method("getFrequencyResponse", 3, frequency_response)]);

// Wave shapers.

fn to_curve(cx: &mut Cx, values: Vec<f32>) -> JsResult<Arc<[f32]>> {
    if values.len() < 2 {
        return cx.throw("InvalidStateError", "A curve needs at least two values");
    }
    Ok(values.into())
}

pub fn shaper(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (layout, options) = (Layout::read(cx, origin)?, origin.options());
    let curve = match cx.member(options, "curve")? {
        Some(value) => {
            let values = to_floats(cx, value)?;
            Some(to_curve(cx, values)?)
        }
        None => None,
    };
    let mut shaper = Shaper::default();
    if let Some(oversample) = word_option(cx, options, "oversample", &Oversample::ALL, Oversample::name)? {
        shaper.set_oversample(oversample);
    }
    shaper.set_curve(curve.clone());
    let object = finish(cx, context, origin, "WaveShaperNode", Processor::Shaper(shaper), &[], layout)?;
    if let (Some(curve), Some(node)) = (curve, cx.state_of::<Node>(object)) {
        node.is_set.set(true);
        let array = new_array(cx, &curve);
        cx.set_cached_in(object, "curve", array);
        context.wake();
    }
    Ok(object)
}

pub const WAVE_SHAPER: Interface =
    interface("WaveShaperNode").extends("AudioNode").constructor(1, |cx| construct(cx, shaper)).members(&[
        Attr(
            "curve",
            |cx| cx.cached("curve", |_| Ok(Value::Null)),
            |cx| {
                let node = cx.state::<Node>()?;
                let mut curve = None;
                if !cx.arg(0).is_nullish() {
                    let array = check_array(cx, 0, "Float32Array")?;
                    let bytes = cx.vm.buffer_source_bytes(array).unwrap_or_default();
                    let values = bytes.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes));
                    curve = Some(to_curve(cx, values.collect())?);
                    if node.is_set.replace(true) {
                        return cx.throw("InvalidStateError", "The curve can only be set once");
                    }
                }
                // This stays as it is, whatever happens to the array of the script.
                let array = curve.as_ref().map_or(Value::Null, |curve| new_array(cx, curve));
                cx.set_cached("curve", array);
                own!(cx, Shaper, shaper => shaper.set_curve(curve))?;
                node.context.wake();
                NONE
            },
        ),
        Attr(
            "oversample",
            |cx| {
                let oversample = own!(cx, Shaper, shaper => shaper.oversample())?;
                cx.new_string(oversample.name())
            },
            |cx| {
                let Some(oversample) = word(cx, &Oversample::ALL, Oversample::name)? else { return NONE };
                own!(cx, Shaper, shaper => shaper.set_oversample(oversample))?;
                NONE
            },
        ),
    ]);

// Panners.

pub fn stereo_panner(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let layout = Layout::read(cx, origin)?;
    let pan = float_option(cx, origin.options(), "pan", 0.0)?;
    finish(cx, context, origin, "StereoPannerNode", Processor::StereoPanner, &[pan], layout)
}

pub const STEREO_PANNER: Interface = interface("StereoPannerNode")
    .extends("AudioNode")
    .constructor(1, |cx| construct(cx, stereo_panner))
    .members(&[Get("pan", |cx| param(cx, "pan", 0))]);

pub fn panner(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (layout, options) = (Layout::read(cx, origin)?, origin.options());
    let mut settings = PannerSettings::default();
    settings.inner_angle = double_option(cx, options, "coneInnerAngle", settings.inner_angle)?;
    settings.outer_angle = double_option(cx, options, "coneOuterAngle", settings.outer_angle)?;
    settings.outer_volume = double_option(cx, options, "coneOuterGain", settings.outer_volume)?;
    if let Some(distance) = word_option(cx, options, "distanceModel", &Distance::ALL, Distance::name)? {
        settings.distance = distance;
    }
    settings.farthest = double_option(cx, options, "maxDistance", settings.farthest)?;
    let mut values = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let names = ["positionX", "positionY", "positionZ", "orientationX", "orientationY", "orientationZ"];
    for (name, value) in names.iter().zip(&mut values) {
        *value = float_option(cx, options, name, *value)?;
    }
    if let Some(model) = word_option(cx, options, "panningModel", &Model::ALL, Model::name)? {
        settings.model = model;
    }
    settings.nearest = double_option(cx, options, "refDistance", settings.nearest)?;
    settings.rolloff = double_option(cx, options, "rolloffFactor", settings.rolloff)?;
    check(cx, settings.check())?;
    let mut panner = Box::<Panner>::default();
    panner.settings = settings;
    let processor = Processor::Panner(panner);
    finish(cx, context, origin, "PannerNode", processor, &values, layout)
}

/// Changes one of the settings, unless it is not allowed.
fn set_panner(cx: &mut Cx, set: impl FnOnce(&mut PannerSettings)) -> JsResult {
    let mut settings = own!(cx, Panner, panner => panner.settings)?;
    set(&mut settings);
    check(cx, settings.check())?;
    own!(cx, Panner, panner => panner.settings = settings)?;
    NONE
}

/// The attribute for one of the numbers.
macro_rules! panner_number {
    ($name:literal, $field:ident) => {
        Attr($name, |cx| Ok(own!(cx, Panner, panner => panner.settings.$field)?.into()), |cx| {
            let value = cx.double(0)?;
            set_panner(cx, |settings| settings.$field = value)
        })
    };
}

pub const PANNER: Interface =
    interface("PannerNode").extends("AudioNode").constructor(1, |cx| construct(cx, panner)).members(&[
        Attr(
            "panningModel",
            |cx| {
                let model = own!(cx, Panner, panner => panner.settings.model)?;
                cx.new_string(model.name())
            },
            |cx| match word(cx, &Model::ALL, Model::name)? {
                Some(model) => set_panner(cx, |settings| settings.model = model),
                None => NONE,
            },
        ),
        Get("positionX", |cx| param(cx, "positionX", 0)),
        Get("positionY", |cx| param(cx, "positionY", 1)),
        Get("positionZ", |cx| param(cx, "positionZ", 2)),
        Get("orientationX", |cx| param(cx, "orientationX", 3)),
        Get("orientationY", |cx| param(cx, "orientationY", 4)),
        Get("orientationZ", |cx| param(cx, "orientationZ", 5)),
        Attr(
            "distanceModel",
            |cx| {
                let distance = own!(cx, Panner, panner => panner.settings.distance)?;
                cx.new_string(distance.name())
            },
            |cx| match word(cx, &Distance::ALL, Distance::name)? {
                Some(distance) => set_panner(cx, |settings| settings.distance = distance),
                None => NONE,
            },
        ),
        panner_number!("refDistance", nearest),
        panner_number!("maxDistance", farthest),
        panner_number!("rolloffFactor", rolloff),
        panner_number!("coneInnerAngle", inner_angle),
        panner_number!("coneOuterAngle", outer_angle),
        panner_number!("coneOuterGain", outer_volume),
        Method("setPosition", 3, |cx| set_params(cx, 0, 3)),
        Method("setOrientation", 3, |cx| set_params(cx, 3, 3)),
    ]);

/// <https://webaudio.github.io/web-audio-api/#AudioListener>
pub const LISTENER: Interface = interface("AudioListener").members(&[
    Get("positionX", |cx| param(cx, "positionX", 0)),
    Get("positionY", |cx| param(cx, "positionY", 1)),
    Get("positionZ", |cx| param(cx, "positionZ", 2)),
    Get("forwardX", |cx| param(cx, "forwardX", 3)),
    Get("forwardY", |cx| param(cx, "forwardY", 4)),
    Get("forwardZ", |cx| param(cx, "forwardZ", 5)),
    Get("upX", |cx| param(cx, "upX", 6)),
    Get("upY", |cx| param(cx, "upY", 7)),
    Get("upZ", |cx| param(cx, "upZ", 8)),
    Method("setPosition", 3, |cx| set_params(cx, 0, 3)),
    Method("setOrientation", 6, |cx| set_params(cx, 3, 6)),
]);

// Analysers.

pub fn analyser(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (layout, options) = (Layout::read(cx, origin)?, origin.options());
    let mut analyser = Analyser::default();
    let size = count_option(cx, options, "fftSize", analyser.size())?;
    let (least, most) = analyser.range();
    let most = double_option(cx, options, "maxDecibels", most)?;
    let least = double_option(cx, options, "minDecibels", least)?;
    let smoothing = double_option(cx, options, "smoothingTimeConstant", analyser.smoothing())?;
    check(cx, analyser.set_size(size))?;
    check(cx, analyser.set_range(least, most))?;
    check(cx, analyser.set_smoothing(smoothing))?;
    let processor = Processor::Analyser(Box::new(analyser));
    finish(cx, context, origin, "AnalyserNode", processor, &[], layout)
}

/// Fills the array of a script with what an analyser knows.
fn analyse(cx: &mut Cx, kind: &str, find: impl FnOnce(&mut Analyser, u64) -> Vec<u8>) -> JsResult {
    let array = check_array(cx, 0, kind)?;
    let frame = with(cx, |graph, _| graph.frame())?;
    let bytes = own!(cx, Analyser, analyser => find(analyser, frame))?;
    fill_array(cx, array, &bytes);
    NONE
}

pub const ANALYSER: Interface =
    interface("AnalyserNode").extends("AudioNode").constructor(1, |cx| construct(cx, analyser)).members(&[
        Method("getFloatFrequencyData", 1, |cx| {
            analyse(cx, "Float32Array", |analyser, frame| to_bytes(&analyser.frequencies(frame)))
        }),
        Method("getByteFrequencyData", 1, |cx| analyse(cx, "Uint8Array", Analyser::frequency_bytes)),
        Method("getFloatTimeDomainData", 1, |cx| {
            analyse(cx, "Float32Array", |analyser, _| to_bytes(&analyser.samples()))
        }),
        Method("getByteTimeDomainData", 1, |cx| {
            analyse(cx, "Uint8Array", |analyser, _| analyser.sample_bytes())
        }),
        Attr(
            "fftSize",
            |cx| Ok((own!(cx, Analyser, analyser => analyser.size())? as f64).into()),
            |cx| {
                let size = cx.ulong(0)? as usize;
                let result = own!(cx, Analyser, analyser => analyser.set_size(size))?;
                check(cx, result)?;
                NONE
            },
        ),
        Get("frequencyBinCount", |cx| {
            Ok((own!(cx, Analyser, analyser => analyser.size() / 2)? as f64).into())
        }),
        Attr(
            "minDecibels",
            |cx| Ok(own!(cx, Analyser, analyser => analyser.range().0)?.into()),
            |cx| {
                let least = cx.double(0)?;
                let result = own!(cx, Analyser, analyser => analyser.set_range(least, analyser.range().1))?;
                check(cx, result)?;
                NONE
            },
        ),
        Attr(
            "maxDecibels",
            |cx| Ok(own!(cx, Analyser, analyser => analyser.range().1)?.into()),
            |cx| {
                let most = cx.double(0)?;
                let result = own!(cx, Analyser, analyser => analyser.set_range(analyser.range().0, most))?;
                check(cx, result)?;
                NONE
            },
        ),
        Attr(
            "smoothingTimeConstant",
            |cx| Ok(own!(cx, Analyser, analyser => analyser.smoothing())?.into()),
            |cx| {
                let smoothing = cx.double(0)?;
                let result = own!(cx, Analyser, analyser => analyser.set_smoothing(smoothing))?;
                check(cx, result)?;
                NONE
            },
        ),
    ]);

// Convolvers.

/// Sets the impulse response of a node: <https://webaudio.github.io/web-audio-api/#dom-convolvernode-buffer>
fn set_response(cx: &mut Cx, object: Value, node: &Node, value: Value) -> JsResult<()> {
    let buffer = buffer::nullable(cx, value)?;
    let mut convolver = None;
    if let Some(buffer) = &buffer {
        check(cx, check_response(buffer.channel_count(), buffer.rate(), node.context.rate))?;
        let sound = buffer.acquire(cx);
        let (quantum, ledger) = {
            let graph = node.context.graph();
            (graph.quantum(), graph.ledger().clone())
        };
        // This takes a while, during which the graph goes on.
        let made = Convolver::new(&sound, node.is_normalizing.get(), quantum, &ledger);
        convolver = Some(Box::new(check(cx, made)?));
    }
    if let Processor::Convolver(old) = node.context.graph().processor_mut(node.id()) {
        *old = convolver;
    }
    cx.set_cached_in(object, "buffer", if buffer.is_some() { value } else { Value::Null });
    Ok(())
}

pub fn convolver(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (layout, options) = (Layout::read(cx, origin)?, origin.options());
    let buffer = cx.member(options, "buffer")?.unwrap_or_default();
    let is_normalizing = is_normalized(cx, options)?;
    let object = finish(cx, context, origin, "ConvolverNode", Processor::Convolver(None), &[], layout)?;
    if let Some(node) = cx.state_of::<Node>(object) {
        node.is_normalizing.set(is_normalizing);
        set_response(cx, object, &node, buffer)?;
    }
    Ok(object)
}

pub const CONVOLVER: Interface =
    interface("ConvolverNode").extends("AudioNode").constructor(1, |cx| construct(cx, convolver)).members(&[
        Attr(
            "buffer",
            |cx| cx.cached("buffer", |_| Ok(Value::Null)),
            |cx| {
                let node = cx.state::<Node>()?;
                let (this, buffer) = (cx.this, cx.arg(0));
                set_response(cx, this, &node, buffer)?;
                NONE
            },
        ),
        Attr(
            "normalize",
            |cx| Ok(cx.state::<Node>()?.is_normalizing.get().into()),
            |cx| {
                cx.state::<Node>()?.is_normalizing.set(cx.bool(0));
                NONE
            },
        ),
    ]);

// Compressors.

pub fn compressor(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (layout, options) = (Layout::read(cx, origin)?, origin.options());
    let mut values = [-24.0, 30.0, 12.0, 0.003, 0.25];
    for (name, value) in ["threshold", "knee", "ratio", "attack", "release"].iter().zip(&mut values) {
        *value = float_option(cx, options, name, *value)?;
    }
    let processor = Processor::Compressor(Box::default());
    finish(cx, context, origin, "DynamicsCompressorNode", processor, &values, layout)
}

pub const DYNAMICS_COMPRESSOR: Interface = interface("DynamicsCompressorNode")
    .extends("AudioNode")
    .constructor(1, |cx| construct(cx, compressor))
    .members(&[
        Get("threshold", |cx| param(cx, "threshold", 0)),
        Get("knee", |cx| param(cx, "knee", 1)),
        Get("ratio", |cx| param(cx, "ratio", 2)),
        Get("reduction", |cx| {
            Ok(f64::from(own!(cx, Compressor, compressor => compressor.reduction())?).into())
        }),
        Get("attack", |cx| param(cx, "attack", 3)),
        Get("release", |cx| param(cx, "release", 4)),
    ]);

// Script processors.

pub fn script(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let (size, inputs, outputs) = (count_or(cx, 0, 0)?, count_or(cx, 1, 2)?, count_or(cx, 2, 2)?);
    let script = check(cx, Script::new(size, inputs, outputs))?;
    let processor = Processor::Script(Box::new(script));
    finish(cx, context, origin, "ScriptProcessorNode", processor, &[], Layout::default())
}

pub const SCRIPT_PROCESSOR: Interface = interface("ScriptProcessorNode").extends("AudioNode").members(&[
    Handler("onaudioprocess"),
    Get("bufferSize", |cx| Ok((own!(cx, Script, script => script.size)? as f64).into())),
]);

/// Lets scripts make the next part of a sound:
/// <https://webaudio.github.io/web-audio-api/#dom-scriptprocessornode-onaudioprocess>
pub fn ask(
    cx: &mut Cx,
    context: &Rc<Context>,
    id: NodeId,
    node: Value,
    request: Request,
) -> JsResult<Samples> {
    let shape = match context.graph().processor(id) {
        Processor::Script(script) => (script.size, script.outputs),
        _ => return Ok(Vec::new()),
    };
    let (size, outputs) = shape;
    let input = match request.input {
        input if input.is_empty() => vec![vec![0.0; size]],
        input => input,
    };
    let input = buffer::filled(cx, input, context.rate)?;
    let output = buffer::empty(cx, outputs.max(1), size, context.rate)?;
    let values = [("playbackTime", request.time.into()), ("inputBuffer", input), ("outputBuffer", output)];
    let event = events::create(cx, "AudioProcessingEvent", "audioprocess", [false; 3], &values);
    cx.hold(&[node, output]);
    events::dispatch(cx, node, event);
    Ok(cx.state_of::<Buffer>(output).map(|buffer| buffer.copy(cx)).unwrap_or_default())
}
