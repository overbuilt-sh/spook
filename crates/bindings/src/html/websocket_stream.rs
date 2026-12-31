//! Sockets whose messages are chunks of streams, so that neither side is faster
//! than the other can follow: <https://websockets.spec.whatwg.org/#the-websocketstream-interface>

use super::websocket::{self, CONNECTING, OPEN, Socket};
use crate::dom::abort;
use crate::dom::exception::{Closing, DomException};
use crate::streams::readable;
use crate::streams::source::Source;
use crate::streams::writable::{self, Sink};
use crate::streams::{controller, new_promise, reject, resolve, resolved, set_handled};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, ObjectId, Shape, Tracer, Value};
use spook_net::{End, Limits, Message, News};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

/// How many bytes of messages may wait for the page before the server has to.
const MAX_UNREAD: usize = 1 << 20;

/// The state of a `WebSocketStream`.
struct Stream {
    socket: Rc<Socket>,
    opened: Value,
    closed: Value,
    /// These are undefined until the server agreed.
    readable: Cell<Value>,
    writable: Cell<Value>,
    /// Messages that nobody read yet.
    arrived: RefCell<VecDeque<Message>>,
    /// Whether the page wants the next one.
    is_wanted: Cell<bool>,
    /// Whether nothing comes after those.
    is_over: Cell<bool>,
    /// How many bytes are left of each write, and its promise.
    writes: RefCell<VecDeque<(usize, Value)>>,
    /// The promise of closing the writable side.
    finishing: Cell<Value>,
    /// The peer closed with writes still pending, including queued chunks
    /// that hadn't reached the socket. Reuse this error for all of them.
    broken: Cell<Value>,
}

impl State for Stream {
    fn trace(&self, tracer: &mut Tracer) {
        let own = [
            self.opened,
            self.closed,
            self.readable.get(),
            self.writable.get(),
            self.finishing.get(),
            self.broken.get(),
        ];
        own.into_iter().for_each(|value| tracer.value(value));
        self.writes.borrow().iter().for_each(|(_, promise)| tracer.value(*promise));
        tracer.add_bytes(self.arrived.borrow().iter().map(Message::size).sum());
    }
}

impl Stream {
    /// Ends the connection as the page wants it.
    fn say_goodbye(&self, cx: &mut Cx, closing: Closing) {
        if self.socket.ready.get() == CONNECTING {
            let error = failure(cx, "The socket was closed before it was connected", Closing::default());
            self.give_up(cx, error);
            websocket::forget(cx, &self.socket);
        } else {
            self.socket.close(closing.code.map(|code| (code, closing.reason)));
        }
    }

    /// Nothing comes and goes any more because of an error.
    fn give_up(&self, cx: &mut Cx, error: Value) {
        reject(cx, self.opened, error);
        reject(cx, self.closed, error);
        self.arrived.take();
        self.is_over.set(true);
        if !self.readable.get().is_undefined() {
            readable::fail(cx, self.readable.get(), error);
        }
        self.stop_writing(cx, error);
    }

    fn stop_writing(&self, cx: &mut Cx, error: Value) {
        let error = if self.broken.get().is_undefined() { error } else { self.broken.get() };
        for (_, promise) in self.writes.take() {
            reject(cx, promise, error);
        }
        reject(cx, self.finishing.take(), error);
        if !self.writable.get().is_undefined() {
            writable::error_stream(cx, self.writable.get(), error);
        }
    }

    /// Passes the next message on if there is one, and the page wants it.
    fn feed(&self, cx: &mut Cx) -> JsResult<()> {
        if !self.is_wanted.get() || self.readable.get().is_undefined() {
            return Ok(());
        }
        let controller = readable::controller(cx, self.readable.get());
        let Some(message) = self.arrived.borrow_mut().pop_front() else {
            if self.is_over.get() {
                controller::close(cx, controller);
            }
            return Ok(());
        };
        self.is_wanted.set(false);
        self.socket.taken(message.size());
        let chunk = match message {
            Message::Text(text) => cx.vm.new_string(&text),
            Message::Binary(bytes) => {
                let length = bytes.len();
                cx.vm.add_external_bytes(length);
                let buffer = cx.vm.new_array_buffer(bytes);
                cx.vm.new_view("Uint8Array", buffer, 0, length).into()
            }
        };
        cx.hold(&[chunk]);
        controller::enqueue(cx, controller, chunk)
    }
}

/// A `WebSocketError`.
fn failure(cx: &mut Cx, message: &str, closing: Closing) -> Value {
    let error = DomException { closing, ..DomException::new("WebSocketError", message) };
    error.make(cx).unwrap_or_default()
}

/// Something happened to the socket of `object`.
pub fn react(cx: &mut Cx, object: Value, news: News) {
    let Some(stream) = cx.state_of::<Stream>(object) else { return };
    match news {
        News::Cookies(received) => received.keep(),
        News::Open { protocol, extensions } => {
            if stream.socket.ready.get() == CONNECTING {
                stream.socket.ready.set(OPEN);
                let result = open(cx, object, &stream, &protocol, &extensions);
                cx.check(result);
            }
        }
        News::Message(message) => {
            let readable = stream.readable.get();
            if readable.is_undefined() || !readable::is_open(cx, readable) {
                return stream.socket.taken(message.size());
            }
            stream.arrived.borrow_mut().push_back(message);
            let result = stream.feed(cx).map(|()| Value::Undefined);
            cx.check(result);
        }
        News::Sent(mut bytes) => {
            stream.socket.sent(bytes);
            // A local flush after the peer's Close cannot finish a write
            // that was outstanding when the peer stopped reading.
            if !stream.broken.get().is_undefined() {
                return;
            }
            while bytes > 0 {
                let Some((left, promise)) = stream.writes.borrow_mut().pop_front() else { break };
                if left > bytes {
                    stream.writes.borrow_mut().push_front((left - bytes, promise));
                    break;
                }
                bytes -= left;
                resolve(cx, promise, Value::Undefined);
            }
        }
        News::Closing => {
            stream.socket.is_closing();
            let writable = stream.writable.get();
            if !writable.is_undefined() {
                let error = cx.new_exception("InvalidStateError", "The server closes the socket");
                if !stream.writes.borrow().is_empty() || writable::has_queued_writes(cx, writable) {
                    stream.broken.set(error);
                }
                writable::error_stream(cx, writable, error);
            }
        }
        News::Closed(end) => close(cx, &stream, end),
    }
}

/// <https://websockets.spec.whatwg.org/#dictdef-websocketopeninfo>
fn open(cx: &mut Cx, object: Value, stream: &Stream, protocol: &str, extensions: &str) -> JsResult {
    let readable = readable::create(cx, Source::Socket(object), 1.0, Value::Undefined, Value::Undefined)?;
    stream.readable.set(readable);
    let writable = writable::create(cx, Sink::Socket(object), 1.0, Value::Undefined, Value::Undefined)?;
    stream.writable.set(writable);
    let info = cx.vm.new_object();
    cx.hold(&[info.into()]);
    let extensions = cx.vm.new_string(extensions);
    cx.put(info, "extensions", extensions);
    let protocol = cx.vm.new_string(protocol);
    cx.put(info, "protocol", protocol);
    cx.put(info, "readable", readable);
    cx.put(info, "writable", writable);
    resolve(cx, stream.opened, info.into());
    Ok(Value::Undefined)
}

/// The connection is over.
fn close(cx: &mut Cx, stream: &Stream, End { code, reason, is_clean, .. }: End) {
    websocket::forget(cx, &stream.socket);
    let closing = Closing { code: Some(code), reason };
    if !is_clean {
        let error = failure(cx, "The connection was lost", closing);
        return stream.give_up(cx, error);
    }
    if stream.broken.get().is_undefined() && stream.writes.borrow().is_empty() {
        let info = cx.vm.new_object();
        cx.hold(&[info.into()]);
        cx.put(info, "closeCode", u32::from(code).into());
        let reason = cx.vm.new_string(&closing.reason);
        cx.put(info, "reason", reason);
        resolve(cx, stream.closed, info.into());
    } else {
        let error = failure(cx, "The server closed the socket before it got everything", closing);
        reject(cx, stream.closed, error);
    }
    resolve(cx, stream.finishing.take(), Value::Undefined);
    let error = cx.new_exception("InvalidStateError", "The socket is closed");
    stream.stop_writing(cx, error);
    stream.is_over.set(true);
    if stream.arrived.borrow().is_empty() && !stream.readable.get().is_undefined() {
        let controller = readable::controller(cx, stream.readable.get());
        controller::close(cx, controller);
    }
}

// What the streams ask for.

pub fn pull(cx: &mut Cx, object: Value) -> JsResult {
    if let Some(stream) = cx.state_of::<Stream>(object) {
        stream.is_wanted.set(true);
        stream.feed(cx)?;
    }
    Ok(Value::Undefined)
}

/// Nobody reads or writes any more, for this reason.
pub fn abandon(cx: &mut Cx, object: Value, reason: Value) -> Value {
    if let Some(stream) = cx.state_of::<Stream>(object) {
        let left = stream.arrived.take();
        stream.socket.taken(left.iter().map(Message::size).sum());
        let known = cx.state_of::<DomException>(reason).filter(|error| error.name == "WebSocketError");
        let closing = known.map(|error| error.closing.clone()).unwrap_or_default();
        stream.say_goodbye(cx, closing);
    }
    resolved(cx, Value::Undefined)
}

/// Whether the bytes of a buffer or view can neither move nor change elsewhere.
fn is_plain(cx: &Cx, chunk: Value) -> bool {
    chunk.as_object().is_some_and(|object| match cx.vm.shape(object) {
        Shape::View(_, buffer, ..) => cx.vm.is_plain_buffer(buffer),
        _ => cx.vm.is_plain_buffer(object),
    })
}

pub fn write(cx: &mut Cx, object: Value, chunk: Value) -> JsResult {
    let Some(stream) = cx.state_of::<Stream>(object) else { return Ok(Value::Undefined) };
    let message = if cx.vm.buffer_source_range(chunk).is_some() {
        if !is_plain(cx, chunk) {
            return cx.type_error("The buffer is shared or resizable");
        }
        Message::Binary(cx.vm.buffer_source_bytes(chunk).unwrap_or_default())
    } else {
        Message::Text(cx.text(chunk)?)
    };
    let (promise, size) = (new_promise(cx), message.size());
    if size == 0 {
        // Nobody says when this is sent.
        resolve(cx, promise, Value::Undefined);
    } else {
        stream.writes.borrow_mut().push_back((size, promise));
    }
    stream.socket.send(cx, message);
    Ok(promise)
}

/// Says goodbye after what was written. Returns a promise for when the server
/// did as well.
pub fn finish(cx: &mut Cx, object: Value) -> Value {
    let promise = new_promise(cx);
    if let Some(stream) = cx.state_of::<Stream>(object) {
        stream.finishing.set(promise);
        stream.say_goodbye(cx, Closing::default());
    }
    promise
}

fn construct(cx: &mut Cx) -> JsResult {
    let address = cx.string(0)?;
    let options = cx.dict(1)?;
    let mut protocols = Vec::new();
    if let Some(names) = cx.member(options, "protocols")? {
        if !names.is_object() {
            return cx.type_error("The protocols are no list");
        }
        for name in cx.vm.values_of(names)? {
            protocols.push(cx.text(name)?);
        }
    }
    let signal = cx.member(options, "signal")?;
    if signal.is_some_and(|signal| !abort::is_signal(cx, signal)) {
        return cx.type_error("The signal is no AbortSignal");
    }
    let url = websocket::parse(cx, &address)?;
    websocket::check_names(cx, &protocols)?;
    let socket = Rc::new(Socket::new(cx.world.next_id(), url));
    let (opened, closed) = (new_promise(cx), new_promise(cx));
    // Both say the same, so nobody needs to look at each of them.
    set_handled(cx, opened);
    set_handled(cx, closed);
    let object = cx.construct(Stream {
        socket: socket.clone(),
        opened,
        closed,
        readable: Cell::default(),
        writable: Cell::default(),
        arrived: RefCell::default(),
        is_wanted: Cell::default(),
        is_over: Cell::default(),
        writes: RefCell::default(),
        finishing: Cell::default(),
        broken: Cell::default(),
    })?;
    if let Some(signal) = signal {
        if let Some(reason) = abort::reason(cx, signal) {
            websocket::forget(cx, &socket);
            reject(cx, opened, reason);
            reject(cx, closed, reason);
            return Ok(object);
        }
        abort::on_abort(cx, signal, vec![object, signal], |cx, values| {
            let Some(stream) = cx.state_of::<Stream>(values[0]) else { return };
            if stream.socket.ready.get() == CONNECTING {
                let reason = abort::reason(cx, values[1]).unwrap_or_default();
                websocket::forget(cx, &stream.socket);
                stream.give_up(cx, reason);
            }
        });
    }
    websocket::connect(cx, object, socket, protocols, Limits { max_unread: MAX_UNREAD, space: None }, true);
    Ok(object)
}

/// <https://websockets.spec.whatwg.org/#dictdef-websocketcloseinfo>
fn closing(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<Closing> {
    let code = match cx.member(options, "closeCode")? {
        None => None,
        Some(code) => match cx.whole(code)? {
            code @ (1000 | 3000..=4999) => Some(code as u16),
            0..=65535 => {
                return cx.throw("InvalidAccessError", "Scripts can only say 1000, or 3000 to 4999");
            }
            _ => return cx.type_error("The code is too large"),
        },
    };
    let reason = cx.member_string(options, "reason")?.unwrap_or_default();
    if reason.len() > 123 {
        return cx.throw("SyntaxError", "The reason is too long");
    }
    // There is no reason without a code.
    Ok(Closing { code: code.or((!reason.is_empty()).then_some(1000)), reason })
}

pub const WEB_SOCKET_STREAM: Interface =
    interface("WebSocketStream").everywhere().constructor(1, construct).members(&[
        Get("url", |cx| {
            let stream = cx.state::<Stream>()?;
            cx.new_string(stream.socket.url.as_str())
        }),
        Get("opened", |cx| Ok(cx.state::<Stream>()?.opened)),
        Get("closed", |cx| Ok(cx.state::<Stream>()?.closed)),
        Method("close", 0, |cx| {
            let stream = cx.state::<Stream>()?;
            let options = cx.dict(0)?;
            let closing = closing(cx, options)?;
            if stream.socket.ready.get() <= OPEN {
                stream.say_goodbye(cx, closing);
                if stream.finishing.get().is_undefined() && !stream.writable.get().is_undefined() {
                    let error = cx.new_exception("InvalidStateError", "The socket was closed");
                    writable::error_stream(cx, stream.writable.get(), error);
                }
            }
            Ok(Value::Undefined)
        }),
    ]);

/// <https://websockets.spec.whatwg.org/#the-websocketerror-interface>
pub const WEB_SOCKET_ERROR: Interface = interface("WebSocketError")
    .everywhere()
    .extends("DOMException")
    .constructor(0, |cx| {
        let message = cx.string_or(0, "")?;
        let options = cx.dict(1)?;
        let closing = closing(cx, options)?;
        cx.construct_error(DomException { closing, ..DomException::new("WebSocketError", &message) })
    })
    .members(&[
        Get("closeCode", |cx| {
            let code = cx.state::<DomException>()?.closing.code;
            Ok(code.map_or(Value::Null, |code| u32::from(code).into()))
        }),
        Get("reason", |cx| {
            let error = cx.state::<DomException>()?;
            cx.new_string(&error.closing.reason)
        }),
    ]);
