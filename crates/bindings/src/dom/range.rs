//! <https://dom.spec.whatwg.org/#ranges> and
//! <https://w3c.github.io/selection-api/>

use super::{mutation, text};
use crate::embedder::{Rect, TextStep};
use crate::webidl::Member::{Const, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use crate::world::World;
use spook_dom::{Document, NodeData, NodeId};
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::rc::Rc;

pub type Point = (NodeId, u32);

pub struct LiveRange {
    pub start: Cell<Point>,
    pub end: Cell<Point>,
    /// The document whose Selection currently uses this range, if any.
    selected: Cell<Option<NodeId>>,
}

impl LiveRange {
    pub fn new(start: Point, end: Point) -> Self {
        Self { start: Cell::new(start), end: Cell::new(end), selected: Cell::new(None) }
    }

    pub(crate) fn move_to(&self, world: &World, start: Point, end: Point) {
        if self.start.get() == start && self.end.get() == end {
            return;
        }
        self.start.set(start);
        self.end.set(end);
        if let Some(document) = self.selected.get() {
            document_changed(world, document);
        }
    }
}

/// What a `Range` object holds.
pub struct RangeState {
    pub live: Rc<LiveRange>,
    world: Rc<World>,
}

impl State for RangeState {
    fn trace(&self, tracer: &mut Tracer) {
        self.world.trace_tree(self.live.start.get().0, tracer);
        self.world.trace_tree(self.live.end.get().0, tracer);
    }
}

struct StaticRange {
    start: Point,
    end: Point,
    world: Rc<World>,
}

impl State for StaticRange {
    fn trace(&self, tracer: &mut Tracer) {
        self.world.trace_tree(self.start.0, tracer);
        self.world.trace_tree(self.end.0, tracer);
    }
}

pub(crate) fn static_points(cx: &Cx, value: Value) -> Option<(Point, Point)> {
    cx.state_of::<StaticRange>(value).map(|range| (range.start, range.end))
}

/// A `StaticRange`, for events.
pub fn new_static(cx: &mut Cx, start: Point, end: Point) -> Value {
    let world = cx.world.clone();
    cx.create("StaticRange", StaticRange { start, end, world }).unwrap_or_default()
}

fn point(cx: &mut Cx, end: bool) -> JsResult<Point> {
    if let Some(range) = cx.state_of::<RangeState>(cx.this) {
        return Ok(if end { range.live.end.get() } else { range.live.start.get() });
    }
    let range = cx.state::<StaticRange>()?;
    Ok(if end { range.end } else { range.start })
}

pub const ABSTRACT_RANGE: Interface = interface("AbstractRange").members(&[
    Get("startContainer", |cx| {
        let (node, _) = point(cx, false)?;
        cx.wrap(node)
    }),
    Get("startOffset", |cx| Ok(f64::from(point(cx, false)?.1).into())),
    Get("endContainer", |cx| {
        let (node, _) = point(cx, true)?;
        cx.wrap(node)
    }),
    Get("endOffset", |cx| Ok(f64::from(point(cx, true)?.1).into())),
    Get("collapsed", |cx| Ok((point(cx, false)? == point(cx, true)?).into())),
]);

pub const STATIC_RANGE: Interface = interface("StaticRange").extends("AbstractRange").constructor(1, |cx| {
    let dict = cx.dict(0)?;
    let mut read = |container: &str, offset: &str| {
        let node = cx.member(dict, container)?.and_then(|v| cx.node_of(v));
        let offset = cx.member(dict, offset)?;
        let (Some(node), Some(offset)) = (node, offset) else {
            return cx.type_error("The range needs a start and an end");
        };
        let kind = super::node::node_type(cx.world.document.borrow().data(node));
        if matches!(kind, 2 | 10) {
            return cx.throw("InvalidNodeTypeError", "A range cannot be in this node");
        }
        Ok((node, cx.vm.to_uint32(offset)?))
    };
    let (end, start) = (read("endContainer", "endOffset")?, read("startContainer", "startOffset")?);
    let world = cx.world.clone();
    cx.construct(StaticRange { start, end, world })
});

pub const RANGE: Interface = interface("Range")
    .extends("AbstractRange")
    .constructor(0, |cx| {
        let document = cx.window().document.get();
        let state = new_state(cx, (document, 0), (document, 0));
        cx.construct(state)
    })
    .members(&[
        Const("START_TO_START", 0.0),
        Const("START_TO_END", 1.0),
        Const("END_TO_END", 2.0),
        Const("END_TO_START", 3.0),
        Get("commonAncestorContainer", |cx| {
            let range = this(cx)?;
            let node = common_ancestor(&cx.world.document.borrow(), &range);
            cx.wrap(node)
        }),
        Method("setStart", 2, |cx| {
            let point = boundary(cx)?;
            set_start(cx, point)
        }),
        Method("setEnd", 2, |cx| {
            let point = boundary(cx)?;
            set_end(cx, point)
        }),
        Method("setStartBefore", 1, |cx| {
            let (parent, index) = around(cx)?;
            set_start(cx, (parent, index))
        }),
        Method("setStartAfter", 1, |cx| {
            let (parent, index) = around(cx)?;
            set_start(cx, (parent, index + 1))
        }),
        Method("setEndBefore", 1, |cx| {
            let (parent, index) = around(cx)?;
            set_end(cx, (parent, index))
        }),
        Method("setEndAfter", 1, |cx| {
            let (parent, index) = around(cx)?;
            set_end(cx, (parent, index + 1))
        }),
        Method("collapse", 0, |cx| {
            let range = this(cx)?;
            let point = if cx.bool(0) { range.start.get() } else { range.end.get() };
            range.move_to(&cx.world, point, point);
            Ok(Value::Undefined)
        }),
        Method("selectNode", 1, |cx| {
            let (parent, index) = around(cx)?;
            let range = this(cx)?;
            range.move_to(&cx.world, (parent, index), (parent, index + 1));
            Ok(Value::Undefined)
        }),
        Method("selectNodeContents", 1, |cx| {
            let (range, node) = (this(cx)?, cx.node(0)?);
            if matches!(cx.world.document.borrow().data(node), Some(NodeData::Doctype { .. })) {
                return cx.throw("InvalidNodeTypeError", "A range cannot be in a document type");
            }
            let end = length(&cx.world.document.borrow(), node);
            range.move_to(&cx.world, (node, 0), (node, end));
            Ok(Value::Undefined)
        }),
        Method("compareBoundaryPoints", 2, |cx| {
            let range = this(cx)?;
            let how = cx.vm.to_number(cx.arg(0))?;
            let how = cx.vm.to_uint32(how.into())? & 0xFFFF;
            let Some(other) = cx.state_of::<RangeState>(cx.arg(1)).map(|r| r.live.clone()) else {
                return cx.type_error("The argument is not a Range");
            };
            let (own, their) = match how {
                0 => (range.start.get(), other.start.get()),
                1 => (range.end.get(), other.start.get()),
                2 => (range.end.get(), other.end.get()),
                3 => (range.start.get(), other.end.get()),
                _ => return cx.throw("NotSupportedError", "There is no such way to compare"),
            };
            let document = cx.world.document.borrow();
            if document.root_of(own.0) != document.root_of(their.0) {
                drop(document);
                return cx.throw("WrongDocumentError", "The ranges are not in the same tree");
            }
            Ok(f64::from(compare(&document, own, their) as i8).into())
        }),
        Method("deleteContents", 0, |cx| {
            let range = this(cx)?;
            extract(cx, &range, Extract::Delete)?;
            Ok(Value::Undefined)
        }),
        Method("extractContents", 0, |cx| {
            let range = this(cx)?;
            let fragment = extract(cx, &range, Extract::Take)?;
            cx.wrap_opt(fragment)
        }),
        Method("cloneContents", 0, |cx| {
            let range = this(cx)?;
            let fragment = extract(cx, &range, Extract::Copy)?;
            cx.wrap_opt(fragment)
        }),
        Method("insertNode", 1, |cx| {
            let (range, node) = (this(cx)?, cx.node(0)?);
            insert_node(cx, &range, node)?;
            Ok(Value::Undefined)
        }),
        Method("surroundContents", 1, |cx| {
            let (range, node) = (this(cx)?, cx.node(0)?);
            {
                let document = cx.world.document.borrow();
                // Whether anything but text is only partly in the range.
                let partly = |a: NodeId, b: NodeId| {
                    std::iter::once(a).chain(document.ancestors(a)).any(|n| {
                        !document.is_inclusive_descendant(b, n)
                            && !matches!(document.data(n), Some(NodeData::Text(_) | NodeData::CData(_)))
                    })
                };
                let (start, end) = (range.start.get().0, range.end.get().0);
                if partly(start, end) || partly(end, start) {
                    drop(document);
                    return cx.throw("InvalidStateError", "The range cuts through an element");
                }
                let kind = super::node::node_type(document.data(node));
                if matches!(kind, 9..=11) {
                    drop(document);
                    return cx.throw("InvalidNodeTypeError", "This node cannot go around others");
                }
            }
            let fragment = extract(cx, &range, Extract::Take)?;
            if cx.world.document.borrow().first_child(node).is_some() {
                mutation::replace_all(cx, node, None);
            }
            insert_node(cx, &range, node)?;
            if let Some(fragment) = fragment {
                mutation::pre_insert(cx, node, fragment, None)?;
            }
            let (parent, index) = {
                let document = cx.world.document.borrow();
                (document.parent(node), document.index_of(node))
            };
            if let Some(parent) = parent {
                range.move_to(&cx.world, (parent, index), (parent, index + 1));
            }
            Ok(Value::Undefined)
        }),
        Method("cloneRange", 0, |cx| {
            let range = this(cx)?;
            create(cx, range.start.get(), range.end.get())
        }),
        Method("detach", 0, |_| Ok(Value::Undefined)),
        Method("isPointInRange", 2, |cx| {
            let range = this(cx)?;
            let node = cx.node(0)?;
            let same = {
                let document = cx.world.document.borrow();
                document.root_of(node) == document.root_of(range.start.get().0)
            };
            if !same {
                return Ok(Value::FALSE);
            }
            let point = boundary(cx)?;
            let document = cx.world.document.borrow();
            let inside = compare(&document, point, range.start.get()) != Ordering::Less
                && compare(&document, point, range.end.get()) != Ordering::Greater;
            Ok(inside.into())
        }),
        Method("comparePoint", 2, |cx| {
            let range = this(cx)?;
            let node = cx.node(0)?;
            let same = {
                let document = cx.world.document.borrow();
                document.root_of(node) == document.root_of(range.start.get().0)
            };
            if !same {
                return cx.throw("WrongDocumentError", "The node is in another tree");
            }
            let point = boundary(cx)?;
            let document = cx.world.document.borrow();
            let place = if compare(&document, point, range.start.get()) == Ordering::Less {
                -1.0
            } else if compare(&document, point, range.end.get()) == Ordering::Greater {
                1.0
            } else {
                0.0
            };
            Ok(place.into())
        }),
        Method("intersectsNode", 1, |cx| {
            let (range, node) = (this(cx)?, cx.node(0)?);
            let document = cx.world.document.borrow();
            if document.root_of(node) != document.root_of(range.start.get().0) {
                return Ok(Value::FALSE);
            }
            let Some(parent) = document.parent(node) else { return Ok(Value::TRUE) };
            let index = document.index_of(node);
            let intersects = compare(&document, (parent, index), range.end.get()) == Ordering::Less
                && compare(&document, (parent, index + 1), range.start.get()) == Ordering::Greater;
            Ok(intersects.into())
        }),
        Method("toString", 0, |cx| {
            let range = this(cx)?;
            let text = to_text(&cx.world.document.borrow(), &range);
            cx.new_string(&text)
        }),
        Method("createContextualFragment", 1, crate::html::parsing::contextual_fragment),
        Method("getClientRects", 0, |cx| {
            let rects = rects(cx)?;
            crate::cssom::view::rect_list(cx, &rects)
        }),
        Method("getBoundingClientRect", 0, |cx| {
            let rects = rects(cx)?;
            let rect = crate::cssom::view::union(&rects);
            crate::cssom::geometry::new_rect(cx, rect)
        }),
    ]);

fn new_state(cx: &mut Cx, start: Point, end: Point) -> RangeState {
    let live = Rc::new(LiveRange::new(start, end));
    cx.world.ranges.borrow_mut().push(Rc::downgrade(&live));
    RangeState { live, world: cx.world.clone() }
}

pub fn create(cx: &mut Cx, start: Point, end: Point) -> JsResult {
    let state = new_state(cx, start, end);
    cx.create("Range", state)
}

pub fn this(cx: &mut Cx) -> JsResult<Rc<LiveRange>> {
    Ok(cx.state::<RangeState>()?.live.clone())
}

/// <https://dom.spec.whatwg.org/#concept-node-length>
pub fn length(document: &Document, node: NodeId) -> u32 {
    match document.data(node) {
        Some(NodeData::Doctype { .. } | NodeData::Attribute { .. }) | None => 0,
        Some(NodeData::Text(t) | NodeData::CData(t) | NodeData::Comment(t)) => text::length(t),
        Some(NodeData::ProcessingInstruction { data, .. }) => text::length(data),
        Some(_) => document.children(node).count() as u32,
    }
}

/// The node and offset in the first two arguments.
fn boundary(cx: &mut Cx) -> JsResult<Point> {
    let (node, offset) = (cx.node(0)?, cx.ulong(1)?);
    check_point(cx, node, offset)?;
    Ok((node, offset))
}

pub fn check_point(cx: &mut Cx, node: NodeId, offset: u32) -> JsResult<()> {
    let (is_doctype, length) = {
        let document = cx.world.document.borrow();
        (matches!(document.data(node), Some(NodeData::Doctype { .. })), length(&document, node))
    };
    if is_doctype {
        return cx.throw("InvalidNodeTypeError", "A range cannot be in a document type");
    }
    if offset > length {
        return cx.throw("IndexSizeError", "The offset is larger than the length of the node");
    }
    Ok(())
}

/// The parent and index of the node in the first argument.
fn around(cx: &mut Cx) -> JsResult<Point> {
    let node = cx.node(0)?;
    let place = {
        let document = cx.world.document.borrow();
        document.parent(node).map(|parent| (parent, document.index_of(node)))
    };
    match place {
        Some(place) => Ok(place),
        None => cx.throw("InvalidNodeTypeError", "The node has no parent"),
    }
}

/// <https://dom.spec.whatwg.org/#concept-range-bp-position>
pub fn compare(document: &Document, a: Point, b: Point) -> Ordering {
    if a.0 == b.0 {
        return a.1.cmp(&b.1);
    }
    // The child of `outer` that the inner node is in.
    let child_towards = |outer: NodeId, inner: NodeId| {
        std::iter::once(inner).chain(document.ancestors(inner)).find(|n| document.parent(*n) == Some(outer))
    };
    if let Some(child) = child_towards(a.0, b.0) {
        return if document.index_of(child) < a.1 { Ordering::Greater } else { Ordering::Less };
    }
    if let Some(child) = child_towards(b.0, a.0) {
        return if document.index_of(child) < b.1 { Ordering::Less } else { Ordering::Greater };
    }
    document.compare(a.0, b.0)
}

/// The same for points that can be in different shadow trees. A shadow tree is
/// after the start of its host, and before what else is in that.
pub fn compare_composed(document: &Document, a: Point, b: Point) -> Ordering {
    let hosts = |(node, _): Point| {
        std::iter::successors(Some(node), |node| document.host(document.root_of(*node))).collect::<Vec<_>>()
    };
    let (above_a, above_b) = (hosts(a), hosts(b));
    for (i, x) in above_a.iter().enumerate() {
        let root = document.root_of(*x);
        let Some(k) = above_b.iter().position(|y| document.root_of(*y) == root) else { continue };
        let y = above_b[k];
        return match (i, k) {
            (0, 0) => compare(document, a, b),
            (0, _) if a.0 == y => {
                if a.1 == 0 {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (_, 0) if b.0 == *x => {
                if b.1 == 0 {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (0, _) => compare(document, a, (y, 0)),
            (_, 0) => compare(document, (*x, 0), b),
            _ => compare(document, (*x, 0), (y, 0)),
        };
    }
    document.compare(a.0, b.0)
}

fn set_start(cx: &mut Cx, point: Point) -> JsResult {
    let range = this(cx)?;
    let document = cx.world.document.borrow();
    let collapse = document.root_of(point.0) != document.root_of(range.start.get().0)
        || compare(&document, point, range.end.get()) == Ordering::Greater;
    range.move_to(&cx.world, point, if collapse { point } else { range.end.get() });
    Ok(Value::Undefined)
}

fn set_end(cx: &mut Cx, point: Point) -> JsResult {
    let range = this(cx)?;
    let document = cx.world.document.borrow();
    let collapse = document.root_of(point.0) != document.root_of(range.start.get().0)
        || compare(&document, point, range.start.get()) == Ordering::Less;
    range.move_to(&cx.world, if collapse { point } else { range.start.get() }, point);
    Ok(Value::Undefined)
}

fn common_ancestor(document: &Document, range: &LiveRange) -> NodeId {
    let (start, end) = (range.start.get().0, range.end.get().0);
    std::iter::once(start)
        .chain(document.ancestors(start))
        .find(|n| document.is_inclusive_descendant(end, *n))
        .unwrap_or(start)
}

fn is_text(document: &Document, node: NodeId) -> bool {
    matches!(document.data(node), Some(NodeData::Text(_) | NodeData::CData(_)))
}

pub fn to_text(document: &Document, range: &LiveRange) -> String {
    let ((start, from), (end, to)) = (range.start.get(), range.end.get());
    let own = |node: NodeId| document.text(node).unwrap_or("");
    if start == end && is_text(document, start) {
        return text::slice(own(start), from, to.saturating_sub(from));
    }
    let mut out = String::new();
    if is_text(document, start) {
        out += &text::slice(own(start), from, u32::MAX - from);
    }
    for node in contained(document, range) {
        out += if is_text(document, node) { own(node) } else { "" };
    }
    if is_text(document, end) {
        out += &text::slice(own(end), 0, to);
    }
    out
}

/// A document selection and a plain-text copy use rendered text. Only an
/// embedder without layout needs the DOM string. An empty rendered selection
/// can contain hidden or unselectable nodes and must stay empty.
pub fn rendered_text(cx: &Cx, start: Point, end: Point) -> String {
    if start == end {
        return String::new();
    }
    cx.view_of(start.0)
        .selected_text(start, end)
        .unwrap_or_else(|| to_text(&cx.world.document.borrow(), &LiveRange::new(start, end)))
}

/// Every node that is completely in the range.
pub fn contained<'a>(document: &'a Document, range: &LiveRange) -> impl Iterator<Item = NodeId> + 'a {
    let (start, end) = (range.start.get(), range.end.get());
    let first = match document.children(start.0).nth(start.1 as usize) {
        Some(child) => Some(child),
        None => document.next_outside(start.0),
    };
    // The first node after all that are in the range.
    let last = match document.children(end.0).nth(end.1 as usize) {
        Some(child) => Some(child),
        None if document.first_child(end.0).is_some() => document.next_outside(end.0),
        None => Some(end.0),
    };
    // Nothing is between two places in the same text.
    let first =
        first.filter(|_| start.0 != end.0 || start.1 < end.1 && document.first_child(end.0).is_some());
    std::iter::successors(first, |n| document.next_in_tree(*n))
        .take_while(move |n| Some(*n) != last)
        // Those around the end are only partly in it.
        .filter(move |n| !document.is_inclusive_descendant(end.0, *n))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Extract {
    Delete,
    Take,
    Copy,
}

/// <https://dom.spec.whatwg.org/#concept-range-extract>, and the similar
/// algorithms that delete or copy.
fn extract(cx: &mut Cx, range: &LiveRange, how: Extract) -> JsResult<Option<NodeId>> {
    let (start, end) = (range.start.get(), range.end.get());
    let fragment = (how != Extract::Delete).then(|| mutation::create_in(cx, start.0, NodeData::Fragment));
    if start == end {
        return Ok(fragment);
    }
    if how != Extract::Delete {
        let has_doctype = {
            let document = cx.world.document.borrow();
            let ancestor = common_ancestor(&document, range);

            contained(&document, range).any(|n| {
                document.parent(n) == Some(ancestor)
                    && matches!(document.data(n), Some(NodeData::Doctype { .. }))
            })
        };
        if has_doctype {
            return cx.throw("HierarchyRequestError", "A document type cannot be moved");
        }
    }
    // Where the range ends up.
    let after = {
        let document = cx.world.document.borrow();
        if document.is_inclusive_descendant(end.0, start.0) {
            start
        } else {
            let mut reference = start.0;
            while let Some(parent) = document.parent(reference) {
                if document.is_inclusive_descendant(end.0, parent) {
                    break;
                }
                reference = parent;
            }
            document.parent(reference).map_or(start, |parent| (parent, document.index_of(reference) + 1))
        }
    };
    extract_into(cx, start, end, fragment, how)?;
    if how != Extract::Copy {
        range.move_to(&cx.world, after, after);
    }
    Ok(fragment)
}

/// Takes what is between two points into `fragment`. Goes one level deeper for
/// each element that is cut, which the depth of the tree limits.
fn extract_into(
    cx: &mut Cx,
    start: Point,
    end: Point,
    fragment: Option<NodeId>,
    how: Extract,
) -> JsResult<()> {
    let is_data = |cx: &Cx, n: NodeId| mutation::character_data(cx, n).is_some();
    // Copies part of some text, and removes it.
    let cut = |cx: &mut Cx, node: NodeId, from: u32, to: u32| -> JsResult<()> {
        if let Some(fragment) = fragment {
            let copy = mutation::clone(cx, node, node, false);
            let all = mutation::character_data(cx, node).unwrap_or_default();
            if let Some(copy) = copy {
                mutation::set_data(cx, copy, &text::slice(&all, from, to.saturating_sub(from)))?;
                mutation::insert(cx, fragment, copy, None, true);
            }
        }
        if how != Extract::Copy {
            mutation::replace_data(cx, node, from, to.saturating_sub(from), "")?;
        }
        Ok(())
    };
    if start.0 == end.0 && is_data(cx, start.0) {
        return cut(cx, start.0, start.1, end.1);
    }
    let (first, last, inside) = {
        let document = cx.world.document.borrow();
        let ancestor = std::iter::once(start.0)
            .chain(document.ancestors(start.0))
            .find(|n| document.is_inclusive_descendant(end.0, *n))
            .unwrap_or(start.0);
        let towards = |inner: NodeId| {
            std::iter::once(inner)
                .chain(document.ancestors(inner))
                .find(|n| document.parent(*n) == Some(ancestor))
        };
        let first = towards(start.0);
        let last = towards(end.0);
        let from = match first {
            Some(first) => document.next_sibling(first),
            None => document.children(ancestor).nth(start.1 as usize),
        };
        let until = match last {
            Some(last) => Some(last),
            None => document.children(ancestor).nth(end.1 as usize),
        };
        let inside: Vec<NodeId> = std::iter::successors(from, |n| document.next_sibling(*n))
            .take_while(|n| Some(*n) != until)
            .collect();
        (first, last, inside)
    };
    let partly = |cx: &mut Cx, node: NodeId, from: Point, to: Point| -> JsResult<()> {
        if is_data(cx, node) {
            return cut(
                cx,
                node,
                if from.0 == node { from.1 } else { 0 },
                if to.0 == node { to.1 } else { u32::MAX },
            );
        }
        let copy = match fragment {
            Some(fragment) => {
                let copy = mutation::clone(cx, node, node, false);
                if let Some(copy) = copy {
                    mutation::insert(cx, fragment, copy, None, true);
                }
                copy
            }
            None => None,
        };
        extract_into(cx, from, to, copy, how)
    };
    if let Some(first) = first {
        let end = length(&cx.world.document.borrow(), first);
        partly(cx, first, start, (first, end))?;
    }
    for child in inside {
        match (fragment, how) {
            (Some(fragment), Extract::Copy) => {
                if let Some(copy) = mutation::clone(cx, child, child, true) {
                    mutation::insert(cx, fragment, copy, None, true);
                }
            }
            (Some(fragment), _) => mutation::insert(cx, fragment, child, None, true),
            (None, _) => mutation::remove(cx, child, true),
        }
    }
    if let Some(last) = last {
        partly(cx, last, (last, 0), end)?;
    }
    Ok(())
}

/// <https://dom.spec.whatwg.org/#concept-range-insert>
fn insert_node(cx: &mut Cx, range: &LiveRange, node: NodeId) -> JsResult<()> {
    let (start, offset) = range.start.get();
    let (is_text, parent_of_text, kind) = {
        let document = cx.world.document.borrow();
        (is_text(&document, start), document.parent(start), super::node::node_type(document.data(start)))
    };
    if matches!(kind, 7 | 8) || (is_text && parent_of_text.is_none()) || start == node {
        return cx.throw("HierarchyRequestError", "The node cannot be inserted there");
    }
    let mut reference =
        if is_text { Some(start) } else { cx.world.document.borrow().children(start).nth(offset as usize) };
    let parent = if is_text { parent_of_text.unwrap_or(start) } else { start };
    mutation::ensure_valid(cx, parent, node, mutation::Insertion::Before(reference))?;
    if is_text {
        reference = Some(super::character_data::split(cx, start, offset)?);
    }
    if reference == Some(node) {
        reference = cx.world.document.borrow().next_sibling(node);
    }
    if cx.world.document.borrow().parent(node).is_some() {
        mutation::remove(cx, node, true);
    }
    let mut end = {
        let document = cx.world.document.borrow();
        reference.map_or_else(|| length(&document, parent), |r| document.index_of(r))
    };
    let is_fragment = mutation::is_fragment(cx.world.document.borrow().data(node));
    end += if is_fragment { length(&cx.world.document.borrow(), node) } else { 1 };
    mutation::pre_insert(cx, parent, node, reference)?;
    if range.start.get() == range.end.get() {
        range.move_to(&cx.world, range.start.get(), (parent, end));
    }
    Ok(())
}

/// <https://drafts.csswg.org/cssom-view/#dom-range-getclientrects>
fn rects(cx: &mut Cx) -> JsResult<Vec<Rect>> {
    let range = this(cx)?;
    Ok(areas(cx, &range))
}

/// The boxes around what is in a range.
pub fn areas(cx: &Cx, range: &LiveRange) -> Vec<Rect> {
    let (start, end) = (range.start.get(), range.end.get());
    let nodes: Vec<(NodeId, Option<NodeId>)> = {
        let document = cx.world.document.borrow();
        let edge = |(node, _): Point| is_text(&document, node).then_some((node, None));
        let mut nodes: Vec<_> = edge(start).into_iter().collect();
        nodes.extend(contained(&document, range).map(|node| (node, document.parent(node))));
        nodes.extend(edge(end).filter(|_| start.0 != end.0));
        nodes
    };
    // The boxes of an element stand for those of the elements in it.
    let mut covered: HashSet<NodeId> = HashSet::new();
    let mut found = Vec::new();
    for (node, parent) in nodes {
        if is_text(&cx.world.document.borrow(), node) {
            let first = if start.0 == node { start.1 } else { 0 };
            let last = if end.0 == node { end.1 } else { length(&cx.world.document.borrow(), node) };
            found.extend(cx.view_of(node).text_boxes(node, first..last));
        } else if parent.is_some_and(|parent| covered.contains(&parent)) {
            covered.insert(node);
        } else {
            let boxes = cx.view_of(node).measured_boxes(node);
            // Those with `display: contents` have none.
            if !boxes.is_empty() {
                covered.insert(node);
            }
            found.extend(boxes);
        }
    }
    found
}

// Ranges follow changes of the tree.

fn each(world: &World, change: impl Fn(Point) -> Point) {
    for range in world.ranges.borrow().iter().filter_map(std::rc::Weak::upgrade) {
        range.move_to(world, change(range.start.get()), change(range.end.get()));
    }
}

/// `count` nodes are about to come before one.
pub fn inserting(world: &World, parent: NodeId, before: NodeId, count: u32) {
    if world.ranges.borrow().is_empty() {
        return;
    }
    let document = world.document.borrow();
    let index = Lazily::new(|| document.index_of(before));
    each(world, |(node, offset)| {
        (node, if node == parent && offset > 0 && offset > *index { offset + count } else { offset })
    });
}

pub fn removing(world: &World, node: NodeId, parent: NodeId) {
    if world.ranges.borrow().is_empty() {
        return;
    }
    let document = world.document.borrow();
    let index = Lazily::new(|| document.index_of(node));
    each(world, |point| without(&document, point, node, parent, &index));
}

/// Counting siblings takes time, and few points need that.
type Lazily<F> = std::cell::LazyCell<u32, F>;

/// Where a point is once a node left its parent.
fn without<F: FnOnce() -> u32>(
    document: &Document,
    (container, offset): Point,
    node: NodeId,
    parent: NodeId,
    index: &Lazily<F>,
) -> Point {
    if container == parent {
        (container, if offset > 0 && offset > **index { offset - 1 } else { offset })
    } else if document.is_inclusive_descendant(container, node) {
        (parent, **index)
    } else {
        (container, offset)
    }
}

pub fn replaced(world: &World, node: NodeId, offset: u32, count: u32, length: u32) {
    each(world, |(container, at)| {
        if container != node || at <= offset {
            (container, at)
        } else if at <= offset + count {
            (container, offset)
        } else {
            (container, at + length - count)
        }
    });
}

/// `from`'s text now starts at an offset of `into`.
pub fn merged(world: &World, from: NodeId, into: NodeId, start: u32) {
    let document = world.document.borrow();
    let place = document.parent(from).map(|parent| (parent, document.index_of(from)));
    each(world, |(container, at)| {
        if container == from {
            (into, start + at)
        } else if Some((container, at)) == place {
            (into, start)
        } else {
            (container, at)
        }
    });
}

/// The text of `node` from `offset` on is now in `new`.
pub fn split(world: &World, node: NodeId, offset: u32, new: NodeId) {
    let document = world.document.borrow();
    let place = document.parent(node).map(|parent| (parent, document.index_of(node) + 1));
    each(world, |(container, at)| {
        if container == node && at > offset {
            (new, at - offset)
        } else if Some((container, at)) == place {
            (container, at + 1)
        } else {
            (container, at)
        }
    });
}

// The selection.

/// The selection of a document. `range` is a `Range` object, or null.
pub struct Selection {
    document: NodeId,
    range: Cell<Value>,
    backwards: Cell<bool>,
}

/// The host can read the selection without entering a JS realm. Keep a weak
/// link to its public range so script changes to either endpoint count too.
pub struct FieldSelection {
    node: NodeId,
    range: Option<std::rc::Weak<LiveRange>>,
}

pub fn field_selection(world: &World, document: NodeId) -> Option<NodeId> {
    let info = world.info(document);
    let field = info.field_selection.borrow();
    let field = field.as_ref()?;
    let tree = world.document.borrow();
    if !tree.contains(field.node) {
        return None;
    }
    if let Some(range) = &field.range {
        let live = range.upgrade()?;
        if !at_control(&tree, &live, field.node) {
            return None;
        }
    }
    (tree.shadow_including_root(field.node) == document).then_some(field.node)
}

impl State for Selection {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.range.get());
    }
}

impl Selection {
    /// Replacing a range and moving the selection are separate operations. In
    /// particular, collapse() must replace even an identical script-held Range.
    fn replace(&self, cx: &Cx, range: Value, backwards: bool, control: Option<NodeId>) -> bool {
        let old = cx.state_of::<RangeState>(self.range.replace(range));
        let old_backwards = self.backwards.replace(backwards);
        let info = cx.world.info(self.document);
        let old_control = info.field_selection.take();
        if let Some(old) = &old {
            old.live.selected.set(None);
        }
        // A field paints its own selection and notifies its own listeners.
        let live = cx.state_of::<RangeState>(range).map(|r| r.live.clone());
        if let Some(node) = control {
            let range = live.as_ref().map(Rc::downgrade);
            info.field_selection.replace(Some(FieldSelection { node, range }));
            cx.view_of(self.document).set_selection(None);
            return false;
        }
        if let Some(live) = &live {
            live.selected.set(Some(self.document));
        }
        let ends = |r: &LiveRange| (r.start.get(), r.end.get());
        let moved = old_control.is_some()
            || old_backwards != backwards
            || old.as_ref().map(|r| ends(&r.live)) != live.as_deref().map(ends);
        cx.view_of(self.document).set_selection(live);
        if moved {
            document_changed(&cx.world, self.document);
        }
        moved
    }
}

pub fn new_selection(cx: &mut Cx, document: NodeId) -> JsResult {
    let state = Selection { document, range: Cell::new(Value::Null), backwards: Cell::new(false) };
    cx.create("Selection", state)
}

fn selected(cx: &mut Cx) -> JsResult<Option<Rc<LiveRange>>> {
    let selection = cx.state::<Selection>()?;
    let range = cx.state_of::<RangeState>(selection.range.get()).map(|r| r.live.clone());
    // One that left the document is not selected any more.
    let document = cx.world.document.borrow();
    Ok(range.filter(|r| document.shadow_including_root(r.start.get().0) == selection.document))
}

fn end_point(cx: &mut Cx, focus: bool) -> JsResult<Option<Point>> {
    let backwards = cx.state::<Selection>()?.backwards.get();
    Ok(selected(cx)?.map(|r| if focus != backwards { r.end.get() } else { r.start.get() }))
}

/// A script replacing or clearing the document range takes precedence
/// over the selection the control remembers for the next edit.
pub fn select_control(cx: &mut Cx, node: NodeId) {
    let owner = {
        let tree = cx.world.document.borrow();
        let owner = tree.owner(node);
        if tree.interaction().focused != Some(node) {
            return;
        }
        owner
    };
    if field_selection(&cx.world, owner) == Some(node) {
        return;
    }
    with_selection(cx, owner, |cx| {
        let selection = cx.state::<Selection>().ok()?;
        // A shadow field can own native Copy and Cut without exposing its
        // position or its private text to the document's Selection.
        if cx.world.document.borrow().root_of(node) != owner {
            selection.replace(cx, Value::Null, false, Some(node));
            return Some(());
        }
        let point = {
            let tree = cx.world.document.borrow();
            (tree.parent(node)?, tree.index_of(node))
        };
        let range = create(cx, point, point).ok()?;
        selection.replace(cx, range, false, Some(node));
        Some(())
    });
}

fn at_control(tree: &Document, range: &LiveRange, node: NodeId) -> bool {
    let (parent, at) = range.start.get();
    range.end.get() == (parent, at) && tree.parent(node) == Some(parent) && tree.index_of(node) == at
}

fn selected_control(cx: &Cx, range: &LiveRange) -> Option<NodeId> {
    let selection = cx.state_of::<Selection>(cx.this)?;
    let node = field_selection(&cx.world, selection.document)?;
    let tree = cx.world.document.borrow();
    // Moving focus to a toolbar button preserves the selection. Entering
    // another editor, even in a child frame, makes its own selection current.
    if let Some(other) = tree.interaction().focused
        && other != node
        && (tree.owner(other) != selection.document || tree.element(other)?.is_text_control())
    {
        return None;
    }
    if tree.root_of(node) != selection.document
        || !at_control(&tree, range, node)
        || !crate::html::input::reachable(cx, node)
    {
        return None;
    }
    let element = tree.element(node)?;
    let (start, end) = element.extra.as_ref()?.selection;
    (start != end && element.is_text_control()).then_some(node)
}

/// Whether the current selection still represents text inside a control.
pub fn has_selected_control(cx: &mut Cx) -> bool {
    let Ok(Some(range)) = selected(cx) else { return false };
    selected_control(cx, &range).is_some()
}

/// Selects from one point to another, in whatever order they are.
pub fn select(cx: &mut Cx, anchor: Point, focus: Point) -> JsResult {
    set_points(cx, anchor, focus)?;
    Ok(Value::Undefined)
}

fn set_points(cx: &mut Cx, anchor: Point, focus: Point) -> JsResult<bool> {
    let selection = cx.state::<Selection>()?;
    let backwards = {
        let document = cx.world.document.borrow();
        if document.shadow_including_root(focus.0) != selection.document
            || anchor.0 != focus.0 && document.shadow_including_root(anchor.0) != selection.document
        {
            return Ok(false);
        }
        compare_composed(&document, focus, anchor) == Ordering::Less
    };
    let range = if backwards { create(cx, focus, anchor)? } else { create(cx, anchor, focus)? };
    Ok(selection.replace(cx, range, backwards, None))
}

/// A page can put the caret in an editor without first calling focus().
/// Let blur and focus listeners see the new range and replace it themselves.
/// Internal caret updates (e.g. during focus or an edit) never request focus.
fn script_select(cx: &mut Cx, anchor: Point, focus: Point) -> JsResult {
    if set_points(cx, anchor, focus)? {
        crate::html::focus::for_selection(cx, anchor.0, focus.0);
    }
    Ok(Value::Undefined)
}

/// Makes the selection of a document `this` while `run` does something with it.
pub fn with_selection<T>(cx: &mut Cx, document: NodeId, run: impl FnOnce(&mut Cx) -> T) -> Option<T> {
    let realm = cx.world.window_for(document)?.realm;
    cx.in_realm(realm, |cx| {
        let before = cx.this;
        let made = cx.wrap(document).and_then(|object| {
            cx.this = object;
            cx.cached("selection", |cx| new_selection(cx, document))
        });
        let result = made.ok().map(|selection| {
            cx.this = selection;
            run(cx)
        });
        cx.this = before;
        result
    })
}

// A fragment parser in a normal editing host ignores orphan table tags.
// Supply only the missing containers, from the inside out. A range inside
// one cell has no table parts to restore, even if it spans styled text.
fn table_context(tree: &Document, common: NodeId) -> &'static [&'static str] {
    let Some(element) = tree.element(common) else { return &[] };
    if element.is_html("tr") {
        let section = tree.parent(common).and_then(|n| tree.element(n));
        return match section {
            Some(e) if e.is_html("thead") => &["tr", "thead", "table"],
            Some(e) if e.is_html("tfoot") => &["tr", "tfoot", "table"],
            _ => &["tr", "tbody", "table"],
        };
    }
    if element.is_html("thead") {
        &["thead", "table"]
    } else if element.is_html("tbody") {
        &["tbody", "table"]
    } else if element.is_html("tfoot") {
        &["tfoot", "table"]
    } else if element.is_html("table") {
        &["table"]
    } else {
        &[]
    }
}

// A range across sibling items omits the list itself. Count only direct
// items, using the same integer and saturation rules as layout counters.
fn list_context(tree: &Document, common: NodeId, start: Point) -> Option<spook_dom::Element> {
    let list = tree.element(common)?;
    if list.is_html("ul") {
        return Some(spook_dom::Element::new("ul", Vec::new()));
    }
    if !list.is_html("ol") {
        return None;
    }
    let offset = if start.0 == common {
        start.1
    } else {
        let child = std::iter::once(start.0)
            .chain(tree.ancestors(start.0))
            .find(|node| tree.parent(*node) == Some(common))?;
        tree.index_of(child)
    };
    let items = || {
        tree.children(common).enumerate().filter_map(|(index, node)| {
            let item = tree.element(node)?;
            item.is_html("li").then_some((index, item))
        })
    };
    let reversed = list.attr("reversed").is_some();
    let number = |s: &str| s.trim().parse::<i32>().ok();
    let mut ordinal = list
        .attr("start")
        .and_then(number)
        .unwrap_or_else(|| if reversed { i32::try_from(items().count()).unwrap_or(i32::MAX) } else { 1 });
    for (index, item) in items() {
        if let Some(value) = item.attr("value").and_then(number) {
            ordinal = value;
        }
        if index >= offset as usize {
            break;
        }
        ordinal = ordinal.saturating_add(if reversed { -1 } else { 1 });
    }
    let mut attrs = Vec::new();
    if reversed || ordinal != 1 {
        attrs.push(spook_dom::Attribute::new("start", ordinal.to_string()));
    }
    if reversed {
        attrs.push(spook_dom::Attribute::new("reversed", ""));
    }
    if let Some(kind @ ("1" | "a" | "A" | "i" | "I")) = list.attr("type") {
        attrs.push(spook_dom::Attribute::new("type", kind));
    }
    Some(spook_dom::Element::new("ol", attrs))
}

fn wrap_clipboard_contents(tree: &mut Document, fragment: NodeId, wrapper: NodeId) {
    let children: Vec<_> = tree.children(fragment).collect();
    for child in children {
        tree.append(wrapper, child);
    }
    tree.append(fragment, wrapper);
}

/// The markup of what is between two places, for the clipboard.
pub fn to_html(cx: &mut Cx, start: Point, end: Point) -> Option<String> {
    let range = LiveRange::new(start, end);
    let fragment = extract(cx, &range, Extract::Copy).ok()??;
    // cloneContents stops below the common ancestor. Restore only the
    // enclosing inline context, never unselected children or the editor.
    let (wrappers, table, list, quote_depth) = {
        let tree = cx.world.document.borrow();
        let common = common_ancestor(&tree, &range);
        let host = crate::editing::host_of(&tree, start.0);
        let mut wrappers = Vec::new();
        let mut quote_depth = 0;
        if host == crate::editing::host_of(&tree, end.0)
            && !host.is_some_and(|node| crate::editing::takes_only_text(&tree, node))
        {
            // The range already cloned quotes below its common ancestor.
            // Restore shared quotes only for block fragments, leaving an
            // inline excerpt inside a single paragraph inline.
            let quoted = |n| tree.element(n).is_some_and(|e| e.is_html("blockquote"));
            if quoted(common)
                || tree.children(fragment).any(|n| {
                    tree.element(n).is_some_and(|e| {
                        e.is_html(&e.name) && crate::editing::NO_PARAGRAPH_CHILDREN.contains(&e.name.as_str())
                    })
                })
            {
                for node in std::iter::once(common).chain(tree.ancestors(common)) {
                    if tree.is_inert(node) {
                        break;
                    }
                    if quoted(node) {
                        quote_depth += 1;
                    }
                    if Some(node) == host {
                        break;
                    }
                }
            }
            let mut preformatted = false;
            for node in std::iter::once(common).chain(tree.ancestors(common)) {
                if tree.is_inert(node) {
                    break;
                }
                let Some(element) = tree.element(node) else { continue };
                // A pre can itself be the editing host. Keep its whitespace
                // context, but never continue into the surrounding page.
                if element.is_html("pre") {
                    wrappers.push(node);
                    preformatted = true;
                    break;
                }
                if Some(node) == host
                    || !element.is_html(&element.name)
                    || !matches!(
                        element.name.as_str(),
                        "a" | "b"
                            | "strong"
                            | "i"
                            | "em"
                            | "u"
                            | "s"
                            | "strike"
                            | "del"
                            | "ins"
                            | "span"
                            | "font"
                            | "mark"
                            | "sub"
                            | "sup"
                            | "code"
                            | "small"
                            | "big"
                    )
                {
                    break;
                }
                wrappers.push(node);
            }
            // Static code examples also need their pre and inline markup.
            if host.is_none() && !preformatted {
                wrappers.clear();
            }
        }
        (wrappers, table_context(&tree, common), list_context(&tree, common, start), quote_depth)
    };
    for &node in &wrappers {
        let copy = mutation::clone(cx, node, node, false)?;
        let mut tree = cx.world.document.borrow_mut();
        // Don't export editor IDs, event handlers or application data.
        tree.element_mut(copy)?.attributes.retain(|attr| {
            matches!(
                attr.name.as_str(),
                "href" | "title" | "style" | "color" | "face" | "size" | "dir" | "lang"
            )
        });
        wrap_clipboard_contents(&mut tree, fragment, copy);
    }
    // Synthetic containers carry no editor IDs, handlers or unrelated cells.
    for &name in table {
        let data = NodeData::Element(spook_dom::Element::new(name, Vec::new()));
        let wrapper = mutation::create_in(cx, fragment, data);
        wrap_clipboard_contents(&mut cx.world.document.borrow_mut(), fragment, wrapper);
    }
    if let Some(list) = list {
        let ordered = list.is_html("ol");
        let wrapper = mutation::create_in(cx, fragment, NodeData::Element(list));
        let mut tree = cx.world.document.borrow_mut();
        let items: Vec<_> = tree.children(fragment).collect();
        for item in items {
            let Some(li) = tree.element_mut(item).filter(|e| e.is_html("li")) else { continue };
            li.attributes.retain(|a| match a.name.as_str() {
                "value" => ordered && a.value.trim().parse::<i32>().is_ok(),
                "style" | "title" | "dir" | "lang" => true,
                _ => false,
            });
        }
        wrap_clipboard_contents(&mut tree, fragment, wrapper);
    }
    // Recreate structure without copying source IDs, attributes or cite URLs.
    for _ in 0..quote_depth {
        let data = NodeData::Element(spook_dom::Element::new("blockquote", Vec::new()));
        let quote = mutation::create_in(cx, fragment, data);
        wrap_clipboard_contents(&mut cx.world.document.borrow_mut(), fragment, quote);
    }
    let base = cx.world.base_url(start.0);
    crate::html::clipboard::prepare_copy(&mut cx.world.document.borrow_mut(), fragment, &base);
    let document = cx.world.document.borrow();
    Some(spook_html::serialize_children(&document, fragment, &|_| false, &|_| false, &|_| false))
}

/// Where the selection of a document was started and where it ends.
pub fn ends_of(cx: &mut Cx, document: NodeId) -> Option<(Point, Point)> {
    with_selection(cx, document, |cx| Some((end_point(cx, false).ok()??, end_point(cx, true).ok()??)))?
}

/// <https://w3c.github.io/selection-api/#scheduling-selectionchange-event>
fn schedule(world: &World, window: &Rc<Window>, node: NodeId, target: Value, bubbles: bool) {
    if window.selection_changes.borrow_mut().insert(node) {
        world.queue_for(Some(window), vec![target], move |cx, values| {
            // A listener can schedule the next change, including on this target.
            cx.window().selection_changes.borrow_mut().remove(&node);
            super::events::fire(cx, values[0], "selectionchange", bubbles, false);
        });
    }
}

fn document_changed(world: &World, document: NodeId) {
    // A document with a Selection has a wrapper, which holds that Selection.
    if let Some(window) = world.window_for(document)
        && let Some(target) = world.wrapper(document)
    {
        schedule(world, &window, document, target.into(), false);
    }
}

pub fn control_changed(cx: &mut Cx, node: NodeId) {
    let target = {
        let tree = cx.world.document.borrow();
        if matches!(tree.data(tree.root_of(node)), Some(NodeData::ShadowRoot { .. })) {
            tree.owner(node)
        } else {
            node
        }
    };
    if let Ok(value) = cx.wrap(target) {
        let window = cx.world.window_for(target).unwrap_or_else(|| cx.window());
        schedule(&cx.world, &window, target, value, target == node);
    }
}

/// <https://w3c.github.io/selection-api/#dom-selection-modify>
fn modify(cx: &mut Cx) -> JsResult {
    let [how, way, by] = [cx.string(0)?, cx.string(1)?, cx.string(2)?].map(|word| word.to_ascii_lowercase());
    let forward = match way.as_str() {
        "forward" | "right" => true,
        "backward" | "left" => false,
        _ => return Ok(Value::Undefined),
    };
    let step = match by.as_str() {
        "character" => TextStep::Letter,
        "word" => TextStep::Word,
        "line" => TextStep::Line,
        "lineboundary" => TextStep::LineEnd,
        "documentboundary" => TextStep::Document,
        _ => return Ok(Value::Undefined),
    };
    let (Some(anchor), Some(focus)) = (end_point(cx, false)?, end_point(cx, true)?) else {
        return Ok(Value::Undefined);
    };
    {
        // While text is changed, only that counts.
        let document = cx.world.document.borrow();
        let focused = document
            .interaction()
            .focused
            .filter(|node| crate::html::elements::is_editable(&document, *node));
        if focused.is_some_and(|host| !document.is_inclusive_descendant(focus.0, host)) {
            return Ok(Value::Undefined);
        }
    }
    let Some(to) = crate::editing::next_caret(cx, focus, step, forward) else { return Ok(Value::Undefined) };
    match how.as_str() {
        "extend" => select(cx, anchor, to),
        "move" => select(cx, to, to),
        _ => Ok(Value::Undefined),
    }
}

fn collapse(cx: &mut Cx) -> JsResult {
    let Some(node) = cx.nullable_node(0)? else { return clear(cx) };
    let offset = cx.ulong(1)?;
    check_point(cx, node, offset)?;
    script_select(cx, (node, offset), (node, offset))
}

pub fn clear(cx: &mut Cx) -> JsResult {
    let selection = cx.state::<Selection>()?;
    if selection.range.get() != Value::Null
        || cx.world.info(selection.document).field_selection.borrow().is_some()
    {
        selection.replace(cx, Value::Null, false, None);
    }
    Ok(Value::Undefined)
}

/// <https://w3c.github.io/selection-api/#dom-selection-getcomposedranges>
fn composed_ranges(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let mut roots = Vec::new();
    if let Some(list) = cx.member(options, "shadowRoots")? {
        if !matches!(list, Value::Object(_)) {
            return cx.type_error("shadowRoots must be a sequence of ShadowRoot objects");
        }
        for value in cx.vm.values_of(list)? {
            let root = cx.node_of(value).filter(|n| cx.world.document.borrow().host(*n).is_some());
            let Some(root) = root else { return cx.type_error("Expected a ShadowRoot") };
            roots.push(root);
        }
    }
    let Some(range) = selected(cx)? else { return Ok(cx.vm.new_array(Vec::new()).into()) };
    // `selected` checks the start. A cross-tree end can leave the document
    // independently, for example when an editor removes its shadow host.
    let owner = cx.state::<Selection>()?.document;
    if cx.world.document.borrow().shadow_including_root(range.end.get().0) != owner {
        return Ok(cx.vm.new_array(Vec::new()).into());
    }
    // An unlisted shadow tree contributes its host as a whole. Supplying
    // a nested root also grants access to the shadow trees enclosing it.
    let rescope = |mut point: Point, end: bool| {
        let document = cx.world.document.borrow();
        loop {
            let root = document.root_of(point.0);
            let Some(host) = document.host(root) else { break };
            if roots.iter().any(|r| document.is_shadow_including_ancestor(root, *r)) {
                break;
            }
            let Some(parent) = document.parent(host) else { break };
            point = (parent, document.index_of(host) + u32::from(end));
        }
        point
    };
    let start = rescope(range.start.get(), false);
    let end = rescope(range.end.get(), true);
    let snapshot = new_static(cx, start, end);
    Ok(cx.vm.new_array(vec![snapshot]).into())
}

pub const SELECTION: Interface = interface("Selection").members(&[
    Get("anchorNode", |cx| {
        let point = end_point(cx, false)?;
        cx.wrap_opt(point.map(|p| p.0))
    }),
    Get("anchorOffset", |cx| Ok(f64::from(end_point(cx, false)?.map_or(0, |p| p.1)).into())),
    Get("focusNode", |cx| {
        let point = end_point(cx, true)?;
        cx.wrap_opt(point.map(|p| p.0))
    }),
    Get("focusOffset", |cx| Ok(f64::from(end_point(cx, true)?.map_or(0, |p| p.1)).into())),
    Get("isCollapsed", |cx| Ok(selected(cx)?.is_none_or(|r| r.start.get() == r.end.get()).into())),
    Get("rangeCount", |cx| Ok(if selected(cx)?.is_some() { 1.0 } else { 0.0 }.into())),
    Get("type", |cx| {
        let kind = match selected(cx)? {
            None => "None",
            Some(r) if r.start.get() == r.end.get() && selected_control(cx, &r).is_none() => "Caret",
            Some(_) => "Range",
        };
        cx.new_string(kind)
    }),
    Get("direction", |cx| {
        let backwards = cx.state::<Selection>()?.backwards.get();
        let direction = match selected(cx)? {
            None => "none",
            Some(r) if r.start.get() == r.end.get() && selected_control(cx, &r).is_none() => "none",
            Some(_) if backwards => "backward",
            Some(_) => "forward",
        };
        cx.new_string(direction)
    }),
    Method("getRangeAt", 1, |cx| {
        let index = cx.ulong(0)?;
        if index != 0 || selected(cx)?.is_none() {
            return cx.throw("IndexSizeError", "There is no such range");
        }
        Ok(cx.state::<Selection>()?.range.get())
    }),
    Method("getComposedRanges", 0, composed_ranges),
    Method("addRange", 1, |cx| {
        let range = cx.arg(0);
        let Some(live) = cx.state_of::<RangeState>(range).map(|r| r.live.clone()) else {
            return cx.type_error("The argument is not a Range");
        };
        let selection = cx.state::<Selection>()?;
        let inside =
            cx.world.document.borrow().shadow_including_root(live.start.get().0) == selection.document;
        if inside && selected(cx)?.is_none() && selection.replace(cx, range, false, None) {
            crate::html::focus::for_selection(cx, live.start.get().0, live.end.get().0);
        }
        Ok(Value::Undefined)
    }),
    Method("removeRange", 1, |cx| {
        if cx.state_of::<RangeState>(cx.arg(0)).is_none() {
            return cx.type_error("The argument is not a Range");
        }
        if cx.state::<Selection>()?.range.get() != cx.arg(0) {
            return cx.throw("NotFoundError", "The range is not selected");
        }
        clear(cx)
    }),
    Method("removeAllRanges", 0, clear),
    Method("empty", 0, clear),
    Method("collapse", 1, collapse),
    Method("setPosition", 1, collapse),
    Method("collapseToStart", 0, |cx| match selected(cx)? {
        Some(range) => script_select(cx, range.start.get(), range.start.get()),
        None => cx.throw("InvalidStateError", "Nothing is selected"),
    }),
    Method("collapseToEnd", 0, |cx| match selected(cx)? {
        Some(range) => script_select(cx, range.end.get(), range.end.get()),
        None => cx.throw("InvalidStateError", "Nothing is selected"),
    }),
    Method("extend", 1, |cx| {
        let (node, offset) = (cx.node(0)?, cx.ulong(1)?);
        let document = cx.state::<Selection>()?.document;
        if cx.world.document.borrow().shadow_including_root(node) != document {
            return Ok(Value::Undefined);
        }
        let Some(anchor) = end_point(cx, false)? else {
            return cx.throw("InvalidStateError", "Nothing is selected");
        };
        check_point(cx, node, offset)?;
        script_select(cx, anchor, (node, offset))
    }),
    Method("setBaseAndExtent", 4, |cx| {
        let (anchor, from, focus, to) = (cx.node(0)?, cx.ulong(1)?, cx.node(2)?, cx.ulong(3)?);
        check_point(cx, anchor, from)?;
        check_point(cx, focus, to)?;
        script_select(cx, (anchor, from), (focus, to))
    }),
    Method("selectAllChildren", 1, |cx| {
        let node = cx.node(0)?;
        check_point(cx, node, 0)?;
        let count = cx.world.document.borrow().children(node).count() as u32;
        script_select(cx, (node, 0), (node, count))
    }),
    Method("modify", 0, modify),
    Method("deleteFromDocument", 0, |cx| {
        if let Some(range) = selected(cx)? {
            extract(cx, &range, Extract::Delete)?;
        }
        Ok(Value::Undefined)
    }),
    Method("containsNode", 1, |cx| {
        let (node, partly) = (cx.node(0)?, cx.bool(1));
        let Some(range) = selected(cx)? else { return Ok(Value::FALSE) };
        let document = cx.world.document.borrow();
        let Some(parent) = document.parent(node) else { return Ok(Value::FALSE) };
        let index = document.index_of(node);
        let (before, after) = ((parent, index), (parent, index + 1));
        let (start, end) = (range.start.get(), range.end.get());
        let found = if partly {
            compare(&document, before, end) == Ordering::Less
                && compare(&document, after, start) == Ordering::Greater
        } else {
            compare(&document, before, start) != Ordering::Less
                && compare(&document, after, end) != Ordering::Greater
        };
        Ok(found.into())
    }),
    Method("toString", 0, |cx| {
        let text = selected(cx)?.and_then(|range| {
            if let Some(node) = selected_control(cx, &range) {
                let document = cx.world.document.borrow();
                let field = document.element(node)?;
                if field.is_html("textarea")
                    || matches!(field.input_type(), "text" | "search" | "url" | "tel" | "email" | "number")
                {
                    return crate::html::input::selected_field_text(&document, node);
                }
                return None;
            }
            Some(rendered_text(cx, range.start.get(), range.end.get()))
        });
        cx.new_string(text.as_deref().unwrap_or(""))
    }),
]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn siblings_are_only_counted_for_points_among_them() {
        let document = spook_html::parse("<p>one<p>two<p>three<div>caret</div>");
        let body = document
            .descendants(document.root())
            .find(|n| document.element(*n).is_some_and(|e| e.is_html("body")));
        let body = body.unwrap();
        let children: Vec<NodeId> = document.children(body).collect();
        let text = |at: usize| document.first_child(children[at]).unwrap();
        let counted = Cell::new(0);
        let after = |point: Point, gone: usize| {
            let index = Lazily::new(|| {
                counted.set(counted.get() + 1);
                document.index_of(children[gone])
            });
            let points = [point; 3].map(|point| without(&document, point, children[gone], body, &index));
            assert_eq!(points, [points[0]; 3]);
            points[0]
        };
        // Those in other places stay there.
        assert_eq!(after((text(3), 2), 1), (text(3), 2));
        assert_eq!(after((children[3], 1), 2), (children[3], 1));
        assert_eq!(after((body, 0), 2), (body, 0));
        assert_eq!(counted.get(), 0);
        // The others need it, but once is enough.
        assert_eq!(after((text(1), 2), 1), (body, 1));
        assert_eq!(after((body, 3), 1), (body, 2));
        assert_eq!(after((body, 1), 1), (body, 1));
        assert_eq!(counted.get(), 3);
    }
}
