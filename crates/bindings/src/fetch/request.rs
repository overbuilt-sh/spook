//! <https://fetch.spec.whatwg.org/#request-class>

use super::body::{BODY, Body, from_init};
use super::headers::{self, Guard, Headers};
use crate::embedder::{CacheMode, Credentials, Mode, Priority, Redirect, ReferrerPolicy};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::rc::Rc;
use url::Url;

pub struct RequestState {
    pub url: Url,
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
    pub priority: Priority,
    pub signal: Value,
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
fn normal_method(method: String) -> String {
    let upper = method.to_ascii_uppercase();
    if matches!(upper.as_str(), "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT") {
        upper
    } else {
        method
    }
}

/// The request for `new Request(input, init)` and `fetch(input, init)`.
pub fn from_arguments(cx: &mut Cx) -> JsResult<RequestState> {
    let (input, init) = (cx.arg(0), cx.dict(1)?);
    let from = cx.state_of::<RequestState>(input);
    let url = match &from {
        Some(request) => request.url.clone(),
        None => {
            let address = cx.string(0)?;
            let document = cx.window().document.get();
            let url = cx.world.resolve_utf8(document, &address);
            match url.filter(|u| u.username().is_empty() && u.password().is_none()) {
                Some(url) => url,
                None => return cx.type_error("The address is not valid"),
            }
        }
    };
    let given = cx.member_string(init, "mode")?;
    let mode = choice(cx, given, MODES)?;
    if mode == Some(Mode::Navigate) {
        return cx.type_error("Scripts cannot make navigation requests");
    }
    let mode = mode.or(from.as_ref().map(|r| r.mode)).unwrap_or(Mode::Cors);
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
    let referrer = match cx.member_string(init, "referrer")? {
        Some(referrer) if referrer.is_empty() => "no-referrer".to_owned(),
        Some(referrer) => {
            let document = cx.window().document.get();
            match cx.world.resolve_utf8(document, &referrer) {
                Some(url) => url.to_string(),
                None => return cx.type_error("The referrer is not valid"),
            }
        }
        None => from.as_ref().map_or_else(|| "about:client".to_owned(), |r| r.referrer.clone()),
    };
    let known = from.as_ref();
    let referrer_policy = match cx.member_string(init, "referrerPolicy")?.as_deref() {
        None => known.map_or(ReferrerPolicy::Unset, |r| r.referrer_policy),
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
    // A signal of its own that follows the given one.
    let any = cx.vm.builtin("AbortSignal.any")?;
    let sources = cx.vm.new_array(signal.into_iter().collect()).into();
    let signal = cx.vm.call(any, Value::Undefined, &[sources])?;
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
        priority: priority.or(known.map(|r| r.priority)).unwrap_or_default(),
        signal,
    })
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
        let state = from_arguments(cx)?;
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
        Get("destination", |cx| cx.new_string("")),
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
        Get("isReloadNavigation", |_| Ok(Value::FALSE)),
        Get("isHistoryNavigation", |_| Ok(Value::FALSE)),
        Get("signal", |cx| Ok(cx.state::<RequestState>()?.signal)),
        Get("duplex", |cx| cx.new_string("half")),
        Method("clone", 0, |cx| {
            let state = cx.state::<RequestState>()?;
            state.body.check_usable(cx)?;
            let guard = if state.mode == Mode::NoCors { Guard::RequestNoCors } else { Guard::Request };
            let list = headers::list(cx, state.headers);
            let headers = headers::object(cx, list, guard)?;
            let body = state.body.copy(cx)?;
            cx.create(
                "Request",
                RequestState {
                    url: state.url.clone(),
                    method: state.method.clone(),
                    headers,
                    body,
                    referrer: state.referrer.clone(),
                    integrity: state.integrity.clone(),
                    ..*state
                },
            )
        }),
    ])
    .mixins(&[BODY]);
