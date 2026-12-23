//! <https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes>

use crate::dom::events::Event;
use crate::webidl::Member::{self, Handler};
use crate::webidl::{Cx, Listener, Platform};
use crate::world::World;
use spook_dom::NodeId;
use spook_js::{JsResult, ObjectId, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// <https://html.spec.whatwg.org/multipage/webappapis.html#globaleventhandlers>
pub const GLOBAL_HANDLERS: &[Member] = &[
    Handler("onabort"),
    Handler("onanimationcancel"),
    Handler("onanimationend"),
    Handler("onanimationiteration"),
    Handler("onanimationstart"),
    Handler("onauxclick"),
    Handler("onbeforeinput"),
    Handler("onbeforematch"),
    Handler("onbeforetoggle"),
    Handler("onblur"),
    Handler("oncancel"),
    Handler("oncanplay"),
    Handler("oncanplaythrough"),
    Handler("onchange"),
    Handler("onclick"),
    Handler("onclose"),
    Handler("oncommand"),
    Handler("oncontextlost"),
    Handler("oncontextmenu"),
    Handler("oncontextrestored"),
    Handler("oncopy"),
    Handler("oncuechange"),
    Handler("oncut"),
    Handler("ondblclick"),
    Handler("ondrag"),
    Handler("ondragend"),
    Handler("ondragenter"),
    Handler("ondragleave"),
    Handler("ondragover"),
    Handler("ondragstart"),
    Handler("ondrop"),
    Handler("ondurationchange"),
    Handler("onemptied"),
    Handler("onended"),
    Handler("onerror"),
    Handler("onfocus"),
    Handler("onformdata"),
    Handler("ongotpointercapture"),
    Handler("oninput"),
    Handler("oninvalid"),
    Handler("onkeydown"),
    Handler("onkeypress"),
    Handler("onkeyup"),
    Handler("onload"),
    Handler("onloadeddata"),
    Handler("onloadedmetadata"),
    Handler("onloadstart"),
    Handler("onlostpointercapture"),
    Handler("onmousedown"),
    Handler("onmouseenter"),
    Handler("onmouseleave"),
    Handler("onmousemove"),
    Handler("onmouseout"),
    Handler("onmouseover"),
    Handler("onmouseup"),
    Handler("onpaste"),
    Handler("onpause"),
    Handler("onplay"),
    Handler("onplaying"),
    Handler("onpointercancel"),
    Handler("onpointerdown"),
    Handler("onpointerenter"),
    Handler("onpointerleave"),
    Handler("onpointermove"),
    Handler("onpointerout"),
    Handler("onpointerover"),
    Handler("onpointerrawupdate"),
    Handler("onpointerup"),
    Handler("onprogress"),
    Handler("onratechange"),
    Handler("onreset"),
    Handler("onresize"),
    Handler("onscroll"),
    Handler("onscrollend"),
    Handler("onsecuritypolicyviolation"),
    Handler("onseeked"),
    Handler("onseeking"),
    Handler("onselect"),
    Handler("onselectstart"),
    Handler("onslotchange"),
    Handler("onstalled"),
    Handler("onsubmit"),
    Handler("onsuspend"),
    Handler("ontimeupdate"),
    Handler("ontoggle"),
    Handler("ontransitioncancel"),
    Handler("ontransitionend"),
    Handler("ontransitionrun"),
    Handler("ontransitionstart"),
    Handler("onvolumechange"),
    Handler("onwaiting"),
    Handler("onwebkitanimationend"),
    Handler("onwebkitanimationiteration"),
    Handler("onwebkitanimationstart"),
    Handler("onwebkittransitionend"),
    Handler("onwheel"),
];

/// <https://html.spec.whatwg.org/multipage/webappapis.html#windoweventhandlers>
pub const WINDOW_HANDLERS: &[Member] = &[
    Handler("onafterprint"),
    Handler("onbeforeprint"),
    Handler("onbeforeunload"),
    Handler("onhashchange"),
    Handler("onlanguagechange"),
    Handler("onmessage"),
    Handler("onmessageerror"),
    Handler("onoffline"),
    Handler("ononline"),
    Handler("onpagehide"),
    Handler("onpagereveal"),
    Handler("onpageshow"),
    Handler("onpageswap"),
    Handler("onpopstate"),
    Handler("onrejectionhandled"),
    Handler("onstorage"),
    Handler("onunhandledrejection"),
    Handler("onunload"),
];

fn is_known(kind: &str, list: &[Member]) -> bool {
    list.iter().any(|member| matches!(member, Handler(name) if name[2..] == *kind))
}

/// Handlers of the body that are those of the window.
fn goes_to_window(kind: &str) -> bool {
    matches!(kind, "blur" | "error" | "focus" | "load" | "resize" | "scroll")
        || is_known(kind, WINDOW_HANDLERS)
}

fn new_listener(kind: &str, callback: Value, source: Option<&str>) -> Rc<Listener> {
    Rc::new(Listener {
        kind: kind.into(),
        callback,
        capture: false,
        once: false,
        passive: None,
        removed: Cell::new(false),
        handler: true,
        source: RefCell::new(source.map(Into::into)),
        signal: None,
        current: Cell::new(callback),
    })
}

/// Sets, changes or removes a handler. One that changes keeps its place among
/// the listeners.
fn install(platform: &Platform, kind: &str, callback: Value, source: Option<&str>) {
    let mut listeners = platform.listeners.borrow_mut();
    let known = listeners.iter().position(|l| l.handler && *l.kind == *kind);
    if callback == Value::Null && source.is_none() {
        if let Some(known) = known {
            listeners.remove(known).removed.set(true);
        }
        return;
    }
    match known {
        Some(known) => {
            let listener = &listeners[known];
            listener.current.set(callback);
            *listener.source.borrow_mut() = source.map(Into::into);
        }
        None => listeners.push(new_listener(kind, callback, source)),
    }
}

/// The object that a handler of this one is really on.
fn target(cx: &Cx, kind: &str) -> Option<Rc<Platform>> {
    let platform = cx.platform()?;
    let is_body = platform.node.is_some_and(|node| {
        let document = cx.world.document.borrow();
        document.element(node).is_some_and(|e| e.is_html("body") || e.is_html("frameset"))
    });
    if is_body && goes_to_window(kind) {
        return Some(cx.world.window_for(platform.node?)?.platform.clone());
    }
    Some(platform)
}

pub fn get(cx: &mut Cx, kind: &str) -> JsResult {
    let Some(platform) = target(cx, kind) else { return Ok(Value::Null) };
    let listener = platform.listeners.borrow().iter().find(|l| l.handler && *l.kind == *kind).cloned();
    let Some(listener) = listener else { return Ok(Value::Null) };
    Ok(callback(cx, &listener, cx.this))
}

pub fn set(cx: &mut Cx, kind: &str) -> JsResult {
    let value = cx.arg(0);
    let callback = if value.is_object() { value } else { Value::Null };
    if let Some(platform) = target(cx, kind) {
        install(&platform, kind, callback, None);
    }
    Ok(Value::Undefined)
}

/// Adds the handlers that an element's attributes have when it gets its object.
pub fn add_from_attributes(world: &Rc<World>, vm: &mut Vm, node: NodeId, object: ObjectId) {
    let found: Vec<(String, String)> = {
        let document = world.document.borrow();
        let Some(element) = document.element(node) else { return };
        let handlers =
            element.attributes.iter().filter(|a| a.namespace.is_none() && a.name.starts_with("on"));
        handlers.map(|a| (a.name[2..].to_owned(), a.value.clone())).collect()
    };
    if found.is_empty() {
        return;
    }
    let mut cx = Cx::new(vm, world);
    cx.this = object.into();
    for (kind, source) in found {
        if is_known(&kind, GLOBAL_HANDLERS) || is_known(&kind, WINDOW_HANDLERS) {
            set_source(&cx, &kind, Some(&source));
        }
    }
}

fn set_source(cx: &Cx, kind: &str, source: Option<&str>) {
    if let Some(platform) = target(cx, kind) {
        let is_window = platform.node.is_none();
        if is_window || is_known(kind, GLOBAL_HANDLERS) {
            install(&platform, kind, Value::Null, source);
        }
    }
}

pub fn attribute_changed(cx: &mut Cx, node: NodeId, kind: &str, value: Option<&str>) {
    // The object reads the attributes when it is made.
    let Some(object) = cx.world.wrapper(node) else {
        if super::html_name(cx, node) == "body" && goes_to_window(kind) {
            _ = cx.wrap(node);
        }
        return;
    };
    let mut inner = Cx::new(cx.vm, &cx.world);
    inner.this = object.into();
    set_source(&inner, kind, value);
}

/// The function of a handler, compiled now if it is only text yet:
/// <https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler>
fn callback(cx: &mut Cx, listener: &Listener, element: Value) -> Value {
    let Some(source) = listener.source.take() else { return listener.current.get() };
    let node = cx.node_of(element);
    let mut parameters = "event";
    let mut around = Vec::new();
    if let Some(node) = node {
        let (document, form) = {
            let tree = cx.world.document.borrow();
            (tree.owner(node), tree.element(node).and_then(|_| super::forms::owner(&tree, node)))
        };
        around.push(cx.wrap(document).unwrap_or_default());
        around.extend(form.and_then(|form| cx.wrap(form).ok()));
        around.push(element);
    }
    let root = cx.world.document.borrow().root();
    let is_window =
        node.is_none() || matches!(super::html_name(cx, node.unwrap_or(root)).as_str(), "body" | "frameset");
    if is_window && *listener.kind == *"error" {
        parameters = "event, source, lineno, colno, error";
    }
    // Names are looked up in the element, its form and the document first.
    let names = ["a", "b", "c"];
    let scopes: String = (0..around.len()).map(|i| format!("with ({}$) ", names[i])).collect();
    let arguments: Vec<String> = (0..around.len()).map(|i| format!("{}$", names[i])).collect();
    let kind = &listener.kind;
    let text = format!(
        "(function ({}) {{ {scopes}return function on{kind}({parameters}) {{\n{source}\n}} }})",
        arguments.join(", ")
    );
    // The text itself has to be a function body, not something that closes it.
    let checked = cx.vm.check_function(parameters, &source);
    let result = checked.and_then(|()| cx.vm.run_script(&text, "event handler"));
    let made = cx.check(result).and_then(|make| {
        let result = cx.vm.call(make, Value::Undefined, &around);
        cx.check(result)
    });
    listener.current.set(made.unwrap_or(Value::Null));
    listener.current.get()
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm>
pub fn run(cx: &mut Cx, listener: &Listener, event: &Event, object: Value, current: Value) {
    let function = callback(cx, listener, current);
    if !cx.vm.is_function(function) {
        return cx.checkpoint_if_done();
    }
    let is_error = cx.is(object, "ErrorEvent") && *listener.kind == *"error" && cx.is(current, "Window");
    let arguments = if is_error { super::error::handler_arguments(event) } else { vec![object] };
    let result = cx.call_back(function, current, &arguments);
    let Some(result) = result else { return };
    if *listener.kind == *"beforeunload" && cx.is(object, "BeforeUnloadEvent") {
        if !result.is_nullish() {
            event.cancel();
        }
    } else if (is_error && result == Value::TRUE) || (!is_error && result == Value::FALSE) {
        event.cancel();
    }
}
