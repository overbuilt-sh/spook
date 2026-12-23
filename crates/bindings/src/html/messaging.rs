//! <https://html.spec.whatwg.org/multipage/web-messaging.html>

use super::structured_clone::{self, Stored};
use crate::dom::events;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Shape, Tracer, Value};
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Port {
    other: Cell<Value>,
    /// Messages that came before the port was started, and the ports that came with them.
    waiting: RefCell<Vec<(Stored, Vec<Value>)>>,
    started: Cell<bool>,
    closed: Cell<bool>,
}

impl State for Port {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.other.get());
        self.waiting.borrow().iter().flat_map(|(_, ports)| ports).for_each(|v| tracer.value(*v));
    }
}

struct Channel([Value; 2]);

impl State for Channel {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|v| tracer.value(*v));
    }
}

pub const MESSAGE_CHANNEL: Interface = interface("MessageChannel")
    .constructor(0, |cx| {
        let ports = [cx.create("MessagePort", Port::default())?, cx.create("MessagePort", Port::default())?];
        for (port, other) in [(ports[0], ports[1]), (ports[1], ports[0])] {
            if let Some(port) = cx.state_of::<Port>(port) {
                port.other.set(other);
            }
        }
        cx.construct(Channel(ports))
    })
    .members(&[
        Get("port1", |cx| Ok(cx.state::<Channel>()?.0[0])),
        Get("port2", |cx| Ok(cx.state::<Channel>()?.0[1])),
    ]);

pub const MESSAGE_PORT: Interface = interface("MessagePort").extends("EventTarget").members(&[
    Method("postMessage", 1, |cx| {
        let port = cx.state::<Port>()?;
        let moved = transfer_list(cx, 1)?;
        if moved.contains(&cx.this) {
            return cx.throw("DataCloneError", "A port cannot be sent through itself");
        }
        let (stored, ports) = send(cx, cx.arg(0), &moved)?;
        let other = port.other.get();
        if let Some(target) = cx.state_of::<Port>(other).filter(|t| !t.closed.get() && !port.closed.get()) {
            if target.started.get() {
                deliver(cx, other, stored, ports);
            } else {
                target.waiting.borrow_mut().push((stored, ports));
            }
        }
        Ok(Value::Undefined)
    }),
    Method("start", 0, |cx| {
        start(cx, cx.this);
        Ok(Value::Undefined)
    }),
    Method("close", 0, |cx| {
        cx.state::<Port>()?.closed.set(true);
        Ok(Value::Undefined)
    }),
    // Setting it starts the port.
    crate::webidl::Member::Attr(
        "onmessage",
        |cx| super::handlers::get(cx, "message"),
        |cx| {
            super::handlers::set(cx, "message")?;
            start(cx, cx.this);
            Ok(Value::Undefined)
        },
    ),
    Handler("onmessageerror"),
    Handler("onclose"),
]);

fn start(cx: &mut Cx, port: Value) {
    let Some(state) = cx.state_of::<Port>(port) else { return };
    if !state.started.replace(true) {
        for (stored, ports) in state.waiting.take() {
            deliver(cx, port, stored, ports);
        }
    }
}

/// Queues the event that brings a message.
fn deliver(cx: &mut Cx, target: Value, stored: Stored, ports: Vec<Value>) {
    let mut values = vec![target];
    values.extend(ports);
    cx.queue(values, move |cx, values| {
        let is_closed = cx.state_of::<Port>(values[0]).is_some_and(|p| p.closed.get());
        if !is_closed {
            receive(cx, values[0], &stored, &values[1..], "", Value::Null);
        }
    });
}

fn receive(cx: &mut Cx, target: Value, stored: &Stored, ports: &[Value], origin: &str, source: Value) {
    let (kind, data) = match structured_clone::load_with(cx, stored, ports) {
        Ok(data) => ("message", data),
        Err(_) => ("messageerror", Value::Null),
    };
    let ports = cx.vm.new_array(ports.to_vec());
    let origin = cx.vm.new_string(origin);
    let fields = [("data", data), ("ports", ports.into()), ("origin", origin), ("source", source)];
    let event = events::create(cx, "MessageEvent", kind, [false; 3], &fields);
    events::dispatch(cx, target, event);
}

/// The objects to move, from an array or an options object.
fn transfer_list(cx: &mut Cx, index: usize) -> JsResult<Vec<Value>> {
    let Value::Object(object) = cx.arg(index) else { return Ok(Vec::new()) };
    let is_list = !cx.vm.iterator_method(object.into())?.is_nullish();
    let list = if is_list { Some(object.into()) } else { cx.member(Some(object), "transfer")? };
    list.map_or(Ok(Vec::new()), |list| cx.vm.values_of(list))
}

/// Copies a message, and takes away what moves with it.
fn send(cx: &mut Cx, value: Value, moved: &[Value]) -> JsResult<(Stored, Vec<Value>)> {
    let mut ports = Vec::new();
    for (index, value) in moved.iter().enumerate() {
        let is_buffer = value.as_object().is_some_and(|o| matches!(cx.vm.shape(o), Shape::ArrayBuffer));
        let is_port = cx.state_of::<Port>(*value).is_some_and(|p| !p.closed.get());
        if !(is_buffer || is_port) || moved[..index].contains(value) {
            return cx.throw("DataCloneError", "This object cannot be moved");
        }
        if is_port {
            ports.push(*value);
        }
    }
    let stored = structured_clone::store(cx, value, &ports)?;
    for buffer in moved.iter().filter(|v| !ports.contains(v)).filter_map(|v| v.as_object()) {
        cx.vm.detach_array_buffer(buffer);
    }
    Ok((stored, ports))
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
            moved = transfer_list(cx, 2)?;
        }
    }
    let source = cx.world.window_of(cx.vm.caller_realm());
    let window = super::cross_origin::navigable_of(cx, cx.this).and_then(|n| n.window());
    let Some(window) = window else { return cx.type_error("Illegal invocation") };
    let fits = match target.as_str() {
        "*" => true,
        "/" => window.origin == source.origin,
        other => match url::Url::parse(other) {
            Ok(url) => url.origin() == window.origin,
            Err(_) => return cx.throw("SyntaxError", "The target origin is not an address"),
        },
    };
    let (stored, ports) = send(cx, cx.arg(0), &moved)?;
    if fits {
        let origin = source.origin.ascii_serialization();
        cx.world.queue_for(Some(&window.clone()), ports, move |cx, ports| {
            let source = source.navigable.value(cx);
            receive(cx, window.this.into(), &stored, ports, &origin, source);
        });
    }
    Ok(Value::Undefined)
}

/// `structuredClone(value, options)`
pub fn structured_clone(cx: &mut Cx) -> JsResult {
    let moved = transfer_list(cx, 1)?;
    let (stored, ports) = send(cx, cx.arg(0), &moved)?;
    structured_clone::load_with(cx, &stored, &ports)
}
