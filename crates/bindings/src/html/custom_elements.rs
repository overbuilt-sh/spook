//! <https://html.spec.whatwg.org/multipage/custom-elements.html>

use super::forms;
use crate::dom::mutation;
use crate::webidl::Member::{Async, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::{Namespace, NodeId, is_custom_element_name};
use spook_js::{FastMap, FastSet, JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::rc::Rc;

const CALLBACKS: [&str; 8] = [
    "connectedCallback",
    "disconnectedCallback",
    "adoptedCallback",
    "attributeChangedCallback",
    "connectedMoveCallback",
    "formAssociatedCallback",
    "formDisabledCallback",
    "formResetCallback",
];

/// How many of `CALLBACKS` there are for elements that have no part in forms.
const PLAIN: usize = 5;

struct Definition {
    name: String,
    /// The element's own name, which differs for customized built-ins.
    local: String,
    constructor: Value,
    /// In the order of `CALLBACKS`.
    callbacks: [Value; CALLBACKS.len()],
    observed: Vec<String>,
    disabled: Vec<String>,
    /// Whether these elements take part in forms.
    in_forms: bool,
    /// Elements that are being upgraded. `None` marks one that is done.
    building: RefCell<Vec<Option<Value>>>,
}

enum Reaction {
    Upgrade(Rc<Definition>),
    Call(usize, Vec<Value>),
}

impl Definition {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.constructor);
        self.callbacks.iter().for_each(|v| tracer.value(*v));
        self.building.borrow().iter().flatten().for_each(|v| tracer.value(*v));
    }
}

/// The elements that the scripts of a window defined.
#[derive(Default)]
pub struct Definitions {
    all: RefCell<Vec<Rc<Definition>>>,
    /// The same by name, as some sites define hundreds.
    by_name: RefCell<HashMap<String, Rc<Definition>>>,
    /// Promises of `whenDefined`.
    waiting: RefCell<HashMap<String, ObjectId>>,
    is_defining: Cell<bool>,
}

impl Definitions {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.all.borrow().iter().for_each(|definition| definition.trace(tracer));
        self.waiting.borrow().values().for_each(|o| tracer.object(*o));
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
    /// Whether a page has elements of its own. Without, nothing has to hear of
    /// changes.
    is_used: Cell<bool>,
    /// Elements whose constructor threw.
    failed: RefCell<FastSet<NodeId>>,
    /// Elements that take part in forms, with the form and whether they are
    /// disabled, as far as they heard.
    in_forms: RefCell<Vec<(NodeId, Option<NodeId>, bool)>>,
    /// What each element has to hear.
    queues: RefCell<FastMap<NodeId, VecDeque<Reaction>>>,
    /// Elements with something in their queue: for each native that a script
    /// called, those it is responsible for. The first is for the parser.
    /// <https://html.spec.whatwg.org/multipage/custom-elements.html#custom-element-reactions-stack>
    stack: RefCell<Vec<Vec<(Value, NodeId)>>>,
}

impl Reactions {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.stack.borrow().iter().flatten().for_each(|(element, _)| tracer.value(*element));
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

    pub fn forget(&self, document: &spook_dom::Document) {
        self.custom.borrow_mut().retain(|node, _| document.contains(*node));
        self.in_forms.borrow_mut().retain(|(node, ..)| document.contains(*node));
        self.failed.borrow_mut().retain(|node| document.contains(*node));
    }
}

struct Registry;
impl State for Registry {}

pub fn registry(cx: &mut Cx) -> JsResult {
    cx.cached("customElements", |cx| cx.create("CustomElementRegistry", Registry))
}

pub const REGISTRY: Interface = interface("CustomElementRegistry").members(&[
    Method("define", 2, define),
    Method("get", 1, |cx| {
        let name = cx.string(0)?;
        let found = cx.window().elements.called(&name);
        Ok(found.map_or(Value::Undefined, |d| d.constructor))
    }),
    Method("getName", 1, |cx| {
        let constructor = cx.function(0)?;
        let found = cx.window().elements.made_by(constructor);
        cx.nullable(found.as_ref().map(|d| d.name.as_str()))
    }),
    Async("whenDefined", 1, |cx| {
        let name = cx.string(0)?;
        if !is_custom_element_name(&name) {
            return cx.throw("SyntaxError", &format!("'{name}' is not a valid custom element name"));
        }
        let found = cx.window().elements.called(&name);
        if let Some(definition) = found {
            return Ok(definition.constructor);
        }
        let window = cx.window();
        let known = window.elements.waiting.borrow().get(&name).copied();
        let promise = known.unwrap_or_else(|| cx.vm.new_host_promise());
        window.elements.waiting.borrow_mut().insert(name, promise);
        Ok(promise.into())
    }),
    Method("upgrade", 1, |cx| {
        let root = cx.node(0)?;
        let nodes = cx.world.document.borrow().shadow_including_descendants(root);
        upgrade_all(cx, &nodes);
        Ok(Value::Undefined)
    }),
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
    let window = cx.window();
    let own = &window.elements;
    if own.all.borrow().iter().any(|d| d.name == name || d.constructor == constructor) {
        return cx.throw("NotSupportedError", "The name or constructor is in use already");
    }
    let local = cx.member_string(options, "extends")?;
    if let Some(local) = &local {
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
    let document = window.document.get();
    for node in elements_called(cx, document, &definition.local) {
        try_upgrade(cx, node);
    }
    let waiting = own.waiting.borrow_mut().remove(&name);
    if let Some(promise) = waiting {
        cx.vm.settle_promise(promise, Ok(constructor));
    }
    Ok(Value::Undefined)
}

fn read_callbacks(
    cx: &mut Cx,
    prototype: ObjectId,
    callbacks: &mut [Value; CALLBACKS.len()],
    which: Range<usize>,
) -> JsResult<()> {
    for index in which {
        if let Some(callback) = cx.member(Some(prototype), CALLBACKS[index])? {
            if !cx.vm.is_function(callback) {
                return cx.type_error(&format!("{} is not a function", CALLBACKS[index]));
            }
            callbacks[index] = callback;
        }
    }
    Ok(())
}

fn read_definition(cx: &mut Cx, name: &str, local: &str, constructor: Value) -> JsResult<Definition> {
    let key = cx.vm.key("prototype");
    let Value::Object(prototype) = cx.vm.get_value(constructor, key)? else {
        return cx.type_error("The constructor has no prototype");
    };
    let mut callbacks = [Value::Undefined; CALLBACKS.len()];
    read_callbacks(cx, prototype, &mut callbacks, 0..PLAIN)?;
    let list = |cx: &mut Cx, name: &str| match cx.member(constructor.as_object(), name)? {
        Some(value) => {
            let values = cx.vm.values_of(value)?;
            values.into_iter().map(|v| cx.text(v)).collect()
        }
        None => Ok(Vec::new()),
    };
    let observed = if callbacks[3].is_undefined() { Vec::new() } else { list(cx, "observedAttributes")? };
    let disabled = list(cx, "disabledFeatures")?;
    let in_forms = cx.member_bool(constructor.as_object(), "formAssociated")?;
    if in_forms {
        read_callbacks(cx, prototype, &mut callbacks, PLAIN..CALLBACKS.len())?;
    }
    Ok(Definition {
        name: name.to_owned(),
        local: local.to_owned(),
        constructor,
        callbacks,
        observed,
        disabled,
        in_forms,
        building: RefCell::default(),
    })
}

fn definition_for(cx: &Cx, node: NodeId) -> Option<Rc<Definition>> {
    let document = cx.world.document.borrow();
    let element = document.element(node).filter(|e| e.namespace == Namespace::Html)?;
    // Names of custom elements have a hyphen.
    let own = element.name.contains('-').then_some(element.name.as_str());
    let mut names = own.into_iter().chain(element.attr("is")).peekable();
    names.peek()?;
    let window = cx.world.window_for(node)?;
    names.filter_map(|name| window.elements.called(name)).find(|d| d.local == element.name)
}

pub fn is_defined(cx: &Cx, node: NodeId) -> bool {
    cx.world.reactions.custom.borrow().contains_key(&node)
}

pub fn disables(cx: &Cx, node: NodeId, feature: &str) -> bool {
    definition_for(cx, node).is_some_and(|d| d.disabled.iter().any(|f| f == feature))
}

/// Upgrades those of some elements that have a definition by now.
pub fn upgrade_all(cx: &mut Cx, nodes: &[NodeId]) {
    for node in nodes {
        try_upgrade(cx, *node);
    }
}

fn elements_called(cx: &Cx, root: NodeId, name: &str) -> Vec<NodeId> {
    let document = cx.world.document.borrow();
    let mut all = document.shadow_including_descendants(root);
    all.retain(|node| document.element(*node).is_some_and(|e| e.name == name));
    all
}

fn try_upgrade(cx: &mut Cx, node: NodeId) {
    if is_defined(cx, node) || cx.world.reactions.failed.borrow().contains(&node) {
        return;
    }
    if let Some(definition) = definition_for(cx, node) {
        enqueue(cx, node, Reaction::Upgrade(definition));
    }
}

fn enqueue(cx: &mut Cx, node: NodeId, reaction: Reaction) {
    let Ok(element) = cx.wrap(node) else { return };
    let reactions = &cx.world.reactions;
    let mut queues = reactions.queues.borrow_mut();
    let queue = queues.entry(node).or_default();
    let is_again =
        matches!(reaction, Reaction::Upgrade(_)) && queue.iter().any(|r| matches!(r, Reaction::Upgrade(_)));
    if !is_again {
        queue.push_back(reaction);
    }
    let mut stack = reactions.stack.borrow_mut();
    if stack.is_empty() {
        stack.push(Vec::new());
    }
    if let Some(elements) = stack.last_mut() {
        elements.push((element, node));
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

fn call(cx: &mut Cx, node: NodeId, callback: usize, arguments: Vec<Value>) {
    let is_heard = {
        let custom = cx.world.reactions.custom.borrow();
        custom.get(&node).is_some_and(|definition| !definition.callbacks[callback].is_undefined())
    };
    if is_heard {
        enqueue(cx, node, Reaction::Call(callback, arguments));
    }
}

pub fn connected(cx: &mut Cx, node: NodeId) {
    if !cx.world.reactions.is_used.get() {
        return;
    }
    if is_defined(cx, node) { call(cx, node, 0, Vec::new()) } else { try_upgrade(cx, node) }
}

pub fn disconnected(cx: &mut Cx, node: NodeId) {
    call(cx, node, 1, Vec::new());
}

pub fn adopted(cx: &mut Cx, node: NodeId, old: NodeId, new: NodeId) {
    if is_defined(cx, node) {
        let arguments = [old, new].map(|n| cx.wrap(n).unwrap_or_default()).to_vec();
        call(cx, node, 2, arguments);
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
    if matches!(local, "form" | "id" | "disabled") {
        find_forms(cx);
    }
    let is_observed = {
        let custom = cx.world.reactions.custom.borrow();
        custom.get(&node).is_some_and(|definition| definition.observed.iter().any(|name| name == local))
    };
    if is_observed {
        let arguments =
            [Some(local), old, new, namespace].map(|t| cx.nullable(t).unwrap_or(Value::Null)).to_vec();
        call(cx, node, 3, arguments);
    }
}

fn join_forms(cx: &Cx, node: NodeId, definition: &Definition) {
    if !definition.in_forms {
        return;
    }
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().in_forms = true;
    }
    cx.world.reactions.in_forms.borrow_mut().push((node, None, false));
}

/// Tells custom elements if they belong to another form, or are disabled or not.
pub fn find_forms(cx: &mut Cx) {
    if cx.world.reactions.in_forms.borrow().is_empty() {
        return;
    }
    let mut news = Vec::new();
    {
        let document = cx.world.document.borrow();
        for (node, form, is_disabled) in cx.world.reactions.in_forms.borrow_mut().iter_mut() {
            let now = (forms::owner(&document, *node), document.is_disabled(*node));
            if now != (*form, *is_disabled) {
                news.push((
                    *node,
                    (now.0 != *form).then_some(now.0),
                    (now.1 != *is_disabled).then_some(now.1),
                ));
                (*form, *is_disabled) = now;
            }
        }
    }
    for (node, form, is_disabled) in news {
        if let Some(form) = form {
            let form = cx.wrap_opt(form).unwrap_or(Value::Null);
            call(cx, node, PLAIN, vec![form]);
        }
        if let Some(is_disabled) = is_disabled {
            call(cx, node, PLAIN + 1, vec![is_disabled.into()]);
        }
    }
}

/// Tells the custom elements of a form that it was reset.
pub fn form_reset(cx: &mut Cx, form: NodeId) {
    let all = cx.world.reactions.in_forms.borrow().clone();
    for (node, ..) in all.into_iter().filter(|(_, own, _)| *own == Some(form)) {
        call(cx, node, PLAIN + 2, Vec::new());
    }
}

/// A clone or a parsed node came into being.
pub fn created(cx: &mut Cx, node: NodeId) {
    if !cx.world.reactions.is_used.get() {
        return;
    }
    try_upgrade(cx, node);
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
        call(cx, node, 0, Vec::new());
    }
    definition.building.borrow_mut().push(Some(element));
    let result = cx.vm.construct_object(definition.constructor, &[]);
    definition.building.borrow_mut().pop();
    let problem = match result {
        Ok(made) if made == element => {
            join_forms(cx, node, definition);
            find_forms(cx);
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
pub fn create(cx: &mut Cx, node: NodeId) -> JsResult {
    let options = cx.arg(cx.arg_count().saturating_sub(1).max(1));
    if let Value::Object(options) = options
        && let Some(is) = cx.member_string(Some(options), "is")?
        && let Some(element) = cx.world.document.borrow_mut().element_mut(node)
    {
        element.attributes.push(spook_dom::Attribute::new("is", is));
    }
    let element = cx.wrap(node)?;
    let Some(definition) = definition_for(cx, node) else { return Ok(element) };
    if definition.name != definition.local {
        try_upgrade(cx, node);
        run_reactions(cx);
        return Ok(element);
    }
    // An autonomous element comes from its constructor.
    let result = cx.vm.construct_object(definition.constructor, &[]).and_then(|made| {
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
    match result {
        Ok(made) => Ok(made),
        Err(error) => {
            cx.check(Err(error));
            cx.world.reactions.failed.borrow_mut().insert(node);
            Ok(element)
        }
    }
}

/// `super()` in the constructor of an element:
/// <https://html.spec.whatwg.org/multipage/dom.html#html-element-constructors>
pub fn construct(cx: &mut Cx) -> JsResult {
    let target = cx.new_target();
    let world = cx.world.clone();
    let found = cx.window().elements.made_by(target);
    let Some(definition) = found else { return cx.type_error("Illegal constructor") };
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
            let data = spook_dom::Element::new(definition.local.as_str(), Vec::new());
            let node = mutation::create_in(cx, document, spook_dom::NodeData::Element(data));
            cx.world.reactions.custom.borrow_mut().insert(node, definition.clone());
            join_forms(cx, node, &definition);
            Ok(world.wrap_as(cx.vm, node, id, Some(prototype)))
        }
    }
}
