//! <https://fetch.spec.whatwg.org/#fetch-method>, <https://w3c.github.io/beacon/>

pub mod arriving;
pub mod blob;
pub mod body;
pub mod file_reader;
pub mod headers;
pub mod request;
pub mod response;
pub mod streaming;
pub mod xhr;

use crate::dom::abort;
use crate::embedder::{Credentials, Mode, Request};
use crate::streams::readable;
use crate::webidl::Cx;
use crate::window::Window;
use request::RequestState;
use spook_js::{Error, JsResult, Value};
use std::cell::Cell;
use std::rc::Rc;
use url::Url;

pub fn fetch(cx: &mut Cx) -> JsResult {
    let state = request::from_input(cx, cx.arg(0), cx.arg(1))?;
    let promise = cx.vm.new_host_promise();
    let signal = state.signal;
    if let Some(reason) = abort::reason(cx, signal) {
        if let stream @ Value::Object(_) = state.body.known_stream() {
            readable::cancel(cx, stream, reason);
        }
        cx.vm.settle_promise(promise, Err(reason));
        return Ok(promise.into());
    }
    let mut request = to_request(cx, &state);
    let id = Rc::new(Cell::new(None));
    let sent = id.clone();
    let stream = state.body.known_stream();
    abort::on_abort(cx, signal, vec![promise.into(), signal, stream], move |cx, values| {
        let reason = abort::reason(cx, values[1]).unwrap_or_default();
        if let Some(id) = id.get() {
            cx.world.clone().cancel_stream(cx, id, reason);
        }
        body::settle(cx, values[0], Err(Error::Exception(reason)));
        if !values[2].is_undefined() {
            readable::cancel(cx, values[2], reason);
        }
    });
    let (has_body, window) = (!state.body.is_none(), cx.window());
    // The network takes only all of a body at once.
    state.body.read_contents(cx, vec![promise.into(), signal], move |cx, values, bytes| match bytes {
        _ if abort::is_aborted(cx, values[1]) => {}
        Ok(bytes) => {
            request.body = has_body.then_some(bytes);
            // A stream may be of another window.
            sent.set(cx.in_realm(window.realm, |cx| send(cx, request, values[0])));
        }
        Err(_) => {
            let error = cx.type_error("Failed to fetch: the body of the request failed");
            body::settle(cx, values[0], error);
        }
    })?;
    Ok(promise.into())
}

/// What requests that go on without their page take of what is allowed.
struct Kept(Rc<Window>, usize);

impl Kept {
    /// <https://fetch.spec.whatwg.org/#http-network-or-cache-fetch>, step 8.11
    const MOST: usize = 64 * 1024;

    /// None if there is too much already.
    fn new(cx: &Cx, request: &Request) -> Option<Self> {
        let size = request.body.as_ref().filter(|_| request.keepalive).map_or(0, |body| body.len());
        let window = cx.window();
        let sum = window.kept_alive.get() + size;
        (sum <= Self::MOST).then(|| {
            window.kept_alive.set(sum);
            Self(window, size)
        })
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.0.kept_alive.update(|sum| sum - self.1);
    }
}

fn send(cx: &mut Cx, request: Request, promise: Value) -> Option<u64> {
    let method = request.method.clone();
    let Some(kept) = Kept::new(cx, &request) else {
        let error = cx.type_error("Failed to fetch: too much is to go on without the page");
        body::settle(cx, promise, error);
        return None;
    };
    let id = cx.stream(request, vec![promise], move |cx, values, result| {
        let made = match result {
            Ok((response, body)) => {
                body.keep_until_end(Box::new(kept));
                response::arriving(cx, response, &method, body)
            }
            Err(reason) => cx.type_error(&format!("Failed to fetch: {reason}")),
        };
        body::settle(cx, values[0], made);
    });
    Some(id)
}

/// The request without its body.
pub fn to_request(cx: &Cx, state: &RequestState) -> Request {
    let document = cx.window().document.get();
    let client = cx.world.info(document).client();
    let mut request = Request::get(state.url.clone(), client);
    request.blob.clone_from(&state.blob);
    request.method.clone_from(&state.method);
    request.headers = headers::list(cx, state.headers);
    request.mode = state.mode;
    request.initiator = "fetch";
    request.credentials = state.credentials;
    request.redirect = state.redirect;
    request.cache = state.cache;
    request.priority = state.priority;
    request.keepalive = state.keepalive;
    request.referrer_policy = state.referrer_policy;
    request.integrity.clone_from(&state.integrity);
    match state.referrer.as_str() {
        "about:client" => {}
        "no-referrer" => request.referrer = None,
        other => request.referrer = Url::parse(other).ok().or(request.referrer),
    }
    if let Some(maker) = &state.maker {
        request.client.clone_from(&maker.client);
        request.place.clone_from(&maker.place);
        (request.way, request.is_by_user) = (maker.way, maker.is_by_user);
    }
    request
}

/// `navigator.sendBeacon(url, data)`
pub fn send_beacon(cx: &mut Cx) -> JsResult {
    let address = cx.string(0)?;
    let document = cx.window().document.get();
    let url = cx.world.resolve(document, &address);
    let Some(url) = url.filter(|url| matches!(url.scheme(), "http" | "https")) else {
        return cx.type_error("The address is not valid");
    };
    let client = cx.world.info(document).client();
    let mut request = Request::get(url, client);
    request.method = "POST".to_owned();
    request.initiator = "beacon";
    request.keepalive = true;
    request.credentials = Credentials::Include;
    let data = cx.arg(1);
    if readable::is_readable(cx, data) {
        return cx.type_error("A stream cannot go on without the page");
    }
    if !data.is_nullish() {
        let (bytes, kind) = body::extract(cx, data)?;
        if let Some(kind) = kind {
            if !headers::is_simple("content-type", &kind) {
                request.mode = Mode::Cors;
            }
            request.headers.push(("Content-Type".to_owned(), kind));
        }
        request.body = Some(bytes);
    }
    let Some(kept) = Kept::new(cx, &request) else { return Ok(Value::FALSE) };
    cx.request(request, Vec::new(), false, move |_, _, _| drop(kept));
    Ok(Value::TRUE)
}
