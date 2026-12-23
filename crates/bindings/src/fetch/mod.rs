//! <https://fetch.spec.whatwg.org/#fetch-method>, <https://w3c.github.io/beacon/>

pub mod blob;
mod body;
pub mod headers;
pub mod request;
pub mod response;
pub mod xhr;

use crate::dom::abort;
use crate::embedder::{Credentials, Mode, Request};
use crate::webidl::Cx;
use request::RequestState;
use spook_js::{JsResult, Value};

pub fn fetch(cx: &mut Cx) -> JsResult {
    let state = request::from_arguments(cx)?;
    let promise = cx.vm.new_host_promise();
    let signal = state.signal;
    if let Some(reason) = abort::reason(cx, signal) {
        cx.vm.settle_promise(promise, Err(reason));
        return Ok(promise.into());
    }
    let request = to_request(cx, &state);
    let id = cx.world.request(request, vec![promise.into()], false, |cx, values, result| {
        let Some(promise) = values[0].as_object() else { return };
        let made = match result {
            Ok(response) => response::object(cx, response),
            Err(reason) => cx.type_error(&format!("Failed to fetch: {reason}")),
        };
        match made {
            Ok(response) => cx.vm.settle_promise(promise, Ok(response)),
            Err(spook_js::Error::Exception(error)) => cx.vm.settle_promise(promise, Err(error)),
            Err(_) => {}
        }
    });
    abort::on_abort(cx, signal, vec![promise.into(), signal], move |cx, values| {
        cx.world.cancel(id);
        let reason = abort::reason(cx, values[1]).unwrap_or_default();
        if let Some(promise) = values[0].as_object() {
            cx.vm.settle_promise(promise, Err(reason));
        }
    });
    Ok(promise.into())
}

fn to_request(cx: &Cx, state: &RequestState) -> Request {
    let document = cx.world.window(cx.vm).document.get();
    let client = cx.world.info(document).url.borrow().clone();
    let mut request = Request::get(state.url.clone(), client);
    request.method.clone_from(&state.method);
    request.headers = headers::list(cx, state.headers);
    request.body = state.body.bytes();
    request.mode = state.mode;
    request.credentials = state.credentials;
    request.redirect = state.redirect;
    if state.referrer == "no-referrer" {
        request.referrer = None;
    }
    request
}

/// `navigator.sendBeacon(url, data)`
pub fn send_beacon(cx: &mut Cx) -> JsResult {
    let address = cx.string(0)?;
    let document = cx.world.window(cx.vm).document.get();
    let url = cx.world.resolve(document, &address);
    let Some(url) = url.filter(|url| matches!(url.scheme(), "http" | "https")) else {
        return cx.type_error("The address is not valid");
    };
    let client = cx.world.info(document).url.borrow().clone();
    let mut request = Request::get(url, client);
    request.method = "POST".to_owned();
    request.credentials = Credentials::Include;
    let data = cx.arg(1);
    if !data.is_nullish() {
        let (bytes, kind) = body::extract(cx, data)?;
        if bytes.len() > 64 * 1024 {
            return Ok(Value::FALSE);
        }
        if let Some(kind) = kind {
            if !headers::is_simple("content-type", &kind) {
                request.mode = Mode::Cors;
            }
            request.headers.push(("Content-Type".to_owned(), kind));
        }
        request.body = Some(bytes);
    }
    cx.world.request(request, Vec::new(), false, |_, _, _| {});
    Ok(Value::TRUE)
}
