//! <https://fetch.spec.whatwg.org/#response-class>

use super::arriving::Arriving;
use super::body::{BODY, Body, from_init};
use super::headers::{self, Guard};
use super::request::add_type;
use crate::embedder::{Response, ResponseKind};
use crate::webidl::Member::{Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use spook_storage::Answer;
use std::rc::Rc;
use url::Url;

pub struct ResponseState {
    kind: &'static str,
    /// Without its fragment, or empty.
    url: String,
    redirected: bool,
    status: u16,
    status_text: String,
    pub headers: Value,
    pub body: Rc<Body>,
    /// What there is if none of the above says it. Scripts must not learn any of
    /// this, but can store it, and answer others with it.
    /// <https://fetch.spec.whatwg.org/#concept-internal-response>
    hidden: Option<Hidden>,
}

#[derive(Clone)]
struct Hidden {
    /// Without its body.
    answer: Rc<Answer>,
    body: Rc<Body>,
}

impl State for ResponseState {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.headers);
        self.body.trace(tracer);
        self.hidden.iter().for_each(|hidden| hidden.body.trace(tracer));
    }
}

impl ResponseState {
    /// Whether this stands for one that did not come.
    pub fn is_error(&self) -> bool {
        self.kind == "error"
    }

    /// <https://fetch.spec.whatwg.org/#ok-status>
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

const KINDS: [&str; 6] = ["basic", "cors", "default", "error", "opaque", "opaqueredirect"];

/// What the network answered to a request with this method, as far as scripts may
/// have it.
pub fn answer(response: Response, method: &str) -> Answer {
    let mut url = response.url;
    url.set_fragment(None);
    let kind = match response.kind {
        ResponseKind::Basic => "basic",
        ResponseKind::Cors => "cors",
        ResponseKind::Opaque => "opaque",
        ResponseKind::OpaqueRedirect => "opaqueredirect",
        ResponseKind::Made => "default",
    };
    // Cookies are none of a script's business.
    let is_shown = |(name, _): &(String, String)| {
        !matches!(name.to_ascii_lowercase().as_str(), "set-cookie" | "set-cookie2")
    };
    let has_body = method != "HEAD" && !matches!(response.status, 101 | 103 | 204 | 205 | 304);
    Answer {
        kind: kind.to_owned(),
        url: url.into(),
        redirected: response.redirected,
        is_anonymous: response.is_anonymous,
        status: response.status,
        status_text: response.status_text,
        headers: response.headers.into_iter().filter(is_shown).collect(),
        body: has_body.then(|| response.body.into()),
    }
}

/// The other way around. `url` is what counts if the answer has no address, as a
/// script made it.
pub fn from_answer(answer: Answer, url: &Url) -> Response {
    let kind = match answer.kind.as_str() {
        "cors" => ResponseKind::Cors,
        "opaque" => ResponseKind::Opaque,
        "opaqueredirect" => ResponseKind::OpaqueRedirect,
        "default" => ResponseKind::Made,
        _ => ResponseKind::Basic,
    };
    let url = Url::parse(&answer.url).unwrap_or_else(|_| url.clone());
    let body = answer.body.map(|body| body.to_vec()).unwrap_or_default();
    Response {
        redirected: answer.redirected,
        is_anonymous: answer.is_anonymous,
        status: answer.status,
        status_text: answer.status_text,
        headers: answer.headers,
        kind,
        ..Response::found(url, "", body)
    }
}

/// The object for an answer, which tells no more than that there is one if it is
/// hidden.
pub fn object(cx: &mut Cx, mut answer: Answer) -> JsResult {
    let body = Body::of_bytes(answer.body.take());
    object_with(cx, answer, body)
}

/// The same for one that began to arrive.
pub fn arriving(cx: &mut Cx, response: Response, method: &str, body: Rc<Arriving>) -> JsResult {
    let mut answer = answer(response, method);
    let body = answer.body.take().map_or_else(|| Body::new(None), |_| Body::arriving(body));
    object_with(cx, answer, body)
}

fn object_with(cx: &mut Cx, answer: Answer, body: Rc<Body>) -> JsResult {
    let kind = KINDS.into_iter().find(|kind| *kind == answer.kind).unwrap_or("error");
    let (hidden, shown, body) = if answer.is_hidden() {
        // Where a redirect was is known to whoever asked.
        let url = if kind == "opaqueredirect" { answer.url.clone() } else { Default::default() };
        let shown = Answer { url, ..Answer::default() };
        (Some(Hidden { answer: Rc::new(answer), body }), shown, Body::new(None))
    } else {
        (None, answer, body)
    };
    let state = ResponseState {
        kind,
        url: shown.url,
        redirected: shown.redirected,
        status: shown.status,
        status_text: shown.status_text,
        headers: headers::object(cx, shown.headers, Guard::Immutable)?,
        body,
        hidden,
    };
    cx.create("Response", state)
}

impl ResponseState {
    /// All of a response but its [content](Self::content).
    pub fn answer(&self, cx: &Cx) -> Answer {
        match &self.hidden {
            Some(hidden) => (*hidden.answer).clone(),
            None => Answer {
                kind: self.kind.to_owned(),
                url: self.url.clone(),
                redirected: self.redirected,
                status: self.status,
                status_text: self.status_text.clone(),
                headers: headers::list(cx, self.headers),
                body: None,
                ..Answer::default()
            },
        }
    }

    /// The body, for whoever may see it even if the script may not. As the script
    /// has no way to use that up, this does not either.
    pub fn content(&self, cx: &mut Cx) -> JsResult<Rc<Body>> {
        match &self.hidden {
            Some(hidden) => hidden.body.copy(cx),
            None => Ok(self.body.clone()),
        }
    }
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
        hidden: None,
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
                    hidden: None,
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
                    hidden: None,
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
            let hidden = match &state.hidden {
                Some(Hidden { answer, body }) => {
                    Some(Hidden { answer: answer.clone(), body: body.copy(cx)? })
                }
                None => None,
            };
            cx.create("Response", ResponseState { url, status_text, headers, body, hidden, ..*state })
        }),
    ])
    .mixins(&[BODY]);
