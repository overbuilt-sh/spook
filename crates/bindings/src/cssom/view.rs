//! <https://drafts.csswg.org/cssom-view/> and <https://drafts.fxtf.org/geometry/>

use crate::dom::events;
use crate::embedder::Rect;
use crate::webidl::Member::{self, ArrayLike, Attr, Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::window::scrolls_page;
use spook_dom::NodeId;
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::Cell;
use std::rc::Rc;

// Rectangles.

struct DomRect(Cell<Rect>);
impl State for DomRect {}

pub fn new_rect(cx: &mut Cx, rect: Rect) -> JsResult {
    cx.create("DOMRect", DomRect(Cell::new(rect)))
}

/// The smallest box around all that are not empty, or the first.
pub fn union(rects: &[Rect]) -> Rect {
    let mut around: Option<Rect> = None;
    for rect in rects.iter().filter(|r| r.width != 0.0 || r.height != 0.0) {
        around = Some(around.map_or(*rect, |a| {
            let (x, y) = (a.x.min(rect.x), a.y.min(rect.y));
            let width = (a.x + a.width).max(rect.x + rect.width) - x;
            Rect { x, y, width, height: (a.y + a.height).max(rect.y + rect.height) - y }
        }));
    }
    around.or(rects.first().copied()).unwrap_or_default()
}

fn rect(cx: &mut Cx) -> JsResult<Rect> {
    Ok(cx.state::<DomRect>()?.0.get())
}

fn from_numbers(cx: &mut Cx) -> JsResult {
    let mut numbers = [0.0; 4];
    for (index, number) in numbers.iter_mut().enumerate() {
        if cx.has(index) {
            *number = cx.vm.to_number(cx.arg(index))?;
        }
    }
    let [x, y, width, height] = numbers;
    cx.construct(DomRect(Cell::new(Rect { x, y, width, height })))
}

fn from_rect(cx: &mut Cx, interface: &str) -> JsResult {
    let other = cx.dict(0)?;
    let mut numbers = [0.0; 4];
    for (name, number) in ["x", "y", "width", "height"].into_iter().zip(&mut numbers) {
        if let Some(value) = cx.member(other, name)? {
            *number = cx.vm.to_number(value)?;
        }
    }
    let [x, y, width, height] = numbers;
    cx.create(interface, DomRect(Cell::new(Rect { x, y, width, height })))
}

type Edge = (&'static str, fn(Rect) -> f64);

const EDGES: [Edge; 8] = [
    ("x", |r| r.x),
    ("y", |r| r.y),
    ("width", |r| r.width),
    ("height", |r| r.height),
    ("top", |r| r.y.min(r.y + r.height)),
    ("right", |r| r.x.max(r.x + r.width)),
    ("bottom", |r| r.y.max(r.y + r.height)),
    ("left", |r| r.x.min(r.x + r.width)),
];

macro_rules! edge {
    ($index:literal) => {
        Get(EDGES[$index].0, |cx| Ok((EDGES[$index].1)(rect(cx)?).into()))
    };
}

pub const RECT_READ_ONLY: Interface = interface("DOMRectReadOnly").constructor(0, from_numbers).members(&[
    Static("fromRect", 0, |cx| from_rect(cx, "DOMRectReadOnly")),
    edge!(0),
    edge!(1),
    edge!(2),
    edge!(3),
    edge!(4),
    edge!(5),
    edge!(6),
    edge!(7),
    Method("toJSON", 0, |cx| {
        let rect = rect(cx)?;
        let object = cx.vm.new_object();
        for (name, value) in EDGES {
            cx.put(object, name, value(rect).into());
        }
        Ok(object.into())
    }),
]);

macro_rules! side {
    ($name:literal, $field:ident) => {
        Attr(
            $name,
            |cx| Ok(rect(cx)?.$field.into()),
            |cx| {
                let ($field, state) = (cx.vm.to_number(cx.arg(0))?, cx.state::<DomRect>()?);
                state.0.set(Rect { $field, ..state.0.get() });
                Ok(Value::Undefined)
            },
        )
    };
}

pub const RECT: Interface =
    interface("DOMRect").extends("DOMRectReadOnly").constructor(0, from_numbers).members(&[
        Static("fromRect", 0, |cx| from_rect(cx, "DOMRect")),
        side!("x", x),
        side!("y", y),
        side!("width", width),
        side!("height", height),
    ]);

struct Rects(Vec<Value>);

impl State for Rects {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|r| tracer.value(*r));
    }
}

pub fn rect_list(cx: &mut Cx, rects: &[Rect]) -> JsResult {
    let rects = rects.iter().map(|r| new_rect(cx, *r)).collect::<JsResult<Vec<_>>>()?;
    cx.create("DOMRectList", Rects(rects))
}

pub const RECT_LIST: Interface = interface("DOMRectList").class(|| Rc::new(Indexed)).members(&[
    Get("length", |cx| Ok(cx.state::<Rects>()?.0.len().into())),
    Method("item", 1, |cx| {
        let index = cx.ulong(0)?;
        Ok(cx.state::<Rects>()?.0.get(index as usize).copied().unwrap_or(Value::Null))
    }),
    ArrayLike,
]);

struct Indexed;

fn rects_of(vm: &mut Vm, object: ObjectId) -> Option<Rc<Rects>> {
    let world = world_of(vm)?;
    Cx::new(vm, &world).state_of::<Rects>(object.into())
}

impl HostClass for Indexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let rect = rects_of(vm, object).and_then(|rects| rects.0.get(index as usize).copied());
        Ok(rect.map(|rect| (rect, Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0))))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let count = rects_of(vm, object).map_or(0, |rects| rects.0.len());
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}

// Elements.

fn boxes(cx: &Cx, node: NodeId) -> Vec<Rect> {
    if crate::html::is_shown(cx, node) { cx.world.embedder.boxes(node) } else { Vec::new() }
}

pub fn style(cx: &Cx, node: NodeId, property: &str) -> String {
    cx.world.embedder.computed_value(node, None, property).unwrap_or_default()
}

/// The part inside of an element's borders, without the viewport's meaning
/// that some elements have. Inline boxes have none.
fn client_rect(cx: &Cx, node: NodeId) -> Rect {
    let Some(first) = boxes(cx, node).first().copied() else { return Rect::default() };
    if style(cx, node, "display") == "inline" && !is_replaced(cx, node) {
        return Rect::default();
    }
    let [top, right, bottom, left] = cx.world.embedder.borders(node);
    Rect {
        x: left,
        y: top,
        width: (first.width - left - right).max(0.0),
        height: (first.height - top - bottom).max(0.0),
    }
}

fn is_replaced(cx: &Cx, node: NodeId) -> bool {
    matches!(
        crate::html::html_name(cx, node).as_str(),
        "img"
            | "video"
            | "canvas"
            | "iframe"
            | "embed"
            | "object"
            | "input"
            | "select"
            | "textarea"
            | "button"
    )
}

fn client(cx: &mut Cx, read: fn(Rect) -> f64) -> JsResult {
    let node = cx.this_node()?;
    if scrolls_page(cx, node) {
        let [width, height] = cx.world.embedder.viewport();
        return Ok(read(Rect { width, height, ..Rect::default() }).round().into());
    }
    Ok(read(client_rect(cx, node)).round().into())
}

fn scroll_size(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    if scrolls_page(cx, node) {
        let (page, view) = (cx.world.embedder.page_size(), cx.world.embedder.viewport());
        return Ok(page[axis].max(view[axis]).round().into());
    }
    if boxes(cx, node).is_empty() {
        return Ok(0.0.into());
    }
    let client = client_rect(cx, node);
    let size = cx.world.embedder.scroll_size(node)[axis].max([client.width, client.height][axis]);
    Ok(size.round().into())
}

/// Only the page scrolls so far, so other elements are always at the start.
fn scroll_position(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    Ok(if scrolls_page(cx, node) { cx.world.embedder.scroll()[axis] } else { 0.0 }.into())
}

fn set_scroll_position(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    let value = cx.vm.to_number(cx.arg(0))?;
    if scrolls_page(cx, node) {
        let mut to = cx.world.embedder.scroll();
        to[axis] = if value.is_finite() { value } else { 0.0 };
        cx.world.embedder.scroll_to(to[0], to[1]);
    }
    Ok(Value::Undefined)
}

/// `scrollTo(x, y)` or `scrollTo({ left, top })`, or by that much.
pub fn scroll_page(cx: &mut Cx, relative: bool) -> JsResult {
    let now = cx.world.embedder.scroll();
    let mut given = [None, None];
    if cx.arg_count() < 2 {
        let options = cx.dict(0)?;
        for (name, target) in ["left", "top"].into_iter().zip(&mut given) {
            *target = cx.member(options, name)?;
        }
    } else {
        given = [Some(cx.arg(0)), Some(cx.arg(1))];
    }
    let mut to = now;
    for ((given, now), to) in given.into_iter().zip(now).zip(&mut to) {
        if let Some(value) = given {
            let number = Some(cx.vm.to_number(value)?).filter(|n| n.is_finite()).unwrap_or(0.0);
            *to = if relative { now + number } else { number };
        }
    }
    cx.world.embedder.scroll_to(to[0], to[1]);
    Ok(Value::Undefined)
}

fn scroll_element(cx: &mut Cx, relative: bool) -> JsResult {
    let node = cx.this_node()?;
    if scrolls_page(cx, node) { scroll_page(cx, relative) } else { Ok(Value::Undefined) }
}

pub const ELEMENT_GEOMETRY: &[Member] = &[
    Method("getClientRects", 0, |cx| {
        let node = cx.this_node()?;
        let boxes = boxes(cx, node);
        rect_list(cx, &boxes)
    }),
    Method("getBoundingClientRect", 0, |cx| {
        let node = cx.this_node()?;
        let rect = union(&boxes(cx, node));
        new_rect(cx, rect)
    }),
    Method("checkVisibility", 0, |cx| {
        let (node, options) = (cx.this_node()?, cx.dict(0)?);
        let checks_opacity =
            cx.member_bool(options, "opacityProperty")? || cx.member_bool(options, "checkOpacity")?;
        let checks_visibility = cx.member_bool(options, "visibilityProperty")?
            || cx.member_bool(options, "checkVisibilityCSS")?;
        let display = style(cx, node, "display");
        let around: Vec<NodeId> = {
            let document = cx.world.document.borrow();
            std::iter::once(node)
                .chain(document.ancestors(node))
                .filter(|n| document.element(*n).is_some())
                .collect()
        };
        let is_visible = !matches!(display.as_str(), "" | "none" | "contents")
            && around.iter().all(|n| style(cx, *n, "display") != "none")
            && !(checks_opacity && around.iter().any(|n| style(cx, *n, "opacity") == "0"))
            && !(checks_visibility && style(cx, node, "visibility") != "visible");
        Ok(is_visible.into())
    }),
    Method("scrollIntoView", 0, |cx| {
        let node = cx.this_node()?;
        let block = match cx.arg(0) {
            Value::Object(options) => {
                cx.member_string(Some(options), "block")?.unwrap_or_else(|| "start".to_owned())
            }
            Value::Undefined => "start".to_owned(),
            other => if cx.vm.to_boolean(other) { "start" } else { "end" }.to_owned(),
        };
        let Some(rect) = Some(boxes(cx, node)).filter(|b| !b.is_empty()).map(|b| union(&b)) else {
            return Ok(Value::Undefined);
        };
        let ([x, y], [_, height]) = (cx.world.embedder.scroll(), cx.world.embedder.viewport());
        let top = match block.as_str() {
            "center" => rect.y + (rect.height - height) / 2.0,
            "end" => rect.y + rect.height - height,
            "nearest" => {
                cx.world.embedder.reveal(node);
                return Ok(Value::Undefined);
            }
            _ => rect.y,
        };
        cx.world.embedder.scroll_to(x, y + top);
        Ok(Value::Undefined)
    }),
    Method("scroll", 0, |cx| scroll_element(cx, false)),
    Method("scrollTo", 0, |cx| scroll_element(cx, false)),
    Method("scrollBy", 0, |cx| scroll_element(cx, true)),
    Attr("scrollTop", |cx| scroll_position(cx, 1), |cx| set_scroll_position(cx, 1)),
    Attr("scrollLeft", |cx| scroll_position(cx, 0), |cx| set_scroll_position(cx, 0)),
    Get("scrollWidth", |cx| scroll_size(cx, 0)),
    Get("scrollHeight", |cx| scroll_size(cx, 1)),
    Get("clientTop", |cx| client(cx, |r| r.y)),
    Get("clientLeft", |cx| client(cx, |r| r.x)),
    Get("clientWidth", |cx| client(cx, |r| r.width)),
    Get("clientHeight", |cx| client(cx, |r| r.height)),
];

/// <https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetparent>
fn offset_parent(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let is = |n: NodeId, names: &[&str]| names.contains(&crate::html::html_name(cx, n).as_str());
    if boxes(cx, node).is_empty() || is(node, &["html", "body"]) || style(cx, node, "position") == "fixed" {
        return None;
    }
    let is_static = style(cx, node, "position") == "static";
    let ancestors: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document.ancestors(node).filter(|n| document.element(*n).is_some()).collect()
    };
    ancestors.into_iter().find(|n| {
        style(cx, *n, "position") != "static"
            || is(*n, &["body"])
            || (is_static && is(*n, &["td", "th", "table"]))
    })
}

fn offset(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    let corner = |rect: Rect| [rect.x, rect.y][axis];
    let own = boxes(cx, node).first().copied();
    let Some(own) = own.filter(|_| crate::html::html_name(cx, node) != "body") else { return Ok(0.0.into()) };
    let parent = offset_parent(cx, node).filter(|parent| {
        // A plain body counts as the page.
        crate::html::html_name(cx, *parent) != "body" || style(cx, *parent, "position") != "static"
    });
    let origin = match parent {
        Some(parent) => {
            let rect = boxes(cx, parent).first().copied().unwrap_or_default();
            let [top, _, _, left] = cx.world.embedder.borders(parent);
            corner(rect) + [left, top][axis]
        }
        None => -cx.world.embedder.scroll()[axis],
    };
    Ok((corner(own) - origin).round().into())
}

fn offset_size(cx: &mut Cx, read: fn(Rect) -> f64) -> JsResult {
    let node = cx.this_node()?;
    Ok(read(union(&boxes(cx, node))).round().into())
}

pub const HTML_GEOMETRY: &[Member] = &[
    Get("offsetParent", |cx| {
        let node = cx.this_node()?;
        let parent = offset_parent(cx, node);
        cx.wrap_opt(parent)
    }),
    Get("offsetTop", |cx| offset(cx, 1)),
    Get("offsetLeft", |cx| offset(cx, 0)),
    Get("offsetWidth", |cx| offset_size(cx, |r| r.width)),
    Get("offsetHeight", |cx| offset_size(cx, |r| r.height)),
];

// What is at a point.

fn at_point(cx: &mut Cx) -> JsResult<Option<NodeId>> {
    let (root, x, y) = (cx.this_node()?, cx.double(0)?, cx.double(1)?);
    let [width, height] = cx.world.embedder.viewport();
    if cx.world.window_for(root).is_none() || x < 0.0 || y < 0.0 || x > width || y > height {
        return Ok(None);
    }
    let found = cx.world.embedder.element_at(x, y);
    let found = found.map(|node| events::retarget(cx, node, Some(root)));
    let document = cx.world.document.borrow();
    let is_root = |n: NodeId| document.kind(n).mode != spook_dom::Mode::Quirks;
    let default = crate::dom::document::root_element(&document, root).filter(|n| is_root(*n));
    Ok(found.or(default))
}

pub fn element_from_point(cx: &mut Cx) -> JsResult {
    let found = at_point(cx)?;
    cx.wrap_opt(found)
}

/// The topmost element and those around it that are there too.
pub fn elements_from_point(cx: &mut Cx) -> JsResult {
    let (x, y) = (cx.double(0)?, cx.double(1)?);
    let found = at_point(cx)?;
    let around: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let all = found.into_iter().flat_map(|n| std::iter::once(n).chain(document.ancestors(n)));
        all.filter(|n| document.element(*n).is_some()).collect()
    };
    let is_there = |n: &NodeId| {
        Some(*n) == found
            || scrolls_page(cx, *n)
            || boxes(cx, *n)
                .iter()
                .any(|r| (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y))
    };
    let nodes: Vec<NodeId> = around.into_iter().filter(is_there).collect();
    let objects = nodes.into_iter().map(|n| cx.wrap(n)).collect::<JsResult<Vec<_>>>()?;
    Ok(cx.vm.new_array(objects).into())
}
