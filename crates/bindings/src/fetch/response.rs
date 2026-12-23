//! <https://fetch.spec.whatwg.org/#response-class>

use super::body::{BODY, Body, from_init};
use super::headers::{self, Guard};
use super::request::add_type;
use crate::embedder::{Response, ResponseKind};
use crate::webidl::Member::{Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::rc::Rc;

pub struct ResponseState {
    kind: &'static str,
    /// Without its fragment, or empty.
    url: String,
    redirected: bool,
    status: u16,
    status_text: String,
    pub headers: Value,
    pub body: Rc<Body>,
}

impl State for ResponseState {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.headers);
        self.body.trace(tracer);
    }
}

impl ResponseState {
    /// <https://fetch.spec.whatwg.org/#ok-status>
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// The object for what the network answered to a request with this method.
pub fn object(cx: &mut Cx, response: Response, method: &str) -> JsResult {
    let mut url = response.url;
    url.set_fragment(None);
    let hidden = |kind: &'static str| {
        move |headers| ResponseState {
            kind,
            url: String::new(),
            redirected: false,
            status: 0,
            status_text: String::new(),
            headers,
            body: Body::new(None),
        }
    };
    let state = match response.kind {
        ResponseKind::Opaque => hidden("opaque")(headers::object(cx, Vec::new(), Guard::Immutable)?),
        ResponseKind::OpaqueRedirect => {
            hidden("opaqueredirect")(headers::object(cx, Vec::new(), Guard::Immutable)?)
        }
        kind => {
            // Cookies are none of a script's business.
            let is_shown = |(name, _): &(String, String)| {
                !matches!(name.to_ascii_lowercase().as_str(), "set-cookie" | "set-cookie2")
            };
            let list = response.headers.into_iter().filter(is_shown).collect();
            let has_body = method != "HEAD" && !matches!(response.status, 101 | 103 | 204 | 205 | 304);
            ResponseState {
                kind: if kind == ResponseKind::Cors { "cors" } else { "basic" },
                url: url.into(),
                redirected: response.redirected,
                status: response.status,
                status_text: response.status_text,
                headers: headers::object(cx, list, Guard::Immutable)?,
                body: Body::new(has_body.then_some(response.body)),
            }
        }
    };
    cx.create("Response", state)
}

/// A response that a script makes: <https://fetch.spec.whatwg.org/#initialize-a-response>
fn from_script(cx: &mut Cx, body: Option<(Rc<Body>, Option<String>)>) -> JsResult<ResponseState> {
    let init = cx.dict(1)?;
    let status = match cx.member(init, "status")? {
        Some(status) => cx.vm.to_uint32(status)? as u16,
        None => 200,
    };
    if !(200..=599).contains(&status) {
        let error = cx.vm.new_error_named("RangeError", "The status is not between 200 and 599");
        return Err(spook_js::Error::Exception(error.into()));
    }
    let status_text = cx.member_string(init, "statusText")?.unwrap_or_default();
    let is_reason = |c: char| c == '\t' || (' '..='\u{FF}').contains(&c) && c != '\u{7F}';
    if !status_text.chars().all(is_reason) {
        return cx.type_error("The status text is not valid");
    }
    let headers = headers::object(cx, Vec::new(), Guard::Response)?;
    if let Some(given) = cx.member(init, "headers")? {
        headers::fill(cx, headers, given)?;
    }
    let mut content = Body::new(None);
    if let Some((body, kind)) = body {
        if matches!(status, 204 | 205 | 304) {
            return cx.type_error("A response with this status has no body");
        }
        add_type(cx, headers, kind)?;
        content = body;
    }
    Ok(ResponseState {
        kind: "default",
        url: String::new(),
        redirected: false,
        status,
        status_text,
        headers,
        body: content,
    })
}

pub const RESPONSE: Interface = interface("Response")
    .everywhere()
    .constructor(0, |cx| {
        let body = cx.arg(0);
        let body = if body.is_nullish() { None } else { Some(from_init(cx, body, false)?) };
        let state = from_script(cx, body)?;
        cx.construct(state)
    })
    .members(&[
        Static("error", 0, |cx| {
            let headers = headers::object(cx, Vec::new(), Guard::Immutable)?;
            cx.create(
                "Response",
                ResponseState {
                    kind: "error",
                    url: String::new(),
                    redirected: false,
                    status: 0,
                    status_text: String::new(),
                    headers,
                    body: Body::new(None),
                },
            )
        }),
        Static("redirect", 1, |cx| {
            let address = cx.string(0)?;
            let status = if cx.has(1) { cx.ulong(1)? as u16 } else { 302 };
            let document = cx.window().document.get();
            let Some(url) = cx.world.resolve_utf8(document, &address) else {
                return cx.type_error("The address is not valid");
            };
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                let error = cx.vm.new_error_named("RangeError", "The status is not one of a redirect");
                return Err(spook_js::Error::Exception(error.into()));
            }
            let headers = headers::object(cx, vec![("location".to_owned(), url.into())], Guard::Immutable)?;
            cx.create(
                "Response",
                ResponseState {
                    kind: "default",
                    url: String::new(),
                    redirected: false,
                    status,
                    status_text: String::new(),
                    headers,
                    body: Body::new(None),
                },
            )
        }),
        Static("json", 1, |cx| {
            let stringify = cx.vm.builtin("JSON.stringify")?;
            let text = cx.vm.call(stringify, Value::Undefined, &[cx.arg(0)])?;
            if text.is_undefined() {
                return cx.type_error("The value cannot be written as JSON");
            }
            let bytes = cx.text(text)?.into_bytes();
            let state = from_script(cx, Some((Body::new(Some(bytes)), Some("application/json".to_owned()))))?;
            cx.create("Response", state)
        }),
        Get("type", |cx| {
            let state = cx.state::<ResponseState>()?;
            cx.new_string(state.kind)
        }),
        Get("url", |cx| {
            let state = cx.state::<ResponseState>()?;
            cx.new_string(&state.url)
        }),
        Get("redirected", |cx| Ok(cx.state::<ResponseState>()?.redirected.into())),
        Get("status", |cx| Ok(u32::from(cx.state::<ResponseState>()?.status).into())),
        Get("ok", |cx| Ok(cx.state::<ResponseState>()?.is_ok().into())),
        Get("statusText", |cx| {
            let state = cx.state::<ResponseState>()?;
            cx.new_string(&state.status_text)
        }),
        Get("headers", |cx| Ok(cx.state::<ResponseState>()?.headers)),
        Method("clone", 0, |cx| {
            let state = cx.state::<ResponseState>()?;
            state.body.check_usable(cx)?;
            let list = headers::list(cx, state.headers);
            let guard = if state.kind == "default" { Guard::Response } else { Guard::Immutable };
            let headers = headers::object(cx, list, guard)?;
            let body = state.body.copy(cx)?;
            let (url, status_text) = (state.url.clone(), state.status_text.clone());
            cx.create("Response", ResponseState { url, status_text, headers, body, ..*state })
        }),
    ])
    .mixins(&[BODY]);
