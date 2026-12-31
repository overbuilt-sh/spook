//! The clocks of animations, and what scripts do with them:
//! <https://svgwg.org/specs/animations/#DOMInterfaces>

use super::float;
use crate::dom::events;
use crate::dom::events::event;
use crate::embedder::Embedder;
use crate::html::script::ReadyState;
use crate::webidl::Cx;
use crate::webidl::Field::{Long, Object};
use crate::webidl::Member::{Field, Handler, Method};
use crate::webidl::{Constructor, Interface, Member};
use crate::world::World;
use spook_dom::{Document, NodeId};
use spook_js::{JsResult, Value};
use spook_svg::smil::{Around, Change, Event, Next, Timeline, simple_duration, target};
use spook_svg::{Side, outermost};
use spook_text::OutlineCommand;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// The time of an outermost `<svg>`, in seconds.
struct Clock {
    timeline: Timeline,
    /// When its time was 0, once it started.
    zero: Option<f64>,
    /// Its time while it is not running.
    held: f64,
    is_paused: bool,
    /// Whether nobody sees what it moves, so that only what scripts hear of matters.
    is_unseen: bool,
    /// Whether what it moves does not look like it should by now.
    is_late: bool,
}

impl Clock {
    fn time(&self, now: f64) -> f64 {
        match self.zero {
            Some(zero) if !self.is_paused => now - zero,
            _ => self.held,
        }
    }
}

/// The animations of a page.
#[derive(Default)]
pub struct Smil {
    clocks: RefCell<Vec<Clock>>,
    /// The version of the document that they know.
    version: Cell<Option<u64>>,
    /// When a frame has something to do, in milliseconds.
    due: Cell<Option<f64>>,
    listens: Cell<bool>,
    /// Whether scripts may want to hear of each repetition.
    pub hears_repeats: Cell<bool>,
    /// When all that nobody sees was last brought up to date, in seconds, and
    /// whether there is any and a script asks for that now.
    shown: Cell<f64>,
    rests: Cell<bool>,
    is_asked: Cell<bool>,
}

impl Smil {
    /// When a frame has something to do, in milliseconds.
    pub fn due(&self) -> Option<f64> {
        self.due.get()
    }

    pub fn is_due(&self, now: f64) -> bool {
        self.due.get().is_some_and(|due| due <= now)
    }
}

struct Page(Rc<dyn Embedder>);

impl Around for Page {
    fn unit(&self, node: NodeId, unit: &str, side: Side) -> f32 {
        self.0.svg_unit(Some(node), unit, side) as f32
    }

    fn computed(&self, node: NodeId, property: &str, value: Option<&str>) -> Option<String> {
        self.0.unanimated_value(node, property, value)
    }

    fn outline(&self, node: NodeId) -> Vec<OutlineCommand> {
        self.0.svg_outline(node)
    }
}

fn seconds(world: &World) -> f64 {
    world.precise_now() / 1000.0
}

/// Finds the clock of an outermost `<svg>`, or makes one. Those that nothing
/// asked for before count from the load of their document.
fn clock_at(world: &World, clocks: &mut Vec<Clock>, root: NodeId, is_new: bool) -> usize {
    let known = clocks.iter().position(|clock| clock.timeline.root == root);
    let at = known.unwrap_or_else(|| {
        clocks.push(Clock {
            timeline: Timeline::new(root),
            zero: None,
            held: 0.0,
            is_paused: false,
            is_unseen: false,
            is_late: false,
        });
        clocks.len() - 1
    });
    let info = world.info(root);
    let clock = &mut clocks[at];
    let mut events = Vec::new();
    if clock.zero.is_none()
        && info.ready.get() == ReadyState::Complete
        && world.document.borrow().is_connected(root)
    {
        let start = if is_new && known.is_none() { seconds(world) } else { info.loaded.get() / 1000.0 };
        clock.zero = Some(start - clock.held);
        if clock.held > 0.0 {
            events = clock.timeline.seek(&world.document.borrow(), clock.held);
        }
    }
    if !events.is_empty() {
        show(world, clock, events);
    }
    at
}

/// Brings all animations to the current time.
pub fn update(world: &World) {
    let smil = &world.smil;
    let now = seconds(world);
    let is_asked = smil.is_asked.take();
    if is_asked {
        smil.shown.set(now);
    }
    let mut clocks = smil.clocks.borrow_mut();
    let mut news = Vec::new();
    {
        let document = world.document.borrow();
        if smil.version.replace(Some(document.version())) != Some(document.version()) {
            clocks.retain(|clock| document.element(clock.timeline.root).is_some());
            for node in document.animations() {
                let root = outermost(&document, node);
                let is_svg = document.element(root).is_some_and(|element| element.name == "svg");
                if is_svg && !news.contains(&root) && document.is_connected(root) {
                    news.push(root);
                }
            }
        }
    }
    // Those that wait for the load of their document may start now.
    news.extend(clocks.iter().filter(|clock| clock.zero.is_none()).map(|clock| clock.timeline.root));
    for root in news {
        clock_at(world, &mut clocks, root, true);
    }
    for clock in &mut *clocks {
        let events = match clock.zero {
            Some(_) => {
                let time = clock.time(now);
                clock.timeline.advance(&world.document.borrow(), time, clock.is_paused)
            }
            None => {
                clock.timeline.sync(&world.document.borrow());
                continue;
            }
        };
        if clock.is_unseen && !is_asked {
            clock.is_late = true;
            tell(world, clock, events);
        } else {
            show(world, clock, events);
        }
    }
    schedule(world, &clocks, now);
}

/// Works out when something happens next.
fn schedule(world: &World, clocks: &[Clock], now: f64) {
    let smil = &world.smil;
    let mut next = None;
    let mut listens = false;
    for clock in clocks {
        listens |= clock.timeline.listens();
        let is_late = clock.is_late && !clock.is_unseen;
        let after = match if clock.is_unseen { clock.timeline.next_unseen() } else { clock.timeline.next() } {
            _ if clock.zero.is_some() && is_late => 0.0,
            _ if clock.zero.is_none() || clock.is_paused => continue,
            Next::Never => continue,
            Next::Always => 0.0,
            Next::After(seconds) => seconds,
        };
        next = Some(next.map_or(after, |next: f64| next.min(after)));
    }
    smil.listens.set(listens);
    smil.rests.set(clocks.iter().any(|clock| clock.is_unseen));
    smil.due.set(next.map(|after| (now + after) * 1000.0));
    match next {
        Some(0.0) => world.embedder.wake_for_frame(),
        Some(after) => world.embedder.wake_after(Duration::from_secs_f64(after.min(1e6))),
        None => {}
    }
}

/// Lets what nobody can see rest, once a frame is laid out, and goes on with what
/// came into view.
pub fn look(world: &World) {
    let mut clocks = world.smil.clocks.borrow_mut();
    let mut has_news = false;
    let has_paths = {
        let document = world.document.borrow();
        clocks.iter().any(|clock| clock.timeline.has_paths(&document))
    };
    for clock in &mut *clocks {
        // Most have nothing that moves all the time.
        let moves = clock.is_unseen || matches!(clock.timeline.next(), Next::Always);
        if clock.zero.is_none() || !moves {
            continue;
        }
        let root = clock.timeline.root;
        let named = clock.timeline.named(&world.document.borrow());
        let is_unseen = !world.smil.hears_repeats.get()
            && named
                .filter(|named| named.is_empty() || !has_paths)
                .is_some_and(|named| view_of(world, root).is_out_of_sight(root, &named));
        has_news |= is_unseen != clock.is_unseen;
        clock.is_unseen = is_unseen;
    }
    if has_news {
        schedule(world, &clocks, seconds(world));
    }
}

fn view_of(world: &World, root: NodeId) -> Rc<dyn Embedder> {
    world.window_for(root).map_or_else(|| world.embedder.clone(), |window| window.view.clone())
}

fn show(world: &World, clock: &mut Clock, news: Vec<Event>) {
    if !clock.timeline.is_empty() {
        clock.timeline.show(&world.document, &Page(view_of(world, clock.timeline.root)));
    }
    clock.is_late = false;
    tell(world, clock, news);
}

/// Has scripts hear of some events.
fn tell(world: &World, clock: &Clock, news: Vec<Event>) {
    let window = world.window_for(clock.timeline.root);
    for Event { node, change } in news {
        let (kind, detail) = match change {
            Change::Begin => ("beginEvent", 0),
            Change::End => ("endEvent", 0),
            Change::Repeat(count) => ("repeatEvent", count),
        };
        world.queue_for(window.as_ref(), Vec::new(), move |cx, _| {
            let values = [("view", cx.window().this.into()), ("detail", (detail as f64).into())];
            let event = events::create(cx, "TimeEvent", kind, [false; 3], &values);
            if let Ok(target) = cx.wrap(node) {
                events::dispatch(cx, target, event);
            }
        });
    }
}

/// Brings animations to the current time if there are any and the document
/// changed since.
pub fn refresh(world: &World) {
    catch_up(world);
    let is_new = {
        let document = world.document.borrow();
        document.has_animations() && world.smil.version.get() != Some(document.version())
    };
    if is_new {
        update(world);
    }
}

/// Brings what nobody sees to the current time, as a script looks at it. Only as
/// often as there would be frames.
pub fn catch_up(world: &World) {
    let smil = &world.smil;
    if smil.rests.get() && seconds(world) - smil.shown.get() >= 1.0 / 60.0 {
        smil.is_asked.set(true);
        update(world);
    }
}

/// Starts the clocks of a document that has loaded.
pub fn start(world: &World, document: NodeId) {
    world.info(document).loaded.set(world.precise_now());
    if world.document.borrow().has_animations() {
        update(world);
    }
}

/// Whether animations may want to know about events.
pub fn listens(world: &World) -> bool {
    refresh(world);
    world.smil.listens.get()
}

/// Tells animations about an event that was at some elements.
pub fn hear(world: &World, kind: &str, path: &[NodeId]) {
    if !world.document.borrow().has_animations() {
        return;
    }
    let mut heard = false;
    let now = seconds(world);
    for clock in &mut *world.smil.clocks.borrow_mut() {
        let time = clock.time(now);
        let events = {
            let document = world.document.borrow();
            let mut events = Vec::new();
            if clock.zero.is_some() {
                events = clock.timeline.advance(&document, time, clock.is_paused);
            }
            events.extend(clock.timeline.hear(&document, kind, path));
            events
        };
        heard |= !events.is_empty();
        show(world, clock, events);
    }
    if heard {
        update(world);
    }
}

/// Does something with the clock of this element's outermost `<svg>`, which is
/// brought to its time first.
fn with_clock<T>(
    cx: &mut Cx,
    run: impl FnOnce(&mut Clock, &Document, f64) -> (T, Vec<Event>),
) -> JsResult<Option<T>> {
    let node = cx.this_node()?;
    let world = &cx.world;
    refresh(world);
    let root = {
        let document = world.document.borrow();
        let root = outermost(&document, node);
        if document.element(root).is_none_or(|element| element.name != "svg") {
            return Ok(None);
        }
        root
    };
    let now = seconds(world);
    let result = {
        let mut clocks = world.smil.clocks.borrow_mut();
        let at = clock_at(world, &mut clocks, root, false);
        let clock = &mut clocks[at];
        let (result, events) = {
            let document = world.document.borrow();
            let mut events = Vec::new();
            if clock.zero.is_some() {
                let time = clock.time(now);
                events = clock.timeline.advance(&document, time, clock.is_paused);
            }
            let (result, more) = run(clock, &document, now);
            events.extend(more);
            (result, events)
        };
        if clock.zero.is_some() {
            show(world, clock, events);
        }
        result
    };
    // Something may begin now.
    if world.document.borrow().has_animations() {
        world.smil.due.set(Some(0.0));
        world.embedder.wake_for_frame();
    }
    Ok(Some(result))
}

pub fn pause(cx: &mut Cx, pauses: bool) -> JsResult {
    with_clock(cx, |clock, _, now| {
        if pauses != clock.is_paused {
            let time = clock.time(now);
            clock.held = time;
            clock.is_paused = pauses;
            clock.zero = clock.zero.map(|_| now - time);
        }
        ((), Vec::new())
    })?;
    Ok(Value::Undefined)
}

pub fn is_paused(cx: &mut Cx) -> JsResult {
    let is_paused = with_clock(cx, |clock, _, _| (clock.is_paused, Vec::new()))?;
    Ok(is_paused.unwrap_or(false).into())
}

pub fn current_time(cx: &mut Cx) -> JsResult {
    let time = with_clock(cx, |clock, _, now| (clock.time(now), Vec::new()))?;
    Ok(f64::from(time.unwrap_or(0.0) as f32).into())
}

pub fn set_current_time(cx: &mut Cx) -> JsResult {
    let time = f64::from(float(cx, 0)?).max(0.0);
    with_clock(cx, |clock, document, now| {
        clock.held = time;
        let Some(zero) = &mut clock.zero else { return ((), Vec::new()) };
        *zero = now - time;
        ((), clock.timeline.seek(document, time))
    })?;
    Ok(Value::Undefined)
}

fn trigger(cx: &mut Cx, ends: bool, has_offset: bool) -> JsResult {
    let offset = if has_offset { float(cx, 0)? } else { 0.0 };
    let node = cx.this_node()?;
    with_clock(cx, |clock, document, _| ((), clock.timeline.trigger(document, node, ends, offset.into())))?;
    Ok(Value::Undefined)
}

fn start_time(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let start = with_clock(cx, |clock, document, _| (clock.timeline.start_of(document, node), Vec::new()))?;
    match start.flatten() {
        Some(start) => Ok(f64::from(start as f32).into()),
        None => cx.throw("InvalidStateError", "The animation has no interval"),
    }
}

fn duration(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let duration = cx.world.document.borrow().element(node).and_then(simple_duration);
    match duration {
        Some(duration) => Ok(f64::from(duration as f32).into()),
        None => cx.throw("NotSupportedError", "The animation has no duration"),
    }
}

fn target_element(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let target = target(&cx.world.document.borrow(), node);
    cx.wrap_opt(target)
}

pub const HANDLERS: &[Member] = &[Handler("onbegin"), Handler("onend"), Handler("onrepeat")];

/// The event that a handler is for, which mostly has the same name.
pub fn event_of(handler: &str) -> &str {
    match handler {
        "begin" => "beginEvent",
        "end" => "endEvent",
        "repeat" => "repeatEvent",
        _ => handler,
    }
}

/// The members of `SVGAnimationElement`.
pub const MEMBERS: &[Member] = &[
    Member::Get("targetElement", target_element),
    Method("getStartTime", 0, start_time),
    Method("getCurrentTime", 0, current_time),
    Method("getSimpleDuration", 0, duration),
    Method("beginElement", 0, |cx| trigger(cx, false, false)),
    Method("beginElementAt", 1, |cx| trigger(cx, false, true)),
    Method("endElement", 0, |cx| trigger(cx, true, false)),
    Method("endElementAt", 1, |cx| trigger(cx, true, true)),
];

pub const TIME_EVENT: Interface = Interface {
    constructor: Constructor::None,
    ..event(
        "TimeEvent",
        &[
            Field("view", Object),
            Field("detail", Long(0)),
            Method("initTimeEvent", 1, |cx| {
                let event = cx.state::<events::Event>()?;
                let kind = cx.string(0)?;
                if !event.dispatching.get() {
                    event.initialize(&kind, false, false);
                    event.set_field("view", cx.arg(1));
                    event.set_field("detail", f64::from(cx.long(2)?).into());
                }
                Ok(Value::Undefined)
            }),
        ],
    )
};
