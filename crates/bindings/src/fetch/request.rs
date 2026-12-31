//! <https://fetch.spec.whatwg.org/#request-class>

use super::body::{BODY, Body, from_init};
use super::headers::{self, Guard, Headers};
use crate::embedder::{CacheMode, Credentials, Mode, Priority, Redirect, ReferrerPolicy, Request, Revisit};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_net::{KeptBlob, Place, Way};
use spook_storage::Asked;
use std::rc::Rc;
use url::Url;

pub struct RequestState {
    pub url: Url,
    /// What was at that address when this was made, if it is one of a blob.
    pub blob: Option<KeptBlob>,
    pub method: String,
    pub headers: Value,
    pub body: Rc<Body>,
    pub mode: Mode,
    pub credentials: Credentials,
    pub redirect: Redirect,
    /// "about:client", "no-referrer" or an address.
    pub referrer: String,
    pub referrer_policy: ReferrerPolicy,
    pub cache: CacheMode,
    pub integrity: String,
    pub keepalive: bool,
    /// Only what service workers see has this, and what is kept of that.
    revisit: Revisit,
    pub priority: Priority,
    /// Set for a navigation that a service worker sees, and as long as the worker
    /// changes nothing.
    pub maker: Option<Rc<Maker>>,
    /// What it is for, if it is not from a script.
    pub destination: &'static str,
    pub signal: Value,
}

/// Who really asks, if a service worker passes a request on.
pub struct Maker {
    pub client: Option<Url>,
    pub place: Option<Place>,
    pub way: Way,
    pub is_by_user: bool,
}

impl State for RequestState {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.headers);
        self.body.trace(tracer);
        tracer.value(self.signal);
    }
}

fn choice<T: Copy>(cx: &mut Cx, given: Option<String>, known: &[(&str, T)]) -> JsResult<Option<T>> {
    let Some(given) = given else { return Ok(None) };
    match known.iter().find(|(name, _)| *name == given) {
        Some((_, value)) => Ok(Some(*value)),
        None => cx.type_error(&format!("'{given}' is not one of the known values")),
    }
}

const MODES: &[(&str, Mode)] = &[
    ("cors", Mode::Cors),
    ("no-cors", Mode::NoCors),
    ("same-origin", Mode::SameOrigin),
    ("navigate", Mode::Navigate),
];
const CREDENTIALS: &[(&str, Credentials)] = &[
    ("same-origin", Credentials::SameOrigin),
    ("include", Credentials::Include),
    ("omit", Credentials::Omit),
];
const REVISITS: &[(&str, Revisit)] =
    &[("", Revisit::No), ("reload", Revisit::Reload), ("history", Revisit::History)];

const CACHE_MODES: &[(&str, CacheMode)] = &[
    ("default", CacheMode::Default),
    ("no-store", CacheMode::NoStore),
    ("reload", CacheMode::Reload),
    ("no-cache", CacheMode::NoCache),
    ("force-cache", CacheMode::ForceCache),
    ("only-if-cached", CacheMode::OnlyIfCached),
];
const PRIORITIES: &[(&str, Priority)] =
    &[("high", Priority::High), ("low", Priority::Low), ("auto", Priority::Auto)];
const REDIRECTS: &[(&str, Redirect)] =
    &[("follow", Redirect::Follow), ("error", Redirect::Error), ("manual", Redirect::Manual)];

fn name_of<T: PartialEq>(known: &'static [(&'static str, T)], value: &T) -> &'static str {
    known.iter().find(|(_, v)| v == value).map_or("", |(name, _)| name)
}

/// <https://fetch.spec.whatwg.org/#concept-method-normalize>
pub fn normal_method(method: String) -> String {
    let upper = method.to_ascii_uppercase();
    if matches!(upper.as_str(), "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT") {
        upper
    } else {
        method
    }
}

/// Whether a dictionary has anything that a request knows.
fn has_members(cx: &mut Cx, init: Option<ObjectId>) -> JsResult<bool> {
    let names = [
        "method",
        "headers",
        "body",
        "referrer",
        "referrerPolicy",
        "mode",
        "credentials",
        "cache",
        "redirect",
        "integrity",
        "keepalive",
        "signal",
        "duplex",
        "priority",
        "window",
    ];
    for name in names {
        if cx.member(init, name)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The address that a script gave for a request.
pub fn address(cx: &mut Cx, input: Value) -> JsResult<Url> {
    let address = cx.text(input)?;
    let document = cx.window().document.get();
    let url = cx.world.resolve_utf8(document, &address);
    match url.filter(|u| u.username().is_empty() && u.password().is_none()) {
        Some(url) => Ok(url),
        None => cx.type_error("The address is not valid"),
    }
}

/// The request for `new Request(input, init)` and `fetch(input, init)`.
pub fn from_input(cx: &mut Cx, input: Value, init: Value) -> JsResult<RequestState> {
    let init = cx.to_dict(init)?;
    let from = cx.state_of::<RequestState>(input);
    let url = match &from {
        Some(request) => request.url.clone(),
        None => address(cx, input)?,
    };
    let blob = match &from {
        Some(request) => request.blob.clone(),
        None => cx.world.commons.shared.blobs.keep(&url, &cx.window().owner()),
    };
    let given = cx.member_string(init, "mode")?;
    let mode = choice(cx, given, MODES)?;
    if mode == Some(Mode::Navigate) {
        return cx.type_error("Scripts cannot make navigation requests");
    }
    if cx.member(init, "window")?.is_some_and(|window| window != Value::Null) {
        return cx.type_error("The window can only be null");
    }
    let is_changed = has_members(cx, init)?;
    let mut mode = mode.or(from.as_ref().map(|r| r.mode)).unwrap_or(Mode::Cors);
    // Only the browser goes somewhere, and what a script changed is its own.
    if mode == Mode::Navigate && is_changed {
        mode = Mode::SameOrigin;
    }
    let given = cx.member_string(init, "credentials")?;
    let credentials = choice(cx, given, CREDENTIALS)?.or(from.as_ref().map(|r| r.credentials));
    let given = cx.member_string(init, "priority")?;
    let priority = choice(cx, given, PRIORITIES)?;
    let given = cx.member_string(init, "redirect")?;
    let redirect = choice(cx, given, REDIRECTS)?.or(from.as_ref().map(|r| r.redirect));
    let method = match cx.member_string(init, "method")? {
        Some(method) if !headers::is_token(&method) || headers::is_forbidden_method(&method) => {
            return cx.type_error("The method is not allowed");
        }
        Some(method) => normal_method(method),
        None => from.as_ref().map_or_else(|| "GET".to_owned(), |r| r.method.clone()),
    };
    if mode == Mode::NoCors && !matches!(method.as_str(), "GET" | "HEAD" | "POST") {
        return cx.type_error("The method needs another mode");
    }
    let text = |cx: &mut Cx, name: &str, default: &str| {
        Ok(cx.member_string(init, name)?.unwrap_or_else(|| default.to_owned()))
    };
    let unchanged = from.as_ref().filter(|_| !is_changed);
    let referrer = match cx.member_string(init, "referrer")? {
        Some(referrer) if referrer.is_empty() => "no-referrer".to_owned(),
        Some(referrer) => {
            let document = cx.window().document.get();
            match cx.world.resolve_utf8(document, &referrer) {
                // Only what is of the same origin may stand for the page.
                Some(url) if url.origin() == cx.window().origin => url.to_string(),
                Some(_) => "about:client".to_owned(),
                None => return cx.type_error("The referrer is not valid"),
            }
        }
        None => unchanged.map_or_else(|| "about:client".to_owned(), |r| r.referrer.clone()),
    };
    let known = from.as_ref();
    let referrer_policy = match cx.member_string(init, "referrerPolicy")?.as_deref() {
        None => unchanged.map_or(ReferrerPolicy::Unset, |r| r.referrer_policy),
        Some("") => ReferrerPolicy::Unset,
        Some(name) => match ReferrerPolicy::from_name(name).filter(|policy| policy.name() == name) {
            Some(policy) => policy,
            None => return cx.type_error("There is no such referrer policy"),
        },
    };
    let given = cx.member_string(init, "cache")?;
    let cache = choice(cx, given, CACHE_MODES)?.or(known.map(|r| r.cache)).unwrap_or_default();
    if cache == CacheMode::OnlyIfCached && mode != Mode::SameOrigin {
        return cx.type_error("Only requests to the same origin can do without the network");
    }
    let integrity = text(cx, "integrity", known.map_or("", |r| &r.integrity))?;
    let keepalive = match cx.member(init, "keepalive")? {
        Some(value) => cx.vm.to_boolean(value),
        None => known.is_some_and(|r| r.keepalive),
    };
    let signal = match cx.member(init, "signal")? {
        Some(Value::Null) => None,
        Some(signal) if cx.is(signal, "AbortSignal") => Some(signal),
        Some(_) => return cx.type_error("The signal is not an AbortSignal"),
        None => known.map(|r| r.signal),
    };
    let signal = following(cx, signal)?;
    let guard = if mode == Mode::NoCors { Guard::RequestNoCors } else { Guard::Request };
    let list = headers::object(cx, Vec::new(), guard)?;
    match cx.member(init, "headers")? {
        Some(given) => headers::fill(cx, list, given)?,
        None => {
            if let Some(request) = known {
                headers::fill(cx, list, request.headers)?;
            }
        }
    }
    let given = cx.member_string(init, "duplex")?;
    let duplex = choice(cx, given, &[("half", ())])?;
    let body = match cx.member(init, "body")?.filter(|b| *b != Value::Null) {
        Some(_) if matches!(method.as_str(), "GET" | "HEAD") => {
            return cx.type_error("This method cannot have a body");
        }
        Some(body) => {
            let (body, kind) = from_init(cx, body, keepalive)?;
            add_type(cx, list, kind)?;
            if body.is_from_script && duplex.is_none() {
                return cx.type_error("A stream needs the option 'duplex'");
            }
            body
        }
        None => match known {
            Some(request) if !request.body.is_none() => {
                if matches!(method.as_str(), "GET" | "HEAD") {
                    return cx.type_error("This method cannot have a body");
                }
                request.body.check_usable(cx)?;
                request.body.proxy(cx)?
            }
            _ => Body::new(None),
        },
    };
    if body.is_from_script && !matches!(mode, Mode::SameOrigin | Mode::Cors) {
        return cx.type_error("A stream needs another mode");
    }
    Ok(RequestState {
        url,
        blob,
        method,
        headers: list,
        body,
        mode,
        credentials: credentials.unwrap_or(Credentials::SameOrigin),
        redirect: redirect.unwrap_or(Redirect::Follow),
        referrer,
        referrer_policy,
        cache,
        integrity,
        keepalive,
        revisit: Revisit::No,
        maker: unchanged.and_then(|request| request.maker.clone()),
        priority: priority.or(known.map(|r| r.priority)).unwrap_or_default(),
        destination: "",
        signal,
    })
}

/// The object for a request that someone else makes, as a service worker sees it.
pub fn seen(cx: &mut Cx, request: Request, signal: Value) -> JsResult {
    let accept = request.usual_accept();
    let mut headers = request.headers;
    if let Some(id) = request.events.filter(|id| !id.is_empty()) {
        headers.push(("last-event-id".to_owned(), id.bytes().map(char::from).collect()));
    }
    if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("accept")) {
        headers.push(("Accept".to_owned(), accept.to_owned()));
    }
    let mut way = request.way;
    way.is_passed = true;
    let maker = Maker { client: request.client, place: request.place, way, is_by_user: request.is_by_user };
    let state = RequestState {
        maker: (request.mode == Mode::Navigate).then(|| Rc::new(maker)),
        url: request.url,
        blob: request.blob,
        method: request.method,
        headers: headers::object(cx, headers, Guard::Immutable)?,
        body: Body::new(request.body),
        mode: request.mode,
        credentials: request.credentials,
        // Whoever goes there follows redirects by itself.
        redirect: if request.mode == Mode::Navigate { Redirect::Manual } else { request.redirect },
        referrer: request.referrer.map_or_else(|| "no-referrer".to_owned(), String::from),
        referrer_policy: request.referrer_policy.or(ReferrerPolicy::StrictOriginWhenCrossOrigin),
        cache: request.cache,
        integrity: request.integrity,
        keepalive: request.keepalive,
        revisit: request.revisit,
        priority: request.priority,
        destination: request.destination.name(),
        signal,
    };
    cx.create("Request", state)
}

/// A signal of its own for a request, which follows the given one.
fn following(cx: &mut Cx, signal: Option<Value>) -> JsResult {
    let any = cx.vm.builtin("AbortSignal.any")?;
    let sources = cx.vm.new_array(signal.into_iter().collect()).into();
    cx.vm.call(any, Value::Undefined, &[sources])
}

impl RequestState {
    /// What a cache keeps of this.
    pub fn asked(&self, cx: &Cx) -> Asked {
        let others = [
            ("mode", name_of(MODES, &self.mode)),
            ("credentials", name_of(CREDENTIALS, &self.credentials)),
            ("redirect", name_of(REDIRECTS, &self.redirect)),
            ("referrer", &self.referrer),
            ("referrerPolicy", self.referrer_policy.name()),
            ("cache", name_of(CACHE_MODES, &self.cache)),
            ("integrity", &self.integrity),
            ("keepalive", if self.keepalive { "true" } else { "" }),
            ("revisit", name_of(REVISITS, &self.revisit)),
        ];
        Asked {
            method: self.method.clone(),
            url: self.url.to_string(),
            headers: headers::list(cx, self.headers),
            others: others.map(|(name, value)| (name.to_owned(), value.to_owned())).into(),
        }
    }
}

/// The object for a request that a cache kept.
pub fn object(cx: &mut Cx, asked: Asked) -> JsResult {
    let Ok(url) = Url::parse(&asked.url) else { return cx.type_error("The address is not valid") };
    let other = |name: &str| {
        let found = asked.others.iter().find(|(known, _)| known == name);
        found.map(|(_, value)| value.as_str()).unwrap_or_default()
    };
    fn known<T: Copy>(known: &[(&str, T)], name: &str, default: T) -> T {
        known.iter().find(|(known, _)| *known == name).map_or(default, |(_, value)| *value)
    }
    let state = RequestState {
        url,
        blob: None,
        mode: known(MODES, other("mode"), Mode::Cors),
        credentials: known(CREDENTIALS, other("credentials"), Credentials::SameOrigin),
        redirect: known(REDIRECTS, other("redirect"), Redirect::Follow),
        referrer: other("referrer").to_owned(),
        referrer_policy: ReferrerPolicy::from_name(other("referrerPolicy")).unwrap_or_default(),
        maker: None,
        cache: known(CACHE_MODES, other("cache"), CacheMode::Default),
        integrity: other("integrity").to_owned(),
        keepalive: !other("keepalive").is_empty(),
        revisit: known(REVISITS, other("revisit"), Revisit::No),
        priority: Priority::Auto,
        destination: "",
        method: asked.method,
        headers: headers::object(cx, asked.headers, Guard::Immutable)?,
        body: Body::new(None),
        signal: following(cx, None)?,
    };
    cx.create("Request", state)
}

/// The type that a body has by itself counts if no other is given.
pub fn add_type(cx: &mut Cx, list: Value, kind: Option<String>) -> JsResult<()> {
    if let (Some(state), Some(kind)) = (cx.state_of::<Headers>(list), kind) {
        let has_type = headers::get(&state.list.borrow(), "content-type").is_some();
        if !has_type {
            state.append(cx, "Content-Type", &kind)?;
        }
    }
    Ok(())
}

pub const REQUEST: Interface = interface("Request")
    .everywhere()
    .constructor(1, |cx| {
        let state = from_input(cx, cx.arg(0), cx.arg(1))?;
        cx.construct(state)
    })
    .members(&[
        Get("method", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(&state.method)
        }),
        Get("url", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(state.url.as_str())
        }),
        Get("headers", |cx| Ok(cx.state::<RequestState>()?.headers)),
        Get("destination", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(state.destination)
        }),
        Get("referrer", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(if state.referrer == "no-referrer" { "" } else { &state.referrer })
        }),
        Get("referrerPolicy", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(state.referrer_policy.name())
        }),
        Get("mode", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(name_of(MODES, &state.mode))
        }),
        Get("credentials", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(name_of(CREDENTIALS, &state.credentials))
        }),
        Get("cache", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(name_of(CACHE_MODES, &state.cache))
        }),
        Get("redirect", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(name_of(REDIRECTS, &state.redirect))
        }),
        Get("integrity", |cx| {
            let state = cx.state::<RequestState>()?;
            cx.new_string(&state.integrity)
        }),
        Get("keepalive", |cx| Ok(cx.state::<RequestState>()?.keepalive.into())),
        Get("isReloadNavigation", |cx| Ok((cx.state::<RequestState>()?.revisit == Revisit::Reload).into())),
        Get("isHistoryNavigation", |cx| Ok((cx.state::<RequestState>()?.revisit == Revisit::History).into())),
        Get("signal", |cx| Ok(cx.state::<RequestState>()?.signal)),
        Get("duplex", |cx| cx.new_string("half")),
        Method("clone", 0, |cx| {
            let state = cx.state::<RequestState>()?;
            state.body.check_usable(cx)?;
            let guard = if state.mode == Mode::NoCors { Guard::RequestNoCors } else { Guard::Request };
            let list = headers::list(cx, state.headers);
            let headers = headers::object(cx, list, guard)?;
            let body = state.body.copy(cx)?;
            let signal = following(cx, Some(state.signal))?;
            cx.create(
                "Request",
                RequestState {
                    url: state.url.clone(),
                    blob: state.blob.clone(),
                    method: state.method.clone(),
                    headers,
                    body,
                    referrer: state.referrer.clone(),
                    maker: state.maker.clone(),
                    integrity: state.integrity.clone(),
                    signal,
                    ..*state
                },
            )
        }),
    ])
    .mixins(&[BODY]);
