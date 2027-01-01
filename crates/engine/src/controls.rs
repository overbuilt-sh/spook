//! Text that the user edits in form controls: where the caret and the
//! selection are, and how far the text is scrolled.

use crate::geometry;
use crate::laid::around;
use crate::scroll::Tree;
use crate::selecting::ends;
use spook_accessibility::{Shown, Way};
use spook_css::color_space::AnyColor;
use spook_css::{Color, ComputedStyle, Edges, Gauge, LineHeight, TextAlign, image};
use spook_dom::forms::gauge::{self, Level};
use spook_dom::forms::range::Slider;
use spook_dom::{Document, NodeId};
use spook_graphics::{DisplayItem, LineCap, LineJoin, Radii, Stroke, StrokeShape};
use spook_layout::{Fragment, FragmentContent, Rect, control_text, shown_offset, value_offset};
use spook_text::{FontUnit, Fonts, OutlineCommand, TextShaper};
use unicode_segmentation::UnicodeSegmentation;

/// `[x, y, width, height]` from the corner of the control's border box.
type Area = [f32; 4];

/// The focused text control.
pub struct Editing {
    pub node: NodeId,
    pub selection: Vec<Area>,
    pub caret: Option<Area>,
    /// Lines below text that an input method still changes.
    pub composing: Vec<Area>,
    /// How far the text moves so that the caret can be seen.
    pub shift: [f32; 2],
}

/// Text that was put on a line.
struct Run<'a> {
    start: usize,
    end: usize,
    x: f32,
    y: f32,
    height: f32,
    style: &'a ComputedStyle,
    /// The width of text that runs from right to left.
    reversed: Option<f32>,
}

/// A control that is laid out, with the text it shows.
struct Control<'a> {
    step_width: f32,
    fonts: &'a Fonts,
    fragment: &'a Fragment,
    text: String,
    runs: Vec<Run<'a>>,
}

impl<'a> Control<'a> {
    fn new(document: &Document, fonts: &'a Fonts, fragment: &'a Fragment, node: NodeId) -> Option<Self> {
        let shown = control_text(document, node)?;
        let text = if shown.is_placeholder { String::new() } else { shown.text };
        let step_width = sign_width(document, fragment);
        let mut control = Self { fonts, fragment, text, runs: Vec::new(), step_width };
        for child in &fragment.children {
            control.collect(child, 0.0, 0.0);
        }
        if control.text.is_empty() {
            // What was found are the words of the placeholder.
            let start = control.start();
            control.runs.truncate(1);
            for run in &mut control.runs {
                (run.x, run.reversed) = (start, run.style.rtl.then_some(0.0));
            }
        }
        Some(control)
    }

    fn collect(&mut self, fragment: &'a Fragment, x: f32, y: f32) {
        let (x, y) = (x + fragment.rect.x, y + fragment.rect.y);
        if let FragmentContent::Text { text, rtl, .. } = &fragment.content {
            // What is between two pieces are line breaks.
            let from = self.runs.last().map_or(0, |run| run.end);
            let found = self.text.get(from..).and_then(|rest| rest.find(&**text));
            let start = from + found.unwrap_or(0);
            let end = if found.is_some() { start + text.len() } else { start };
            let style = &fragment.style;
            let reversed = rtl.then_some(fragment.rect.width);
            self.runs.push(Run { start, end, x, y, height: fragment.rect.height, style, reversed });
        }
        for child in &fragment.children {
            self.collect(child, x, y);
        }
    }

    fn width(&self, style: &ComputedStyle, text: &str) -> f32 {
        self.fonts.shape(&style.font(), text).width
    }

    /// Where a place in the text of a run is.
    fn place(&self, run: &Run, offset: usize) -> f32 {
        let width = self.width(run.style, &self.text[run.start..offset]);
        run.x + run.reversed.map_or(width, |whole| whole - width)
    }

    fn line_height(&self) -> f32 {
        let style = &self.fragment.style;
        match style.line_height {
            LineHeight::Normal => self.fonts.unit(&style.font(), FontUnit::Line),
            LineHeight::Number(n) => n * style.font_size,
            LineHeight::Px(px) => px,
        }
    }

    /// The area for the content, as `[left, top, right, bottom]`.
    fn inside(&self) -> [f32; 4] {
        let Fragment { rect, border, style, .. } = self.fragment;
        let padding = |length: &spook_css::LengthPercentage| length.resolve_size(rect.width);
        [
            border.left + padding(&style.padding.left) + if style.rtl { self.step_width } else { 0.0 },
            border.top + padding(&style.padding.top),
            rect.width
                - border.right
                - padding(&style.padding.right)
                - if style.rtl { 0.0 } else { self.step_width },
            rect.height - border.bottom - padding(&style.padding.bottom),
        ]
    }

    /// Where a text begins that is still empty. This can be in the middle of
    /// the placeholder, but never depends on it.
    fn start(&self) -> f32 {
        let ([left, _, right, _], style) = (self.inside(), &self.fragment.style);
        // The caret has to fit in.
        let last = (right - 1.0).max(left);
        let [indent, ..] = style.text_indent.starts(right - left);
        match style.text_align {
            TextAlign::Center | TextAlign::BlocksCenter => {
                (left + right + if style.rtl { -indent } else { indent }) / 2.0
            }
            TextAlign::Left | TextAlign::BlocksLeft if style.rtl => left,
            TextAlign::Right | TextAlign::BlocksRight if !style.rtl => last,
            TextAlign::End => {
                if style.rtl {
                    left
                } else {
                    last
                }
            }
            _ if style.rtl => last - indent,
            _ => left + indent,
        }
    }

    /// The left and top of the caret at a place in the text, and its height.
    fn caret(&self, offset: usize) -> [f32; 3] {
        let [left, top, ..] = self.inside();
        let Some(run) = self.runs.iter().rev().find(|run| run.start <= offset) else {
            return [left, top, self.line_height()];
        };
        if offset <= run.end {
            return [self.place(run, offset), run.y, run.height];
        }
        // An empty line, some way below.
        let lines = self.text[run.end..offset].matches('\n').count();
        [left, run.y + lines as f32 * self.line_height(), run.height]
    }

    fn shift(&self, caret: usize) -> [f32; 2] {
        let [left, top, right, bottom] = self.inside();
        let [x, y, height] = self.caret(caret);
        let last = self.caret(self.text.trim_end_matches('\u{200b}').len());
        // No further than there is text.
        let across = (x + 1.0 - right).max(0.0).min((last[0] + 1.0 - right).max(0.0));
        let down = (y + height - bottom).max(0.0);
        let is_short = bottom - top < height;
        [if right > left { across } else { 0.0 }, if is_short { 0.0 } else { down }]
    }
}

/// The buttons of a number field.
pub fn stepper(fragment: &Fragment) -> Option<Rect> {
    (fragment.style.appearance && !fragment.style.hides_steps).then(|| sign(fragment)).flatten()
}

/// The place for a sign at the end of a field. In border-box coordinates, shared
/// by drawing and pointer hit testing.
pub fn sign(fragment: &Fragment) -> Option<Rect> {
    let style = &fragment.style;
    let border = &fragment.border;
    let width = 16.0 * style.scale;
    let height = fragment.rect.height - border.top - border.bottom;
    if style.writing.is_vertical()
        || height < 12.0 * style.scale
        || fragment.rect.width - border.left - border.right < 2.0 * width
    {
        return None;
    }
    let x = if style.rtl { border.left } else { fragment.rect.width - border.right - width };
    Some(Rect { x, y: border.top, width, height })
}

fn sign_width(document: &Document, fragment: &Fragment) -> f32 {
    let area = match fragment.node.and_then(|id| document.element(id)) {
        Some(element) if element.is_number_input() => stepper(fragment),
        // Pages style these without the usual look, and still count on the sign.
        Some(element) if element.is_dated() => sign(fragment),
        _ => None,
    };
    area.map_or(0.0, |area| area.width)
}

pub fn text_clip(document: &Document, fragment: &Fragment, mut rect: Rect) -> Rect {
    let width = sign_width(document, fragment);
    rect.width = (rect.width - width).max(0.0);
    if fragment.style.rtl {
        rect.x += width;
    }
    rect
}

/// The value of a control and its selection, in bytes.
fn selection(document: &Document, node: NodeId) -> Option<(String, usize, usize)> {
    let element = document.element(node).filter(|element| element.is_text_control())?;
    if let Some(date) = spook_dom::forms::date::DateEdit::get(element) {
        let shown = date.shown();
        let (start, end) = date.selection(shown.len());
        return Some((shown, start, end));
    }
    let value = document.control_value(node);
    let (start, end) = element.extra.as_ref().map_or((0, 0), |extra| extra.selection);
    let (start, end) = (byte(&value, start), byte(&value, end.max(start)));
    Some((value, start, end))
}

/// The byte of a text that a UTF-16 unit is at.
fn byte(value: &str, offset: u32) -> usize {
    let mut left = offset as usize;
    let found = value.char_indices().find(|(_, c)| {
        let is_there = left == 0;
        left = left.saturating_sub(c.len_utf16());
        is_there
    });
    found.map_or(value.len(), |(at, _)| at)
}

pub fn editing(document: &Document, root: &Fragment, fonts: &Fonts) -> Option<Editing> {
    let node = document.interaction().focused?;
    let (value, start, end) = selection(document, node)?;
    let (fragment, ..) = geometry::locate(root, &Tree::default(), &around(document, node), node)?;
    let control = Control::new(document, fonts, fragment, node)?;
    let limit = control.text.len();
    let shown = |at: usize| shown_offset(document, node, &value, at).min(limit);
    let areas = |start: usize, end: usize| -> Vec<Area> {
        let runs = control.runs.iter().filter(|run| run.start < end && run.end > start);
        let area = |run: &Run| {
            let [from, to] = [start, end].map(|at| control.place(run, at.clamp(run.start, run.end)));
            [from.min(to), run.y, (to - from).abs(), run.height]
        };
        runs.map(area).collect()
    };
    let (start, end) = (shown(start), shown(end));
    let selection = areas(start, end);
    let composing = document.element(node).and_then(|element| element.extra.as_ref()?.composing);
    let composing = composing.map(|(from, to)| areas(shown(byte(&value, from)), shown(byte(&value, to))));
    let line = |[x, y, width, height]: Area| [x, y + height - 1.0, width, 1.0];
    let composing = composing.into_iter().flatten().map(line).collect();
    let [x, y, height] = control.caret(end);
    let caret = (start == end).then_some([x, y, 1.0, height]);
    Some(Editing { node, selection, caret, composing, shift: control.shift(end) })
}

/// The lines of a control, from the corner of its border box.
pub fn lines(document: &Document, fragment: &Fragment, fonts: &Fonts) -> Option<Vec<Shown>> {
    let node = fragment.node?;
    let (value, _, end) = selection(document, node)?;
    let control = Control::new(document, fonts, fragment, node)?;
    let is_focused = document.interaction().focused == Some(node);
    let shift = if is_focused { control.shift(shown_offset(document, node, &value, end)) } else { [0.0; 2] };
    let line = |run: &Run| {
        let text = control.text[run.start..run.end].to_owned();
        let ends = ends(fonts, run.style, None, &text, run.reversed.is_some());
        let width = ends.last().copied().unwrap_or(0.0);
        let area = [run.x - shift[0], run.y - shift[1], width, run.height];
        let way = if run.reversed.is_some() { Way::Left } else { Way::Right };
        Shown { text, area, way, ends }
    };
    Some(control.runs.iter().map(line).collect())
}

/// Where a caret at some place in a control's value would be, from the corner of
/// its border box.
pub fn caret_at(document: &Document, fragment: &Fragment, fonts: &Fonts, offset: u32) -> Option<Area> {
    let node = fragment.node?;
    let (value, _, end) = selection(document, node)?;
    let control = Control::new(document, fonts, fragment, node)?;
    let shown = |at: usize| shown_offset(document, node, &value, at).min(control.text.len());
    let is_focused = document.interaction().focused == Some(node);
    let shift = if is_focused { control.shift(shown(end)) } else { [0.0; 2] };
    let [x, y, height] = control.caret(shown(byte(&value, offset)));
    Some([x - shift[0], y - shift[1], 1.0, height])
}

/// The place in a control's value, in UTF-16 units, that is nearest to a point
/// given from the corner of its border box.
pub fn offset_at(document: &Document, fragment: &Fragment, fonts: &Fonts, [x, y]: [f32; 2]) -> Option<u32> {
    let node = fragment.node?;
    let (value, _, end) = selection(document, node)?;
    let control = Control::new(document, fonts, fragment, node)?;
    let is_focused = document.interaction().focused == Some(node);
    let shift = if is_focused { control.shift(shown_offset(document, node, &value, end)) } else { [0.0; 2] };
    let (x, y) = (x + shift[0], y + shift[1]);
    // The last line that starts above, and in it the last run that starts before.
    let first = control.runs.first()?;
    let line = control.runs.iter().map(|run| run.y).filter(|top| *top <= y).fold(first.y, f32::max);
    let on_line = || control.runs.iter().filter(|run| run.y == line);
    let run = on_line().rfind(|run| run.x <= x).or(on_line().next())?;
    // A password can show several bullets for one character. Only the
    // boundaries in the original value are possible insertion points.
    let masked = document.element(node)?.input_type() == "password";
    let original = |at| value_offset(document, node, &value, at);
    let (text, from) = if masked {
        let from = original(run.start);
        (&value[from..original(run.end)], from)
    } else {
        (&control.text[run.start..run.end], run.start)
    };
    // Measure the same prefixes as the painted caret. Shaping every prefix
    // on every mouse move makes dragging across a long field quadratic.
    let place = |at: usize| {
        let at = if masked { shown_offset(document, node, &value, from + at) } else { from + at };
        control.place(run, at)
    };
    let distance = |at| (place(at) - x).abs();
    let font = run.style.font();
    let boundaries = || text.grapheme_indices(true).map(|(at, _)| at).chain([text.len()]);
    let nearest = if font.letter_spacing < 0.0 || font.word_spacing < 0.0 {
        // Negative spacing can put a later caret before an earlier one.
        boundaries().min_by(|a, b| distance(*a).total_cmp(&distance(*b)))?
    } else {
        let earlier = |at| if run.reversed.is_some() { place(at) > x } else { place(at) < x };
        let places = (!text.is_ascii()).then(|| boundaries().collect::<Vec<_>>());
        let at = |index| places.as_ref().map_or(index, |v| v[index]);
        let (mut low, mut high) = (0usize, places.as_ref().map_or(text.len(), |v| v.len() - 1));
        while low < high {
            let mid = low.midpoint(high);
            if earlier(at(mid)) {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let before = at(low.saturating_sub(1));
        let after = at(low);
        if distance(after) < distance(before) { after } else { before }
    };
    let at = if masked { from + nearest } else { original(from + nearest) };
    Some(value.get(..at)?.encode_utf16().count() as u32)
}

const ACCENT: Color = Color::rgb(0, 117, 255);
const GRAY: Color = Color::rgb(118, 118, 118);

/// The thumb's path in the content box, relative to the border box. Both
/// painting and dragging use the distance between the two extreme centers.
pub struct Track {
    vertical: bool,
    reversed: bool,
    start: f32,
    middle: f32,
    length: f32,
    radius: f32,
    /// Half of what the thumb takes up across the track.
    reach: f32,
}

impl Track {
    pub fn new(fragment: &Fragment) -> Self {
        let style = &fragment.style;
        let [x, y, width, height] = fragment.content_area();
        let vertical = style.writing.is_vertical();
        let reversed = matches!(style.writing.side(if style.rtl { 1 } else { 3 }), 1 | 2);
        // Those of the page have boxes.
        if style.slider_parts() != [None; 2]
            && let Some(track) = fragment.children.first()
            && let [before, thumb, after] = &track.children[..]
        {
            let place = |rect: Rect| match vertical {
                true => [rect.y, rect.x, rect.height, rect.width],
                false => [rect.x, rect.y, rect.width, rect.height],
            };
            let [before, thumb, after] = [before, thumb, after].map(|part| place(part.rect));
            let track = place(track.rect);
            let lead = if before[0] <= after[0] { before[2] } else { after[2] };
            let radius = thumb[2] / 2.0;
            return Self {
                vertical,
                reversed,
                start: track[0] + thumb[0] - lead + radius,
                middle: track[1] + thumb[1] + thumb[3] / 2.0,
                length: before[2] + after[2],
                radius,
                reach: thumb[3] / 2.0,
            };
        }
        let (along, across, length, breadth) =
            if vertical { (y, x, height, width) } else { (x, y, width, height) };
        let diameter = (16.0 * style.scale).min(length).min(breadth);
        let radius = diameter / 2.0;
        let start = along + radius;
        let middle = across + breadth / 2.0;
        Self { vertical, reversed, start, middle, length: length - diameter, radius, reach: radius }
    }

    pub fn position(&self, [x, y]: [f32; 2]) -> Option<(f64, f64)> {
        if self.length <= 0.0 || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let (along, across) = if self.vertical { (y, x) } else { (x, y) };
        let length = f64::from(self.length);
        let at = f64::from(along - self.start) / length;
        let radius = if (across - self.middle).abs() <= self.reach { self.radius } else { 0.0 };
        Some((if self.reversed { 1.0 - at } else { at }, f64::from(radius) / length))
    }

    /// Without its usual look, just the thumb is left, unless that has a box.
    fn draw(&self, rect: Rect, style: &ComputedStyle, at: f64, disabled: bool, items: &mut Vec<DisplayItem>) {
        if self.radius <= 0.0 {
            return;
        }
        let [rail, ink] = style.slider_colors(disabled);
        let mut bar = |from: f32, length: f32, radius: f32, color| {
            let edge = self.middle - radius;
            let rect = if self.vertical {
                [rect.x + edge, rect.y + from, radius * 2.0, length]
            } else {
                [rect.x + from, rect.y + edge, length, radius * 2.0]
            };
            items.push(DisplayItem::Rect { rect, radii: Radii::round(radius), color });
        };
        let half = (3.0 * style.scale).min(self.radius / 2.0);
        let filled = self.length * at as f32;
        let end = self.start + self.length;
        let center = if self.reversed { end - filled } else { self.start + filled };
        if style.appearance {
            bar(self.start - half, self.length + 2.0 * half, half, rail);
            let from = if self.reversed { center } else { self.start };
            bar(from - half, filled + 2.0 * half, half, ink);
        }
        if style.slider_parts() == [None; 2] {
            bar(center - self.radius, 2.0 * self.radius, self.radius, ink);
        }
    }
}

/// Draws the bars of a `<progress>` or `<meter>`.
fn draw_gauge(
    gauge: &gauge::Gauge,
    is_progress: bool,
    rect: Rect,
    fragment: &Fragment,
    items: &mut Vec<DisplayItem>,
) {
    let style = &fragment.style;
    let is_native = style.gauge == Gauge::Native;
    let [x, y, width, height] = fragment.content_area();
    let vertical = style.writing.is_vertical();
    let (length, breadth) = if vertical { (height, width) } else { (width, height) };
    if length <= 0.0 || breadth <= 0.0 {
        return;
    }
    let ink = match gauge.level() {
        _ if is_progress && let Some(accent) = style.accent() => accent,
        _ if is_progress && style.dark => Color::rgb(100, 174, 255),
        _ if is_progress => ACCENT,
        Level::Best => Color::rgb(16, 124, 16),
        Level::Middling => Color::rgb(255, 185, 0),
        Level::Worst => Color::rgb(216, 59, 1),
    };
    let rail = if style.dark { Color::rgb(72, 76, 82) } else { Color::rgb(230, 230, 230) };
    let thickness = if is_native { breadth / 2.0 } else { breadth };
    let radii = if is_native {
        Radii::round(thickness / 2.0)
    } else {
        let Edges { top, right, bottom, left } = fragment.border;
        // Good enough with padding too, which hardly any have.
        fragment.corner_radii().inset([top, right, bottom, left])
    };
    let mut bar = |from: f32, length: f32, color, own: Option<&ComputedStyle>| {
        let edge = (breadth - thickness) / 2.0;
        let [x, y] = [rect.x + x, rect.y + y];
        let rect = if vertical {
            [x + edge, y + from, thickness, length]
        } else {
            [x + from, y + edge, length, thickness]
        };
        // What the page says about a part goes first.
        let (color, radii) = match own {
            Some(own) => (own.background_color, own.corner_radii(rect[2], rect[3])),
            None => (color, radii.fitted([rect[2], rect[3]])),
        };
        items.push(DisplayItem::Rect { rect, radii, color });
    };
    // A background of the page shows in place of the rail.
    let is_bare = style.background_color.a == 0
        && style.background.images.iter().all(|image| *image == image::Image::None);
    let look = style.gauge_look.as_deref();
    let own_rail = look.and_then(|look| look.rail.as_ref());
    if is_native || is_bare || own_rail.is_some() {
        bar(0.0, length, rail, own_rail);
    }
    let (from, filled) = match gauge.fraction() {
        Some(at) => (0.0, length * at as f32),
        // Known gap: this does not move.
        None => (length / 3.0, length / 3.0),
    };
    let place = match gauge.level() {
        _ if is_progress => 0,
        Level::Best => 0,
        Level::Middling => 1,
        Level::Worst => 2,
    };
    let value = look.and_then(|look| look.values[place].as_ref());
    if filled > 0.0 {
        let is_reversed = matches!(style.writing.side(if style.rtl { 1 } else { 3 }), 1 | 2);
        bar(if is_reversed { length - from - filled } else { from }, filled, ink, value);
    }
}

/// Draws the parts of a control that no style sheet describes.
pub fn draw(
    document: &Document,
    node: NodeId,
    rect: Rect,
    fragment: &Fragment,
    items: &mut Vec<DisplayItem>,
) {
    let Some(element) = document.element(node) else { return };
    let style = &fragment.style;
    let area = [rect.x, rect.y, rect.width, rect.height];
    let line = |points: [[f32; 2]; 3], color: Color, width: f32, transform: [f32; 6]| {
        let [first, rest @ ..] = points;
        let path = std::iter::once(OutlineCommand::Move(first)).chain(rest.map(OutlineCommand::Line));
        DisplayItem::Path {
            path: path.collect(),
            transform,
            fill: None,
            even_odd: false,
            stroke: Some(Stroke {
                brush: color.into(),
                shape: StrokeShape {
                    cap: LineCap::Round,
                    join: LineJoin::Round,
                    ..StrokeShape::plain(width)
                },
            }),
        }
    };
    let zoom = style.scale;
    let is_progress = element.is_html("progress");
    if is_progress || element.is_html("meter") {
        return draw_gauge(&gauge::Gauge::new(element), is_progress, rect, fragment, items);
    }
    if element.is_html("select") {
        if control_text(document, node).is_some() {
            // At the end of the line, and down the lines.
            let (middle, center) = (rect.width / 2.0, rect.height / 2.0);
            let (x, y) = match style.writing.side(if style.rtl { 3 } else { 1 }) {
                1 => (rect.width - 10.0 * zoom, center),
                3 => (10.0 * zoom, center),
                2 => (middle, rect.height - 10.0 * zoom),
                _ => (middle, 10.0 * zoom),
            };
            let arrow = match style.writing.side(2) {
                1 => [[-2.0, -4.0], [2.0, 0.0], [-2.0, 4.0]],
                3 => [[2.0, -4.0], [-2.0, 0.0], [2.0, 4.0]],
                _ => [[-4.0, -2.0], [0.0, 2.0], [4.0, -2.0]],
            };
            items.push(line(arrow, style.color, 1.5, [zoom, 0.0, 0.0, zoom, rect.x + x, rect.y + y]));
        }
        return;
    }
    let kind = if element.is_html("input") { element.input_type() } else { return };
    if kind == "number"
        && let Some(area) = stepper(fragment)
    {
        let x = rect.x + area.x + area.width / 2.0;
        let mut color = style.color;
        if document.is_disabled(node) || element.attr("readonly").is_some() {
            color.a /= 2;
        }
        for (fraction, sign) in [(0.25, 1.0), (0.75, -1.0)] {
            let y = rect.y + area.y + area.height * fraction;
            items.push(line(
                [[-3.0, 1.5], [0.0, -1.5], [3.0, 1.5]],
                color,
                1.4,
                [zoom, 0.0, 0.0, sign * zoom, x, y],
            ));
        }
        return;
    }
    if element.is_dated()
        && let Some(area) = sign(fragment)
    {
        let mut color = style.color;
        if document.is_disabled(node) || element.attr("readonly").is_some() {
            color.a /= 2;
        }
        let [x, y] = [rect.x + area.x + area.width / 2.0, rect.y + area.y + area.height / 2.0];
        let place = [zoom, 0.0, 0.0, zoom, x, y];
        items.push(DisplayItem::Border {
            rect: [x - 5.0 * zoom, y - 5.0 * zoom, 10.0 * zoom, 10.0 * zoom],
            radii: Radii::round(if kind == "time" { 5.0 } else { 2.0 } * zoom),
            widths: [1.2 * zoom; 4],
            colors: [color; 4],
            styles: [spook_css::BorderStyle::Solid; 4],
        });
        let hands = [[0.0, -2.5], [0.0, 0.0], [2.0, 1.0]];
        let head = [[-4.4, -2.0], [0.0, -2.0], [4.4, -2.0]];
        items.push(line(if kind == "time" { hands } else { head }, color, 1.2, place));
        return;
    }
    if kind == "range" {
        let slider = Slider::new(element);
        let value = slider.sanitize(&document.control_value(node));
        let at = slider.fraction(value);
        return Track::new(fragment).draw(rect, style, at, document.is_disabled(node), items);
    }
    if kind == "color" {
        let value = document.control_value(node);
        let digits = value.strip_prefix('#').filter(|digits| digits.len() == 6);
        let [_, r, g, b] = digits.and_then(|d| u32::from_str_radix(d, 16).ok()).unwrap_or(0).to_be_bytes();
        let [x, y, width, height] = fragment.content_area();
        if width > 0.0 && height > 0.0 {
            let area = [rect.x + x, rect.y + y, width, height];
            items.push(DisplayItem::Rect {
                rect: area,
                radii: Radii::round(0.0),
                color: Color::rgb(r, g, b),
            });
        }
        return;
    }
    if !matches!(kind, "checkbox" | "radio") {
        return;
    }
    let is_on = element.is_checked();
    let is_mixed = kind == "checkbox" && element.extra.as_ref().is_some_and(|extra| extra.indeterminate);
    let accent = style.accent();
    let mut color = if is_on || is_mixed { accent.unwrap_or(ACCENT) } else { GRAY };
    let mark = accent.map_or(Color::WHITE, |accent| AnyColor::from(accent).contrasting());
    if document.is_disabled(node) {
        color.a = 100;
    }
    let side = rect.width.min(rect.height);
    let radius = if kind == "radio" { side / 2.0 } else { side * 0.2 };
    let radii = Radii::round(radius);
    let field = if style.dark { Color::rgb(43, 43, 43) } else { Color::WHITE };
    let is_filled = kind == "checkbox" && (is_on || is_mixed);
    items.push(DisplayItem::Rect { rect: area, radii, color: if is_filled { color } else { field } });
    if !is_filled {
        items.push(DisplayItem::Border {
            rect: area,
            radii,
            widths: [zoom; 4],
            colors: [color; 4],
            styles: [spook_css::BorderStyle::Solid; 4],
        });
    }
    let place = [side / 13.0, 0.0, 0.0, side / 13.0, rect.x, rect.y];
    if is_mixed {
        items.push(line([[3.5, 6.5], [6.5, 6.5], [9.5, 6.5]], mark, 2.0, place));
    } else if is_filled {
        items.push(line([[3.0, 6.8], [5.5, 9.2], [10.0, 4.0]], mark, 2.0, place));
    } else if is_on {
        let inset = side * 0.23;
        let dot = [rect.x + inset, rect.y + inset, rect.width - 2.0 * inset, rect.height - 2.0 * inset];
        items.push(DisplayItem::Rect { rect: dot, radii: Radii::round(side / 2.0 - inset), color });
    }
}
