//! <https://html.spec.whatwg.org/multipage/custom-elements.html>

use super::form_data::{Entries, Entry, FormData};
use super::forms;
use crate::dom::mutation;
use crate::webidl::Member::{Async, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use registry::Owner;
use spook_dom::{CustomFormState, Element, Namespace, NodeData, NodeId, Registry, is_custom_element_name};
use spook_js::{FastMap, FastSet, JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

mod association;
pub mod registry;
mod states;
pub use association::{parser_added, tree_changed};
pub use states::CUSTOM_STATE_SET;

// The order in which the registry reads properties is observable.
const CALLBACKS: [&str; 9] = [
    "connectedCallback",
    "disconnectedCallback",
    "connectedMoveCallback",
    "adoptedCallback",
    "attributeChangedCallback",
    "formAssociatedCallback",
    "formResetCallback",
    "formDisabledCallback",
    "formStateRestoreCallback",
];

const CONNECTED: usize = 0;
const DISCONNECTED: usize = 1;
const MOVED: usize = 2;
const ADOPTED: usize = 3;
const ATTRIBUTE_CHANGED: usize = 4;
const FORM_ASSOCIATED: usize = 5;
const FORM_RESET: usize = 6;
const FORM_DISABLED: usize = 7;
const FORM_RESTORE: usize = 8;

struct Definition {
    name: String,
    /// The element's own name, which differs for customized built-ins.
    local: String,
    constructor: Value,
    /// In the order of `CALLBACKS`.
    callbacks: [Value; CALLBACKS.len()],
    observed: Vec<String>,
    disabled: Vec<String>,
    form_associated: bool,
    /// Elements that are being upgraded. `None` marks one that is done.
    building: RefCell<Vec<Option<Value>>>,
}

enum Reaction {
    Upgrade(Rc<Definition>),
    Call(usize, Vec<Value>),
}

impl Definition {
    /// A queued upgrade only becomes visible to selectors and collections
    /// after the constructor returns the original element.
    fn apply(&self, element: &mut spook_dom::Element) {
        let extra = element.extra_mut();
        extra.defined = true;
        extra.form_associated = self.form_associated;
    }

    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.constructor);
        self.callbacks.iter().for_each(|v| tracer.value(*v));
        self.building.borrow().iter().flatten().for_each(|v| tracer.value(*v));
    }
}

/// The elements that a registry has.
#[derive(Default)]
pub struct Definitions {
    all: RefCell<Vec<Rc<Definition>>>,
    /// The same by name, as some sites define hundreds.
    by_name: RefCell<HashMap<String, Rc<Definition>>>,
    /// Promises of `whenDefined`.
    waiting: RefCell<HashMap<String, ObjectId>>,
    is_defining: Cell<bool>,
    /// The registry as scripts know it, once they do.
    object: Cell<Option<ObjectId>>,
}

impl Definitions {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.all.borrow().iter().for_each(|definition| definition.trace(tracer));
        self.waiting.borrow().values().for_each(|o| tracer.object(*o));
        self.object.get().into_iter().for_each(|o| tracer.object(o));
    }

    fn called(&self, name: &str) -> Option<Rc<Definition>> {
        self.by_name.borrow().get(name).cloned()
    }

    fn made_by(&self, constructor: Value) -> Option<Rc<Definition>> {
        self.all.borrow().iter().find(|d| d.constructor == constructor).cloned()
    }
}

/// Everything about custom elements that is not in a node.
#[derive(Default)]
pub struct Reactions {
    /// What defines them, which stays if they move to another window.
    custom: RefCell<FastMap<NodeId, Rc<Definition>>>,
    registries: registry::Table,
    /// Whether a page has elements of its own. Without, nothing has to hear of
    /// changes.
    is_used: Cell<bool>,
    /// Elements whose constructor threw.
    failed: RefCell<FastSet<NodeId>>,
    /// While upgrading, the constructor can use internals, but its own
    /// mutations do not enqueue lifecycle callbacks for this element yet.
    upgrading: RefCell<Vec<NodeId>>,
    fields: RefCell<association::Fields>,
    /// What each element has to hear.
    queues: RefCell<FastMap<NodeId, VecDeque<Reaction>>>,
    /// Elements with something in their queue: for each native that a script
    /// called, those it is responsible for. The first is for the parser.
    /// <https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-reactions-stack>
    stack: RefCell<Vec<Vec<(Value, NodeId)>>>,
    /// Reactions outside a [CEReactions] operation share one microtask.
    backup: RefCell<Vec<(Value, NodeId)>>,
    processing_backup: Cell<bool>,
}

impl Reactions {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.registries.trace(tracer);
        self.stack.borrow().iter().flatten().for_each(|(element, _)| tracer.value(*element));
        self.backup.borrow().iter().for_each(|(element, _)| tracer.value(*element));
        for reaction in self.queues.borrow().values().flatten() {
            match reaction {
                Reaction::Call(_, arguments) => arguments.iter().for_each(|v| tracer.value(*v)),
                Reaction::Upgrade(definition) => definition.trace(tracer),
            }
        }
    }

    /// Marks what defines an element that is in use. Others must not keep it,
    /// or the window that it is from would never go away.
    pub fn trace_node(&self, node: NodeId, tracer: &mut Tracer) {
        if let Some(definition) = self.custom.borrow().get(&node) {
            definition.trace(tracer);
        }
    }

    /// Marks the registry of a node that is in use.
    pub fn trace_registry(&self, registry: Registry, tracer: &mut Tracer) {
        self.registries.trace_node(registry, tracer);
    }

    pub fn has_registry(&self, number: u32) -> bool {
        self.registries.has(number)
    }

    /// Marks what defines any element.
    pub fn trace_all(&self, tracer: &mut Tracer) {
        self.registries.trace_all(tracer);
        let mut known = HashSet::new();
        for definition in self.custom.borrow().values() {
            if known.insert(Rc::as_ptr(definition)) {
                definition.trace(tracer);
            }
        }
    }

    /// Lets go of definitions that were freed, as no element in use had them.
    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.registries.collected(is_live);
        let is_kept = |d: &Definition| d.constructor.as_object().is_none_or(is_live);
        self.custom.borrow_mut().retain(|_, definition| is_kept(definition));
    }

    pub fn forget(&self, document: &spook_dom::Document) {
        self.custom.borrow_mut().retain(|node, _| document.contains(*node));
        self.failed.borrow_mut().retain(|node| document.contains(*node));
        self.fields.borrow_mut().forget(document);
        self.registries.forget(document);
    }
}

pub const REGISTRY: Interface = interface("CustomElementRegistry").constructor(0, registry::make).members(&[
    Method("define", 2, define),
    Method("get", 1, |cx| {
        let name = cx.string(0)?;
        let found = registry::this(cx)?.definitions().called(&name);
        Ok(found.map_or(Value::Undefined, |d| d.constructor))
    }),
    Method("getName", 1, |cx| {
        let constructor = cx.function(0)?;
        let found = registry::this(cx)?.definitions().made_by(constructor);
        cx.nullable(found.as_ref().map(|d| d.name.as_str()))
    }),
    Async("whenDefined", 1, |cx| {
        let name = cx.string(0)?;
        if !is_custom_element_name(&name) {
            return cx.throw("SyntaxError", &format!("'{name}' is not a valid custom element name"));
        }
        let owner = registry::this(cx)?;
        let own = owner.definitions();
        if let Some(definition) = own.called(&name) {
            return Ok(definition.constructor);
        }
        let known = own.waiting.borrow().get(&name).copied();
        let promise = known.unwrap_or_else(|| cx.vm.new_host_promise());
        own.waiting.borrow_mut().insert(name, promise);
        Ok(promise.into())
    }),
    Method("upgrade", 1, |cx| {
        let (owner, root) = (registry::this(cx)?, cx.node(0)?);
        let mut nodes = cx.world.document.borrow().shadow_including_descendants(root);
        nodes.retain(|node| owner.is_of(cx, *node));
        upgrade_all(cx, &nodes);
        Ok(Value::Undefined)
    }),
    Method("initialize", 1, registry::initialize),
]);

/// `customElements.define(name, constructor, options)`
fn define(cx: &mut Cx) -> JsResult {
    let (name, constructor, options) = (cx.string(0)?, cx.arg(1), cx.dict(2)?);
    if !cx.vm.is_constructor(constructor) {
        return cx.type_error("The argument is not a constructor");
    }
    if !is_custom_element_name(&name) {
        return cx.throw("SyntaxError", &format!("'{name}' is not a valid custom element name"));
    }
    let owner = registry::this(cx)?;
    let own = owner.definitions();
    if own.all.borrow().iter().any(|d| d.name == name || d.constructor == constructor) {
        return cx.throw("NotSupportedError", "The name or constructor is in use already");
    }
    let local = cx.member_string(options, "extends")?;
    if let Some(local) = &local {
        if owner.is_scoped() {
            return cx.throw("NotSupportedError", "Only the registry of a window can extend other elements");
        }
        let is_unknown = super::elements::interface_name(local) == "HTMLUnknownElement";
        if is_custom_element_name(local) || is_unknown {
            return cx.throw("NotSupportedError", &format!("'{local}' cannot be extended"));
        }
    }
    if own.is_defining.replace(true) {
        return cx.throw("NotSupportedError", "Another element is being defined");
    }
    let result = read_definition(cx, &name, local.as_deref().unwrap_or(&name), constructor);
    own.is_defining.set(false);
    let definition = Rc::new(result?);
    cx.world.reactions.is_used.set(true);
    own.all.borrow_mut().push(definition.clone());
    own.by_name.borrow_mut().insert(definition.name.clone(), definition.clone());
    for node in owner.add(cx, &definition) {
        try_upgrade(cx, node);
    }
    let waiting = own.waiting.borrow_mut().remove(&name);
    if let Some(promise) = waiting {
        cx.vm.settle_promise(promise, Ok(constructor));
    }
    Ok(Value::Undefined)
}

fn read_definition(cx: &mut Cx, name: &str, local: &str, constructor: Value) -> JsResult<Definition> {
    let key = cx.vm.key("prototype");
    let Value::Object(prototype) = cx.vm.get_value(constructor, key)? else {
        return cx.type_error("The constructor has no prototype");
    };
    cx.hold(&[prototype.into()]);
    let read = |cx: &mut Cx, name: &str| -> JsResult {
        let Some(callback) = cx.member(Some(prototype), name)? else { return Ok(Value::Undefined) };
        if !cx.vm.is_function(callback) {
            return cx.type_error(&format!("{name} is not a function"));
        }
        // Getters can return fresh functions and run more script.
        cx.hold(&[callback]);
        Ok(callback)
    };
    let mut callbacks = [Value::Undefined; CALLBACKS.len()];
    for i in 0..FORM_ASSOCIATED {
        callbacks[i] = read(cx, CALLBACKS[i])?;
    }
    let list = |cx: &mut Cx, name: &str| match cx.member(constructor.as_object(), name)? {
        Some(value) => {
            let values = cx.vm.values_of(value)?;
            values.into_iter().map(|v| cx.text(v)).collect()
        }
        None => Ok(Vec::new()),
    };
    let observed = if callbacks[ATTRIBUTE_CHANGED].is_undefined() {
        Vec::new()
    } else {
        list(cx, "observedAttributes")?
    };
    let disabled = list(cx, "disabledFeatures")?;
    let associated = cx.member_bool(constructor.as_object(), "formAssociated")?;
    if associated {
        for i in FORM_ASSOCIATED..CALLBACKS.len() {
            callbacks[i] = read(cx, CALLBACKS[i])?;
        }
    }
    let form_associated = associated && name == local;
    Ok(Definition {
        name: name.to_owned(),
        local: local.to_owned(),
        constructor,
        callbacks,
        observed,
        disabled,
        form_associated,
        building: RefCell::default(),
    })
}

fn definition_for(cx: &Cx, node: NodeId) -> Option<Rc<Definition>> {
    let document = cx.world.document.borrow();
    lookup(cx, node, document.registry(node), document.element(node)?)
}

fn lookup(cx: &Cx, owner: NodeId, registry: Registry, element: &Element) -> Option<Rc<Definition>> {
    let name = element.custom_name()?;
    let owner = registry::find(cx, owner, registry)?;
    owner.definitions().called(name).filter(|d| d.local == element.name)
}

pub fn is_defined(cx: &Cx, node: NodeId) -> bool {
    cx.world.reactions.custom.borrow().contains_key(&node)
}

pub fn disables(cx: &Cx, node: NodeId, feature: &str) -> bool {
    let known = cx.world.reactions.custom.borrow().get(&node).cloned();
    known.or_else(|| definition_for(cx, node)).is_some_and(|d| d.disabled.iter().any(|f| f == feature))
}

/// Upgrades those of some elements that have a definition by now.
pub fn upgrade_all(cx: &mut Cx, nodes: &[NodeId]) {
    for node in nodes {
        if cx.world.document.borrow().is_connected(*node) {
            registry::note(cx, *node);
        }
        try_upgrade(cx, *node);
    }
}

fn try_upgrade(cx: &mut Cx, node: NodeId) {
    if is_defined(cx, node) || cx.world.reactions.failed.borrow().contains(&node) {
        return;
    }
    if let Some(definition) = definition_for(cx, node) {
        enqueue(cx, node, Reaction::Upgrade(definition));
    }
}

fn push(reactions: &Reactions, node: NodeId, reaction: Reaction) {
    let mut queues = reactions.queues.borrow_mut();
    let queue = queues.entry(node).or_default();
    let is_again =
        matches!(reaction, Reaction::Upgrade(_)) && queue.iter().any(|r| matches!(r, Reaction::Upgrade(_)));
    if !is_again {
        queue.push_back(reaction);
    }
}

fn enqueue(cx: &mut Cx, node: NodeId, reaction: Reaction) {
    let Ok(element) = cx.wrap(node) else { return };
    let reactions = &cx.world.reactions;
    push(reactions, node, reaction);
    let mut stack = reactions.stack.borrow_mut();
    if stack.is_empty() {
        stack.push(Vec::new());
    }
    if let Some(elements) = stack.last_mut() {
        elements.push((element, node));
    }
}

/// The reset() method has [CEReactions]. Activation of a reset button uses
/// the backup element queue, but still shares each field's reaction queue.
pub(super) fn reset(cx: &mut Cx, node: NodeId, source: forms::Reset) {
    if matches!(source, forms::Reset::Method) {
        call(cx, node, FORM_RESET, Vec::new());
        return;
    }
    let listens = cx
        .world
        .reactions
        .custom
        .borrow()
        .get(&node)
        .is_some_and(|d| !d.callbacks[FORM_RESET].is_undefined());
    if !listens {
        return;
    }
    let Ok(element) = cx.wrap(node) else { return };
    let reactions = &cx.world.reactions;
    push(reactions, node, Reaction::Call(FORM_RESET, Vec::new()));
    reactions.backup.borrow_mut().push((element, node));
    if !reactions.processing_backup.replace(true) {
        crate::streams::queue_microtask(cx, Vec::new(), |cx, _| {
            loop {
                let elements = cx.world.reactions.backup.take();
                if elements.is_empty() {
                    break;
                }
                cx.world.reactions.stack.borrow_mut().push(elements);
                leave(cx);
            }
            cx.world.reactions.processing_backup.set(false);
        });
    }
}

/// A native starts that may change elements. `leave` runs what follows from it.
pub fn enter(cx: &Cx) {
    let mut stack = cx.world.reactions.stack.borrow_mut();
    if stack.is_empty() {
        stack.push(Vec::new());
    }
    stack.push(Vec::new());
}

pub fn leave(cx: &mut Cx) {
    run_reactions(cx);
    cx.world.reactions.stack.borrow_mut().pop();
}

/// Named and indexed property setters bypass the Web IDL method wrapper.
/// Drain only reactions from this write, including when the setter throws.
pub fn property_change<T>(cx: &mut Cx, change: impl FnOnce(&mut Cx) -> T) -> T {
    if !cx.world.reactions.is_used.get() {
        return change(cx);
    }
    let depth = cx.world.depth.get();
    cx.world.depth.set(depth + 1);
    enter(cx);
    let result = change(cx);
    leave(cx);
    cx.world.depth.set(depth);
    result
}

fn call(cx: &mut Cx, node: NodeId, callback: usize, arguments: Vec<Value>) {
    let is_heard = {
        let custom = cx.world.reactions.custom.borrow();
        custom.get(&node).is_some_and(|definition| !definition.callbacks[callback].is_undefined())
    };
    if is_heard && !cx.world.reactions.upgrading.borrow().contains(&node) {
        enqueue(cx, node, Reaction::Call(callback, arguments));
    }
}

pub fn connected(cx: &mut Cx, node: NodeId) {
    registry::note(cx, node);
    if !cx.world.reactions.is_used.get() {
        return;
    }
    if is_defined(cx, node) { call(cx, node, CONNECTED, Vec::new()) } else { try_upgrade(cx, node) }
}

pub fn disconnected(cx: &mut Cx, node: NodeId) {
    call(cx, node, DISCONNECTED, Vec::new());
}

pub fn moved(cx: &mut Cx, node: NodeId) {
    let callback = cx.world.reactions.custom.borrow().get(&node).map(|d| d.callbacks[MOVED]);
    let Some(callback) = callback else { return };
    if callback.is_undefined() {
        // Preserve the lifecycle expected by elements defined before moveBefore.
        disconnected(cx, node);
        connected(cx, node);
    } else {
        enqueue(cx, node, Reaction::Call(MOVED, Vec::new()));
    }
}

pub fn adopted(cx: &mut Cx, node: NodeId, old: NodeId, new: NodeId) {
    registry::adopted(cx, node, old);
    if is_defined(cx, node) {
        let arguments = [old, new].map(|n| cx.wrap(n).unwrap_or_default()).to_vec();
        call(cx, node, ADOPTED, arguments);
    }
}

pub fn attribute_changed(
    cx: &mut Cx,
    node: NodeId,
    namespace: Option<&str>,
    local: &str,
    old: Option<&str>,
    new: Option<&str>,
) {
    let is_observed = {
        let custom = cx.world.reactions.custom.borrow();
        custom.get(&node).is_some_and(|definition| definition.observed.iter().any(|name| name == local))
    };
    if is_observed {
        let arguments =
            [Some(local), old, new, namespace].map(|t| cx.nullable(t).unwrap_or(Value::Null)).to_vec();
        call(cx, node, ATTRIBUTE_CHANGED, arguments);
    }
    if namespace.is_none() && old != new && matches!(local, "form" | "id" | "disabled") {
        association::attribute_changed(cx, node, local);
    }
}

/// A clone or a parsed node came into being.
pub fn created(cx: &mut Cx, node: NodeId) {
    if !cx.world.reactions.is_used.get() {
        return;
    }
    try_upgrade(cx, node);
}

pub(super) fn parsed_fragment(cx: &mut Cx, context: NodeId, fragment: NodeId) {
    if cx.world.reactions.is_used.get() && !cx.world.document.borrow().is_connected(context) {
        let nodes = cx.world.document.borrow().shadow_including_descendants(fragment);
        upgrade_all(cx, &nodes);
    }
}

/// Runs what has to happen before a script goes on:
/// <https://html.spec.whatwg.org/multipage/custom-elements.html#invoke-custom-element-reactions>
pub fn run_reactions(cx: &mut Cx) {
    loop {
        let elements = match cx.world.reactions.stack.borrow_mut().last_mut() {
            Some(elements) if !elements.is_empty() => std::mem::take(elements),
            _ => return,
        };
        cx.hold(&elements.iter().map(|(element, _)| *element).collect::<Vec<_>>());
        for (element, node) in elements {
            while let Some(reaction) = next_reaction(cx, node) {
                react(cx, node, element, reaction);
            }
        }
    }
}

fn next_reaction(cx: &Cx, node: NodeId) -> Option<Reaction> {
    let mut queues = cx.world.reactions.queues.borrow_mut();
    let next = queues.get_mut(&node)?.pop_front();
    if next.is_none() {
        queues.remove(&node);
    }
    next
}

fn react(cx: &mut Cx, node: NodeId, element: Value, reaction: Reaction) {
    match reaction {
        Reaction::Upgrade(definition) => {
            let result = upgrade(cx, node, element, &definition);
            cx.check(result);
        }
        Reaction::Call(callback, arguments) => {
            cx.hold(&arguments);
            let definition = cx.world.reactions.custom.borrow().get(&node).cloned();
            if let Some(definition) = definition {
                cx.call_back(definition.callbacks[callback], element, &arguments);
            }
        }
    }
}

/// <https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element>
fn upgrade(cx: &mut Cx, node: NodeId, element: Value, definition: &Rc<Definition>) -> JsResult {
    if is_defined(cx, node) || cx.world.reactions.failed.borrow().contains(&node) {
        return Ok(Value::Undefined);
    }
    if definition.disabled.iter().any(|feature| feature == "shadow")
        && cx.world.document.borrow().shadow_root(node).is_some()
    {
        cx.world.reactions.failed.borrow_mut().insert(node);
        cx.world.reactions.queues.borrow_mut().remove(&node);
        return cx.throw("NotSupportedError", "The custom element disables its existing shadow root");
    }
    cx.world.reactions.custom.borrow_mut().insert(node, definition.clone());
    let (attributes, connected) = {
        let document = cx.world.document.borrow();
        (
            document.element(node).map(|e| e.attributes.clone()).unwrap_or_default(),
            document.is_connected(node),
        )
    };
    for attribute in attributes {
        let namespace = attribute.namespace.as_deref();
        attribute_changed(cx, node, namespace, attribute.local_name(), None, Some(&attribute.value));
    }
    if connected {
        call(cx, node, CONNECTED, Vec::new());
    }
    cx.world.reactions.upgrading.borrow_mut().push(node);
    definition.building.borrow_mut().push(Some(element));
    let owner = registry::of(cx, node);
    let result = registry::run(cx, definition.constructor, owner);
    definition.building.borrow_mut().pop();
    cx.world.reactions.upgrading.borrow_mut().pop();
    let problem = match result {
        Ok(made) if made == element => {
            if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
                definition.apply(element);
            }
            association::track(cx, node, definition);
            return Ok(element);
        }
        Ok(_) => cx.type_error("The constructor returned another object"),
        Err(error) => Err(error),
    };
    cx.world.reactions.custom.borrow_mut().remove(&node);
    cx.world.reactions.failed.borrow_mut().insert(node);
    cx.world.reactions.queues.borrow_mut().remove(&node);
    problem
}

/// Finishes `document.createElement`, which runs the constructor right away.
/// `options` can have a registry other than that of the document.
pub fn create(cx: &mut Cx, owner: NodeId, mut data: Element, options: Option<ObjectId>) -> JsResult {
    let registry = registry::given(cx, options, owner)?;
    let is = cx.member_string(options, "is")?;
    if registry.is_some() && is.is_some() {
        return cx.throw("NotSupportedError", "An element with a registry of its own cannot extend others");
    }
    let registry = registry.unwrap_or_else(|| cx.world.document.borrow().registry(owner));
    if let Some(is) = is {
        data.extra_mut().is_value = Some(is.into());
    }
    let definition = lookup(cx, owner, registry, &data);
    if let Some(definition) = &definition
        && definition.name == definition.local
    {
        if let Some(made) = autonomous(cx, owner, registry, data.prefix.clone(), definition) {
            return Ok(made);
        }
        let node = mutation::create_in(cx, owner, NodeData::Element(data));
        cx.world.document.borrow_mut().set_registry(node, registry);
        return Ok(unknown(cx, node));
    }
    let node = mutation::create_in(cx, owner, NodeData::Element(data));
    cx.world.document.borrow_mut().set_registry(node, registry);
    let element = cx.wrap(node)?;
    if definition.is_some() {
        try_upgrade(cx, node);
        run_reactions(cx);
    }
    Ok(element)
}

fn unknown(cx: &mut Cx, node: NodeId) -> Value {
    cx.world.reactions.failed.borrow_mut().insert(node);
    let world = cx.world.clone();
    world.wrap_as(cx.vm, node, world.interface_id("HTMLUnknownElement"), None)
}

/// Unlike an upgrade, the object returned by an autonomous constructor
/// supplies the node. The namespace prefix belongs to that instance alone.
fn autonomous(
    cx: &mut Cx,
    owner: NodeId,
    registry: Registry,
    prefix: Option<std::sync::Arc<str>>,
    definition: &Definition,
) -> Option<Value> {
    let of = registry::find(cx, owner, registry);
    let result = registry::run(cx, definition.constructor, of).and_then(|made| {
        cx.hold(&[made]);
        cx.checkpoint_if_done();
        let problem = {
            let document = cx.world.document.borrow();
            match cx.node_of(made).map(|n| (n, document.element(n))) {
                Some((n, Some(e))) if e.namespace == Namespace::Html => {
                    if !e.attributes.is_empty() {
                        Some("attributes")
                    } else if document.first_child(n).is_some() {
                        Some("children")
                    } else if document.parent(n).is_some() {
                        Some("a parent")
                    } else if document.owner(n) != owner {
                        Some("another document")
                    } else if e.name != definition.local {
                        Some("another name")
                    } else {
                        None
                    }
                }
                _ => Some(""),
            }
        };
        match problem {
            Some("") => cx.type_error("The constructor did not return an HTML element"),
            Some(problem) => {
                cx.throw("NotSupportedError", &format!("The constructor returned an element with {problem}"))
            }
            None => Ok(made),
        }
    });
    let made = cx.check(result)?;
    if let Some(node) = cx.node_of(made) {
        let mut tree = cx.world.document.borrow_mut();
        tree.set_registry(node, registry);
        if tree.element(node).is_some_and(|e| e.prefix != prefix)
            && let Some(element) = tree.element_mut(node)
        {
            element.prefix = prefix;
        }
    }
    Some(made)
}

/// <https://html.spec.whatwg.org/multipage/parsing.html#create-an-element-for-the-token>
pub(super) fn from_token(cx: &mut Cx, token: NodeId) -> NodeId {
    let Some(definition) = definition_for(cx, token) else { return token };
    let (attributes, prefix, owner, registry) = {
        let mut tree = cx.world.document.borrow_mut();
        let (owner, registry) = (tree.owner(token), tree.registry(token));
        let Some(element) = tree.element_mut(token) else { return token };
        (std::mem::take(&mut element.attributes), element.prefix.clone(), owner, registry)
    };
    enter(cx);
    let node = if definition.name == definition.local {
        let instance =
            autonomous(cx, owner, registry, prefix, &definition).unwrap_or_else(|| unknown(cx, token));
        cx.node_of(instance).unwrap_or(token)
    } else {
        let result = cx.wrap(token).and_then(|element| upgrade(cx, token, element, &definition));
        cx.check(result);
        cx.checkpoint_if_done();
        token
    };
    // These are observable, even in a subtree the constructor moved into.
    // Enqueue all of them before invoking the first reaction.
    for attribute in attributes {
        mutation::set_attribute(cx, node, attribute);
    }
    leave(cx);
    node
}

/// `super()` in the constructor of an element:
/// <https://html.spec.whatwg.org/multipage/dom.html#html-element-constructors>
pub fn construct(cx: &mut Cx) -> JsResult {
    let target = cx.new_target();
    let world = cx.world.clone();
    let owner = registry::active(cx, target).unwrap_or_else(|| Owner::Window(cx.window()));
    let Some(definition) = owner.definitions().made_by(target) else {
        return cx.type_error("Illegal constructor");
    };
    let expected = if definition.name == definition.local {
        "HTMLElement"
    } else {
        super::elements::interface_name(&definition.local)
    };
    let id = cx.constructed_interface();
    if cx.world.interface(id).name != expected {
        return cx.type_error("Illegal constructor");
    }
    let prototype = cx.new_prototype(id)?;
    let building = definition.building.borrow().last().copied();
    match building {
        Some(Some(element)) => {
            if let Value::Object(element) = element {
                cx.vm.set_prototype(element, Some(prototype));
            }
            if let Some(last) = definition.building.borrow_mut().last_mut() {
                *last = None;
            }
            Ok(element)
        }
        Some(None) => cx.type_error("The element was constructed already"),
        None => {
            let document = cx.window().document.get();
            let mut data = Element::new(definition.local.as_str(), Vec::new());
            if definition.name != definition.local {
                data.extra_mut().is_value = Some(definition.name.as_str().into());
            }
            definition.apply(&mut data);
            let node = mutation::create_in(cx, document, NodeData::Element(data));
            cx.world.document.borrow_mut().set_registry(node, owner.registry());
            cx.world.reactions.custom.borrow_mut().insert(node, definition.clone());
            association::track(cx, node, &definition);
            Ok(world.wrap_as(cx.vm, node, id, Some(prototype)))
        }
    }
}

/// A scalar takes its name from the element at submission time. A FormData
/// value brings its own names, including repeated and empty ones.
enum Submission {
    One(Entry),
    List(Entries),
}

pub(super) struct Internals {
    owner: Value,
    submission: RefCell<Option<Submission>>,
    pub(super) validation: RefCell<forms::CustomValidity>,
}

impl State for Internals {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.owner);
        self.validation.borrow().trace(tracer);
        match self.submission.borrow().as_ref() {
            Some(Submission::One(entry)) => entry.trace(tracer),
            Some(Submission::List(entries)) => {
                for (_, entry) in entries {
                    entry.trace(tracer);
                }
            }
            None => {}
        }
    }
}

pub fn internals_target(cx: &mut Cx) -> JsResult<NodeId> {
    let owner = cx.state::<Internals>()?.owner;
    match cx.node_of(owner) {
        Some(node) => Ok(node),
        None => cx.type_error("Illegal invocation"),
    }
}

pub(super) fn form_control(cx: &mut Cx) -> JsResult<NodeId> {
    let node = internals_target(cx)?;
    if !cx.world.reactions.custom.borrow().get(&node).is_some_and(|d| d.form_associated) {
        return cx.throw("NotSupportedError", "The custom element is not form-associated");
    }
    Ok(node)
}

fn form_value(cx: &mut Cx, index: usize) -> JsResult<Option<Submission>> {
    let value = cx.arg(index);
    let submission = if value.is_nullish() {
        None
    } else if let Some(data) = cx.state_of::<FormData>(value) {
        Some(Submission::List(data.0.borrow().clone()))
    } else if cx.is(value, "File") {
        Some(Submission::One(Entry::File(value)))
    } else {
        Some(Submission::One(Entry::Text(cx.text(value)?)))
    };
    Ok(submission)
}

fn restorable(value: &Submission) -> Option<CustomFormState> {
    match value {
        Submission::One(Entry::File(_)) => None,
        Submission::One(Entry::Text(text)) => Some(CustomFormState::Text(text.clone())),
        Submission::List(entries) => {
            let pairs = entries.iter().map(|(name, entry)| {
                let Entry::Text(text) = entry else { return None };
                Some((name.clone(), text.clone()))
            });
            Some(CustomFormState::List(pairs.collect::<Option<_>>()?))
        }
    }
}

/// <https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-setformvalue>
fn set_form_value(cx: &mut Cx) -> JsResult {
    let node = form_control(cx)?;
    let submission = form_value(cx, 0)?;
    let state = if cx.has(1) {
        // Converting state may run script that clears the original FormData.
        if let Some(Submission::List(entries)) = &submission {
            for (_, entry) in entries {
                if let Entry::File(file) = entry {
                    cx.hold(&[*file]);
                }
            }
        }
        form_value(cx, 1)?.as_ref().and_then(restorable)
    } else {
        submission.as_ref().and_then(restorable)
    };
    cx.state::<Internals>()?.submission.replace(submission);
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().form_state = state.map(Into::into);
    }
    Ok(Value::Undefined)
}

pub(super) fn restore(cx: &mut Cx, node: NodeId, state: &CustomFormState) -> JsResult {
    let mode = cx.nullable(Some("restore"))?;
    cx.hold(&[mode]);
    let value = match state {
        CustomFormState::Text(text) => cx.nullable(Some(text.as_str()))?,
        CustomFormState::List(pairs) => {
            let entries: Entries = pairs.iter().map(|(k, v)| (k.clone(), Entry::Text(v.clone()))).collect();
            cx.create("FormData", FormData(entries.into()))?
        }
    };
    call(cx, node, FORM_RESTORE, vec![value, mode]);
    Ok(Value::Undefined)
}

pub(super) fn internals_for(cx: &Cx, node: NodeId) -> Option<Rc<Internals>> {
    let object = cx.world.wrapper(node)?;
    let platform = cx.world.platform(cx.vm, object.into())?;
    let cache = platform.cache.borrow();
    let (_, value) = cache.iter().find(|(key, _)| *key == "internals")?;
    cx.state_of::<Internals>(*value)
}

pub(super) fn append_form_value(cx: &Cx, node: NodeId, name: String, entries: &mut Entries) {
    let Some(state) = internals_for(cx, node) else { return };
    match state.submission.borrow().as_ref() {
        Some(Submission::One(value)) if !name.is_empty() => entries.push((name, value.clone())),
        Some(Submission::List(values)) => entries.extend_from_slice(values),
        _ => {}
    }
}

pub const INTERNALS: Interface = interface("ElementInternals")
    .members(&[
        Get("states", states::get),
        Get("shadowRoot", |cx| {
            let node = internals_target(cx)?;
            // A root attached before upgrade is not made available by
            // upgrading its host, even if the component can see it publicly.
            let root = {
                let tree = cx.world.document.borrow();
                tree.shadow_root(node).filter(|root| {
                    matches!(tree.data(*root), Some(NodeData::ShadowRoot { options, .. }) if options.available_to_internals)
                })
            };
            cx.wrap_opt(root)
        }),
        Get("form", |cx| {
            let node = form_control(cx)?;
            let form = forms::owner(&cx.world.document.borrow(), node);
            cx.wrap_opt(form)
        }),
        Get("labels", |cx| {
            let node = form_control(cx)?;
            forms::labels_for(cx, node)
        }),
        Method("setFormValue", 1, set_form_value),
        Method("setValidity", 0, forms::set_validity),
        Get("willValidate", |cx| {
            let node = form_control(cx)?;
            Ok(forms::is_candidate(&cx.world.document.borrow(), node).into())
        }),
        Get("validity", |cx| {
            form_control(cx)?;
            let owner = cx.state::<Internals>()?.owner;
            forms::validity(cx, owner)
        }),
        Get("validationMessage", |cx| {
            let node = form_control(cx)?;
            let state = cx.state::<Internals>()?;
            let checks = forms::is_candidate(&cx.world.document.borrow(), node);
            let validation = state.validation.borrow();
            cx.new_string(if checks { &validation.message } else { "" })
        }),
        Method("checkValidity", 0, |cx| {
            let node = form_control(cx)?;
            Ok(forms::check_control(cx, node, false).into())
        }),
        Method("reportValidity", 0, |cx| {
            let node = form_control(cx)?;
            Ok(forms::check_control(cx, node, true).into())
        }),
    ])
    .mixins(&[crate::dom::aria::ARIA]);

/// `element.attachInternals()`
pub fn attach_internals(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let has_is = cx.world.document.borrow().element(node).and_then(Element::is_value).is_some();
    if has_is || !is_defined(cx, node) || disables(cx, node, "internals") {
        return cx.throw("NotSupportedError", "This element cannot have internals");
    }
    let platform = cx.platform();
    if platform.is_some_and(|p| p.cache.borrow().iter().any(|(name, _)| *name == "internals")) {
        return cx.throw("NotSupportedError", "The internals are attached already");
    }
    cx.cached("internals", |cx| {
        let state =
            Internals { owner: cx.this, submission: RefCell::default(), validation: RefCell::default() };
        cx.create("ElementInternals", state)
    })
}
