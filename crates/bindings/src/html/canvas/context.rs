//! <https://html.spec.whatwg.org/multipage/canvas.html#2dcontext>

use super::ink::{self, Style, Tint};
use super::path::{IDENTITY, Matrix, Outline, PATH, Path2D, Point, apply, multiply, numbers};
use super::{Backing, Source, pixels, source_at};
use crate::cssom::geometry;
use crate::dom::document::root_element;
use crate::webidl::Member::{self, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::color_space::Space;
use spook_css::filter::{Filter, colored};
use spook_css::scheme::with_accent;
use spook_css::{
    Color, ComputedStyle, FontRequest, FontStyle, Language, font_style_with, is_canvas_filter, value_text,
};
use spook_dom::NodeId;
use spook_graphics::surface::{self, Blend, Clip, Ink, Line, Path, Pen, Picture, Shadow};
use spook_graphics::{DisplayItem, DisplayList, LineCap, LineJoin, Rasterizer, Surface, thick};
use spook_js::{FastMap, JsResult, Tracer, Value};
use spook_text::{
    Baselines, ColorGlyph, FaceId, Fonts, Glyph, GlyphRun, Glyphs, OutlineCommand, ShapedText, TextShaper,
    bidi,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

/// States that `save()` keeps. More are not kept.
const MAX_SAVED: usize = 4096;
/// Lengths in a dash pattern.
const MAX_DASHES: usize = 1024;
/// How far outside of the canvas shapes are drawn whose filter or shadow may reach into it.
const MAX_MARGIN: f32 = 1000.0;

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
    /// The color of the shadow as it was written.
    shadow_color: Tint,
    font: Rc<Font>,
    /// What text is drawn with, made of the font and what follows.
    request: Rc<FontRequest>,
    letter_spacing: Rc<str>,
    word_spacing: Rc<str>,
    kerning: &'static str,
    stretch: &'static str,
    caps: &'static str,
    rendering: &'static str,
    language: Rc<str>,
    align: &'static str,
    baseline: &'static str,
    direction: &'static str,
    smooth: bool,
    quality: &'static str,
    /// As it was written, if it does anything.
    filter: Option<Rc<str>>,
}

/// What `font` was set to.
struct Font {
    text: String,
    /// The size of the font around it, for sizes that are relative to that.
    around: f32,
    is_thin: bool,
    style: ComputedStyle,
}

impl Font {
    /// The style with other declarations on top, or `None` if the font is not valid.
    fn styled(text: &str, others: &str, around: f32, is_thin: bool, fonts: &Fonts) -> Option<ComputedStyle> {
        let mut style = font_style_with(text, others, around, &|font, unit| fonts.unit(font, unit))?;
        style.set_thin(is_thin);
        Some(style)
    }
}

impl Default for Settings {
    fn default() -> Self {
        let text = "10px sans-serif".to_owned();
        let style = font_style_with(&text, "", 10.0, &|_, _| 0.0).unwrap_or_default();
        let request = Rc::new(style.font());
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
            fill: Style::Color(Color::BLACK.into()),
            stroke: Style::Color(Color::BLACK.into()),
            line,
            alpha: 1.0,
            blend: Blend::OVER,
            shadow: Shadow { color: Color::TRANSPARENT, offset: [0.0; 2], blur: 0.0 },
            shadow_color: Color::TRANSPARENT.into(),
            font: Rc::new(Font { text, around: 10.0, is_thin: false, style }),
            request,
            letter_spacing: "0px".into(),
            word_spacing: "0px".into(),
            kerning: "auto",
            stretch: "normal",
            caps: "normal",
            rendering: "auto",
            language: "inherit".into(),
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
    pub space: Space,
    is_desynchronized: bool,
    is_read_often: bool,
}

pub fn attributes(cx: &mut Cx, index: usize) -> JsResult<Attributes> {
    let options = if cx.arg(index).is_object() { cx.dict(index)? } else { None };
    let has_alpha = cx.member(options, "alpha")?.is_none_or(|value| cx.vm.to_boolean(value));
    let space = super::color_space(cx, options)?.unwrap_or(Space::Srgb);
    super::check_word(cx, options, "colorType", &["unorm8", "float16"])?;
    let is_desynchronized = cx.member_bool(options, "desynchronized")?;
    let is_read_often = cx.member_bool(options, "willReadFrequently")?;
    Ok(Attributes { has_alpha, space, is_desynchronized, is_read_often })
}

impl Attributes {
    /// Gets a surface ready that nothing was drawn on yet.
    fn prepare(&self, surface: &mut Surface) {
        surface.set_space(self.space);
        surface.set_opaque(!self.has_alpha);
    }
}

pub struct Context {
    canvas: Value,
    pub backing: Backing,
    pub attributes: Attributes,
    pub settings: RefCell<Settings>,
    saved: RefCell<Vec<Settings>>,
    pub path: RefCell<Outline>,
    /// The colors that texts say, for those that say the same anywhere. Scripts set a few over and over.
    colors: RefCell<FastMap<String, Tint>>,
    /// For glyphs with colors of their own.
    rasterizer: RefCell<Option<Rasterizer>>,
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
        attributes.prepare(&mut backing.surface());
        Self {
            canvas,
            backing,
            attributes,
            settings: RefCell::default(),
            saved: RefCell::default(),
            path: RefCell::default(),
            colors: RefCell::default(),
            rasterizer: RefCell::default(),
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
        self.attributes.prepare(&mut self.surface());
    }

    /// Does something with a path that was given, or else with that of the context.
    fn with_path<T>(&self, given: Option<Outline>, f: impl FnOnce(&Outline) -> T) -> T {
        match given {
            Some(path) => f(&path),
            None => f(&self.path.borrow()),
        }
    }

    /// Fills a path in the way of `style`.
    fn paint(&self, cx: &Cx, path: Path, even_odd: bool, style: &Style) {
        style.with_ink(self.attributes.space, |ink| {
            self.put(cx, path, even_odd, &self.settings.borrow().pen(ink));
        });
        self.backing.changed(cx);
    }

    /// <https://html.spec.whatwg.org/multipage/canvas.html#drawing-model>
    fn put(&self, cx: &Cx, path: Path, even_odd: bool, pen: &Pen) {
        let Some(groups) = self.filter_groups(cx) else { return self.surface().fill(path, even_odd, pen) };
        let Some((picture, [x, y])) = self.filtered(cx, &path, even_odd, pen, groups) else { return };
        let [width, height] = picture.size().map(|side| side as f32);
        let (from, to) = ([0.0, 0.0, width, height], [x, y, width, height]);
        // The shadow is that of the result.
        let pen = Pen { transform: IDENTITY.map(|n| n as f32), alpha: 1.0, smooth: false, ..*pen };
        self.surface().draw(&picture, from, to, &pen);
    }

    /// The groups that do what the filter says. Without one, or if it refers to an element that is not there,
    /// shapes stay as they are.
    fn filter_groups(&self, cx: &Cx) -> Option<Vec<DisplayItem>> {
        let settings = self.settings.borrow();
        settings.filter.as_ref()?;
        let filters = settings.filters(&cx.view().fonts())?;
        let color = text_color(cx, self);
        if !filters.iter().any(|filter| matches!(filter, Filter::Reference(_))) {
            return Some(vec![DisplayItem::PushFilters(colored(&filters, color))]);
        }
        let node = cx.node_of(self.canvas)?;
        let size = self.backing.size().map(|side| side as f32);
        cx.view_of(node).canvas_filter(node, &filters, color, (size, self.backing.is_clean()))
    }

    /// Draws a shape apart and filters it. Says where the corner of the picture is.
    fn filtered(
        &self,
        cx: &Cx,
        path: &Path,
        even_odd: bool,
        pen: &Pen,
        groups: Vec<DisplayItem>,
    ) -> Option<(Picture, [f32; 2])> {
        let reach = match &groups[..] {
            [DisplayItem::PushFilters(filters)] => Some(filters.iter().map(reach).sum::<f32>()),
            // Elements can also draw where the shape is not.
            _ => None,
        };
        let shadow = pen.shadow.filter(|shadow| shadow.color.a > 0);
        let shadow = shadow.map_or(0.0, |s| s.offset[0].abs().max(s.offset[1].abs()) + 1.5 * s.blur + 1.0);
        let around = |margin: f32| {
            let [width, height] = self.backing.size().map(|side| side as f32);
            let margin = margin.min(MAX_MARGIN);
            [-margin, -margin, width + margin, height + margin]
        };
        let within = |[left, top, right, bottom]: [f32; 4], limit: [f32; 4]| {
            let (left, top) = (left.max(limit[0]).floor(), top.max(limit[1]).floor());
            let (right, bottom) = (right.min(limit[2]).ceil(), bottom.min(limit[3]).ceil());
            (left < right && top < bottom).then_some([left, top, right, bottom])
        };
        let (shape, out) = match reach {
            None => (around(shadow), around(shadow)),
            Some(reach) => {
                let bounds = path.bounds();
                let bounds = [bounds.left(), bounds.top(), bounds.right(), bounds.bottom()];
                let shape = within(bounds, around(reach + shadow))?;
                let [left, top, right, bottom] = shape;
                (shape, [left - reach, top - reach, right + reach, bottom + reach])
            }
        };
        let (shape, out) = (within(shape, shape)?, within(out, around(shadow))?);
        let surface =
            surface::apart(path, even_odd, pen, shape.map(|side| side as i32), self.attributes.space)?;
        if groups.iter().any(|group| matches!(group, DisplayItem::PushEffects(effects) if effects.is_private))
        {
            self.backing.set_clean(false);
        }

        let mut list = DisplayList::default();
        list.items.push(DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, -out[0], -out[1]]));
        list.items.extend(groups);
        let count = list.items.len();
        let rect = [shape[0], shape[1], shape[2] - shape[0], shape[3] - shape[1]];
        let surface = Arc::new(Mutex::new(surface));
        list.items.push(DisplayItem::Surface { surface, rect, is_sharp: false });
        list.items.extend((0..count).map(|_| DisplayItem::Pop));
        list.finish();
        let picture = self.picture(cx, &list, [out[2] - out[0], out[3] - out[1]].map(|side| side as u32))?;
        Some((picture, [out[0], out[1]]))
    }

    fn picture(&self, cx: &Cx, list: &DisplayList, [width, height]: [u32; 2]) -> Option<Picture> {
        let mut rasterizer = self.rasterizer.borrow_mut();
        let rasterizer = rasterizer.get_or_insert_with(|| Rasterizer::new(cx.view().fonts().glyphs()));
        Some(Picture::of(&rasterizer.picture(list, width, height)?))
    }

    fn fill(&self, cx: &Cx, outline: &Outline, even_odd: bool) {
        let style = self.settings.borrow().fill.clone();
        if let Some(path) = surface::filled(&outline.commands) {
            self.paint(cx, path, even_odd, &style);
        }
    }

    fn stroke(&self, cx: &Cx, outline: &Outline) {
        let style = self.settings.borrow().stroke.clone();
        let settings = self.settings.borrow();
        if settings.filter.is_some() {
            if let Some(path) = settings.outline(outline) {
                self.paint(cx, path, false, &style);
            }
        } else if !outline.commands.is_empty() {
            style.with_ink(self.attributes.space, |ink| {
                let transform = settings.transform.map(|n| n as f32);
                self.surface().stroke(&outline.commands, &settings.line, transform, &settings.pen(ink));
            });
            self.backing.changed(cx);
        }
    }
}

impl Settings {
    fn pen<'a>(&'a self, ink: &'a Ink) -> Pen<'a> {
        Pen {
            ink,
            transform: self.transform.map(|n| n as f32),
            alpha: self.alpha as f32,
            blend: self.blend,
            shadow: Some(self.shadow),
            clip: self.clip.as_ref(),
            smooth: self.smooth,
        }
    }

    /// Finds out what text is drawn with, after any part of that has changed.
    fn compose(&mut self, fonts: &Fonts) {
        let words = [
            ("letter-spacing", &*self.letter_spacing, "0px"),
            ("word-spacing", &*self.word_spacing, "0px"),
            ("font-kerning", self.kerning, "auto"),
            ("font-stretch", self.stretch, "normal"),
            ("font-variant-caps", self.caps, "normal"),
        ];
        let others: String = words
            .iter()
            .filter(|(_, word, default)| word != default)
            .map(|(name, word, _)| format!("{name}: {word};"))
            .collect();
        let font = &self.font;
        let style = match others.as_str() {
            "" => None,
            others => Font::styled(&font.text, others, font.around, font.is_thin, fonts),
        };
        self.request = Rc::new(style.as_ref().unwrap_or(&font.style).font());
    }

    /// What the filter does with the font as it is now, which lengths can depend on.
    fn filters(&self, fonts: &Fonts) -> Option<Arc<[Filter<f32>]>> {
        let (font, filter) = (&self.font, self.filter.as_ref()?);
        let filter = format!("filter: {filter}");
        Font::styled(&font.text, &filter, font.around, font.is_thin, fonts)?.filters.clone()
    }

    /// The outline of a line along a path.
    fn outline(&self, path: &Outline) -> Option<Path> {
        surface::outline(&path.commands, &self.line, self.transform.map(|n| n as f32))
    }
}

/// How far around a shape a filter draws.
fn reach(filter: &Filter<f32>) -> f32 {
    match filter {
        Filter::Blur(deviation) => 3.0 * deviation + 1.0,
        Filter::Shadow { offset: [x, y], deviation, .. } => 3.0 * deviation + x.abs().max(y.abs()) + 1.0,
        Filter::Color(..) | Filter::Reference(_) => 0.0,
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

/// A color that a canvas has, as scripts may know it.
fn own_color(cx: &Cx, context: &Context, property: &str) -> Option<Color> {
    let node = cx.node_of(context.canvas)?;
    Color::from_css(&cx.view_of(node).computed_value(node, None, property)?)
}

fn text_color(cx: &Cx, context: &Context) -> Color {
    own_color(cx, context, "color").unwrap_or(Color::BLACK)
}

/// How many colors a canvas remembers.
const MAX_COLORS: usize = 64;

/// A color as given for a canvas, where `currentcolor` is that of its text and
/// `accentcolor` its `accent-color`.
fn parse_color(cx: &Cx, context: &Context, text: &str) -> Option<Tint> {
    if let Some(known) = context.colors.borrow().get(text) {
        return Some(*known);
    }
    let lower = text.to_ascii_lowercase();
    let current = if lower.contains("currentcolor") { text_color(cx, context) } else { Color::BLACK };
    let accent = if lower.contains("accentcolor") { own_color(cx, context, "accent-color") } else { None };
    if let Some(accent) = accent {
        return Tint::from_css(&with_accent(text, accent), current);
    }
    let color = Tint::from_css(text, current)?;
    if !lower.contains("currentcolor") && !lower.contains("accentcolor") {
        let mut colors = context.colors.borrow_mut();
        if colors.len() >= MAX_COLORS {
            colors.clear();
        }
        colors.insert(text.to_owned(), color);
    }
    Some(color)
}

/// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-fillstyle>
fn set_style(cx: &mut Cx, set: fn(&mut Settings, Style)) -> JsResult {
    let value = cx.arg(0);
    let style = if let Some(gradient) = cx.state_of(value) {
        Some(Style::Gradient(value, gradient))
    } else if let Some(pattern) = cx.state_of(value) {
        let style = Style::Pattern(value, pattern);
        if !style.is_clean() {
            // This counts even if nothing is ever drawn with it.
            cx.state::<Context>()?.backing.set_clean(false);
        }
        Some(style)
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

/// A `Path2D` given first, and the argument after it. Without one, it is about the context's own path.
fn path_argument(cx: &mut Cx) -> JsResult<(Option<Outline>, usize)> {
    let context = cx.state::<Context>()?;
    if let Some(path) = cx.state_of::<Path2D>(cx.arg(0)) {
        let transform = context.settings.borrow().transform;
        return Ok((Some(path.0.borrow().transformed(transform)), 1));
    }
    if cx.arg(0).is_object() {
        return cx.type_error("The argument is not a Path2D");
    }
    Ok((None, 0))
}

/// A path and whether its fill rule is `evenodd`.
fn path_and_rule(cx: &mut Cx, skip: usize) -> JsResult<(Option<Outline>, bool)> {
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

/// Fills a rectangle of whole pixels with one opaque color, if that is all there is to do. Pages draw maps and
/// games from a great many of these.
fn fill_pixels(cx: &mut Cx) -> JsResult<bool> {
    let mut rect = [0.0; 4];
    for (index, side) in rect.iter_mut().enumerate() {
        // Turning anything else into a number may run a script, which must happen once.
        let Some(number) = cx.arg(index).as_number() else { return Ok(false) };
        *side = number;
    }
    let context = cx.state::<Context>()?;
    let settings = context.settings.borrow();
    let Style::Color(tint) = settings.fill else { return Ok(false) };
    let [a, b, c, d, e, f] = settings.transform;
    let is_plain = tint.shown.a == 255
        && settings.alpha == 1.0
        && settings.blend == Blend::OVER
        && settings.shadow.color.a == 0
        && settings.clip.is_none()
        && settings.filter.is_none()
        && b == 0.0
        && c == 0.0;
    let [x, y, width, height] = rect;
    let (x, y) = ([x, x + width].map(|x| x * a + e), [y, y + height].map(|y| y * d + f));
    if !is_plain || ![x, y].iter().flatten().all(|side| side.fract() == 0.0) {
        return Ok(false);
    }
    let place = [x[0].min(x[1]), y[0].min(y[1]), x[0].max(x[1]), y[0].max(y[1])];
    let color = tint.shown_in(context.attributes.space);
    context.surface().fill_pixels(place.map(|side| side as usize), color);
    context.backing.changed(cx);
    Ok(true)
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
            surface.erase(path, settings.clip.as_ref());
        }
    }
    context.backing.changed(cx);
    Ok(Value::Undefined)
}

fn is_point_in(cx: &mut Cx, path: Option<Outline>, at: Point, even_odd: bool, stroke: bool) -> JsResult {
    let context = cx.state::<Context>()?;
    let path = context.with_path(path, |path| match stroke {
        true => context.settings.borrow().outline(path),
        false => surface::filled(&path.commands),
    });
    let at = at.map(|n| n as f32);
    Ok(path.is_some_and(|path| surface::contains(&path, even_odd, at)).into())
}

/// The numbers that come after a path, if there is one.
fn point_argument(cx: &mut Cx, skip: usize) -> JsResult<Point> {
    Ok([cx.vm.to_number(cx.arg(skip))?, cx.vm.to_number(cx.arg(skip + 1))?])
}

// Text.

/// Whether the size in a `font` value depends on the font around it.
fn is_relative(font: &str) -> bool {
    const UNITS: [&str; 7] = ["em", "ex", "ch", "ic", "cap", "lh", "%"];
    font.to_ascii_lowercase().split(|c: char| c.is_whitespace() || c == '/').any(|word| {
        let is_number = word.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '+'));
        matches!(word, "larger" | "smaller")
            || word.contains('(')
            || is_number && !word.ends_with("rem") && UNITS.iter().any(|unit| word.ends_with(unit))
    })
}

/// The element whose style a context goes by: its canvas, or the root of the document if it has none.
fn styled_element(cx: &Cx, context: &Context) -> Option<NodeId> {
    cx.node_of(context.canvas).or_else(|| {
        let window = cx.window().document.get();
        root_element(&cx.world.document.borrow(), window)
    })
}

fn is_rtl(cx: &Cx, context: &Context) -> bool {
    let direction = context.settings.borrow().direction;
    if direction != "inherit" {
        return direction == "rtl";
    }
    if let Some(inherited) = &context.backing.inherited {
        return inherited.is_rtl;
    }
    styled_element(cx, context).is_some_and(|node| has_rtl_style(cx, node))
}

pub fn has_rtl_style(cx: &Cx, node: NodeId) -> bool {
    cx.view_of(node).computed_value(node, None, "direction").is_some_and(|value| value == "rtl")
}

/// What text is drawn with now, in the language that it has.
fn font_request(cx: &Cx, context: &Context) -> Rc<FontRequest> {
    let settings = context.settings.borrow();
    let language = if *settings.language != *"inherit" {
        Language::new(&settings.language)
    } else if let Some(inherited) = &context.backing.inherited {
        Language::new(&inherited.language)
    } else {
        let node = styled_element(cx, context);
        let document = cx.world.document.borrow();
        node.and_then(|node| document.language(node)).map(Language::new).unwrap_or_default()
    };
    if settings.request.language == language {
        return settings.request.clone();
    }
    Rc::new(FontRequest { language, ..(*settings.request).clone() })
}

/// A text on one line, as parts that each run in one direction.
struct LaidOut {
    /// With how far from the left they start.
    parts: Vec<(f32, Arc<ShapedText>)>,
    width: f32,
}

fn lay_out(fonts: &Fonts, font: &FontRequest, text: &str, rtl: bool) -> LaidOut {
    if !rtl && !bidi::is_mixed(text) {
        let shaped = fonts.shape(font, text);
        let width = shaped.width;
        return LaidOut { parts: vec![(0.0, shaped)], width };
    }
    let levels = bidi::letter_levels(text.chars().map(|c| (c, None)), rtl);
    // The level of each part, and where it ends.
    let mut ends: Vec<(u8, usize)> = Vec::new();
    for ((at, c), level) in text.char_indices().zip(levels) {
        let end = at + c.len_utf8();
        match ends.last_mut() {
            Some((last, known)) if *last == level => *known = end,
            _ => ends.push((level, end)),
        }
    }
    let order = bidi::visual_order(&ends.iter().map(|(level, _)| *level).collect::<Vec<_>>());
    let mut out = LaidOut { parts: Vec::with_capacity(ends.len()), width: 0.0 };
    for index in order {
        let (level, end) = ends[index];
        let start = if index == 0 { 0 } else { ends[index - 1].1 };
        let shaped = fonts.shape_in(font, &text[start..end], Some(level % 2 == 1));
        let left = out.width;
        out.width += shaped.width;
        out.parts.push((left, shaped));
    }
    out
}

/// `letterSpacing` and `wordSpacing` are lengths in any unit, and nothing else.
fn set_spacing(cx: &mut Cx, name: &str, set: fn(&mut Settings, Rc<str>)) -> JsResult {
    let text = value_text(name, &cx.string(0)?);
    let is_length = |text: &String| {
        text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '.')) && !text.ends_with('%')
    };
    if let Some(text) = text.filter(is_length) {
        change_text(cx, |s| set(s, text.into()))?;
    }
    Ok(Value::Undefined)
}

/// Sets one of the known words, which text is drawn in the way of.
fn set_text_word(cx: &mut Cx, words: &[&'static str], set: fn(&mut Settings, &'static str)) -> JsResult {
    let word = cx.string(0)?;
    if let Some(known) = words.iter().find(|known| **known == word) {
        change_text(cx, |s| set(s, known))?;
    }
    Ok(Value::Undefined)
}

fn change_text(cx: &mut Cx, change: impl FnOnce(&mut Settings)) -> JsResult {
    let fonts = cx.view().fonts();
    settings(cx, |s| {
        change(s);
        s.compose(&fonts);
    })
}

fn set_font(cx: &mut Cx) -> JsResult {
    let (text, fonts) = (cx.string(0)?, cx.view().fonts());
    let context = cx.state::<Context>()?;
    let computed = |name: &str| {
        let node = cx.node_of(context.canvas)?;
        cx.view_of(node).computed_value(node, None, name)
    };
    let around = if is_relative(&text) { computed("font-size") } else { None };
    let around = around.and_then(|size| size.strip_suffix("px")?.parse().ok()).unwrap_or(10.0);
    let smoothing = if cfg!(target_os = "macos") { computed("-webkit-font-smoothing") } else { None };
    let is_thin = smoothing.is_some_and(|word| matches!(word.as_str(), "antialiased" | "none"));
    let Some(style) = Font::styled(&text, "", around, is_thin, &fonts) else { return Ok(Value::Undefined) };
    // The font has its own capitals. Browsers agree on that, but the standard does
    // not say so yet: <https://github.com/whatwg/html/issues/8103>
    change_text(cx, |s| (s.font, s.caps) = (Rc::new(Font { text, around, is_thin, style }), "normal"))
}

/// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-font>
fn font_text(style: &ComputedStyle) -> String {
    let mut out = String::new();
    if style.font_style != FontStyle::Normal {
        out += &format!("{} ", style.value_text("font-style").unwrap_or_default());
    }
    if style.value_text("font-variant-caps").is_some_and(|caps| caps == "small-caps") {
        out += "small-caps ";
    }
    if style.font_weight != 400.0 {
        out += &format!("{} ", style.value_text("font-weight").unwrap_or_default());
    }
    let families = style.value_text("font-family").unwrap_or_default();
    format!("{out}{}px {families}", style.font_size)
}

/// Text with every kind of space turned into a normal one, and without what has no width in any font.
fn prepare(text: &str) -> String {
    text.replace('\0', "").replace(['\t', '\n', '\x0c', '\r'], " ")
}

/// How far to the left of its anchor text starts, for its width.
fn shift(settings: &Settings, is_rtl: bool, width: f64) -> f64 {
    match settings.align {
        "center" => width / 2.0,
        "right" => width,
        "end" if !is_rtl => width,
        "start" if is_rtl => width,
        _ => 0.0,
    }
}

/// How far the text's baseline is below its anchor.
fn drop(settings: &Settings, ascent: f64, descent: f64, lines: &Baselines) -> f64 {
    match settings.baseline {
        "top" => ascent,
        "hanging" => lines.hanging.into(),
        "middle" => (ascent - descent) / 2.0,
        "ideographic" => lines.ideographic[1].into(),
        "bottom" => -descent,
        _ => 0.0,
    }
}

/// Text at a place, as shapes to fill or to go around.
#[derive(Default)]
struct PlacedText {
    outline: Outline,
    /// Glyphs with colors of their own, from the point where the text starts.
    colored: Vec<GlyphRun>,
    size: f32,
    transform: Matrix,
}

fn placed_text(cx: &mut Cx, style: fn(&Settings) -> &Style) -> JsResult<Option<PlacedText>> {
    let text = prepare(&cx.string(0)?);
    let at = [cx.vm.to_number(cx.arg(1))?, cx.vm.to_number(cx.arg(2))?];
    let limit = if cx.has(3) { Some(cx.vm.to_number(cx.arg(3))?) } else { None };
    if at.iter().chain(&limit).any(|n| !n.is_finite()) || limit.is_some_and(|limit| limit <= 0.0) {
        return Ok(None);
    }
    let (context, fonts) = (cx.state::<Context>()?, cx.view().fonts());
    let (font, is_rtl) = (font_request(cx, &context), is_rtl(cx, &context));
    let settings = context.settings.borrow();
    let (line, metrics) = (lay_out(&fonts, &font, &text, is_rtl), fonts.exact_metrics(&font));
    let width = f64::from(line.width);
    let squeeze = limit.map_or(1.0, |limit| (limit / width).min(1.0));
    let x = at[0] - shift(&settings, is_rtl, width * squeeze);
    let y = at[1] + drop(&settings, metrics.ascent.into(), metrics.descent.into(), &fonts.baselines(&font));
    let transform = multiply(settings.transform, [squeeze, 0.0, 0.0, 1.0, x, y]);
    let mut out = PlacedText { size: font.size, transform, ..PlacedText::default() };
    let glyphs = fonts.glyphs();
    let pixels = settings.transform[0].hypot(settings.transform[1]) as f32;
    let runs = line.parts.iter().flat_map(|(left, shaped)| {
        let is_thick = cfg!(target_os = "macos") && !shaped.is_thin;
        shaped.runs.iter().map(move |run| (*left, is_thick, run))
    });
    for (left, is_thick, run) in runs {
        let size = font.size * run.scale;
        let growth = if is_thick { thick::growth(style(&settings).color(), size * pixels) } else { 0.0 };
        let has_colors = glyphs.has_colors(run.face);
        let size = f64::from(size);
        for glyph in &run.glyphs {
            let glyph = Glyph { x: left + glyph.x, ..*glyph };
            if has_colors && glyphs.color_glyph(run.face, glyph.id).is_some() {
                out.colored.push(GlyphRun { glyphs: vec![glyph], ..run.clone() });
                continue;
            }
            let place = multiply(transform, [size, 0.0, 0.0, size, glyph.x.into(), glyph.y.into()]);
            let outline = fonts.outline(run.face, glyph.id).unwrap_or_default();
            for command in thick::grown(outline, growth) {
                let moved = |[x, y]: [f32; 2]| apply(place, [x.into(), y.into()]).map(|n| n as f32);
                out.outline.commands.push(match command {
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

/// Draws glyphs with colors of their own, of which only how transparent the
/// style is changes any.
fn draw_colored(cx: &Cx, context: &Context, text: PlacedText, color: Color) {
    let (size, transform) = (text.size, text.transform);
    let [mut left, mut top, mut right, mut bottom] = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for run in &text.colored {
        // Far enough around the point where a glyph starts.
        let em = f64::from(size * run.scale);
        for [across, down] in [[-1.0, -2.0], [3.0, -2.0], [3.0, 1.0], [-1.0, 1.0]] {
            let at = run.glyphs.first().map_or([0.0; 2], |glyph| [glyph.x.into(), glyph.y.into()]);
            let [x, y] = apply(transform, [at[0] + across * em, at[1] + down * em]);
            (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x), bottom.max(y));
        }
    }
    let (width, height) = {
        let surface = context.surface();
        (f64::from(surface.width()), f64::from(surface.height()))
    };
    let (left, top) = (left.floor().max(0.0), top.floor().max(0.0));
    let (width, height) = (right.ceil().min(width) - left, bottom.ceil().min(height) - top);
    if !(width >= 1.0 && height >= 1.0) {
        return;
    }
    let mut list = DisplayList::default();
    let [a, b, c, d, e, f] = transform;
    list.items.push(DisplayItem::PushTransform([a, b, c, d, e - left, f - top].map(|n| n as f32)));
    let shaped = ShapedText { runs: text.colored, ..ShapedText::default() };
    list.items.push(DisplayItem::Text { shaped: shaped.into(), origin: [0.0; 2], size, color, blur: None });
    list.items.push(DisplayItem::Pop);
    list.finish();
    let Some(picture) = context.picture(cx, &list, [width as u32, height as u32]) else { return };
    let (settings, ink) = (context.settings.borrow(), Ink::Color(color));
    let pen = Pen { transform: IDENTITY.map(|n| n as f32), ..settings.pen(&ink) };
    let [left, top, width, height] = [left, top, width, height].map(|n| n as f32);
    let (from, to) = ([0.0, 0.0, width, height], [left, top, width, height]);
    if let Some((path, ink)) = surface::image_shape(&picture, from, to, pen.transform) {
        context.put(cx, path, false, &Pen { ink: &ink, ..pen });
    }
    context.backing.changed(cx);
}

fn draw_text(cx: &mut Cx, style: fn(&Settings) -> &Style, draw: fn(&Context, &Cx, &Outline)) -> JsResult {
    let Some(text) = placed_text(cx, style)? else { return Ok(Value::Undefined) };
    let context = cx.state::<Context>()?;
    draw(&context, cx, &text.outline);
    if !text.colored.is_empty() {
        let color = style(&context.settings.borrow()).color();
        draw_colored(cx, &context, text, color);
    }
    Ok(Value::Undefined)
}

/// The points that the ink of a glyph is between, in ems.
fn ink_points(fonts: &Fonts, glyphs: &Glyphs, face: FaceId, glyph: u32) -> Vec<[f32; 2]> {
    let ends = |outline: &[OutlineCommand]| -> Vec<[f32; 2]> {
        let end = |command: &OutlineCommand| match *command {
            OutlineCommand::Move(to)
            | OutlineCommand::Line(to)
            | OutlineCommand::Quad(_, to)
            | OutlineCommand::Cubic(_, _, to) => Some(to),
            OutlineCommand::Close => None,
        };
        outline.iter().filter_map(end).collect()
    };
    let colored = if glyphs.has_colors(face) { glyphs.color_glyph(face, glyph) } else { None };
    match colored {
        Some(ColorGlyph::Picture(_, place) | ColorGlyph::Painted(_, place)) => {
            let [left, top, width, height] = place;
            vec![[left, top], [left + width, top + height]]
        }
        Some(ColorGlyph::Layers(layers)) => layers.iter().flat_map(|layer| ends(&layer.outline)).collect(),
        None => ends(&fonts.outline(face, glyph).unwrap_or_default()),
    }
}

/// The values of `TextMetrics`, in the order of its members.
struct Metrics([f64; 12]);
impl State for Metrics {}

fn measure_text(cx: &mut Cx) -> JsResult {
    let text = prepare(&cx.string(0)?);
    let (context, fonts) = (cx.state::<Context>()?, cx.view().fonts());
    let (font, is_rtl) = (font_request(cx, &context), is_rtl(cx, &context));
    let settings = context.settings.borrow().clone();
    let (line, metrics) = (lay_out(&fonts, &font, &text, is_rtl), fonts.exact_metrics(&font));
    let (width, size) = (f64::from(line.width), f64::from(font.size));
    let (ascent, descent) = (f64::from(metrics.ascent), f64::from(metrics.descent));
    // How far ink reaches to the left, right, up and down.
    let mut reach = [f64::NEG_INFINITY; 4];
    let glyphs = fonts.glyphs();
    let runs = line.parts.iter().flat_map(|(left, shaped)| shaped.runs.iter().map(move |run| (*left, run)));
    for (left, run) in runs {
        for glyph in &run.glyphs {
            for to in ink_points(&fonts, &glyphs, run.face, glyph.id) {
                let size = size * f64::from(run.scale);
                let x = f64::from(left + glyph.x) + f64::from(to[0]) * size;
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
    let lines = fonts.baselines(&font);
    let (shift, drop) = (shift(&settings, is_rtl, width), drop(&settings, ascent, descent, &lines));
    let [left, right, up, down] = reach;
    // The em square is as far above and below the baseline as the font is, in proportion.
    let tall = ascent + descent;
    let em = if tall > 0.0 { [ascent, descent].map(|part| part * size / tall) } else { [size, 0.0] };
    let values = [
        width,
        left + shift,
        right - shift,
        ascent - drop,
        descent + drop,
        up - drop,
        down + drop,
        em[0] - drop,
        em[1] + drop,
        f64::from(lines.hanging) - drop,
        f64::from(lines.alphabetic) - drop,
        f64::from(lines.ideographic[1]) - drop,
    ];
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
    Get("emHeightAscent", |cx| metric(cx, 7)),
    Get("emHeightDescent", |cx| metric(cx, 8)),
    Get("hangingBaseline", |cx| metric(cx, 9)),
    Get("alphabeticBaseline", |cx| metric(cx, 10)),
    Get("ideographicBaseline", |cx| metric(cx, 11)),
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
    let settings = context.settings.borrow();
    let pen = settings.pen(&ink);
    if let Some((path, ink)) = surface::image_shape(&picture, from, to, pen.transform) {
        context.put(cx, path, false, &Pen { ink: &ink, ..pen });
    }
    context.backing.changed(cx);
    Ok(Value::Undefined)
}

const STRETCHES: [&str; 9] = [
    "ultra-condensed",
    "extra-condensed",
    "condensed",
    "semi-condensed",
    "normal",
    "semi-expanded",
    "expanded",
    "extra-expanded",
    "ultra-expanded",
];
const VARIANT_CAPS: [&str; 7] =
    ["normal", "small-caps", "all-small-caps", "petite-caps", "all-petite-caps", "unicase", "titling-caps"];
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
        for (name, word) in [("colorSpace", attributes.space.name()), ("colorType", "unorm8")] {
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
        "filter",
        |cx| {
            let filter = setting(cx, |s| s.filter.clone())?;
            cx.new_string(filter.as_deref().unwrap_or("none"))
        },
        |cx| {
            let text = cx.string(0)?;
            if is_canvas_filter(&text) {
                let is_none = text.trim().eq_ignore_ascii_case("none");
                settings(cx, |s| s.filter = (!is_none).then(|| text.into()))?;
            }
            Ok(Value::Undefined)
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
        ink::gradient(cx, Ink::Linear { from: [a, b], to: [x, y], stops: Arc::default() })
    }),
    Method("createRadialGradient", 6, |cx| {
        let [a, b, r, x, y, end] = finite::<6>(cx)?;
        if r < 0.0 || end < 0.0 {
            return cx.throw("IndexSizeError", "The radius is negative");
        }
        ink::gradient(cx, Ink::Radial { from: [a, b, r], to: [x, y, end], stops: Arc::default() })
    }),
    Method("createConicGradient", 3, |cx| {
        let [start, x, y] = finite::<3>(cx)?;
        ink::gradient(cx, Ink::Conic { center: [x, y], start, stops: Arc::default() })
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
            let color = setting(cx, |s| s.shadow_color)?;
            cx.new_string(&color.text())
        },
        |cx| {
            let (text, context) = (cx.string(0)?, cx.state::<Context>()?);
            let (color, space) = (parse_color(cx, &context, &text), context.attributes.space);
            settings(cx, |s| {
                if let Some(color) = color {
                    (s.shadow.color, s.shadow_color) = (color.shown_in(space), color);
                }
            })
        },
    ),
    // Rectangles.
    Method("clearRect", 4, clear_rect),
    Method("fillRect", 4, |cx| {
        if fill_pixels(cx)? {
            return Ok(Value::Undefined);
        }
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
        let context = cx.state::<Context>()?;
        context.with_path(path, |path| context.fill(cx, path, even_odd));
        Ok(Value::Undefined)
    }),
    Method("stroke", 0, |cx| {
        let (path, _) = path_argument(cx)?;
        let context = cx.state::<Context>()?;
        context.with_path(path, |path| context.stroke(cx, path));
        Ok(Value::Undefined)
    }),
    Method("clip", 0, |cx| {
        let (path, even_odd) = path_and_rule(cx, 0)?;
        let context = cx.state::<Context>()?;
        let path = context.with_path(path, |path| surface::filled(&path.commands));
        let around = context.settings.borrow().clip.clone();
        let size = context.surface().usable_size();
        let clip = size.and_then(|size| Clip::new(size, path.as_ref(), even_odd, around.as_ref()));
        settings(cx, |s| s.clip = clip)
    }),
    Method("isPointInPath", 2, |cx| {
        let (path, even_odd) = path_and_rule(cx, 2)?;
        let skip = usize::from(cx.arg(0).is_object());
        let at = point_argument(cx, skip)?;
        is_point_in(cx, path, at, even_odd, false)
    }),
    Method("isPointInStroke", 2, |cx| {
        let (path, skip) = path_argument(cx)?;
        let at = point_argument(cx, skip)?;
        is_point_in(cx, path, at, false, true)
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
    // Text.
    Attr(
        "font",
        |cx| {
            let font = setting(cx, |s| s.font.clone())?;
            cx.new_string(&font_text(&font.style))
        },
        set_font,
    ),
    Attr(
        "letterSpacing",
        |cx| {
            let text = setting(cx, |s| s.letter_spacing.clone())?;
            cx.new_string(&text)
        },
        |cx| set_spacing(cx, "letter-spacing", |s, text| s.letter_spacing = text),
    ),
    Attr(
        "wordSpacing",
        |cx| {
            let text = setting(cx, |s| s.word_spacing.clone())?;
            cx.new_string(&text)
        },
        |cx| set_spacing(cx, "word-spacing", |s, text| s.word_spacing = text),
    ),
    Attr(
        "fontKerning",
        |cx| {
            let word = setting(cx, |s| s.kerning)?;
            cx.new_string(word)
        },
        |cx| set_text_word(cx, &["auto", "normal", "none"], |s, word| s.kerning = word),
    ),
    Attr(
        "fontStretch",
        |cx| {
            let word = setting(cx, |s| s.stretch)?;
            cx.new_string(word)
        },
        |cx| set_text_word(cx, &STRETCHES, |s, word| s.stretch = word),
    ),
    Attr(
        "fontVariantCaps",
        |cx| {
            let word = setting(cx, |s| s.caps)?;
            cx.new_string(word)
        },
        |cx| set_text_word(cx, &VARIANT_CAPS, |s, word| s.caps = word),
    ),
    Attr(
        "textRendering",
        |cx| {
            let word = setting(cx, |s| s.rendering)?;
            cx.new_string(word)
        },
        // All of these look the same here.
        |cx| {
            let words = ["auto", "optimizeSpeed", "optimizeLegibility", "geometricPrecision"];
            set_word(cx, &words, |s, word| s.rendering = word)
        },
    ),
    Attr(
        "lang",
        |cx| {
            let text = setting(cx, |s| s.language.clone())?;
            cx.new_string(&text)
        },
        |cx| {
            let text = cx.string(0)?;
            settings(cx, |s| s.language = text.into())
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
        draw_text(cx, |s| &s.fill, |context, cx, outline| context.fill(cx, outline, false))
    }),
    Method("strokeText", 3, |cx| {
        draw_text(cx, |s| &s.stroke, |context, cx, outline| context.stroke(cx, outline))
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

/// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-drawfocusifneeded>
fn draw_focus(cx: &mut Cx) -> JsResult {
    let path = cx.state_of::<Path2D>(cx.arg(0));
    let node = cx.node(usize::from(path.is_some()))?;
    let context = cx.state::<Context>()?;
    let is_focused = {
        let document = cx.world.document.borrow();
        let canvas = cx.node_of(context.canvas);
        document.interaction().focused == Some(node)
            && canvas.is_some_and(|c| c != node && document.is_shadow_including_ancestor(c, node))
    };
    if !is_focused {
        return Ok(Value::Undefined);
    }
    let settings = context.settings.borrow();
    let path = match &path {
        Some(path) => path.0.borrow().transformed(settings.transform),
        None => context.path.borrow().clone(),
    };
    // The ring is as wide at any scale, and has neither shadows nor transparency.
    let line = Line { width: 2.0, join: LineJoin::Round, ..Settings::default().line };
    let identity = IDENTITY.map(|n| n as f32);
    if let Some(ring) = surface::outline(&path.commands, &line, identity) {
        let ink = Ink::Color(Tint::from(FOCUS_RING).shown_in(context.attributes.space));
        let pen =
            Pen { transform: identity, alpha: 1.0, blend: Blend::OVER, shadow: None, ..settings.pen(&ink) };
        context.surface().fill(ring, false, &pen);
        context.backing.changed(cx);
    }
    Ok(Value::Undefined)
}

const FOCUS_RING: Color = Color { r: 0, g: 95, b: 204, a: 255 };

const FOCUS: &[Member] = &[Method("drawFocusIfNeeded", 1, draw_focus)];

pub const CONTEXT: Interface =
    interface("CanvasRenderingContext2D").members(CANVAS).mixins(&[MEMBERS, FOCUS, PATH]);

pub const OFFSCREEN_CONTEXT: Interface =
    interface("OffscreenCanvasRenderingContext2D").everywhere().members(CANVAS).mixins(&[MEMBERS, PATH]);
