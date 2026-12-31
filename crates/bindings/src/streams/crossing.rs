//! Streams that move to another window or worker. What moves is one end of a
//! message channel; a stream here is piped to or from the other one:
//! <https://streams.spec.whatwg.org/#transferrable-streams>

use super::pipe::{self, Options};
use super::readable::{self, Readable};
use super::source::Source;
use super::transform;
use super::writable::{self, Sink, Writable};
use super::{controller, hidden, new_hidden, new_promise, react, resolve, resolved, set_handled};
use crate::html::messaging::{self, End, Port};
use crate::webidl::{Cx, State};
use spook_js::{Error, HostData, JsResult, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

/// What a stream next to a channel has besides.
#[derive(Default)]
struct Crossing {
    port: Rc<Port>,
    /// The stream on this side of the channel.
    stream: Cell<Value>,
    /// For a writable one, the promise for when the other side wants a chunk.
    /// Undefined if it does.
    wanted: Cell<Value>,
}

impl HostData for Crossing {
    fn trace(&self, tracer: &mut Tracer) {
        self.port.trace(tracer);
        tracer.value(self.stream.get());
        tracer.value(self.wanted.get());
    }
}

/// What a stream turns into on its way.
pub enum Moved {
    Readable(End),
    Writable(End),
    /// The readable and the writable side.
    Transform(End, End),
}

impl Moved {
    /// The stream on the side where it arrives.
    pub fn open(self, cx: &mut Cx) -> JsResult {
        match self {
            Self::Readable(end) => arrive(cx, end),
            Self::Writable(end) => leave(cx, end),
            Self::Transform(readable, writable) => {
                let readable = arrive(cx, readable)?;
                cx.hold(&[readable]);
                let writable = leave(cx, writable)?;
                transform::from_sides(cx, readable, writable)
            }
        }
    }
}

/// Whether an object is a stream that can move, if nothing locks it.
pub fn can_move(cx: &Cx, value: Value) -> bool {
    let is_writable = cx.state_of::<Writable>(value).is_some();
    readable::is_readable(cx, value)
        || is_writable && !cx.is(value, "FileSystemWritableFileStream")
        || transform::is_transform(cx, value)
}

/// Takes a stream away. The object for it stays, but is locked.
pub fn take(cx: &mut Cx, stream: Value) -> JsResult<Moved> {
    let sides = transform::is_transform(cx, stream).then(|| transform::sides(cx, stream));
    let is_locked = match sides {
        Some((readable, writable)) => readable::is_locked(cx, readable) || writable::is_locked(cx, writable),
        None if readable::is_readable(cx, stream) => readable::is_locked(cx, stream),
        None => writable::is_locked(cx, stream),
    };
    if is_locked {
        return cx.throw("DataCloneError", "A locked stream cannot be moved");
    }
    Ok(match sides {
        Some((readable, writable)) => {
            Moved::Transform(take_readable(cx, readable)?, take_writable(cx, writable)?)
        }
        None if readable::is_readable(cx, stream) => Moved::Readable(take_readable(cx, stream)?),
        None => Moved::Writable(take_writable(cx, stream)?),
    })
}

fn take_readable(cx: &mut Cx, stream: Value) -> JsResult<End> {
    let [own, other] = messaging::pipe(&cx.world.commons);
    let target = leave(cx, own)?;
    cx.hold(&[target]);
    connect(cx, stream, target)?;
    Ok(other)
}

fn take_writable(cx: &mut Cx, stream: Value) -> JsResult<End> {
    let [own, other] = messaging::pipe(&cx.world.commons);
    let source = arrive(cx, own)?;
    cx.hold(&[source]);
    connect(cx, source, stream)?;
    Ok(other)
}

fn connect(cx: &mut Cx, source: Value, target: Value) -> JsResult<()> {
    let done = pipe::pipe(cx, source, target, Options::default())?;
    set_handled(cx, done);
    Ok(())
}

/// The object that gets the messages of a port.
fn settle(cx: &mut Cx, end: End) -> (Value, Rc<Crossing>) {
    let port = Rc::new(Port::new(&cx.world, end));
    let object = new_hidden(cx, Crossing { port: port.clone(), ..Crossing::default() });
    cx.hold(&[object]);
    if let Value::Object(id) = object {
        port.settle(cx, id);
    }
    (object, hidden(cx, object))
}

/// A stream of what comes through a channel:
/// <https://streams.spec.whatwg.org/#abstract-opdef-setupcrossrealmtransformreadable>
fn arrive(cx: &mut Cx, end: End) -> JsResult {
    let (crossing, state) = settle(cx, end);
    let stream = readable::create(cx, Source::Crossing(crossing), 0.0, Value::Undefined, Value::Undefined)?;
    state.stream.set(stream);
    state.port.start(cx);
    Ok(stream)
}

/// A stream for what goes through a channel:
/// <https://streams.spec.whatwg.org/#abstract-opdef-setupcrossrealmtransformwritable>
fn leave(cx: &mut Cx, end: End) -> JsResult {
    let (crossing, state) = settle(cx, end);
    let wanted = new_promise(cx);
    state.wanted.set(wanted);
    let stream = writable::create(cx, Sink::Crossing(crossing), 1.0, Value::Undefined, Value::Undefined)?;
    state.stream.set(stream);
    state.port.start(cx);
    Ok(stream)
}

pub fn is_crossing(cx: &Cx, object: Value) -> bool {
    cx.vm.host_object_data::<Crossing>(object).is_some()
}

impl Crossing {
    fn send(&self, cx: &mut Cx, kind: &str, value: Value) -> JsResult<()> {
        let message = cx.vm.new_object();
        cx.hold(&[message.into(), value]);
        let kind = cx.vm.new_string(kind);
        cx.put(message, "type", kind);
        cx.put(message, "value", value);
        self.port.send(cx, message.into())
    }

    /// The same, but if the value cannot be copied, the other side hears why.
    fn send_or_fail(&self, cx: &mut Cx, kind: &str, value: Value) -> JsResult<()> {
        let result = self.send(cx, kind, value);
        if let Err(Error::Exception(reason)) = result {
            // Of a reason that cannot be copied it hears nothing.
            _ = self.send(cx, "error", reason);
        }
        result
    }

    fn close(&self, cx: &Cx) {
        drop(self.port.take(&cx.world));
    }

    /// The last thing to say.
    fn end(&self, cx: &mut Cx, kind: &str, value: Value) -> JsResult {
        let result = self.send_or_fail(cx, kind, value);
        self.close(cx);
        result.map(|()| Value::Undefined)
    }

    fn fail(&self, cx: &mut Cx, reason: Value) {
        let stream = self.stream.get();
        if readable::is_readable(cx, stream) {
            readable::fail(cx, stream, reason);
        } else {
            writable::error_stream(cx, stream, reason);
            self.is_wanted(cx);
        }
    }

    fn is_wanted(&self, cx: &mut Cx) {
        let wanted = self.wanted.take();
        resolve(cx, wanted, Value::Undefined);
    }
}

/// A message came, unless it could not be read.
pub fn receive(cx: &mut Cx, crossing: Value, message: JsResult) {
    let state = hidden::<Crossing>(cx, crossing);
    let Ok(Value::Object(message)) = message else {
        let reason = cx.new_exception("DataCloneError", "What came through the stream cannot be read here");
        cx.hold(&[reason]);
        _ = state.send(cx, "error", reason);
        state.fail(cx, reason);
        return state.close(cx);
    };
    // Its properties are its own, so no script can get in between.
    cx.hold(&[message.into()]);
    let kind = cx.member_string(Some(message), "type").ok().flatten().unwrap_or_default();
    let value = cx.member(Some(message), "value").ok().flatten().unwrap_or_default();
    let stream = state.stream.get();
    match (kind.as_str(), cx.state_of::<Readable>(stream)) {
        ("chunk", Some(readable)) => _ = controller::enqueue(cx, readable.controller.get(), value),
        ("close", Some(readable)) => {
            controller::close(cx, readable.controller.get());
            state.close(cx);
        }
        ("error", readable) => {
            state.fail(cx, value);
            // The writable side may still have to say that it was aborted.
            if readable.is_some() {
                state.close(cx);
            }
        }
        ("pull", None) => state.is_wanted(cx),
        _ => {}
    }
}

// What the streams do.

pub fn pull(cx: &mut Cx, crossing: Value) -> Value {
    let sent = hidden::<Crossing>(cx, crossing).send(cx, "pull", Value::Undefined);
    super::promise_of(cx, sent.map(|()| Value::Undefined))
}

/// Both a reader that cancels and a writer that aborts give a reason.
pub fn give_up(cx: &mut Cx, crossing: Value, reason: Value) -> Value {
    let result = hidden::<Crossing>(cx, crossing).end(cx, "error", reason);
    super::promise_of(cx, result)
}

pub fn close(cx: &mut Cx, crossing: Value) -> Value {
    let result = hidden::<Crossing>(cx, crossing).end(cx, "close", Value::Undefined);
    super::promise_of(cx, result)
}

/// Sends a chunk once the other side wants one.
pub fn write(cx: &mut Cx, crossing: Value, chunk: Value) -> Value {
    let state = hidden::<Crossing>(cx, crossing);
    if state.wanted.get().is_undefined() {
        let now = resolved(cx, Value::Undefined);
        state.wanted.set(now);
    }
    react(cx, state.wanted.get(), &[crossing, chunk], |cx, values, _| {
        let state = hidden::<Crossing>(cx, values[0]);
        let wanted = new_promise(cx);
        state.wanted.set(wanted);
        let result = state.send_or_fail(cx, "chunk", values[1]);
        if result.is_err() {
            state.close(cx);
        }
        result.map(|()| Value::Undefined)
    })
}
