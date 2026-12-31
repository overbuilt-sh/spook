//! <https://drafts.csswg.org/cssom-view/>

use super::geometry::new_rect;
use crate::dom::events;
use crate::embedder::{Alignment, Behavior, Rect, Scrolling};
use crate::webidl::Member::{self, ArrayLike, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::window::scrolls_page;
use spook_dom::{Element, Namespace, NodeId};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::rc::Rc;

// Rectangles.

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
    if crate::html::is_shown(cx, node) { cx.view_of(node).measured_boxes(node) } else { Vec::new() }
}

/// The same before any transforms, which the sizes of elements leave out.
fn plain_boxes(cx: &Cx, node: NodeId) -> Vec<Rect> {
    if crate::html::is_shown(cx, node) { cx.view_of(node).plain_boxes(node) } else { Vec::new() }
}

/// The same in an element's own pixels.
pub fn unzoomed(cx: &Cx, node: NodeId, rect: Rect) -> Rect {
    let zoom = cx.view_of(node).zoom(node);
    let Rect { x, y, width, height } = rect;
    if zoom == 1.0 {
        return rect;
    }
    let [x, y, width, height] = [x, y, width, height].map(|side| {
        // The zoom is not exact, and neither is what it did to whole numbers.
        let side = side / zoom;
        if (side - side.round()).abs() < 1e-4 { side.round() } else { side }
    });
    Rect { x, y, width, height }
}

pub fn style(cx: &Cx, node: NodeId, property: &str) -> String {
    cx.view_of(node).computed_value(node, None, property).unwrap_or_default()
}

/// The part inside of an element's borders, without the viewport's meaning
/// that some elements have. Inline boxes have none.
/// Those of tables are as large as the whole table in all browsers, as its
/// borders belong to a box inside of the one that is around the caption.
fn client_rect(cx: &Cx, node: NodeId) -> Rect {
    let Some(first) = plain_boxes(cx, node).first().copied() else { return Rect::default() };
    let display = style(cx, node, "display");
    if display == "inline" && !is_replaced(cx, node) {
        return Rect::default();
    }
    let [top, right, bottom, left] = cx.view_of(node).borders(node);
    if matches!(display.as_str(), "table" | "inline-table") && !is_replaced(cx, node) {
        return unzoomed(cx, node, Rect { x: left, y: top, ..first });
    }
    let (width, height) = ((first.width - left - right).max(0.0), (first.height - top - bottom).max(0.0));
    unzoomed(cx, node, Rect { x: left, y: top, width, height })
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
        let [width, height] = cx.view().viewport();
        return Ok(read(Rect { width, height, ..Rect::default() }).round().into());
    }
    Ok(read(client_rect(cx, node)).round().into())
}

fn scroll_size(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    if scrolls_page(cx, node) {
        let (page, view) = (cx.view().page_size(), cx.view().viewport());
        return Ok(page[axis].max(view[axis]).round().into());
    }
    if boxes(cx, node).is_empty() {
        return Ok(0.0.into());
    }
    let client = client_rect(cx, node);
    let size = cx.view_of(node).scroll_size(node)[axis] / cx.view_of(node).zoom(node);
    let size = size.max([client.width, client.height][axis]);
    Ok(size.round().into())
}

/// Something that scripts scroll: the page, or an element.
fn scrolled_by(cx: &Cx, node: NodeId) -> Option<NodeId> {
    (!scrolls_page(cx, node)).then_some(node)
}

fn position_of(cx: &Cx, target: Option<NodeId>) -> [f64; 2] {
    let of = |node: NodeId| {
        let zoom = cx.view_of(node).zoom(node);
        cx.view_of(node).scroll_offset(node).map(|by| by / zoom)
    };
    target.map_or_else(|| cx.view().settled_scroll(), of)
}

/// <https://drafts.csswg.org/cssom-view/#dictdef-scrolloptions>
fn behavior(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<Behavior> {
    Ok(match cx.member_string(options, "behavior")?.as_deref() {
        None | Some("auto") => Behavior::Auto,
        Some("instant") => Behavior::Instant,
        Some("smooth") => Behavior::Smooth,
        Some(_) => return cx.type_error("There is no such way to scroll"),
    })
}

fn move_to(cx: &Cx, target: Option<NodeId>, scrolling: Scrolling) {
    match target {
        Some(node) => {
            let zoom = cx.view_of(node).zoom(node);
            let to = scrolling.to.map(|to| to * zoom);
            cx.view_of(node).scroll_element(node, Scrolling { to, ..scrolling })
        }
        None => cx.view().scroll_to(scrolling),
    };
}

fn scroll_position(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    Ok(position_of(cx, scrolled_by(cx, node))[axis].into())
}

fn set_scroll_position(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    let value = cx.vm.to_number(cx.arg(0))?;
    let target = scrolled_by(cx, node);
    let mut to = position_of(cx, target);
    to[axis] = if value.is_finite() { value } else { 0.0 };
    move_to(cx, target, Scrolling { to, ..Scrolling::default() });
    Ok(Value::Undefined)
}

/// `scrollTo(x, y)` or `scrollTo({ left, top })`, or by that much.
fn scroll(cx: &mut Cx, target: Option<NodeId>, relative: bool) -> JsResult {
    let mut given = [None, None];
    let mut behavior = Behavior::Auto;
    if cx.arg_count() < 2 {
        let options = cx.dict(0)?;
        behavior = self::behavior(cx, options)?;
        for (name, target) in ["left", "top"].into_iter().zip(&mut given) {
            *target = cx.member(options, name)?;
        }
    } else {
        given = [Some(cx.arg(0)), Some(cx.arg(1))];
    }
    let mut numbers = [None; 2];
    for (given, number) in given.into_iter().zip(&mut numbers) {
        if let Some(value) = given {
            *number = Some(Some(cx.vm.to_number(value)?).filter(|n| n.is_finite()).unwrap_or(0.0));
        }
    }
    let now = position_of(cx, target);
    let to = [0, 1].map(|axis| match numbers[axis] {
        Some(number) if relative => now[axis] + number,
        Some(number) => number,
        None => now[axis],
    });
    move_to(cx, target, Scrolling { to, behavior, is_relative: relative });
    Ok(Value::Undefined)
}

pub fn scroll_page(cx: &mut Cx, relative: bool) -> JsResult {
    scroll(cx, None, relative)
}

fn scroll_element(cx: &mut Cx, relative: bool) -> JsResult {
    let node = cx.this_node()?;
    let target = scrolled_by(cx, node);
    scroll(cx, target, relative)
}

fn alignment(cx: &mut Cx, options: ObjectId, name: &str, default: Alignment) -> JsResult<Alignment> {
    Ok(match cx.member_string(Some(options), name)?.as_deref() {
        None => default,
        Some("start") => Alignment::Start,
        Some("center") => Alignment::Center,
        Some("end") => Alignment::End,
        Some("nearest") => Alignment::Nearest,
        Some(_) => return cx.type_error("There is no such place"),
    })
}

/// Only the target's active, same-origin chain may be scrolled. In particular
/// a sandboxed srcdoc can have a different origin despite sharing a base URL.
pub(crate) fn enclosing_frames(cx: &Cx, node: NodeId) -> Vec<NodeId> {
    let mut frames = Vec::new();
    let Some(mut child) = cx.world.window_for(node) else { return frames };
    while let Some(frame) = child.navigable.container {
        let Some(parent) = cx.world.window_for(frame) else { break };
        if child.origin != parent.origin
            || !crate::html::navigation::is_active(&child)
            || !crate::html::navigation::is_active(&parent)
            || child.navigable.parent.as_ref().is_none_or(|p| !Rc::ptr_eq(p, &parent.navigable))
            || !crate::html::is_shown(cx, frame)
        {
            break;
        }
        frames.push(frame);
        child = parent;
    }
    frames
}

/// <https://drafts.csswg.org/cssom-view/#dom-element-scrollintoview>
fn scroll_into_view(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let mut place = [Alignment::Nearest, Alignment::Start];
    let mut behavior = Behavior::Auto;
    let mut nearest = false;
    match cx.arg(0) {
        Value::Object(options) => {
            // Web IDL reads inherited members first, then dictionary members
            // in lexicographic order. A getter can throw or change the layout.
            behavior = self::behavior(cx, Some(options))?;
            place[1] = alignment(cx, options, "block", place[1])?;
            nearest = match cx.member_string(Some(options), "container")?.as_deref() {
                None | Some("all") => false,
                Some("nearest") => true,
                Some(_) => return cx.type_error("Unknown scroll container"),
            };
            place[0] = alignment(cx, options, "inline", place[0])?;
        }
        Value::Undefined => {}
        other if cx.vm.to_boolean(other) => {}
        _ => place[1] = Alignment::End,
    }
    if crate::html::is_shown(cx, node) {
        if nearest {
            cx.view_of(node).scroll_into_nearest(node, place, behavior);
        } else {
            let frames = enclosing_frames(cx, node);
            cx.view_of(node).scroll_into_view_through(node, place, behavior, &frames);
        }
    }
    Ok(Value::Undefined)
}

/// Tells elements with `content-visibility: auto` whether their content counts:
/// <https://drafts.csswg.org/css-contain/#content-visibility-auto-state-changed>
pub fn nearness_changed(cx: &mut Cx, changes: Vec<(NodeId, bool)>) {
    for (node, is_far) in changes {
        let Ok(target) = cx.wrap(node) else { continue };
        cx.queue(vec![target], move |cx, values| {
            if !cx.world.document.borrow().is_connected(node) {
                return;
            }
            let fields = [("skipped", is_far.into())];
            let kind = "contentvisibilityautostatechange";
            let event = events::create(
                cx,
                "ContentVisibilityAutoStateChangeEvent",
                kind,
                [true, false, false],
                &fields,
            );
            events::dispatch(cx, values[0], event);
        });
    }
}

pub const ELEMENT_GEOMETRY: &[Member] = &[
    Method("getClientRects", 0, |cx| {
        let node = cx.this_node()?;
        let boxes = boxes(cx, node);
        rect_list(cx, &boxes)
    }),
    Method("getBoundingClientRect", 0, |cx| {
        let node = cx.this_node()?;
        crate::svg::smil::catch_up(&cx.world);
        let rect = union(&boxes(cx, node));
        new_rect(cx, rect)
    }),
    Get("currentCSSZoom", |cx| {
        let node = cx.this_node()?;
        let around: Vec<NodeId> = {
            let document = cx.world.document.borrow();
            document.flat_ancestors(node).filter(|n| document.element(*n).is_some()).collect()
        };
        let is_shown = crate::html::is_shown(cx, node)
            && around.iter().all(|n| !matches!(style(cx, *n, "display").as_str(), "" | "none"));
        Ok(if is_shown { cx.view_of(node).zoom(node) } else { 1.0 }.into())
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
            document.flat_ancestors(node).filter(|n| document.element(*n).is_some()).collect()
        };
        let checks_nearness = cx.member_bool(options, "contentVisibilityAuto")?;
        let is_skipped = around.iter().skip(1).any(|n| {
            let style = cx.view_of(*n).layout_style(*n);
            style.is_some_and(|style| style.skips_content() || checks_nearness && style.is_far())
        });
        let is_visible = !is_skipped
            && !matches!(display.as_str(), "" | "none" | "contents")
            && around.iter().all(|n| style(cx, *n, "display") != "none")
            && !(checks_opacity && around.iter().any(|n| style(cx, *n, "opacity") == "0"))
            && !cx.view_of(node).is_skipped(node)
            && !(checks_visibility
                && (style(cx, node, "visibility") != "visible" || cx.view_of(node).hides(node)));
        Ok(is_visible.into())
    }),
    Method("scrollIntoView", 0, scroll_into_view),
    // Not in any standard, but in all browsers except Firefox.
    Method("scrollIntoViewIfNeeded", 0, |cx| {
        let node = cx.this_node()?;
        let centers = matches!(cx.arg(0), Value::Undefined) || cx.vm.to_boolean(cx.arg(0));
        let place = if centers { Alignment::CenterIfHidden } else { Alignment::Nearest };
        if crate::html::is_shown(cx, node) {
            cx.view_of(node).scroll_into_view(node, [place; 2], Behavior::Auto);
        }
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
    let is_root = {
        let document = cx.world.document.borrow();
        crate::dom::document::root_element(&document, document.owner(node)) == Some(node)
    };
    if boxes(cx, node).is_empty() || is_root || is(node, &["body"]) {
        return None;
    }
    // Only the window is around what is on top of the page, but what is fixed
    // can be in a box with a transform and the like.
    let is_on_top = {
        let document = cx.world.document.borrow();
        document.top_layer().contains(&node) && !document.element(node).is_some_and(Element::is_picker_open)
    };
    let is_fixed = is_on_top || style(cx, node, "position") == "fixed";
    let is_static = style(cx, node, "position") == "static";
    let ancestors: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document.flat_ancestors(node).skip(1).filter(|n| document.element(*n).is_some()).collect()
    };
    let is_visible_from_here = |n: NodeId| {
        let document = cx.world.document.borrow();
        document.is_shadow_including_ancestor(document.root_of(n), node)
    };
    // What is in one stays in it, even if it is fixed.
    let is_foreign = |n: NodeId| {
        let document = cx.world.document.borrow();
        document.element(n).is_some_and(|e| e.namespace == Namespace::Svg && e.name == "foreignObject")
    };
    let zoom = |n: NodeId| cx.view_of(n).zoom(n);
    let own_zoom = zoom(node);
    ancestors.into_iter().filter(|n| is_visible_from_here(*n)).find(|n| {
        if is_fixed {
            return is_foreign(*n) || !is_on_top && cx.view_of(*n).holds_fixed(*n);
        }
        style(cx, *n, "position") != "static"
            || cx.view_of(*n).holds_absolute(*n)
            || is(*n, &["body"])
            || is_foreign(*n)
            || (is_static && is(*n, &["td", "th", "table"]))
            || zoom(*n) != own_zoom
    })
}

fn offset(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    let place = |cx: &Cx, node: NodeId| {
        let is_shown = crate::html::is_shown(cx, node);
        is_shown.then(|| cx.view_of(node).unscrolled_box(node)).flatten()
    };
    let corner = |rect: Rect| [rect.x, rect.y][axis];
    let own = place(cx, node).filter(|_| crate::html::html_name(cx, node) != "body");
    let Some(own) = own else { return Ok(0.0.into()) };
    let parent = offset_parent(cx, node).filter(|parent| {
        // A plain body counts as the page.
        crate::html::html_name(cx, *parent) != "body" || style(cx, *parent, "position") != "static"
    });
    let origin = parent.map_or(0.0, |parent| {
        let rect = place(cx, parent).unwrap_or_default();
        let [top, _, _, left] = cx.view_of(parent).borders(parent);
        corner(rect) + [left, top][axis]
    });
    Ok(((corner(own) - origin) / cx.view_of(node).zoom(node)).round().into())
}

fn offset_size(cx: &mut Cx, read: fn(Rect) -> f64) -> JsResult {
    let node = cx.this_node()?;
    Ok(read(unzoomed(cx, node, union(&plain_boxes(cx, node)))).round().into())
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

/// The tree that this is called on, and the point, if its viewport has that.
fn point_in_view(cx: &mut Cx) -> JsResult<Option<(NodeId, f64, f64)>> {
    let (root, x, y) = (cx.this_node()?, cx.double(0)?, cx.double(1)?);
    let [width, height] = cx.view_of(root).viewport();
    let is_outside = x < 0.0 || y < 0.0 || x > width || y > height;
    Ok((cx.world.window_for(root).is_some() && !is_outside).then_some((root, x, y)))
}

pub fn element_from_point(cx: &mut Cx) -> JsResult {
    let Some((root, x, y)) = point_in_view(cx)? else { return Ok(Value::Null) };
    let found = cx.view_of(root).element_at(x, y);
    let found = found.map(|node| events::retarget(cx, node, Some(root)));
    let default = {
        let document = cx.world.document.borrow();
        let is_root = |n: &NodeId| document.kind(*n).mode != spook_dom::Mode::Quirks;
        crate::dom::document::root_element(&document, root).filter(is_root)
    };
    cx.wrap_opt(found.or(default))
}

/// All that is there, from the top down, with the root element at the end:
/// <https://drafts.csswg.org/cssom-view/#dom-document-elementsfrompoint>
pub fn elements_from_point(cx: &mut Cx) -> JsResult {
    let mut nodes = Vec::new();
    if let Some((root, x, y)) = point_in_view(cx)? {
        nodes = cx.view_of(root).elements_at(x, y);
        nodes.iter_mut().for_each(|node| *node = events::retarget(cx, *node, Some(root)));
        let owner = cx.world.info_document(root);
        let document = cx.world.document.borrow();
        nodes.extend(crate::dom::document::root_element(&document, owner));
        nodes.retain(|node| document.element(*node).is_some());
        nodes.dedup();
    }
    let objects = nodes.into_iter().map(|n| cx.wrap(n)).collect::<JsResult<Vec<_>>>()?;
    Ok(cx.vm.new_array(objects).into())
}
