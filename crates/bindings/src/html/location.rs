//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface>

use super::focus;
use super::history;
use super::navigable::{self, Navigable, Trip};
use super::navigation::{self, Going};
use super::reveal;
use crate::dom::events;
use crate::dom::mutation;
use crate::embedder::{CacheMode, Kind, Mode, Navigation, Request, Revisit, State};
use crate::indexed_db::names;
use crate::webidl::Member::{Attr, Get, Method, Unforgeable};
use crate::webidl::{Cx, Interface, interface};
use crate::window::Window;
use crate::world::World;
use spook_dom::{Document, NodeId};
use spook_js::{Flags, HostClass, JsResult, Value, Vm};
use std::rc::Rc;
use url::Url;

pub fn object(cx: &mut Cx, window: &Window) -> JsResult {
    let outer = std::mem::replace(&mut cx.this, window.this.into());
    let location = cx.cached("location", |cx| cx.in_realm(window.realm, create));
    cx.this = outer;
    location
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface>
fn create(cx: &mut Cx) -> JsResult {
    let location = cx.create("Location", ())?;
    if let Value::Object(object) = location {
        // What converts it to text cannot be replaced either.
        let value_of = cx.vm.builtin("Object.prototype.valueOf").unwrap_or_default();
        let key = cx.vm.key("valueOf");
        cx.vm.define_value(object, key, value_of, Flags::NONE);
        let key = cx.vm.symbol_to_primitive();
        cx.vm.define_value(object, key, Value::Undefined, Flags::NONE);
    }
    Ok(location)
}

/// Nobody can change what a location inherits from, or keep it from getting
/// more properties.
struct Fixed;

impl HostClass for Fixed {
    fn is_fixed(&self) -> bool {
        true
    }

    fn only_indexes(&self) -> bool {
        true
    }
}

/// The window that a location is of, as long as that shows its document.
fn window(cx: &Cx) -> Option<Rc<Window>> {
    let realm = cx.platform()?.realm;
    cx.world.window_in(realm).filter(|window| !window.is_closed.get())
}

/// Frames that were taken out have no address anymore. Those that only went
/// away with the page around them keep theirs, as their document does.
fn address(cx: &Cx) -> Url {
    let has_place = |window: &Rc<Window>| {
        let document = cx.world.document.borrow();
        !window.is_closed.get()
            || window.navigable.window().is_some_and(|current| Rc::ptr_eq(&current, window))
                && window.navigable.container.is_some_and(|node| document.is_connected(node))
    };
    let window = cx.platform().and_then(|platform| cx.world.window_in(platform.realm));
    match window.filter(has_place) {
        Some(window) => cx.world.info(window.document.get()).url.borrow().clone(),
        None => Url::parse("about:blank").expect("this is a valid address"),
    }
}

fn url(cx: &Cx) -> Url {
    let document = cx.window().document.get();
    cx.world.info(document).url.borrow().clone()
}

fn part(cx: &mut Cx, name: &str) -> JsResult {
    let text = crate::url_api::part(&address(cx), name);
    cx.new_string(&text)
}

fn set_part(cx: &mut Cx, name: &str) -> JsResult {
    let (value, mut new) = (cx.string(0)?, address(cx));
    let Some(window) = window(cx) else { return Ok(Value::Undefined) };
    let can_have = match name {
        "host" | "hostname" | "pathname" => !new.cannot_be_a_base(),
        "port" => new.host_str().is_some_and(|host| !host.is_empty()) && new.scheme() != "file",
        _ => true,
    };
    if !can_have {
        return Ok(Value::Undefined);
    }
    match name {
        "hash" => {
            // Location keeps the trailing '#' when a fragment is cleared. A
            // missing fragment would request a new document and lose page state.
            // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
            let old = new.fragment().unwrap_or_default().to_owned();
            new.set_fragment(Some(value.strip_prefix('#').unwrap_or(&value)));
            if new.fragment() == Some(&old) {
                return Ok(Value::Undefined);
            }
        }
        "protocol" if !starts_with_scheme(&value) => {
            return cx.throw("SyntaxError", &format!("'{value}' is not a valid scheme"));
        }
        _ => crate::url_api::set_part(&mut new, name, &value),
    }
    if name == "protocol" && !matches!(new.scheme(), "http" | "https") {
        return Ok(Value::Undefined);
    }
    let (navigable, source) = (window.navigable.clone(), cx.world.window_of(cx.vm.caller_realm()));
    let replace = replaces(cx, &source, &navigable);
    cx.in_realm(source.realm, |cx| navigable::navigate(cx, &navigable, new, replace));
    Ok(Value::Undefined)
}

/// Whether text up to its first colon is a scheme, where line breaks and tabs
/// do not count: <https://url.spec.whatwg.org/#scheme-start-state>
fn starts_with_scheme(text: &str) -> bool {
    let mut letters = text.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).take_while(|c| *c != ':');
    letters.next().is_some_and(|c| c.is_ascii_alphabetic())
        && letters.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Whether a script that changes a location takes the place of what is there,
/// as that is not loaded yet and the user did not ask for this:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#location-object-navigate>
fn replaces(cx: &Cx, source: &Window, navigable: &Navigable) -> bool {
    !source.user.is_active() && navigable::kind_for(cx, navigable) == Kind::Replace
}

macro_rules! part {
    ($name:literal) => {
        Unforgeable(&Attr($name, |cx| part(cx, $name), |cx| set_part(cx, $name)))
    };
}

fn assign(cx: &mut Cx, replace: bool) -> JsResult {
    let address = cx.string(0)?;
    match window(cx) {
        Some(window) => go(cx, &window, &address, replace),
        None => Ok(Value::Undefined),
    }
}

const ANCESTORS: &str = "ancestorOrigins";

fn ancestor_origins(cx: &mut Cx) -> JsResult {
    let Some(window) = window(cx) else {
        return cx.cached("noAncestorOrigins", |cx| names::in_order(cx, Vec::new()));
    };
    cx.cached(ANCESTORS, |cx| {
        let origins = window.ancestors.iter().map(|origin| origin.encode_utf16().collect());
        names::in_order(cx, origins.collect())
    })
}

/// Another document may get the window, and its location.
pub fn forget_ancestors(vm: &Vm, world: &World, window: &Window) {
    let cache = window.platform.cache.borrow();
    let location = cache.iter().find(|(name, _)| *name == "location").map(|(_, location)| *location);
    if let Some(platform) = location.and_then(|location| world.platform(vm, location)) {
        platform.cache.retain(|(name, _)| *name != ANCESTORS);
    }
}

pub const LOCATION: Interface = interface("Location").class(|| Rc::new(Fixed)).members(&[
    Unforgeable(&Attr("href", |cx| part(cx, "href"), |cx| assign(cx, false))),
    Unforgeable(&Method("toString", 0, |cx| part(cx, "href"))),
    Unforgeable(&Get("origin", |cx| part(cx, "origin"))),
    part!("protocol"),
    part!("host"),
    part!("hostname"),
    part!("port"),
    part!("pathname"),
    part!("search"),
    part!("hash"),
    Unforgeable(&Method("assign", 1, |cx| assign(cx, false))),
    Unforgeable(&Method("replace", 1, |cx| assign(cx, true))),
    Unforgeable(&Method("reload", 0, |cx| {
        if let Some(window) = window(cx) {
            cx.in_realm(window.realm, reload);
        }
        Ok(Value::Undefined)
    })),
    Unforgeable(&Get(ANCESTORS, ancestor_origins)),
]);

/// The origins of the documents around a new one, from the inside out. Frames can
/// hide them: <https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-ancestororigins>
pub fn ancestors(cx: &Cx, navigable: &Navigable, own: &url::Origin) -> Vec<String> {
    let Some(around) = navigable.parent.as_ref().and_then(|parent| parent.window()) else {
        return Vec::new();
    };
    let frame = navigable.container.filter(|node| super::html_name(cx, *node) == "iframe");
    let policy = frame.and_then(|node| mutation::attr(cx, node, "referrerpolicy"));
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
    reload_with(cx, None);
}

/// The same, and changes what `navigation` stores with the entry.
pub fn reload_with(cx: &mut Cx, own: Option<State>) {
    let (window, url) = (cx.window(), url(cx));
    if is_reload_put_off(cx, &window) {
        return;
    }
    // The host only sees the page itself, not windows that it opened.
    if Rc::ptr_eq(&window.navigable, &cx.world.main()) {
        let now = own.clone().or_else(|| window.navigable.entries.current()?.own);
        if navigation::may_go(cx, &window, Going { own: now, ..Going::to(url, Kind::Reload, false) }) {
            window.view.navigate(Navigation::Reload { own });
        }
        return;
    }
    let request = Request::get(url.clone(), cx.world.info(window.document.get()).client());
    let request =
        Request { mode: Mode::Navigate, cache: CacheMode::NoCache, revisit: Revisit::Reload, ..request };
    let trip = Trip { kind: Some(Kind::Reload), own, ..Trip::default() };
    navigable::send(cx, &window.navigable, request, trip);
}

/// Whether loading again changes nothing, as a frame with `loading=lazy` has not
/// loaded what it is for. It still does that once the user is near.
pub fn is_reload_put_off(cx: &Cx, window: &Window) -> bool {
    let frame = window.navigable.container.filter(|_| window.navigable.is_initial.get());
    frame.is_some_and(|frame| super::loads::is_frame_waiting(cx, frame))
}

/// Goes to an address relative to the document whose script led to this, for the
/// one that asks.
pub fn go(cx: &mut Cx, window: &Window, address: &str, replace: bool) -> JsResult {
    let source = cx.world.window_of(cx.vm.caller_realm());
    let Some(url) = cx.world.resolve(cx.entry().document.get(), address) else {
        return cx.throw("SyntaxError", &format!("'{address}' is not a valid address"));
    };
    let navigable = window.navigable.clone();
    let replace = replace || replaces(cx, &source, &navigable);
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
///
/// `is_own` says whether a document of the same origin asks for that. Others must
/// not find out from the length of the history that they guessed the address.
pub fn go_to_fragment(cx: &mut Cx, mut url: Url, trip: Trip, is_own: bool) {
    let Trip { kind, own, .. } = trip.clone();
    let window = cx.window();
    let text = take_directives(&mut url);
    if text.is_some() && url.fragment().is_none() {
        // It is empty, which is another one than none at all.
        url.set_fragment(Some(""));
    }
    let text = text.filter(|_| {
        let info = cx.world.info(window.document.get());
        let kind = info.content_type.borrow();
        is_own && matches!(kind.split(';').next().map(str::trim), Some("text/html" | "text/plain"))
    });
    // Loading what is shown already gets no entry of its own.
    let is_same = (is_own && url == self::url(cx)) || window.navigable.is_initial.get();
    let kind = kind.unwrap_or(if is_same { Kind::Replace } else { Kind::New });
    // Links and Location carry Navigation API state, but not classic history
    // state. navigation.navigate supplies its own serialized value.
    let own = own.or_else(|| window.navigable.entries.current()?.own);
    let going = Going { own: own.clone(), ..Going::to(url.clone(), kind.clone(), true) }.by(&trip);
    if navigation::may_go(cx, &window, going) {
        history::update(cx, url, &kind, None, own, history::Change::Fragment(text));
    }
}

/// The document has another address now, which may differ in its fragment.
pub fn moved(cx: &mut Cx, url: Url) -> (Url, Url) {
    let window = cx.window();
    let document = window.document.get();
    let old = cx.world.info(document).url.replace(url.clone());
    super::loads::base_changed(cx, document);
    set_target(cx, document, &url);
    (old, url)
}

pub fn queue_hashchange(cx: &Cx, (old, url): (Url, Url)) {
    if old.fragment() != url.fragment() {
        let stream = cx.window().scripts.rewrites.get();
        cx.queue(Vec::new(), move |cx, _| {
            if cx.window().scripts.rewrites.get() != stream {
                return;
            }
            let fields =
                [("oldURL", cx.vm.new_string(old.as_str())), ("newURL", cx.vm.new_string(url.as_str()))];
            let event = events::create(cx, "HashChangeEvent", "hashchange", [false; 3], &fields);
            let window = cx.window();
            events::dispatch(cx, window.this.into(), event);
        });
    }
}

pub enum FragmentTarget {
    Element(NodeId),
    Top,
    Missing,
}

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#find-a-potential-indicated-element>
pub fn fragment_target(document: &Document, root: NodeId, fragment: &str) -> FragmentTarget {
    if fragment.is_empty() {
        return FragmentTarget::Top;
    }
    // Within each spelling any ID beats even an earlier named anchor. Use
    // the name index so a parser waiting for a target needn't scan the page.
    let find = |name: &str| {
        let mut anchor = None;
        for node in document.elements_named(root, name) {
            let Some(element) = document.element(node) else { continue };
            if element.attr("id") == Some(name) {
                return Some(node);
            }
            if anchor.is_none() && element.is_html("a") && element.attr("name") == Some(name) {
                anchor = Some(node);
            }
        }
        anchor
    };
    if let Some(node) = find(fragment) {
        return FragmentTarget::Element(node);
    }
    let decoded = fragment.contains('%').then(|| percent_decode(fragment));
    if let Some(node) = decoded.as_deref().and_then(find) {
        return FragmentTarget::Element(node);
    }
    let name = decoded.as_deref().unwrap_or(fragment);
    if name.eq_ignore_ascii_case("top") { FragmentTarget::Top } else { FragmentTarget::Missing }
}

pub fn indicated(document: &Document, root: NodeId, url: &Url) -> Option<NodeId> {
    match fragment_target(document, root, url.fragment()?) {
        FragmentTarget::Element(node) => Some(node),
        FragmentTarget::Top | FragmentTarget::Missing => None,
    }
}

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#scrolling-to-a-fragment>
pub(super) fn set_target(cx: &Cx, root: NodeId, url: &Url) -> bool {
    let mut document = cx.world.document.borrow_mut();
    let target = indicated(&document, root, url);
    document.set_target(root, target);
    target.is_some()
}

/// Takes out what an address says about text to go to, which pages do not see:
/// <https://wicg.github.io/scroll-to-text-fragment/#extracting-the-fragment-directive>
pub(super) fn take_directives(url: &mut Url) -> Option<String> {
    let (anchor, directives) = url.fragment()?.split_once(":~:")?;
    let (anchor, directives) = (anchor.to_owned(), directives.to_owned());
    url.set_fragment(Some(anchor.as_str()).filter(|anchor| !anchor.is_empty()));
    Some(directives)
}

/// Opens what hides the place that a fragment names until it is looked for.
/// Returns false if a listener stopped that.
pub(super) fn reveal_target(cx: &mut Cx, window: &Window, fragment: &str) -> bool {
    let target = fragment_target(&cx.world.document.borrow(), window.document.get(), fragment);
    match target {
        FragmentTarget::Element(node) => cx.in_realm(window.realm, |cx| reveal::uncover(cx, node)),
        FragmentTarget::Top | FragmentTarget::Missing => true,
    }
}

/// Has the keyboard go on from there, which is what links that skip something
/// are for.
pub(super) fn focus_target(cx: &mut Cx, entry: &str) {
    let target = {
        let document = cx.world.document.borrow();
        document.target(cx.window().document.get()).filter(|target| document.is_connected(*target))
    };
    let Some(target) = target else { return };
    focus::fragment(cx, target, entry);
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
