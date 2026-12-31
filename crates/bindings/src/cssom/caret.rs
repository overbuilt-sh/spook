//! The place in a text at a point.
//! <https://drafts.csswg.org/cssom-view/#caretposition>

use super::geometry::new_rect;
use crate::dom::range::{self, Point};
use crate::embedder::Rect;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::{Document, Element, NodeId};
use spook_js::{JsResult, Value};

struct Position(Point);

impl State for Position {}

fn is_text_control(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(Element::is_text_control)
}

/// The same place, or next to the host of the innermost tree that may be seen.
fn lift(document: &Document, mut point: Point, is_open: &dyn Fn(NodeId) -> bool) -> Option<Point> {
    loop {
        let root = document.root_of(point.0);
        if is_open(root) {
            return Some(point);
        }
        let host = document.host(root)?;
        point = (document.parent(host)?, document.index_of(host));
    }
}

fn place(cx: &mut Cx, is_open: &dyn Fn(NodeId) -> bool) -> JsResult<Option<Point>> {
    let root = cx.this_node()?;
    let [x, y] = [0, 1].map(|at| match cx.arg(at) {
        Value::Undefined => Ok(0.0),
        _ => cx.double(at),
    });
    let (x, y) = (x?, y?);
    let view = cx.view_of(root);
    let [width, height] = view.viewport();
    if cx.world.window_for(root).is_none() || x < 0.0 || y < 0.0 || x > width || y > height {
        return Ok(None);
    }
    let hit = view.element_at(x, y);
    let control = hit.filter(|node| is_text_control(cx, *node));
    let point = match control {
        Some(node) => view.control_text_at(node, x, y).map(|at| (node, at)),
        None => view.text_at(x, y).map(|place| place.nearest),
    };
    let point = point.or(hit.map(|node| (node, 0)));
    let document = cx.world.document.borrow();
    Ok(point.and_then(|point| lift(&document, point, &|tree| tree == root || is_open(tree))))
}

/// `document.caretPositionFromPoint(x, y, { shadowRoots })`.
pub fn position_from_point(cx: &mut Cx) -> JsResult {
    let options = cx.dict(2)?;
    let roots: Vec<NodeId> = match cx.member(options, "shadowRoots")? {
        Some(list) => cx.vm.values_of(list)?.into_iter().filter_map(|value| cx.node_of(value)).collect(),
        None => Vec::new(),
    };
    match place(cx, &|tree| roots.contains(&tree))? {
        Some(point) => cx.create("CaretPosition", Position(point)),
        None => Ok(Value::Null),
    }
}

/// `document.caretRangeFromPoint(x, y)`, which came before it and which pages
/// still use.
pub fn range_from_point(cx: &mut Cx) -> JsResult {
    let Some(point) = place(cx, &|_| false)? else { return Ok(Value::Null) };
    let is_control = is_text_control(cx, point.0);
    let point = if is_control { (point.0, 0) } else { point };
    range::create(cx, point, point)
}

/// The line between two letters.
// Known gap: it is upright in vertical text too, and there is none in controls.
fn caret(cx: &Cx, (node, at): Point) -> Option<Rect> {
    let length = cx.world.document.borrow().text(node)?.encode_utf16().count() as u32;
    let view = cx.view_of(node);
    let next = (at < length).then(|| view.text_boxes(node, at..at + 1)).and_then(|all| all.first().copied());
    let before = at.checked_sub(1).and_then(|from| view.text_boxes(node, from..at).last().copied());
    let is_rtl =
        matches!((next, before), (Some(next), Some(before)) if next.y == before.y && next.x < before.x);
    let (rect, is_right) = next.map(|rect| (rect, is_rtl)).or(before.map(|rect| (rect, true)))?;
    Some(Rect { x: if is_right { rect.x + rect.width } else { rect.x }, width: 0.0, ..rect })
}

pub const CARET_POSITION: Interface = interface("CaretPosition").members(&[
    Get("offsetNode", |cx| {
        let node = cx.state::<Position>()?.0.0;
        cx.wrap(node)
    }),
    Get("offset", |cx| Ok(f64::from(cx.state::<Position>()?.0.1).into())),
    Method("getClientRect", 0, |cx| {
        let point = cx.state::<Position>()?.0;
        match caret(cx, point) {
            Some(rect) => new_rect(cx, rect),
            None => Ok(Value::Null),
        }
    }),
]);
