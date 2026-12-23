//! Text that a page promises is safe, for places where it could become code:
//! <https://w3c.github.io/trusted-types/dist/spec/>

use super::policy;
use crate::dom::mutation;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_dom::{Namespace, NodeId};
use spook_js::{JsResult, Tracer, Value};
use spook_net::policies::Cause;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// What a text is safe as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Html,
    Script,
    ScriptUrl,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Html => "TrustedHTML",
            Self::Script => "TrustedScript",
            Self::ScriptUrl => "TrustedScriptURL",
        }
    }
}

struct Trusted {
    kind: Kind,
    text: Rc<str>,
}

impl State for Trusted {}

struct Policy {
    name: String,
    /// The functions for each kind, or undefined.
    makers: [Value; 3],
}

impl State for Policy {
    fn trace(&self, tracer: &mut Tracer) {
        self.makers.iter().for_each(|maker| tracer.value(*maker));
    }
}

/// The policies that a window has made.
#[derive(Default)]
pub struct Types {
    names: RefCell<Vec<String>>,
    /// The one that is asked about plain text.
    default: Cell<Value>,
}

impl Types {
    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.default.get());
    }
}

/// An argument that may be trusted, or plain text.
pub struct Given {
    pub text: String,
    pub kind: Option<Kind>,
}

impl From<String> for Given {
    fn from(text: String) -> Self {
        Self { text, kind: None }
    }
}

fn trusted(cx: &Cx, value: Value) -> Option<Rc<Trusted>> {
    matches!(value, Value::Object(_)).then(|| cx.state_of::<Trusted>(value)).flatten()
}

pub fn given(cx: &mut Cx, value: Value) -> JsResult<Given> {
    match trusted(cx, value) {
        Some(trusted) => Ok(Given { text: trusted.text.to_string(), kind: Some(trusted.kind) }),
        None => cx.text(value).map(Given::from),
    }
}

/// The text of a trusted script.
pub fn script(cx: &Cx, value: Value) -> Option<Rc<str>> {
    trusted(cx, value).filter(|trusted| trusted.kind == Kind::Script).map(|trusted| trusted.text.clone())
}

/// The text to use in a place that could make code of it, for the window
/// around a node or the one that runs:
/// <https://w3c.github.io/trusted-types/dist/spec/#get-trusted-type-compliant-string>
pub fn check(cx: &mut Cx, node: Option<NodeId>, kind: Kind, given: Given, sink: &str) -> JsResult<String> {
    if given.kind == Some(kind) {
        return Ok(given.text);
    }
    let window = node.and_then(|node| cx.world.window_for(node)).unwrap_or_else(|| cx.window());
    let policies = cx.world.info(window.document.get()).policies();
    if !policies.has_csp() || !policies.requires_trusted_types() {
        return Ok(given.text);
    }
    match convert(cx, &window, kind, &given.text, sink)? {
        Some(text) => Ok(text),
        None if policies.allows_sink(sink, &given.text, &policy::cause(cx, None)) => Ok(given.text),
        None => cx.type_error(&format!("The policy of this page wants a {} here", kind.name())),
    }
}

/// `check` for an argument.
pub fn argument(cx: &mut Cx, node: Option<NodeId>, kind: Kind, index: usize, sink: &str) -> JsResult<String> {
    let given = given(cx, cx.arg(index))?;
    check(cx, node, kind, given, sink)
}

/// `argument` where null is an empty text.
pub fn argument_or_empty(cx: &mut Cx, node: Option<NodeId>, kind: Kind, sink: &str) -> JsResult<String> {
    let given = if cx.arg(0) == Value::Null { String::new().into() } else { given(cx, cx.arg(0))? };
    check(cx, node, kind, given, sink)
}

/// What the default policy makes of a text:
/// <https://w3c.github.io/trusted-types/dist/spec/#process-value-with-a-default-policy>
fn convert(cx: &mut Cx, window: &Window, kind: Kind, text: &str, sink: &str) -> JsResult<Option<String>> {
    let Some(policy) = cx.state_of::<Policy>(window.types.default.get()) else { return Ok(None) };
    let maker = policy.makers[kind as usize];
    if maker.is_undefined() {
        return Ok(None);
    }
    let arguments = [text, kind.name(), sink].map(|text| cx.vm.new_string(text));
    cx.hold(&arguments);
    let made = cx.vm.call(maker, Value::Undefined, &arguments)?;
    if made.is_nullish() { Ok(None) } else { cx.text(made).map(Some) }
}

/// The address to go to instead of one that is code, if any:
/// <https://w3c.github.io/trusted-types/dist/spec/#require-trusted-types-for-pre-navigation-check>
pub fn check_address(cx: &mut Cx, window: &Window, url: Url, cause: &Cause) -> Option<Url> {
    let policies = cx.world.info(window.document.get()).policies();
    if !policies.has_csp() || !policies.requires_trusted_types() {
        return Some(url);
    }
    const SINK: &str = "Location href";
    let source = url.as_str().strip_prefix("javascript:").unwrap_or("");
    // What goes wrong in the default policy only means that it has no answer.
    let made = convert(cx, window, Kind::Script, source, SINK).ok().flatten();
    if let Some(url) = made.and_then(|text| Url::parse(&format!("javascript:{text}")).ok()) {
        return Some(url);
    }
    policies.allows_sink(SINK, source, cause).then_some(url)
}

// Attributes.

/// What an attribute wants, and the name of the place:
/// <https://w3c.github.io/trusted-types/dist/spec/#get-trusted-type-data-for-attribute>
fn attribute_kind(
    space: &Namespace,
    element: &str,
    attribute_space: Option<&str>,
    name: &str,
) -> Option<(Kind, String)> {
    let is_handler = |kind: &str| {
        super::handlers::is_handler(kind) || matches!(kind, "fullscreenchange" | "fullscreenerror")
    };
    let is_known = matches!(space, Namespace::Html | Namespace::Svg | Namespace::MathMl);
    if is_known && attribute_space.is_none() && name.strip_prefix("on").is_some_and(is_handler) {
        return Some((Kind::Script, format!("Element {name}")));
    }
    let (kind, sink) = match (space, element, attribute_space, name) {
        (Namespace::Html, "iframe", None, "srcdoc") => (Kind::Html, "HTMLIFrameElement srcdoc"),
        (Namespace::Html, "script", None, "src") => (Kind::ScriptUrl, "HTMLScriptElement src"),
        (Namespace::Svg, "script", None | Some("http://www.w3.org/1999/xlink"), "href") => {
            (Kind::ScriptUrl, "SVGScriptElement href")
        }
        _ => return None,
    };
    Some((kind, sink.to_owned()))
}

/// The value to give an attribute:
/// <https://w3c.github.io/trusted-types/dist/spec/#get-trusted-types-compliant-attribute-value>
pub fn attribute(
    cx: &mut Cx,
    node: NodeId,
    space: Option<&str>,
    name: &str,
    given: Given,
) -> JsResult<String> {
    let wanted = {
        let document = cx.world.document.borrow();
        document.element(node).and_then(|e| attribute_kind(&e.namespace, &e.name, space, name))
    };
    match wanted {
        Some((kind, sink)) => check(cx, Some(node), kind, given, &sink),
        None => Ok(given.text),
    }
}

// Scripts.

/// Remembers a text that a script may have, before it gets that.
pub fn trust_script(cx: &Cx, node: NodeId, text: &str) {
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().trusted_text = Some(text.into());
    }
}

/// What a script that is about to run may say, if anything:
/// <https://w3c.github.io/trusted-types/dist/spec/#prepare-the-script-text>
pub fn script_text(cx: &mut Cx, node: NodeId, text: String, is_from_parser: bool) -> Option<String> {
    let policies = cx.world.info(node).policies();
    if !policies.has_csp() || !policies.requires_trusted_types() {
        return Some(text);
    }
    let known = {
        let document = cx.world.document.borrow();
        let extra = document.element(node).and_then(|element| element.extra.as_deref());
        extra.and_then(|extra| extra.trusted_text.clone())
    };
    if known.is_none() && is_from_parser {
        trust_script(cx, node, &text);
        return Some(text);
    }
    if *known.unwrap_or_default() == *text {
        return Some(text);
    }
    let is_svg = super::script::is_svg(cx, node);
    let sink = if is_svg { "SVGScriptElement text" } else { "HTMLScriptElement text" };
    let checked = check(cx, Some(node), Kind::Script, text.into(), sink).ok()?;
    trust_script(cx, node, &checked);
    Some(checked)
}

pub fn set_script_text(cx: &mut Cx, name: &str) -> JsResult {
    let node = cx.this_node()?;
    let sink = format!("HTMLScriptElement {name}");
    let text = if name == "text" {
        argument(cx, Some(node), Kind::Script, 0, &sink)?
    } else {
        argument_or_empty(cx, Some(node), Kind::Script, &sink)?
    };
    trust_script(cx, node, &text);
    mutation::set_text_content(cx, node, &text);
    Ok(Value::Undefined)
}

// Interfaces.

pub fn factory(cx: &mut Cx) -> JsResult {
    cx.cached("trustedTypes", |cx| cx.create("TrustedTypePolicyFactory", ()))
}

fn new(cx: &mut Cx, kind: Kind, text: &str) -> JsResult {
    cx.create(kind.name(), Trusted { kind, text: text.into() })
}

fn text(cx: &mut Cx) -> JsResult {
    let text = cx.state::<Trusted>()?.text.clone();
    cx.new_string(&text)
}

pub const HTML: Interface =
    interface("TrustedHTML").everywhere().members(&[Method("toString", 0, text), Method("toJSON", 0, text)]);
pub const SCRIPT: Interface = interface("TrustedScript")
    .everywhere()
    .members(&[Method("toString", 0, text), Method("toJSON", 0, text)]);
pub const SCRIPT_URL: Interface = interface("TrustedScriptURL")
    .everywhere()
    .members(&[Method("toString", 0, text), Method("toJSON", 0, text)]);

fn make(cx: &mut Cx, kind: Kind) -> JsResult {
    let policy = cx.state::<Policy>()?;
    let input = cx.string(0)?;
    let mut arguments = cx.args();
    arguments[0] = cx.vm.new_string(&input);
    cx.hold(&arguments);
    let maker = policy.makers[kind as usize];
    if maker.is_undefined() {
        return cx.type_error(&format!("The policy '{}' does not make {}", policy.name, kind.name()));
    }
    let made = cx.vm.call(maker, Value::Undefined, &arguments)?;
    let text = if made.is_nullish() { String::new() } else { cx.text(made)? };
    new(cx, kind, &text)
}

pub const POLICY: Interface = interface("TrustedTypePolicy").everywhere().members(&[
    Get("name", |cx| {
        let policy = cx.state::<Policy>()?;
        cx.new_string(&policy.name)
    }),
    Method("createHTML", 1, |cx| make(cx, Kind::Html)),
    Method("createScript", 1, |cx| make(cx, Kind::Script)),
    Method("createScriptURL", 1, |cx| make(cx, Kind::ScriptUrl)),
]);

fn is(cx: &mut Cx, kind: Kind) -> JsResult {
    Ok(trusted(cx, cx.arg(0)).is_some_and(|trusted| trusted.kind == kind).into())
}

/// <https://w3c.github.io/trusted-types/dist/spec/#create-trusted-type-policy-algorithm>
fn create_policy(cx: &mut Cx) -> JsResult {
    let (name, options) = (cx.string(0)?, cx.dict(1)?);
    let mut makers = [Value::Undefined; 3];
    for (maker, key) in makers.iter_mut().zip(["createHTML", "createScript", "createScriptURL"]) {
        if let Some(function) = cx.member(options, key)? {
            if !cx.vm.is_function(function) {
                return cx.type_error(&format!("'{key}' is not a function"));
            }
            *maker = function;
        }
    }
    cx.hold(&makers);
    let window = cx.window();
    let policies = cx.world.info(window.document.get()).policies();
    let is_known = window.types.names.borrow().contains(&name);
    if !policies.allows_policy_name(&name, is_known, &policy::cause(cx, None)) {
        return cx.type_error(&format!("The policy of this page does not allow one named '{name}'"));
    }
    let is_default = name == "default";
    if is_default && !window.types.default.get().is_undefined() {
        return cx.type_error("There already is a default policy");
    }
    let policy = cx.create("TrustedTypePolicy", Policy { name: name.clone(), makers })?;
    if is_default {
        window.types.default.set(policy);
    }
    window.types.names.borrow_mut().push(name);
    Ok(policy)
}

fn nullable_name(cx: &mut Cx, kind: Option<Kind>) -> JsResult {
    cx.nullable(kind.map(Kind::name))
}

/// A namespace, where nothing means that of HTML.
fn space(cx: &mut Cx, index: usize) -> JsResult<Namespace> {
    let given = if cx.has(index) { cx.nullable_string(index)? } else { None };
    let given = given.filter(|space| !space.is_empty());
    Ok(given.map_or(Namespace::Html, |space| Namespace::from_uri(&space)))
}

pub const FACTORY: Interface = interface("TrustedTypePolicyFactory").everywhere().members(&[
    Method("createPolicy", 1, create_policy),
    Method("isHTML", 1, |cx| is(cx, Kind::Html)),
    Method("isScript", 1, |cx| is(cx, Kind::Script)),
    Method("isScriptURL", 1, |cx| is(cx, Kind::ScriptUrl)),
    Get("emptyHTML", |cx| cx.cached("emptyHTML", |cx| new(cx, Kind::Html, ""))),
    Get("emptyScript", |cx| cx.cached("emptyScript", |cx| new(cx, Kind::Script, ""))),
    Method("getAttributeType", 2, |cx| {
        let (element, name) = (cx.string(0)?.to_ascii_lowercase(), cx.string(1)?.to_ascii_lowercase());
        let space = space(cx, 2)?;
        let own = if cx.has(3) { cx.nullable_string(3)? } else { None };
        let own = own.filter(|space| !space.is_empty());
        let wanted = attribute_kind(&space, &element, own.as_deref(), &name);
        nullable_name(cx, wanted.map(|(kind, _)| kind))
    }),
    Method("getPropertyType", 2, |cx| {
        let (element, name) = (cx.string(0)?.to_ascii_lowercase(), cx.string(1)?);
        let is_html = space(cx, 2)? == Namespace::Html;
        let kind = match (element.as_str(), name.as_str()) {
            (_, "innerHTML" | "outerHTML") => Some(Kind::Html),
            ("iframe", "srcdoc") if is_html => Some(Kind::Html),
            ("script", "text" | "innerText" | "textContent") if is_html => Some(Kind::Script),
            ("script", "src") if is_html => Some(Kind::ScriptUrl),
            _ => None,
        };
        nullable_name(cx, kind)
    }),
    Get("defaultPolicy", |cx| {
        let policy = cx.window().types.default.get();
        Ok(if policy.is_undefined() { Value::Null } else { policy })
    }),
]);
