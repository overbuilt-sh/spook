//! <https://w3c.github.io/webcodecs/#audiodecoder-interface> and the three others,
//! which all work in the same way.

use super::chunk::Chunk;
use super::config::{Config, Kind, wants_key};
use super::frame::Holder as FrameHolder;
use super::machines::{Broken, Input, Machine, Notes, Output, is_start};
use super::required;
use super::sound::Holder as SoundHolder;
use crate::dom::events;
use crate::jobs;
use crate::webidl::Member::{self, Async, Get, Handler, Method, Static};
use crate::webidl::{Cx, Held, Interface, State, interface, promise_for};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Unconfigured,
    Configured,
    Closed,
}

/// What is to be done, one after the other.
enum Message {
    Configure(Config),
    Input(Input),
    Flush,
}

/// What is left to do here once something is done elsewhere.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Was {
    Configured,
    Put,
    Flushed,
}

struct Codec {
    kind: Kind,
    output: Value,
    error: Value,
    status: Cell<Status>,
    /// How many inputs were not taken yet.
    size: Cell<u32>,
    /// Changes whenever all that was asked for before does not count anymore.
    age: Cell<u64>,
    messages: RefCell<VecDeque<Message>>,
    /// Nothing while it works on another thread.
    machine: RefCell<Option<Box<dyn Machine>>>,
    is_busy: Cell<bool>,
    /// The promises of each `flush()` that is not done.
    flushes: Held<(&'static str, Value)>,
    /// Whether the next chunk has to be one that decoding can start with.
    needs_start: Cell<bool>,
    /// The name of the codec, which says how chunks begin.
    name: RefCell<String>,
    /// How the frames are turned that go in, which has to stay the same.
    turned: Cell<Option<(u8, bool)>>,
    /// Whether an event is on its way.
    is_telling: Cell<bool>,
}

impl State for Codec {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.output);
        tracer.value(self.error);
        self.flushes.borrow().iter().for_each(|(_, promise)| tracer.value(*promise));
    }
}

fn construct(cx: &mut Cx, kind: Kind) -> JsResult {
    let init = cx.dict(0)?;
    let mut callback = |name| {
        let value = required(cx, init, name)?;
        if cx.vm.is_function(value) { Ok(value) } else { cx.type_error("The callback is not a function") }
    };
    let (error, output) = (callback("error")?, callback("output")?);
    cx.construct(Codec {
        kind,
        output,
        error,
        status: Cell::new(Status::Unconfigured),
        size: Cell::new(0),
        age: Cell::new(0),
        messages: RefCell::default(),
        machine: RefCell::default(),
        is_busy: Cell::new(false),
        flushes: Held::default(),
        needs_start: Cell::new(true),
        name: RefCell::default(),
        turned: Cell::new(None),
        is_telling: Cell::new(false),
    })
}

/// What comes back from another thread.
struct Done {
    outputs: Result<Vec<Output>, Broken>,
    /// Nothing if there is none for what was asked.
    machine: Option<Box<dyn Machine>>,
}

impl Codec {
    fn check_configured(&self, cx: &mut Cx) -> JsResult<()> {
        match self.status.get() {
            Status::Configured => Ok(()),
            _ => cx.throw("InvalidStateError", "The codec is not configured"),
        }
    }

    fn check_open(&self, cx: &mut Cx) -> JsResult<()> {
        match self.status.get() {
            Status::Closed => cx.throw("InvalidStateError", "The codec is closed"),
            _ => Ok(()),
        }
    }

    fn add(self: &Rc<Self>, cx: &mut Cx, message: Message) {
        self.messages.borrow_mut().push_back(message);
        self.go_on(cx, cx.this);
    }

    /// Starts on the next message, if nothing is being worked on.
    fn go_on(self: &Rc<Self>, cx: &mut Cx, object: Value) {
        if self.is_busy.get() {
            return;
        }
        let Some(message) = self.messages.borrow_mut().pop_front() else { return };
        self.is_busy.set(true);
        let machine = self.machine.take();
        let (codec, age) = (self.clone(), self.age.get());
        let was = match message {
            Message::Configure(_) => Was::Configured,
            Message::Input(_) => Was::Put,
            Message::Flush => Was::Flushed,
        };
        let work = move || {
            let run = |machine: Option<Box<dyn Machine>>, input| match machine {
                Some(mut machine) => {
                    let outputs = machine.run(input);
                    Done { outputs, machine: Some(machine) }
                }
                None => Done { outputs: Ok(Vec::new()), machine: None },
            };
            match message {
                // What the last one still has goes first.
                Message::Configure(config) => Done { machine: config.machine(), ..run(machine, Input::End) },
                Message::Input(input) => run(machine, input),
                Message::Flush => run(machine, Input::End),
            }
        };
        jobs::start(cx, vec![object], work, move |cx, values, done| {
            codec.finish(cx, values[0], age, was, done);
        });
    }

    fn finish(self: &Rc<Self>, cx: &mut Cx, object: Value, age: u64, was: Was, done: Option<Done>) {
        let is_over = || self.age.get() != age;
        if is_over() {
            return;
        }
        if was == Was::Put {
            self.size.set(self.size.get().saturating_sub(1));
            self.tell(cx, object);
        }
        let Some(Done { outputs: Ok(outputs), machine }) = done else {
            return self.fail(cx, object, "EncodingError", "The data cannot be used");
        };
        let is_missing = machine.is_none();
        *self.machine.borrow_mut() = machine;
        for output in outputs {
            if let Ok(arguments) = arguments(cx, output) {
                cx.call_back(self.output, Value::Undefined, &arguments);
            }
            if is_over() {
                return;
            }
        }
        if is_missing {
            return self.fail(cx, object, "NotSupportedError", "There is no codec for this");
        }
        if was == Was::Flushed && !self.flushes.borrow().is_empty() {
            let (_, promise) = self.flushes.remove(0);
            settle(cx, promise, Ok(Value::Undefined));
        }
        self.is_busy.set(false);
        self.go_on(cx, object);
    }

    /// Says that fewer inputs wait than before, once for all that happen until then.
    fn tell(self: &Rc<Self>, cx: &Cx, object: Value) {
        if !self.is_telling.replace(true) {
            let codec = self.clone();
            cx.queue(vec![object], move |cx, values| {
                codec.is_telling.set(false);
                events::fire(cx, values[0], "dequeue", false, false);
            });
        }
    }

    /// Forgets all that was to be done. Returns the promises for that.
    fn stop(self: &Rc<Self>, cx: &Cx, object: Value, status: Status) -> Vec<(&'static str, Value)> {
        self.status.set(status);
        self.age.set(self.age.get() + 1);
        self.messages.borrow_mut().clear();
        self.machine.take();
        self.is_busy.set(false);
        self.needs_start.set(true);
        self.turned.set(None);
        if self.size.replace(0) > 0 {
            self.tell(cx, object);
        }
        self.flushes.take()
    }

    fn fail(self: &Rc<Self>, cx: &mut Cx, object: Value, name: &str, message: &str) {
        let flushes = self.stop(cx, object, Status::Closed);
        let error = cx.new_exception(name, message);
        cx.hold(&[error]);
        flushes.iter().for_each(|(_, promise)| cx.hold(&[*promise]));
        cx.call_back(self.error, Value::Undefined, &[error]);
        flushes.into_iter().for_each(|(_, promise)| settle(cx, promise, Err(error)));
    }
}

fn settle(cx: &mut Cx, promise: Value, result: Result<Value, Value>) {
    if let Value::Object(promise) = promise {
        cx.vm.settle_promise(promise, result);
    }
}

/// What the callback for something gets.
fn arguments(cx: &mut Cx, output: Output) -> JsResult<Vec<Value>> {
    let (chunk, Notes { config, layer }) = match output {
        Output::Frame(frame) => return Ok(vec![frame.object(cx)?]),
        Output::Sound(sound) => return Ok(vec![sound.object(cx)?]),
        Output::Chunk(chunk, notes) => (chunk.object(cx)?, notes),
    };
    let about = cx.vm.new_object();
    cx.hold(&[chunk, about.into()]);
    if let Some(config) = config {
        let config = config.write(cx)?;
        cx.put(about, "decoderConfig", config);
    }
    if let Some(layer) = layer {
        let inside = cx.vm.new_object();
        cx.put(inside, "temporalLayerId", u32::from(layer).into());
        cx.put(about, "svc", inside.into());
    }
    Ok(vec![chunk, about.into()])
}

fn configure(cx: &mut Cx) -> JsResult {
    let codec = cx.state::<Codec>()?;
    let config = Config::read(cx, codec.kind, cx.arg(0))?;
    codec.check_open(cx)?;
    codec.status.set(Status::Configured);
    codec.needs_start.set(true);
    codec.turned.set(None);
    config.codec().clone_into(&mut codec.name.borrow_mut());
    codec.add(cx, Message::Configure(config));
    Ok(Value::Undefined)
}

/// Lets a promise say when all that was asked for before is done.
fn flush(cx: &mut Cx) -> JsResult {
    let codec = cx.state::<Codec>()?;
    codec.check_configured(cx)?;
    codec.needs_start.set(true);
    let promise = cx.vm.new_host_promise();
    codec.flushes.push(&cx.world, "flush", promise.into());
    codec.add(cx, Message::Flush);
    Ok(promise.into())
}

fn stop(cx: &mut Cx, status: Status) -> JsResult {
    let codec = cx.state::<Codec>()?;
    codec.check_open(cx)?;
    let flushes = codec.stop(cx, cx.this, status);
    if !flushes.is_empty() {
        let error = cx.new_exception("AbortError", "The codec was stopped");
        cx.hold(&[error]);
        flushes.into_iter().for_each(|(_, promise)| settle(cx, promise, Err(error)));
    }
    Ok(Value::Undefined)
}

fn put(cx: &mut Cx, codec: &Rc<Codec>, input: Input) -> JsResult {
    codec.size.set(codec.size.get() + 1);
    codec.add(cx, Message::Input(input));
    Ok(Value::Undefined)
}

/// `decode(chunk)`
fn decode(cx: &mut Cx) -> JsResult {
    let codec = cx.state::<Codec>()?;
    let chunk = Chunk::of(cx, 0, codec.kind == Kind::VideoDecoder)?;
    codec.check_configured(cx)?;
    if codec.needs_start.get() {
        let is_start = is_start(&codec.name.borrow(), &chunk.bytes).unwrap_or(true);
        if !chunk.is_key || !is_start {
            return cx.throw("DataError", "Decoding cannot start with this chunk");
        }
        codec.needs_start.set(false);
    }
    put(cx, &codec, Input::Chunk(chunk))
}

/// `encode(data)`
fn encode_sound(cx: &mut Cx) -> JsResult {
    let codec = cx.state::<Codec>()?;
    let Some(holder) = cx.state_of::<SoundHolder>(cx.arg(0)) else {
        return cx.type_error("The argument is not an AudioData");
    };
    let Some(sound) = holder.get() else { return cx.type_error("The sound is closed") };
    codec.check_configured(cx)?;
    put(cx, &codec, Input::Sound(sound))
}

/// `encode(frame, options)`
fn encode_frame(cx: &mut Cx) -> JsResult {
    let codec = cx.state::<Codec>()?;
    let Some(holder) = cx.state_of::<FrameHolder>(cx.arg(0)) else {
        return cx.type_error("The argument is not a VideoFrame");
    };
    let is_key = wants_key(cx, 1)?;
    let Some(frame) = holder.get() else { return cx.type_error("The frame is closed") };
    codec.check_configured(cx)?;
    let turned = (frame.turns, frame.is_flipped);
    if codec.turned.get().is_some_and(|known| known != turned) {
        return cx.throw("DataError", "The frame is turned in another way than those before");
    }
    codec.turned.set(Some(turned));
    put(cx, &codec, Input::Frame(Box::new(frame), is_key))
}

/// <https://w3c.github.io/webcodecs/#dom-videodecoder-isconfigsupported>
fn is_supported(cx: &mut Cx, kind: Kind) -> JsResult {
    let answer = |cx: &mut Cx| {
        let config = Config::read(cx, kind, cx.arg(0))?;
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        cx.put(object, "supported", config.is_supported().into());
        let config = config.write(cx)?;
        cx.put(object, "config", config);
        cx.resolved(object.into())
    };
    let answer = answer(cx);
    promise_for(cx.vm, answer)
}

fn size(cx: &mut Cx) -> JsResult {
    Ok(cx.state::<Codec>()?.size.get().into())
}

const COMMON: &[Member] = &[
    Get("state", |cx| {
        let status = cx.state::<Codec>()?.status.get();
        cx.new_string(match status {
            Status::Unconfigured => "unconfigured",
            Status::Configured => "configured",
            Status::Closed => "closed",
        })
    }),
    Handler("ondequeue"),
    Method("configure", 1, configure),
    Async("flush", 0, flush),
    Method("reset", 0, |cx| stop(cx, Status::Unconfigured)),
    Method("close", 0, |cx| stop(cx, Status::Closed)),
];

const fn codec(name: &'static str) -> Interface {
    interface(name).extends("EventTarget").with_dedicated_workers().secure().mixins(&[COMMON])
}

pub const AUDIO_DECODER: Interface =
    codec("AudioDecoder").constructor(1, |cx| construct(cx, Kind::AudioDecoder)).members(&[
        Get("decodeQueueSize", size),
        Method("decode", 1, decode),
        Static("isConfigSupported", 1, |cx| is_supported(cx, Kind::AudioDecoder)),
    ]);

pub const VIDEO_DECODER: Interface =
    codec("VideoDecoder").constructor(1, |cx| construct(cx, Kind::VideoDecoder)).members(&[
        Get("decodeQueueSize", size),
        Method("decode", 1, decode),
        Static("isConfigSupported", 1, |cx| is_supported(cx, Kind::VideoDecoder)),
    ]);

pub const AUDIO_ENCODER: Interface =
    codec("AudioEncoder").constructor(1, |cx| construct(cx, Kind::AudioEncoder)).members(&[
        Get("encodeQueueSize", size),
        Method("encode", 1, encode_sound),
        Static("isConfigSupported", 1, |cx| is_supported(cx, Kind::AudioEncoder)),
    ]);

pub const VIDEO_ENCODER: Interface =
    codec("VideoEncoder").constructor(1, |cx| construct(cx, Kind::VideoEncoder)).members(&[
        Get("encodeQueueSize", size),
        Method("encode", 1, encode_frame),
        Static("isConfigSupported", 1, |cx| is_supported(cx, Kind::VideoEncoder)),
    ]);
