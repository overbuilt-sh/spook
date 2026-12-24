//! <https://dom.spec.whatwg.org/#interface-element>

use super::{attr, collection, mutation, names, parent_node, shadow};
use crate::html::trusted_types;
use crate::webidl::Member::{Attr, Get, Handler, Method, Reflect};
use crate::webidl::Reflect::{Elements, NullableStr, Str};
use crate::webidl::{self, Cx, Interface, interface};
use spook_css::SelectorTree;
use spook_dom::{Attribute, Namespace, NodeData, NodeId};
use spook_js::{JsResult, Value};

pub const ELEMENT: Interface = interface("Element")
    .extends("Node")
    .members(&[
        Get("namespaceURI", |cx| {
            let uri = with(cx, |e| e.namespace.uri().map(str::to_owned))?;
            cx.nullable(uri.as_deref())
        }),
        Get("prefix", |cx| {
            let prefix = with(cx, |e| e.prefix.clone())?;
            cx.nullable(prefix.as_deref())
        }),
        Get("localName", |cx| {
            let name = with(cx, |e| e.name.clone())?;
            cx.new_string(&name)
        }),
        Get("tagName", |cx| {
            let node = cx.this_node()?;
            let name = super::node::tag_name(&cx.world.document.borrow(), node);
            cx.new_string(&name)
        }),
        Reflect("id", "id", Str),
        Reflect("className", "class", Str),
        Reflect("slot", "slot", Str),
        Attr(
            "classList",
            |cx| super::token_list::for_attribute(cx, "classList", "class"),
            |cx| {
                let (node, value) = (cx.this_node()?, cx.string(0)?);
                mutation::set_attr(cx, node, "class", &value);
                Ok(Value::Undefined)
            },
        ),
        Method("hasAttributes", 0, |cx| Ok(with(cx, |e| !e.attributes.is_empty())?.into())),
        Get("attributes", |cx| cx.cached("attributes", attr::map)),
        Method("getAttributeNames", 0, |cx| {
            let names = with(cx, |e| e.attributes.iter().map(|a| a.name.clone()).collect::<Vec<_>>())?;
            let names = names.iter().map(|name| cx.vm.new_string(name)).collect();
            Ok(cx.vm.new_array(names).into())
        }),
        Method("getAttribute", 1, |cx| {
            let (node, name) = (cx.this_node()?, cx.string(0)?);
            let found = attr::find(cx, node, &name);
            cx.nullable(found.as_ref().map(|a| a.value.as_str()))
        }),
        Method("getAttributeNS", 2, |cx| {
            let (node, namespace, local) = (cx.this_node()?, namespace(cx)?, cx.string(1)?);
            let value = mutation::attribute(cx, node, namespace.as_deref(), &local);
            cx.nullable(value.as_deref())
        }),
        Method("setAttribute", 2, |cx| {
            let (node, name) = (cx.this_node()?, cx.string(0)?);
            let value = trusted_types::given(cx, cx.arg(1))?;
            if !names::is_attribute_name(&name) {
                return cx.throw("InvalidCharacterError", &format!("'{name}' is not a valid attribute name"));
            }
            let name = qualified(cx, node, name);
            let value = trusted_types::attribute(cx, node, None, &name, value)?;
            set(cx, node, &name, &value);
            Ok(Value::Undefined)
        }),
        Method("setAttributeNS", 3, |cx| {
            let (node, namespace) = (cx.this_node()?, cx.nullable_string(0)?);
            let name = cx.string(1)?;
            let value = trusted_types::given(cx, cx.arg(2))?;
            let (namespace, ..) = names::extract(cx, namespace, &name, false)?;
            let local = name.split_once(':').map_or(name.as_str(), |(_, local)| local);
            let space = namespace.as_deref();
            let value = trusted_types::attribute(cx, node, space, local, value)?;
            mutation::set_attribute(
                cx,
                node,
                Attribute { name, value, namespace: namespace.map(|n| n.as_str().into()) },
            );
            Ok(Value::Undefined)
        }),
        Method("removeAttribute", 1, |cx| {
            let (node, name) = (cx.this_node()?, cx.string(0)?);
            if let Some(found) = attr::find(cx, node, &name) {
                mutation::remove_attribute(cx, node, found.namespace.as_deref(), found.local_name());
            }
            Ok(Value::Undefined)
        }),
        Method("removeAttributeNS", 2, |cx| {
            let (node, namespace, local) = (cx.this_node()?, namespace(cx)?, cx.string(1)?);
            mutation::remove_attribute(cx, node, namespace.as_deref(), &local);
            Ok(Value::Undefined)
        }),
        Method("toggleAttribute", 1, |cx| {
            let (node, name) = (cx.this_node()?, cx.string(0)?);
            if !names::is_attribute_name(&name) {
                return cx.throw("InvalidCharacterError", &format!("'{name}' is not a valid attribute name"));
            }
            let force = cx.has(1).then(|| cx.bool(1));
            match (attr::find(cx, node, &name), force) {
                (None, None | Some(true)) => {
                    set(cx, node, &name, "");
                    Ok(Value::TRUE)
                }
                (None, Some(false)) => Ok(Value::FALSE),
                (Some(_), Some(true)) => Ok(Value::TRUE),
                (Some(found), _) => {
                    mutation::remove_attribute(cx, node, found.namespace.as_deref(), found.local_name());
                    Ok(Value::FALSE)
                }
            }
        }),
        Method("hasAttribute", 1, |cx| {
            let (node, name) = (cx.this_node()?, cx.string(0)?);
            Ok(attr::find(cx, node, &name).is_some().into())
        }),
        Method("hasAttributeNS", 2, |cx| {
            let (node, namespace, local) = (cx.this_node()?, namespace(cx)?, cx.string(1)?);
            Ok(mutation::attribute(cx, node, namespace.as_deref(), &local).is_some().into())
        }),
        Method("getAttributeNode", 1, |cx| {
            let (node, name) = (cx.this_node()?, cx.string(0)?);
            attr::get(cx, node, &name)
        }),
        Method("getAttributeNodeNS", 2, |cx| {
            let (node, namespace, local) = (cx.this_node()?, namespace(cx)?, cx.string(1)?);
            attr::get_ns(cx, node, namespace, &local)
        }),
        Method("setAttributeNode", 1, |cx| {
            let node = cx.this_node()?;
            attr::set(cx, node)
        }),
        Method("setAttributeNodeNS", 1, |cx| {
            let node = cx.this_node()?;
            attr::set(cx, node)
        }),
        Method("removeAttributeNode", 1, |cx| {
            let node = cx.this_node()?;
            cx.node(0)?;
            attr::remove(cx, node, cx.arg(0))
        }),
        Method("attachShadow", 1, shadow::attach),
        Get("shadowRoot", |cx| {
            let node = cx.this_node()?;
            let root = {
                let document = cx.world.document.borrow();
                document.shadow_root(node).filter(|root| {
                    matches!(document.data(*root), Some(NodeData::ShadowRoot { options, .. }) if options.open)
                })
            };
            cx.wrap_opt(root)
        }),
        Get("assignedSlot", |cx| {
            let node = cx.this_node()?;
            let slot = shadow::assigned_slot(cx, node, true);
            cx.wrap_opt(slot)
        }),
        Method("closest", 1, |cx| {
            let node = cx.this_node()?;
            let list = parent_node::selectors(cx)?;
            let found = {
                let document = cx.world.document.borrow();
                let tree = SelectorTree::scoped(&document, node);
                std::iter::once(node).chain(document.ancestors(node)).find(|n| list.matches(&tree, *n))
            };
            cx.wrap_opt(found)
        }),
        Method("matches", 1, matches),
        Method("webkitMatchesSelector", 1, matches),
        Method("getElementsByTagName", 1, by_tag_name),
        Method("getElementsByTagNameNS", 2, by_tag_name_ns),
        Method("getElementsByClassName", 1, by_class_name),
        Method("insertAdjacentElement", 2, |cx| {
            let (node, place, new) = (cx.this_node()?, cx.string(0)?, cx.node(1)?);
            if cx.world.document.borrow().element(new).is_none() {
                return cx.type_error("The argument is not an Element");
            }
            let inserted = insert_adjacent(cx, node, &place, new)?;
            Ok(if inserted { cx.arg(1) } else { Value::Null })
        }),
        Method("insertAdjacentText", 2, |cx| {
            let (node, place, text) = (cx.this_node()?, cx.string(0)?, cx.string(1)?);
            let text = mutation::create_in(cx, node, NodeData::Text(text));
            insert_adjacent(cx, node, &place, text)?;
            Ok(Value::Undefined)
        }),
        Handler("onfullscreenchange"),
        Handler("onfullscreenerror"),
        // ARIA
        Reflect("role", "role", NullableStr),
        Reflect("ariaAtomic", "aria-atomic", NullableStr),
        Reflect("ariaAutoComplete", "aria-autocomplete", NullableStr),
        Reflect("ariaBusy", "aria-busy", NullableStr),
        Reflect("ariaChecked", "aria-checked", NullableStr),
        Reflect("ariaColCount", "aria-colcount", NullableStr),
        Reflect("ariaColIndex", "aria-colindex", NullableStr),
        Reflect("ariaColSpan", "aria-colspan", NullableStr),
        Reflect("ariaActiveDescendantElement", "aria-activedescendant", webidl::Reflect::Element),
        Reflect("ariaActionsElements", "aria-actions", Elements),
        Reflect("ariaControlsElements", "aria-controls", Elements),
        Reflect("ariaDescribedByElements", "aria-describedby", Elements),
        Reflect("ariaDetailsElements", "aria-details", Elements),
        Reflect("ariaErrorMessageElements", "aria-errormessage", Elements),
        Reflect("ariaFlowToElements", "aria-flowto", Elements),
        Reflect("ariaLabelledByElements", "aria-labelledby", Elements),
        Reflect("ariaOwnsElements", "aria-owns", Elements),
        Reflect("ariaCurrent", "aria-current", NullableStr),
        Reflect("ariaDescription", "aria-description", NullableStr),
        Reflect("ariaDisabled", "aria-disabled", NullableStr),
        Reflect("ariaExpanded", "aria-expanded", NullableStr),
        Reflect("ariaHasPopup", "aria-haspopup", NullableStr),
        Reflect("ariaHidden", "aria-hidden", NullableStr),
        Reflect("ariaInvalid", "aria-invalid", NullableStr),
        Reflect("ariaKeyShortcuts", "aria-keyshortcuts", NullableStr),
        Reflect("ariaLabel", "aria-label", NullableStr),
        Reflect("ariaLevel", "aria-level", NullableStr),
        Reflect("ariaLive", "aria-live", NullableStr),
        Reflect("ariaModal", "aria-modal", NullableStr),
        Reflect("ariaMultiLine", "aria-multiline", NullableStr),
        Reflect("ariaMultiSelectable", "aria-multiselectable", NullableStr),
        Reflect("ariaOrientation", "aria-orientation", NullableStr),
        Reflect("ariaPlaceholder", "aria-placeholder", NullableStr),
        Reflect("ariaPosInSet", "aria-posinset", NullableStr),
        Reflect("ariaPressed", "aria-pressed", NullableStr),
        Reflect("ariaReadOnly", "aria-readonly", NullableStr),
        Reflect("ariaRequired", "aria-required", NullableStr),
        Reflect("ariaRoleDescription", "aria-roledescription", NullableStr),
        Reflect("ariaRowCount", "aria-rowcount", NullableStr),
        Reflect("ariaRowIndex", "aria-rowindex", NullableStr),
        Reflect("ariaRowSpan", "aria-rowspan", NullableStr),
        Reflect("ariaSelected", "aria-selected", NullableStr),
        Reflect("ariaSetSize", "aria-setsize", NullableStr),
        Reflect("ariaSort", "aria-sort", NullableStr),
        Reflect("ariaValueMax", "aria-valuemax", NullableStr),
        Reflect("ariaValueMin", "aria-valuemin", NullableStr),
        Reflect("ariaValueNow", "aria-valuenow", NullableStr),
        Reflect("ariaValueText", "aria-valuetext", NullableStr),
    ])
    .mixins(&[
        parent_node::PARENT_NODE,
        parent_node::CHILD_NODE,
        parent_node::SIBLINGS,
        crate::html::parsing::ELEMENT_MARKUP,
        crate::cssom::view::ELEMENT_GEOMETRY,
        crate::animations::ANIMATABLE,
    ])
    .unscopable(parent_node::ELEMENT_UNSCOPABLE);

/// Reads something from this element.
pub fn with<T>(cx: &mut Cx, read: impl FnOnce(&spook_dom::Element) -> T) -> JsResult<T> {
    let node = cx.this_node()?;
    let result = cx.world.document.borrow().element(node).map(read);
    match result {
        Some(result) => Ok(result),
        None => cx.type_error("Illegal invocation"),
    }
}

fn namespace(cx: &mut Cx) -> JsResult<Option<String>> {
    Ok(cx.nullable_string(0)?.filter(|n| !n.is_empty()))
}

/// Sets an attribute by its qualified name.
/// The name that an attribute gets, as HTML does not know upper case.
fn qualified(cx: &Cx, node: NodeId, name: String) -> String {
    let is_html = {
        let document = cx.world.document.borrow();
        document.element(node).is_some_and(|e| e.namespace == Namespace::Html) && !document.kind(node).xml
    };
    if is_html { name.to_ascii_lowercase() } else { name }
}

fn set(cx: &mut Cx, node: NodeId, name: &str, value: &str) {
    match attr::find(cx, node, name) {
        Some(found) => mutation::set_attribute(cx, node, Attribute { value: value.to_owned(), ..found }),
        None => {
            let name = qualified(cx, node, name.to_owned());
            mutation::set_attribute(cx, node, Attribute::new(name, value));
        }
    }
}

fn matches(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let list = parent_node::selectors(cx)?;
    let document = cx.world.document.borrow();
    Ok(list.matches(&SelectorTree::scoped(&document, node), node).into())
}

pub fn by_tag_name(cx: &mut Cx) -> JsResult {
    let (node, name) = (cx.this_node()?, cx.string(0)?);
    collection::by_tag_name(cx, node, name)
}

pub fn by_tag_name_ns(cx: &mut Cx) -> JsResult {
    let (node, namespace, local) = (cx.this_node()?, cx.nullable_string(0)?, cx.string(1)?);
    collection::by_tag_name_ns(cx, node, namespace, local)
}

pub fn by_class_name(cx: &mut Cx) -> JsResult {
    let (node, names) = (cx.this_node()?, cx.string(0)?);
    collection::by_class_name(cx, node, &names)
}

/// <https://dom.spec.whatwg.org/#insert-adjacent>
fn insert_adjacent(cx: &mut Cx, node: NodeId, place: &str, new: NodeId) -> JsResult<bool> {
    let (parent, first, next) = {
        let document = cx.world.document.borrow();
        (document.parent(node), document.first_child(node), document.next_sibling(node))
    };
    let (parent, before) = match place.to_ascii_lowercase().as_str() {
        "beforebegin" => (parent, Some(node)),
        "afterbegin" => (Some(node), first),
        "beforeend" => (Some(node), None),
        "afterend" => (parent, next),
        _ => return cx.throw("SyntaxError", "There is no such position"),
    };
    let Some(parent) = parent else { return Ok(false) };
    mutation::pre_insert(cx, parent, new, before)?;
    Ok(true)
}
