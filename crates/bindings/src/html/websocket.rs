//! <https://websockets.spec.whatwg.org/#the-websocket-interface>

use super::messaging::deliver;
use super::{policy, websocket_stream};
use crate::dom::events;
use crate::fetch::blob::Blob;
use crate::indexed_db::one_or_many;
use crate::jobs;
use crate::post::Rest;
use crate::webidl::Member::{self, Attr, Const, Get, Handler, Method};
use crate::webidl::{Cx, Field, Interface, Platform, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Shape, Tracer, Value};
use spook_net::policies::Space;
use spook_net::{Contents, End, Limits, Message, News, Reason, Request};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};
use url::Url;

pub const CONNECTING: u32 = 0;
pub const OPEN: u32 = 1;
const CLOSING: u32 = 2;
const CLOSED: u32 = 3;

/// What the other end has to hear.
#[derive(Debug)]
enum Next {
    Send(Message),
    /// A message that is still being read from the disk, by a number of its own.
    Read(u64),
    Close(Option<Reason>),
}

/// The state of a `WebSocket`, or a part of that of a `WebSocketStream`.
pub struct Socket {
    id: u64,
    pub url: Url,
    pub ready: Cell<u32>,
    /// How many bytes were not sent yet.
    waiting: Cell<usize>,
    protocol: RefCell<String>,
    extensions: RefCell<String>,
    /// Whether bytes arrive as an `ArrayBuffer`, and not as a `Blob`.
    makes_buffers: Cell<bool>,
    /// The other end. Dropping it closes the connection.
    remote: RefCell<Option<spook_net::Socket>>,
    /// What waits for a file to be read, which comes first.
    next: RefCell<VecDeque<Next>>,
}

impl State for Socket {}

impl Socket {
    pub fn new(id: u64, url: Url) -> Self {
        Self {
            id,
            url,
            ready: Cell::new(CONNECTING),
            waiting: Cell::new(0),
            protocol: RefCell::default(),
            extensions: RefCell::default(),
            makes_buffers: Cell::new(false),
            remote: RefCell::default(),
            next: RefCell::default(),
        }
    }

    pub fn send(&self, cx: &Cx, message: Message) {
        // What comes too late counts as well, and is never sent.
        self.waiting.set(self.waiting.get() + message.size());
        if self.ready.get() == OPEN {
            self.pass(Next::Send(message));
        }
        if let Some(known) = cx.world.sockets.0.borrow_mut().get_mut(&self.id) {
            known.last = Instant::now();
        }
    }

    /// Sends a file once another thread has read it. What comes later waits.
    fn send_file(self: &Rc<Self>, cx: &Cx, contents: Contents) {
        self.waiting.set(self.waiting.get() + contents.len());
        let known = cx.world.sockets.0.borrow().get(&self.id).map(|known| (known.object, known.realm));
        let Some((object, realm)) = known.filter(|_| self.ready.get() == OPEN) else { return };
        let (number, own) = (cx.world.next_id(), self.clone());
        self.next.borrow_mut().push_back(Next::Read(number));
        let (window, work) = (cx.world.window_of(realm), move || contents.read().ok());
        jobs::start_for(&cx.world, &window, vec![object.into()], work, move |_, _, bytes| {
            own.was_read(number, bytes.flatten());
        });
    }

    fn was_read(&self, number: u64, bytes: Option<Vec<u8>>) {
        let message = match bytes {
            Some(bytes) => Next::Send(Message::Binary(bytes)),
            None => {
                // The server must not take what follows for all there was.
                self.is_closing();
                Next::Close(None)
            }
        };
        let mut next = self.next.borrow_mut();
        let is_it = |next: &&mut Next| matches!(next, Next::Read(other) if *other == number);
        if let Some(place) = next.iter_mut().find(is_it) {
            *place = message;
        }
        while next.front().is_some_and(|first| !matches!(first, Next::Read(_))) {
            next.pop_front().into_iter().for_each(|first| self.tell(first));
        }
    }

    /// Tells the other end, after everything that waits.
    fn pass(&self, last: Next) {
        let mut next = self.next.borrow_mut();
        if next.is_empty() { self.tell(last) } else { next.push_back(last) }
    }

    fn tell(&self, next: Next) {
        match (&*self.remote.borrow(), next) {
            (Some(remote), Next::Send(message)) => remote.send(message),
            (Some(remote), Next::Close(reason)) => remote.close(reason),
            _ => {}
        }
    }

    pub fn sent(&self, bytes: usize) {
        self.waiting.set(self.waiting.get().saturating_sub(bytes));
    }

    /// The page looked at this many bytes.
    pub fn taken(&self, bytes: usize) {
        if let Some(remote) = &*self.remote.borrow() {
            remote.taken(bytes);
        }
    }

    pub fn is_closing(&self) {
        self.ready.set(CLOSING.max(self.ready.get()));
    }

    pub fn close(&self, reason: Option<Reason>) {
        if self.ready.get() < CLOSING {
            self.ready.set(CLOSING);
            self.pass(Next::Close(reason));
        }
    }
}

/// Lets go of a socket that is closed, or closes it.
pub fn forget(cx: &Cx, socket: &Socket) {
    socket.ready.set(CLOSED);
    socket.remote.take();
    cx.world.sockets.0.borrow_mut().remove(&socket.id);
}

struct Known {
    object: ObjectId,
    realm: u32,
    platform: Rc<Platform>,
    socket: Rc<Socket>,
    /// Whether it is that of a `WebSocketStream`.
    is_stream: bool,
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
            // Its streams may be in use without the object.
            let is_used = known.is_stream || known.socket.waiting.get() > 0;
            if is_used || !known.platform.listeners.borrow().is_empty() {
                tracer.object(known.object);
            }
        }
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.0.borrow_mut().retain(|_, known| is_live(known.object));
    }

    pub fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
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
        (known.object, known.realm, known.socket.clone(), known.is_stream)
    });
    let Some((object, realm, socket, is_stream)) = found else { return };
    let window = world.window_of(realm);
    world.queue_for(Some(&window), vec![object.into()], move |cx, values| {
        if is_stream {
            websocket_stream::react(cx, values[0], news);
        } else {
            react(cx, values[0], &socket, news);
        }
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
            socket.taken(message.size());
            if socket.ready.get() == OPEN {
                let data = show(cx, socket, message);
                deliver(cx, object, data, Vec::new(), Some(socket.url.origin()), Value::Null);
            }
        }
        News::Sent(bytes) => socket.sent(bytes),
        News::Closing => socket.is_closing(),
        News::Closed(End { code, reason, is_clean, has_failed }) => {
            forget(cx, socket);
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
pub fn parse(cx: &mut Cx, text: &str) -> JsResult<Url> {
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

pub fn check_names(cx: &mut Cx, names: &[String]) -> JsResult<()> {
    if are_valid(names) {
        Ok(())
    } else {
        cx.throw("SyntaxError", "The names of the protocols are not valid")
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let address = cx.string(0)?;
    let mut space = None;
    let protocols = match cx.arg(1) {
        Value::Undefined => Vec::new(),
        Value::Object(object) if !cx.vm.iterator_method(object.into())?.is_object() => {
            // <https://websockets.spec.whatwg.org/#dictdef-websocketinit>
            if let Some(name) = cx.member_string(Some(object), "targetAddressSpace")? {
                space = Some(match name.as_str() {
                    "public" => Space::Public,
                    "local" => Space::Local,
                    "loopback" => Space::Loopback,
                    _ => return cx.type_error("There is no such part of the network"),
                });
            }
            match cx.member(Some(object), "protocols")? {
                Some(names) => one_or_many(cx, names)?.map_or_else(|names| names, |name| vec![name]),
                None => Vec::new(),
            }
        }
        value => one_or_many(cx, value)?.map_or_else(|names| names, |name| vec![name]),
    };
    let protocols: Vec<String> = protocols.iter().map(|name| String::from_utf16_lossy(name)).collect();
    let url = parse(cx, &address)?;
    check_names(cx, &protocols)?;
    let object = cx.construct(Socket::new(cx.world.next_id(), url))?;
    if let Some(socket) = cx.state_of::<Socket>(object) {
        connect(cx, object, socket, protocols, Limits { space, ..Limits::default() }, false);
    }
    Ok(object)
}

/// Asks the server. `is_stream` is for that of a `WebSocketStream`.
pub fn connect(
    cx: &mut Cx,
    object: Value,
    socket: Rc<Socket>,
    protocols: Vec<String>,
    limits: Limits,
    is_stream: bool,
) {
    let (window, id) = (cx.window(), socket.id);
    let mut request = Request::get(socket.url.clone(), cx.world.info(window.document.get()).client());
    request.cause = policy::cause(cx, None);
    request.policies = Some(cx.policies());
    request.headers = vec![("Accept-Language".to_owned(), window.view.region().accept_language())];
    window.sign(&mut request);
    let known = object.as_object().and_then(|object| cx.world.platform(cx.vm, object.into()));
    let Some(platform) = known else { return };
    let post = cx.world.post.clone();
    let tell = move |news| post.send(move |world, _| hear(world, id, news));
    let origin = window.origin.ascii_serialization();
    let remote = window.view.loader().open_socket(request, origin, protocols, limits, Box::new(tell));
    *socket.remote.borrow_mut() = Some(remote);
    if let Value::Object(object) = object {
        let known = Known { object, realm: window.realm, platform, socket, is_stream, last: Instant::now() };
        cx.world.sockets.0.borrow_mut().insert(id, known);
    }
}

/// The `BufferSource` member of the `send()` union: <https://webidl.spec.whatwg.org/#es-union>
pub fn send_bytes(cx: &mut Cx, data: Value) -> JsResult<Option<Vec<u8>>> {
    let Value::Object(object) = data else { return Ok(None) };
    // Asking for the shape of other objects can copy their contents.
    if cx.vm.buffer_source_range(data).is_none() {
        return Ok(None);
    }
    // A bare `SharedArrayBuffer` falls through to `USVString`. A view matches
    // `ArrayBufferView` first, so its backing buffer must pass conversion.
    let buffer = match cx.vm.shape(object) {
        Shape::ArrayBuffer if !cx.vm.is_shared_buffer(object) => object,
        Shape::View(_, buffer, ..) => buffer,
        _ => return Ok(None),
    };
    if !cx.vm.is_plain_buffer(buffer) {
        return cx.type_error("The buffer is shared or resizable");
    }
    Ok(cx.vm.buffer_source_bytes(data))
}

fn send(cx: &mut Cx) -> JsResult {
    let data = cx.arg(0);
    let blob = cx.state_of::<Blob>(data);
    let message = if let Some(blob) = &blob {
        // Nothing, if it is not in memory yet.
        Message::Binary(blob.bytes.memory().map_or_else(Vec::new, |bytes| bytes.to_vec()))
    } else if let Some(bytes) = send_bytes(cx, data)? {
        Message::Binary(bytes)
    } else {
        Message::Text(cx.string(0)?)
    };
    let socket = cx.state::<Socket>()?;
    if socket.ready.get() == CONNECTING {
        return cx.throw("InvalidStateError", "The socket is not connected yet");
    }
    match blob.filter(|blob| blob.bytes.memory().is_none()) {
        Some(file) => socket.send_file(cx, file.bytes.clone()),
        None => socket.send(cx, message),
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
    socket.close(code.map(|code| (code, reason)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use spook_net::SocketOrder;
    use std::sync::{Arc, Mutex};

    #[test]
    fn messages_wait_for_files_before_them() {
        let open = || {
            let (told, socket) = (
                Arc::<Mutex<Vec<String>>>::default(),
                Socket::new(1, Url::parse("ws://a.example/").unwrap()),
            );
            let list = told.clone();
            *socket.remote.borrow_mut() = Some(spook_net::Socket::new(move |order| {
                list.lock().unwrap().push(match order {
                    SocketOrder::Send(Message::Text(text)) => text,
                    SocketOrder::Send(Message::Binary(bytes)) => format!("{bytes:?}"),
                    SocketOrder::Close(reason) => format!("{reason:?}"),
                    SocketOrder::Taken(_) => "taken".to_owned(),
                });
            }));
            socket.ready.set(OPEN);
            (socket, move || std::mem::take(&mut *told.lock().unwrap()).join(" "))
        };
        let text = |text: &str| Next::Send(Message::Text(text.to_owned()));
        let (socket, told) = open();
        socket.pass(text("a"));
        socket.next.borrow_mut().push_back(Next::Read(1));
        socket.pass(text("b"));
        socket.next.borrow_mut().push_back(Next::Read(2));
        socket.pass(text("c"));
        assert_eq!(told(), "a");
        // The second one is there earlier.
        socket.was_read(2, Some(vec![2]));
        assert_eq!(told(), "");
        socket.was_read(1, Some(vec![1]));
        assert_eq!(told(), "[1] b [2] c");
        socket.next.borrow_mut().push_back(Next::Read(3));
        socket.close(Some((3000, "done".to_owned())));
        assert_eq!((told(), socket.ready.get()), (String::new(), CLOSING));
        socket.was_read(3, Some(vec![3]));
        assert_eq!(told(), "[3] Some((3000, \"done\"))");

        let (socket, told) = open();
        socket.next.borrow_mut().push_back(Next::Read(1));
        socket.was_read(1, None);
        assert_eq!((told(), socket.ready.get()), ("None".to_owned(), CLOSING));
    }
}
