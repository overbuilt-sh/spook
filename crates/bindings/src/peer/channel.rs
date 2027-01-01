//! <https://w3c.github.io/webrtc-pc/#rtcdatachannel>

use super::connection::Peer;
use super::error::{self, CallProblem};
use super::line::Order;
use super::small;
use crate::dom::events;
use crate::fetch::blob::Blob;
use crate::html::messaging::deliver;
use crate::html::websocket::send_bytes;
use crate::jobs;
use crate::webidl::Member::{self, Attr, Get, Handler, Method};
use crate::webidl::{Cx, Field, Interface, State, interface};
use spook_calls::link::ChannelKind;
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

/// How many a connection may have.
pub const MAX_CHANNELS: usize = 1024;
/// How much may wait to be sent in one.
const MAX_WAITING: u64 = 1 << 24;
/// The highest number of a stream. The one above has another meaning.
const MAX_STREAM: u16 = 65534;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ready {
    Connecting,
    Open,
    Closing,
    Closed,
}

enum Next {
    Send {
        is_binary: bool,
        bytes: Vec<u8>,
    },
    /// A message that is still being read from the disk, by a number of its own.
    Read(u64),
    Close,
}

pub struct Channel {
    pub number: u64,
    peer: Rc<Peer>,
    /// The object of the connection, which stays as long as this.
    owner: Value,
    pub kind: ChannelKind,
    pub stream: Cell<Option<u16>>,
    pub ready: Cell<Ready>,
    /// How many bytes were ever sent, and how many of them arrived.
    pub sent: Cell<u64>,
    arrived: Cell<u64>,
    /// How many messages were sent, and came with how many bytes.
    pub said: Cell<u64>,
    pub heard: Cell<[u64; 2]>,
    low: Cell<u32>,
    makes_blobs: Cell<bool>,
    /// What waits for a file to be read, which comes first.
    next: RefCell<VecDeque<Next>>,
}

impl State for Channel {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.owner);
    }
}

impl Ready {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Open => "open",
            Self::Closing => "closing",
            Self::Closed => "closed",
        }
    }
}

impl Channel {
    fn waiting(&self) -> u64 {
        self.sent.get().saturating_sub(self.arrived.get())
    }

    fn pass(&self, last: Next) {
        let mut next = self.next.borrow_mut();
        next.push_back(last);
        while next.front().is_some_and(|first| !matches!(first, Next::Read(_))) {
            let order = match next.pop_front() {
                Some(Next::Send { is_binary, bytes }) => {
                    Order::Send { channel: self.number, is_binary, bytes }
                }
                Some(Next::Close) => Order::Close { channel: self.number },
                _ => return,
            };
            self.peer.follow(order);
        }
    }
}

/// Makes the object for a channel, and lets the connection know it.
pub fn make(
    cx: &mut Cx,
    peer: &Rc<Peer>,
    owner: Value,
    number: u64,
    kind: ChannelKind,
) -> JsResult<(Value, Rc<Channel>)> {
    let channel = Channel {
        number,
        peer: peer.clone(),
        owner,
        stream: Cell::new(kind.agreed),
        kind,
        ready: Cell::new(Ready::Connecting),
        sent: Cell::new(0),
        arrived: Cell::new(0),
        said: Cell::new(0),
        heard: Cell::default(),
        low: Cell::new(0),
        makes_blobs: Cell::new(false),
        next: RefCell::default(),
    };
    let object = cx.create("RTCDataChannel", channel)?;
    cx.hold(&[object]);
    peer.add_channel(cx, number, object);
    match cx.state_of::<Channel>(object) {
        Some(channel) => Ok((object, channel)),
        None => cx.type_error("There is no channel"),
    }
}

/// `createDataChannel()`
pub fn create(cx: &mut Cx) -> JsResult {
    let label = cx.string(0)?;
    let options = cx.dict(1)?;
    let agreed = small(cx, options, "id", u16::MAX)?;
    let lifetime = small(cx, options, "maxPacketLifeTime", u16::MAX)?;
    let repeats = small(cx, options, "maxRetransmits", u16::MAX)?;
    let negotiated = cx.member_bool(options, "negotiated")?;
    let is_unordered = match cx.member(options, "ordered")? {
        Some(value) => !cx.vm.to_boolean(value),
        None => false,
    };
    let protocol = cx.member_string(options, "protocol")?.unwrap_or_default();
    let peer = cx.state::<Peer>()?;
    if peer.is_closed() {
        return cx.throw("InvalidStateError", "The connection is closed");
    }
    if label.len() > usize::from(u16::MAX) || protocol.len() > usize::from(u16::MAX) {
        return cx.type_error("The names of the channel are too long");
    }
    if negotiated && agreed.is_none() {
        return cx.type_error("A channel that is negotiated needs an id");
    }
    let agreed = agreed.filter(|_| negotiated);
    if lifetime.is_some() && repeats.is_some() {
        return cx.type_error("Only one of maxPacketLifeTime and maxRetransmits can be set");
    }
    if agreed.is_some_and(|stream| stream > MAX_STREAM) {
        return cx.type_error("The id is too large");
    }
    let known = peer.all_channels(cx);
    if known.len() >= MAX_CHANNELS
        || agreed.is_some() && known.iter().any(|(_, known)| known.stream.get() == agreed)
    {
        return cx.throw("OperationError", "There is no room for this channel");
    }
    let kind = ChannelKind { label, protocol, is_unordered, lifetime, repeats, agreed };
    let (owner, number) = (cx.this, cx.world.next_id());
    let (object, _) = make(cx, &peer, owner, number, kind.clone())?;
    peer.follow(Order::Open { channel: number, kind });
    peer.session.borrow_mut().want_data();
    peer.number_channels(cx);
    if !peer.had_channel.replace(true) {
        peer.check_negotiation(cx, owner);
    }
    Ok(object)
}

pub fn opened(cx: &mut Cx, object: Value, channel: &Channel) {
    if channel.ready.get() == Ready::Connecting {
        channel.ready.set(Ready::Open);
        channel.peer.count_channel(true);
        events::fire(cx, object, "open", false, false);
    }
}

/// The other side made a channel.
pub fn appeared(cx: &mut Cx, owner: Value, object: Value, channel: &Channel) {
    channel.ready.set(Ready::Open);
    channel.peer.count_channel(true);
    let event = events::create(cx, "RTCDataChannelEvent", "datachannel", [false; 3], &[("channel", object)]);
    events::dispatch(cx, owner, event);
    if channel.ready.get() == Ready::Open {
        events::fire(cx, object, "open", false, false);
    }
}

pub fn heard(cx: &mut Cx, object: Value, channel: &Channel, is_binary: bool, bytes: Vec<u8>) {
    if channel.ready.get() != Ready::Open {
        return;
    }
    let [count, size] = channel.heard.get();
    channel.heard.set([count + 1, size + bytes.len() as u64]);
    let data = if !is_binary {
        Ok(cx.vm.new_string(&String::from_utf8_lossy(&bytes)))
    } else if channel.makes_blobs.get() {
        cx.create("Blob", Blob { bytes: bytes.into(), kind: String::new(), name: None, modified: 0.0 })
    } else {
        Ok(cx.vm.new_array_buffer(bytes).into())
    };
    deliver(cx, object, data, Vec::new(), None, Value::Null);
}

pub fn arrived(cx: &mut Cx, object: Value, channel: &Channel, bytes: u64) {
    let (before, low) = (channel.waiting(), u64::from(channel.low.get()));
    channel.arrived.set(bytes);
    if before > low && channel.waiting() <= low {
        events::fire(cx, object, "bufferedamountlow", false, false);
    }
}

/// A channel ended, by itself or with the connection.
pub fn ended(cx: &mut Cx, object: Value, channel: &Channel, problem: Option<(CallProblem, &str)>) {
    let before = channel.ready.get();
    if before == Ready::Closed {
        return;
    }
    if before < Ready::Closing && problem.is_none() {
        channel.ready.set(Ready::Closing);
        events::fire(cx, object, "closing", false, false);
    }
    channel.ready.set(Ready::Closed);
    if channel.stream.get().is_some() {
        channel.peer.count_channel(false);
    }
    if let Some((problem, message)) = problem {
        error::fire(cx, object, problem, message);
    }
    events::fire(cx, object, "close", false, false);
}

fn send(cx: &mut Cx) -> JsResult {
    let data = cx.arg(0);
    let blob = cx.state_of::<Blob>(data);
    let file = blob.as_ref().filter(|blob| blob.bytes.memory().is_none());
    let (is_binary, bytes) = if let Some(blob) = &blob {
        (true, blob.bytes.memory().map_or_else(Vec::new, |bytes| bytes.to_vec()))
    } else if let Some(bytes) = send_bytes(cx, data)? {
        (true, bytes)
    } else {
        (false, cx.string(0)?.into_bytes())
    };
    let channel = cx.state::<Channel>()?;
    if channel.ready.get() != Ready::Open {
        return cx.throw("InvalidStateError", "The channel is not open");
    }
    let size = file.map_or(bytes.len(), |file| file.bytes.len());
    if size > channel.peer.max_sent.get() {
        return cx.type_error("The message is longer than the other side takes");
    }
    if channel.waiting() + size as u64 > MAX_WAITING {
        return cx.throw("OperationError", "Too much waits to be sent already");
    }
    channel.sent.set(channel.sent.get() + size as u64);
    channel.said.set(channel.said.get() + 1);
    let Some(file) = file else {
        channel.pass(Next::Send { is_binary, bytes });
        return Ok(Value::Undefined);
    };
    // What comes later waits until another thread has read this.
    let number = cx.world.next_id();
    channel.next.borrow_mut().push_back(Next::Read(number));
    let (contents, own) = (file.bytes.clone(), channel.clone());
    jobs::start(
        cx,
        vec![cx.this],
        move || contents.read().ok(),
        move |_, _, bytes| {
            let mut next = own.next.borrow_mut();
            let Some(at) = next.iter().position(|it| matches!(it, Next::Read(other) if *other == number))
            else {
                return;
            };
            // The other side must not take what follows for all there was.
            next[at] = match bytes.flatten() {
                Some(bytes) => Next::Send { is_binary: true, bytes },
                None => Next::Close,
            };
            let last = next.pop_back();
            drop(next);
            last.into_iter().for_each(|last| own.pass(last));
        },
    );
    Ok(Value::Undefined)
}

fn close(cx: &mut Cx) -> JsResult {
    let channel = cx.state::<Channel>()?;
    if channel.ready.get() >= Ready::Closing {
        return Ok(Value::Undefined);
    }
    channel.ready.set(Ready::Closing);
    if channel.peer.forget_early(channel.number) {
        // Nobody knows of it yet.
        let (window, own) = (cx.window(), channel);
        cx.world.clone().queue_for(Some(&window), vec![cx.this], move |cx, values| {
            own.peer.drop_channel(own.number);
            ended(cx, values[0], &own, None);
        });
    } else {
        channel.pass(Next::Close);
    }
    Ok(Value::Undefined)
}

fn short(value: Option<u16>) -> Value {
    value.map_or(Value::Null, |value| u32::from(value).into())
}

pub const DATA_CHANNEL: Interface = interface("RTCDataChannel").extends("EventTarget").members(&[
    Get("label", |cx| {
        let channel = cx.state::<Channel>()?;
        cx.new_string(&channel.kind.label)
    }),
    Get("ordered", |cx| Ok((!cx.state::<Channel>()?.kind.is_unordered).into())),
    Get("maxPacketLifeTime", |cx| Ok(short(cx.state::<Channel>()?.kind.lifetime))),
    Get("maxRetransmits", |cx| Ok(short(cx.state::<Channel>()?.kind.repeats))),
    Get("protocol", |cx| {
        let channel = cx.state::<Channel>()?;
        cx.new_string(&channel.kind.protocol)
    }),
    Get("negotiated", |cx| Ok(cx.state::<Channel>()?.kind.agreed.is_some().into())),
    Get("id", |cx| Ok(short(cx.state::<Channel>()?.stream.get()))),
    Get("readyState", |cx| {
        let ready = cx.state::<Channel>()?.ready.get();
        cx.new_string(match ready {
            Ready::Connecting => "connecting",
            Ready::Open => "open",
            Ready::Closing => "closing",
            Ready::Closed => "closed",
        })
    }),
    Get("bufferedAmount", |cx| Ok((cx.state::<Channel>()?.waiting() as f64).into())),
    Attr(
        "bufferedAmountLowThreshold",
        |cx| Ok(cx.state::<Channel>()?.low.get().into()),
        |cx| {
            let Ok(low) = u32::try_from(cx.whole(cx.arg(0))?) else {
                return cx.type_error("The number is out of range");
            };
            cx.state::<Channel>()?.low.set(low);
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "binaryType",
        |cx| {
            let makes_blobs = cx.state::<Channel>()?.makes_blobs.get();
            cx.new_string(if makes_blobs { "blob" } else { "arraybuffer" })
        },
        |cx| {
            let (kind, channel) = (cx.string(0)?, cx.state::<Channel>()?);
            // Other words change nothing.
            match kind.as_str() {
                "blob" => channel.makes_blobs.set(true),
                "arraybuffer" => channel.makes_blobs.set(false),
                _ => {}
            }
            Ok(Value::Undefined)
        },
    ),
    Method("send", 1, send),
    Method("close", 0, close),
    Handler("onopen"),
    Handler("onbufferedamountlow"),
    Handler("onerror"),
    Handler("onclosing"),
    Handler("onclose"),
    Handler("onmessage"),
]);

pub const DATA_CHANNEL_EVENT: Interface =
    events::event("RTCDataChannelEvent", &[Member::Field("channel", Field::RequiredOf("RTCDataChannel"))]);
