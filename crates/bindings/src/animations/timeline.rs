//! Timelines: <https://drafts.csswg.org/web-animations-2/#timelines>,
//! <https://drafts.csswg.org/scroll-animations-1/#scroll-timelines>

use super::{Objects, timing, with};
use crate::cssom::typed::{from_math_expr, new_unit, numeric_of, style_value_text};
use crate::dom::document::scrolling_element;
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_animation::{Clock, Line, LineKind, LineSource, WHOLE};
use spook_css::timeline::{self, AXES, Axis, Extent, Inset, RangeEdge, RangePoint};
use spook_js::{JsResult, Tracer, Value};
use std::rc::Rc;

/// A timeline that starts at some time of the document.
struct FromStart {
    origin: f64,
}

impl State for FromStart {}

/// A timeline that goes on when something scrolls.
struct Scrolled {
    line: Rc<Line>,
    /// What a script wants to scroll or to be in view, or null. `None` if a
    /// style says so.
    element: Option<Value>,
}

impl State for Scrolled {
    fn trace(&self, tracer: &mut Tracer) {
        self.element.iter().for_each(|element| tracer.value(*element));
    }
}

/// `document.timeline`
pub fn of_document(cx: &mut Cx) -> JsResult {
    cx.cached("timeline", |cx| cx.create("DocumentTimeline", FromStart { origin: 0.0 }))
}

/// What tells an animation the time if it has this timeline, which can be null.
pub(super) fn clock(cx: &mut Cx, timeline: Value) -> JsResult<Clock> {
    if let Some(own) = cx.state_of::<FromStart>(timeline) {
        return Ok(Clock::Document(own.origin));
    }
    if let Some(own) = cx.state_of::<Scrolled>(timeline) {
        return Ok(Clock::Line(own.line.clone()));
    }
    if timeline.is_nullish() { Ok(Clock::Nothing) } else { cx.type_error("That is not a timeline") }
}

/// The object for something that a style has animations follow, which is the
/// same for as long as anyone could tell. Null if there is no such thing.
pub(super) fn of_line(cx: &mut Cx, window: &Window, line: &Rc<Line>) -> JsResult {
    if line.is_missing() {
        return Ok(Value::Null);
    }
    if let Some(object) = window.animations.line(line) {
        return Ok(object);
    }
    let interface = match &line.kind {
        LineKind::Scroll(..) => "ScrollTimeline",
        LineKind::View(..) => "ViewTimeline",
    };
    let state = Scrolled { line: line.clone(), element: None };
    let object = cx.in_realm(window.realm, |cx| cx.create(interface, state))?;
    window.animations.keep_line(line, object);
    Ok(object)
}

impl Objects {
    fn line(&self, line: &Rc<Line>) -> Option<Value> {
        let lines = self.lines.borrow();
        lines.iter().find(|(known, _)| Rc::ptr_eq(known, line)).map(|(_, object)| (*object).into())
    }

    fn keep_line(&self, line: &Rc<Line>, object: Value) {
        if let Some(object) = object.as_object() {
            self.lines.borrow_mut().push((line.clone(), object));
        }
    }
}

// Times.

/// A time, which is a percentage for whatever follows something that scrolls.
pub(super) fn time(cx: &mut Cx, time: Option<f64>, is_percent: bool) -> JsResult {
    match time {
        None => Ok(Value::Null),
        Some(time) if is_percent => {
            let time = new_unit(cx, time, "percent")?;
            cx.hold(&[time]);
            Ok(time)
        }
        Some(time) => Ok(time.into()),
    }
}

/// <https://drafts.csswg.org/web-animations-2/#validating-a-cssnumberish-time>
pub(super) fn read_time(cx: &mut Cx, value: Value, is_percent: bool) -> JsResult<Option<f64>> {
    if value.is_nullish() {
        return Ok(None);
    }
    let Some(numeric) = numeric_of(cx, value) else {
        let time = cx.finite(value)?;
        return if is_percent { cx.type_error("The time is not a percentage") } else { Ok(Some(time)) };
    };
    let units: &[&str] = if is_percent { &["percent"] } else { &["number", "ms"] };
    match units.iter().find_map(|unit| crate::cssom::typed::converted(cx, &numeric, unit)) {
        Some(time) if time.is_finite() => Ok(Some(time)),
        _ => cx.type_error("The time does not suit the timeline"),
    }
}

// Ranges.

/// The text of a value that is an object of the CSS Typed OM or a string.
fn text_of(cx: &mut Cx, value: Value) -> JsResult<String> {
    if cx.is(value, "CSSStyleValue") {
        return match style_value_text(cx, value) {
            Some(text) => Ok(text),
            None => cx.type_error("The value is too large"),
        };
    }
    cx.text(value)
}

/// One end of a range, where `usual` is the percentage that a name stands for.
pub(super) fn read_edge(cx: &mut Cx, value: Value, usual: f32) -> JsResult<RangeEdge> {
    let is_value = cx.is(value, "CSSStyleValue");
    if let Some(object) = value.as_object().filter(|_| !is_value) {
        let name = cx.member(Some(object), "rangeName")?.filter(|name| *name != Value::Null);
        let name = name.map(|name| cx.text(name)).transpose()?.filter(|name| name != "none");
        let known = name.as_deref().map(timeline::range_name);
        if known == Some(None) {
            return cx.type_error("There is no such range");
        }
        let offset = match cx.member(Some(object), "offset")? {
            None => Extent::percent(usual),
            Some(offset) if numeric_of(cx, offset).is_some() => {
                let text = text_of(cx, offset)?;
                match timeline::extent_of(&text) {
                    Some(offset) => offset,
                    None => return cx.type_error("The offset is not an absolute length or a percentage"),
                }
            }
            Some(_) => return cx.type_error("The offset is not a numeric value"),
        };
        return Ok(Some(RangePoint { name: known.flatten(), offset }));
    }
    let text = text_of(cx, value)?;
    match timeline::range_edge_of(&text, usual) {
        Some(edge) => Ok(edge),
        None => cx.type_error("The range is not valid"),
    }
}

/// `"normal"`, or a `TimelineRangeOffset`.
pub(super) fn write_edge(cx: &mut Cx, edge: &RangeEdge) -> JsResult {
    let Some(RangePoint { name, offset }) = edge else { return cx.new_string("normal") };
    let object = cx.vm.new_object();
    cx.hold(&[object.into()]);
    let name = match name {
        Some(name) => cx.new_string(timeline::range_name_text(*name))?,
        None => Value::Null,
    };
    cx.put(object, "rangeName", name);
    let offset = match spook_css::parse_numeric_text(&offset.text()) {
        Some(offset) => from_math_expr(cx, &offset)?,
        None => Value::Null,
    };
    cx.put(object, "offset", offset);
    Ok(object.into())
}

fn read_inset(cx: &mut Cx, value: Option<Value>) -> JsResult<Inset> {
    let Some(value) = value else { return Ok([None, None]) };
    let mut inset = None;
    if value.as_object().is_some() && !cx.vm.iterator_method(value)?.is_nullish() {
        let values = cx.vm.values_of(value)?;
        cx.hold(&values);
        let mut sides = Vec::new();
        for value in &values {
            sides.push(text_of(cx, *value)?);
        }
        if (1..=2).contains(&sides.len()) {
            inset = timeline::inset_of(&sides.join(" "));
        }
    } else {
        let text = text_of(cx, value)?;
        inset = timeline::inset_of(&text);
    }
    match inset {
        Some(inset) => Ok(inset),
        None => cx.type_error("The inset is not valid"),
    }
}

// Interfaces.

/// An element, or `None` for null.
fn element(cx: &mut Cx, value: Value) -> JsResult<Option<Value>> {
    match value {
        _ if value.is_nullish() => Ok(None),
        _ if cx.is(value, "Element") => Ok(Some(value)),
        _ => cx.type_error("That is not an element"),
    }
}

fn axis(cx: &mut Cx, options: Option<spook_js::ObjectId>) -> JsResult<Axis> {
    match cx.member_string(options, "axis")? {
        Some(name) => timing::choice(cx, &AXES, &name),
        None => Ok(Axis::Block),
    }
}

/// Starts to look at where something is for a script.
fn made(cx: &mut Cx, kind: LineKind, element: Option<Value>) -> JsResult {
    let line = Line::new(kind, false);
    if let Some(node) = element.and_then(|element| cx.node_of(element)) {
        cx.view_of(node).add_timeline(&line);
    }
    cx.construct(Scrolled { line, element: Some(element.unwrap_or(Value::Null)) })
}

/// The element that scrolls, or null.
fn source(cx: &mut Cx) -> JsResult {
    let own = cx.state::<Scrolled>()?;
    if let (LineKind::Scroll(..), Some(source)) = (&own.line.kind, own.element) {
        return Ok(source);
    }
    let window = own.line.node().and_then(|node| cx.world.window_for(node));
    let window = window.unwrap_or_else(|| cx.window());
    let found = match window.view.timeline_source(&own.line) {
        Some(None) => scrolling_element(&cx.world.document.borrow(), window.document.get()),
        found => found.flatten(),
    };
    cx.wrap_opt(found)
}

/// How far something is scrolled at the start or at the end, in pixels.
fn offset(cx: &mut Cx, side: usize) -> JsResult {
    let own = cx.state::<Scrolled>()?;
    let (Some(place), Some(node)) = (own.line.place(), own.line.node()) else { return Ok(Value::Null) };
    let zoom = cx.view_of(node).zoom(node);
    new_unit(cx, place.whole()[side] / zoom, "px")
}

pub const TIMELINE: Interface = interface("AnimationTimeline").members(&[
    Get("currentTime", |cx| {
        if let Some(own) = cx.state_of::<Scrolled>(cx.this) {
            return time(cx, own.line.time(), true);
        }
        let origin = cx.state::<FromStart>()?.origin;
        let window = cx.window();
        with(cx, &window, |animations| (animations.now() - origin).into())
    }),
    Get("duration", |cx| {
        let is_scrolled = cx.state_of::<Scrolled>(cx.this).is_some();
        time(cx, is_scrolled.then_some(WHOLE), true)
    }),
]);

pub const DOCUMENT_TIMELINE: Interface =
    interface("DocumentTimeline").extends("AnimationTimeline").constructor(0, |cx| {
        let options = cx.dict(0)?;
        let origin = match cx.member(options, "originTime")? {
            Some(origin) => cx.finite(origin)?,
            None => 0.0,
        };
        cx.construct(FromStart { origin })
    });

pub const SCROLL_TIMELINE: Interface = interface("ScrollTimeline")
    .extends("AnimationTimeline")
    .constructor(0, |cx| {
        let options = cx.dict(0)?;
        let axis = axis(cx, options)?;
        let source = match cx.member(options, "source")? {
            Some(source) => element(cx, source)?,
            None => {
                let own = cx.window().document.get();
                let found = scrolling_element(&cx.world.document.borrow(), own);
                found.map(|found| cx.wrap(found)).transpose()?
            }
        };
        cx.hold(source.as_slice());
        let source_kind = match source.and_then(|source| cx.node_of(source)) {
            None => LineSource::Nothing,
            Some(node) if crate::window::scrolls_page(cx, node) => LineSource::Root,
            Some(node) => LineSource::Own((node, None)),
        };
        made(cx, LineKind::Scroll(source_kind, axis), source)
    })
    .members(&[
        Get("source", source),
        Get("axis", |cx| {
            let own = cx.state::<Scrolled>()?;
            let (LineKind::Scroll(_, axis) | LineKind::View(_, axis, _)) = &own.line.kind;
            cx.new_string(timeline::axis_text(*axis))
        }),
    ]);

pub const VIEW_TIMELINE: Interface = interface("ViewTimeline")
    .extends("ScrollTimeline")
    .constructor(1, |cx| {
        let options = cx.dict(0)?;
        let axis = axis(cx, options)?;
        let inset = cx.member(options, "inset")?;
        let inset = read_inset(cx, inset)?;
        let subject = cx.member(options, "subject")?;
        let subject = element(cx, subject.unwrap_or(Value::Null))?;
        let Some(node) = subject.and_then(|subject| cx.node_of(subject)) else {
            return cx.type_error("The subject is missing");
        };
        cx.hold(subject.as_slice());
        made(cx, LineKind::View((node, None), axis, inset), subject)
    })
    .members(&[
        Get("subject", |cx| {
            let own = cx.state::<Scrolled>()?;
            match own.element {
                Some(subject) => Ok(subject),
                None => cx.wrap_opt(own.line.node()),
            }
        }),
        Get("startOffset", |cx| offset(cx, 0)),
        Get("endOffset", |cx| offset(cx, 1)),
    ]);
