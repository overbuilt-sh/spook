//! What scripts ask elements about: where they are, what is in them and how
//! they are drawn.

use super::values::plain;
use super::{Data, Home, float, make, read};
use crate::dom::{collection, mutation, range};
use crate::embedder::{Embedder, Rect, SvgLetter};
use crate::webidl::Cx;
use spook_dom::{Namespace, NodeId};
use spook_js::{JsResult, Value};
use std::rc::Rc;

pub const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn is_svg(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    document.element(node).is_some_and(|e| e.namespace == Namespace::Svg)
}

/// The SVG elements around this one, from the inside.
fn around(cx: &mut Cx) -> JsResult<Vec<(NodeId, String)>> {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow();
    let elements = document.ancestors(node).map_while(|n| {
        let element = document.element(n).filter(|e| e.namespace == Namespace::Svg)?;
        // Nothing around it matters to its content.
        (element.name != "foreignObject").then(|| (n, element.name.clone()))
    });
    Ok(elements.collect())
}

pub fn owner(cx: &mut Cx) -> JsResult<Option<NodeId>> {
    let around = around(cx)?;
    Ok(around.into_iter().find(|(_, name)| name == "svg").map(|(node, _)| node))
}

pub fn viewport_element(cx: &mut Cx) -> JsResult<Option<NodeId>> {
    let mut around = around(cx)?.into_iter();
    Ok(around.find(|(_, name)| name == "svg").map(|(node, _)| node))
}

/// This element and what shows it.
fn this(cx: &mut Cx) -> JsResult<(NodeId, Rc<dyn Embedder>)> {
    let node = cx.this_node()?;
    super::smil::refresh(&cx.world);
    Ok((node, cx.view_of(node)))
}

pub fn create(cx: &mut Cx, data: Data) -> JsResult {
    make(cx, data, Home::default())
}

pub fn bounds(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let fills = cx.member(options, "fill")?.is_none_or(|value| cx.vm.to_boolean(value));
    let strokes = cx.member_bool(options, "stroke")?;
    let marks = cx.member_bool(options, "markers")?;
    let (node, view) = this(cx)?;
    let is_empty = !fills && !strokes && !marks;
    let bounds = if is_empty { Rect::default() } else { view.svg_bounds(node, strokes) };
    create(cx, Data::Rect(bounds))
}

pub fn matrix(cx: &mut Cx, to_page: bool) -> JsResult {
    let (node, view) = this(cx)?;
    create(cx, Data::Matrix(view.svg_matrix(node, to_page)))
}

/// `DOMPointInit`
fn point(cx: &mut Cx) -> JsResult<[f64; 2]> {
    let dict = cx.dict(0)?;
    let mut point = [0.0; 2];
    for (name, place) in ["x", "y"].into_iter().zip(&mut point) {
        if let Some(value) = cx.member(dict, name)? {
            *place = cx.vm.to_number(value)?;
        }
    }
    Ok(point)
}

pub fn contains(cx: &mut Cx, on_line: bool) -> JsResult {
    let point = point(cx)?;
    let (node, view) = this(cx)?;
    Ok((point.iter().all(|n| n.is_finite()) && view.svg_contains(node, point, on_line)).into())
}

fn track(cx: &mut Cx) -> JsResult<Option<spook_svg::Track>> {
    let (node, view) = this(cx)?;
    let outline = view.svg_outline(node);
    Ok((!outline.is_empty()).then(|| spook_svg::Track::new(&outline)))
}

pub fn total_length(cx: &mut Cx) -> JsResult {
    Ok(f64::from(track(cx)?.map_or(0.0, |track| track.length())).into())
}

pub fn point_at_length(cx: &mut Cx) -> JsResult {
    let distance = float(cx, 0)?;
    match track(cx)?.and_then(|track| track.at(distance)) {
        Some((point, _)) => create(cx, Data::Point(point.map(f64::from))),
        None => cx.throw("InvalidStateError", "The path is empty"),
    }
}

// Text.

fn letters(cx: &mut Cx) -> JsResult<Vec<Option<SvgLetter>>> {
    let (node, view) = this(cx)?;
    Ok(view.svg_letters(node))
}

pub fn letter_count(cx: &mut Cx) -> JsResult {
    Ok((letters(cx)?.len() as f64).into())
}

fn advance(letters: &[Option<SvgLetter>]) -> Value {
    f64::from(letters.iter().flatten().map(|letter| letter.advance).fold(0.0, |a, b| a + b) as f32).into()
}

pub fn text_length(cx: &mut Cx) -> JsResult {
    Ok(advance(&letters(cx)?))
}

/// The letters, and the index of one that has to be there.
fn letter_index(cx: &mut Cx) -> JsResult<(Vec<Option<SvgLetter>>, usize)> {
    let index = cx.ulong(0)? as usize;
    let letters = letters(cx)?;
    if index >= letters.len() {
        return cx.throw("IndexSizeError", "There is no such letter");
    }
    Ok((letters, index))
}

pub fn part_length(cx: &mut Cx) -> JsResult {
    let count = cx.ulong(1)? as usize;
    let (letters, start) = letter_index(cx)?;
    Ok(advance(&letters[start..letters.len().min(start.saturating_add(count))]))
}

fn letter(cx: &mut Cx) -> JsResult<Option<SvgLetter>> {
    let (letters, index) = letter_index(cx)?;
    Ok(letters[index])
}

pub fn letter_point(cx: &mut Cx, place: fn(&SvgLetter) -> [f64; 2]) -> JsResult {
    let point = letter(cx)?.as_ref().map(place).unwrap_or_default();
    create(cx, Data::Point(point))
}

pub fn letter_area(cx: &mut Cx) -> JsResult {
    let area = letter(cx)?.map(|letter| letter.area).unwrap_or_default();
    create(cx, Data::Rect(area))
}

pub fn letter_angle(cx: &mut Cx) -> JsResult {
    Ok(letter(cx)?.map_or(0.0, |letter| letter.angle).into())
}

pub fn letter_at(cx: &mut Cx) -> JsResult {
    let [x, y] = point(cx)?;
    // Later ones are on top.
    let found = letters(cx)?.iter().rposition(|letter| {
        letter.is_some_and(|SvgLetter { corners, advance, .. }| {
            // On which side of each edge it is.
            let sides = [0, 1, 2, 3].map(|n| {
                let ([ax, ay], [bx, by]) = (corners[n], corners[(n + 1) % 4]);
                (bx - ax) * (y - ay) - (by - ay) * (x - ax)
            });
            advance > 0.0 && (sides.iter().all(|side| *side >= 0.0) || sides.iter().all(|side| *side <= 0.0))
        })
    });
    Ok(found.map_or(-1.0, |index| index as f64).into())
}

// Areas.

fn area(cx: &mut Cx, index: usize) -> JsResult<Rect> {
    let argument = cx.arg(index);
    if !cx.is(argument, "DOMRectReadOnly") {
        return cx.type_error("The argument is not an SVGRect");
    }
    match read(cx, argument)? {
        Data::Rect(rect) => Ok(rect),
        _ => cx.type_error("The argument is not an SVGRect"),
    }
}

fn svg_argument(cx: &mut Cx, index: usize) -> JsResult<NodeId> {
    let node = cx.node(index)?;
    if is_svg(cx, node) { Ok(node) } else { cx.type_error("The argument is not an SVGElement") }
}

pub fn touching(cx: &mut Cx, enclosed: bool) -> JsResult {
    let area = area(cx, 0)?;
    let reference = if cx.arg(1).is_nullish() { None } else { Some(svg_argument(cx, 1)?) };
    let (svg, view) = this(cx)?;
    let mut found = view.svg_touching(svg, area, enclosed);
    if let Some(reference) = reference {
        let document = cx.world.document.borrow();
        found.retain(|node| document.ancestors(*node).any(|n| n == reference));
    }
    collection::list(cx, found)
}

pub fn touches(cx: &mut Cx, enclosed: bool) -> JsResult {
    let (node, area) = (svg_argument(cx, 0)?, area(cx, 1)?);
    let (svg, view) = this(cx)?;
    let found = view.svg_touching(svg, area, enclosed);
    let document = cx.world.document.borrow();
    // Those with others inside need all of them.
    let mut inside = document.descendants(node).filter(|n| document.element(*n).is_some());
    let is_group = |n: NodeId| {
        let element = document.element(n);
        element.is_some_and(|e| matches!(e.name.as_str(), "g" | "a" | "svg" | "switch"))
    };
    Ok(match is_group(node) {
        false => found.contains(&node),
        true => {
            let mut some = false;
            inside.all(|n| {
                let is_there = found.contains(&n);
                some |= is_there;
                is_there || is_group(n)
            }) && some
        }
    }
    .into())
}

pub fn deselect(cx: &mut Cx) -> JsResult {
    selection(cx)?;
    range::clear(cx)
}

/// Makes the selection of the document `this`.
fn selection(cx: &mut Cx) -> JsResult<()> {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow().owner(node);
    cx.this = cx.wrap(document)?;
    cx.this = cx.cached("selection", |cx| range::new_selection(cx, document))?;
    Ok(())
}

pub fn select_part(cx: &mut Cx) -> JsResult {
    let count = cx.ulong(1)? as usize;
    let (letters, start) = letter_index(cx)?;
    let end = letters.len().min(start.saturating_add(count));
    let mut shown = letters[start..end].iter().flatten();
    let Some(first) = shown.next() else { return Ok(Value::Undefined) };
    let last = shown.next_back().unwrap_or(first);
    let after = (last.origin.0, last.origin.1 + 1);
    selection(cx)?;
    range::select(cx, first.origin, after)
}

pub fn by_id(cx: &mut Cx) -> JsResult {
    let (node, id) = (cx.this_node()?, cx.string(0)?);
    let found = {
        let document = cx.world.document.borrow();
        let has_id = |n: &NodeId| document.element(*n).is_some_and(|e| e.attr("id") == Some(&id));
        document.descendants(node).filter(|_| !id.is_empty()).find(has_id)
    };
    cx.wrap_opt(found)
}

// The whole picture larger and elsewhere:
// <https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentScale>

/// Whether this is an `<svg>` that is not in another one.
fn is_outermost(cx: &mut Cx) -> JsResult<bool> {
    let node = cx.this_node()?;
    let parent = cx.world.document.borrow().parent(node);
    Ok(parent.is_none_or(|parent| {
        let document = cx.world.document.borrow();
        let element = document.element(parent).filter(|e| e.namespace == Namespace::Svg);
        element.is_none_or(|e| e.name == "foreignObject")
    }))
}

fn zoom_of(cx: &Cx, node: NodeId) -> [f32; 3] {
    let document = cx.world.document.borrow();
    let extra = document.element(node).and_then(|element| element.extra.as_ref());
    extra.and_then(|extra| extra.zoom).unwrap_or([1.0, 0.0, 0.0])
}

fn set_zoom(cx: &Cx, node: NodeId, zoom: [f32; 3]) {
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().zoom = Some(zoom);
    }
}

pub fn scale(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    Ok(f64::from(zoom_of(cx, node)[0]).into())
}

pub fn set_scale(cx: &mut Cx) -> JsResult {
    let (node, scale) = (cx.this_node()?, float(cx, 0)?);
    if is_outermost(cx)? {
        let [_, x, y] = zoom_of(cx, node);
        set_zoom(cx, node, [scale, x, y]);
    }
    Ok(Value::Undefined)
}

pub fn translation(cx: &mut Cx) -> JsResult {
    let fixed = !is_outermost(cx)?;
    cx.cached("currentTranslate", |cx| make(cx, Data::Point([0.0; 2]), Home { owner: cx.this, fixed }))
}

/// What `currentTranslate` of an element says.
pub fn moved(cx: &Cx, node: NodeId) -> Data {
    let [_, x, y] = zoom_of(cx, node);
    Data::Point([x.into(), y.into()])
}

pub fn set_moved(cx: &Cx, node: NodeId, [x, y]: [f64; 2]) {
    let [scale, ..] = zoom_of(cx, node);
    set_zoom(cx, node, [scale, x as f32, y as f32]);
}

// Setters of single elements.

pub fn orient_auto(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    mutation::set_attr(cx, node, "orient", "auto");
    Ok(Value::Undefined)
}

pub fn orient_angle(cx: &mut Cx) -> JsResult {
    let (node, angle) = (cx.this_node()?, cx.arg(0));
    if !cx.is(angle, "SVGAngle") {
        return cx.type_error("The argument is not an SVGAngle");
    }
    let text = read(cx, angle)?.text();
    mutation::set_attr(cx, node, "orient", &text);
    Ok(Value::Undefined)
}

pub fn set_deviation(cx: &mut Cx) -> JsResult {
    let (node, x, y) = (cx.this_node()?, float(cx, 0)?, float(cx, 1)?);
    mutation::set_attr(cx, node, "stdDeviation", &format!("{} {}", plain(x), plain(y)));
    Ok(Value::Undefined)
}

/// The root of a document, if it is an `<svg>`.
pub fn root_element(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let root = crate::dom::document::root_element(&cx.world.document.borrow(), node);
    let is_it = |cx: &Cx, root: NodeId| {
        is_svg(cx, root) && cx.world.document.borrow().element(root).is_some_and(|e| e.name == "svg")
    };
    let root = root.filter(|root| is_it(cx, *root));
    cx.wrap_opt(root)
}
