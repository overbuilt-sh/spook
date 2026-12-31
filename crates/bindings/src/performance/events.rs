//! How long the page took to answer what the user did:
//! <https://w3c.github.io/event-timing/>
//!
//! Known gap: without observers no event waits for a frame, so those that come
//! later only hear how long the listeners took.

use super::entries::{Entry, Kind};
use super::{add, add_event, node_in_document, observer, to_json};
use crate::dom::events::Event;
use crate::webidl::Member::{Get, IterableAt, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::NodeId;
use spook_js::Value;
use std::cell::{Cell, RefCell};

/// The events that are timed. Those that come all the time, such as the moves of
/// a mouse, are not.
const TIMED: [&str; 36] = [
    "auxclick",
    "click",
    "contextmenu",
    "dblclick",
    "mousedown",
    "mouseenter",
    "mouseleave",
    "mouseout",
    "mouseover",
    "mouseup",
    "pointerover",
    "pointerenter",
    "pointerdown",
    "pointerup",
    "pointercancel",
    "pointerout",
    "pointerleave",
    "gotpointercapture",
    "lostpointercapture",
    "touchstart",
    "touchend",
    "touchcancel",
    "keydown",
    "keypress",
    "keyup",
    "beforeinput",
    "input",
    "compositionstart",
    "compositionupdate",
    "compositionend",
    "dragstart",
    "dragend",
    "dragenter",
    "dragleave",
    "dragover",
    "drop",
];

/// What takes less is never told, and what takes less than the other only to
/// observers that ask for it.
pub const LEAST: f64 = 16.0;
pub const SLOW: f64 = 104.0;

/// How many events can wait for a frame. More than that end without one.
const WAITING: usize = 500;
/// How many keys can be down at once.
const KEYS: usize = 32;

/// An event while its listeners run.
pub struct Begun {
    kind: usize,
    start: f64,
    begun: f64,
    interaction: u64,
}

/// An event that waits for the frame that shows what it did.
struct Handled {
    event: Begun,
    end: f64,
    is_cancelable: bool,
    target: Option<NodeId>,
}

/// What an entry of an event knows apart from what all do.
#[derive(Clone)]
pub struct Processed {
    begun: f64,
    end: f64,
    is_cancelable: bool,
    interaction: u64,
    target: Option<NodeId>,
}

/// What a window knows about events that the user caused.
pub struct Interactions {
    waiting: RefCell<Vec<Handled>>,
    counts: RefCell<[u64; TIMED.len()]>,
    /// How many times the user pressed something.
    count: Cell<u64>,
    /// What the pressed pointer, and the click that may come next, belong to.
    pointer: Cell<u64>,
    click: Cell<u64>,
    /// What the keys that are down belong to, by their codes.
    keys: RefCell<Vec<(u32, u64)>>,
    has_first: Cell<bool>,
}

impl Default for Interactions {
    fn default() -> Self {
        Self {
            waiting: RefCell::default(),
            counts: RefCell::new([0; TIMED.len()]),
            count: Cell::default(),
            pointer: Cell::default(),
            click: Cell::default(),
            keys: RefCell::default(),
            has_first: Cell::default(),
        }
    }
}

impl Interactions {
    pub fn is_waiting(&self) -> bool {
        !self.waiting.borrow().is_empty()
    }

    /// Pages should count with `interactionCount`, so the numbers have gaps.
    fn next(&self) -> u64 {
        self.count.update(|count| count + 1);
        100 + self.count.get() * 7
    }

    /// What an event belongs to, or 0 if that is nothing of its own:
    /// <https://w3c.github.io/event-timing/#sec-computing-interactionid>
    fn number(&self, kind: &str, key: u32) -> u64 {
        match kind {
            "pointerdown" => {
                self.pointer.set(self.next());
                self.pointer.get()
            }
            "pointerup" => {
                self.click.set(self.pointer.take());
                self.click.get()
            }
            "pointercancel" => {
                self.pointer.set(0);
                0
            }
            // Only the first, as a label clicks on its control as well.
            "click" => self.click.take(),
            "keydown" => {
                let number = self.next();
                let mut keys = self.keys.borrow_mut();
                keys.retain(|(known, _)| *known != key);
                if keys.len() == KEYS {
                    keys.remove(0);
                }
                keys.push((key, number));
                self.click.set(number);
                number
            }
            "keypress" => self.keys.borrow().last().map_or(0, |(_, number)| *number),
            "keyup" => {
                let mut keys = self.keys.borrow_mut();
                let at = keys.iter().position(|(known, _)| *known == key);
                let number = at.map_or(0, |at| keys.remove(at).1);
                self.click.set(number);
                number
            }
            _ => 0,
        }
    }
}

/// The listeners of an event are about to run.
pub fn begin(cx: &Cx, event: &Event) -> Option<Begun> {
    if !event.trusted.get() {
        return None;
    }
    if *event.kind.borrow() == "wheel" {
        cx.window().timeline.largest.stop();
    }
    let kind = TIMED.iter().position(|kind| *kind == *event.kind.borrow())?;
    let window = cx.window();
    let key = event.field("keyCode").as_number().unwrap_or(0.0) as u32;
    let interaction = window.timeline.interactions.number(TIMED[kind], key);
    if interaction != 0 {
        window.timeline.largest.stop();
    }
    Some(Begun { kind, start: event.time, begun: window.now().max(event.time), interaction })
}

/// They all ran. `target` is what the document may know of what it was for.
pub fn end(cx: &mut Cx, event: Begun, is_cancelable: bool, target: Option<NodeId>) {
    let window = cx.window();
    let end = window.now().max(event.begun);
    let waiting = {
        let mut waiting = window.timeline.interactions.waiting.borrow_mut();
        waiting.push(Handled { event, end, is_cancelable, target });
        waiting.len()
    };
    let is_observed = observer::wants(cx, &[Kind::Event, Kind::FirstInput]);
    if !is_observed || waiting >= WAITING {
        finish(cx);
    } else if waiting == 1 {
        // There may be nothing new to see, and then no other frame.
        window.view.wake_for_frame();
    }
}

/// What the events before now did is about to be seen.
pub fn finish(cx: &mut Cx) {
    let window = cx.window();
    let interactions = &window.timeline.interactions;
    let now = window.now();
    for Handled { event, end, is_cancelable, target } in interactions.waiting.take() {
        interactions.counts.borrow_mut()[event.kind] += 1;
        let duration = ((now - event.start) / 8.0).round() * 8.0;
        let Begun { kind, start, begun, interaction } = event;
        let processed = Processed { begun, end, is_cancelable, interaction, target };
        if interaction != 0 && !interactions.has_first.replace(true) {
            let entry = Entry::of_event(true, TIMED[kind], [start, duration], processed.clone());
            if let Ok(object) = cx.create("PerformanceEventTiming", entry) {
                add(cx, object);
            }
        }
        let is_wanted = duration >= SLOW || duration >= LEAST && observer::wants_event(cx, duration);
        if is_wanted {
            let entry = Entry::of_event(false, TIMED[kind], [start, duration], processed);
            if let Ok(object) = cx.create("PerformanceEventTiming", entry) {
                add_event(cx, object, duration >= SLOW);
            }
        }
    }
}

fn processed<T>(cx: &mut Cx, get: fn(&Processed) -> T) -> spook_js::JsResult<T> {
    let entry = cx.state::<Entry>()?;
    match &entry.input {
        Some(processed) => Ok(get(processed)),
        None => cx.type_error("This is about no event"),
    }
}

pub const TIMING: Interface = interface("PerformanceEventTiming").extends("PerformanceEntry").members(&[
    Get("processingStart", |cx| Ok(processed(cx, |event| event.begun)?.into())),
    Get("processingEnd", |cx| Ok(processed(cx, |event| event.end)?.into())),
    Get("cancelable", |cx| Ok(processed(cx, |event| event.is_cancelable)?.into())),
    Get("target", |cx| {
        let target = processed(cx, |event| event.target)?;
        node_in_document(cx, target)
    }),
    Get("interactionId", |cx| Ok((processed(cx, |event| event.interaction)? as f64).into())),
    Method("toJSON", 0, |cx| {
        to_json(cx, &["processingStart", "processingEnd", "cancelable", "interactionId"])
    }),
]);

/// `performance.eventCounts`
pub struct Counts;
impl State for Counts {}

fn count(cx: &Cx, kind: usize) -> Value {
    (cx.window().timeline.interactions.counts.borrow()[kind] as f64).into()
}

pub const COUNTS: Interface = interface("EventCounts").members(&[
    Get("size", |_| Ok((TIMED.len() as f64).into())),
    Method("get", 1, |cx| {
        let name = cx.string(0)?;
        let kind = TIMED.iter().position(|kind| *kind == name);
        Ok(kind.map_or(Value::Undefined, |kind| count(cx, kind)))
    }),
    Method("has", 1, |cx| {
        let name = cx.string(0)?;
        Ok(TIMED.contains(&name.as_str()).into())
    }),
    IterableAt(|cx, index, _| {
        let Some(name) = TIMED.get(index) else { return Ok(None) };
        Ok(Some((cx.new_string(name)?, count(cx, index))))
    }),
]);

pub fn interactions(cx: &Cx) -> f64 {
    cx.window().timeline.interactions.count.get() as f64
}
