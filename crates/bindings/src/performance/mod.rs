//! What pages measure, and what was measured for them:
//! <https://w3c.github.io/hr-time/>, <https://w3c.github.io/performance-timeline/>,
//! <https://w3c.github.io/user-timing/>, <https://w3c.github.io/navigation-timing/>,
//! <https://w3c.github.io/resource-timing/> and <https://w3c.github.io/event-timing/>

pub mod entries;
pub mod events;
pub mod largest;
pub mod observer;

use crate::webidl::Member::{Const, Get, Handler, InWindows, Method};
use crate::webidl::{Cx, Interface, interface};
use crate::window::Window;
use entries::{Entry, Kind};
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use spook_net::{Load, Navigated, Revisit};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::time::Instant;

/// How many loads are kept at first, and how much of anything at most.
const LOADS: usize = 250;
const MOST: usize = 100_000;
/// How many slow events, or texts and pictures, are kept for observers that come later.
const EVENTS: usize = 150;

/// When something was that happened right after the start. It is not 0, as that
/// stands for never.
const SOON: f64 = 0.1;

/// Steps of loading a document.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    UnloadStart,
    UnloadEnd,
    Loading,
    Interactive,
    ContentLoadedStart,
    ContentLoadedEnd,
    Complete,
    LoadStart,
    LoadEnd,
}

/// What a window knows about how long things took.
pub struct Timeline {
    entries: RefCell<Vec<Value>>,
    observers: RefCell<Vec<Value>>,
    /// Whether observers will be told soon.
    is_queued: Cell<bool>,
    steps: Cell<[f64; 9]>,
    /// When its time was 0.
    started: Cell<Instant>,
    /// The address that the document had at first, and how it was loaded.
    document: RefCell<(String, Option<Box<Navigated>>)>,
    /// How many loads it keeps, and how many it did not.
    limit: Cell<usize>,
    dropped: Cell<usize>,
    /// What there is no entry for yet.
    loads: RefCell<Vec<Load>>,
    /// Entries of loads that came when there was no room.
    second: RefCell<Vec<Value>>,
    is_full: Cell<bool>,
    /// Slow events, which only observers get to see.
    events: RefCell<Vec<Value>>,
    pub interactions: events::Interactions,
    /// The largest texts and pictures at their time, likewise.
    largest_entries: RefCell<Vec<Value>>,
    pub largest: largest::Largest,
    /// How many of the first paints there are entries for.
    paints: Cell<usize>,
    /// What the first frame had to wait for, by address. Something else may have
    /// asked for it before.
    blocking: RefCell<HashSet<String>>,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            entries: RefCell::default(),
            observers: RefCell::default(),
            is_queued: Cell::default(),
            steps: Cell::default(),
            started: Cell::new(Instant::now()),
            document: RefCell::default(),
            limit: Cell::new(LOADS),
            dropped: Cell::default(),
            loads: RefCell::default(),
            second: RefCell::default(),
            is_full: Cell::default(),
            events: RefCell::default(),
            interactions: events::Interactions::default(),
            largest_entries: RefCell::default(),
            largest: largest::Largest::default(),
            paints: Cell::default(),
            blocking: RefCell::default(),
        }
    }
}

impl Timeline {
    pub fn trace(&self, tracer: &mut Tracer) {
        for list in [&self.entries, &self.observers, &self.second, &self.events, &self.largest_entries] {
            list.borrow().iter().for_each(|value| tracer.value(*value));
        }
    }

    /// A document is in the window now.
    pub fn began(&self, address: String, load: Option<Box<Navigated>>) {
        if let Some(load) = &load {
            self.started.set(load.load.started);
        }
        *self.document.borrow_mut() = (address, load);
        self.reached(Step::Loading, self.time_of(Instant::now()));
    }

    /// The document before this one had this long to say goodbye.
    pub fn was_left(&self, before: Instant, after: Instant) {
        self.reached(Step::UnloadStart, self.time_of(before));
        self.reached(Step::UnloadEnd, self.time_of(after));
    }

    /// A moment as `performance.now()` had it.
    pub fn time_of(&self, at: Instant) -> f64 {
        // Coarse enough that it does not tell much about other pages.
        (at.saturating_duration_since(self.started.get()).as_micros() / 100) as f64 / 10.0
    }

    /// Only the first time counts, as documents can be opened again.
    pub fn reached(&self, step: Step, now: f64) {
        let mut steps = self.steps.get();
        if steps[step as usize] == 0.0 {
            steps[step as usize] = now.max(SOON);
            self.steps.set(steps);
        }
    }

    pub fn has_reached(&self, step: Step) -> bool {
        self.at(step) != 0.0
    }

    fn at(&self, step: Step) -> f64 {
        self.steps.get()[step as usize]
    }

    /// Something that a script of the window loaded.
    pub fn heard(&self, load: Load) {
        let mut loads = self.loads.borrow_mut();
        if load.has_news() && loads.len() < MOST {
            loads.push(load);
        }
    }

    /// Whether something was painted for the first time.
    pub fn has_new_paint(&self, window: &Window) -> bool {
        let count = self.paints.get();
        count < PAINTS.len() && window.view.painted()[count].is_some()
    }

    /// Whether there are loads that someone could want to hear of.
    pub fn has_news(&self, window: &Window) -> bool {
        let is_used = || window.platform.cache.borrow().iter().any(|(name, _)| *name == "performance");
        (!self.loads.borrow().is_empty() || window.view.has_loads())
            && (!self.observers.borrow().is_empty() || is_used())
    }
}

const PAINTS: [&str; 2] = ["first-paint", "first-contentful-paint"];

/// Makes entries for what was painted for the first time.
pub fn painted(cx: &mut Cx) {
    let window = cx.window();
    let timeline = &window.timeline;
    let painted = window.view.painted();
    for (name, at) in PAINTS.iter().zip(painted).skip(timeline.paints.get()) {
        let Some(at) = at else { return };
        timeline.paints.update(|count| count + 1);
        // What was only drawn to find out about pictures and fonts was not seen.
        let at = window.rendering.begun().map_or(at, |begun| at.max(begun));
        let entry = Entry::of_paint(name, timeline.time_of(at));
        if let Ok(object) = cx.create("PerformancePaintTiming", entry) {
            add(cx, object);
        }
    }
}

/// Makes entries for what was loaded since the last time.
pub fn collect(cx: &mut Cx) {
    let window = cx.window();
    let mut loads = window.timeline.loads.take();
    loads.extend(window.view.take_loads());
    loads.sort_by_key(|load| load.ended);
    for load in loads {
        if load.blocks_rendering {
            window.timeline.blocking.borrow_mut().insert(load.url.to_string());
        }
        if !load.is_told() {
            continue;
        }
        let entry = Entry::of_load(cx, load);
        let Ok(object) = cx.create("PerformanceResourceTiming", entry) else { return };
        tell(cx, object);
        add_load(cx, object);
    }
}

fn is_load(cx: &Cx, object: &Value) -> bool {
    cx.state_of::<Entry>(*object).is_some_and(|entry| entry.kind == Kind::Resource)
}

fn count_loads(cx: &Cx) -> usize {
    let window = cx.window();
    let entries = window.timeline.entries.borrow();
    entries.iter().filter(|entry| is_load(cx, entry)).count()
}

/// <https://w3c.github.io/resource-timing/#dfn-add-a-performanceresourcetiming-entry>
fn add_load(cx: &mut Cx, object: Value) {
    let window = cx.window();
    let timeline = &window.timeline;
    if !timeline.is_full.get() && count_loads(cx) < timeline.limit.get() {
        timeline.entries.borrow_mut().push(object);
        return;
    }
    if timeline.second.borrow().len() < MOST {
        timeline.second.borrow_mut().push(object);
    }
    if !timeline.is_full.replace(true) {
        cx.queue(Vec::new(), |cx, _| make_room(cx));
    }
}

/// Asks the page for room for loads, for as long as that helps:
/// <https://w3c.github.io/resource-timing/#dfn-fire-a-buffer-full-event>
fn make_room(cx: &mut Cx) {
    let window = cx.window();
    let timeline = &window.timeline;
    loop {
        let waiting = timeline.second.borrow().len();
        if waiting == 0 {
            break;
        }
        if count_loads(cx) >= timeline.limit.get()
            && let Ok(performance) = own(cx)
        {
            crate::dom::events::fire(cx, performance, "resourcetimingbufferfull", false, false);
        }
        let room = timeline.limit.get().saturating_sub(count_loads(cx));
        let mut second = timeline.second.borrow_mut();
        let fitting = room.min(second.len());
        timeline.entries.borrow_mut().extend(second.drain(..fitting));
        if second.len() >= waiting {
            timeline.dropped.set(timeline.dropped.get() + second.len());
            second.clear();
            break;
        }
    }
    timeline.is_full.set(false);
}

/// The document is loaded.
pub fn loaded(cx: &mut Cx) {
    if let Ok(entry) = navigation(cx) {
        tell(cx, entry);
    }
}

/// Something that a window has one of.
fn once(cx: &mut Cx, name: &'static str, make: impl FnOnce(&mut Cx) -> JsResult) -> JsResult {
    let platform = cx.window().platform.clone();
    let known = platform.cache.borrow().iter().find(|(known, _)| *known == name).map(|(_, value)| *value);
    if let Some(known) = known {
        return Ok(known);
    }
    let value = make(cx)?;
    platform.cache.borrow_mut().push((name, value));
    Ok(value)
}

/// The entry of the document, which there is from the start.
fn navigation(cx: &mut Cx) -> JsResult {
    once(cx, "document entry", |cx| {
        let name = cx.window().timeline.document.borrow().0.clone();
        cx.create("PerformanceNavigationTiming", Entry::of_document(name))
    })
}

/// Adds a mark or measure.
fn add(cx: &mut Cx, object: Value) {
    let window = cx.window();
    if window.timeline.entries.borrow().len() < MOST {
        window.timeline.entries.borrow_mut().push(object);
    }
    tell(cx, object);
}

/// Tells of an event, and keeps it if it was slow.
fn add_event(cx: &mut Cx, object: Value, is_slow: bool) {
    let window = cx.window();
    let mut events = window.timeline.events.borrow_mut();
    if is_slow && events.len() < EVENTS {
        events.push(object);
    }
    drop(events);
    tell(cx, object);
}

fn add_largest(cx: &mut Cx, object: Value) {
    let window = cx.window();
    let mut entries = window.timeline.largest_entries.borrow_mut();
    if entries.len() < EVENTS {
        entries.push(object);
    }
    drop(entries);
    tell(cx, object);
}

/// A node that an entry is about, unless it left the document since then, that
/// is gone or it is in a shadow tree: <https://w3c.github.io/element-timing/#get-an-element>
fn node_in_document(cx: &mut Cx, node: Option<NodeId>) -> JsResult {
    let window = cx.window();
    let root = window.document.get();
    let is_there = |node: &NodeId| {
        if !crate::html::navigation::is_active(&window) {
            return false;
        }
        let document = cx.world.document.borrow();
        document.is_connected(*node) && document.root_of(*node) == root
    };
    match node.filter(is_there) {
        Some(node) => cx.wrap(node),
        None => Ok(Value::Null),
    }
}

/// An object with what all entries have and these attributes.
fn to_json(cx: &mut Cx, names: &[&str]) -> JsResult {
    entries::to_json(cx, &[entries::OWN, names])
}

/// <https://w3c.github.io/performance-timeline/#dfn-queue-a-performanceentry>
fn tell(cx: &mut Cx, object: Value) {
    let window = cx.window();
    let mut is_wanted = false;
    for observer in window.timeline.observers.borrow().iter() {
        is_wanted |= observer::offer(cx, *observer, object);
    }
    if is_wanted {
        observer::queue(cx);
    }
}

/// Those of a kind and name, by the time that they began.
fn select(cx: &mut Cx, entries: &[Value], name: Option<&str>, kind: Option<&str>) -> Value {
    let is_wanted = |entry: &Entry| {
        name.is_none_or(|name| entry.name() == name) && kind.is_none_or(|kind| entry.kind.name() == kind)
    };
    let mut found: Vec<(f64, Value)> = entries
        .iter()
        .filter_map(|object| Some((cx.state_of::<Entry>(*object)?, *object)))
        .filter(|(entry, _)| is_wanted(entry))
        .map(|(entry, object)| (entry.start, object))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    cx.vm.new_array(found.into_iter().map(|(_, object)| object).collect()).into()
}

fn all(cx: &mut Cx) -> JsResult<Vec<Value>> {
    collect(cx);
    let mut all = Vec::new();
    if !cx.world.is_worker() {
        all.push(navigation(cx)?);
    }
    all.extend(cx.window().timeline.entries.borrow().iter());
    Ok(all)
}

/// The arguments of `getEntries`, which are all optional.
fn filter(cx: &mut Cx) -> JsResult<[Option<String>; 2]> {
    let options = cx.dict(0)?;
    Ok([cx.member_string(options, "name")?, cx.member_string(options, "entryType")?])
}

/// `performance`
pub fn own(cx: &mut Cx) -> JsResult {
    once(cx, "performance", |cx| cx.create("Performance", ()))
}

/// The time of `performance.now() === 0` on the clock of the system.
fn origin(cx: &mut Cx) -> f64 {
    let made = |cx: &mut Cx| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let elapsed = cx.window().timeline.started.get().elapsed().as_secs_f64() * 1000.0;
        Ok((((now - elapsed) * 10.0).floor() / 10.0).into())
    };
    once(cx, "timeOrigin", made).ok().and_then(|origin| origin.as_number()).unwrap_or(0.0)
}

/// Forgets marks or measures, all or those with one name.
fn clear(cx: &mut Cx, kind: Kind) -> JsResult {
    let name = if cx.has(0) { Some(cx.string(0)?) } else { None };
    let window = cx.window();
    let is_kept = |object: &Value| {
        cx.state_of::<Entry>(*object)
            .is_none_or(|entry| entry.kind != kind || name.as_ref().is_some_and(|name| entry.name() != *name))
    };
    window.timeline.entries.borrow_mut().retain(is_kept);
    Ok(Value::Undefined)
}

pub const PERFORMANCE: Interface = interface("Performance").everywhere().extends("EventTarget").members(&[
    Method("now", 0, |cx| Ok(cx.window().now().into())),
    Get("timeOrigin", |cx| Ok(origin(cx).into())),
    InWindows(&Get("timing", |cx| {
        let start = origin(cx);
        cx.cached("timing", |cx| cx.create("PerformanceTiming", entries::Timing(start)))
    })),
    InWindows(&Get("eventCounts", |cx| {
        cx.cached("eventCounts", |cx| cx.create("EventCounts", events::Counts))
    })),
    InWindows(&Get("interactionCount", |cx| Ok(events::interactions(cx).into()))),
    InWindows(&Get("navigation", |cx| cx.cached("navigation", |cx| cx.create("PerformanceNavigation", ())))),
    Method("toJSON", 0, |cx| {
        let object = cx.vm.new_object();
        let origin = origin(cx);
        cx.put(object, "timeOrigin", origin.into());
        if !cx.world.is_worker() {
            for name in ["timing", "navigation"] {
                let (own, part) = (cx.vm.key("toJSON"), cx.vm.key(name));
                let value = cx.vm.get_value(cx.this, part)?;
                let method = cx.vm.get_value(value, own)?;
                let value = cx.vm.call(method, value, &[])?;
                cx.put(object, name, value);
            }
        }
        Ok(object.into())
    }),
    Method("mark", 1, |cx| {
        let mark = Entry::mark(cx)?;
        let object = cx.create("PerformanceMark", mark)?;
        add(cx, object);
        Ok(object)
    }),
    Method("measure", 1, |cx| {
        let measure = Entry::measure(cx)?;
        let object = cx.create("PerformanceMeasure", measure)?;
        add(cx, object);
        Ok(object)
    }),
    Method("clearMarks", 0, |cx| clear(cx, Kind::Mark)),
    Method("clearMeasures", 0, |cx| clear(cx, Kind::Measure)),
    Method("clearResourceTimings", 0, |cx| {
        collect(cx);
        let window = cx.window();
        window.timeline.entries.borrow_mut().retain(|object| !is_load(cx, object));
        Ok(Value::Undefined)
    }),
    Method("setResourceTimingBufferSize", 1, |cx| {
        collect(cx);
        let limit = cx.ulong(0)? as usize;
        cx.window().timeline.limit.set(limit.min(MOST));
        Ok(Value::Undefined)
    }),
    Method("getEntries", 0, |cx| {
        let [name, kind] = filter(cx)?;
        let all = all(cx)?;
        Ok(select(cx, &all, name.as_deref(), kind.as_deref()))
    }),
    Method("getEntriesByType", 1, |cx| {
        let (kind, all) = (cx.string(0)?, all(cx)?);
        Ok(select(cx, &all, None, Some(&kind)))
    }),
    Method("getEntriesByName", 1, |cx| {
        let (name, kind) = (cx.string(0)?, if cx.has(1) { Some(cx.string(1)?) } else { None });
        let all = all(cx)?;
        Ok(select(cx, &all, Some(&name), kind.as_deref()))
    }),
    Handler("onresourcetimingbufferfull"),
]);

/// `performance.navigation.type`
fn kind(cx: &Cx) -> f64 {
    match entries::revisit(cx) {
        Revisit::No => 0.0,
        Revisit::Reload => 1.0,
        Revisit::History => 2.0,
    }
}

pub const PERFORMANCE_NAVIGATION: Interface = interface("PerformanceNavigation").members(&[
    Const("TYPE_NAVIGATE", 0.0),
    Const("TYPE_RELOAD", 1.0),
    Const("TYPE_BACK_FORWARD", 2.0),
    Const("TYPE_RESERVED", 255.0),
    Get("type", |cx| Ok(kind(cx).into())),
    Get("redirectCount", |cx| Ok(entries::redirects(cx).into())),
    Method("toJSON", 0, |cx| {
        let object = cx.vm.new_object();
        let (kind, redirects) = (kind(cx), entries::redirects(cx));
        cx.put(object, "type", kind.into());
        cx.put(object, "redirectCount", redirects.into());
        Ok(object.into())
    }),
]);
