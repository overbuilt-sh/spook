//! <https://xhr.spec.whatwg.org/>

use super::blob::{self, Blob};
use super::body::{extract, parse_json};
use super::headers;
use crate::dom::events;
use crate::embedder::{Credentials, Mode, Request, Response};
use crate::html::structured_clone::new_buffer;
use crate::html::{parsing, policy};
use crate::webidl::Member::{Attr, Const, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_encoding::Encoding;
use spook_js::{JsResult, Tracer, Value};
use spook_net::policies::Feature;
use std::cell::{Cell, RefCell};
use url::Url;

#[derive(Default)]
struct Xhr {
    state: Cell<u8>,
    method: RefCell<String>,
    url: RefCell<Option<Url>>,
    headers: RefCell<headers::List>,
    response: RefCell<Option<Response>>,
    kind: RefCell<String>,
    mime: RefCell<Option<String>>,
    timeout: Cell<u32>,
    credentials: Cell<bool>,
    sent: Cell<bool>,
    /// Whether `send` waits for the answer.
    waits: Cell<bool>,
    request: Cell<Option<u64>>,
    upload: Cell<Value>,
}

impl State for Xhr {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.upload.get());
    }
}

pub const XHR_TARGET: Interface =
    interface("XMLHttpRequestEventTarget").lasting().extends("EventTarget").members(&[
        Handler("onloadstart"),
        Handler("onprogress"),
        Handler("onabort"),
        Handler("onerror"),
        Handler("onload"),
        Handler("ontimeout"),
        Handler("onloadend"),
    ]);

pub const XHR_UPLOAD: Interface =
    interface("XMLHttpRequestUpload").lasting().extends("XMLHttpRequestEventTarget");

fn wrong_state<T>(cx: &mut Cx) -> JsResult<T> {
    cx.throw("InvalidStateError", "The request is not in the right state for this")
}

fn not_while_waiting<T>(cx: &mut Cx) -> JsResult<T> {
    cx.throw("InvalidAccessError", "Requests that scripts wait for cannot have this")
}

pub const XHR: Interface = interface("XMLHttpRequest")
    .lasting()
    .extends("XMLHttpRequestEventTarget")
    .constructor(0, |cx| {
        let upload = cx.create("XMLHttpRequestUpload", ())?;
        cx.construct(Xhr { upload: Cell::new(upload), ..Xhr::default() })
    })
    .members(&[
        Const("UNSENT", 0.0),
        Const("OPENED", 1.0),
        Const("HEADERS_RECEIVED", 2.0),
        Const("LOADING", 3.0),
        Const("DONE", 4.0),
        Handler("onreadystatechange"),
        Get("readyState", |cx| Ok(u32::from(cx.state::<Xhr>()?.state.get()).into())),
        Get("upload", |cx| Ok(cx.state::<Xhr>()?.upload.get())),
        Method("open", 2, open),
        Method("setRequestHeader", 2, |cx| {
            let (name, value, xhr) = (cx.string(0)?, cx.string(1)?, cx.state::<Xhr>()?);
            if xhr.state.get() != 1 || xhr.sent.get() {
                return wrong_state(cx);
            }
            // The rules are those of the headers of a request.
            let list = headers::object(cx, Vec::new(), headers::Guard::Request)?;
            if let Some(list) = cx.state_of::<headers::Headers>(list) {
                if let Err(spook_js::Error::Exception(_)) = list.append(cx, &name, &value) {
                    return cx.throw("SyntaxError", "The header is not valid");
                }
                for (name, value) in list.list.take() {
                    let mut known = xhr.headers.borrow_mut();
                    match known.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                        Some((_, all)) => *all = format!("{all}, {value}"),
                        None => known.push((name, value)),
                    }
                }
            }
            Ok(Value::Undefined)
        }),
        Attr(
            "timeout",
            |cx| Ok(cx.state::<Xhr>()?.timeout.get().into()),
            |cx| {
                let (timeout, xhr) = (cx.ulong(0)?, cx.state::<Xhr>()?);
                if xhr.waits.get() {
                    return not_while_waiting(cx);
                }
                xhr.timeout.set(timeout);
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "withCredentials",
            |cx| Ok(cx.state::<Xhr>()?.credentials.get().into()),
            |cx| {
                let (value, xhr) = (cx.bool(0), cx.state::<Xhr>()?);
                if xhr.state.get() > 1 || xhr.sent.get() {
                    return wrong_state(cx);
                }
                xhr.credentials.set(value);
                Ok(Value::Undefined)
            },
        ),
        Method("send", 0, send),
        Method("abort", 0, |cx| {
            let xhr = cx.state::<Xhr>()?;
            if let Some(id) = xhr.request.take() {
                cx.world.cancel(id);
            }
            let this = cx.this;
            if (xhr.state.get() == 1 && xhr.sent.get()) || matches!(xhr.state.get(), 2 | 3) {
                fail(cx, this, "abort");
            }
            if xhr.state.get() == 4 {
                xhr.state.set(0);
                xhr.response.take();
            }
            Ok(Value::Undefined)
        }),
        Get("responseURL", |cx| {
            let xhr = cx.state::<Xhr>()?;
            let url = xhr.response.borrow().as_ref().map(|r| {
                let mut url = r.url.clone();
                url.set_fragment(None);
                url.to_string()
            });
            cx.new_string(&url.unwrap_or_default())
        }),
        Get("status", |cx| {
            let status = cx.state::<Xhr>()?.response.borrow().as_ref().map_or(0, |r| r.status);
            Ok(u32::from(status).into())
        }),
        Get("statusText", |cx| {
            let xhr = cx.state::<Xhr>()?;
            let text = xhr.response.borrow().as_ref().map(|r| r.status_text.clone()).unwrap_or_default();
            cx.new_string(&text)
        }),
        Method("getResponseHeader", 1, |cx| {
            let (name, xhr) = (cx.string(0)?, cx.state::<Xhr>()?);
            let list = xhr.response.borrow().as_ref().map(shown_headers).unwrap_or_default();
            cx.nullable(headers::get(&list, &name).as_deref())
        }),
        Method("getAllResponseHeaders", 0, |cx| {
            let xhr = cx.state::<Xhr>()?;
            let list = xhr.response.borrow().as_ref().map(shown_headers).unwrap_or_default();
            let lines: String = headers::sorted(&list).iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
            cx.new_string(&lines)
        }),
        Method("overrideMimeType", 1, |cx| {
            let (kind, xhr) = (cx.string(0)?, cx.state::<Xhr>()?);
            if xhr.state.get() >= 3 {
                return wrong_state(cx);
            }
            *xhr.mime.borrow_mut() = Some(kind);
            Ok(Value::Undefined)
        }),
        Attr(
            "responseType",
            |cx| {
                let xhr = cx.state::<Xhr>()?;
                let kind = xhr.kind.borrow().clone();
                cx.new_string(&kind)
            },
            |cx| {
                let (kind, xhr) = (cx.string(0)?, cx.state::<Xhr>()?);
                if !matches!(kind.as_str(), "" | "arraybuffer" | "blob" | "document" | "json" | "text") {
                    return Ok(Value::Undefined);
                }
                if xhr.state.get() >= 3 {
                    return wrong_state(cx);
                }
                if xhr.waits.get() {
                    return not_while_waiting(cx);
                }
                *xhr.kind.borrow_mut() = kind;
                Ok(Value::Undefined)
            },
        ),
        Get("response", response),
        Get("responseText", |cx| {
            let xhr = cx.state::<Xhr>()?;
            if !matches!(xhr.kind.borrow().as_str(), "" | "text") {
                return wrong_state(cx);
            }
            text(cx, &xhr)
        }),
        Get("responseXML", |cx| {
            let xhr = cx.state::<Xhr>()?;
            match xhr.kind.borrow().as_str() {
                "" => {
                    let is_html = kind_of(&xhr).starts_with("text/html");
                    if is_html { Ok(Value::Null) } else { document(cx, &xhr) }
                }
                "document" => document(cx, &xhr),
                _ => wrong_state(cx),
            }
        }),
    ]);

/// How long the body is, as far as the server says.
fn size_of(response: &Response) -> usize {
    if response.header("content-encoding").is_some() {
        return 0;
    }
    let mut said = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("content-length"));
    let mut said = said.by_ref().flat_map(|(_, value)| value.split(',')).map(|value| value.trim().parse());
    let Some(Ok(size)) = said.next() else { return 0 };
    if said.all(|other| other == Ok(size)) { size } else { 0 }
}

fn shown_headers(response: &Response) -> headers::List {
    let is_shown = |n: &str| !n.eq_ignore_ascii_case("set-cookie") && !n.eq_ignore_ascii_case("set-cookie2");
    response.headers.iter().filter(|(n, _)| is_shown(n)).cloned().collect()
}

fn open(cx: &mut Cx) -> JsResult {
    let (method, address, xhr) = (cx.string(0)?, cx.string(1)?, cx.state::<Xhr>()?);
    if !headers::is_token(&method) {
        return cx.throw("SyntaxError", "The method is not valid");
    }
    if headers::is_forbidden_method(&method) {
        return cx.throw("SecurityError", "The method is not allowed");
    }
    let document = cx.window().document.get();
    let Some(mut url) = cx.world.resolve(document, &address) else {
        return cx.throw("SyntaxError", "The address is not valid");
    };
    for (index, set) in
        [(3, Url::set_username as fn(&mut Url, &str) -> _), (4, |url, text| url.set_password(Some(text)))]
    {
        if !cx.arg(index).is_nullish() {
            // Addresses without a host cannot have these.
            let _ = set(&mut url, &cx.string(index)?);
        }
    }
    let waits = cx.arg_count() > 2 && !cx.bool(2);
    if waits && (xhr.timeout.get() > 0 || !xhr.kind.borrow().is_empty()) {
        return not_while_waiting(cx);
    }
    xhr.waits.set(waits);
    if let Some(id) = xhr.request.take() {
        cx.world.cancel(id);
    }
    let upper = method.to_ascii_uppercase();
    let is_known = matches!(upper.as_str(), "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT");
    *xhr.method.borrow_mut() = if is_known { upper } else { method };
    *xhr.url.borrow_mut() = Some(url);
    xhr.headers.borrow_mut().clear();
    xhr.response.take();
    if let Some(platform) = cx.platform() {
        platform.cache.borrow_mut().retain(|(name, _)| !name.starts_with("response"));
    }
    xhr.sent.set(false);
    if xhr.state.replace(1) != 1 {
        let this = cx.this;
        events::fire(cx, this, "readystatechange", false, false);
    }
    Ok(Value::Undefined)
}

pub fn progress(cx: &mut Cx, target: Value, kind: &str, loaded: usize, total: usize) {
    let fields =
        [("lengthComputable", (total > 0).into()), ("loaded", loaded.into()), ("total", total.into())];
    let event = events::create(cx, "ProgressEvent", kind, [false; 3], &fields);
    events::dispatch(cx, target, event);
}

fn send(cx: &mut Cx) -> JsResult {
    let xhr = cx.state::<Xhr>()?;
    let url = xhr.url.borrow().clone();
    let Some(url) = url.filter(|_| xhr.state.get() == 1 && !xhr.sent.get()) else { return wrong_state(cx) };
    let document = cx.window().document.get();
    let client = cx.world.info(document).client();
    let mut request = Request::get(url, client);
    request.method.clone_from(&xhr.method.borrow());
    request.headers.clone_from(&xhr.headers.borrow());
    request.mode = Mode::Cors;
    request.initiator = "xmlhttprequest";
    request.credentials = if xhr.credentials.get() { Credentials::Include } else { Credentials::SameOrigin };
    let data = cx.arg(0);
    if !data.is_nullish() && !matches!(request.method.as_str(), "GET" | "HEAD") {
        let document = cx.node_of(data).filter(|_| cx.is(data, "Document"));
        let is_html = document.is_some_and(|document| !cx.world.document.borrow().kind(document).xml);
        let (bytes, kind) = if let Some(document) = document.filter(|_| is_html) {
            let text = parsing::serialize_children(cx, document)?;
            (text.into_bytes(), Some("text/html;charset=UTF-8".to_owned()))
        } else if document.is_some() {
            let markup = cx.vm.builtin("XMLSerializer")?;
            let serializer = cx.vm.construct_object(markup, &[])?;
            let method = cx.vm.builtin("XMLSerializer.prototype.serializeToString")?;
            let text = cx.vm.call(method, serializer, &[data])?;
            let node = cx.node(0)?;
            let is_html = *cx.world.info(node).content_type.borrow() == "text/html";
            let kind = if is_html { "text/html" } else { "application/xml" };
            (cx.text(text)?.into_bytes(), Some(format!("{kind};charset=UTF-8")))
        } else {
            extract(cx, data)?
        };
        if let Some(kind) = kind.filter(|_| headers::get(&request.headers, "content-type").is_none()) {
            request.headers.push(("Content-Type".to_owned(), kind));
        }
        request.body = Some(bytes);
    }
    let size = request.body.as_ref().map_or(0, Vec::len);
    xhr.sent.set(true);
    let (this, upload) = (cx.this, xhr.upload.get());
    if xhr.waits.get() {
        let mut request = request;
        cx.window().sign(&mut request);
        let cause = policy::cause(cx, None);
        let is_allowed = cx.policies().may_use(Feature::SYNC_XHR, &cause);
        let result = if is_allowed { cx.request_now(request, None) } else { Err(String::new()) };
        xhr.sent.set(false);
        xhr.state.set(4);
        let Ok(response) = result else { return cx.throw("NetworkError", "The request failed") };
        let size = response.body.len();
        let total = size_of(&response);
        *xhr.response.borrow_mut() = Some(response);
        events::fire(cx, this, "readystatechange", false, false);
        for kind in ["load", "loadend"] {
            progress(cx, this, kind, size, total);
        }
        return Ok(Value::Undefined);
    }
    progress(cx, this, "loadstart", 0, 0);
    if size > 0 {
        progress(cx, upload, "loadstart", 0, size);
    }
    // A listener may have changed its mind.
    if xhr.state.get() != 1 || !xhr.sent.get() {
        return Ok(Value::Undefined);
    }
    let id = cx.request(request, vec![this], false, move |cx, values, result| {
        let Some(xhr) = cx.state_of::<Xhr>(values[0]) else { return };
        if !xhr.sent.get() || xhr.request.take().is_none() {
            return;
        }
        match result {
            Ok(response) => receive(cx, values[0], response, size),
            Err(_) => fail(cx, values[0], "error"),
        }
    });
    xhr.request.set(Some(id));
    if xhr.timeout.get() > 0 {
        let expire = cx.vm.new_function_from("", 0, move |vm, call| {
            let this = call.arg(vm, 0);
            if let Some(world) = crate::webidl::world_of(vm) {
                let cx = &mut Cx::new(vm, &world);
                let xhr = cx.state_of::<Xhr>(this).filter(|xhr| xhr.request.get() == Some(id));
                if let Some(xhr) = xhr {
                    xhr.request.set(None);
                    cx.world.cancel(id);
                    fail(cx, this, "timeout");
                }
            }
            Ok(Value::Undefined)
        });
        crate::html::timers::start(cx, expire.into(), vec![this], xhr.timeout.get().into(), false);
    }
    Ok(Value::Undefined)
}

fn receive(cx: &mut Cx, this: Value, response: Response, uploaded: usize) {
    let Some(xhr) = cx.state_of::<Xhr>(this) else { return };
    if uploaded > 0 {
        for kind in ["progress", "load", "loadend"] {
            progress(cx, xhr.upload.get(), kind, uploaded, uploaded);
        }
    }
    let size = response.body.len();
    let total = size_of(&response);
    *xhr.response.borrow_mut() = Some(response);
    for state in [2, 3] {
        xhr.state.set(state);
        events::fire(cx, this, "readystatechange", false, false);
        // It was aborted, or opened again.
        if xhr.state.get() != state {
            return;
        }
    }
    progress(cx, this, "progress", size, total);
    if xhr.state.get() != 3 {
        return;
    }
    xhr.state.set(4);
    xhr.sent.set(false);
    events::fire(cx, this, "readystatechange", false, false);
    for kind in ["load", "loadend"] {
        progress(cx, this, kind, size, total);
    }
}

/// <https://xhr.spec.whatwg.org/#request-error-steps>
fn fail(cx: &mut Cx, this: Value, kind: &str) {
    let Some(xhr) = cx.state_of::<Xhr>(this) else { return };
    xhr.state.set(4);
    xhr.sent.set(false);
    xhr.response.take();
    events::fire(cx, this, "readystatechange", false, false);
    for kind in [kind, "loadend"] {
        progress(cx, this, kind, 0, 0);
    }
}

/// The type of what came.
fn kind_of(xhr: &Xhr) -> String {
    let given = xhr.mime.borrow().clone();
    let sent = || Some(xhr.response.borrow().as_ref()?.header("content-type")?.to_owned());
    given.or_else(sent).unwrap_or_else(|| "text/xml".to_owned()).to_ascii_lowercase()
}

fn essence_of(xhr: &Xhr) -> String {
    kind_of(xhr).split(';').next().unwrap_or("").trim().to_owned()
}

fn is_xml(essence: &str) -> bool {
    matches!(essence, "text/xml" | "application/xml") || essence.ends_with("+xml")
}

/// <https://xhr.spec.whatwg.org/#final-charset>
fn declared_encoding(xhr: &Xhr) -> Option<Encoding> {
    let charset = |kind: &str| {
        let (_, rest) = kind.split_once("charset=")?;
        Encoding::from_label(rest.split(';').next()?.trim().trim_matches('"'))
    };
    let given = xhr.mime.borrow().as_ref().and_then(|kind| charset(&kind.to_ascii_lowercase()));
    given.or_else(|| Encoding::from_label(&xhr.response.borrow().as_ref()?.charset()?))
}

fn body(xhr: &Xhr) -> Option<Vec<u8>> {
    xhr.response.borrow().as_ref().map(|r| r.body.clone())
}

fn text(cx: &mut Cx, xhr: &Xhr) -> JsResult {
    let bytes = body(xhr).filter(|_| xhr.state.get() >= 3).unwrap_or_default();
    let encoding = declared_encoding(xhr).or_else(|| {
        // Without a type of response, XML may say what it is itself.
        let is_xml = xhr.kind.borrow().is_empty() && is_xml(&essence_of(xhr));
        is_xml.then(|| spook_html::decode_xml(&bytes, None).1)
    });
    let text = spook_encoding::decode(&bytes, encoding.unwrap_or_default());
    cx.new_string(&text)
}

fn document(cx: &mut Cx, xhr: &Xhr) -> JsResult {
    let Some(bytes) = body(xhr).filter(|_| xhr.state.get() == 4 && !cx.world.is_worker()) else {
        return Ok(Value::Null);
    };
    let essence = essence_of(xhr);
    let text = if is_xml(&essence) {
        let declared = declared_encoding(xhr).map(Encoding::name);
        spook_html::decode_xml(&bytes, declared).0
    } else if essence == "text/html" {
        let declared = declared_encoding(xhr).map(Encoding::name);
        spook_encoding::decode(&bytes, spook_html::encoding(&bytes, declared).unwrap_or_default())
    } else {
        return Ok(Value::Null);
    };
    cx.cached("responseDocument", |cx| {
        let from = cx.window().document.get();
        let document = parsing::parse_for(cx, &text, &essence, essence == "text/html", from);
        let url = xhr.response.borrow().as_ref().map(|response| response.url.clone());
        if let Some(url) = url {
            *cx.world.info(document).url.borrow_mut() = url;
        }
        cx.wrap(document)
    })
}

fn response(cx: &mut Cx) -> JsResult {
    let xhr = cx.state::<Xhr>()?;
    let kind = xhr.kind.borrow().clone();
    if matches!(kind.as_str(), "" | "text") {
        return text(cx, &xhr);
    }
    let Some(bytes) = body(&xhr).filter(|_| xhr.state.get() == 4) else { return Ok(Value::Null) };
    match kind.as_str() {
        "document" => document(cx, &xhr),
        "arraybuffer" => cx.cached("response", |cx| new_buffer(cx, bytes)),
        "blob" => cx.cached("response", |cx| {
            blob::object(cx, Blob { bytes: bytes.into(), kind: kind_of(&xhr), ..Blob::default() })
        }),
        // What is not valid is null.
        _ => cx.cached("response", |cx| Ok(parse_json(cx, &bytes).unwrap_or(Value::Null))),
    }
}
