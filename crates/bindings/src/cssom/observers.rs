//! <https://drafts.csswg.org/resize-observer/> and
//! <https://w3c.github.io/IntersectionObserver/>

use super::geometry::new_rect;
use super::media::Query;
use super::view::{style, union, unzoomed};
use crate::embedder::Rect;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, Platform, State, interface};
use crate::window::Window;
use crate::world::World;
use spook_css::scroll::ObserverMargin;
use spook_css::{Display, Edges, Overflow, Position};
use spook_dom::NodeId;
use spook_js::{JsResult, ObjectId, Tracer, Value, Vm};
use std::any::Any;
use std::cell::{Cell, RefCell};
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
    /// How often a box was measured to see whether its size changed.
    pub measured: Cell<u32>,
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

/// Looks at intersections once layout and focus are up to date.
pub fn intersections(cx: &mut Cx) {
    for observer in cx.world.watchers.all() {
        if let Some(state) = cx.state_of::<Intersection>(observer) {
            let realm = cx.vm.realm_of(state.callback).unwrap_or(0);
            cx.in_realm(realm, |cx| intersect(cx, observer));
        }
    }
}

/// The layout in which a box was measured, that of the observer's window, and what
/// else its size may depend on. While these stay the same there is nothing new to
/// find. Scrolling and transforms do not change the sizes of boxes, so that long
/// lists do not measure all of their rows for each frame that they scroll.
type Seen = [u64; 4];

fn seen_now(cx: &Cx, node: NodeId) -> Seen {
    let (own, view) = (cx.view(), cx.view_of(node));
    let [layout, moves] = view.layout_number();
    let moves = if is_svg_shape(cx, node) { moves } else { 0 };
    [own.layout_number()[0], layout, own.device_pixel_ratio().to_bits(), moves]
}

// Sizes.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Border,
    Content,
    DevicePixels,
}

#[derive(Clone, Copy)]
struct ResizeTarget {
    node: NodeId,
    part: Part,
    /// What was told last, which no box is as large as at first.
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
            // Whatever the first size is, it is news, also if it is nothing.
            targets.push(ResizeTarget { node, part, last: [-1.0; 2], seen: None });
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

/// Whether an element is in a picture, where transforms count for the size of
/// what is around them.
fn is_svg_shape(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    document.element(node).is_some_and(|e| e.namespace == spook_dom::Namespace::Svg && e.name != "svg")
}

/// The border box's size, and the content box from the padding edge.
fn measure(cx: &Cx, node: NodeId) -> ([f64; 2], Rect) {
    let view = cx.view_of(node);
    let boxes = if crate::html::is_shown(cx, node) { view.plain_boxes(node) } else { Vec::new() };
    if boxes.is_empty() {
        return Default::default();
    }
    if is_svg_shape(cx, node) {
        let bounds = view.svg_bounds(node, false);
        return ([bounds.width, bounds.height], Rect { x: 0.0, y: 0.0, ..bounds });
    }
    let outer = unzoomed(cx, node, union(&boxes));
    let border = [outer.width, outer.height];
    if style(cx, node, "display") == "inline" && crate::html::html_name(cx, node) != "img" {
        return Default::default();
    }
    let zoom = view.zoom(node);
    let [top, right, bottom, left] = view.borders(node).map(|side| side / zoom);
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

/// The sizes of the parts of an element along its lines, and across them.
fn sizes(cx: &Cx, node: NodeId, border: [f64; 2], content: Rect) -> [[f64; 2]; 3] {
    let all = [border, [content.width, content.height], in_pixels(cx, node, content)];
    let mode = style(cx, node, "writing-mode");
    let is_turned = mode.starts_with("vertical") || mode.starts_with("sideways");
    all.map(|[width, height]| if is_turned { [height, width] } else { [width, height] })
}

fn size_for(cx: &Cx, node: NodeId, part: Part) -> [f64; 2] {
    let (border, content) = measure(cx, node);
    sizes(cx, node, border, content)[part as usize]
}

fn in_pixels(cx: &Cx, node: NodeId, content: Rect) -> [f64; 2] {
    let ratio = cx.view().device_pixel_ratio() * cx.view_of(node).zoom(node);
    [(content.width * ratio).round(), (content.height * ratio).round()]
}

/// <https://drafts.csswg.org/resize-observer/#html-event-loop>
pub fn resize(cx: &mut Cx) {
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
                // What is skipped waits until it shows.
                if target.seen == now || cx.view_of(target.node).is_skipped(target.node) {
                    continue;
                }
                let count = &cx.world.watchers.measured;
                count.set(count.get().wrapping_add(1));
                let size = size_for(cx, target.node, target.part);
                if size == target.last {
                    target.seen = now;
                    continue;
                }
                let depth = cx.world.document.borrow().flat_ancestors(target.node).count();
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
    let mut values = [Value::Undefined; 3];
    for (value, size) in values.iter_mut().zip(sizes(cx, node, border, content)) {
        let size = cx.create("ResizeObserverSize", Size(size))?;
        let list = cx.vm.new_array(vec![size]);
        *value = list.into();
        cx.hold(&[*value]);
        cx.freeze(list)?;
    }
    let (target, rect) = (cx.wrap(node)?, new_rect(cx, content)?);
    cx.create("ResizeObserverEntry", ResizeEntry { target, rect, sizes: values })
}

// Intersections.

struct IntersectionTarget {
    node: NodeId,
    /// How many thresholds it had reached, which is none if it was outside.
    /// `None` at first.
    last: Option<usize>,
    /// The layouts and scroll positions of its window and of all around that.
    seen: Vec<[u64; 2]>,
}

struct Intersection {
    /// The window that made this. Times are counted from its start.
    realm: u32,
    callback: Value,
    root: Value,
    root_margin: ObserverMargin,
    scroll_margin: ObserverMargin,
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

fn margin(cx: &mut Cx, options: Option<ObjectId>, name: &str) -> JsResult<ObserverMargin> {
    let text = cx.member_string(options, name)?.unwrap_or_default();
    match ObserverMargin::parse(&text) {
        Some(margin) => Ok(margin),
        None => cx.throw("SyntaxError", &format!("{name} requires absolute lengths or percentages")),
    }
}

pub const INTERSECTION_OBSERVER: Interface = interface("IntersectionObserver")
    .constructor(1, |cx| {
        let (callback, options) = (cx.function(0)?, cx.dict(1)?);
        let root = cx.member(options, "root")?.unwrap_or(Value::Null);
        if root != Value::Null && !cx.is(root, "Element") && !cx.is(root, "Document") {
            return cx.type_error("The root is not an Element or Document");
        }
        let root_margin = margin(cx, options, "rootMargin")?;
        let scroll_margin = margin(cx, options, "scrollMargin")?;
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
        let (targets, entries, realm) = (RefCell::default(), RefCell::default(), cx.window().realm);
        let observer = cx.construct(Intersection {
            realm,
            callback,
            root,
            root_margin,
            scroll_margin,
            thresholds,
            targets,
            entries,
        })?;
        Watchers::add(&cx.world.watchers.observers, cx.vm, &cx.world, observer);
        Ok(observer)
    })
    .members(&[
        Get("root", |cx| Ok(cx.state::<Intersection>()?.root)),
        Get("rootMargin", |cx| {
            let state = cx.state::<Intersection>()?;
            cx.new_string(&state.root_margin.text())
        }),
        Get("scrollMargin", |cx| {
            let state = cx.state::<Intersection>()?;
            cx.new_string(&state.scroll_margin.text())
        }),
        Get("thresholds", |cx| {
            cx.cached("thresholds", |cx| {
                let list = cx.state::<Intersection>()?.thresholds.iter().map(|t| (*t).into()).collect();
                let list = cx.vm.new_array(list);
                cx.hold(&[list.into()]);
                cx.freeze(list)?;
                Ok(list.into())
            })
        }),
        Method("observe", 1, |cx| {
            let (node, state) = (element_argument(cx)?, cx.state::<Intersection>()?);
            let mut targets = state.targets.borrow_mut();
            if !targets.iter().any(|t| t.node == node) {
                targets.push(IntersectionTarget { node, last: None, seen: Vec::new() });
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

/// Where the content of a box is cut off if its `overflow` is not `visible`.
fn clip_box(cx: &Cx, node: NodeId) -> Rect {
    let view = cx.view_of(node);
    let outer = union(&view.boxes(node));
    let Some(style) = view.layout_style(node) else { return padding_box(cx, node) };
    let [top, right, bottom, left] = view.borders(node).map(|side| side as f32);
    let edge = style.clip_insets(Edges { top, right, bottom, left }, outer.width as f32, false);
    expanded(outer, [edge.top, edge.right, edge.bottom, edge.left].map(|side| -f64::from(side)))
}

fn expanded(rect: Rect, [top, right, bottom, left]: [f64; 4]) -> Rect {
    Rect {
        x: rect.x - left,
        y: rect.y - top,
        width: (rect.width + left + right).max(0.0),
        height: (rect.height + top + bottom).max(0.0),
    }
}

/// Whether a box is less than `margin` away from where the user would see it.
pub fn is_near(cx: &Cx, node: NodeId, margin: f64) -> bool {
    let boxes = if crate::html::is_shown(cx, node) { cx.view_of(node).boxes(node) } else { Vec::new() };
    if boxes.is_empty() {
        return false;
    }
    let wider = |rect| expanded(rect, [margin; 4]);
    let [width, height] = cx.view_of(node).viewport();
    let view = wider(Rect { x: 0.0, y: 0.0, width, height });
    // What is around it can only hide more, and takes longer to look at.
    if shared(union(&boxes), view).is_none() {
        return false;
    }
    let around: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        // A slotted image is clipped by the slot's rendered ancestors.
        document.flat_ancestors(node).skip(1).filter(|n| document.element(*n).is_some()).collect()
    };
    let mut seen = Some(union(&boxes));
    for around in around {
        let Some(rect) = seen else { return false };
        let overflow = style(cx, around, "overflow-x");
        if crate::window::scrolls_page(cx, around) || matches!(overflow.as_str(), "visible" | "") {
            continue;
        }
        let area = clip_box(cx, around);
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

impl Intersection {
    fn root_bounds(&self, bounds: Rect, zoom: f64, scrolls: bool) -> Rect {
        let mut offsets = self.root_margin.resolve([bounds.width, bounds.height], zoom);
        if scrolls {
            // Both margins refer to the undilated box. Scrollport percentages
            // use its width, including for the top and bottom.
            let extra = self.scroll_margin.resolve([bounds.width; 2], zoom);
            for (side, more) in offsets.iter_mut().zip(extra) {
                *side += more;
            }
        }
        expanded(bounds, offsets)
    }

    fn element_bounds(&self, cx: &Cx, root: NodeId) -> Rect {
        let view = cx.view_of(root);
        let style = view.layout_style(root);
        let clips = style.as_ref().is_some_and(|s| s.clips_overflow());
        let scrolls = style.is_some_and(|s| s.overflow_x.scrolls() || s.overflow_y.scrolls());
        let bounds = if clips { padding_box(cx, root) } else { union(&view.boxes(root)) };
        self.root_bounds(bounds, view.zoom(root), scrolls)
    }
}

/// Clip along the containing block chain. A positioned descendant can bypass
/// a scroller altogether, including the observer's explicit root.
fn clip_to_ancestors(
    cx: &Cx,
    node: NodeId,
    root: Option<NodeId>,
    mut rect: Rect,
    margin: Option<&ObserverMargin>,
) -> Option<Rect> {
    let view = cx.view_of(node);
    let mut position = view.layout_style(node).map_or(Position::Static, |s| s.position);
    let ancestors: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document.flat_ancestors(node).skip(1).filter(|n| document.element(*n).is_some()).collect()
    };
    for around in ancestors {
        let Some(style) = view.layout_style(around) else { continue };
        if style.display == Display::Contents
            || position == Position::Absolute && !style.contains_absolute()
            || position == Position::Fixed && !style.contains_fixed()
        {
            continue;
        }
        if Some(around) == root {
            return Some(rect);
        }
        position = style.position;
        if !style.clips_overflow()
            || crate::window::scrolls_page(cx, around)
            || crate::html::html_name(cx, around) == "body"
        {
            continue;
        }
        let mut clip = clip_box(cx, around);
        if let Some(margin) = margin
            && (style.overflow_x.scrolls() || style.overflow_y.scrolls())
        {
            clip = expanded(clip, margin.resolve([clip.width; 2], style.whole_zoom().into()));
        }
        if style.overflow_x == Overflow::Visible {
            (clip.x, clip.width) = (rect.x, rect.width);
        }
        if style.overflow_y == Overflow::Visible {
            (clip.y, clip.height) = (rect.y, rect.height);
        }
        rect = shared(rect, clip)?;
    }
    root.is_none().then_some(rect)
}

/// What shows of a part of an element in the window that it is in.
pub fn shown_part(cx: &Cx, node: NodeId, rect: Rect) -> Option<Rect> {
    let window = cx.world.window_for(node)?;
    let clips = cx.view_of(node).layout_style(node).is_some_and(|style| style.clips_overflow())
        && !crate::window::scrolls_page(cx, node)
        && crate::html::html_name(cx, node) != "body";
    let rect = if clips { shared(rect, clip_box(cx, node))? } else { rect };
    shared(clip_to_ancestors(cx, node, None, rect, None)?, viewport_of(&window))
}

/// The window that an element is in and those around it, up to the page's own.
fn windows_around(cx: &Cx, node: NodeId) -> Vec<Rc<Window>> {
    let around = |window: &Rc<Window>| cx.world.window_for(window.navigable.container?);
    std::iter::successors(cx.world.window_for(node), around).collect()
}

fn viewport_of(window: &Window) -> Rect {
    let [width, height] = window.view.viewport();
    Rect { x: 0.0, y: 0.0, width, height }
}

/// How the content of a frame is scaled and moved in the window around it. Of
/// transforms that turn it, this only knows the bounds.
fn frame_place(cx: &Cx, container: NodeId, inside: &Window) -> Option<([f64; 2], [f64; 2])> {
    let view = cx.view_of(container);
    let boxes = if crate::html::is_shown(cx, container) { view.boxes(container) } else { Vec::new() };
    if boxes.is_empty() {
        return None;
    }
    let (outer, zoom, content) = (union(&boxes), view.zoom(container), viewport_of(inside));
    let borders = view.borders(container);
    let names = ["padding-top", "padding-right", "padding-bottom", "padding-left"];
    let mut around = [0.0; 4];
    for ((side, border), name) in around.iter_mut().zip(borders).zip(names) {
        let padding = style(cx, container, name).trim_end_matches("px").parse::<f64>().unwrap_or(0.0);
        *side = border + padding * zoom;
    }
    let [top, right, bottom, left] = around;
    let scale = |shown: f64, size: f64| match shown / size {
        // Where boxes were rounded, nothing was scaled.
        _ if (shown - size).abs() < 1.0 && shown > 0.0 => Some(1.0),
        by => (by.is_finite() && by > 0.0).then_some(by),
    };
    let across = scale(outer.width, content.width * zoom + left + right)?;
    let down = scale(outer.height, content.height * zoom + top + bottom)?;
    Some(([across * zoom, down * zoom], [outer.x + left * across, outer.y + top * down]))
}

impl Intersection {
    /// What a user can see of a box through all the frames that it is in, in
    /// the coordinates of its own window. `bounds` are those of the page.
    fn seen_in_page(
        &self,
        cx: &Cx,
        node: NodeId,
        target: Rect,
        windows: &[Rc<Window>],
        bounds: Rect,
    ) -> Option<Rect> {
        let origin = &windows.first()?.origin;
        // The same box in the window that it was followed to, and the way there.
        let (mut seen, mut rect, mut around) = (target, target, node);
        let (mut scale, mut offset) = ([1.0; 2], [0.0; 2]);
        // Margins end where another origin begins, as they could tell what is there.
        let mut margin = Some(&self.scroll_margin);
        for window in windows {
            margin = margin.filter(|_| window.origin == *origin);
            let container = window.navigable.container;
            let area = if container.is_some() {
                let port = viewport_of(window);
                margin.map_or(port, |margin| expanded(port, margin.resolve([port.width; 2], 1.0)))
            } else {
                bounds
            };
            let clipped = shared(clip_to_ancestors(cx, around, None, rect, margin)?, area)?;
            // Sides that nothing cut off stay as exact as they were.
            let back = |own: f64, before: f64, after: f64, axis: usize| {
                if before == after { own } else { (after - offset[axis]) / scale[axis] }
            };
            let (x, y) = (back(seen.x, rect.x, clipped.x, 0), back(seen.y, rect.y, clipped.y, 1));
            let right = back(seen.x + seen.width, rect.x + rect.width, clipped.x + clipped.width, 0);
            let bottom = back(seen.y + seen.height, rect.y + rect.height, clipped.y + clipped.height, 1);
            seen = Rect { x, y, width: (right - x).max(0.0), height: (bottom - y).max(0.0) };
            let Some(container) = container else { return Some(seen) };
            let (by, to) = frame_place(cx, container, window)?;
            rect = Rect {
                x: clipped.x * by[0] + to[0],
                y: clipped.y * by[1] + to[1],
                width: clipped.width * by[0],
                height: clipped.height * by[1],
            };
            for axis in 0..2 {
                scale[axis] *= by[axis];
                offset[axis] = offset[axis] * by[axis] + to[axis];
            }
            around = container;
        }
        // The frame is not in the page anymore.
        None
    }

    /// The bounds of the root, those of a target, and what of it is seen. There
    /// are none of the root if a script must not know them.
    fn look(&self, cx: &Cx, node: NodeId) -> (Option<Rect>, Rect, Option<Rect>) {
        let windows = windows_around(cx, node);
        let root = cx.node_of(self.root);
        let is_document = root.is_some() && cx.is(self.root, "Document");
        let top = windows.last();
        let may_know =
            root.is_some() || top.zip(windows.first()).is_some_and(|(top, own)| top.origin == own.origin);
        let is_below = root.is_none_or(|root| {
            let document = cx.world.document.borrow();
            if is_document {
                document.owner(node) == root
            } else {
                document.flat_ancestors(node).any(|n| n == root)
            }
        });
        let is_shown = is_below && crate::html::is_shown(cx, node);
        let boxes = if is_shown { cx.view_of(node).boxes(node) } else { Vec::new() };
        let (Some(own), Some(top), false) = (windows.first(), top, boxes.is_empty()) else {
            return (may_know.then(Rect::default), Rect::default(), None);
        };
        let target = union(&boxes);
        let margin = Some(&self.scroll_margin);
        let (bounds, seen) = match root {
            Some(root) if !is_document => {
                let bounds = self.element_bounds(cx, root);
                (bounds, clip_to_ancestors(cx, node, Some(root), target, margin))
            }
            Some(_) => {
                let bounds = self.root_bounds(viewport_of(own), 1.0, true);
                (bounds, clip_to_ancestors(cx, node, None, target, margin))
            }
            None => {
                let is_own = windows.iter().all(|window| window.origin == own.origin);
                let port = viewport_of(top);
                let bounds = if may_know { self.root_bounds(port, 1.0, is_own) } else { port };
                (bounds, self.seen_in_page(cx, node, target, &windows, bounds))
            }
        };
        let seen = seen.filter(|_| root.is_some()).map_or(seen, |rect| shared(rect, bounds));
        (may_know.then_some(bounds), target, seen)
    }
}

/// How much of a box is seen. Layout rounds, so that boxes can end a little
/// outside of what they fill. That is no excuse for what is smaller itself.
fn ratio_of(target: Rect, seen: Rect) -> f64 {
    const ROUNDING: f64 = 1.0 / 64.0;
    let area = target.width * target.height;
    let fills = |seen: f64, whole: f64| seen + ROUNDING.min(whole / 16.0) >= whole;
    let is_whole = fills(seen.width, target.width) && fills(seen.height, target.height);
    let shown = seen.width * seen.height;
    if area <= 0.0 || is_whole && shown > 0.0 { 1.0 } else { (shown / area).min(1.0) }
}

/// <https://w3c.github.io/IntersectionObserver/#update-intersection-observations-algo>
fn intersect(cx: &mut Cx, observer: Value) {
    let Some(state) = cx.state_of::<Intersection>(observer) else { return };
    let Some(maker) = cx.world.window_in(state.realm) else { return };
    let mut nodes = Vec::new();
    state.targets.borrow_mut().retain_mut(|target| {
        if !cx.world.document.borrow().contains(target.node) {
            return false;
        }
        let windows = windows_around(cx, target.node);
        // Documents that are not shown have no page to be seen in.
        if windows.is_empty() && state.root == Value::Null {
            return true;
        }
        let ratio = cx.view().device_pixel_ratio().to_bits();
        // Whether it is in its document can change without another layout.
        let mut now = vec![[ratio, crate::html::is_shown(cx, target.node).into()]];
        now.extend(windows.iter().map(|window| window.view.layout_number()));
        if target.seen != now {
            target.seen = now;
            nodes.push(target.node);
        }
        true
    });
    for node in nodes {
        let (bounds, target, seen) = state.look(cx, node);
        let ratio = seen.map_or(0.0, |seen| ratio_of(target, seen));
        let reached = |_| state.thresholds.iter().position(|t| *t > ratio).unwrap_or(state.thresholds.len());
        let at = seen.map_or(0, reached);
        // What is seen of it does not count before it reaches the first one.
        let is_inside = at > 0;
        let last = {
            let mut targets = state.targets.borrow_mut();
            let Some(known) = targets.iter_mut().find(|t| t.node == node) else { continue };
            known.last.replace(at)
        };
        if last == Some(at) {
            continue;
        }
        let time = maker.now();
        let made = (|| {
            let bounds = match bounds {
                Some(bounds) => new_rect(cx, bounds)?,
                None => Value::Null,
            };
            let rects = [bounds, new_rect(cx, target)?, new_rect(cx, seen.unwrap_or_default())?];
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
        let margin = ObserverMargin::parse("1px 10%").unwrap();
        assert_eq!(margin.text(), "1px 10% 1px 10%");
        assert_eq!(margin.resolve([80.0, 40.0], 2.0), [2.0, 8.0, 2.0, 8.0]);
        assert_eq!(ObserverMargin::parse("").unwrap().text(), "0px 0px 0px 0px");
        assert!(ObserverMargin::parse("1em").is_none());
        assert!(ObserverMargin::parse("1px 1px 1px 1px 1px").is_none());
    }
}
