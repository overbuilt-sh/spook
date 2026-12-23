//! <https://dom.spec.whatwg.org/#old-style-collections>

use crate::webidl::Member::{ArrayLike, Get, IterableList, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_dom::{Document, Namespace, NodeId};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::RefCell;
use std::rc::Rc;

pub const NODE_LIST: Interface = interface("NodeList").class(|| Rc::new(Indexed)).members(&[
    Get("length", length),
    Method("item", 1, item),
    ArrayLike,
    IterableList,
]);

pub const RADIO_NODE_LIST: Interface =
    interface("RadioNodeList").extends("NodeList").members(&[crate::webidl::Member::Attr(
        "value",
        |cx| {
            let nodes = nodes(cx)?;
            let checked = nodes.iter().copied().find(|n| {
                let document = cx.world.document.borrow();
                document.element(*n).is_some_and(|e| e.input_type() == "radio" && e.is_checked())
            });
            let value = checked.map(|n| super::mutation::attr(cx, n, "value").unwrap_or("on".to_owned()));
            cx.new_string(value.as_deref().unwrap_or(""))
        },
        |cx| {
            let value = cx.string(0)?;
            for node in nodes(cx)?.iter().copied() {
                let is_radio =
                    cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "radio");
                if is_radio && super::mutation::attr(cx, node, "value").as_deref().unwrap_or("on") == value {
                    crate::html::forms::set_checked(cx, node, true);
                    break;
                }
            }
            Ok(Value::Undefined)
        },
    )]);

pub const HTML_COLLECTION: Interface = interface("HTMLCollection").class(|| Rc::new(Indexed)).members(&[
    Get("length", length),
    Method("item", 1, item),
    Method("namedItem", 1, |cx| {
        let name = cx.string(0)?;
        let found = named(cx, &name)?;
        cx.wrap_opt(found)
    }),
    ArrayLike,
]);

pub const FORM_CONTROLS: Interface = interface("HTMLFormControlsCollection")
    .extends("HTMLCollection")
    .members(&[Method("namedItem", 1, |cx| {
        let name = cx.string(0)?;
        let found = controls_named(cx, &name)?;
        Ok(found.unwrap_or(Value::Null))
    })]);

pub const OPTIONS: Interface = interface("HTMLOptionsCollection").extends("HTMLCollection").members(&[
    crate::webidl::Member::Attr("length", length, crate::html::forms::set_options_length),
    Method("add", 1, crate::html::forms::add_option),
    Method("remove", 1, crate::html::forms::remove_option),
    crate::webidl::Member::Attr(
        "selectedIndex",
        crate::html::forms::options_selected_index,
        crate::html::forms::set_options_selected_index,
    ),
]);

/// The object that another one belongs to.
pub struct Owner(pub Value);

impl State for Owner {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

type Filter = dyn Fn(&Document, NodeId) -> bool;

/// Where a collection finds its nodes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Below,
    Children,
    /// In the whole tree that the root is in.
    Tree,
}

/// Nodes from a list, or those below a node that something is true for.
pub struct Collection {
    /// The object of the node to look below, or of each node of a list.
    objects: Vec<Value>,
    root: Option<NodeId>,
    look: Look,
    filter: Box<Filter>,
    /// The nodes, and the document's version when they were looked for.
    cache: RefCell<(u64, Rc<Vec<NodeId>>)>,
}

impl State for Collection {
    fn trace(&self, tracer: &mut Tracer) {
        self.objects.iter().for_each(|o| tracer.value(*o));
    }
}

/// A collection that follows changes of the tree below `root`.
pub fn live(
    cx: &mut Cx,
    interface: &str,
    root: NodeId,
    children: bool,
    filter: impl Fn(&Document, NodeId) -> bool + 'static,
) -> JsResult {
    let look = if children { Look::Children } else { Look::Below };
    live_from(cx, interface, root, look, filter)
}

/// A collection of what is in the same tree as `node`.
pub fn live_in_tree(
    cx: &mut Cx,
    interface: &str,
    node: NodeId,
    filter: impl Fn(&Document, NodeId) -> bool + 'static,
) -> JsResult {
    live_from(cx, interface, node, Look::Tree, filter)
}

fn live_from(
    cx: &mut Cx,
    interface: &str,
    root: NodeId,
    look: Look,
    filter: impl Fn(&Document, NodeId) -> bool + 'static,
) -> JsResult {
    let object = cx.wrap(root)?;
    let state = Collection {
        objects: vec![object],
        root: Some(root),
        look,
        filter: Box::new(filter),
        cache: RefCell::new((u64::MAX, Rc::default())),
    };
    cx.create(interface, state)
}

pub fn list(cx: &mut Cx, nodes: Vec<NodeId>) -> JsResult {
    let objects = nodes.iter().map(|n| cx.wrap(*n)).collect::<JsResult<Vec<_>>>()?;
    let state = Collection {
        objects,
        root: None,
        look: Look::Below,
        filter: Box::new(|_, _| true),
        cache: RefCell::new((u64::MAX, Rc::new(nodes))),
    };
    cx.create("NodeList", state)
}

pub fn child_nodes(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    live(cx, "NodeList", node, true, |_, _| true)
}

pub fn is_element(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some()
}

/// <https://dom.spec.whatwg.org/#concept-getelementsbytagname>
pub fn by_tag_name(cx: &mut Cx, root: NodeId, name: String) -> JsResult {
    let lower = name.to_ascii_lowercase();
    let is_html_document = !cx.world.document.borrow().kind(root).xml;
    live(cx, "HTMLCollection", root, false, move |document, node| {
        let Some(element) = document.element(node) else { return false };
        let wanted = if is_html_document && element.namespace == Namespace::Html { &lower } else { &name };
        name == "*"
            || match &element.prefix {
                None => element.name == *wanted,
                Some(_) => element.qualified_name() == *wanted,
            }
    })
}

pub fn by_tag_name_ns(cx: &mut Cx, root: NodeId, namespace: Option<String>, local: String) -> JsResult {
    let namespace = namespace.filter(|n| !n.is_empty());
    live(cx, "HTMLCollection", root, false, move |document, node| {
        document.element(node).is_some_and(|e| {
            (namespace.as_deref() == Some("*") || e.namespace.uri() == namespace.as_deref())
                && (local == "*" || e.name == local)
        })
    })
}

pub fn by_class_name(cx: &mut Cx, root: NodeId, names: &str) -> JsResult {
    let classes: Vec<String> = names.split_ascii_whitespace().map(str::to_owned).collect();
    let quirks = cx.world.document.borrow().kind(root).mode == spook_dom::Mode::Quirks;
    live(cx, "HTMLCollection", root, false, move |document, node| {
        let Some(element) = document.element(node) else { return false };
        let has = |wanted: &String| {
            element.classes().any(|c| if quirks { c.eq_ignore_ascii_case(wanted) } else { c == wanted })
        };
        !classes.is_empty() && classes.iter().all(has)
    })
}

pub fn nodes(cx: &mut Cx) -> JsResult<Rc<Vec<NodeId>>> {
    let state = cx.state::<Collection>()?;
    let Some(root) = state.root else { return Ok(state.cache.borrow().1.clone()) };
    let document = cx.world.document.borrow();
    let mut cache = state.cache.borrow_mut();
    if cache.0 != document.version() {
        let fits = |n: &NodeId| (state.filter)(&document, *n);
        let nodes = match state.look {
            Look::Children => document.children(root).filter(fits).collect(),
            Look::Below => document.descendants(root).filter(fits).collect(),
            Look::Tree => document.descendants(document.root_of(root)).filter(fits).collect(),
        };
        *cache = (document.version(), Rc::new(nodes));
    }
    Ok(cache.1.clone())
}

/// The node whose children or descendants a live collection has.
pub fn root(cx: &mut Cx) -> JsResult<Option<NodeId>> {
    Ok(cx.state::<Collection>()?.root)
}

fn length(cx: &mut Cx) -> JsResult {
    Ok((nodes(cx)?.len() as f64).into())
}

fn item(cx: &mut Cx) -> JsResult {
    let index = cx.ulong(0)?;
    let node = nodes(cx)?.get(index as usize).copied();
    cx.wrap_opt(node)
}

fn named(cx: &mut Cx, name: &str) -> JsResult<Option<NodeId>> {
    let nodes = nodes(cx)?;
    let document = cx.world.document.borrow();
    let is_named = |n: &&NodeId| {
        document.element(**n).is_some_and(|e| {
            e.attr("id") == Some(name) || (e.namespace == Namespace::Html && e.attr("name") == Some(name))
        })
    };
    Ok(nodes.iter().find(is_named).copied().filter(|_| !name.is_empty()))
}

/// One control, or a list of all with the same name.
fn controls_named(cx: &mut Cx, name: &str) -> JsResult<Option<Value>> {
    let (nodes, root) = (nodes(cx)?, root(cx)?);
    let is_named = |document: &Document, n: NodeId, name: &str| {
        document.element(n).is_some_and(|e| e.attr("id") == Some(name) || e.attr("name") == Some(name))
    };
    let matching: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        nodes.iter().copied().filter(|n| is_named(&document, *n, name)).collect()
    };
    match (matching.as_slice(), root) {
        ([], _) => Ok(None),
        _ if name.is_empty() => Ok(None),
        ([one], _) => cx.wrap(*one).map(Some),
        (_, None) => Ok(None),
        (_, Some(form)) => {
            let name = name.to_owned();
            let state = cx.state::<Collection>()?;
            let filter =
                move |document: &Document, n| (state.filter)(document, n) && is_named(document, n, &name);
            live_in_tree(cx, "RadioNodeList", form, filter).map(Some)
        }
    }
}

/// Whether an object gets a property from its prototypes. Those win over names
/// that come from the document.
pub fn is_inherited(vm: &mut Vm, object: ObjectId, key: PropertyKey) -> bool {
    vm.plain_property(object, key).is_some()
        || vm.prototype(object).is_some_and(|p| vm.has_property(p, key).unwrap_or(false))
}

pub struct Indexed;

fn context(vm: &mut Vm, object: ObjectId) -> Option<Cx<'_>> {
    let world = world_of(vm)?;
    let mut cx = Cx::new(vm, &world);
    cx.this = object.into();
    Some(cx)
}

impl Indexed {
    fn names(cx: &mut Cx) -> JsResult<bool> {
        Ok(cx.is(cx.this, "HTMLCollection"))
    }
}

impl HostClass for Indexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let Some(mut cx) = context(vm, object) else { return Ok(None) };
        if let PropertyKey::Index(index) = key {
            let node = nodes(&mut cx)?.get(index as usize).copied();
            let flags = if cx.is(cx.this, "HTMLOptionsCollection") {
                Flags::ALL
            } else {
                Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0)
            };
            return node.map(|n| Ok((cx.wrap(n)?, flags))).transpose();
        }
        if cx.vm.is_symbol(key) || !Self::names(&mut cx)? || is_inherited(cx.vm, object, key) {
            return Ok(None);
        }
        let name = cx.vm.key_name(key).to_string();
        let found = if cx.is(cx.this, "HTMLFormControlsCollection") {
            controls_named(&mut cx, &name)?
        } else {
            named(&mut cx, &name)?.map(|n| cx.wrap(n)).transpose()?
        };
        Ok(found.map(|value| (value, Flags::CONFIGURABLE)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let Some(mut cx) = context(vm, object) else { return Ok(None) };
        if let PropertyKey::Index(index) = key {
            if cx.is(cx.this, "HTMLOptionsCollection") {
                crate::html::forms::set_option(&mut cx, index, value)?;
                return Ok(Some(true));
            }
            return Ok(Some(false));
        }
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(mut cx) = context(vm, object) else { return Ok(Vec::new()) };
        let nodes = nodes(&mut cx)?;
        let mut keys: Vec<PropertyKey> = (0..nodes.len() as u32).map(PropertyKey::Index).collect();
        if Self::names(&mut cx)? {
            let names: Vec<String> = {
                let document = cx.world.document.borrow();
                let elements = nodes.iter().filter_map(|n| document.element(*n));
                let names = elements.flat_map(|e| {
                    let name = e.attr("name").filter(|_| e.namespace == Namespace::Html);
                    [e.attr("id"), name].into_iter().flatten().filter(|n| !n.is_empty()).map(str::to_owned)
                });
                names.collect()
            };
            for name in names {
                let key = cx.vm.key(&name);
                if !keys.contains(&key) && !is_inherited(cx.vm, object, key) {
                    keys.push(key);
                }
            }
        }
        Ok(keys)
    }
}
