//! What all nodes have: <https://webaudio.github.io/web-audio-api/#AudioNode>

pub mod kinds;

use super::param::Parameter;
use super::{Context, check, count_option, count_or, word, word_option};
use crate::webidl::Member::{Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_webaudio::{CountMode, Graph, Handle, Interpretation, NodeId, Processor, Target};
use std::cell::Cell;
use std::rc::Rc;

/// A node, or the listener of a context.
pub struct Node {
    pub context: Rc<Context>,
    pub handle: Rc<Handle>,
    /// Whether a buffer or curve was set, which works only once.
    is_set: Cell<bool>,
    has_started: Cell<bool>,
    /// Whether a convolver evens out how loud it is.
    is_normalizing: Cell<bool>,
}

impl State for Node {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.context.object.get());
    }
}

impl Node {
    fn new(context: &Rc<Context>, handle: Rc<Handle>) -> Self {
        Self {
            context: context.clone(),
            handle,
            is_set: Cell::new(false),
            has_started: Cell::new(false),
            is_normalizing: Cell::new(true),
        }
    }

    pub fn id(&self) -> NodeId {
        self.handle.id()
    }
}

/// The object for a node that every context has.
pub fn wrap(cx: &mut Cx, context: &Rc<Context>, interface: &str, handle: Rc<Handle>) -> JsResult {
    cx.create(interface, Node::new(context, handle))
}

/// How a script asks for a node.
#[derive(Clone, Copy)]
pub enum Origin {
    /// With `new`, and options.
    New(Option<ObjectId>),
    /// With a method of the context.
    Method,
}

impl Origin {
    pub fn options(self) -> Option<ObjectId> {
        match self {
            Self::New(options) => options,
            Self::Method => None,
        }
    }
}

pub type Make = fn(&mut Cx, &Rc<Context>, Origin) -> JsResult;

/// `new GainNode(context, options)`, for every node.
pub fn construct(cx: &mut Cx, make: Make) -> JsResult {
    let context = context(cx)?;
    let options = cx.dict(1)?;
    make(cx, &context, Origin::New(options))
}

/// The context that the first argument is.
pub fn context(cx: &mut Cx) -> JsResult<Rc<Context>> {
    match cx.state_of::<Context>(cx.arg(0)) {
        Some(context) => Ok(context),
        None => cx.type_error("The argument is not a BaseAudioContext"),
    }
}

/// `context.createGain()`, for every node.
pub fn create(cx: &mut Cx, make: Make) -> JsResult {
    let context = cx.state::<Context>()?;
    make(cx, &context, Origin::Method)
}

/// <https://webaudio.github.io/web-audio-api/#AudioNodeOptions>
#[derive(Default)]
pub struct Layout {
    count: Option<usize>,
    mode: Option<CountMode>,
    interpretation: Option<Interpretation>,
}

impl Layout {
    pub fn read(cx: &mut Cx, origin: Origin) -> JsResult<Self> {
        let options = origin.options();
        let count = match cx.member(options, "channelCount")? {
            Some(_) => Some(count_option(cx, options, "channelCount", 0)?),
            None => None,
        };
        let mode = word_option(cx, options, "channelCountMode", &CountMode::ALL, CountMode::name)?;
        let all = &Interpretation::ALL;
        let interpretation =
            word_option(cx, options, "channelInterpretation", all, Interpretation::name)?;
        Ok(Self { count, mode, interpretation })
    }

    /// Puts what a script gave back into an object.
    pub fn describe(&self, cx: &mut Cx, object: ObjectId) {
        if let Some(count) = self.count {
            cx.put(object, "channelCount", (count as f64).into());
        }
        if let Some(mode) = self.mode {
            let name = cx.vm.new_string(mode.name());
            cx.put(object, "channelCountMode", name);
        }
        if let Some(interpretation) = self.interpretation {
            let name = cx.vm.new_string(interpretation.name());
            cx.put(object, "channelInterpretation", name);
        }
    }

    fn apply(self, graph: &mut Graph, node: NodeId) -> spook_webaudio::Result<()> {
        if let Some(count) = self.count {
            graph.set_channel_count(node, count)?;
        }
        if let Some(mode) = self.mode {
            graph.set_count_mode(node, mode)?;
        }
        match self.interpretation {
            Some(interpretation) => graph.set_interpretation(node, interpretation),
            None => Ok(()),
        }
    }
}

/// Adds a node to the graph and makes its object.
pub fn finish(
    cx: &mut Cx,
    context: &Rc<Context>,
    origin: Origin,
    interface: &str,
    processor: Processor,
    values: &[f32],
    layout: Layout,
) -> JsResult {
    let result = {
        let mut graph = context.graph();
        match graph.add(processor, values) {
            Ok(handle) => layout.apply(&mut graph, handle.id()).map(|()| handle),
            Err(fault) => Err(fault),
        }
    };
    let node = Node::new(context, Rc::new(check(cx, result)?));
    match origin {
        Origin::New(_) => cx.construct(node),
        Origin::Method => cx.create(interface, node),
    }
}

/// The object for a parameter of this node.
pub fn param(cx: &mut Cx, name: &'static str, index: usize) -> JsResult {
    let node = cx.state::<Node>()?;
    cx.cached(name, |cx| {
        let (context, node) = (node.context.clone(), node.handle.clone());
        cx.create("AudioParam", Parameter { context, node, index })
    })
}

/// Something that a node can be connected to.
enum Other {
    Node(Rc<Node>),
    Param(Rc<Parameter>),
}

fn other(cx: &mut Cx, node: &Node) -> JsResult<Other> {
    let value = cx.arg(0);
    let (other, context) = if let Some(param) = cx.state_of::<Parameter>(value) {
        let context = param.context.clone();
        (Other::Param(param), context)
    } else if cx.is(value, "AudioNode")
        && let Some(node) = cx.state_of::<Node>(value)
    {
        let context = node.context.clone();
        (Other::Node(node), context)
    } else {
        return cx.type_error("The argument is not an AudioNode or AudioParam");
    };
    if !Rc::ptr_eq(&context, &node.context) {
        return cx.throw("InvalidAccessError", "The other end belongs to another context");
    }
    Ok(other)
}

/// Keeps the objects of script processors for as long as they are connected, as
/// they get events.
fn keep_scripts(cx: &Cx, context: &Context) {
    let graph = context.graph();
    for object in [cx.this, cx.arg(0)] {
        if let Some(node) = cx.state_of::<Node>(object)
            && matches!(graph.processor(node.id()), Processor::Script(_))
        {
            if graph.is_connected(node.id()) {
                context.scripts.borrow_mut().insert(node.id(), object);
            } else {
                context.scripts.borrow_mut().remove(&node.id());
            }
        }
    }
}

fn connect(cx: &mut Cx) -> JsResult {
    let node = cx.state::<Node>()?;
    let other = other(cx, &node)?;
    let output = count_or(cx, 1, 0)?;
    let (result, value) = match other {
        Other::Param(param) => {
            let mut graph = node.context.graph();
            (graph.connect_param(node.id(), output, param.node.id(), param.index), Value::Undefined)
        }
        Other::Node(other) => {
            let input = count_or(cx, 2, 0)?;
            let mut graph = node.context.graph();
            (graph.connect(node.id(), output, other.id(), input), cx.arg(0))
        }
    };
    check(cx, result)?;
    keep_scripts(cx, &node.context);
    node.context.wake();
    Ok(value)
}

fn disconnect(cx: &mut Cx) -> JsResult {
    let node = cx.state::<Node>()?;
    let count = |cx: &mut Cx, index: usize| -> JsResult<Option<usize>> {
        if cx.has(index) { Ok(Some(cx.ulong(index)? as usize)) } else { Ok(None) }
    };
    let (output, target) = if cx.arg(0).is_object() {
        let other = other(cx, &node)?;
        let output = count(cx, 1)?;
        match other {
            Other::Param(param) => (output, Target::Param(param.node.id(), param.index)),
            Other::Node(other) => (output, Target::Node(other.id(), count(cx, 2)?)),
        }
    } else {
        (count(cx, 0)?, Target::Everything)
    };
    let result = node.context.graph().disconnect(node.id(), output, target);
    check(cx, result)?;
    keep_scripts(cx, &node.context);
    Ok(Value::Undefined)
}

pub const AUDIO_NODE: Interface = interface("AudioNode").extends("EventTarget").members(&[
    Method("connect", 1, connect),
    Method("disconnect", 0, disconnect),
    Get("context", |cx| Ok(cx.state::<Node>()?.context.object.get())),
    Get("numberOfInputs", |cx| {
        let node = cx.state::<Node>()?;
        let ports = node.context.graph().processor(node.id()).ports();
        Ok((ports.0 as f64).into())
    }),
    Get("numberOfOutputs", |cx| {
        let node = cx.state::<Node>()?;
        let ports = node.context.graph().processor(node.id()).ports();
        Ok((ports.1 as f64).into())
    }),
    Attr(
        "channelCount",
        |cx| {
            let node = cx.state::<Node>()?;
            let count = node.context.graph().channel_count(node.id());
            Ok((count as f64).into())
        },
        |cx| {
            let (node, count) = (cx.state::<Node>()?, cx.ulong(0)? as usize);
            let result = node.context.graph().set_channel_count(node.id(), count);
            check(cx, result).map(|()| Value::Undefined)
        },
    ),
    Attr(
        "channelCountMode",
        |cx| {
            let node = cx.state::<Node>()?;
            let mode = node.context.graph().count_mode(node.id());
            cx.new_string(mode.name())
        },
        |cx| {
            let node = cx.state::<Node>()?;
            let Some(mode) = word(cx, &CountMode::ALL, CountMode::name)? else { return Ok(Value::Undefined) };
            let result = node.context.graph().set_count_mode(node.id(), mode);
            check(cx, result).map(|()| Value::Undefined)
        },
    ),
    Attr(
        "channelInterpretation",
        |cx| {
            let node = cx.state::<Node>()?;
            let interpretation = node.context.graph().interpretation(node.id());
            cx.new_string(interpretation.name())
        },
        |cx| {
            let node = cx.state::<Node>()?;
            let Some(interpretation) = word(cx, &Interpretation::ALL, Interpretation::name)? else {
                return Ok(Value::Undefined);
            };
            let result = node.context.graph().set_interpretation(node.id(), interpretation);
            check(cx, result).map(|()| Value::Undefined)
        },
    ),
]);

pub const DESTINATION: Interface =
    interface("AudioDestinationNode").extends("AudioNode").members(&[Get("maxChannelCount", |cx| {
        let node = cx.state::<Node>()?;
        let most = match node.context.graph().processor(node.id()) {
            // An offline context has those that it was made with.
            Processor::Destination(most) => *most,
            _ => 0,
        };
        Ok((most as f64).into())
    })]);

/// Keeps the object of a source until it has told that it ended.
fn started(cx: &Cx, node: &Node) {
    node.has_started.set(true);
    node.context.sources.borrow_mut().insert(node.id(), cx.this);
    node.context.wake();
}

pub const SCHEDULED_SOURCE: Interface =
    interface("AudioScheduledSourceNode").extends("AudioNode").members(&[
        Method("start", 0, |cx| {
            let node = cx.state::<Node>()?;
            let when = if cx.has(0) { cx.double(0)? } else { 0.0 };
            let result = node.context.graph().start(node.id(), when);
            check(cx, result)?;
            started(cx, &node);
            Ok(Value::Undefined)
        }),
        Method("stop", 0, |cx| {
            let node = cx.state::<Node>()?;
            let when = if cx.has(0) { cx.double(0)? } else { 0.0 };
            let result = node.context.graph().stop(node.id(), when);
            check(cx, result)?;
            node.context.wake();
            Ok(Value::Undefined)
        }),
        Handler("onended"),
    ]);
