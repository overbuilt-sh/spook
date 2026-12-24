//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface>

use super::focus;
use super::navigable::{self, Navigable};
use crate::dom::events;
use crate::dom::mutation;
use crate::embedder::{CacheMode, Mode, Navigation, Request, Revisit};
use crate::webidl::Member::{Attr, Method};
use crate::webidl::{Cx, Interface, interface};
use crate::window::Window;
use spook_dom::{Document, Interaction, NodeId};
use spook_js::{JsResult, Value};
use url::Url;

pub fn object(cx: &mut Cx, window: &Window) -> JsResult {
    let outer = std::mem::replace(&mut cx.this, window.this.into());
    let location = cx.cached("location", |cx| cx.create("Location", ()));
    cx.this = outer;
    location
}

fn url(cx: &Cx) -> Url {
    let document = cx.window().document.get();
    cx.world.info(document).url.borrow().clone()
}

fn part(cx: &mut Cx, name: &str) -> JsResult {
    let text = crate::url_api::part(&url(cx), name);
    cx.new_string(&text)
}

fn set_part(cx: &mut Cx, name: &str) -> JsResult {
    let (value, mut new) = (cx.string(0)?, url(cx));
    let old = new.clone();
    crate::url_api::set_part(&mut new, name, &value);
    if name == "hash" && new.fragment() == old.fragment() {
        return Ok(Value::Undefined);
    }
    navigate(cx, new, false);
    Ok(Value::Undefined)
}

macro_rules! part {
    ($name:literal) => {
        Attr($name, |cx| part(cx, $name), |cx| set_part(cx, $name))
    };
}

pub const LOCATION: Interface = interface("Location").members(&[
    Attr(
        "href",
        |cx| part(cx, "href"),
        |cx| {
            let address = cx.string(0)?;
            let window = cx.window();
            go(cx, &window, &address, false)
        },
    ),
    Method("toString", 0, |cx| part(cx, "href")),
    crate::webidl::Member::Get("origin", |cx| part(cx, "origin")),
    part!("protocol"),
    part!("host"),
    part!("hostname"),
    part!("port"),
    part!("pathname"),
    part!("search"),
    part!("hash"),
    Method("assign", 1, |cx| {
        let address = cx.string(0)?;
        let window = cx.window();
        go(cx, &window, &address, false)
    }),
    Method("replace", 1, |cx| {
        let address = cx.string(0)?;
        let window = cx.window();
        go(cx, &window, &address, true)
    }),
    Method("reload", 0, |cx| {
        reload(cx);
        Ok(Value::Undefined)
    }),
    crate::webidl::Member::Get("ancestorOrigins", |cx| {
        let window = cx.window();
        let origins = window.ancestors.iter().map(|origin| cx.vm.new_string(origin)).collect();
        Ok(cx.vm.new_array(origins).into())
    }),
]);

/// The origins of the documents around a new one, from the inside out. Frames can
/// hide them: <https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-ancestororigins>
pub fn ancestors(cx: &Cx, navigable: &Navigable, own: &url::Origin) -> Vec<String> {
    let Some(around) = navigable.parent.as_ref().and_then(|parent| parent.window()) else {
        return Vec::new();
    };
    let policy = navigable.container.and_then(|node| mutation::attr(cx, node, "referrerpolicy"));
    let mut is_hidden = match policy.unwrap_or_default().to_ascii_lowercase().as_str() {
        "no-referrer" => true,
        "same-origin" => around.origin != *own,
        _ => false,
    };
    let nearest = around.origin.ascii_serialization();
    let all = std::iter::once(&nearest).chain(&around.ancestors);
    let shown = all.map(|origin| {
        is_hidden &= *origin == nearest;
        if is_hidden { "null".to_owned() } else { origin.clone() }
    });
    shown.collect()
}

/// Loads the document of this window again.
pub fn reload(cx: &mut Cx) {
    let window = cx.window();
    // The host only sees the page itself, not windows that it opened.
    if std::rc::Rc::ptr_eq(&window.navigable, &cx.world.main()) {
        window.view.navigate(Navigation::Reload);
    } else if let Some(container) = window.navigable.container
        && url(cx).as_str() == "about:srcdoc"
    {
        navigable::source_changed(cx, container, "srcdoc");
    } else {
        let request = Request::get(url(cx), cx.world.info(window.document.get()).client());
        navigable::send(
            cx,
            &window.navigable,
            Request { mode: Mode::Navigate, cache: CacheMode::NoCache, revisit: Revisit::Reload, ..request },
            true,
        );
    }
}

/// Goes to an address relative to the document of the script that asks.
pub fn go(cx: &mut Cx, window: &Window, address: &str, replace: bool) -> JsResult {
    let source = cx.world.window_of(cx.vm.caller_realm());
    let Some(url) = cx.world.resolve(source.document.get(), address) else {
        return cx.throw("SyntaxError", &format!("'{address}' is not a valid address"));
    };
    let navigable = window.navigable.clone();
    cx.in_realm(source.realm, |cx| navigable::navigate_or_throw(cx, &navigable, url, replace))?;
    Ok(Value::Undefined)
}

/// Whether two addresses only differ in their fragments.
pub fn is_same_document(a: &Url, b: &Url) -> bool {
    let (mut a, mut b) = (a.clone(), b.clone());
    a.set_fragment(None);
    b.set_fragment(None);
    a == b
}

/// Goes to another part of this window's document:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-fragid>
pub fn go_to_fragment(cx: &mut Cx, url: Url, replace: bool) {
    // Loading what is shown already gets no entry of its own.
    let replace = replace || url == self::url(cx);
    *cx.world.info(cx.window().document.get()).state.borrow_mut() = None;
    cx.view().navigate(Navigation::SameDocument { url: url.clone(), replace, state: None });
    moved(cx, url);
    focus_target(cx);
}

/// Goes to an address in this window on behalf of the script that asks.
pub fn navigate(cx: &mut Cx, url: Url, replace: bool) {
    let (navigable, source) = (cx.window().navigable.clone(), cx.vm.caller_realm());
    cx.in_realm(source, |cx| navigable::navigate(cx, &navigable, url, replace));
}

/// The document has another address now, which may differ in its fragment.
pub fn moved(cx: &mut Cx, url: Url) {
    let window = cx.window();
    let document = window.document.get();
    let old = cx.world.info(document).url.replace(url.clone());
    set_target(cx, &url);
    if old.fragment() != url.fragment() {
        cx.queue(Vec::new(), move |cx, _| {
            let fields =
                [("oldURL", cx.vm.new_string(old.as_str())), ("newURL", cx.vm.new_string(url.as_str()))];
            let event = events::create(cx, "HashChangeEvent", "hashchange", [false; 3], &fields);
            let window = cx.window();
            events::dispatch(cx, window.this.into(), event);
        });
    }
}

/// The part of a document that an address points at:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#find-a-potential-indicated-element>
pub fn indicated(document: &Document, root: NodeId, url: &Url) -> Option<NodeId> {
    let fragment = url.fragment().filter(|fragment| !fragment.is_empty())?;
    let is_anchor = |node: &NodeId, name: &str| {
        document.element(*node).is_some_and(|e| e.is_html("a") && e.attr("name") == Some(name))
    };
    let find = |name: &str| {
        let by_id = document.element_by_id(root, name);
        by_id.or_else(|| document.descendants(root).find(|node| is_anchor(node, name)))
    };
    find(fragment).or_else(|| find(&percent_decode(fragment)))
}

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#scrolling-to-a-fragment>
fn set_target(cx: &Cx, url: &Url) {
    let root = cx.window().document.get();
    let mut document = cx.world.document.borrow_mut();
    let target = indicated(&document, root, url);
    let interaction = Interaction { target, ..document.interaction() };
    document.set_interaction(interaction);
}

/// Has the keyboard go on from there, which is what links that skip something
/// are for.
fn focus_target(cx: &mut Cx) {
    let target = cx.world.document.borrow().interaction().target;
    let Some(target) = target else { return };
    let to = focus::delegate(cx, target);
    focus::set(cx, to, !cx.world.input.focused_by_mouse.get());
    cx.world.input.start.set(to.or(Some(target)));
}

pub fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let source = text.as_bytes();
    let mut at = 0;
    while let Some(byte) = source.get(at).copied() {
        let digit = |offset: usize| char::from(*source.get(at + offset)?).to_digit(16);
        match (byte, digit(1), digit(2)) {
            (b'%', Some(high), Some(low)) => {
                bytes.push((high * 16 + low) as u8);
                at += 3;
            }
            _ => {
                bytes.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
