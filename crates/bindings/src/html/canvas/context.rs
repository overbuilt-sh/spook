//! <https://html.spec.whatwg.org/multipage/canvas.html#2dcontext>

use super::ink::{self, Style};
use super::path::{IDENTITY, Matrix, Outline, PATH, Path2D, Point, apply, multiply, numbers};
use super::{Backing, Source, pixels, source_at};
use crate::cssom::geometry;
use crate::webidl::Member::{self, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::filter::{Filter, colored};
use spook_css::{Color, ComputedStyle, FontStyle, filter_list, font_style};
use spook_graphics::surface::{self, Blend, Clip, Filtering, Ink, Line, Path, Pen, Shadow};
use spook_graphics::{LineCap, LineJoin, Surface};
use spook_js::{JsResult, Tracer, Value};
use spook_text::{OutlineCommand, TextShaper};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, MutexGuard};

/// States that `save()` keeps. More are not kept.
const MAX_SAVED: usize = 4096;
/// Lengths in a dash pattern.
const MAX_DASHES: usize = 1024;

/// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-filter>
struct CanvasFilter {
    /// As it was written.
    text: String,
    list: Arc<[Filter<f32>]>,
    known: RefCell<Option<Known>>,
}

/// What SVG filters are, in a version of the document and for a size.
struct Known {
    version: u64,
    size: [u32; 2],
    filters: Rc<[Filtering]>,
}

/// What `save()` keeps and `restore()` brings back.
#[derive(Clone)]
pub struct Settings {
    pub transform: Matrix,
    clip: Option<Clip>,
    fill: Style,
    stroke: Style,
    line: Line,
    alpha: f64,
    blend: Blend,
    shadow: Shadow,
    font: Rc<ComputedStyle>,
    align: &'static str,
    baseline: &'static str,
    direction: &'static str,
    smooth: bool,
    quality: &'static str,
    filter: Option<Rc<CanvasFilter>>,
}

impl Default for Settings {
    fn default() -> Self {
        let line = Line {
            width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: Vec::new(),
            dash_offset: 0.0,
        };
        Self {
            transform: IDENTITY,
            clip: None,
            fill: Style::Color(Color::BLACK),
            stroke: Style::Color(Color::BLACK),
            line,
            alpha: 1.0,
            blend: Blend::OVER,
            shadow: Shadow { color: Color::TRANSPARENT, offset: [0.0; 2], blur: 0.0 },
            font: Rc::new(font_style("10px sans-serif", &|_, _| 0.0).unwrap_or_default()),
            align: "start",
            baseline: "alphabetic",
            direction: "inherit",
            smooth: true,
            quality: "low",
            filter: None,
        }
    }
}

/// What the context was asked for with, in the order of the alphabet:
/// <https://html.spec.whatwg.org/multipage/canvas.html#canvasrenderingcontext2dsettings>
#[derive(Clone, Copy)]
pub struct Attributes {
    has_alpha: bool,
    is_desynchronized: bool,
    is_read_often: bool,
}

pub fn attributes(cx: &mut Cx, index: usize) -> JsResult<Attributes> {
    let options = if cx.arg(index).is_object() { cx.dict(index)? } else { None };
    let has_alpha = cx.member(options, "alpha")?.is_none_or(|value| cx.vm.to_boolean(value));
    let words: [(&str, &[&str]); 2] = [
        ("colorSpace", &["srgb", "srgb-linear", "display-p3", "display-p3-linear"]),
        ("colorType", &["unorm8", "float16"]),
    ];
    for (name, known) in words {
        if cx.member_string(options, name)?.is_some_and(|word| !known.contains(&word.as_str())) {
            return cx.type_error(&format!("That is no {name}"));
        }
    }
    let is_desynchronized = cx.member_bool(options, "desynchronized")?;
    let is_read_often = cx.member_bool(options, "willReadFrequently")?;
    Ok(Attributes { has_alpha, is_desynchronized, is_read_often })
}

pub struct Context {
    canvas: Value,
    pub backing: Backing,
    attributes: Attributes,
    pub settings: RefCell<Settings>,
    saved: RefCell<Vec<Settings>>,
    pub path: RefCell<Outline>,
}

impl State for Context {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.canvas);
        for settings in self.saved.borrow().iter().chain([&*self.settings.borrow()]) {
            settings.fill.trace(tracer);
            settings.stroke.trace(tracer);
        }
    }
}

impl Context {
    pub fn new(canvas: Value, backing: Backing, attributes: Attributes) -> Self {
        backing.surface().set_opaque(!attributes.has_alpha);
        Self {
            canvas,
            backing,
            attributes,
            settings: RefCell::default(),
            saved: RefCell::default(),
            path: RefCell::default(),
        }
    }

    pub fn surface(&self) -> MutexGuard<'_, Surface> {
        self.backing.surface()
    }

    pub fn reset(&self) {
        self.settings.take();
        self.saved.take();
        self.path.take();
    }

    /// Starts over with another size, or the same one.
    pub fn resize(&self, cx: &Cx, size: [u32; 2]) {
        self.reset();
        self.backing.resize(cx, size);
        self.surface().set_opaque(!self.attributes.has_alpha);
    }

    /// Fills a path in the way of `style`.
    fn paint(&self, cx: &Cx, path: &Path, even_odd: bool, style: &Style) {
        if !style.is_clean() {
            self.backing.set_clean(false);
        }
        let (ink, filters) = (style.ink(), self.filters(cx));
        self.surface().fill(path, even_odd, &self.settings.borrow().pen(&ink, &filters));
        self.backing.changed(cx);
    }

    /// What happens to everything that is drawn now.
    fn filters(&self, cx: &Cx) -> Rc<[Filtering]> {
        let Some(filter) = self.settings.borrow().filter.clone() else { return Rc::default() };
        let mut list = filter.list.clone();
        if list.iter().any(|filter| matches!(filter, Filter::Shadow { color: None, .. })) {
            list = colored(&list, parse_color(cx, self, "currentcolor").unwrap_or(Color::BLACK));
        }
        if !list.iter().any(|filter| matches!(filter, Filter::Reference(_))) {
            return [Filtering::Functions(list)].into();
        }
        let Some(node) = cx.node_of(self.canvas) else { return Rc::default() };
        let version = cx.world.document.borrow().version();
        let size = {
            let surface = self.surface();
            [surface.width(), surface.height()]
        };
        if let Some(known) = &*filter.known.borrow()
            && (known.version, known.size) == (version, size)
        {
            return known.filters.clone();
        }
        // One that is missing turns off all of them, but may still load.
        let Some(filters) = cx.view_of(node).canvas_filters(node, &list, size) else { return Rc::default() };
        let filters: Rc<[Filtering]> = filters.into();
        filter.known.replace(Some(Known { version, size, filters: filters.clone() }));
        filters
    }

    fn fill(&self, cx: &Cx, outline: &Outline, even_odd: bool) {
        let style = self.settings.borrow().fill.clone();
        if let Some(path) = surface::filled(&outline.commands) {
            self.paint(cx, &path, even_odd, &style);
        }
    }

    fn stroke(&self, cx: &Cx, outline: &Outline) {
        let style = self.settings.borrow().stroke.clone();
        if let Some(path) = self.settings.borrow().outline(outline) {
            self.paint(cx, &path, false, &style);
        }
    }
}

impl Settings {
    fn pen<'a>(&'a self, ink: &'a Ink, filters: &'a [Filtering]) -> Pen<'a> {
        Pen {
            ink,
            transform: self.transform.map(|n| n as f32),
            alpha: self.alpha as f32,
            blend: self.blend,
            shadow: Some(self.shadow),
            clip: self.clip.as_ref(),
            smooth: self.smooth,
            filters,
        }
    }

    /// The outline of a line along a path.
    fn outline(&self, path: &Outline) -> Option<Path> {
        surface::outline(&path.commands, &self.line, self.transform.map(|n| n as f32))
    }
}

fn settings(cx: &mut Cx, change: impl FnOnce(&mut Settings)) -> JsResult {
    change(&mut cx.state::<Context>()?.settings.borrow_mut());
    Ok(Value::Undefined)
}

fn setting<T>(cx: &mut Cx, get: impl FnOnce(&Settings) -> T) -> JsResult<T> {
    let context = cx.state::<Context>()?;
    let settings = context.settings.borrow();
    Ok(get(&settings))
}

/// Sets a number, if it is one and `accept` says so.
fn set_number(cx: &mut Cx, accept: fn(f64) -> bool, set: fn(&mut Settings, f64)) -> JsResult {
    let number = cx.vm.to_number(cx.arg(0))?;
    settings(cx, |s| {
        if number.is_finite() && accept(number) {
            set(s, number);
        }
    })
}

/// Sets one of the known words.
fn set_word(cx: &mut Cx, words: &[&'static str], set: fn(&mut Settings, &'static str)) -> JsResult {
    let word = cx.string(0)?;
    settings(cx, |s| {
        if let Some(known) = words.iter().find(|known| **known == word) {
            set(s, known);
        }
    })
}

fn transform(cx: &mut Cx, inner: Option<Matrix>) -> JsResult {
    settings(cx, |s| {
        if let Some(inner) = inner {
            let new = multiply(s.transform, inner);
            if new.iter().all(|n| n.is_finite()) {
                s.transform = new;
            }
        }
    })
}

/// A color as given for a canvas, where `currentcolor` is that of its text.
fn parse_color(cx: &Cx, context: &Context, text: &str) -> Option<Color> {
    if !text.trim().eq_ignore_ascii_case("currentcolor") {
        return Color::from_css(text);
    }
    let Some(node) = cx.node_of(context.canvas) else { return Some(Color::BLACK) };
    let color = cx.view_of(node).computed_value(node, None, "color");
    Some(color.and_then(|color| Color::from_css(&color)).unwrap_or(Color::BLACK))
}

fn set_style(cx: &mut Cx, set: fn(&mut Settings, Style)) -> JsResult {
    let value = cx.arg(0);
    let style = if let Some(gradient) = cx.state_of(value) {
        Some(Style::Gradient(value, gradient))
    } else if let Some(pattern) = cx.state_of(value) {
        Some(Style::Pattern(value, pattern))
    } else {
        let (text, context) = (cx.string(0)?, cx.state::<Context>()?);
        parse_color(cx, &context, &text).map(Style::Color)
    };
    settings(cx, |s| {
        if let Some(style) = style {
            set(s, style);
        }
    })
}

/// A `Path2D` given first, or the context's own path, and the argument after it.
fn path_argument(cx: &mut Cx) -> JsResult<(Outline, usize)> {
    let context = cx.state::<Context>()?;
    if let Some(path) = cx.state_of::<Path2D>(cx.arg(0)) {
        let transform = context.settings.borrow().transform;
        return Ok((path.0.borrow().transformed(transform), 1));
    }
    if cx.arg(0).is_object() {
        return cx.type_error("The argument is not a Path2D");
    }
    let path = context.path.borrow().clone();
    Ok((path, 0))
}

/// A path and whether its fill rule is `evenodd`.
fn path_and_rule(cx: &mut Cx, skip: usize) -> JsResult<(Outline, bool)> {
    let (path, next) = path_argument(cx)?;
    match cx.string_or(next + skip, "nonzero")?.as_str() {
        "nonzero" => Ok((path, false)),
        "evenodd" => Ok((path, true)),
        _ => cx.type_error("That is not a fill rule"),
    }
}

fn rectangle(cx: &mut Cx) -> JsResult<Option<Outline>> {
    let Some(rect) = numbers::<4>(cx)? else { return Ok(None) };
    let mut path = Outline::default();
    path.rect(rect, setting(cx, |s| s.transform)?);
    Ok(Some(path))
}

fn clear_rect(cx: &mut Cx) -> JsResult {
    let Some(rect) = numbers::<4>(cx)? else { return Ok(Value::Undefined) };
    let context = cx.state::<Context>()?;
    let settings = context.settings.borrow();
    let mut surface = context.surface();
    let (width, height) = (f64::from(surface.width()), f64::from(surface.height()));
    let is_all =
        rect[0] <= 0.0 && rect[1] <= 0.0 && rect[0] + rect[2] >= width && rect[1] + rect[3] >= height;
    if is_all && settings.transform == IDENTITY && settings.clip.is_none() {
        surface.clear();
    } else {
        let mut path = Outline::default();
        path.rect(rect, settings.transform);
        if let Some(path) = surface::filled(&path.commands) {
            surface.erase(&path, settings.clip.as_ref());
        }
    }
    context.backing.changed(cx);
    Ok(Value::Undefined)
}

fn is_point_in(cx: &mut Cx, path: &Outline, at: Point, even_odd: bool, stroke: bool) -> JsResult {
    let context = cx.state::<Context>()?;
    let path = match stroke {
        true => context.settings.borrow().outline(path),
        false => surface::filled(&path.commands),
    };
    let at = at.map(|n| n as f32);
    Ok(path.is_some_and(|path| surface::contains(&path, even_odd, at)).into())
}

/// The numbers that come after a path, if there is one.
fn point_argument(cx: &mut Cx, skip: usize) -> JsResult<Point> {
    Ok([cx.vm.to_number(cx.arg(skip))?, cx.vm.to_number(cx.arg(skip + 1))?])
}

// Text.

/// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-font>
fn font_text(style: &ComputedStyle) -> String {
    let mut out = String::new();
    if style.font_style != FontStyle::Normal {
        out += "italic ";
    }
    if style.font_weight != 400 {
        out += &format!("{} ", style.font_weight);
    }
    let families = style.value_text("font-family").unwrap_or_default();
    format!("{out}{}px {families}", style.font_size)
}

/// Text with every kind of space turned into a normal one.
fn prepare(text: &str) -> String {
    text.replace(['\t', '\n', '\x0c', '\r'], " ")
}

/// How far to the left of its anchor text starts, for its width.
fn shift(settings: &Settings, width: f64) -> f64 {
    let is_rtl = settings.direction == "rtl";
    match settings.align {
        "center" => width / 2.0,
        "right" => width,
        "end" if !is_rtl => width,
        "start" if is_rtl => width,
        _ => 0.0,
    }
}

/// How far the text's baseline is below its anchor.
fn drop(settings: &Settings, ascent: f64, descent: f64) -> f64 {
    match settings.baseline {
        "top" => ascent,
        "hanging" => ascent * 0.8,
        "middle" => (ascent - descent) / 2.0,
        "ideographic" | "bottom" => -descent,
        _ => 0.0,
    }
}

/// The outlines of text at a place, transformed.
fn text_outline(cx: &mut Cx) -> JsResult<Option<Outline>> {
    let text = prepare(&cx.string(0)?);
    let at = [cx.vm.to_number(cx.arg(1))?, cx.vm.to_number(cx.arg(2))?];
    let limit = if cx.has(3) { Some(cx.vm.to_number(cx.arg(3))?) } else { None };
    if at.iter().chain(&limit).any(|n| !n.is_finite()) || limit.is_some_and(|limit| limit <= 0.0) {
        return Ok(None);
    }
    let (context, fonts) = (cx.state::<Context>()?, cx.view().fonts());
    let settings = context.settings.borrow();
    let font = settings.font.font();
    let (shaped, metrics) = (fonts.shape(&font, &text), fonts.exact_metrics(&font));
    let width = f64::from(shaped.width);
    let squeeze = limit.map_or(1.0, |limit| (limit / width).min(1.0));
    let x = at[0] - shift(&settings, width * squeeze);
    let y = at[1] + drop(&settings, metrics.ascent.into(), metrics.descent.into());
    let transform = multiply(settings.transform, [squeeze, 0.0, 0.0, 1.0, x, y]);
    let (mut out, size) = (Outline::default(), f64::from(font.size));
    for run in &shaped.runs {
        for glyph in &run.glyphs {
            let place = multiply(transform, [size, 0.0, 0.0, size, glyph.x.into(), glyph.y.into()]);
            for command in fonts.outline(run.face, glyph.id).unwrap_or_default() {
                let moved = |[x, y]: [f32; 2]| apply(place, [x.into(), y.into()]).map(|n| n as f32);
                out.commands.push(match command {
                    OutlineCommand::Move(to) => OutlineCommand::Move(moved(to)),
                    OutlineCommand::Line(to) => OutlineCommand::Line(moved(to)),
                    OutlineCommand::Quad(by, to) => OutlineCommand::Quad(moved(by), moved(to)),
                    OutlineCommand::Cubic(a, b, to) => OutlineCommand::Cubic(moved(a), moved(b), moved(to)),
                    OutlineCommand::Close => OutlineCommand::Close,
                });
            }
        }
    }
    Ok(Some(out))
}

/// The values of `TextMetrics`, in the order of its members.
struct Metrics([f64; 7]);
impl State for Metrics {}

fn measure_text(cx: &mut Cx) -> JsResult {
    let text = prepare(&cx.string(0)?);
    let (context, fonts) = (cx.state::<Context>()?, cx.view().fonts());
    let settings = context.settings.borrow().clone();
    let font = settings.font.font();
    let (shaped, metrics) = (fonts.shape(&font, &text), fonts.exact_metrics(&font));
    let (width, size) = (f64::from(shaped.width), f64::from(font.size));
    let (ascent, descent) = (f64::from(metrics.ascent), f64::from(metrics.descent));
    // How far ink reaches to the left, right, up and down.
    let mut reach = [f64::NEG_INFINITY; 4];
    for run in &shaped.runs {
        for glyph in &run.glyphs {
            for command in fonts.outline(run.face, glyph.id).unwrap_or_default() {
                let (OutlineCommand::Move(to)
                | OutlineCommand::Line(to)
                | OutlineCommand::Quad(_, to)
                | OutlineCommand::Cubic(_, _, to)) = command
                else {
                    continue;
                };
                let x = f64::from(glyph.x) + f64::from(to[0]) * size;
                let y = f64::from(glyph.y) + f64::from(to[1]) * size;
                for (most, value) in reach.iter_mut().zip([-x, x, -y, y]) {
                    *most = most.max(value);
                }
            }
        }
    }
    if reach[0] == f64::NEG_INFINITY {
        reach = [0.0; 4];
    }
    let (shift, drop) = (shift(&settings, width), drop(&settings, ascent, descent));
    let [left, right, up, down] = reach;
    let values = [width, left + shift, right - shift, ascent - drop, descent + drop, up - drop, down + drop];
    cx.create("TextMetrics", Metrics(values))
}

fn metric(cx: &mut Cx, index: usize) -> JsResult {
    Ok(cx.state::<Metrics>()?.0[index].into())
}

pub const TEXT_METRICS: Interface = interface("TextMetrics").everywhere().members(&[
    Get("width", |cx| metric(cx, 0)),
    Get("actualBoundingBoxLeft", |cx| metric(cx, 1)),
    Get("actualBoundingBoxRight", |cx| metric(cx, 2)),
    Get("fontBoundingBoxAscent", |cx| metric(cx, 3)),
    Get("fontBoundingBoxDescent", |cx| metric(cx, 4)),
    Get("actualBoundingBoxAscent", |cx| metric(cx, 5)),
    Get("actualBoundingBoxDescent", |cx| metric(cx, 6)),
]);

// Pictures.

/// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-drawimage>
fn draw_image(cx: &mut Cx) -> JsResult {
    let count = cx.arg_count();
    if ![3, 5].contains(&count) && count < 9 {
        return cx.type_error("Wrong number of arguments");
    }
    let mut numbers = Vec::new();
    for index in 1..count.min(9) {
        numbers.push(cx.vm.to_number(cx.arg(index))?);
    }
    let [a, b, c, d, ..] = cx.state::<Context>()?.settings.borrow().transform;
    let scale = |[width, height]: [f64; 2]| {
        let stretched = match *numbers {
            [_, _, w, h] => (w / width).abs().max((h / height).abs()),
            [_, _, sw, sh, _, _, w, h] => (w / sw).abs().max((h / sh).abs()),
            _ => 1.0,
        };
        stretched * a.hypot(b).max(c.hypot(d))
    };
    let found = source_at(cx, cx.arg(0), true, &scale)?;
    let Some(Source { picture, size, is_clean }) = found else { return Ok(Value::Undefined) };
    if numbers.iter().any(|n| !n.is_finite()) {
        return Ok(Value::Undefined);
    }
    let [width, height] = size;
    let (mut from, mut to) = match *numbers {
        [x, y] => ([0.0, 0.0, width, height], [x, y, width, height]),
        [x, y, w, h] => ([0.0, 0.0, width, height], [x, y, w, h]),
        [sx, sy, sw, sh, x, y, w, h] => ([sx, sy, sw, sh], [x, y, w, h]),
        _ => return Ok(Value::Undefined),
    };
    for (axis, limit) in [width, height].into_iter().enumerate() {
        for rect in [&mut from, &mut to] {
            if rect[axis + 2] < 0.0 {
                rect[axis] += rect[axis + 2];
                rect[axis + 2] = -rect[axis + 2];
            }
        }
        // What is outside of the picture is not drawn.
        let start = from[axis].max(0.0);
        let end = (from[axis] + from[axis + 2]).min(limit);
        if end <= start || to[axis + 2] == 0.0 {
            return Ok(Value::Undefined);
        }
        let scale = to[axis + 2] / from[axis + 2];
        to[axis] += (start - from[axis]) * scale;
        to[axis + 2] = (end - start) * scale;
        (from[axis], from[axis + 2]) = (start, end - start);
    }
    let context = cx.state::<Context>()?;
    if !is_clean {
        context.backing.set_clean(false);
    }
    let ink = Ink::Color(Color::BLACK);
    // There can be more pixels, or fewer.
    let pixels = picture.size();
    let [across, down] = [0, 1].map(|axis| f64::from(pixels[axis]) / size[axis]);
    let from = [from[0] * across, from[1] * down, from[2] * across, from[3] * down];
    let [from, to] = [from, to].map(|rect| rect.map(|n| n as f32));
    let filters = context.filters(cx);
    context.surface().draw(&picture, from, to, &context.settings.borrow().pen(&ink, &filters));
    context.backing.changed(cx);
    Ok(Value::Undefined)
}

const CAPS: [(&str, LineCap); 3] =
    [("butt", LineCap::Butt), ("round", LineCap::Round), ("square", LineCap::Square)];
const JOINS: [(&str, LineJoin); 3] =
    [("miter", LineJoin::Miter), ("round", LineJoin::Round), ("bevel", LineJoin::Bevel)];

const MEMBERS: &[Member] = &[
    Method("save", 0, |cx| {
        let context = cx.state::<Context>()?;
        let mut saved = context.saved.borrow_mut();
        if saved.len() < MAX_SAVED {
            saved.push(context.settings.borrow().clone());
        }
        Ok(Value::Undefined)
    }),
    Method("restore", 0, |cx| {
        let context = cx.state::<Context>()?;
        let last = context.saved.borrow_mut().pop();
        settings(cx, |s| {
            if let Some(last) = last {
                *s = last;
            }
        })
    }),
    Method("reset", 0, |cx| {
        let context = cx.state::<Context>()?;
        context.reset();
        context.surface().clear();
        context.backing.set_clean(true);
        context.backing.changed(cx);
        Ok(Value::Undefined)
    }),
    Method("isContextLost", 0, |_| Ok(Value::FALSE)),
    Method("getContextAttributes", 0, |cx| {
        let (out, attributes) = (cx.vm.new_object(), cx.state::<Context>()?.attributes);
        let flags = [
            ("alpha", attributes.has_alpha),
            ("desynchronized", attributes.is_desynchronized),
            ("willReadFrequently", attributes.is_read_often),
        ];
        for (name, value) in flags {
            cx.put(out, name, value.into());
        }
        for (name, word) in [("colorSpace", "srgb"), ("colorType", "unorm8")] {
            let word = cx.new_string(word)?;
            cx.put(out, name, word);
        }
        Ok(out.into())
    }),
    // Transformations.
    Method("scale", 2, |cx| {
        let matrix = numbers::<2>(cx)?.map(|[x, y]| [x, 0.0, 0.0, y, 0.0, 0.0]);
        transform(cx, matrix)
    }),
    Method("rotate", 1, |cx| {
        let matrix = numbers::<1>(cx)?.map(|[angle]| {
            let (sin, cos) = angle.sin_cos();
            [cos, sin, -sin, cos, 0.0, 0.0]
        });
        transform(cx, matrix)
    }),
    Method("translate", 2, |cx| {
        let matrix = numbers::<2>(cx)?.map(|[x, y]| [1.0, 0.0, 0.0, 1.0, x, y]);
        transform(cx, matrix)
    }),
    Method("transform", 6, |cx| {
        let matrix = numbers::<6>(cx)?;
        transform(cx, matrix)
    }),
    Method("setTransform", 0, |cx| {
        let matrix = match cx.arg_count() {
            0 | 1 => {
                let matrix = cx.dict(0)?;
                geometry::flat(cx, matrix)
                    .map(|matrix| matrix.iter().all(|n| n.is_finite()).then_some(matrix))?
            }
            count if count < 6 => return cx.type_error("Wrong number of arguments"),
            _ => numbers::<6>(cx)?,
        };
        settings(cx, |s| s.transform = matrix.unwrap_or(s.transform))
    }),
    Method("getTransform", 0, |cx| {
        let transform = setting(cx, |s| s.transform)?;
        geometry::new_flat(cx, transform)
    }),
    Method("resetTransform", 0, |cx| settings(cx, |s| s.transform = IDENTITY)),
    // Compositing.
    Attr(
        "globalAlpha",
        |cx| Ok(setting(cx, |s| s.alpha)?.into()),
        |cx| set_number(cx, |n| (0.0..=1.0).contains(&n), |s, n| s.alpha = n),
    ),
    Attr(
        "globalCompositeOperation",
        |cx| {
            let name = setting(cx, |s| s.blend.name())?;
            cx.new_string(name)
        },
        |cx| {
            let blend = Blend::named(&cx.string(0)?);
            settings(cx, |s| s.blend = blend.unwrap_or(s.blend))
        },
    ),
    Attr(
        "imageSmoothingEnabled",
        |cx| Ok(setting(cx, |s| s.smooth)?.into()),
        |cx| {
            let smooth = cx.bool(0);
            settings(cx, |s| s.smooth = smooth)
        },
    ),
    Attr(
        "imageSmoothingQuality",
        |cx| {
            let quality = setting(cx, |s| s.quality)?;
            cx.new_string(quality)
        },
        |cx| set_word(cx, &["low", "medium", "high"], |s, word| s.quality = word),
    ),
    // Colors.
    Attr(
        "fillStyle",
        |cx| setting(cx, |s| s.fill.clone())?.value(cx),
        |cx| set_style(cx, |s, style| s.fill = style),
    ),
    Attr(
        "strokeStyle",
        |cx| setting(cx, |s| s.stroke.clone())?.value(cx),
        |cx| set_style(cx, |s, style| s.stroke = style),
    ),
    Method("createLinearGradient", 4, |cx| {
        let [a, b, x, y] = finite::<4>(cx)?;
        ink::gradient(cx, Ink::Linear { from: [a, b], to: [x, y], stops: Vec::new() })
    }),
    Method("createRadialGradient", 6, |cx| {
        let [a, b, r, x, y, end] = finite::<6>(cx)?;
        if r < 0.0 || end < 0.0 {
            return cx.throw("IndexSizeError", "The radius is negative");
        }
        ink::gradient(cx, Ink::Radial { from: [a, b, r], to: [x, y, end], stops: Vec::new() })
    }),
    Method("createConicGradient", 3, |cx| {
        let [start, x, y] = finite::<3>(cx)?;
        ink::gradient(cx, Ink::Conic { center: [x, y], start, stops: Vec::new() })
    }),
    Method("createPattern", 2, ink::pattern),
    // Shadows.
    Attr(
        "shadowOffsetX",
        |cx| Ok(f64::from(setting(cx, |s| s.shadow.offset[0])?).into()),
        |cx| set_number(cx, |_| true, |s, n| s.shadow.offset[0] = n as f32),
    ),
    Attr(
        "shadowOffsetY",
        |cx| Ok(f64::from(setting(cx, |s| s.shadow.offset[1])?).into()),
        |cx| set_number(cx, |_| true, |s, n| s.shadow.offset[1] = n as f32),
    ),
    Attr(
        "shadowBlur",
        |cx| Ok(f64::from(setting(cx, |s| s.shadow.blur)?).into()),
        |cx| set_number(cx, |n| n >= 0.0, |s, n| s.shadow.blur = n as f32),
    ),
    Attr(
        "shadowColor",
        |cx| {
            let color = setting(cx, |s| s.shadow.color)?;
            cx.new_string(&ink::serialize(color))
        },
        |cx| {
            let (text, context) = (cx.string(0)?, cx.state::<Context>()?);
            let color = parse_color(cx, &context, &text);
            settings(cx, |s| s.shadow.color = color.unwrap_or(s.shadow.color))
        },
    ),
    // Rectangles.
    Method("clearRect", 4, clear_rect),
    Method("fillRect", 4, |cx| {
        if let Some(path) = rectangle(cx)? {
            cx.state::<Context>()?.fill(cx, &path, false);
        }
        Ok(Value::Undefined)
    }),
    Method("strokeRect", 4, |cx| {
        if let Some(path) = rectangle(cx)? {
            cx.state::<Context>()?.stroke(cx, &path);
        }
        Ok(Value::Undefined)
    }),
    // Paths.
    Method("beginPath", 0, |cx| {
        cx.state::<Context>()?.path.take();
        Ok(Value::Undefined)
    }),
    Method("fill", 0, |cx| {
        let (path, even_odd) = path_and_rule(cx, 0)?;
        cx.state::<Context>()?.fill(cx, &path, even_odd);
        Ok(Value::Undefined)
    }),
    Method("stroke", 0, |cx| {
        let (path, _) = path_argument(cx)?;
        cx.state::<Context>()?.stroke(cx, &path);
        Ok(Value::Undefined)
    }),
    Method("clip", 0, |cx| {
        let (path, even_odd) = path_and_rule(cx, 0)?;
        let context = cx.state::<Context>()?;
        let path = surface::filled(&path.commands);
        let around = context.settings.borrow().clip.clone();
        let clip = Clip::new(&context.surface(), path.as_ref(), even_odd, around.as_ref());
        settings(cx, |s| s.clip = clip)
    }),
    Method("isPointInPath", 2, |cx| {
        let (path, even_odd) = path_and_rule(cx, 2)?;
        let skip = usize::from(cx.arg(0).is_object());
        let at = point_argument(cx, skip)?;
        is_point_in(cx, &path, at, even_odd, false)
    }),
    Method("isPointInStroke", 2, |cx| {
        let (path, skip) = path_argument(cx)?;
        let at = point_argument(cx, skip)?;
        is_point_in(cx, &path, at, false, true)
    }),
    // Lines.
    Attr(
        "lineWidth",
        |cx| Ok(f64::from(setting(cx, |s| s.line.width)?).into()),
        |cx| set_number(cx, |n| n > 0.0, |s, n| s.line.width = n as f32),
    ),
    Attr(
        "lineCap",
        |cx| {
            let cap = setting(cx, |s| s.line.cap)?;
            cx.new_string(CAPS.iter().find(|(_, c)| *c == cap).map_or("butt", |(name, _)| name))
        },
        |cx| {
            let word = cx.string(0)?;
            let cap = CAPS.iter().find(|(name, _)| *name == word).map(|(_, cap)| *cap);
            settings(cx, |s| s.line.cap = cap.unwrap_or(s.line.cap))
        },
    ),
    Attr(
        "lineJoin",
        |cx| {
            let join = setting(cx, |s| s.line.join)?;
            cx.new_string(JOINS.iter().find(|(_, j)| *j == join).map_or("miter", |(name, _)| name))
        },
        |cx| {
            let word = cx.string(0)?;
            let join = JOINS.iter().find(|(name, _)| *name == word).map(|(_, join)| *join);
            settings(cx, |s| s.line.join = join.unwrap_or(s.line.join))
        },
    ),
    Attr(
        "miterLimit",
        |cx| Ok(f64::from(setting(cx, |s| s.line.miter)?).into()),
        |cx| set_number(cx, |n| n > 0.0, |s, n| s.line.miter = n as f32),
    ),
    Attr(
        "lineDashOffset",
        |cx| Ok(f64::from(setting(cx, |s| s.line.dash_offset)?).into()),
        |cx| set_number(cx, |_| true, |s, n| s.line.dash_offset = n as f32),
    ),
    Method("setLineDash", 1, |cx| {
        let list = cx.arg(0);
        let mut dash = Vec::new();
        for value in cx.vm.values_of(list)? {
            dash.push(cx.vm.to_number(value)?);
        }
        if dash.len() > MAX_DASHES || dash.iter().any(|n| !n.is_finite() || *n < 0.0) {
            return Ok(Value::Undefined);
        }
        if dash.len() % 2 == 1 {
            dash.extend_from_within(..);
        }
        settings(cx, |s| s.line.dash = dash.iter().map(|n| *n as f32).collect())
    }),
    Method("getLineDash", 0, |cx| {
        let dash = setting(cx, |s| s.line.dash.clone())?;
        Ok(cx.vm.new_array(dash.into_iter().map(|n| f64::from(n).into()).collect()).into())
    }),
    Attr(
        "filter",
        |cx| {
            let filter = setting(cx, |s| s.filter.clone())?;
            cx.new_string(filter.as_ref().map_or("none", |filter| &filter.text))
        },
        |cx| {
            let (text, fonts) = (cx.string(0)?, cx.view().fonts());
            let font = setting(cx, |s| s.font.clone())?;
            let list = filter_list(&text, &font, &|font, unit| fonts.unit(font, unit));
            settings(cx, |s| {
                if let Some(list) = list {
                    let filter = CanvasFilter { text, list, known: RefCell::default() };
                    s.filter = (!filter.list.is_empty()).then(|| filter.into());
                }
            })
        },
    ),
    // Text.
    Attr(
        "font",
        |cx| {
            let font = setting(cx, |s| s.font.clone())?;
            cx.new_string(&font_text(&font))
        },
        |cx| {
            let (text, fonts) = (cx.string(0)?, cx.view().fonts());
            let font = font_style(&text, &|font, unit| fonts.unit(font, unit));
            settings(cx, |s| {
                if let Some(font) = font {
                    s.font = Rc::new(font);
                }
            })
        },
    ),
    Attr(
        "textAlign",
        |cx| {
            let align = setting(cx, |s| s.align)?;
            cx.new_string(align)
        },
        |cx| set_word(cx, &["start", "end", "left", "right", "center"], |s, word| s.align = word),
    ),
    Attr(
        "textBaseline",
        |cx| {
            let baseline = setting(cx, |s| s.baseline)?;
            cx.new_string(baseline)
        },
        |cx| {
            let words = ["top", "hanging", "middle", "alphabetic", "ideographic", "bottom"];
            set_word(cx, &words, |s, word| s.baseline = word)
        },
    ),
    Attr(
        "direction",
        |cx| {
            let direction = setting(cx, |s| s.direction)?;
            cx.new_string(direction)
        },
        |cx| set_word(cx, &["ltr", "rtl", "inherit"], |s, word| s.direction = word),
    ),
    Method("fillText", 3, |cx| {
        if let Some(outline) = text_outline(cx)? {
            cx.state::<Context>()?.fill(cx, &outline, false);
        }
        Ok(Value::Undefined)
    }),
    Method("strokeText", 3, |cx| {
        if let Some(outline) = text_outline(cx)? {
            cx.state::<Context>()?.stroke(cx, &outline);
        }
        Ok(Value::Undefined)
    }),
    Method("measureText", 1, measure_text),
    // Pictures.
    Method("drawImage", 3, draw_image),
    Method("createImageData", 1, pixels::create),
    Method("getImageData", 4, pixels::get),
    Method("putImageData", 3, pixels::put),
];

fn finite<const N: usize>(cx: &mut Cx) -> JsResult<[f32; N]> {
    match numbers::<N>(cx)? {
        Some(numbers) => Ok(numbers.map(|n| n as f32)),
        None => cx.type_error("The value is not a finite number"),
    }
}

const CANVAS: &[Member] = &[Get("canvas", |cx| Ok(cx.state::<Context>()?.canvas))];

pub const CONTEXT: Interface = interface("CanvasRenderingContext2D").members(CANVAS).mixins(&[MEMBERS, PATH]);

pub const OFFSCREEN_CONTEXT: Interface =
    interface("OffscreenCanvasRenderingContext2D").everywhere().members(CANVAS).mixins(&[MEMBERS, PATH]);
