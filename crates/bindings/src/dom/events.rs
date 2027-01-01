//! <https://dom.spec.whatwg.org/#events>

use crate::svg::smil;
use crate::webidl::Member::{self, Attr, Const, Get, Method};
use crate::webidl::{Constructor, Current, Cx, Field, Interface, Listener, State, interface};
use spook_dom::{NodeData, NodeId};
use spook_js::{Flags, JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub const EVENT: Interface = interface("Event").everywhere().constructor(1, construct).members(&[
    Const("NONE", 0.0),
    Const("CAPTURING_PHASE", 1.0),
    Const("AT_TARGET", 2.0),
    Const("BUBBLING_PHASE", 3.0),
    Get("type", |cx| {
        let event = cx.state::<Event>()?;
        let kind = event.kind.borrow().clone();
        cx.new_string(&kind)
    }),
    Get("target", |cx| Ok(cx.state::<Event>()?.target.get())),
    Get("srcElement", |cx| Ok(cx.state::<Event>()?.target.get())),
    Get("currentTarget", |cx| Ok(cx.state::<Event>()?.current_target.get())),
    Method("composedPath", 0, composed_path),
    Get("eventPhase", |cx| Ok(f64::from(cx.state::<Event>()?.phase.get()).into())),
    Method("stopPropagation", 0, |cx| {
        cx.state::<Event>()?.stopped.set(true);
        Ok(Value::Undefined)
    }),
    Attr(
        "cancelBubble",
        |cx| Ok(cx.state::<Event>()?.stopped.get().into()),
        |cx| {
            if cx.bool(0) {
                cx.state::<Event>()?.stopped.set(true);
            }
            Ok(Value::Undefined)
        },
    ),
    Method("stopImmediatePropagation", 0, |cx| {
        let event = cx.state::<Event>()?;
        event.stopped.set(true);
        event.stopped_now.set(true);
        Ok(Value::Undefined)
    }),
    Get("bubbles", |cx| Ok(cx.state::<Event>()?.bubbles.get().into())),
    Get("cancelable", |cx| Ok(cx.state::<Event>()?.cancelable.get().into())),
    Attr(
        "returnValue",
        |cx| Ok((!cx.state::<Event>()?.canceled.get()).into()),
        |cx| {
            if !cx.bool(0) {
                cx.state::<Event>()?.cancel();
            }
            Ok(Value::Undefined)
        },
    ),
    Method("preventDefault", 0, |cx| {
        cx.state::<Event>()?.cancel();
        Ok(Value::Undefined)
    }),
    Get("defaultPrevented", |cx| Ok(cx.state::<Event>()?.canceled.get().into())),
    Get("composed", |cx| Ok(cx.state::<Event>()?.composed.get().into())),
    Get("timeStamp", |cx| Ok(cx.state::<Event>()?.time.into())),
    Method("initEvent", 1, |cx| {
        let event = cx.state::<Event>()?;
        let (kind, bubbles, cancelable) = (cx.string(0)?, cx.bool(1), cx.bool(2));
        if !event.dispatching.get() {
            event.initialize(&kind, bubbles, cancelable);
        }
        Ok(Value::Undefined)
    }),
]);

pub const EVENT_TARGET: Interface =
    interface("EventTarget").everywhere().constructor(0, |cx| cx.construct(())).members(&[
        Method("addEventListener", 2, add_event_listener),
        Method("removeEventListener", 2, remove_event_listener),
        Method("when", 1, super::observable::when),
        Method("dispatchEvent", 1, |cx| {
            let object = cx.arg(0);
            let Some(event) = cx.state_of::<Event>(object) else {
                return cx.type_error("The argument is not an Event");
            };
            if event.dispatching.get() || !event.initialized.get() {
                return cx.throw("InvalidStateError", "The event is already being dispatched");
            }
            event.trusted.set(false);
            Ok(dispatch(cx, cx.this, object).into())
        }),
    ]);

/// Any event. What its interface adds is in `fields`.
pub struct Event {
    pub kind: RefCell<String>,
    pub target: Cell<Value>,
    pub current_target: Cell<Value>,
    pub phase: Cell<u8>,
    pub bubbles: Cell<bool>,
    pub cancelable: Cell<bool>,
    pub composed: Cell<bool>,
    pub canceled: Cell<bool>,
    stopped: Cell<bool>,
    stopped_now: Cell<bool>,
    in_passive: Cell<bool>,
    pub dispatching: Cell<bool>,
    /// Unlike target, this stays set after dispatch from a shadow tree.
    pub was_dispatched: Cell<bool>,
    initialized: Cell<bool>,
    /// Whether a listener threw an exception.
    pub has_thrown: Cell<bool>,
    pub trusted: Cell<bool>,
    /// Only the original assistive label click carries this flag. Nested
    /// script clicks must retain their ordinary activation behavior.
    pub assistive_label: Cell<bool>,
    path: RefCell<Vec<Step>>,
    pub time: f64,
    pub fields: RefCell<Vec<(&'static str, Value)>>,
    /// Where a message really came from. Those that scripts make have none.
    pub sender: RefCell<Option<url::Origin>>,
}

impl State for Event {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.target.get());
        tracer.value(self.current_target.get());
        self.fields.borrow().iter().for_each(|(_, v)| tracer.value(*v));
        for step in self.path.borrow().iter() {
            tracer.value(step.object);
            // Other steps inherit a target already traced.
            if step.at_target {
                tracer.value(step.target);
            }
            tracer.value(step.related);
        }
    }
}

impl Event {
    fn new(kind: String, time: f64) -> Self {
        Self {
            kind: RefCell::new(kind),
            target: Cell::new(Value::Null),
            current_target: Cell::new(Value::Null),
            phase: Cell::new(0),
            bubbles: Cell::new(false),
            cancelable: Cell::new(false),
            composed: Cell::new(false),
            canceled: Cell::new(false),
            stopped: Cell::new(false),
            stopped_now: Cell::new(false),
            in_passive: Cell::new(false),
            dispatching: Cell::new(false),
            was_dispatched: Cell::new(false),
            initialized: Cell::new(true),
            has_thrown: Cell::new(false),
            trusted: Cell::new(false),
            assistive_label: Cell::new(false),
            path: RefCell::default(),
            time,
            fields: RefCell::default(),
            sender: RefCell::default(),
        }
    }

    pub fn initialize(&self, kind: &str, bubbles: bool, cancelable: bool) {
        self.initialized.set(true);
        self.stopped.set(false);
        self.stopped_now.set(false);
        self.canceled.set(false);
        self.trusted.set(false);
        self.target.set(Value::Null);
        kind.clone_into(&mut self.kind.borrow_mut());
        self.bubbles.set(bubbles);
        self.cancelable.set(cancelable);
    }

    pub fn cancel(&self) {
        if self.cancelable.get() && !self.in_passive.get() {
            self.canceled.set(true);
        }
    }

    /// No other listener hears of it any more.
    pub fn stop(&self) {
        self.stopped.set(true);
        self.stopped_now.set(true);
    }

    pub fn field(&self, name: &str) -> Value {
        self.fields.borrow().iter().find(|(known, _)| *known == name).map_or(Value::Null, |(_, v)| *v)
    }

    pub fn set_field(&self, name: &'static str, value: Value) {
        let mut fields = self.fields.borrow_mut();
        fields.retain(|(known, _)| *known != name);
        fields.push((name, value));
    }
}

/// The value of a field of this event.
pub fn field(cx: &mut Cx, name: &'static str) -> JsResult {
    let Some(event) = cx.state_of::<Event>(cx.this) else { return Ok(Value::Undefined) };
    let value = event.field(name);
    match cx.node_of(value).filter(|_| name == "source") {
        Some(node) => {
            // Listeners outside of a shadow tree see its host instead.
            let seen_from = cx.node_of(event.current_target.get());
            let node = retarget(cx, node, seen_from);
            cx.wrap(node)
        }
        None => Ok(value),
    }
}

/// The events that a pointer event stands for, and those that may come next, are
/// kept with its fields, each with one of these names.
pub const COALESCED: &str = "coalescedEvent";
pub const PREDICTED: &str = "predictedEvent";

pub type Fields = Rc<[(&'static str, Field)]>;

/// The fields of an interface and those it inherits, the oldest first.
fn fields_of(cx: &Cx, interface: u16) -> Fields {
    if let Some(known) = cx.world.event_fields.borrow().get(&interface) {
        return known.clone();
    }
    let fields: Fields = find_fields(cx, interface).into();
    cx.world.event_fields.borrow_mut().insert(interface, fields.clone());
    fields
}

fn find_fields(cx: &Cx, interface: u16) -> Vec<(&'static str, Field)> {
    let mut chain = Vec::new();
    let mut next = Some(cx.world.interface(interface));
    while let Some(interface) = next {
        chain.push(interface);
        next = interface.parent.map(|p| cx.world.interface(cx.world.interface_id(p)));
    }
    let mut fields = Vec::new();
    for interface in chain.into_iter().rev() {
        let mut own: Vec<(&'static str, Field)> = Vec::new();
        for member in interface.members {
            if let Member::Field(name, field) = member {
                own.push((name, *field));
            }
        }
        own.sort_by_key(|(name, _)| *name);
        fields.retain(|(name, _)| own.iter().all(|(other, _)| other != name));
        fields.extend(own);
    }
    fields
}

fn default_field(cx: &mut Cx, field: Field) -> Value {
    match field {
        Field::Bool => Value::FALSE,
        Field::Long(n) => f64::from(n).into(),
        Field::Double(n) => n.into(),
        Field::Str(text) => cx.vm.new_string(text),
        Field::OneOf(words) | Field::RequiredOneOf(words) => cx.vm.new_string(words[0]),
        Field::Undefined => Value::Undefined,
        Field::Time | Field::Any | Field::Promise => Value::Null,
        Field::Object | Field::Of(_) | Field::Required | Field::RequiredOf(_) => Value::Null,
    }
}

/// Creates an event as the browser does, with values for some of its fields.
pub fn create(
    cx: &mut Cx,
    interface: &str,
    kind: &str,
    [bubbles, cancelable, composed]: [bool; 3],
    values: &[(&'static str, Value)],
) -> Value {
    let mut event = Event::new(kind.to_owned(), cx.window().now());
    event.bubbles.set(bubbles);
    event.cancelable.set(cancelable);
    event.composed.set(composed);
    event.trusted.set(true);
    let id = cx.world.interface_id(interface);
    let fields = fields_of(cx, id);
    let value = |(name, field): &(&'static str, Field)| {
        let given = values.iter().find(|(known, _)| known == name).map(|(_, v)| *v);
        (*name, given.unwrap_or_else(|| default_field(cx, *field)))
    };
    event.fields = RefCell::new(fields.iter().map(value).collect());
    let object = cx.world.clone().create(cx.vm, id, None, Rc::new(event), None).into();
    add_is_trusted(cx, object);
    object
}

/// A pointer event for one of the moves that another one stands for.
pub fn coalesced(cx: &mut Cx, event: &Event) -> Value {
    let mut part = Event::new(event.kind.borrow().clone(), event.time);
    part.trusted.set(true);
    part.fields = RefCell::new(event.fields.borrow().clone());
    let id = cx.world.interface_id("PointerEvent");
    let object = cx.world.clone().create(cx.vm, id, None, Rc::new(part), None).into();
    add_is_trusted(cx, object);
    object
}

/// `isTrusted` is an accessor of each event itself, which scripts cannot replace.
fn add_is_trusted(cx: &mut Cx, object: Value) {
    let Value::Object(object) = object else { return };
    let window = cx.window();
    let known = window.iterators.borrow().get(&u16::MAX).copied();
    let getter = match known {
        Some(getter) => getter,
        None => {
            let getter = cx.vm.new_function_from("get isTrusted", 0, |vm, call| {
                let Some(world) = crate::webidl::world_of(vm) else { return Ok(false.into()) };
                let mut cx = Cx::new(vm, &world);
                match cx.state_of::<Event>(call.this()) {
                    Some(event) => Ok(event.trusted.get().into()),
                    None => cx.type_error("This is no event"),
                }
            });
            window.iterators.borrow_mut().insert(u16::MAX, getter);
            getter
        }
    };
    let key = cx.vm.key("isTrusted");
    cx.vm.define_accessor(object, key, getter.into(), Value::Undefined, Flags::ENUMERABLE);
}

/// `new Event(type, options)`, for every event interface.
pub fn construct(cx: &mut Cx) -> JsResult {
    let kind = cx.string(0)?;
    let options = cx.dict(1)?;
    let mut event = Event::new(kind, cx.window().now());
    event.bubbles.set(cx.member_bool(options, "bubbles")?);
    event.cancelable.set(cx.member_bool(options, "cancelable")?);
    event.composed.set(cx.member_bool(options, "composed")?);
    let fields = fields_of(cx, cx.constructed_interface());
    let mut values = Vec::with_capacity(fields.len());
    let (mut has_tilt, mut has_angles) = (false, false);
    for (name, field) in fields.iter().copied() {
        let given = cx.member(options, name)?;
        match name {
            "tiltX" | "tiltY" => has_tilt |= given.is_some(),
            "altitudeAngle" | "azimuthAngle" => has_angles |= given.is_some(),
            _ => {}
        }
        let value = match (given, field) {
            (None, Field::Required | Field::RequiredOf(_) | Field::RequiredOneOf(_)) => {
                return cx.type_error(&format!("The option {name} is missing"));
            }
            (None, field) => default_field(cx, field),
            (Some(value), Field::Bool) => cx.vm.to_boolean(value).into(),
            (Some(value), Field::Long(_)) => f64::from(cx.vm.to_int32(value)?).into(),
            (Some(value), Field::Double(_)) => cx.finite(value)?.into(),
            (Some(value), Field::Str(_)) => {
                let text = cx.vm.to_js_string(value)?;
                cx.vm.new_js_string(text)
            }
            (Some(value), Field::OneOf(words) | Field::RequiredOneOf(words)) => {
                let word = cx.text(value)?;
                if !words.contains(&word.as_str()) {
                    return cx.type_error(&format!("There is no such {name}"));
                }
                cx.vm.new_string(&word)
            }
            (Some(value), Field::Any | Field::Undefined | Field::Promise) => value,
            (Some(value), Field::Time) if value.is_nullish() => Value::Null,
            (Some(value), Field::Time) if crate::cssom::typed::numeric_of(cx, value).is_some() => value,
            (Some(value), Field::Time) => cx.finite(value)?.into(),
            (Some(Value::Null), Field::Of(_)) => Value::Null,
            (Some(value), Field::Of(interface) | Field::RequiredOf(interface)) => {
                if !cx.is(value, interface) {
                    return cx.type_error(&format!("The option {name} is not a {interface}"));
                }
                value
            }
            (Some(value), Field::Object)
                if matches!(name, "snapTargetBlock" | "snapTargetInline")
                    && value != Value::Null
                    && cx.node_of(value).is_none() =>
            {
                return cx.type_error("Expected a snap target node");
            }
            (Some(value), Field::Object | Field::Required) => match value {
                Value::Object(_) | Value::Null => value,
                _ => return cx.type_error(&format!("The option {name} is not an object")),
            },
        };
        values.push((name, value));
    }
    if cx.constructed_interface() == cx.world.interface_id("InputEvent")
        && let Some(sequence) = cx.member(options, "targetRanges")?
    {
        if !sequence.is_object() {
            return cx.type_error("Expected a sequence of StaticRange objects");
        }
        // Retain the actual StaticRanges in traced event storage. Script
        // ranges do not track subsequent edits to the document.
        let world = cx.world.clone();
        let interface = world.interface_id("StaticRange");
        values.extend(cx.vm.convert_sequence(sequence, |vm, range| {
            if !world.is_a(vm, range, interface) {
                return vm.throw_type("Expected a StaticRange");
            }
            Ok(("scriptTargetRange", range))
        })?);
    }
    if cx.constructed_interface() == cx.world.interface_id("PointerEvent") {
        if has_tilt != has_angles {
            super::ui_events::complete_angles(&mut values, has_tilt);
        }
        for (list, name) in [("coalescedEvents", COALESCED), ("predictedEvents", PREDICTED)] {
            let Some(sequence) = cx.member(options, list)? else { continue };
            if !sequence.is_object() {
                return cx.type_error("Expected a sequence of PointerEvent objects");
            }
            let world = cx.world.clone();
            let interface = world.interface_id("PointerEvent");
            values.extend(cx.vm.convert_sequence(sequence, |vm, event| {
                if !world.is_a(vm, event, interface) {
                    return vm.throw_type("Expected a PointerEvent");
                }
                Ok((name, event))
            })?);
        }
    }
    event.fields = RefCell::new(values);
    let object = cx.construct(event)?;
    add_is_trusted(cx, object);
    Ok(object)
}

/// Whether an interface is for events that `new` can make.
pub const fn event(name: &'static str, members: &'static [Member]) -> Interface {
    // The dictionary has to be there if something in it has to.
    let (mut needed, mut at) = (1, 0);
    while at < members.len() {
        if let Member::Field(_, Field::Required | Field::RequiredOf(_) | Field::RequiredOneOf(_)) =
            members[at]
        {
            needed = 2;
        }
        at += 1;
    }
    Interface { constructor: Constructor::New(needed, construct), members, ..interface(name) }
        .extends("Event")
}

// Listeners.

/// Owned by the signal's abort algorithm.
struct RemoveOnAbort(Rc<Listener>);

impl RemoveOnAbort {
    fn run(self, cx: &Cx, target: Value) {
        self.0.removed.set(true);
        if let Some(platform) = cx.world.platform(cx.vm, target) {
            platform.listeners.retain(|l| !Rc::ptr_eq(l, &self.0));
        }
    }
}

impl Drop for RemoveOnAbort {
    fn drop(&mut self) {
        // The listener does not keep the signal alive. When GC drops the signal's
        // algorithm, invalidate its handle without removing the listener.
        self.0.signal.set(None);
    }
}

fn remove_listener(cx: &Cx, listener: &Listener) {
    listener.removed.set(true);
    if let Some((signal, id)) = listener.signal.take() {
        super::abort::forget(cx, signal.into(), id);
    }
}

/// <https://dom.spec.whatwg.org/#concept-flatten-options>
fn capture_option(cx: &mut Cx) -> JsResult<(bool, Option<ObjectId>)> {
    match cx.arg(2) {
        Value::Object(options) => Ok((cx.member_bool(Some(options), "capture")?, Some(options))),
        other => Ok((cx.vm.to_boolean(other), None)),
    }
}

fn add_event_listener(cx: &mut Cx) -> JsResult {
    let (kind, callback) = (cx.string(0)?, cx.arg(1));
    let (capture, options) = capture_option(cx)?;
    let once = cx.member_bool(options, "once")?;
    let passive = cx.member(options, "passive")?.map(|v| cx.vm.to_boolean(v));
    let signal = cx.member(options, "signal")?;
    let signal = match signal {
        Some(value) if cx.is(value, "AbortSignal") => value.as_object(),
        Some(_) => return cx.type_error("The signal is not an AbortSignal"),
        None => None,
    };
    if !callback.is_nullish() && !callback.is_object() {
        return cx.type_error("The listener is not an object");
    }
    listen(cx, kind, callback, capture, once, passive, signal)
}

/// Install a listener after option conversion. Event observables use the same
/// listener list, passive defaults and signal removal as addEventListener.
pub(super) fn listen(
    cx: &mut Cx,
    kind: String,
    callback: Value,
    capture: bool,
    once: bool,
    passive: Option<bool>,
    signal: Option<ObjectId>,
) -> JsResult {
    if signal.is_some_and(|s| super::abort::is_aborted(cx, s.into())) || callback.is_nullish() {
        return Ok(Value::Undefined);
    }
    let Some(platform) = cx.platform() else { return Ok(Value::Undefined) };
    // Scrolling must not wait for listeners on the whole page.
    if matches!(kind.as_str(), "gamepadconnected" | "gamepaddisconnected") && cx.is(cx.this, "Window") {
        crate::html::gamepad::subscribe(cx);
    }
    let is_page = cx.is(cx.this, "Window")
        || platform.node.is_some_and(|n| {
            let document = cx.world.document.borrow();
            matches!(document.data(n), Some(NodeData::Document(_)))
                || document.element(n).is_some_and(|e| e.is_html("body") || e.is_html("html"))
        });
    let scrolls = matches!(kind.as_str(), "touchstart" | "touchmove" | "wheel" | "mousewheel");
    let listener = Rc::new(Listener {
        kind: kind.into(),
        callback,
        capture,
        once,
        passive: passive.or((is_page && scrolls).then_some(true)),
        removed: Cell::new(false),
        handler: false,
        source: RefCell::default(),
        signal: Cell::new(None),
        current: Current::new(Value::Undefined),
    });
    let same = |l: &Rc<Listener>| {
        !l.handler && l.kind == listener.kind && l.callback == callback && l.capture == capture
    };
    if platform.listeners.borrow().iter().any(same) {
        return Ok(Value::Undefined);
    }
    platform.listeners.push(&cx.world, listener.clone());
    cx.world.note_listener(&listener, platform.node);
    if let Some(signal) = signal {
        let remove = RemoveOnAbort(listener.clone());
        let run = move |cx: &mut Cx, values: &[Value]| remove.run(cx, values[0]);
        let id = super::abort::on_abort(cx, signal.into(), vec![cx.this], run);
        listener.signal.set(id.map(|id| (signal, id)));
    }
    Ok(Value::Undefined)
}

fn remove_event_listener(cx: &mut Cx) -> JsResult {
    let (kind, callback) = (cx.string(0)?, cx.arg(1));
    let (capture, _) = capture_option(cx)?;
    if let Some(platform) = cx.platform() {
        platform.listeners.retain(|l| {
            let same = !l.handler && *l.kind == *kind && l.callback == callback && l.capture == capture;
            if same {
                remove_listener(cx, l);
            }
            !same
        });
    }
    Ok(Value::Undefined)
}

// Dispatch.

struct Step {
    object: Value,
    node: Option<NodeId>,
    /// The target seen here, fixed before any listener can change the tree.
    target: Value,
    /// The original target or a host where the event was retargeted.
    at_target: bool,
    related: Value,
    is_closed_root: bool,
    is_slot_in_closed_tree: bool,
}

/// What an object is seen as from a node in another tree:
/// <https://dom.spec.whatwg.org/#retarget>
pub fn retarget(cx: &Cx, node: NodeId, seen_from: Option<NodeId>) -> NodeId {
    let document = cx.world.document.borrow();
    let mut node = node;
    loop {
        let root = document.root_of(node);
        let Some(NodeData::ShadowRoot { host, .. }) = document.data(root) else { return node };
        if seen_from.is_some_and(|b| document.is_shadow_including_ancestor(root, b)) {
            return node;
        }
        node = *host;
    }
}

/// <https://dom.spec.whatwg.org/#get-the-parent>
fn event_parent(cx: &mut Cx, node: NodeId, event: &Event, target_root: NodeId) -> Option<Value> {
    let next = {
        let document = cx.world.document.borrow();
        match document.data(node)? {
            NodeData::ShadowRoot { host, .. } => {
                (event.composed.get() || target_root != node).then_some(*host)
            }
            NodeData::Document(_) => {
                let is_load = *event.kind.borrow() == "load";
                drop(document);
                return cx.world.window_for(node).filter(|_| !is_load).map(|w| w.this.into());
            }
            _ => super::shadow::assigned_slot(cx, node, false).or_else(|| document.parent(node)),
        }
    };
    cx.wrap(next?).ok()
}

/// Sends an event through the tree. Returns whether nothing canceled it.
pub fn dispatch(cx: &mut Cx, target: Value, object: Value) -> bool {
    dispatch_as(cx, target, object, false)
}

/// <https://dom.spec.whatwg.org/#concept-event-dispatch>
pub fn dispatch_as(cx: &mut Cx, target: Value, object: Value, target_is_document: bool) -> bool {
    dispatch_inner(cx, target, object, target_is_document, true)
}

/// The pseudo-element owns the default action even though listeners see its origin.
pub fn dispatch_marker_click(cx: &mut Cx, target: Value, object: Value) -> bool {
    dispatch_inner(cx, target, object, false, false)
}

fn dispatch_inner(
    cx: &mut Cx,
    target: Value,
    object: Value,
    target_is_document: bool,
    activate: bool,
) -> bool {
    let Some(event) = cx.state_of::<Event>(object) else { return true };
    cx.hold(&[target, object]);
    event.dispatching.set(true);
    event.was_dispatched.set(true);
    let target_node = cx.node_of(target);
    let shown_target = match target_node {
        _ if target_is_document => {
            let window = cx.window();
            cx.wrap(window.document.get()).unwrap_or(target)
        }
        _ => target,
    };
    let related = event.field("relatedTarget");
    let related_node = cx.node_of(related);
    let retargeted = |cx: &mut Cx, node: Option<NodeId>| match related_node {
        Some(related) => {
            let shown = retarget(cx, related, node);
            cx.wrap(shown).unwrap_or(Value::Null)
        }
        None => related,
    };
    let first_related = retargeted(cx, target_node);
    let mut activation = None;
    let is_click = *event.kind.borrow() == "click" && cx.is(object, "MouseEvent");
    let ran = target != first_related || target == related || related == Value::Null;
    if ran {
        build_path(cx, &event, target, shown_target, target_node, first_related, &retargeted);
        if is_click && activate {
            let steps = event.path.borrow();
            let nodes: Vec<(NodeId, bool)> =
                steps.iter().filter_map(|s| Some((s.node?, s.at_target))).collect();
            drop(steps);
            activation = crate::html::activation::click_target(cx, &nodes, event.bubbles.get());
        }
        let undo = activation.and_then(|node| crate::html::activation::before(cx, node));
        // Animations can begin and end with events.
        let heard = target_node.filter(|_| smil::listens(&cx.world)).map(|_| {
            let steps = event.path.borrow();
            let steps = steps.iter().filter(|step| event.bubbles.get() || step.at_target);
            let nodes: Vec<NodeId> = steps.filter_map(|step| step.node).collect();
            (event.kind.borrow().clone(), nodes)
        });
        let timing = crate::performance::events::begin(cx, &event);
        run_path(cx, &event, object);
        if let Some((kind, nodes)) = heard {
            smil::hear(&cx.world, &kind, &nodes);
        }
        event.phase.set(0);
        event.current_target.set(Value::Null);
        event.stopped.set(false);
        event.stopped_now.set(false);
        event.dispatching.set(false);
        // Scripts must not see into a shadow tree afterwards.
        let last = event.path.borrow().last().map(|s| s.target);
        event.path.borrow_mut().clear();
        let mut timed_target = last;
        if let Some(last) = last {
            let is_hidden = |cx: &Cx, v: Value| {
                cx.node_of(v).is_some_and(|n| {
                    let document = cx.world.document.borrow();
                    matches!(document.data(document.root_of(n)), Some(NodeData::ShadowRoot { .. }))
                })
            };
            if is_hidden(cx, last) || is_hidden(cx, event.field("relatedTarget")) {
                event.target.set(Value::Null);
                timed_target = None;
                if related != Value::Null {
                    event.set_field("relatedTarget", Value::Null);
                }
            }
        }
        if let Some(timing) = timing {
            let target = timed_target.and_then(|target| cx.node_of(target));
            crate::performance::events::end(cx, timing, event.cancelable.get(), target);
        }
        if let Some(node) = activation {
            if event.canceled.get() {
                if let Some(undo) = undo {
                    crate::html::activation::cancel(cx, node, undo);
                }
            } else {
                crate::html::activation::run(cx, node, target_node, object, undo);
            }
        }
    } else {
        event.dispatching.set(false);
    }
    !event.canceled.get()
}

/// Whether a turn of the wheel over a node reaches a listener that may cancel
/// it. No event says that it can be canceled if nobody is there to do that:
/// <https://w3c.github.io/uievents/#cancelability-of-wheel-events>
pub fn may_stop_wheel(cx: &Cx, target: NodeId) -> bool {
    let nodes = cx.world.wheel_blockers();
    if nodes.is_empty() {
        return false;
    }
    let may_stop = |listener: &Rc<Listener>| {
        matches!(&*listener.kind, "wheel" | "mousewheel")
            && listener.passive != Some(true)
            && !listener.removed.get()
    };
    let window = cx.world.window_for(target);
    if window.is_some_and(|window| window.platform.listeners.borrow().iter().any(may_stop)) {
        return true;
    }
    let mut next = Some(target);
    while let Some(node) = next {
        if nodes.contains(&Some(node)) {
            return true;
        }
        let slot = super::shadow::assigned_slot(cx, node, false);
        let document = cx.world.document.borrow();
        next = slot.or_else(|| document.parent(node)).or_else(|| document.host(node));
    }
    false
}

fn build_path(
    cx: &mut Cx,
    event: &Event,
    target: Value,
    mut shown_target: Value,
    target_node: Option<NodeId>,
    first_related: Value,
    retargeted: &dyn Fn(&mut Cx, Option<NodeId>) -> Value,
) {
    let closed = |cx: &Cx, node: Option<NodeId>| {
        let document = cx.world.document.borrow();
        let is_closed = |n: NodeId| matches!(document.data(n), Some(NodeData::ShadowRoot { options, .. }) if !options.open);
        let Some(node) = node else { return (false, false) };
        let is_slot = document.element(node).is_some_and(|e| e.is_html("slot"));
        (is_closed(node), is_slot && is_closed(document.root_of(node)))
    };
    let step = |cx: &Cx, object, node, target, at_target, related| {
        let (is_closed_root, is_slot_in_closed_tree) = closed(cx, node);
        Step { object, node, target, at_target, related, is_closed_root, is_slot_in_closed_tree }
    };
    let first = step(cx, target, target_node, shown_target, true, first_related);
    event.path.borrow_mut().push(first);
    let Some(mut node) = target_node else {
        let parent = |cx: &Cx, object| cx.world.platform(cx.vm, object).and_then(|p| p.state.event_parent());
        let mut next = parent(cx, target);
        while let Some(object) = next.filter(|object| object.is_object()) {
            let next_step = step(cx, object, None, shown_target, false, Value::Null);
            event.path.borrow_mut().push(next_step);
            next = parent(cx, object);
        }
        return;
    };
    let mut current = target_node;
    let target_root = cx.world.document.borrow().root_of(node);
    let is_press = event.trusted.get()
        && matches!(event.kind.borrow().as_str(), "mousedown" | "mouseup" | "click" | "dblclick");
    while let Some(parent) = event_parent(cx, node, event, target_root) {
        cx.hold(&[parent]);
        let parent_node = cx.node_of(parent);
        // Neither disabled controls nor what is around them hear of presses.
        if is_press && parent_node.is_some_and(|parent| cx.world.document.borrow().blocks_clicks(parent)) {
            break;
        }
        let related = retargeted(cx, parent_node);
        let is_inside = {
            let document = cx.world.document.borrow();
            parent_node.is_none()
                // The node before was inside, and its parent is in the same tree.
                || document.parent(node) == parent_node
                || current.is_some_and(|c| {
                    parent_node.is_some_and(|p| document.is_shadow_including_ancestor(document.root_of(c), p))
                })
        };
        if !is_inside {
            if parent == related {
                break;
            }
            current = parent_node;
            shown_target = parent;
        }
        let next = step(cx, parent, parent_node, shown_target, !is_inside, related);
        event.path.borrow_mut().push(next);
        match parent_node {
            Some(parent) => node = parent,
            None => break,
        }
    }
}

fn run_path(cx: &mut Cx, event: &Event, object: Value) {
    let length = event.path.borrow().len();
    let at_target = |index: usize| event.path.borrow()[index].at_target;
    for index in (0..length).rev() {
        event.phase.set(if at_target(index) { 2 } else { 1 });
        invoke(cx, event, object, index, true);
    }
    for index in 0..length {
        if at_target(index) {
            event.phase.set(2);
        } else if event.bubbles.get() {
            event.phase.set(3);
        } else {
            continue;
        }
        invoke(cx, event, object, index, false);
    }
}

/// <https://dom.spec.whatwg.org/#concept-event-listener-invoke>
fn invoke(cx: &mut Cx, event: &Event, object: Value, index: usize, capturing: bool) {
    let (current, target, related) = {
        let path = event.path.borrow();
        let step = &path[index];
        (step.object, step.target, step.related)
    };
    event.target.set(target);
    if event.field("relatedTarget") != Value::Null {
        event.set_field("relatedTarget", related);
    }
    if event.stopped.get() {
        return;
    }
    event.current_target.set(current);
    let listeners = cx.listeners(current);
    if listeners.is_empty() {
        return;
    }
    let kind = event.kind.borrow().clone();
    let found = inner_invoke(cx, event, object, current, &listeners, &kind, capturing);
    if !found && event.trusted.get() {
        let legacy = match kind.as_str() {
            "animationend" => "webkitAnimationEnd",
            "animationiteration" => "webkitAnimationIteration",
            "animationstart" => "webkitAnimationStart",
            "transitionend" => "webkitTransitionEnd",
            // Not in the standard, but what many libraries for zooming and
            // scrolling still listen for.
            "wheel" => "mousewheel",
            _ => return,
        };
        legacy.clone_into(&mut event.kind.borrow_mut());
        inner_invoke(cx, event, object, current, &listeners, legacy, capturing);
        *event.kind.borrow_mut() = kind;
    }
}

fn inner_invoke(
    cx: &mut Cx,
    event: &Event,
    object: Value,
    current: Value,
    listeners: &[Rc<Listener>],
    kind: &str,
    capturing: bool,
) -> bool {
    let mut found = false;
    for listener in listeners {
        if *listener.kind != *kind || listener.removed.get() || listener.capture != capturing {
            continue;
        }
        found = true;
        if listener.once
            && let Some(platform) = cx.world.platform(cx.vm, current)
        {
            remove_listener(cx, listener);
            platform.listeners.retain(|l| !Rc::ptr_eq(l, listener));
        }
        // `window.event`, unless a listener inside of a shadow tree asks.
        let realm = cx.vm.realm_of(listener.callback).unwrap_or(cx.vm.current_realm());
        let window = cx.world.window_of(realm);
        let in_shadow = cx.node_of(current).is_some_and(|n| {
            let document = cx.world.document.borrow();
            matches!(document.data(document.root_of(n)), Some(NodeData::ShadowRoot { .. }))
        });
        let outer = window.event.get();
        if !in_shadow {
            window.event.set(object);
        }
        event.in_passive.set(listener.passive == Some(true));
        if listener.handler {
            crate::html::handlers::run(cx, listener, event, object, current);
        } else {
            event
                .has_thrown
                .set(!call_listener(cx, listener.callback, current, object) || event.has_thrown.get());
        }
        event.in_passive.set(false);
        window.event.set(outer);
        if event.stopped_now.get() {
            break;
        }
    }
    found
}

/// Calls a function, or the `handleEvent` of an object. Returns whether that
/// went well.
fn call_listener(cx: &mut Cx, callback: Value, current: Value, event: Value) -> bool {
    if cx.vm.is_function(callback) {
        return cx.call_back(callback, current, &[event]).is_some();
    }
    let key = cx.vm.key("handleEvent");
    let Some(function) = cx.vm.get_value(callback, key).map(Some).unwrap_or_else(|error| {
        cx.check(Err(error));
        None
    }) else {
        cx.checkpoint_if_done();
        return false;
    };
    if cx.vm.is_function(function) {
        cx.call_back(function, callback, &[event]).is_some()
    } else {
        let error: JsResult = cx.type_error("The listener has no handleEvent function");
        cx.check(error);
        cx.checkpoint_if_done();
        false
    }
}

/// <https://dom.spec.whatwg.org/#dom-event-composedpath>
fn composed_path(cx: &mut Cx) -> JsResult {
    let event = cx.state::<Event>()?;
    let path = event.path.borrow();
    let current = event.current_target.get();
    let mut out = Vec::new();
    if let Some(at) = path.iter().position(|s| s.object == current) {
        // Only what is in a tree that the current target may look into.
        let depths = depths(&path);
        let own = depths[at];
        let mut lowest = own;
        let mut before = Vec::new();
        for index in (0..at).rev() {
            if depths[index] <= lowest {
                before.push(path[index].object);
                lowest = depths[index];
            }
        }
        before.reverse();
        out.extend(before);
        lowest = own;
        for index in at..path.len() {
            if depths[index] <= lowest {
                out.push(path[index].object);
                lowest = depths[index];
            }
        }
    }
    drop(path);
    Ok(cx.vm.new_array(out).into())
}

/// How many closed shadow trees each step is in, seen along the path.
fn depths(path: &[Step]) -> Vec<i32> {
    let mut depth = 0;
    let mut depths: Vec<i32> = Vec::with_capacity(path.len());
    // From the outside in.
    for step in path.iter().rev() {
        if step.is_closed_root {
            depth += 1;
        }
        depths.push(depth);
        if step.is_slot_in_closed_tree {
            depth -= 1;
        }
    }
    depths.reverse();
    depths
}

/// Creates and dispatches a plain event.
pub fn fire(cx: &mut Cx, target: Value, kind: &str, bubbles: bool, cancelable: bool) -> bool {
    let event = create(cx, "Event", kind, [bubbles, cancelable, false], &[]);
    dispatch(cx, target, event)
}

pub fn fire_at(cx: &mut Cx, node: NodeId, kind: &str, bubbles: bool, cancelable: bool) -> bool {
    let Ok(target) = cx.wrap(node) else { return true };
    let realm = cx
        .world
        .platform(cx.vm, target)
        .and_then(|p| cx.world.window_in(p.realm))
        .or_else(|| cx.world.window_for(node))
        .unwrap_or_else(|| cx.window())
        .realm;
    cx.in_realm(realm, |cx| fire(cx, target, kind, bubbles, cancelable))
}

pub const CUSTOM_EVENT: Interface = event(
    "CustomEvent",
    &[
        Member::Field("detail", Field::Any),
        Method("initCustomEvent", 1, |cx| {
            let event = cx.state::<Event>()?;
            let (kind, detail) = (cx.string(0)?, cx.arg(3));
            if !event.dispatching.get() {
                event.initialize(&kind, cx.bool(1), cx.bool(2));
                event.set_field("detail", if detail.is_undefined() { Value::Null } else { detail });
            }
            Ok(Value::Undefined)
        }),
    ],
)
.everywhere();

/// `document.createEvent(interface)`
pub fn create_event(cx: &mut Cx) -> JsResult {
    let name = cx.string(0)?.to_ascii_lowercase();
    let interface = match name.as_str() {
        "beforeunloadevent" => "BeforeUnloadEvent",
        "compositionevent" => "CompositionEvent",
        "customevent" => "CustomEvent",
        "devicemotionevent" => "DeviceMotionEvent",
        "deviceorientationevent" => "DeviceOrientationEvent",
        "dragevent" => "DragEvent",
        "event" | "events" | "htmlevents" | "svgevents" => "Event",
        "focusevent" => "FocusEvent",
        "hashchangeevent" => "HashChangeEvent",
        "keyboardevent" => "KeyboardEvent",
        "messageevent" => "MessageEvent",
        "mouseevent" | "mouseevents" => "MouseEvent",
        "storageevent" => "StorageEvent",
        "textevent" => "TextEvent",
        "uievent" | "uievents" => "UIEvent",
        _ => return cx.throw("NotSupportedError", "There is no such event interface"),
    };
    let object = cx.in_own_realm(|cx| create(cx, interface, "", [false; 3], &[]));
    if let Some(event) = cx.state_of::<Event>(object) {
        event.trusted.set(false);
        event.initialized.set(false);
    }
    Ok(object)
}
