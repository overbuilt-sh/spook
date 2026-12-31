//! The inside of a worklet: <https://webaudio.github.io/web-audio-api/#AudioWorkletGlobalScope>

use super::{Answer, Commons, Descriptor, Failure};
use crate::embedder::Credentials;
use crate::html::error;
use crate::html::messaging::{self, End};
use crate::html::structured_clone::{self, Stored};
use crate::post::{Post, lock};
use crate::webaudio::{float_option, word_option};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, WORKLET, interface, world_of};
use spook_js::{Error, JsResult, Tracer, Value};
use spook_webaudio::{Lane, Passage, Rate, Reply, Traits};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// What the world of a worklet knows about that.
pub struct Scope {
    commons: Arc<Commons>,
    parent: Arc<Post>,
    port: Value,
    /// The classes that scripts registered, by their names.
    makers: RefCell<HashMap<String, Value>>,
    /// The port of the processor that is being made.
    pending: Cell<Option<End>>,
    processors: RefCell<HashMap<u64, Rc<Processor>>>,
    /// The first frame of the quantum that is being made.
    frame: Cell<Option<u64>>,
}

impl Scope {
    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.port);
        self.makers.borrow().values().for_each(|maker| tracer.value(*maker));
        for processor in self.processors.borrow().values() {
            tracer.value(processor.object);
            processor.inputs.borrow().trace(tracer);
            processor.outputs.borrow().trace(tracer);
            processor.params.borrow().trace(tracer);
        }
    }

    fn frame(&self) -> u64 {
        self.frame.get().unwrap_or_else(|| (self.commons.clock)())
    }

    /// <https://webaudio.github.io/web-audio-api/#invoking-processor-constructor>
    fn make(&self, cx: &mut Cx, name: &str, options: &Stored, end: End) -> JsResult {
        let options = structured_clone::load_with(cx, options, &[])?;
        cx.hold(&[options]);
        let maker = self.makers.borrow().get(name).copied().unwrap_or_default();
        self.pending.set(Some(end));
        let object = cx.vm.construct_object(maker, &[options])?;
        if cx.state_of::<OwnPort>(object).is_none() {
            return cx.type_error("The constructor did not make an AudioWorkletProcessor");
        }
        Ok(object)
    }

    /// Ends a processor whose script threw something.
    fn fail(&self, cx: &mut Cx, id: u64, error: Value) {
        self.processors.borrow_mut().remove(&id);
        let (report, _) = error::examine(cx, error);
        error::log(cx, &report);
        self.parent.send(move |world, _| super::failed(world, id, report));
    }
}

/// Makes the world of a new thread that of a worklet.
pub fn open(cx: &mut Cx, commons: Arc<Commons>, parent: Arc<Post>, end: Option<End>) {
    let port = end.and_then(|end| messaging::open(cx, end).ok()).unwrap_or(Value::Null);
    cx.world.set_worklet(Scope {
        commons,
        parent,
        port,
        makers: RefCell::default(),
        pending: Cell::default(),
        processors: RefCell::default(),
        frame: Cell::default(),
    });
}

/// Imports a module, and then says what came of it.
pub fn load(cx: &mut Cx, address: &str, credentials: Credentials, answer: Answer) {
    cx.window().scripts.set_credentials(address, credentials);
    let promise = match cx.vm.import(address, address) {
        Ok(promise) => promise,
        Err(error) => {
            let failure = failure(cx, &error);
            return answer.give(Some(failure));
        }
    };
    let (answer, name) = (Cell::new(Some(answer)), address.to_owned());
    let done = cx.vm.react(promise, Vec::new(), move |vm, _, result| {
        let (Some(answer), Some(world)) = (answer.take(), world_of(vm)) else { return Ok(Value::Undefined) };
        let mut cx = Cx::new(vm, &world);
        let failure = match result {
            Err(error) if !cx.vm.has_module_run(&name) => Some(failure(&mut cx, &Error::Exception(error))),
            // What it registered before that is there.
            Err(error) => {
                cx.report(error);
                None
            }
            Ok(_) => None,
        };
        answer.give(failure);
        Ok(Value::Undefined)
    });
    cx.vm.set_handled(done);
}

/// Why a module could not run, for the page, which cannot have the error itself.
fn failure(cx: &mut Cx, error: &Error) -> Failure {
    let description = match error {
        Error::Exception(error) => cx.vm.describe_exception(*error),
        Error::Terminated => "The module was stopped".to_owned(),
    };
    let first = description.lines().next().unwrap_or_default();
    let (kind, message) = first.split_once(": ").unwrap_or(("", first));
    let name = match kind {
        "SyntaxError" => "SyntaxError",
        "TypeError" if !crate::html::script::is_about_loading(message) => "TypeError",
        _ => "AbortError",
    };
    Failure { name, message: message.to_owned() }
}

/// Makes the processor of a node.
pub fn construct(cx: &mut Cx, id: u64, name: &str, options: &Stored, end: End) {
    let world = cx.world.clone();
    let Some(scope) = world.worklet() else { return };
    let made = scope.make(cx, name, options, end);
    scope.pending.take();
    match made {
        Ok(object) => {
            let names = lock(&scope.commons.names);
            let names = names.get(name).map(|all| all.iter().map(|one| one.name.clone()).collect());
            let processor = Processor::new(object, names.unwrap_or_default());
            scope.processors.borrow_mut().insert(id, Rc::new(processor));
        }
        Err(Error::Exception(error)) => scope.fail(cx, id, error),
        Err(Error::Terminated) => {}
    }
}

/// Lets go of a processor whose node is gone.
pub fn remove(cx: &Cx, id: u64) {
    if let Some(scope) = cx.world.worklet() {
        scope.processors.borrow_mut().remove(&id);
    }
}

/// Has a processor make a quantum. Without a reply it is over.
pub fn perform(cx: &mut Cx, id: u64, mut passage: Passage, reply: Reply) {
    let world = cx.world.clone();
    let Some(scope) = world.worklet() else { return };
    let Some(processor) = scope.processors.borrow().get(&id).cloned() else { return };
    if processor.is_new.replace(false) {
        // The page may have asked for this while the constructor still ran, and
        // that queued the messages it found only then. They were sent before.
        return world.queue_for(None, Vec::new(), move |cx, _| perform(cx, id, passage, reply));
    }
    scope.frame.set(Some(passage.frame));
    // Promises go on before the next quantum.
    let result = cx.as_script(|cx| processor.run(cx, &mut passage));
    scope.frame.set(None);
    match result {
        Ok(()) => reply.send(passage),
        Err(Error::Exception(error)) => scope.fail(cx, id, error),
        Err(Error::Terminated) => {}
    }
}

/// Arrays of the samples of each channel, for the inputs or outputs of a
/// processor. Scripts get the same ones again as long as they fit.
#[derive(Clone, Default)]
struct Ports {
    all: Value,
    /// The array of each port, and what is in there.
    each: Vec<(Value, Vec<Value>)>,
}

impl Ports {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.all);
        for (array, channels) in &self.each {
            tracer.value(*array);
            channels.iter().for_each(|channel| tracer.value(*channel));
        }
    }

    /// These with other samples, or new ones if they do not fit.
    fn filled(&self, cx: &mut Cx, lanes: &[Lane], frames: usize) -> JsResult<Self> {
        let mut ports = self.clone();
        let mut is_new = ports.all.is_undefined();
        ports.each.resize_with(lanes.len(), Default::default);
        for (lane, (array, channels)) in lanes.iter().zip(&mut ports.each) {
            let fits = channels.len() == lane.channels
                && !array.is_undefined()
                && channels.iter().all(|channel| is_whole(cx, *channel, frames));
            if !fits {
                *channels = (0..lane.channels).map(|_| new_floats(cx, frames)).collect();
                let list = cx.vm.new_array(channels.clone());
                cx.hold(&[list.into()]);
                cx.freeze(list)?;
                *array = list.into();
                is_new = true;
            }
            for (channel, samples) in channels.iter().zip(lane.samples.chunks_exact(frames)) {
                write(cx, *channel, samples);
            }
        }
        if is_new {
            let list = cx.vm.new_array(ports.each.iter().map(|(array, _)| *array).collect());
            cx.hold(&[list.into()]);
            cx.freeze(list)?;
            ports.all = list.into();
        }
        Ok(ports)
    }
}

/// The object with an array for each parameter.
#[derive(Clone, Default)]
struct Params {
    all: Value,
    each: Vec<Value>,
}

impl Params {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.all);
        self.each.iter().for_each(|array| tracer.value(*array));
    }

    fn filled(&self, cx: &mut Cx, names: &[String], values: &[Vec<f32>]) -> JsResult<Self> {
        let mut params = self.clone();
        let mut is_new = params.all.is_undefined();
        params.each.resize(values.len(), Value::Undefined);
        for (array, values) in params.each.iter_mut().zip(values) {
            if !is_whole(cx, *array, values.len()) {
                *array = new_floats(cx, values.len());
                is_new = true;
            }
            write(cx, *array, values);
        }
        if is_new {
            let object = cx.vm.new_object();
            for (name, array) in names.iter().zip(&params.each) {
                cx.put(object, name, *array);
            }
            cx.hold(&[object.into()]);
            cx.freeze(object)?;
            params.all = object.into();
        }
        Ok(params)
    }
}

/// A `Float32Array` of zeros.
fn new_floats(cx: &mut Cx, count: usize) -> Value {
    let bytes = cx.vm.new_array_buffer(vec![0; count * size_of::<f32>()]);
    let array = cx.vm.new_view("Float32Array", bytes, 0, count).into();
    cx.hold(&[array]);
    array
}

/// Whether an array still has all of its memory, which scripts can send away.
fn is_whole(cx: &Cx, array: Value, count: usize) -> bool {
    let range = cx.vm.buffer_source_range(array);
    range.is_some_and(|(.., length)| length == count * size_of::<f32>())
}

fn write(cx: &Cx, array: Value, samples: &[f32]) {
    if let Some((memory, start, length)) = cx.vm.buffer_source_range(array) {
        let mut bytes = memory.borrow_mut();
        let places = bytes[start..start + length].as_chunks_mut::<4>().0;
        places.iter_mut().zip(samples).for_each(|(place, sample)| *place = sample.to_le_bytes());
    }
}

/// Reads as many samples as there are.
fn read(cx: &Cx, array: Value, samples: &mut [f32]) {
    if let Some((memory, start, length)) = cx.vm.buffer_source_range(array) {
        let bytes = memory.borrow();
        let places = bytes[start..start + length].as_chunks::<4>().0;
        samples.iter_mut().zip(places).for_each(|(sample, place)| *sample = f32::from_le_bytes(*place));
    }
}

struct Processor {
    object: Value,
    /// Those of its parameters.
    names: Vec<String>,
    /// Whether nobody asked it for a quantum yet.
    is_new: Cell<bool>,
    inputs: RefCell<Ports>,
    outputs: RefCell<Ports>,
    params: RefCell<Params>,
}

impl Processor {
    fn new(object: Value, names: Vec<String>) -> Self {
        Self {
            object,
            names,
            is_new: Cell::new(true),
            inputs: RefCell::default(),
            outputs: RefCell::default(),
            params: RefCell::default(),
        }
    }

    /// <https://webaudio.github.io/web-audio-api/#rendering-a-graph>
    fn run(&self, cx: &mut Cx, passage: &mut Passage) -> JsResult<()> {
        let object = cx.vm.to_object(self.object)?;
        let key = cx.vm.key("process");
        let process = cx.vm.get(object, key)?;
        if !cx.vm.is_function(process) {
            return cx.type_error("The processor has no function 'process'");
        }
        cx.hold(&[self.object, process]);
        // These are not lent out while the runtime may look through them.
        let (inputs, outputs) = (self.inputs.borrow().clone(), self.outputs.borrow().clone());
        let params = self.params.borrow().clone();
        let inputs = inputs.filled(cx, &passage.inputs, passage.frames)?;
        self.inputs.replace(inputs.clone());
        let outputs = outputs.filled(cx, &passage.outputs, passage.frames)?;
        self.outputs.replace(outputs.clone());
        let params = params.filled(cx, &self.names, &passage.params)?;
        self.params.replace(params.clone());
        let result = cx.vm.call(process, self.object, &[inputs.all, outputs.all, params.all])?;
        passage.is_source = cx.vm.to_boolean(result);
        for (lane, (_, channels)) in passage.outputs.iter_mut().zip(&outputs.each) {
            for (samples, channel) in lane.samples.chunks_exact_mut(passage.frames).zip(channels) {
                read(cx, *channel, samples);
            }
        }
        Ok(())
    }
}

/// The port of an `AudioWorkletProcessor`.
struct OwnPort(Value);

impl State for OwnPort {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

/// <https://webaudio.github.io/web-audio-api/#dom-audioworkletprocessor-audioworkletprocessor>
fn processor(cx: &mut Cx) -> JsResult {
    let end = cx.world.worklet().and_then(|scope| scope.pending.take());
    let Some(end) = end else {
        return cx.type_error("Only a new AudioWorkletNode can make a processor, and only one");
    };
    let port = messaging::open(cx, end)?;
    cx.hold(&[port]);
    cx.construct(OwnPort(port))
}

fn descriptor(cx: &mut Cx, value: Value) -> JsResult<Descriptor> {
    let options = cx.to_dict(value)?;
    let rate = word_option(cx, options, "automationRate", &Rate::ALL, Rate::name)?;
    let default = float_option(cx, options, "defaultValue", 0.0)?;
    let most = float_option(cx, options, "maxValue", f32::MAX)?;
    let least = float_option(cx, options, "minValue", f32::MIN)?;
    let Some(name) = cx.member_string(options, "name")? else {
        return cx.type_error("The name of the parameter is missing");
    };
    let traits = Traits { rate: rate.unwrap_or(Rate::Audio), ..Traits::new(default, least, most) };
    Ok(Descriptor { name, traits })
}

/// <https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-registerprocessor>
fn register(cx: &mut Cx) -> JsResult {
    let world = cx.world.clone();
    let Some(scope) = world.worklet() else { return Ok(Value::Undefined) };
    let (name, maker) = (cx.string(0)?, cx.arg(1));
    let Some(class) = maker.as_object().filter(|_| cx.vm.is_constructor(maker)) else {
        return cx.type_error("The processor is not a constructor");
    };
    if name.is_empty() {
        return cx.throw("NotSupportedError", "The name of the processor is empty");
    }
    if scope.makers.borrow().contains_key(&name) {
        return cx.throw("NotSupportedError", &format!("There is a processor '{name}' already"));
    }
    let key = cx.vm.key("prototype");
    if !cx.vm.get(class, key)?.is_object() {
        return cx.type_error("The prototype of the processor is not an object");
    }
    let key = cx.vm.key("parameterDescriptors");
    let list = cx.vm.get(class, key)?;
    let mut descriptors = Vec::new();
    if !list.is_undefined() {
        let world = cx.world.clone();
        descriptors = cx.vm.convert_sequence(list, |vm, item| descriptor(&mut Cx::new(vm, &world), item))?;
    }
    let mut known = HashSet::new();
    for Descriptor { name, traits } in &descriptors {
        if !known.insert(name) {
            return cx.throw("NotSupportedError", &format!("There are two parameters '{name}'"));
        }
        if !(traits.least..=traits.most).contains(&traits.default) {
            let message = format!("The default value of '{name}' is not between the least and the most");
            return cx.throw("InvalidStateError", &message);
        }
    }
    scope.makers.borrow_mut().insert(name.clone(), maker);
    lock(&scope.commons.names).insert(name, descriptors);
    Ok(Value::Undefined)
}

/// Reads something of the worklet that this is the global object of.
fn own(cx: &mut Cx, read: impl FnOnce(&Scope) -> Value) -> JsResult {
    match cx.world.clone().worklet() {
        Some(scope) => Ok(read(scope)),
        None => cx.type_error("Illegal invocation"),
    }
}

/// <https://html.spec.whatwg.org/multipage/worklets.html#workletglobalscope>
pub const SCOPE: Interface = interface("WorkletGlobalScope").within(WORKLET);

pub const GLOBAL: Interface = interface(WORKLET).in_itself().extends("WorkletGlobalScope").members(&[
    Method("registerProcessor", 2, register),
    Get("currentFrame", |cx| own(cx, |scope| (scope.frame() as f64).into())),
    Get("currentTime", |cx| own(cx, |scope| (scope.frame() as f64 / f64::from(scope.commons.rate)).into())),
    Get("sampleRate", |cx| own(cx, |scope| f64::from(scope.commons.rate).into())),
    Get("renderQuantumSize", |cx| own(cx, |scope| (scope.commons.quantum as f64).into())),
    Get("port", |cx| own(cx, |scope| scope.port)),
]);

pub const PROCESSOR: Interface = interface("AudioWorkletProcessor")
    .within(WORKLET)
    .constructor(0, processor)
    .members(&[Get("port", |cx| Ok(cx.state::<OwnPort>()?.0))]);
