//! <https://drafts.csswg.org/resize-observer/> and
//! <https://w3c.github.io/IntersectionObserver/>

use super::geometry::new_rect;
use super::media::Query;
use super::view::{style, union, unzoomed};
use crate::embedder::Rect;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, Platform, State, interface};
use crate::world::World;
use spook_dom::NodeId;
use spook_js::{JsResult, ObjectId, Tracer, Value, Vm};
use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

type Known = RefCell<Vec<(ObjectId, Weak<Platform>)>>;

/// Objects that hear of changes to layout. They stay for as long as they have
/// something to tell someone, even if no script holds them: queries with their
/// window, and observers with what they look at.
#[derive(Default)]
pub struct Watchers {
    queries: Known,
    observers: Known,
    /// Who looks at a node, while the collector runs.
    watched: RefCell<HashMap<NodeId, Vec<ObjectId>>>,
}

fn state<T: State>(platform: &Platform) -> Option<Rc<T>> {
    let state: Rc<dyn Any> = platform.state.clone();
    state.downcast().ok()
}

impl Watchers {
    fn add(list: &Known, vm: &Vm, world: &World, object: Value) {
        if let (Some(id), Some(platform)) = (object.as_object(), world.platform(vm, object)) {
            list.borrow_mut().push((id, Rc::downgrade(&platform)));
        }
    }

    pub fn add_query(&self, vm: &Vm, object: Value) {
        if let Some(platform) = vm.host_object_data::<Platform>(object) {
            Self::add(&self.queries, vm, &platform.world, object);
        }
    }

    pub fn queries(&self) -> Vec<Value> {
        self.queries.borrow().iter().map(|(id, _)| (*id).into()).collect()
    }

    /// Whether scripts may hear of it when the view changes.
    pub fn is_any(&self) -> bool {
        let is_alive = |list: &Known| list.borrow().iter().any(|(_, platform)| platform.strong_count() > 0);
        is_alive(&self.queries) || is_alive(&self.observers)
    }

    /// Marks the queries of a window that have listeners.
    pub fn trace_queries(&self, realm: u32, tracer: &mut Tracer) {
        for (id, platform) in self.queries.borrow().iter() {
            let Some(platform) = platform.upgrade() else { continue };
            let is_own = state::<Query>(&platform).is_some_and(|query| query.realm == realm);
            if is_own && !platform.listeners.borrow().is_empty() {
                tracer.object(*id);
            }
        }
    }

    /// Has to come before any call of [`Self::trace_node`].
    pub fn start_tracing(&self) {
        let mut watched = self.watched.borrow_mut();
        watched.clear();
        for (id, platform) in self.observers.borrow().iter() {
            let targets = platform.upgrade().map(|platform| targets(&platform));
            targets.into_iter().flatten().for_each(|node| watched.entry(node).or_default().push(*id));
        }
    }

    /// Marks all that look at anything.
    pub fn trace_all(&self, tracer: &mut Tracer) {
        for (id, platform) in self.observers.borrow().iter() {
            if platform.upgrade().is_some_and(|platform| !targets(&platform).is_empty()) {
                tracer.object(*id);
            }
        }
    }

    pub fn trace_node(&self, node: NodeId, tracer: &mut Tracer) {
        let watched = self.watched.borrow();
        watched.get(&node).into_iter().flatten().for_each(|observer| tracer.object(*observer));
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.watched.take();
        for list in [&self.queries, &self.observers] {
            list.borrow_mut().retain(|(id, _)| is_live(*id));
        }
    }

    pub fn has_observers(&self) -> bool {
        self.observers.borrow().iter().any(|(_, p)| p.upgrade().is_some_and(|p| !targets(&p).is_empty()))
    }

    fn all(&self) -> Vec<Value> {
        self.observers.borrow().iter().map(|(id, _)| (*id).into()).collect()
    }
}

fn targets(platform: &Platform) -> Vec<NodeId> {
    if let Some(observer) = state::<Resize>(platform) {
        return observer.targets.borrow().iter().map(|t| t.node).collect();
    }
    let observer = state::<Intersection>(platform);
    observer.map_or_else(Vec::new, |o| o.targets.borrow().iter().map(|t| t.node).collect())
}

/// Looks at all targets once layout is up to date.
pub fn run(cx: &mut Cx) {
    resize(cx);
    for observer in cx.world.watchers.all() {
        if let Some(state) = cx.state_of::<Intersection>(observer) {
            let realm = cx.vm.realm_of(state.callback).unwrap_or(0);
            cx.in_realm(realm, |cx| intersect(cx, observer));
        }
    }
}

/// The layout and scroll positions in which a box was looked at, and those of the
/// observer's window. While these stay the same there is nothing new to find.
type Seen = [[u64; 2]; 3];

fn seen_now(cx: &Cx, node: NodeId) -> Seen {
    let (own, view) = (cx.view(), cx.view_of(node));
    [own.layout_number(), view.layout_number(), [own.device_pixel_ratio().to_bits(), 0]]
}

// Sizes.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Content,
    Border,
    DevicePixels,
}

#[derive(Clone, Copy)]
struct ResizeTarget {
    node: NodeId,
    part: Part,
    last: [f64; 2],
    /// When it still had that size.
    seen: Option<Seen>,
}

struct Resize {
    callback: Value,
    targets: RefCell<Vec<ResizeTarget>>,
}

impl State for Resize {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.callback);
    }
}

struct ResizeEntry {
    target: Value,
    rect: Value,
    /// The border box, content box, and that in device pixels.
    sizes: [Value; 3],
}

impl State for ResizeEntry {
    fn trace(&self, tracer: &mut Tracer) {
        [self.target, self.rect].iter().chain(&self.sizes).for_each(|v| tracer.value(*v));
    }
}

struct Size([f64; 2]);
impl State for Size {}

pub const RESIZE_OBSERVER: Interface = interface("ResizeObserver")
    .constructor(1, |cx| {
        let callback = cx.function(0)?;
        let observer = cx.construct(Resize { callback, targets: RefCell::default() })?;
        Watchers::add(&cx.world.watchers.observers, cx.vm, &cx.world, observer);
        Ok(observer)
    })
    .members(&[
        Method("observe", 1, |cx| {
            let (node, options) = (element_argument(cx)?, cx.dict(1)?);
            let part = match cx.member_string(options, "box")?.as_deref() {
                None | Some("content-box") => Part::Content,
                Some("border-box") => Part::Border,
                Some("device-pixel-content-box") => Part::DevicePixels,
                Some(_) => return cx.type_error("There is no such box"),
            };
            let state = cx.state::<Resize>()?;
            let mut targets = state.targets.borrow_mut();
            targets.retain(|t| t.node != node);
            // Whatever the first size is, it is news unless it is nothing.
            targets.push(ResizeTarget { node, part, last: [0.0; 2], seen: None });
            cx.world.embedder.wake_for_frame();
            Ok(Value::Undefined)
        }),
        Method("unobserve", 1, |cx| {
            let node = element_argument(cx)?;
            cx.state::<Resize>()?.targets.borrow_mut().retain(|t| t.node != node);
            Ok(Value::Undefined)
        }),
        Method("disconnect", 0, |cx| {
            cx.state::<Resize>()?.targets.borrow_mut().clear();
            Ok(Value::Undefined)
        }),
    ]);

pub const RESIZE_ENTRY: Interface = interface("ResizeObserverEntry").members(&[
    Get("target", |cx| Ok(cx.state::<ResizeEntry>()?.target)),
    Get("contentRect", |cx| Ok(cx.state::<ResizeEntry>()?.rect)),
    Get("borderBoxSize", |cx| Ok(cx.state::<ResizeEntry>()?.sizes[0])),
    Get("contentBoxSize", |cx| Ok(cx.state::<ResizeEntry>()?.sizes[1])),
    Get("devicePixelContentBoxSize", |cx| Ok(cx.state::<ResizeEntry>()?.sizes[2])),
]);

pub const RESIZE_SIZE: Interface = interface("ResizeObserverSize").members(&[
    Get("inlineSize", |cx| Ok(cx.state::<Size>()?.0[0].into())),
    Get("blockSize", |cx| Ok(cx.state::<Size>()?.0[1].into())),
]);

fn element_argument(cx: &mut Cx) -> JsResult<NodeId> {
    let value = cx.arg(0);
    match cx.node_of(value).filter(|_| cx.is(value, "Element")) {
        Some(node) => Ok(node),
        None => cx.type_error("The argument is not an Element"),
    }
}

/// The border box's size, and the content box from the padding edge.
fn measure(cx: &Cx, node: NodeId) -> ([f64; 2], Rect) {
    let boxes = if crate::html::is_shown(cx, node) { cx.view_of(node).boxes(node) } else { Vec::new() };
    if boxes.is_empty() {
        return Default::default();
    }
    let outer = unzoomed(cx, node, union(&boxes));
    let border = [outer.width, outer.height];
    let is_svg = cx
        .world
        .document
        .borrow()
        .element(node)
        .is_some_and(|e| e.namespace == spook_dom::Namespace::Svg && e.name != "svg");
    if is_svg {
        return (border, Rect { x: 0.0, y: 0.0, ..outer });
    }
    if style(cx, node, "display") == "inline" && crate::html::html_name(cx, node) != "img" {
        return Default::default();
    }
    let zoom = cx.view_of(node).zoom(node);
    let [top, right, bottom, left] = cx.view_of(node).borders(node).map(|side| side / zoom);
    let padding = ["padding-top", "padding-right", "padding-bottom", "padding-left"]
        .map(|name| style(cx, node, name).trim_end_matches("px").parse::<f64>().unwrap_or(0.0));
    let content = Rect {
        x: padding[3],
        y: padding[0],
        width: (outer.width - left - right - padding[1] - padding[3]).max(0.0),
        height: (outer.height - top - bottom - padding[0] - padding[2]).max(0.0),
    };
    (border, content)
}

/// The size of the content box of an element that has one, before transforms.
pub fn content_size(cx: &Cx, node: NodeId) -> [f64; 2] {
    let number = |name: &str| style(cx, node, name).trim_end_matches("px").parse::<f64>().unwrap_or(0.0);
    let is_border_box = style(cx, node, "box-sizing") == "border-box";
    [("width", ["left", "right"]), ("height", ["top", "bottom"])].map(|(name, sides)| {
        let around =
            |side: &str| number(&format!("padding-{side}")) + number(&format!("border-{side}-width"));
        let extra: f64 = if is_border_box { sides.into_iter().map(around).sum() } else { 0.0 };
        (number(name) - extra).max(0.0)
    })
}

fn size_for(cx: &Cx, node: NodeId, part: Part) -> [f64; 2] {
    let (border, content) = measure(cx, node);
    match part {
        Part::Border => border,
        Part::Content => [content.width, content.height],
        Part::DevicePixels => in_pixels(cx, node, content),
    }
}

fn in_pixels(cx: &Cx, node: NodeId, content: Rect) -> [f64; 2] {
    let ratio = cx.view().device_pixel_ratio() * cx.view_of(node).zoom(node);
    [(content.width * ratio).round(), (content.height * ratio).round()]
}

/// <https://drafts.csswg.org/resize-observer/#html-event-loop>
fn resize(cx: &mut Cx) {
    // Each round only looks at what is deeper than in the round before, so
    // this ends.
    let mut above = 0;
    loop {
        let mut shallowest = usize::MAX;
        let mut skipped = false;
        let mut news: Vec<(Value, Vec<ResizeTarget>)> = Vec::new();
        for observer in cx.world.watchers.all() {
            let Some(state) = cx.state_of::<Resize>(observer) else { continue };
            state.targets.borrow_mut().retain(|t| cx.world.document.borrow().contains(t.node));
            let mut changed = Vec::new();
            for target in state.targets.borrow_mut().iter_mut() {
                let now = Some(seen_now(cx, target.node));
                if target.seen == now {
                    continue;
                }
                let size = size_for(cx, target.node, target.part);
                if size == target.last {
                    target.seen = now;
                    continue;
                }
                let depth = 1 + cx.world.document.borrow().ancestors(target.node).count();
                if depth > above {
                    shallowest = shallowest.min(depth);
                    changed.push(ResizeTarget { last: size, ..*target });
                } else {
                    skipped = true;
                }
            }
            if !changed.is_empty() {
                news.push((observer, changed));
            }
        }
        if news.is_empty() {
            if skipped {
                let text = "ResizeObserver loop completed with undelivered notifications.";
                crate::html::error::report_text(cx, text);
                cx.world.embedder.wake_for_frame();
            }
            return;
        }
        above = shallowest;
        cx.hold(&news.iter().map(|(observer, _)| *observer).collect::<Vec<_>>());
        for (observer, changed) in news {
            let Some(state) = cx.state_of::<Resize>(observer) else { continue };
            let mut entries = Vec::new();
            for target in changed {
                if let Some(known) = state.targets.borrow_mut().iter_mut().find(|t| t.node == target.node) {
                    known.last = target.last;
                }
                entries.extend(resize_entry(cx, target.node));
            }
            let entries = cx.vm.new_array(entries).into();
            cx.call_back(state.callback, observer, &[entries, observer]);
        }
    }
}

fn resize_entry(cx: &mut Cx, node: NodeId) -> JsResult {
    let (border, content) = measure(cx, node);
    let mut sizes = [Value::Undefined; 3];
    let all = [border, [content.width, content.height], in_pixels(cx, node, content)];
    for (value, size) in sizes.iter_mut().zip(all) {
        let size = cx.create("ResizeObserverSize", Size(size))?;
        *value = cx.vm.new_array(vec![size]).into();
    }
    let (target, rect) = (cx.wrap(node)?, new_rect(cx, content)?);
    cx.create("ResizeObserverEntry", ResizeEntry { target, rect, sizes })
}

// Intersections.

struct IntersectionTarget {
    node: NodeId,
    /// The threshold it was at, and whether it was inside. `None` at first.
    last: Option<(usize, bool)>,
    seen: Option<Seen>,
}

struct Intersection {
    callback: Value,
    root: Value,
    /// Top, right, bottom and left; true for percentages.
    margin: [(f64, bool); 4],
    thresholds: Vec<f64>,
    targets: RefCell<Vec<IntersectionTarget>>,
    entries: RefCell<Vec<Value>>,
}

impl State for Intersection {
    fn trace(&self, tracer: &mut Tracer) {
        [self.callback, self.root].iter().for_each(|v| tracer.value(*v));
        self.entries.borrow().iter().for_each(|v| tracer.value(*v));
    }
}

struct IntersectionEntry {
    time: f64,
    target: Value,
    /// The root, the target and what they share.
    rects: [Value; 3],
    is_inside: bool,
    ratio: f64,
}

impl State for IntersectionEntry {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.target);
        self.rects.iter().for_each(|v| tracer.value(*v));
    }
}

/// <https://w3c.github.io/IntersectionObserver/#parse-a-margin>
fn parse_margin(text: &str) -> Option<[(f64, bool); 4]> {
    let mut values = Vec::new();
    for part in text.split_ascii_whitespace() {
        let (number, is_percent) = match (part.strip_suffix("px"), part.strip_suffix('%')) {
            (Some(number), _) => (number, false),
            (_, Some(number)) => (number, true),
            _ if part == "0" => (part, false),
            _ => return None,
        };
        values.push((number.parse::<f64>().ok().filter(|n| n.is_finite())?, is_percent));
    }
    Some(match values[..] {
        [] => [(0.0, false); 4],
        [all] => [all; 4],
        [y, x] => [y, x, y, x],
        [top, x, bottom] => [top, x, bottom, x],
        [top, right, bottom, left] => [top, right, bottom, left],
        _ => return None,
    })
}

pub const INTERSECTION_OBSERVER: Interface = interface("IntersectionObserver")
    .constructor(1, |cx| {
        let (callback, options) = (cx.function(0)?, cx.dict(1)?);
        let root = cx.member(options, "root")?.unwrap_or(Value::Null);
        if root != Value::Null && !cx.is(root, "Element") && !cx.is(root, "Document") {
            return cx.type_error("The root is not an Element or Document");
        }
        let margin = cx.member_string(options, "rootMargin")?.unwrap_or_default();
        let Some(margin) = parse_margin(&margin) else {
            return cx.throw("SyntaxError", "The margin is not made of pixels or percentages");
        };
        let mut thresholds = Vec::new();
        match cx.member(options, "threshold")? {
            Some(list @ Value::Object(_)) => {
                for value in cx.vm.values_of(list)? {
                    thresholds.push(cx.finite(value)?);
                }
            }
            Some(one) => thresholds.push(cx.finite(one)?),
            None => {}
        }
        if thresholds.iter().any(|t| !(0.0..=1.0).contains(t)) {
            let error = cx.vm.new_error_named("RangeError", "A threshold is not between 0 and 1");
            return Err(spook_js::Error::Exception(error.into()));
        }
        if thresholds.is_empty() {
            thresholds.push(0.0);
        }
        thresholds.sort_by(f64::total_cmp);
        let (targets, entries) = (RefCell::default(), RefCell::default());
        let observer = cx.construct(Intersection { callback, root, margin, thresholds, targets, entries })?;
        Watchers::add(&cx.world.watchers.observers, cx.vm, &cx.world, observer);
        Ok(observer)
    })
    .members(&[
        Get("root", |cx| Ok(cx.state::<Intersection>()?.root)),
        Get("rootMargin", |cx| {
            let margin = cx.state::<Intersection>()?.margin;
            let text = margin.map(|(n, is_percent)| format!("{n}{}", if is_percent { "%" } else { "px" }));
            cx.new_string(&text.join(" "))
        }),
        Get("scrollMargin", |cx| cx.new_string("0px 0px 0px 0px")),
        Get("thresholds", |cx| {
            cx.cached("thresholds", |cx| {
                let list = cx.state::<Intersection>()?.thresholds.iter().map(|t| (*t).into()).collect();
                Ok(cx.vm.new_array(list).into())
            })
        }),
        Method("observe", 1, |cx| {
            let (node, state) = (element_argument(cx)?, cx.state::<Intersection>()?);
            let mut targets = state.targets.borrow_mut();
            if !targets.iter().any(|t| t.node == node) {
                targets.push(IntersectionTarget { node, last: None, seen: None });
                cx.world.embedder.wake_for_frame();
            }
            Ok(Value::Undefined)
        }),
        Method("unobserve", 1, |cx| {
            let node = element_argument(cx)?;
            cx.state::<Intersection>()?.targets.borrow_mut().retain(|t| t.node != node);
            Ok(Value::Undefined)
        }),
        Method("disconnect", 0, |cx| {
            cx.state::<Intersection>()?.targets.borrow_mut().clear();
            Ok(Value::Undefined)
        }),
        Method("takeRecords", 0, |cx| {
            let entries = cx.state::<Intersection>()?.entries.take();
            Ok(cx.vm.new_array(entries).into())
        }),
    ]);

pub const INTERSECTION_ENTRY: Interface = interface("IntersectionObserverEntry").members(&[
    Get("time", |cx| Ok(cx.state::<IntersectionEntry>()?.time.into())),
    Get("rootBounds", |cx| Ok(cx.state::<IntersectionEntry>()?.rects[0])),
    Get("boundingClientRect", |cx| Ok(cx.state::<IntersectionEntry>()?.rects[1])),
    Get("intersectionRect", |cx| Ok(cx.state::<IntersectionEntry>()?.rects[2])),
    Get("isIntersecting", |cx| Ok(cx.state::<IntersectionEntry>()?.is_inside.into())),
    Get("intersectionRatio", |cx| Ok(cx.state::<IntersectionEntry>()?.ratio.into())),
    Get("target", |cx| Ok(cx.state::<IntersectionEntry>()?.target)),
]);

/// What two boxes share. They may only touch.
fn shared(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (right, bottom) = ((a.x + a.width).min(b.x + b.width), (a.y + a.height).min(b.y + b.height));
    (right >= x && bottom >= y).then_some(Rect { x, y, width: right - x, height: bottom - y })
}

fn padding_box(cx: &Cx, node: NodeId) -> Rect {
    let outer = union(&cx.view_of(node).boxes(node));
    let [top, right, bottom, left] = cx.view_of(node).borders(node);
    Rect {
        x: outer.x + left,
        y: outer.y + top,
        width: outer.width - left - right,
        height: outer.height - top - bottom,
    }
}

/// Whether a box is less than `margin` away from where the user would see it.
pub fn is_near(cx: &Cx, node: NodeId, margin: f64) -> bool {
    let boxes = if crate::html::is_shown(cx, node) { cx.view_of(node).boxes(node) } else { Vec::new() };
    if boxes.is_empty() {
        return false;
    }
    let wider = |rect: Rect| Rect {
        x: rect.x - margin,
        y: rect.y - margin,
        width: rect.width + 2.0 * margin,
        height: rect.height + 2.0 * margin,
    };
    let [width, height] = cx.view_of(node).viewport();
    let view = wider(Rect { x: 0.0, y: 0.0, width, height });
    // What is around it can only hide more, and takes longer to look at.
    if shared(union(&boxes), view).is_none() {
        return false;
    }
    let around: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document.ancestors(node).filter(|n| document.element(*n).is_some()).collect()
    };
    let mut seen = Some(union(&boxes));
    for around in around {
        let Some(rect) = seen else { return false };
        let overflow = style(cx, around, "overflow-x");
        if crate::window::scrolls_page(cx, around) || matches!(overflow.as_str(), "visible" | "") {
            continue;
        }
        let area = padding_box(cx, around);
        // What is cut off for good cannot come closer.
        let scrolls = matches!(overflow.as_str(), "auto" | "scroll" | "hidden");
        seen = shared(rect, if scrolls { wider(area) } else { area });
    }
    if seen.and_then(|rect| shared(rect, view)).is_none() {
        return false;
    }
    // The frame that it is in has to be there, too.
    let container = cx.world.window_for(node).and_then(|window| window.navigable.container);
    container.is_none_or(|container| is_near(cx, container, margin))
}

/// <https://w3c.github.io/IntersectionObserver/#update-intersection-observations-algo>
fn intersect(cx: &mut Cx, observer: Value) {
    let Some(state) = cx.state_of::<Intersection>(observer) else { return };
    let mut nodes = Vec::new();
    state.targets.borrow_mut().retain_mut(|target| {
        let is_there = cx.world.document.borrow().contains(target.node);
        let now = Some(seen_now(cx, target.node));
        if is_there && target.seen != now {
            target.seen = now;
            nodes.push(target.node);
        }
        is_there
    });
    if nodes.is_empty() {
        return;
    }
    let root = cx.node_of(state.root).filter(|_| cx.is(state.root, "Element"));
    let mut bounds = match root {
        Some(root) => padding_box(cx, root),
        None => {
            // What is in a frame shows in that.
            let [width, height] = cx.view_of(nodes[0]).viewport();
            Rect { x: 0.0, y: 0.0, width, height }
        }
    };
    let margin = |side: usize, of: f64| {
        let (n, is_percent) = state.margin[side];
        let zoom = || root.map_or(1.0, |root| cx.view_of(root).zoom(root));
        if is_percent { n / 100.0 * of } else { n * zoom() }
    };
    let [top, bottom] = [0, 2].map(|side| margin(side, bounds.height));
    let [right, left] = [1, 3].map(|side| margin(side, bounds.width));
    bounds.x -= left;
    bounds.y -= top;
    bounds.width = (bounds.width + left + right).max(0.0);
    bounds.height = (bounds.height + top + bottom).max(0.0);
    for node in nodes {
        let boxes = if crate::html::is_shown(cx, node) { cx.view_of(node).boxes(node) } else { Vec::new() };
        let target = union(&boxes);
        let ancestors: Vec<NodeId> = {
            let document = cx.world.document.borrow();
            document.ancestors(node).filter(|n| document.element(*n).is_some()).collect()
        };
        let mut seen = (!boxes.is_empty()).then_some(target);
        if root.is_some_and(|root| !ancestors.contains(&root)) {
            seen = None;
        }
        // What is around it may hide some of it.
        for around in ancestors.into_iter().take_while(|n| Some(*n) != root) {
            let Some(rect) = seen else { break };
            if !crate::window::scrolls_page(cx, around)
                && !matches!(style(cx, around, "overflow-x").as_str(), "visible" | "")
                && crate::html::html_name(cx, around) != "body"
            {
                seen = shared(rect, padding_box(cx, around));
            }
        }
        let seen = seen.and_then(|rect| shared(rect, bounds));
        let is_inside = seen.is_some();
        let seen = seen.unwrap_or_default();
        let area = target.width * target.height;
        let ratio = match is_inside {
            true if area > 0.0 => (seen.width * seen.height / area).min(1.0),
            inside => f64::from(inside),
        };
        let at = if is_inside {
            state.thresholds.iter().position(|t| *t > ratio).unwrap_or(state.thresholds.len())
        } else {
            0
        };
        let last = {
            let mut targets = state.targets.borrow_mut();
            let Some(known) = targets.iter_mut().find(|t| t.node == node) else { continue };
            known.last.replace((at, is_inside))
        };
        if last == Some((at, is_inside)) {
            continue;
        }
        let time = cx.window().now();
        let made = (|| {
            let rects = [new_rect(cx, bounds)?, new_rect(cx, target)?, new_rect(cx, seen)?];
            let target = cx.wrap(node)?;
            cx.create(
                "IntersectionObserverEntry",
                IntersectionEntry { time, target, rects, is_inside, ratio },
            )
        })();
        if let Ok(entry) = made {
            if state.entries.borrow().is_empty() {
                cx.queue(vec![observer], notify);
            }
            state.entries.borrow_mut().push(entry);
        }
    }
}

fn notify(cx: &mut Cx, values: &[Value]) {
    let observer = values[0];
    let Some(state) = cx.state_of::<Intersection>(observer) else { return };
    let entries = state.entries.take();
    if !entries.is_empty() {
        let entries = cx.vm.new_array(entries).into();
        cx.call_back(state.callback, observer, &[entries, observer]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins_repeat_like_in_css() {
        assert_eq!(parse_margin("1px 10%"), Some([(1.0, false), (10.0, true), (1.0, false), (10.0, true)]));
        assert_eq!(parse_margin(""), Some([(0.0, false); 4]));
        assert_eq!(parse_margin("1em"), None);
        assert_eq!(parse_margin("1px 1px 1px 1px 1px"), None);
    }
}
