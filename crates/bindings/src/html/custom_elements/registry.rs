//! Registries: that of a window, and those that scripts make for only some
//! elements: <https://html.spec.whatwg.org/multipage/custom-elements.html#custom-elements-api>

use super::{Definition, Definitions, try_upgrade};
use crate::webidl::{Cx, State};
use crate::window::Window;
use spook_dom::{Document, Namespace, NodeData, NodeId, Registry};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// A registry that a script made.
pub struct Scoped {
    number: u32,
    definitions: Definitions,
    /// The documents where elements with this were, in that order.
    documents: RefCell<Vec<NodeId>>,
}

#[derive(Clone)]
pub enum Owner {
    Window(Rc<Window>),
    Scoped(Rc<Scoped>),
}

/// What the object of a registry has.
enum Handle {
    Window(Weak<Window>),
    Scoped(Rc<Scoped>),
}

impl State for Handle {
    fn trace(&self, tracer: &mut Tracer) {
        if let Self::Scoped(scoped) = self {
            scoped.definitions.trace(tracer);
        }
    }
}

impl Owner {
    pub fn definitions(&self) -> &Definitions {
        match self {
            Self::Window(window) => &window.elements,
            Self::Scoped(scoped) => &scoped.definitions,
        }
    }

    /// How the nodes that have this know it.
    pub fn registry(&self) -> Registry {
        match self {
            Self::Window(_) => Registry::Global,
            Self::Scoped(scoped) => Registry::Scoped(scoped.number),
        }
    }

    pub fn is_scoped(&self) -> bool {
        matches!(self, Self::Scoped(_))
    }

    /// Whether this is what a node has.
    pub fn is_of(&self, cx: &Cx, node: NodeId) -> bool {
        match (self, of(cx, node)) {
            (Self::Window(own), Some(Self::Window(other))) => Rc::ptr_eq(own, &other),
            (Self::Scoped(own), Some(Self::Scoped(other))) => Rc::ptr_eq(own, &other),
            _ => false,
        }
    }

    /// Lets the parser know, and returns the elements that this is about.
    pub(super) fn add(&self, cx: &Cx, definition: &Definition) -> Vec<NodeId> {
        let Definition { name, local, .. } = definition;
        let disables_shadow = definition.disabled.iter().any(|feature| feature == "shadow");
        let mut tree = cx.world.document.borrow_mut();
        match self {
            Self::Window(window) => {
                let document = window.document.get();
                tree.register_element(document, name, local, disables_shadow);
                tree.upgrade_candidates(document, name, local)
            }
            Self::Scoped(scoped) => {
                tree.register_scoped(scoped.number, name, disables_shadow);
                let documents = scoped.documents.borrow();
                let found = documents
                    .iter()
                    .flat_map(|document| tree.upgrade_candidates_of(*document, self.registry(), name, local));
                found.collect()
            }
        }
    }
}

/// The registries that scripts made, by their number.
#[derive(Default)]
pub struct Table {
    all: RefCell<HashMap<u32, Rc<Scoped>>>,
    count: Cell<u32>,
    /// The constructors that run for an element, with the registry of that.
    /// <https://html.spec.whatwg.org/multipage/custom-elements.html#active-custom-element-constructor-map>
    active: RefCell<Vec<(Value, Option<Owner>)>>,
}

impl Table {
    pub fn trace(&self, tracer: &mut Tracer) {
        for (_, owner) in self.active.borrow().iter() {
            if let Some(object) = owner.as_ref().and_then(|owner| owner.definitions().object.get()) {
                tracer.object(object);
            }
        }
    }

    /// Marks the registry of a node that is in use.
    pub fn trace_node(&self, registry: Registry, tracer: &mut Tracer) {
        if let Registry::Scoped(number) = registry
            && let Some(scoped) = self.all.borrow().get(&number)
        {
            scoped.definitions.trace(tracer);
        }
    }

    pub fn trace_all(&self, tracer: &mut Tracer) {
        self.all.borrow().values().for_each(|scoped| scoped.definitions.trace(tracer));
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.all.borrow_mut().retain(|_, scoped| scoped.definitions.object.get().is_some_and(is_live));
    }

    pub fn has(&self, number: u32) -> bool {
        self.all.borrow().contains_key(&number)
    }

    pub fn forget(&self, document: &Document) {
        for scoped in self.all.borrow().values() {
            scoped.documents.borrow_mut().retain(|node| document.contains(*node));
        }
    }
}

/// `new CustomElementRegistry()`
pub fn make(cx: &mut Cx) -> JsResult {
    let world = cx.world.clone();
    let reactions = &world.reactions;
    let number = reactions.registries.count.get() + 1;
    reactions.registries.count.set(number);
    let scoped =
        Rc::new(Scoped { number, definitions: Definitions::default(), documents: RefCell::default() });
    let object = cx.construct(Handle::Scoped(scoped.clone()))?;
    scoped.definitions.object.set(object.as_object());
    reactions.registries.all.borrow_mut().insert(number, scoped);
    Ok(object)
}

/// The object that scripts know a registry by.
fn object(cx: &mut Cx, owner: &Owner) -> JsResult {
    if let Some(known) = owner.definitions().object.get() {
        return Ok(known.into());
    }
    let Owner::Window(window) = owner else { return Ok(Value::Null) };
    let state = Handle::Window(Rc::downgrade(window));
    let made = cx.in_realm(window.realm, |cx| cx.create("CustomElementRegistry", state))?;
    window.elements.object.set(made.as_object());
    Ok(made)
}

/// `window.customElements`
pub fn of_window(cx: &mut Cx) -> JsResult {
    let window = cx.window();
    object(cx, &Owner::Window(window))
}

/// `customElementRegistry` of an element, a shadow root or a document
pub fn of_node(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    match of(cx, node) {
        Some(owner) => object(cx, &owner),
        None => Ok(Value::Null),
    }
}

/// The registry that a method was called on.
pub fn this(cx: &mut Cx) -> JsResult<Owner> {
    let handle = cx.state::<Handle>()?;
    Ok(owner_of(cx, &handle))
}

fn owner_of(cx: &Cx, handle: &Handle) -> Owner {
    match handle {
        Handle::Window(window) => Owner::Window(window.upgrade().unwrap_or_else(|| cx.window())),
        Handle::Scoped(scoped) => Owner::Scoped(scoped.clone()),
    }
}

/// <https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-registry>
pub fn of(cx: &Cx, node: NodeId) -> Option<Owner> {
    let registry = cx.world.document.borrow().registry(node);
    find(cx, node, registry)
}

/// The registry of something in the document of a node.
pub fn find(cx: &Cx, node: NodeId, registry: Registry) -> Option<Owner> {
    match registry {
        Registry::Global => cx.world.window_for(node).map(Owner::Window),
        Registry::None { .. } => None,
        Registry::Scoped(number) => {
            cx.world.reactions.registries.all.borrow().get(&number).cloned().map(Owner::Scoped)
        }
    }
}

/// None at all, as nodes in the document of `node` have it.
fn none(cx: &Cx, node: NodeId) -> Registry {
    match cx.world.window_for(node) {
        Some(_) => Registry::None { kept: false },
        None => Registry::Global,
    }
}

/// The `customElementRegistry` in the options for something new in a document,
/// or `None` if there is nothing.
pub fn given(cx: &mut Cx, options: Option<ObjectId>, node: NodeId) -> JsResult<Option<Registry>> {
    let Some(value) = cx.member(options, "customElementRegistry")? else { return Ok(None) };
    if value == Value::Null {
        return Ok(Some(none(cx, node)));
    }
    let Some(handle) = cx.state_of::<Handle>(value) else {
        return cx.type_error("The customElementRegistry is not a CustomElementRegistry");
    };
    let owner = owner_of(cx, &handle);
    let document = cx.world.document.borrow().owner(node);
    if !owner.is_scoped() && !owner.is_of(cx, document) {
        return cx.throw("NotSupportedError", "The registry is that of another window");
    }
    Ok(Some(owner.registry()))
}

/// `registry.initialize(root)`
pub fn initialize(cx: &mut Cx) -> JsResult {
    let (owner, root) = (this(cx)?, cx.node(0)?);
    let (document, is_document, is_shadow, elements) = {
        let tree = cx.world.document.borrow();
        let is_shadow = matches!(tree.data(root), Some(NodeData::ShadowRoot { .. }));
        let all = std::iter::once(root).chain(tree.descendants(root));
        let elements: Vec<NodeId> = all.filter(|node| tree.element(*node).is_some()).collect();
        (tree.owner(root), tree.owner(root) == root, is_shadow, elements)
    };
    if !owner.is_scoped() && (is_document || !owner.is_of(cx, document)) {
        return cx.throw("NotSupportedError", "The registry of a window is only for what is in it");
    }
    if (is_document || is_shadow) && of(cx, root).is_none() {
        cx.world.document.borrow_mut().set_registry(root, owner.registry());
    }
    for node in elements {
        if of(cx, node).is_none() {
            cx.world.document.borrow_mut().set_registry(node, owner.registry());
            note(cx, node);
        }
        if owner.is_of(cx, node) {
            try_upgrade(cx, node);
        }
    }
    Ok(Value::Undefined)
}

/// Remembers in which document an element is that has a registry of a script.
pub fn note(cx: &Cx, node: NodeId) {
    let registries = &cx.world.reactions.registries;
    if registries.all.borrow().is_empty() {
        return;
    }
    let tree = cx.world.document.borrow();
    if let Registry::Scoped(number) = tree.registry(node)
        && let Some(scoped) = registries.all.borrow().get(&number)
    {
        let document = tree.owner(node);
        let mut documents = scoped.documents.borrow_mut();
        if !documents.contains(&document) {
            documents.push(document);
        }
    }
}

/// Runs a constructor for an element that has this registry.
pub fn run(cx: &mut Cx, constructor: Value, owner: Option<Owner>) -> JsResult {
    let world = cx.world.clone();
    let active = &world.reactions.registries.active;
    active.borrow_mut().push((constructor, owner));
    let result = cx.vm.construct_object(constructor, &[]);
    active.borrow_mut().pop();
    result
}

/// The registry that a constructor is about, if it runs for an element.
pub fn active(cx: &Cx, constructor: Value) -> Option<Owner> {
    let active = cx.world.reactions.registries.active.borrow();
    active.iter().rev().find(|(own, _)| *own == constructor)?.1.clone()
}

/// A node got into another document:
/// <https://dom.spec.whatwg.org/#concept-node-adopt>
pub fn adopted(cx: &Cx, node: NodeId, old: NodeId) {
    if !cx.world.document.borrow().has_registries() {
        return;
    }
    let had_window = cx.world.window_for(old).is_some();
    let mut tree = cx.world.document.borrow_mut();
    let registry = match tree.registry(node) {
        Registry::None { kept: true } | Registry::Scoped(_) => return,
        Registry::Global if had_window => return,
        _ => match tree.parent(node) {
            Some(parent) if !matches!(tree.data(parent), Some(NodeData::Fragment)) => {
                match tree.registry(parent) {
                    Registry::Global => Registry::Global,
                    _ => Registry::None { kept: false },
                }
            }
            _ => Registry::Global,
        },
    };
    if matches!(tree.data(node), Some(NodeData::Element(_) | NodeData::ShadowRoot { .. })) {
        tree.set_registry(node, registry);
    }
}

/// Gives a copy its registry. Elements without one get the `fallback`:
/// <https://dom.spec.whatwg.org/#concept-node-clone-single>
pub fn cloned(cx: &Cx, node: NodeId, copy: NodeId, fallback: Option<Registry>) {
    let is_shadow = {
        let tree = cx.world.document.borrow();
        let is_shadow = match tree.data(node) {
            Some(NodeData::Element(_)) => false,
            Some(NodeData::ShadowRoot { .. } | NodeData::Document(_)) => true,
            _ => return,
        };
        let is_simple = tree.owner(node) == tree.owner(copy) || fallback == Some(Registry::Global);
        if !tree.has_registries() && !is_shadow && is_simple {
            return;
        }
        is_shadow
    };
    let registry = cx.world.document.borrow().registry(node);
    let registry = match registry {
        Registry::None { kept: true } | Registry::Scoped(_) => registry,
        Registry::Global if cx.world.window_for(node).is_some() => Registry::Global,
        _ => fallback.filter(|_| !is_shadow).unwrap_or_else(|| none(cx, copy)),
    };
    cx.world.document.borrow_mut().set_registry(copy, registry);
}

/// Gives what was parsed as if it were in `context` the registry of that.
/// Declared shadow trees do not get it, and neither does what is in templates.
pub fn parsed(cx: &Cx, context: NodeId, fragment: NodeId) {
    let mut tree = cx.world.document.borrow_mut();
    let registry = match tree.registry(context) {
        Registry::Global => return,
        Registry::None { .. } => Registry::None { kept: false },
        registry => registry,
    };
    let nodes: Vec<NodeId> = tree.descendants(fragment).collect();
    for node in nodes {
        if tree.element(node).is_some() && tree.registry(node) == Registry::Global {
            tree.set_registry(node, registry);
        }
    }
}

/// Whether markup says that a node has another registry than what is around it:
/// <https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm>
pub fn is_boundary(cx: &Cx, node: NodeId) -> bool {
    let tree = cx.world.document.borrow();
    if !tree.has_registries() {
        return false;
    }
    let has_window = cx.world.window_for(node).is_some();
    let kind = |node| match tree.registry(node) {
        Registry::Global if has_window => Registry::Global,
        Registry::Scoped(number) => Registry::Scoped(number),
        _ => Registry::None { kept: false },
    };
    let (own, document) = (kind(node), tree.owner(node));
    let Some(element) = tree.element(node) else {
        return own != kind(document) || matches!(own, Registry::Scoped(_));
    };
    let parent = tree.parent(node).filter(|n| !matches!(tree.data(*n), Some(NodeData::Fragment)));
    element.namespace == Namespace::Html
        && own != Registry::Global
        && own != kind(parent.unwrap_or(document))
        && element.attr("customelementregistry").is_none()
}
