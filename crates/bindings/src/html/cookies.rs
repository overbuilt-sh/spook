//! `document.cookie` and <https://cookiestore.spec.whatwg.org/>
//!
//! Which cookies a page has is decided in `spook_net`, with where it is.

use crate::dom::events::{self, Event};
use crate::webidl::Member::{Async, Attr, Field, Get, Handler, InWindows};
use crate::webidl::{self, Cx, Interface, Member, State, interface};
use crate::window::Window;
use crate::world::World;
use spook_dom::NodeId;
use spook_js::{JsResult, ObjectId, Value, Vm};
use spook_net::{Access, Change, Cookie, Cookies, Url, default_path};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

type Place = (Arc<Cookies>, Url, Access);

/// The cookies of a document, if it has any, with its address and what it may
/// do with them.
fn jar(cx: &Cx, document: NodeId) -> Option<Place> {
    let window = cx.world.window_for(document)?;
    let url = cx.world.info(document).url.borrow().clone();
    // Pages that were made by others have their address and cookies.
    let url = if url.has_host() { url } else { cx.world.info(document).client() };
    let access = Access::script(&url, &window.view.place());
    Some((window.view.cookies(), url, access))
}

/// The same for the Cookie Store API, which does not care where a document
/// says to be now.
fn of_window(window: &Window) -> Place {
    let url = window.address.clone();
    let access = Access::script(&url, &window.view.place());
    (window.view.cookies(), url, access)
}

fn is_opaque(cx: &Cx, document: NodeId) -> bool {
    cx.world.window_for(document).is_some_and(|window| !window.origin.is_tuple())
}

pub const COOKIE: Member = Attr(
    "cookie",
    |cx| {
        let document = cx.this_node()?;
        if is_opaque(cx, document) {
            return cx.throw("SecurityError", "This document has no origin to have cookies for");
        }
        let cookies = jar(cx, document).map(|(jar, url, access)| jar.get(&url, &access));
        cx.new_string(&cookies.unwrap_or_default())
    },
    |cx| {
        let (document, cookie) = (cx.this_node()?, cx.string(0)?);
        if is_opaque(cx, document) {
            return cx.throw("SecurityError", "This document has no origin to have cookies for");
        }
        if let Some((jar, url, access)) = jar(cx, document) {
            jar.set(&url, &cookie, &access);
        }
        Ok(Value::Undefined)
    },
);

/// The state of a `CookieStore`.
struct Store {
    /// How many changes the page was told of.
    seen: Cell<u64>,
    /// Whether a letter is on its way that says there are more.
    is_called: Arc<AtomicBool>,
}
impl State for Store {}

pub fn store(cx: &mut Cx) -> JsResult {
    cx.cached("cookieStore", |cx| {
        let window = cx.window();
        let (cookies, mut seen) = (window.view.cookies(), 0);
        cookies.changes(&mut seen);
        let is_called = Arc::new(AtomicBool::new(false));
        // It ends with the page and with the object.
        let (post, realm, called) = (cx.world.post.clone(), window.realm, Arc::downgrade(&is_called));
        let object = cx.create("CookieStore", Store { seen: Cell::new(seen), is_called })?;
        if cx.world.is_worker() {
            // These hear of changes in another way.
            return Ok(object);
        }
        cookies.watch(move || {
            let Some(called) = called.upgrade().filter(|_| !post.is_stopped()) else { return false };
            if !called.swap(true, Ordering::Relaxed) {
                post.send(move |world, vm| tell(world, vm, realm));
            }
            true
        });
        Ok(object)
    })
}

/// <https://cookiestore.spec.whatwg.org/#process-cookie-changes>
fn tell(world: &Rc<World>, vm: &mut Vm, realm: u32) {
    let window = world.window_of(realm);
    if window.realm != realm {
        return;
    }
    let known = window.platform.cache.borrow().iter().find(|(name, _)| *name == "cookieStore").copied();
    let cx = Cx::new(vm, world);
    let Some((object, store)) = known.and_then(|(_, o)| Some((o, cx.state_of::<Store>(o)?))) else { return };
    store.is_called.store(false, Ordering::Relaxed);
    let mut seen = store.seen.get();
    let changes = window.view.cookies().changes(&mut seen);
    store.seen.set(seen);
    if window.is_closed.get() {
        return;
    }
    let (_, url, access) = of_window(&window);
    for change in changes.into_iter().filter(|change| access.sees(&change.cookie, &url)) {
        world.queue_for(Some(&window), vec![object], move |cx, values| {
            let lists = lists(cx, change);
            let event = events::create(cx, "CookieChangeEvent", "change", [false; 3], &lists);
            events::dispatch(cx, values[0], event);
        });
    }
}

/// <https://cookiestore.spec.whatwg.org/#prepare-lists>
pub fn lists(cx: &mut Cx, change: Change) -> [(&'static str, Value); 2] {
    let item = Item { name: change.cookie.name, value: change.cookie.value };
    let (mut changed, mut deleted) = (Vec::new(), Vec::new());
    if change.is_removal {
        deleted.push(item.make(cx, false));
    } else {
        changed.push(item.make(cx, true));
    }
    [("changed", frozen(cx, changed)), ("deleted", frozen(cx, deleted))]
}

struct Item {
    name: String,
    value: String,
}

impl Item {
    fn make(&self, cx: &mut Cx, has_value: bool) -> Value {
        let object = cx.vm.new_object();
        let name = cx.vm.new_string(&self.name);
        cx.put(object, "name", name);
        if has_value {
            let value = cx.vm.new_string(&self.value);
            cx.put(object, "value", value);
        }
        object.into()
    }
}

/// <https://webidl.spec.whatwg.org/#js-frozen-array>
fn frozen(cx: &mut Cx, values: Vec<Value>) -> Value {
    let list = cx.vm.new_array(values).into();
    if let Ok(freeze) = cx.vm.builtin("Object.freeze") {
        _ = cx.vm.call(freeze, Value::Undefined, &[list]);
    }
    list
}

pub const CHANGE_EVENT: Interface = Interface {
    constructor: webidl::Constructor::New(1, |cx| {
        let object = events::construct(cx)?;
        let Some(event) = cx.state_of::<Event>(object) else { return Ok(object) };
        for name in ["changed", "deleted"] {
            let given = event.field(name);
            let mut items = Vec::new();
            for item in if given == Value::Null { Vec::new() } else { cx.vm.values_of(given)? } {
                let item = item.as_object();
                let made = cx.vm.new_object();
                for part in ["name", "value"] {
                    if let Some(text) = cx.member_string(item, part)? {
                        let text = cx.vm.new_string(&text);
                        cx.put(made, part, text);
                    }
                }
                items.push(made.into());
            }
            let list = frozen(cx, items);
            event.set_field(name, list);
        }
        Ok(object)
    }),
    ..events::event(
        "CookieChangeEvent",
        &[Field("changed", webidl::Field::Any), Field("deleted", webidl::Field::Any)],
    )
}
.secure();

/// Fulfils a promise as a task of its own, after the events of what came before.
fn settle(cx: &mut Cx, make: impl FnOnce(&mut Cx) -> Value + 'static) -> JsResult {
    let promise = cx.vm.new_host_promise();
    cx.queue(vec![promise.into()], move |cx, values| {
        let value = make(cx);
        if let Value::Object(promise) = values[0] {
            cx.vm.settle_promise(promise, Ok(value));
        }
    });
    Ok(promise.into())
}

fn open(cx: &mut Cx) -> JsResult<Place> {
    let window = cx.window();
    if !window.origin.is_tuple() {
        return cx.throw("SecurityError", "This document has no origin to have cookies for");
    }
    Ok(of_window(&window))
}

/// What the first argument is: a name, or options.
fn name_or_options(cx: &mut Cx) -> JsResult<Result<String, Option<ObjectId>>> {
    match cx.arg(0) {
        Value::Object(_) | Value::Undefined | Value::Null => Ok(Err(cx.dict(0)?)),
        _ => Ok(Ok(cx.string(0)?)),
    }
}

/// <https://cookiestore.spec.whatwg.org/#query-cookies-algorithm>
fn query(cx: &mut Cx, needs_filter: bool) -> JsResult<Vec<Item>> {
    let asked = name_or_options(cx)?;
    let (jar, mut url, access) = open(cx)?;
    let name = match asked {
        Ok(name) => Some(name),
        Err(options) => {
            let (name, address) = (cx.member_string(options, "name")?, cx.member_string(options, "url")?);
            if needs_filter && name.is_none() && address.is_none() {
                return cx.type_error("The options say nothing about the cookie");
            }
            if let Some(address) = address {
                let mut own = url.clone();
                own.set_fragment(None);
                let Some(mut other) = url.join(&address).ok() else {
                    return cx.type_error("The address is not valid");
                };
                other.set_fragment(None);
                if other != own {
                    return cx.type_error("The address is not that of the document");
                }
                url = other;
            }
            name
        }
    };
    let name = name.map(|name| trim(&name).to_owned());
    let found = jar.list(&url, &access).into_iter().filter(|c| name.as_ref().is_none_or(|n| *n == c.name));
    Ok(found.map(|Cookie { name, value, .. }| Item { name, value }).collect())
}

fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t'])
}

/// In milliseconds since 1970.
fn now() -> f64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |time| time.as_secs_f64() * 1000.0)
}

/// What to set, in the words of the `Set-Cookie` header.
struct Draft {
    name: String,
    value: String,
    domain: Option<String>,
    path: String,
    /// In seconds.
    max_age: Option<f64>,
    same_site: String,
    is_partitioned: bool,
}

impl Draft {
    /// <https://cookiestore.spec.whatwg.org/#set-cookie-algorithm>
    fn set(self, cx: &mut Cx) -> JsResult {
        let (jar, url, access) = open(cx)?;
        let (name, value) = (trim(&self.name), trim(&self.value));
        let texts = [name, value, &self.path, self.domain.as_deref().unwrap_or("")];
        let is_bad = |c: char| c == ';' || (c < ' ' && c != '\t') || c == '\x7F';
        if texts.iter().any(|text| text.contains(is_bad)) {
            return cx.type_error("The cookie has a character that is not allowed");
        }
        if name.contains('=') || (name.is_empty() && value.contains('=')) {
            return cx.type_error("The name of the cookie would not be clear");
        }
        let path = if self.path.is_empty() { default_path(url.path()) } else { self.path.clone() };
        let domain = self.domain.as_deref();
        if !path.starts_with('/') || domain.is_some_and(|domain| domain.starts_with('.')) {
            return cx.type_error("The path or domain is not valid");
        }
        if path.len() > 1024 || domain.is_some_and(|domain| domain.len() > 1024) {
            return cx.type_error("The path or domain is too long");
        }
        let mut text = format!("{name}={value}; Path={path}; Secure; SameSite={}", self.same_site);
        if let Some(domain) = domain {
            text += &format!("; Domain={domain}");
        }
        if let Some(age) = self.max_age {
            text += &format!("; Max-Age={}", age.clamp(0.0, 1e12) as u64);
        }
        if self.is_partitioned {
            text += "; Partitioned";
        }
        if !jar.set(&url, &text, &access) {
            return cx.type_error("The cookie cannot be set here");
        }
        settle(cx, |_| Value::Undefined)
    }
}

fn same_site(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<String> {
    let given = cx.member_string(options, "sameSite")?.unwrap_or_else(|| "strict".to_owned());
    if matches!(given.as_str(), "strict" | "lax" | "none") {
        Ok(given)
    } else {
        cx.type_error(&format!("'{given}' is not a value of sameSite"))
    }
}

fn nullable_member(cx: &mut Cx, options: Option<ObjectId>, name: &str) -> JsResult<Option<Value>> {
    Ok(cx.member(options, name)?.filter(|value| *value != Value::Null))
}

fn set(cx: &mut Cx) -> JsResult {
    if cx.arg_count() > 1 {
        let (name, value) = (cx.string(0)?, cx.string(1)?);
        let (path, same_site) = ("/".to_owned(), "strict".to_owned());
        let draft =
            Draft { name, value, domain: None, path, max_age: None, same_site, is_partitioned: false };
        return draft.set(cx);
    }
    let options = cx.dict(0)?;
    let domain = nullable_member(cx, options, "domain")?.map(|domain| cx.text(domain)).transpose()?;
    let expires = nullable_member(cx, options, "expires")?.map(|time| cx.finite(time)).transpose()?;
    let max_age = nullable_member(cx, options, "maxAge")?.map(|age| cx.vm.to_number(age)).transpose()?;
    let name = cx.member_string(options, "name")?;
    let is_partitioned = cx.member_bool(options, "partitioned")?;
    let path = cx.member_string(options, "path")?.unwrap_or_else(|| "/".to_owned());
    let same_site = same_site(cx, options)?;
    let (Some(name), Some(value)) = (name, cx.member_string(options, "value")?) else {
        return cx.type_error("The cookie needs a name and a value");
    };
    if expires.is_some() && max_age.is_some() {
        return cx.type_error("Only one of expires and maxAge can be given");
    }
    // Rounded up, so that what is still to come is not over.
    let left = |time: f64| ((time - now()) / 1000.0).ceil();
    let max_age = max_age.map(|age| if age.is_nan() { 0.0 } else { age.trunc() }).or(expires.map(left));
    Draft { name, value, domain, path, max_age, same_site, is_partitioned }.set(cx)
}

/// <https://cookiestore.spec.whatwg.org/#delete-cookie-algorithm>
fn delete(cx: &mut Cx) -> JsResult {
    let (name, domain, path, is_partitioned) = match name_or_options(cx)? {
        Ok(name) => (Some(name), None, None, false),
        Err(options) => {
            let domain = nullable_member(cx, options, "domain")?.map(|domain| cx.text(domain)).transpose()?;
            let name = cx.member_string(options, "name")?;
            let is_partitioned = cx.member_bool(options, "partitioned")?;
            (name, domain, cx.member_string(options, "path")?, is_partitioned)
        }
    };
    let Some(name) = name else { return cx.type_error("The cookie needs a name") };
    // One without a name needs a value to be one at all.
    let value = if trim(&name).is_empty() { "x" } else { "" }.to_owned();
    let (path, same_site) = (path.unwrap_or_else(|| "/".to_owned()), "strict".to_owned());
    Draft { name, value, domain, path, max_age: Some(0.0), same_site, is_partitioned }.set(cx)
}

pub const COOKIE_STORE: Interface =
    interface("CookieStore").with_service_workers().extends("EventTarget").secure().members(&[
        Async("get", 0, |cx| {
            let found = query(cx, true)?.into_iter().next();
            settle(cx, move |cx| found.map_or(Value::Null, |item| item.make(cx, true)))
        }),
        Async("getAll", 0, |cx| {
            let found = query(cx, false)?;
            settle(cx, move |cx| {
                let items = found.iter().map(|item| item.make(cx, true)).collect();
                cx.vm.new_array(items).into()
            })
        }),
        Async("set", 1, set),
        Async("delete", 1, delete),
        InWindows(&Handler("onchange")),
    ]);

/// `cookieStore` of windows and service workers
pub const STORE: Member = Get("cookieStore", store);
