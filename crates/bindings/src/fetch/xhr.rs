//! <https://xhr.spec.whatwg.org/>

use super::arriving::{End, Part};
use super::blob::{self, Blob};
use super::body::{extract, parse_json};
use super::headers;
use super::streaming::STOPPED;
use crate::dom::events;
use crate::embedder::{Credentials, Mode, Request, Response};
use crate::html::structured_clone::new_buffer;
use crate::html::{parsing, policy};
use crate::webidl::Member::{Attr, Const, Get, Handler, InWindows, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_encoding::{Decoder, Encoding};
use spook_js::{JsResult, Tracer, Value};
use spook_net::policies::Feature;
use spook_net::{Contents, KeptBlob, MimeType};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use url::Url;

#[derive(Default)]
struct Xhr {
    state: Cell<u8>,
    method: RefCell<String>,
    url: RefCell<Option<Url>>,
    /// What was there when it was opened, if it is the address of a blob.
    blob: RefCell<Option<KeptBlob>>,
    headers: RefCell<headers::List>,
    response: RefCell<Option<Response>>,
    kind: RefCell<String>,
    /// What scripts say that it is.
    mime: RefCell<Option<MimeType>>,
    timeout: Cell<u32>,
    credentials: Cell<bool>,
    sent: Cell<bool>,
    /// Whether `send` waits for the answer.
    waits: Cell<bool>,
    request: Cell<Option<u64>>,
    upload: Cell<Value>,
    /// Counts requests, as listeners may start another one at any time.
    turn: Cell<u64>,
    /// Whether the body is still on its way to the server.
    uploads: Cell<bool>,
    /// Whether someone listened to that when it was sent.
    is_watched: Cell<bool>,
    /// When a script last heard of progress.
    told: Cell<Option<Instant>>,
    /// How much there was then.
    known: Cell<usize>,
}

impl Xhr {
    /// Whatever was asked for does not matter anymore.
    fn stop(&self, cx: &mut Cx) {
        self.turn.set(self.turn.get() + 1);
        if let Some(id) = self.request.take() {
            cx.world.clone().cancel_stream(cx, id, Value::Undefined);
        }
    }
}

impl State for Xhr {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.upload.get());
    }
}

/// How long scripts hear nothing of more progress.
const PAUSE: Duration = Duration::from_millis(50);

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
            // These cannot be bytes: <https://webidl.spec.whatwg.org/#es-ByteString>
            if name.chars().chain(value.chars()).any(|c| c > '\u{ff}') {
                return cx.type_error("Headers only have characters up to U+00FF");
            }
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
                if xhr.waits.get() && !cx.world.is_worker() {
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
            xhr.stop(cx);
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
            *xhr.mime.borrow_mut() = Some(MimeType::parse(&kind).unwrap_or_else(unknown));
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
                if kind == "document" && cx.world.is_worker() {
                    return Ok(Value::Undefined);
                }
                if !matches!(kind.as_str(), "" | "arraybuffer" | "blob" | "document" | "json" | "text") {
                    return Ok(Value::Undefined);
                }
                if xhr.state.get() >= 3 {
                    return wrong_state(cx);
                }
                if xhr.waits.get() && !cx.world.is_worker() {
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
        InWindows(&Get("responseXML", |cx| {
            let xhr = cx.state::<Xhr>()?;
            match xhr.kind.borrow().as_str() {
                "" => {
                    let is_html = essence_of(&xhr) == "text/html";
                    if is_html { Ok(Value::Null) } else { document(cx, &xhr) }
                }
                "document" => document(cx, &xhr),
                _ => wrong_state(cx),
            }
        })),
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

/// Whether the page is still shown, or this is a worker.
fn is_active(cx: &Cx) -> bool {
    let window = cx.window();
    let is_shown = |own: &Rc<Window>| {
        !own.navigable.is_gone() && own.navigable.window().is_some_and(|now| Rc::ptr_eq(&now, own))
    };
    cx.world.is_worker() || is_shown(&window)
}

fn open(cx: &mut Cx) -> JsResult {
    let (method, address, xhr) = (cx.string(0)?, cx.string(1)?, cx.state::<Xhr>()?);
    if !is_active(cx) {
        return cx.throw("InvalidStateError", "This is not shown anymore");
    }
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
    if waits && !cx.world.is_worker() && (xhr.timeout.get() > 0 || !xhr.kind.borrow().is_empty()) {
        return not_while_waiting(cx);
    }
    xhr.waits.set(waits);
    xhr.stop(cx);
    let upper = method.to_ascii_uppercase();
    let is_known = matches!(upper.as_str(), "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT");
    *xhr.method.borrow_mut() = if is_known { upper } else { method };
    *xhr.blob.borrow_mut() = cx.world.commons.shared.blobs.keep(&url, &cx.window().owner());
    *xhr.url.borrow_mut() = Some(url);
    xhr.headers.borrow_mut().clear();
    xhr.response.take();
    if let Some(platform) = cx.platform() {
        platform.cache.retain(|(name, _)| !name.starts_with("response"));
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

/// Corrects a type that names another encoding for text, which is always sent in
/// this one: <https://xhr.spec.whatwg.org/#the-send()-method>
fn say_utf_8(given: &mut String) {
    let Some(mut kind) = MimeType::parse(given) else { return };
    if kind.parameter("charset").is_some_and(|charset| !charset.eq_ignore_ascii_case("UTF-8")) {
        kind.replace("charset", "UTF-8");
        *given = kind.to_string();
    }
}

/// The bytes of what is sent, and what type they have by themselves.
fn read(cx: &mut Cx, data: Value) -> JsResult<(Contents, Option<String>)> {
    let document = cx.node_of(data).filter(|_| cx.is(data, "Document"));
    let Some(document) = document else {
        if data.as_object().is_some_and(|object| cx.vm.is_shared_buffer(object)) {
            return cx.type_error("The buffer is shared");
        }
        return extract(cx, data);
    };
    if !cx.world.document.borrow().kind(document).xml {
        let text = parsing::serialize_children(cx, document)?;
        return Ok((text.into_bytes().into(), Some("text/html;charset=UTF-8".to_owned())));
    }
    let markup = cx.vm.builtin("XMLSerializer")?;
    let serializer = cx.vm.construct_object(markup, &[])?;
    let method = cx.vm.builtin("XMLSerializer.prototype.serializeToString")?;
    let text = cx.vm.call(method, serializer, &[data])?;
    let is_html = *cx.world.info(document).content_type.borrow() == "text/html";
    let kind = if is_html { "text/html" } else { "application/xml" };
    Ok((cx.text(text)?.into_bytes().into(), Some(format!("{kind};charset=UTF-8"))))
}

fn send(cx: &mut Cx) -> JsResult {
    let xhr = cx.state::<Xhr>()?;
    let data = cx.arg(0);
    // This can run scripts, which may open or send it. What counts is how it is
    // after that.
    let read = if data.is_nullish() { None } else { Some(read(cx, data)?) };
    let url = xhr.url.borrow().clone();
    let Some(url) = url.filter(|_| xhr.state.get() == 1 && !xhr.sent.get() && is_active(cx)) else {
        return wrong_state(cx);
    };
    let document = cx.window().document.get();
    let client = cx.world.info(document).client();
    let mut request = Request::get(url, client);
    request.blob.clone_from(&xhr.blob.borrow());
    request.method.clone_from(&xhr.method.borrow());
    request.headers.clone_from(&xhr.headers.borrow());
    request.mode = Mode::Cors;
    request.initiator = "xmlhttprequest";
    request.credentials = if xhr.credentials.get() { Credentials::Include } else { Credentials::SameOrigin };
    if let Some((bytes, kind)) = read
        && !matches!(request.method.as_str(), "GET" | "HEAD")
    {
        let is_text = kind.as_deref().is_some_and(|kind| kind.ends_with(";charset=UTF-8"))
            && cx.state_of::<Blob>(data).is_none();
        match request.headers.iter_mut().find(|(name, _)| name.eq_ignore_ascii_case("content-type")) {
            Some((_, given)) if is_text => say_utf_8(given),
            Some(_) => {}
            None => request.headers.extend(kind.map(|kind| ("Content-Type".to_owned(), kind))),
        }
        request.body = Some(bytes);
    }
    let size = request.body.as_ref().map_or(0, Contents::len);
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
    xhr.uploads.set(request.body.is_some());
    xhr.is_watched.set(request.body.is_some() && !cx.listeners(upload).is_empty());
    request.asks_first = xhr.is_watched.get();
    let turn = xhr.turn.get();
    progress(cx, this, "loadstart", 0, 0);
    if xhr.uploads.get() && xhr.is_watched.get() {
        progress(cx, upload, "loadstart", 0, size);
    }
    // A listener may have changed its mind.
    if xhr.turn.get() != turn {
        return Ok(Value::Undefined);
    }
    let id = cx.stream(request, vec![this], move |cx, values, result| {
        let this = values[0];
        let Some(xhr) = cx.state_of::<Xhr>(this).filter(|xhr| xhr.turn.get() == turn) else { return };
        let (response, body) = match result {
            Ok(result) => result,
            Err(reason) => return fail(cx, this, if reason == STOPPED { "abort" } else { "error" }),
        };
        uploaded(cx, this, size);
        if xhr.turn.get() != turn {
            return;
        }
        let total = size_of(&response);
        *xhr.response.borrow_mut() = Some(Response { body: Vec::new(), ..response });
        xhr.told.set(None);
        xhr.known.set(0);
        xhr.state.set(2);
        events::fire(cx, this, "readystatechange", false, false);
        body.listen(cx, values.to_vec(), move |cx, values, part| {
            let xhr = cx.state_of::<Xhr>(values[0]);
            if xhr.is_some_and(|xhr| xhr.turn.get() == turn) {
                hear(cx, values[0], part, total);
            }
        });
    });
    cx.world.watch_upload(id, move |cx, values, sent| {
        let xhr = cx.state_of::<Xhr>(values[0]).filter(|xhr| xhr.turn.get() == turn);
        match xhr {
            // The system has all of it, but it can still be on its way. An answer says
            // that it arrived.
            Some(_) if sent >= size => {
                let end = cx.vm.new_function_from("", 0, move |vm, arguments| {
                    let this = arguments.arg(vm, 0);
                    if let Some(world) = crate::webidl::world_of(vm) {
                        let cx = &mut Cx::new(vm, &world);
                        if cx.state_of::<Xhr>(this).is_some_and(|xhr| xhr.turn.get() == turn) {
                            uploaded(cx, this, size);
                        }
                    }
                    Ok(Value::Undefined)
                });
                crate::html::timers::start(cx, end.into(), vec![values[0]], PAUSE.as_millis() as f64, false);
            }
            Some(xhr) if xhr.uploads.get() => progress(cx, xhr.upload.get(), "progress", sent, size),
            _ => {}
        }
    });
    xhr.request.set(Some(id));
    if xhr.timeout.get() > 0 {
        let expire = cx.vm.new_function_from("", 0, move |vm, _| {
            // What came while scripts ran is not late, and is heard first.
            if let Some(world) = crate::webidl::world_of(vm) {
                world.post.send(move |world, _| world.streams.expire(world, id, expire));
            }
            Ok(Value::Undefined)
        });
        crate::html::timers::start(cx, expire.into(), vec![this], xhr.timeout.get().into(), false);
    }
    Ok(Value::Undefined)
}

/// <https://xhr.spec.whatwg.org/#handle-response-end-of-body>
fn hear(cx: &mut Cx, this: Value, part: Part, total: usize) {
    let Some(xhr) = cx.state_of::<Xhr>(this) else { return };
    let turn = xhr.turn.get();
    let size = || xhr.response.borrow().as_ref().map_or(0, |response| response.body.len());
    match part {
        Part::Bytes(bytes) => {
            if let Some(response) = &mut *xhr.response.borrow_mut() {
                response.body.extend_from_slice(bytes);
            }
            let now = Instant::now();
            if xhr.told.get().is_some_and(|told| now - told < PAUSE) {
                return;
            }
            xhr.told.set(Some(now));
            xhr.state.set(3);
            events::fire(cx, this, "readystatechange", false, false);
            if xhr.turn.get() == turn {
                xhr.known.set(size());
                progress(cx, this, "progress", size(), total);
            }
        }
        Part::End(End::Failed) => fail(cx, this, "error"),
        Part::End(End::Stopped) => fail(cx, this, "abort"),
        Part::End(End::Done) => {
            // The last one, unless they know.
            if xhr.known.get() != size() {
                progress(cx, this, "progress", size(), total);
            }
            if xhr.turn.get() != turn {
                return;
            }
            xhr.state.set(4);
            xhr.sent.set(false);
            events::fire(cx, this, "readystatechange", false, false);
            for kind in ["load", "loadend"] {
                if xhr.turn.get() == turn {
                    progress(cx, this, kind, size(), total);
                }
            }
        }
    }
}

fn expire(cx: &mut Cx, values: &[Value], id: u64) {
    let xhr = cx.state_of::<Xhr>(values[0]).filter(|xhr| xhr.request.get() == Some(id) && xhr.sent.get());
    if let Some(xhr) = xhr {
        xhr.stop(cx);
        fail(cx, values[0], "timeout");
    }
}

/// All of the body was sent, or there is an answer without that.
fn uploaded(cx: &mut Cx, this: Value, size: usize) {
    let Some(xhr) = cx.state_of::<Xhr>(this) else { return };
    if xhr.uploads.take() && xhr.is_watched.get() {
        for kind in ["progress", "load", "loadend"] {
            progress(cx, xhr.upload.get(), kind, size, size);
        }
    }
}

/// <https://xhr.spec.whatwg.org/#request-error-steps>
fn fail(cx: &mut Cx, this: Value, kind: &str) {
    let Some(xhr) = cx.state_of::<Xhr>(this) else { return };
    xhr.state.set(4);
    xhr.sent.set(false);
    xhr.response.take();
    events::fire(cx, this, "readystatechange", false, false);
    let watched = (xhr.uploads.take() && xhr.is_watched.get()).then(|| xhr.upload.get());
    for target in watched.into_iter().chain([this]) {
        for kind in [kind, "loadend"] {
            progress(cx, target, kind, 0, 0);
        }
    }
}

fn unknown() -> MimeType {
    MimeType::parse("application/octet-stream").unwrap()
}

/// <https://xhr.spec.whatwg.org/#final-mime-type>
fn kind_of(xhr: &Xhr) -> Option<MimeType> {
    let given = xhr.mime.borrow().clone();
    given.or_else(|| MimeType::of(&xhr.response.borrow().as_ref()?.headers))
}

fn essence_of(xhr: &Xhr) -> String {
    kind_of(xhr).map_or_else(|| "text/xml".to_owned(), |kind| kind.essence)
}

fn is_xml(essence: &str) -> bool {
    matches!(essence, "text/xml" | "application/xml") || essence.ends_with("+xml")
}

/// <https://xhr.spec.whatwg.org/#final-charset>
fn declared_encoding(xhr: &Xhr) -> Option<Encoding> {
    let given = xhr.mime.borrow().as_ref().and_then(|kind| kind.parameter("charset").map(str::to_owned));
    Encoding::from_label(&given.or_else(|| xhr.response.borrow().as_ref()?.charset())?)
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
    // What is still to come may complete the last character.
    let text = match spook_encoding::sniff(&bytes) {
        None if xhr.state.get() == 3 => {
            Decoder::new(encoding.unwrap_or_default(), false).decode(&bytes, false).unwrap_or_default()
        }
        _ => spook_encoding::decode(&bytes, encoding.unwrap_or_default()),
    };
    cx.new_string(&text)
}

fn document(cx: &mut Cx, xhr: &Xhr) -> JsResult {
    let Some(bytes) = body(xhr).filter(|_| xhr.state.get() == 4 && !cx.world.is_worker()) else {
        return Ok(Value::Null);
    };
    let essence = essence_of(xhr);
    let declared = declared_encoding(xhr).map(Encoding::name);
    let (text, encoding) = if is_xml(&essence) {
        spook_html::decode_xml(&bytes, declared)
    } else if essence == "text/html" {
        let encoding = spook_html::encoding(&bytes, declared).unwrap_or_default();
        (spook_encoding::decode(&bytes, encoding), encoding)
    } else {
        return Ok(Value::Null);
    };
    cx.cached("responseDocument", |cx| {
        let from = cx.window().document.get();
        let is_html = essence == "text/html";
        let Some(document) = parsing::parse_well_formed(cx, &text, &essence, is_html, from) else {
            return Ok(Value::Null);
        };
        cx.world.info(document).encoding.set(encoding);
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
            let kind = kind_of(&xhr).map_or_else(|| "text/xml".to_owned(), |kind| kind.to_string());
            blob::object(cx, Blob { bytes: bytes.into(), kind, ..Blob::default() })
        }),
        // What is not valid is null.
        _ => cx.cached("response", |cx| Ok(parse_json(cx, &bytes).unwrap_or(Value::Null))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_said_to_be_in_utf_8() {
        for (given, expected) in [
            ("text/javascript;charset=ASCII", "text/javascript;charset=UTF-8"),
            ("YO/yo;charset=x;yo=YO; X=y", "yo/yo;charset=UTF-8;yo=YO;x=y"),
            ("text/plain;charset=\" utf-8\"", "text/plain;charset=UTF-8"),
            // What is right or says nothing about it stays exactly as it is.
            ("text/plain;charset=utf-8 ;x=x", "text/plain;charset=utf-8 ;x=x"),
            ("text/plain;charset=\"utf-8\"", "text/plain;charset=\"utf-8\""),
            ("Text/Plain;  hi=bye", "Text/Plain;  hi=bye"),
            ("charset=bogus", "charset=bogus"),
            ("", ""),
        ] {
            let mut kind = given.to_owned();
            say_utf_8(&mut kind);
            assert_eq!(kind, expected, "{given}");
        }
    }
}
