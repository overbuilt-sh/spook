//! <https://websockets.spec.whatwg.org/#the-websocket-interface>

use super::messaging::deliver;
use super::policy;
use crate::dom::events;
use crate::fetch::blob::Blob;
use crate::indexed_db::one_or_many;
use crate::post::Rest;
use crate::webidl::Member::{self, Attr, Const, Get, Handler, Method};
use crate::webidl::{Cx, Field, Interface, Platform, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_net::{End, Message, News, Request};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use url::Url;

const CONNECTING: u32 = 0;
const OPEN: u32 = 1;
const CLOSING: u32 = 2;
const CLOSED: u32 = 3;

/// The state of a `WebSocket`.
struct Socket {
    id: u64,
    url: Url,
    ready: Cell<u32>,
    /// How many bytes were not sent yet.
    waiting: Cell<usize>,
    protocol: RefCell<String>,
    extensions: RefCell<String>,
    /// Whether bytes arrive as an `ArrayBuffer`, and not as a `Blob`.
    makes_buffers: Cell<bool>,
    /// The other end. Dropping it closes the connection.
    remote: RefCell<Option<spook_net::Socket>>,
}

impl State for Socket {}

struct Known {
    object: ObjectId,
    realm: u32,
    platform: Rc<Platform>,
    socket: Rc<Socket>,
    /// When something came or went.
    last: Instant,
}

/// The sockets of a world that are not closed.
#[derive(Default)]
pub struct Sockets(RefCell<HashMap<u64, Known>>);

impl Sockets {
    /// Without listeners, nobody misses one:
    /// <https://websockets.spec.whatwg.org/#garbage-collection>
    pub fn trace(&self, tracer: &mut Tracer) {
        for known in self.0.borrow().values() {
            if known.socket.waiting.get() > 0 || !known.platform.listeners.borrow().is_empty() {
                tracer.object(known.object);
            }
        }
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.0.borrow_mut().retain(|_, known| is_live(known.object));
    }

    /// Lets go of those in windows that `is_over` finds.
    pub fn close(&self, is_over: impl Fn(u32) -> bool) {
        self.0.borrow_mut().retain(|_, known| {
            let is_over = is_over(known.realm);
            if is_over {
                known.socket.ready.set(CLOSED);
                known.socket.remote.take();
            }
            !is_over
        });
    }

    /// Whether something is on its way, or may come at any time.
    pub fn rest(&self) -> Rest {
        let rest = |known: &Known| {
            let is_open = known.socket.ready.get() == OPEN && known.socket.waiting.get() == 0;
            if is_open && known.last.elapsed() > Duration::from_millis(500) {
                Rest::Until(Instant::now() + Duration::from_secs(3600))
            } else {
                Rest::Never
            }
        };
        self.0.borrow().values().map(rest).min().unwrap_or(Rest::Forever)
    }
}

fn hear(world: &World, id: u64, news: News) {
    let found = world.sockets.0.borrow_mut().get_mut(&id).map(|known| {
        known.last = Instant::now();
        (known.object, known.realm, known.socket.clone())
    });
    let Some((object, realm, socket)) = found else { return };
    let window = world.window_of(realm);
    world.queue_for(Some(&window), vec![object.into()], move |cx, values| {
        react(cx, values[0], &socket, news);
    });
}

fn react(cx: &mut Cx, object: Value, socket: &Rc<Socket>, news: News) {
    match news {
        News::Cookies(received) => received.keep(),
        News::Open { protocol, extensions } => {
            if socket.ready.get() == CONNECTING {
                socket.ready.set(OPEN);
                (*socket.protocol.borrow_mut(), *socket.extensions.borrow_mut()) = (protocol, extensions);
                events::fire(cx, object, "open", false, false);
            }
        }
        News::Message(message) => {
            if let Some(remote) = &*socket.remote.borrow() {
                remote.taken(message.size());
            }
            if socket.ready.get() == OPEN {
                let data = show(cx, socket, message);
                deliver(
                    cx,
                    object,
                    data,
                    Vec::new(),
                    &socket.url.origin().ascii_serialization(),
                    Value::Null,
                );
            }
        }
        News::Sent(bytes) => socket.waiting.set(socket.waiting.get().saturating_sub(bytes)),
        News::Closing => socket.ready.set(CLOSING.max(socket.ready.get())),
        News::Closed(End { code, reason, is_clean, has_failed }) => {
            socket.ready.set(CLOSED);
            socket.remote.take();
            cx.world.sockets.0.borrow_mut().remove(&socket.id);
            if has_failed {
                events::fire(cx, object, "error", false, false);
            }
            let reason = cx.vm.new_string(&reason);
            let fields =
                [("wasClean", is_clean.into()), ("code", u32::from(code).into()), ("reason", reason)];
            let event = events::create(cx, "CloseEvent", "close", [false; 3], &fields);
            events::dispatch(cx, object, event);
        }
    }
}

fn show(cx: &mut Cx, socket: &Socket, message: Message) -> JsResult {
    Ok(match message {
        Message::Text(text) => cx.vm.new_string(&text),
        Message::Binary(bytes) if socket.makes_buffers.get() => cx.vm.new_array_buffer(bytes).into(),
        Message::Binary(bytes) => {
            let blob = Blob { bytes: bytes.into(), kind: String::new(), name: None, modified: 0.0 };
            cx.create("Blob", blob)?
        }
    })
}

/// <https://websockets.spec.whatwg.org/#get-a-url-record>
fn parse(cx: &mut Cx, text: &str) -> JsResult<Url> {
    let base = cx.world.base_url(cx.window().document.get());
    let Ok(mut url) = base.join(text) else {
        return cx.throw("SyntaxError", "This is no address");
    };
    let scheme = match url.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        _ => return cx.throw("SyntaxError", "Sockets need an address with ws or wss"),
    };
    // This cannot fail between schemes of this kind.
    let _ = url.set_scheme(scheme);
    if url.fragment().is_some() {
        return cx.throw("SyntaxError", "Addresses of sockets have no fragment");
    }
    Ok(url)
}

/// Whether names of protocols are fit for a header, and none is there twice.
fn are_valid(names: &[String]) -> bool {
    let is_token = |name: &String| {
        let is_known = |byte: u8| byte.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?={}".contains(&byte);
        !name.is_empty() && name.bytes().all(is_known)
    };
    let is_twice = |at: usize| names[..at].iter().any(|name| name.eq_ignore_ascii_case(&names[at]));
    names.iter().all(is_token) && !(0..names.len()).any(is_twice)
}

fn construct(cx: &mut Cx) -> JsResult {
    let address = cx.string(0)?;
    let protocols = match cx.arg(1) {
        Value::Undefined => Vec::new(),
        Value::Object(object) if !cx.vm.iterator_method(object.into())?.is_object() => {
            // <https://websockets.spec.whatwg.org/#dictdef-websocketinit>
            match cx.member(Some(object), "protocols")? {
                Some(names) => one_or_many(cx, names)?.map_or_else(|names| names, |name| vec![name]),
                None => Vec::new(),
            }
        }
        value => one_or_many(cx, value)?.map_or_else(|names| names, |name| vec![name]),
    };
    let protocols: Vec<String> = protocols.iter().map(|name| String::from_utf16_lossy(name)).collect();
    let url = parse(cx, &address)?;
    if !are_valid(&protocols) {
        return cx.throw("SyntaxError", "The names of the protocols are not valid");
    }
    let (window, id) = (cx.window(), cx.world.next_id());
    let mut request = Request::get(url.clone(), cx.world.info(window.document.get()).client());
    request.cause = policy::cause(cx, None);
    request.policies = Some(cx.policies());
    request.headers = vec![("Accept-Language".to_owned(), window.view.region().accept_language())];
    window.sign(&mut request);
    let object = cx.construct(Socket {
        id,
        url,
        ready: Cell::new(CONNECTING),
        waiting: Cell::new(0),
        protocol: RefCell::default(),
        extensions: RefCell::default(),
        makes_buffers: Cell::new(false),
        remote: RefCell::default(),
    })?;
    let known = object.as_object().and_then(|object| cx.world.platform(cx.vm, object.into()));
    let (Some(platform), Some(socket)) = (known, cx.state_of::<Socket>(object)) else { return Ok(object) };
    let post = cx.world.post.clone();
    let tell = move |news| post.send(move |world, _| hear(world, id, news));
    let (origin, client) = (window.origin.ascii_serialization(), window.view.loader().client());
    *socket.remote.borrow_mut() = Some(spook_net::Socket::open(request, origin, protocols, client, tell));
    if let Value::Object(object) = object {
        let known = Known { object, realm: window.realm, platform, socket, last: Instant::now() };
        cx.world.sockets.0.borrow_mut().insert(id, known);
    }
    Ok(object)
}

fn send(cx: &mut Cx) -> JsResult {
    let data = cx.arg(0);
    let message = if let Some(blob) = cx.state_of::<Blob>(data) {
        Message::Binary(blob.bytes.to_vec())
    } else if let Some(bytes) = cx.vm.buffer_source_bytes(data) {
        Message::Binary(bytes)
    } else {
        Message::Text(cx.string(0)?)
    };
    let socket = cx.state::<Socket>()?;
    if socket.ready.get() == CONNECTING {
        return cx.throw("InvalidStateError", "The socket is not connected yet");
    }
    // What comes too late counts as well, and is never sent.
    socket.waiting.set(socket.waiting.get() + message.size());
    if let Some(remote) = socket.remote.borrow().as_ref().filter(|_| socket.ready.get() == OPEN) {
        remote.send(message);
    }
    if let Some(known) = cx.world.sockets.0.borrow_mut().get_mut(&socket.id) {
        known.last = Instant::now();
    }
    Ok(Value::Undefined)
}

fn close(cx: &mut Cx) -> JsResult {
    let code = match cx.arg(0) {
        Value::Undefined => None,
        value => {
            // Rounds to the nearest, and halves to even ones.
            let number = cx.vm.to_number(value)?.clamp(0.0, 65535.0);
            Some(if number.is_nan() { 0 } else { number.round_ties_even() as u16 })
        }
    };
    let reason = if cx.has(1) { cx.string(1)? } else { String::new() };
    let socket = cx.state::<Socket>()?;
    if code.is_some_and(|code| !matches!(code, 1000 | 3000..=4999)) {
        return cx.throw("InvalidAccessError", "Scripts can only say 1000, or 3000 to 4999");
    }
    if reason.len() > 123 {
        return cx.throw("SyntaxError", "The reason is too long");
    }
    if socket.ready.get() < CLOSING {
        socket.ready.set(CLOSING);
        if let Some(remote) = &*socket.remote.borrow() {
            remote.close(code.map(|code| (code, reason)));
        }
    }
    Ok(Value::Undefined)
}

pub const WEB_SOCKET: Interface =
    interface("WebSocket").everywhere().extends("EventTarget").constructor(1, construct).members(&[
        Const("CONNECTING", CONNECTING as f64),
        Const("OPEN", OPEN as f64),
        Const("CLOSING", CLOSING as f64),
        Const("CLOSED", CLOSED as f64),
        Get("url", |cx| {
            let socket = cx.state::<Socket>()?;
            cx.new_string(socket.url.as_str())
        }),
        Get("readyState", |cx| Ok(cx.state::<Socket>()?.ready.get().into())),
        Get("bufferedAmount", |cx| Ok((cx.state::<Socket>()?.waiting.get() as f64).into())),
        Get("extensions", |cx| {
            let socket = cx.state::<Socket>()?;
            cx.new_string(&socket.extensions.borrow())
        }),
        Get("protocol", |cx| {
            let socket = cx.state::<Socket>()?;
            cx.new_string(&socket.protocol.borrow())
        }),
        Attr(
            "binaryType",
            |cx| {
                let makes_buffers = cx.state::<Socket>()?.makes_buffers.get();
                cx.new_string(if makes_buffers { "arraybuffer" } else { "blob" })
            },
            |cx| {
                let (kind, socket) = (cx.string(0)?, cx.state::<Socket>()?);
                // Other words change nothing.
                match kind.as_str() {
                    "arraybuffer" => socket.makes_buffers.set(true),
                    "blob" => socket.makes_buffers.set(false),
                    _ => {}
                }
                Ok(Value::Undefined)
            },
        ),
        Method("send", 1, send),
        Method("close", 0, close),
        Handler("onopen"),
        Handler("onerror"),
        Handler("onclose"),
        Handler("onmessage"),
    ]);

pub const CLOSE_EVENT: Interface = events::event(
    "CloseEvent",
    &[
        Member::Field("wasClean", Field::Bool),
        Member::Field("code", Field::Long(0)),
        Member::Field("reason", Field::Str("")),
    ],
)
.everywhere();
