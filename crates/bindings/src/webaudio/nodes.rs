//! `AudioNode` and the nodes that work without a sound card:
//! <https://webaudio.github.io/web-audio-api/#AudioNode>

use super::{Context, context_arg, double_arg, finish, float_of, param_object};
use crate::webidl::Member::{Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use spook_webaudio::{ChannelCountMode, ChannelInterpretation, MAX_CHANNELS, NodeId, ParamIndex};
use std::cell::Cell;
use std::rc::Rc;

pub struct ScriptNode {
    pub context: Rc<Context>,
    pub id: NodeId,
    pub object: Rc<Cell<Value>>,
}

impl State for ScriptNode {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.object.get());
    }
}

/// A node object for a node that is already in the graph.
pub fn make(cx: &mut Cx, interface: &str, context: Rc<Context>, id: NodeId) -> JsResult<Value> {
    let slot = Rc::new(Cell::new(Value::Undefined));
    let state = ScriptNode { context: context.clone(), id, object: slot.clone() };
    let value = cx.create(interface, state)?;
    slot.set(value);
    context.register(id, value);
    Ok(value)
}

fn this_node(cx: &mut Cx) -> JsResult<Rc<ScriptNode>> {
    cx.state::<ScriptNode>()
}

fn context_of_node(cx: &mut Cx) -> JsResult<Rc<Context>> {
    Ok(this_node(cx)?.context.clone())
}

fn mode_from(cx: &mut Cx, value: Value) -> JsResult<ChannelCountMode> {
    let name = cx.text(value)?;
    match ChannelCountMode::from_name(&name) {
        Some(mode) => Ok(mode),
        None => cx.type_error("The channel count mode is not max, clamped-max or explicit"),
    }
}

fn interpretation_from(cx: &mut Cx, value: Value) -> JsResult<ChannelInterpretation> {
    let name = cx.text(value)?;
    match ChannelInterpretation::from_name(&name) {
        Some(interpretation) => Ok(interpretation),
        None => cx.type_error("The channel interpretation is not speakers or discrete"),
    }
}

/// The `AudioNodeOptions` that all node constructors take, read and checked
/// before anything is made.
#[derive(Default)]
struct NodeOptions {
    channel_count: Option<u32>,
    mode: Option<ChannelCountMode>,
    interpretation: Option<ChannelInterpretation>,
}

fn node_options(cx: &mut Cx, options: Option<spook_js::ObjectId>) -> JsResult<NodeOptions> {
    let mut parsed = NodeOptions::default();
    if let Some(value) = cx.member(options, "channelCount")? {
        let count = cx.vm.to_uint32(value)?;
        if count == 0 || count as usize > MAX_CHANNELS {
            return cx.throw("NotSupportedError", "The channel count is not supported");
        }
        parsed.channel_count = Some(count);
    }
    if let Some(value) = cx.member(options, "channelCountMode")? {
        parsed.mode = Some(mode_from(cx, value)?);
    }
    if let Some(value) = cx.member(options, "channelInterpretation")? {
        parsed.interpretation = Some(interpretation_from(cx, value)?);
    }
    Ok(parsed)
}

fn apply_options(cx: &mut Cx, context: &Rc<Context>, id: NodeId, options: &NodeOptions) -> JsResult<()> {
    let mut graph = context.graph.borrow_mut();
    if let Some(count) = options.channel_count {
        finish(cx, graph.set_channel_count(id, count))?;
    }
    if let Some(mode) = options.mode {
        finish(cx, graph.set_channel_count_mode(id, mode))?;
    }
    if let Some(interpretation) = options.interpretation {
        finish(cx, graph.set_channel_interpretation(id, interpretation))?;
    }
    Ok(())
}

fn connect(cx: &mut Cx) -> JsResult<Value> {
    let node = this_node(cx)?;
    let destination = cx.arg(0);
    let output = if cx.has(1) { cx.ulong(1)? as usize } else { 0 };
    if let Some(param) = cx.state_of::<super::param::ScriptParam>(destination) {
        if !Rc::ptr_eq(&node.context, &param.context) {
            return cx.throw("InvalidAccessError", "The parameter belongs to another context");
        }
        let result = node.context.graph.borrow_mut().connect_param(node.id, output, param.node, param.index);
        finish(cx, result)?;
        return Ok(Value::Undefined);
    }
    let target = match cx.state_of::<ScriptNode>(destination) {
        Some(target) => target,
        None => return cx.type_error("The argument is not an AudioNode or AudioParam"),
    };
    let input = if cx.has(2) { cx.ulong(2)? as usize } else { 0 };
    if !Rc::ptr_eq(&node.context, &target.context) {
        return cx.throw("InvalidAccessError", "The node belongs to another context");
    }
    let result = node.context.graph.borrow_mut().connect(node.id, output, target.id, input);
    finish(cx, result)?;
    Ok(destination)
}

fn disconnect(cx: &mut Cx) -> JsResult<Value> {
    let node = this_node(cx)?;
    if cx.arg_count() == 0 {
        let result = node.context.graph.borrow_mut().disconnect_all(node.id);
        finish(cx, result)?;
        return Ok(Value::Undefined);
    }
    let first = cx.arg(0);
    if let Some(param) = cx.state_of::<super::param::ScriptParam>(first) {
        if !Rc::ptr_eq(&node.context, &param.context) {
            return cx.throw("InvalidAccessError", "The parameter belongs to another context");
        }
        let output = if cx.arg_count() >= 2 { Some(cx.ulong(1)? as usize) } else { None };
        let result =
            node.context.graph.borrow_mut().disconnect_from_param(node.id, param.node, param.index, output);
        finish(cx, result)?;
        return Ok(Value::Undefined);
    }
    if let Some(target) = cx.state_of::<ScriptNode>(first) {
        if !Rc::ptr_eq(&node.context, &target.context) {
            return cx.throw("InvalidAccessError", "The node belongs to another context");
        }
        let output = if cx.arg_count() >= 2 { Some(cx.ulong(1)? as usize) } else { None };
        let input = if cx.arg_count() >= 3 { Some(cx.ulong(2)? as usize) } else { None };
        let result = node.context.graph.borrow_mut().disconnect_from_node(node.id, target.id, output, input);
        finish(cx, result)?;
        return Ok(Value::Undefined);
    }
    if first.is_object() {
        return cx.type_error("The argument is not an AudioNode or AudioParam");
    }
    let output = cx.ulong(0)? as usize;
    let result = node.context.graph.borrow_mut().disconnect_output(node.id, output);
    finish(cx, result)?;
    Ok(Value::Undefined)
}

pub const AUDIO_NODE: Interface = interface("AudioNode").extends("EventTarget").members(&[
    Method("connect", 1, connect),
    Method("disconnect", 0, disconnect),
    Attr(
        "channelCount",
        |cx| Ok(f64::from(context_of_node(cx)?.graph.borrow().channel_count(this_node(cx)?.id)).into()),
        |cx| {
            let count = cx.ulong(0)?;
            let node = this_node(cx)?;
            let result = node.context.graph.borrow_mut().set_channel_count(node.id, count);
            finish(cx, result)?;
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "channelCountMode",
        |cx| {
            let node = this_node(cx)?;
            let mode = node.context.graph.borrow().channel_count_mode(node.id);
            cx.new_string(mode.name())
        },
        |cx| {
            let mode = mode_from(cx, cx.arg(0))?;
            let node = this_node(cx)?;
            let result = node.context.graph.borrow_mut().set_channel_count_mode(node.id, mode);
            finish(cx, result)?;
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "channelInterpretation",
        |cx| {
            let node = this_node(cx)?;
            let interpretation = node.context.graph.borrow().channel_interpretation(node.id);
            cx.new_string(interpretation.name())
        },
        |cx| {
            let interpretation = interpretation_from(cx, cx.arg(0))?;
            let node = this_node(cx)?;
            let result = node.context.graph.borrow_mut().set_channel_interpretation(node.id, interpretation);
            finish(cx, result)?;
            Ok(Value::Undefined)
        },
    ),
    Get("context", |cx| {
        let context = context_of_node(cx)?;
        Ok(context.object.get())
    }),
    Get("numberOfInputs", |cx| {
        let node = this_node(cx)?;
        Ok(f64::from(node.context.graph.borrow().number_of_inputs(node.id)).into())
    }),
    Get("numberOfOutputs", |cx| {
        let node = this_node(cx)?;
        Ok(f64::from(node.context.graph.borrow().number_of_outputs(node.id)).into())
    }),
]);

pub const AUDIO_DESTINATION_NODE: Interface =
    interface("AudioDestinationNode").extends("AudioNode").members(&[Get("maxChannelCount", |cx| {
        let node = this_node(cx)?;
        Ok(f64::from(node.context.graph.borrow().max_channel_count(node.id)).into())
    })]);

fn start(cx: &mut Cx) -> JsResult<Value> {
    let when = if cx.has(0) { double_arg(cx, 0)? } else { 0.0 };
    let node = this_node(cx)?;
    let result = node.context.graph.borrow_mut().start_source(node.id, when);
    finish(cx, result)?;
    Ok(Value::Undefined)
}

fn stop(cx: &mut Cx) -> JsResult<Value> {
    let when = if cx.has(0) { double_arg(cx, 0)? } else { 0.0 };
    let node = this_node(cx)?;
    let result = node.context.graph.borrow_mut().stop_source(node.id, when);
    finish(cx, result)?;
    Ok(Value::Undefined)
}

pub const AUDIO_SCHEDULED_SOURCE_NODE: Interface = interface("AudioScheduledSourceNode")
    .extends("AudioNode")
    .members(&[Method("start", 0, start), Method("stop", 0, stop), Handler("onended")]);

fn param_getter(cx: &mut Cx, name: &'static str, index: ParamIndex) -> JsResult<Value> {
    let node = this_node(cx)?;
    let context = node.context.clone();
    let id = node.id;
    cx.cached(name, move |cx| param_object(cx, context, id, index))
}

fn construct_gain(cx: &mut Cx) -> JsResult<Value> {
    let context = context_arg(cx, 0)?;
    let options = cx.dict(1)?;
    let gain = match cx.member(options, "gain")? {
        Some(value) => float_of(cx, value)?,
        None => 1.0,
    };
    let node_options = node_options(cx, options)?;
    let id = context.graph.borrow_mut().create_gain(gain);
    apply_options(cx, &context, id, &node_options)?;
    construct(cx, context, id)
}

fn construct_constant(cx: &mut Cx) -> JsResult<Value> {
    let context = context_arg(cx, 0)?;
    let options = cx.dict(1)?;
    let offset = match cx.member(options, "offset")? {
        Some(value) => float_of(cx, value)?,
        None => 1.0,
    };
    let node_options = node_options(cx, options)?;
    let id = context.graph.borrow_mut().create_constant_source(offset);
    apply_options(cx, &context, id, &node_options)?;
    construct(cx, context, id)
}

/// The object of a constructor: `new` makes it with the new target's prototype.
pub fn construct(cx: &mut Cx, context: Rc<Context>, id: NodeId) -> JsResult<Value> {
    let slot = Rc::new(Cell::new(Value::Undefined));
    let state = ScriptNode { context: context.clone(), id, object: slot.clone() };
    let value = cx.construct(state)?;
    slot.set(value);
    context.register(id, value);
    Ok(value)
}

pub const GAIN_NODE: Interface = interface("GainNode")
    .extends("AudioNode")
    .constructor(1, construct_gain)
    .members(&[Get("gain", |cx| param_getter(cx, "gain", 0))]);

pub const CONSTANT_SOURCE_NODE: Interface = interface("ConstantSourceNode")
    .extends("AudioScheduledSourceNode")
    .constructor(1, construct_constant)
    .members(&[Get("offset", |cx| param_getter(cx, "offset", 0))]);
