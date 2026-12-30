//! The node of a processor: <https://webaudio.github.io/web-audio-api/#AudioWorkletNode>

use super::{Actor, Descriptor, scope};
use crate::html::messaging::{self, pipe};
use crate::html::structured_clone;
use crate::post::Post;
use crate::webaudio::nodes::{self, Layout, Node, Origin};
use crate::webaudio::param::Parameter;
use crate::webaudio::{check, count_option, to_float};
use crate::webidl::Member::{Get, Handler, Method, OrderedMap};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_webaudio::{Passage, Performer, Processor, Reply, Worklet};
use std::sync::Arc;

/// Asks the thread of a worklet for each quantum of a node.
struct Caller {
    id: u64,
    post: Arc<Post>,
}

impl Performer for Caller {
    fn perform(&mut self, passage: Passage, reply: Reply) {
        let id = self.id;
        // As a task, so that it comes after the messages that were sent before.
        self.post.send(move |world, _| {
            world.queue_for(None, Vec::new(), move |cx, _| scope::perform(cx, id, passage, reply));
        });
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        let id = self.id;
        self.post.send(move |world, _| world.queue_for(None, Vec::new(), move |cx, _| scope::remove(cx, id)));
    }
}

/// <https://webaudio.github.io/web-audio-api/#AudioWorkletNodeOptions>
struct Options {
    layout: Layout,
    inputs: usize,
    outputs: usize,
    channels: Option<Vec<usize>>,
    data: Option<Vec<(String, f32)>>,
    own: Option<Value>,
}

impl Options {
    fn read(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<Self> {
        let layout = Layout::read(cx, Origin::New(options))?;
        let inputs = count_option(cx, options, "numberOfInputs", 1)?;
        let outputs = count_option(cx, options, "numberOfOutputs", 1)?;
        let channels = match cx.member(options, "outputChannelCount")? {
            Some(list) => Some(cx.vm.convert_sequence(list, |vm, item| Ok(vm.to_uint32(item)? as usize))?),
            None => None,
        };
        let data = match cx.member(options, "parameterData")? {
            Some(data) => Some(numbers(cx, data)?),
            None => None,
        };
        let own = cx.member(options, "processorOptions")?;
        if own.is_some_and(|own| !own.is_object()) {
            return cx.type_error("The option processorOptions is not an object");
        }
        cx.hold(own.as_slice());
        Ok(Self { layout, inputs, outputs, channels, data, own })
    }

    /// The object that the processor gets a copy of.
    fn object(&self, cx: &mut Cx) -> Value {
        let object = cx.vm.new_object();
        self.layout.describe(cx, object);
        cx.put(object, "numberOfInputs", (self.inputs as f64).into());
        cx.put(object, "numberOfOutputs", (self.outputs as f64).into());
        if let Some(channels) = &self.channels {
            let list = cx.vm.new_array(channels.iter().map(|count| (*count as f64).into()).collect());
            cx.put(object, "outputChannelCount", list.into());
        }
        if let Some(data) = &self.data {
            let values = cx.vm.new_object();
            data.iter().for_each(|(name, value)| cx.put(values, name, f64::from(*value).into()));
            cx.put(object, "parameterData", values.into());
        }
        if let Some(own) = self.own {
            cx.put(object, "processorOptions", own);
        }
        object.into()
    }
}

/// A `record<DOMString, double>` of values for parameters.
fn numbers(cx: &mut Cx, value: Value) -> JsResult<Vec<(String, f32)>> {
    let Value::Object(object) = value else { return cx.type_error("The values are not in an object") };
    let mut numbers = Vec::new();
    for key in cx.vm.own_keys(object)? {
        if !cx.vm.has_enumerable(object, key)? {
            continue;
        }
        if cx.vm.is_symbol(key) {
            return cx.type_error("The name of a parameter is not a string");
        }
        let value = cx.vm.get(object, key)?;
        numbers.push((String::from(&cx.vm.key_name(key)), to_float(cx, value)?));
    }
    Ok(numbers)
}

/// <https://webaudio.github.io/web-audio-api/#dom-audioworkletnode-audioworkletnode>
fn construct(cx: &mut Cx) -> JsResult {
    let context = nodes::context(cx)?;
    let name = cx.string(1)?;
    let options = cx.dict(2)?;
    let origin = Origin::New(options);
    let options = Options::read(cx, options)?;
    let thread = context.worklet.thread.borrow().clone();
    let (Some(thread), Some(descriptors)) = (thread, context.worklet.descriptors(&name)) else {
        return cx.throw("InvalidStateError", &format!("There is no processor '{name}'"));
    };
    let id = cx.world.next_id();
    let caller = Caller { id, post: thread.post.clone() };
    let traits = descriptors.iter().map(|descriptor| descriptor.traits).collect();
    let worklet = Worklet::new(caller, options.inputs, options.outputs, options.channels.clone(), traits);
    let worklet = check(cx, worklet)?;
    let is_playing = worklet.playing();
    let copy = options.object(cx);
    cx.hold(&[copy]);
    let copy = structured_clone::store(cx, copy, &[])?;
    let [own, end] = pipe(&cx.world.commons);
    let data = options.data.unwrap_or_default();
    let value = |descriptor: &Descriptor| {
        let given = data.iter().find(|(name, _)| *name == descriptor.name);
        given.map_or(descriptor.traits.default, |(_, value)| *value)
    };
    let values: Vec<f32> = descriptors.iter().map(value).collect();
    // The graph may ask it for sound as soon as it has the node.
    thread.post.send(move |world, _| {
        world.queue_for(None, Vec::new(), move |cx, _| scope::construct(cx, id, &name, &copy, end));
    });
    let processor = Processor::Worklet(Box::new(worklet));
    let object =
        nodes::finish(cx, &context, origin, "AudioWorkletNode", processor, &values, options.layout)?;
    cx.hold(&[object]);
    let port = messaging::open(cx, own)?;
    cx.set_cached_in(object, "port", port);
    if let Some(node) = cx.state_of::<Node>(object) {
        let mut params = Vec::with_capacity(descriptors.len());
        for (index, Descriptor { name, .. }) in descriptors.into_iter().enumerate() {
            let parameter = Parameter { context: context.clone(), node: node.handle.clone(), index };
            let param = cx.create("AudioParam", parameter)?;
            cx.hold(&[param]);
            params.push((name, param));
        }
        let map = cx.create("AudioParamMap", ParamMap(params))?;
        cx.set_cached_in(object, "parameters", map);
    }
    context.worklet.actors.borrow_mut().insert(id, Actor { object, is_playing });
    context.wake();
    Ok(object)
}

pub const WORKLET_NODE: Interface = interface("AudioWorkletNode")
    .secure()
    .extends("AudioNode")
    .constructor(2, construct)
    .members(&[
        Get("parameters", |cx| cx.cached("parameters", |_| Ok(Value::Null))),
        Get("port", |cx| cx.cached("port", |_| Ok(Value::Null))),
        Handler("onprocessorerror"),
    ]);

struct ParamMap(Vec<(String, Value)>);

impl State for ParamMap {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|(_, param)| tracer.value(*param));
    }
}

fn find(cx: &mut Cx) -> JsResult<Option<Value>> {
    let (map, name) = (cx.state::<ParamMap>()?, cx.string(0)?);
    Ok(map.0.iter().find(|(known, _)| *known == name).map(|(_, param)| *param))
}

pub const PARAM_MAP: Interface = interface("AudioParamMap").members(&[
    Get("size", |cx| Ok((cx.state::<ParamMap>()?.0.len() as f64).into())),
    OrderedMap(|cx, index| {
        let map = cx.state::<ParamMap>()?;
        let Some((name, param)) = map.0.get(*index) else { return Ok(None) };
        *index += 1;
        Ok(Some((cx.vm.new_string(name), *param)))
    }),
    Method("get", 1, |cx| Ok(find(cx)?.unwrap_or_default())),
    Method("has", 1, |cx| Ok(find(cx)?.is_some().into())),
]);
