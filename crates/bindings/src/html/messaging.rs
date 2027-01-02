//! <https://html.spec.whatwg.org/multipage/web-messaging.html>

use super::canvas::{Backing, Bitmap, Holder, Offscreen, bitmap_object, open_canvas};
use super::structured_clone::{self, Stored};
use crate::dom::events;
use crate::post::{Commons, Post, lock};
use crate::streams::crossing;
use crate::webcodecs::Media;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Shape, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

/// A copied value, and what moves with it.
pub struct Message {
    stored: Stored,
    moved: Vec<Moved>,
}

impl Message {
    /// The value on this side, and the ports that came with it.
    fn open(self, cx: &mut Cx) -> (JsResult, Vec<Value>) {
        let (mut failed, mut moved) = (None, Vec::with_capacity(self.moved.len()));
        for part in self.moved {
            let part = part.open(cx).unwrap_or_else(|error| {
                failed.get_or_insert(error);
                Value::Null
            });
            cx.hold(&[part]);
            moved.push(part);
        }
        let data = match failed {
            Some(error) => Err(error),
            None => structured_clone::load_with(cx, &self.stored, &moved),
        };
        let ports = moved.into_iter().filter(|moved| cx.state_of::<Port>(*moved).is_some()).collect();
        (data, ports)
    }
}

/// <https://html.spec.whatwg.org/multipage/structured-data.html#transferable-objects>
pub enum Moved {
    Port(End),
    Bitmap(Bitmap),
    Canvas(Backing),
    Stream(crossing::Moved),
    /// With the agent cluster that may have it.
    Media(Media, String),
}

impl Moved {
    /// The object for it on this side.
    fn open(self, cx: &mut Cx) -> JsResult {
        match self {
            Self::Port(end) => open(cx, end),
            Self::Bitmap(bitmap) => bitmap_object(cx, bitmap),
            Self::Canvas(backing) => open_canvas(cx, backing),
            Self::Stream(stream) => stream.open(cx),
            Self::Media(media, home) => media.open(cx, &home),
        }
    }
}

/// An object that can move, and what of it does.
enum Movable {
    Port(Rc<Port>),
    Bitmap(Rc<Holder>),
    Canvas(Rc<Offscreen>),
    Stream(Value),
    Media(Value),
}

impl Movable {
    /// Whether objects of this kind can move, even if this one has already.
    fn can_be(cx: &Cx, value: Value) -> bool {
        cx.state_of::<Port>(value).is_some()
            || cx.state_of::<Holder>(value).is_some()
            || cx.state_of::<Offscreen>(value).is_some()
            || crossing::can_move(cx, value)
            || Media::can_move(cx, value)
    }

    fn of(cx: &Cx, value: Value) -> Option<Self> {
        if let Some(port) = cx.state_of::<Port>(value) {
            return port.end.borrow().is_some().then(|| Self::Port(port.clone()));
        }
        if let Some(bitmap) = cx.state_of::<Holder>(value) {
            return bitmap.get().filter(|bitmap| bitmap.is_clean).map(|_| Self::Bitmap(bitmap));
        }
        if crossing::can_move(cx, value) {
            return Some(Self::Stream(value));
        }
        if Media::can_move(cx, value) {
            return Media::is_open(cx, value).then_some(Self::Media(value));
        }
        let canvas = cx.state_of::<Offscreen>(value)?;
        canvas.backing().map(|_| Self::Canvas(canvas))
    }

    fn take(&self, cx: &mut Cx) -> JsResult<Option<Moved>> {
        Ok(match self {
            Self::Port(port) => port.take(&cx.world).map(Moved::Port),
            Self::Bitmap(bitmap) => bitmap.take().map(Moved::Bitmap),
            Self::Canvas(canvas) => canvas.take().map(Moved::Canvas),
            // Something that moved before can have locked it.
            Self::Stream(stream) => Some(Moved::Stream(crossing::take(cx, *stream)?)),
            Self::Media(media) => {
                Media::take(cx, *media).map(|media| Moved::Media(media, structured_clone::cluster(cx)))
            }
        })
    }
}

#[derive(Default)]
struct Side {
    waiting: VecDeque<Message>,
    /// Which thread it is on, and the number of the port there. Nothing while it
    /// moves.
    home: Option<(Arc<Post>, u64)>,
    is_closed: bool,
}

/// What connects two ports, which may be on different threads.
type Pipe = [Mutex<Side>; 2];

/// One end of a pipe. Without it the other one is of no use.
pub struct End {
    pipe: Arc<Pipe>,
    side: usize,
}

/// All pipes of a page, as messages in them can hold each other.
#[derive(Default)]
pub struct Pipes(Mutex<Vec<Weak<Pipe>>>);

impl Pipes {
    fn add(&self, pipe: &Arc<Pipe>) {
        let mut all = lock(&self.0);
        if all.len() == all.capacity() {
            all.retain(|pipe| pipe.strong_count() > 0);
        }
        all.push(Arc::downgrade(pipe));
    }

    /// Lets go of every message.
    pub fn clear(&self) {
        let all = std::mem::take(&mut *lock(&self.0));
        for pipe in all.iter().filter_map(Weak::upgrade) {
            pipe.iter().for_each(|side| drop_all(std::mem::take(&mut lock(side).waiting)));
        }
    }
}

/// Drops messages. Ports in them can have messages with ports in turn, so this
/// does not leave that to recursion.
fn drop_all(messages: impl IntoIterator<Item = Message>) {
    let mut work: Vec<Message> = messages.into_iter().collect();
    while let Some(message) = work.pop() {
        for moved in message.moved {
            if let Moved::Port(end) = moved {
                work.extend(std::mem::take(&mut end.own().waiting));
            }
        }
    }
}

pub fn pipe(commons: &Commons) -> [End; 2] {
    let pipe = Arc::new([Mutex::default(), Mutex::default()]);
    commons.pipes.add(&pipe);
    [0, 1].map(|side| End { pipe: pipe.clone(), side })
}

impl End {
    fn own(&self) -> MutexGuard<'_, Side> {
        lock(&self.pipe[self.side])
    }

    fn other(&self) -> MutexGuard<'_, Side> {
        lock(&self.pipe[1 - self.side])
    }

    /// Leaves a message at the other end.
    fn send(&self, world: &Rc<World>, message: Message) {
        let is_own = |moved: &Moved| matches!(moved, Moved::Port(end) if Arc::ptr_eq(&end.pipe, &self.pipe));
        let is_lost = message.moved.iter().any(is_own);
        let mut other = self.other();
        if is_lost || other.is_closed {
            drop(other);
            return drop_all([message]);
        }
        other.waiting.push_back(message);
        let home = other.home.clone();
        drop(other);
        let Some((post, id)) = home else { return };
        if Arc::ptr_eq(&post, &world.post) {
            world.message_came(id);
        } else {
            post.send(move |world, _| world.message_came(id));
        }
    }
}

impl Drop for End {
    fn drop(&mut self) {
        let messages = {
            let mut own = self.own();
            own.is_closed = true;
            own.home = None;
            std::mem::take(&mut own.waiting)
        };
        drop_all(messages);
        let home = self.other().home.clone();
        if let Some((post, id)) = home {
            post.send(move |world, _| world.port_ended(id));
        }
    }
}

/// What a `MessagePort` holds, or a worker or its global object, which are ports
/// of a kind.
#[derive(Default)]
pub struct Port {
    /// Nothing once it was closed or sent elsewhere.
    end: RefCell<Option<End>>,
    id: u64,
    started: Cell<bool>,
    /// The object at the other end, if that is on this thread.
    peer: Cell<Option<ObjectId>>,
}

impl State for Port {
    fn trace(&self, tracer: &mut Tracer) {
        self.peer.get().into_iter().for_each(|peer| tracer.object(peer));
    }
}

/// A port that is in use, and the object that gets its events.
#[derive(Clone)]
pub struct Known {
    port: Rc<Port>,
    object: ObjectId,
    pub realm: u32,
}

impl Known {
    pub fn trace(&self, world: &World, tracer: &mut Tracer) {
        let end = self.port.end.borrow();
        let Some(end) = end.as_ref().filter(|_| self.port.started.get()) else { return };
        let has_messages = !end.own().waiting.is_empty();
        let other = end.other();
        let is_elsewhere = other.home.as_ref().is_none_or(|(post, _)| !Arc::ptr_eq(post, &world.post));
        if has_messages || (is_elsewhere && !other.is_closed) {
            tracer.object(self.object);
        }
    }

    pub fn close(&self) {
        drop(self.port.end.take());
    }

    pub fn is_live(&self, is_live: &dyn Fn(ObjectId) -> bool) -> bool {
        is_live(self.object)
    }
}

impl World {
    fn message_came(&self, id: u64) {
        let known = self.ports.borrow().get(&id).cloned();
        if let Some(known) = known.filter(|known| known.port.started.get()) {
            self.take_message(known);
        }
    }

    /// Queues the event that brings the next message.
    fn take_message(&self, known: Known) {
        let window = self.window_of(known.realm);
        self.queue_for(Some(&window), vec![known.object.into()], move |cx, values| {
            let message = known.port.end.borrow().as_ref().and_then(|end| end.own().waiting.pop_front());
            let Some(message) = message else { return };
            if crossing::is_crossing(cx, values[0]) {
                let data = structured_clone::load_with(cx, &message.stored, &[]);
                crossing::receive(cx, values[0], data);
            } else {
                receive(cx, values[0], message, None, Value::Null);
            }
        });
    }

    /// The standard has an event for this, which no other browser has so far.
    fn port_ended(&self, id: u64) {
        let Some(known) = self.ports.borrow().get(&id).cloned() else { return };
        known.port.peer.set(None);
    }
}

impl Port {
    pub fn new(world: &World, end: End) -> Self {
        Self { end: RefCell::new(Some(end)), id: world.next_id(), ..Self::default() }
    }

    /// Lets messages come to an object of this thread.
    pub fn settle(self: &Rc<Self>, cx: &Cx, object: ObjectId) {
        if let Some(end) = &*self.end.borrow() {
            end.own().home = Some((cx.world.post.clone(), self.id));
            self.meet(&cx.world, end, Some(object));
        }
        let known = Known { port: self.clone(), object, realm: cx.vm.current_realm() };
        cx.world.ports.borrow_mut().insert(self.id, known);
    }

    /// Tells the port at the other end that this one came or went.
    fn meet(&self, world: &World, end: &End, object: Option<ObjectId>) {
        let home = end.other().home.clone();
        let Some((_, id)) = home.filter(|(post, _)| Arc::ptr_eq(post, &world.post)) else { return };
        if let Some(other) = world.ports.borrow().get(&id) {
            other.port.peer.set(object);
            self.peer.set(object.map(|_| other.object));
        }
    }

    /// Whether messages can still come and go.
    pub fn is_open(&self) -> bool {
        self.end.borrow().is_some()
    }

    pub fn start(&self, cx: &Cx) {
        if self.started.replace(true) {
            return;
        }
        let count = self.end.borrow().as_ref().map_or(0, |end| end.own().waiting.len());
        let known = cx.world.ports.borrow().get(&self.id).cloned();
        if let Some(known) = known {
            (0..count).for_each(|_| cx.world.take_message(known.clone()));
        }
    }

    /// Takes the end away, to close it or to send it elsewhere.
    pub fn take(&self, world: &World) -> Option<End> {
        let end = self.end.take()?;
        self.meet(world, &end, None);
        self.peer.set(None);
        end.own().home = None;
        world.ports.borrow_mut().remove(&self.id);
        Some(end)
    }

    /// `postMessage(message, transfer)`
    pub fn post(&self, cx: &mut Cx) -> JsResult {
        let moved = transfer_list(cx, 1)?;
        if moved.contains(&cx.this) {
            return cx.throw("DataCloneError", "A port cannot be sent through itself");
        }
        self.send_with(cx, cx.arg(0), &moved)?;
        Ok(Value::Undefined)
    }

    /// Sends a copy of a value to the other end.
    pub fn send(&self, cx: &mut Cx, value: Value) -> JsResult<()> {
        self.send_with(cx, value, &[])
    }

    fn send_with(&self, cx: &mut Cx, value: Value, moved: &[Value]) -> JsResult<()> {
        let message = pack(cx, value, moved)?;
        if let Some(end) = &*self.end.borrow() {
            end.send(&cx.world, message);
        }
        Ok(())
    }
}

struct Channel([Value; 2]);

impl State for Channel {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|v| tracer.value(*v));
    }
}

/// The object for a port that came from somewhere.
pub fn open(cx: &mut Cx, end: End) -> JsResult {
    let port = Port::new(&cx.world, end);
    let object = cx.create("MessagePort", port)?;
    if let (Some(port), Value::Object(object)) = (cx.state_of::<Port>(object), object) {
        port.settle(cx, object);
    }
    Ok(object)
}

pub const MESSAGE_CHANNEL: Interface = interface("MessageChannel")
    .everywhere()
    .constructor(0, |cx| {
        let [first, second] = pipe(&cx.world.commons);
        let ports = [open(cx, first)?, open(cx, second)?];
        cx.construct(Channel(ports))
    })
    .members(&[
        Get("port1", |cx| Ok(cx.state::<Channel>()?.0[0])),
        Get("port2", |cx| Ok(cx.state::<Channel>()?.0[1])),
    ]);

pub const MESSAGE_PORT: Interface = interface("MessagePort").everywhere().extends("EventTarget").members(&[
    Method("postMessage", 1, |cx| cx.state::<Port>()?.post(cx)),
    Method("start", 0, |cx| {
        cx.state::<Port>()?.start(cx);
        Ok(Value::Undefined)
    }),
    Method("close", 0, |cx| {
        let port = cx.state::<Port>()?;
        drop(port.take(&cx.world));
        Ok(Value::Undefined)
    }),
    // Setting it starts the port.
    crate::webidl::Member::Attr(
        "onmessage",
        |cx| super::handlers::get(cx, "message"),
        |cx| {
            super::handlers::set(cx, "message")?;
            cx.state::<Port>()?.start(cx);
            Ok(Value::Undefined)
        },
    ),
    Handler("onmessageerror"),
]);

/// Copies the first argument for `postMessage(message, transfer)`.
pub fn message(cx: &mut Cx) -> JsResult<Message> {
    let moved = transfer_list(cx, 1)?;
    pack(cx, cx.arg(0), &moved)
}

/// Reads a message, and lets `make` make the event for it from the name of the
/// event, the data and the ports.
pub fn open_message(
    cx: &mut Cx,
    message: Message,
    make: impl FnOnce(&mut Cx, &str, Value, Value) -> Value,
) -> Value {
    let (data, ports) = message.open(cx);
    let (kind, data) = data.map_or(("messageerror", Value::Null), |data| ("message", data));
    cx.hold(&[data]);
    let ports = cx.vm.new_array(ports);
    _ = cx.freeze(ports);
    make(cx, kind, data, ports.into())
}

pub fn receive(cx: &mut Cx, target: Value, message: Message, origin: Option<url::Origin>, source: Value) {
    let (data, ports) = message.open(cx);
    deliver(cx, target, data, ports, origin, source);
}

/// Fires the event for a message that was read, or could not be.
pub fn deliver(
    cx: &mut Cx,
    target: Value,
    data: JsResult,
    ports: Vec<Value>,
    sender: Option<url::Origin>,
    source: Value,
) {
    let (kind, data) = match data {
        Ok(data) => ("message", data),
        Err(_) => ("messageerror", Value::Null),
    };
    cx.hold(&[data]);
    let ports = cx.vm.new_array(ports);
    _ = cx.freeze(ports);
    let origin = sender.as_ref().map(url::Origin::ascii_serialization).unwrap_or_default();
    let origin = cx.vm.new_string(&origin);
    let fields = [("data", data), ("ports", ports.into()), ("origin", origin), ("source", source)];
    let event = events::create(cx, "MessageEvent", kind, [false; 3], &fields);
    if let Some(event) = cx.state_of::<events::Event>(event) {
        *event.sender.borrow_mut() = sender;
    }
    events::dispatch(cx, target, event);
}

/// The objects to move, from an array or an options object.
fn transfer_list(cx: &mut Cx, index: usize) -> JsResult<Vec<Value>> {
    let given = cx.arg(index);
    if given.is_object() && !cx.vm.iterator_method(given)?.is_nullish() {
        return objects_in(cx, given);
    }
    let options = cx.dict(index)?;
    match cx.member(options, "transfer")? {
        Some(list) => objects_in(cx, list),
        None => Ok(Vec::new()),
    }
}

fn objects_in(cx: &mut Cx, list: Value) -> JsResult<Vec<Value>> {
    if !list.is_object() {
        return cx.type_error("What moves is not in a list");
    }
    let list = cx.vm.values_of(list)?;
    if list.iter().any(|value| value.as_object().is_none()) {
        return cx.type_error("Only objects can be moved");
    }
    Ok(list)
}

/// Copies a message, and takes away what moves with it.
fn pack(cx: &mut Cx, value: Value, moved: &[Value]) -> JsResult<Message> {
    let mut objects = Vec::new();
    for (index, value) in moved.iter().enumerate() {
        let is_buffer = value.as_object().is_some_and(|o| matches!(cx.vm.shape(o), Shape::ArrayBuffer));
        let is_shared = value.as_object().is_some_and(|id| cx.vm.is_shared_buffer(id));
        if is_shared || !(is_buffer || Movable::can_be(cx, *value)) || moved[..index].contains(value) {
            return cx.throw("DataCloneError", "This object cannot be moved");
        }
        if matches!(Movable::of(cx, *value), Some(Movable::Canvas(canvas)) if canvas.has_context()) {
            return cx.throw("InvalidStateError", "The canvas has a context");
        }
        if !is_buffer {
            objects.push(*value);
        }
    }
    let stored = structured_clone::store(cx, value, &objects)?;
    // Getters of the message may have moved some of them just now.
    let parts: Option<Vec<Movable>> = objects.iter().map(|value| Movable::of(cx, *value)).collect();
    let Some(parts) = parts.filter(|_| !moved.iter().any(|value| cx.vm.is_detached(*value))) else {
        return cx.throw("DataCloneError", "This object has moved already");
    };
    for buffer in moved.iter().filter(|v| !objects.contains(v)).filter_map(|v| v.as_object()) {
        if !cx.vm.is_detachable_buffer(buffer) {
            return cx.type_error("The memory of this buffer cannot be moved");
        }
        cx.vm.detach_array_buffer(buffer);
    }
    let mut moved = Vec::new();
    for part in &parts {
        moved.extend(part.take(cx)?);
    }
    Ok(Message { stored, moved })
}

/// `window.postMessage(message, targetOrigin, transfer)`
pub fn post_to_window(cx: &mut Cx) -> JsResult {
    let (mut target, mut moved) = ("/".to_owned(), Vec::new());
    match cx.arg(1) {
        Value::Object(options) => {
            moved = transfer_list(cx, 1)?;
            target = cx.member_string(Some(options), "targetOrigin")?.unwrap_or(target);
        }
        Value::Undefined => {}
        other => {
            target = cx.text(other)?;
            // After an address there is only room for a list.
            if cx.has(2) {
                moved = objects_in(cx, cx.arg(2))?;
            }
        }
    }
    let source = cx.world.window_of(cx.vm.caller_realm());
    let navigable = super::cross_origin::navigable_of(cx, cx.this);
    if let Some(spot) = navigable.as_ref().and_then(|n| n.tab.clone()) {
        let origin = match target.as_str() {
            "*" => None,
            "/" => Some(source.origin.clone()),
            other => match url::Url::parse(other) {
                Ok(url) => Some(url.origin()),
                Err(_) => return cx.throw("SyntaxError", "The target origin is not an address"),
            },
        };
        let message = pack(cx, cx.arg(0), &moved)?;
        super::tabs::post(cx, &spot, &source, message, origin);
        return Ok(Value::Undefined);
    }
    let window = navigable.and_then(|n| n.window());
    let Some(window) = window else { return cx.type_error("Illegal invocation") };
    let fits = match target.as_str() {
        "*" => true,
        "/" => window.origin == source.origin,
        other => match url::Url::parse(other) {
            Ok(url) => url.origin() == window.origin,
            Err(_) => return cx.throw("SyntaxError", "The target origin is not an address"),
        },
    };
    let message = pack(cx, cx.arg(0), &moved)?;
    if fits {
        let origin = source.origin.clone();
        cx.world.queue_for(Some(&window.clone()), Vec::new(), move |cx, _| {
            let source = source.navigable.value(cx);
            receive(cx, window.this.into(), message, Some(origin), source);
        });
    }
    Ok(Value::Undefined)
}

/// `structuredClone(value, options)`
pub fn structured_clone(cx: &mut Cx) -> JsResult {
    let moved = transfer_list(cx, 1)?;
    let Message { stored, moved } = pack(cx, cx.arg(0), &moved)?;
    let load = |cx: &mut Cx| {
        let moved = moved.into_iter().map(|moved| moved.open(cx)).collect::<JsResult<Vec<_>>>()?;
        cx.hold(&moved);
        structured_clone::load_with(cx, &stored, &moved)
    };
    // The copy belongs to the window that this was called on.
    match cx.this.as_object().and_then(|this| cx.world.window_by(cx.vm, this)) {
        Some(window) => cx.in_realm(window.realm, load),
        None => load(cx),
    }
}
