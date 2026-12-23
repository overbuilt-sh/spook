use crate::path::{ellipse, numbers, parse_path, rectangle};
use crate::transform::{self, Matrix, multiply};
use spook_css::Color;
use spook_dom::{Document, Element, NodeId};
use spook_graphics::{DisplayItem, LineCap, LineJoin, Stroke, StrokeShape};
use spook_text::OutlineCommand;
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Style {
    fill: Option<Color>,
    even_odd: bool,
    stroke: Option<Color>,
    stroke_width: f32,
    cap: LineCap,
    join: LineJoin,
    opacity: f32,
    fill_opacity: f32,
    stroke_opacity: f32,
}

/// Draws an `<svg>` element into `area`, an `[x, y, width, height]` in CSS
/// pixels. `color` is what `currentColor` means. A picture of its own, unlike
/// an element of a page, is drawn as large as the area.
pub fn render(
    document: &Document,
    svg: NodeId,
    area: [f32; 4],
    color: Color,
    is_picture: bool,
    out: &mut Vec<DisplayItem>,
) {
    let Some(element) = document.element(svg) else { return };
    let [x, y, width, height] = area;
    // An empty view box turns off drawing.
    let zero = |values: Vec<f32>| values.len() == 4 && (values[2] == 0.0 || values[3] == 0.0);
    if element.attr("viewBox").map(numbers).is_some_and(zero) {
        return;
    }
    let own_size = || {
        let side = |name: &str| element.attr(name).filter(|v| !v.contains('%')).and_then(|v| length(v, 0.0));
        let size = [0.0, 0.0, side("width")?, side("height")?];
        (is_picture && size[2] > 0.0 && size[3] > 0.0).then_some(size)
    };
    let (matrix, viewport) = match (view_box(element), own_size()) {
        (Some([left, top, w, h]), _) => {
            let ([across, down], stretch, cover) = fitting(element.attr("preserveAspectRatio").unwrap_or(""));
            let (sx, sy) = (width / w, height / h);
            let even = if cover { sx.max(sy) } else { sx.min(sy) };
            let (sx, sy) = if stretch { (sx, sy) } else { (even, even) };
            let (dx, dy) = ((width - w * sx) * across, (height - h * sy) * down);
            ([sx, 0.0, 0.0, sy, x + dx - left * sx, y + dy - top * sy], [w, h])
        }
        (None, Some([_, _, w, h])) => ([width / w, 0.0, 0.0, height / h, x, y], [w, h]),
        (None, None) => ([1.0, 0.0, 0.0, 1.0, x, y], [width, height]),
    };
    Renderer { document, color, viewport, is_clip: false, clips: HashMap::new(), out }
        .element(svg, element, INITIAL, matrix);
}

const INITIAL: Style = Style {
    fill: Some(Color::BLACK),
    even_odd: false,
    stroke: None,
    stroke_width: 1.0,
    cap: LineCap::Butt,
    join: LineJoin::Miter,
    opacity: 1.0,
    fill_opacity: 1.0,
    stroke_opacity: 1.0,
};

/// The outline of a `<clipPath>` element for a box in `area`, and whether it
/// goes by the even-odd rule: <https://drafts.fxtf.org/css-masking/#ClipPathElement>
pub fn clip_outline(document: &Document, id: &str, area: [f32; 4]) -> Option<(Vec<OutlineCommand>, bool)> {
    let clip = document.element_by_id(document.root(), id)?;
    let element = document.element(clip).filter(|element| element.name == "clipPath")?;
    let [x, y, width, height] = area;
    let matrix = match element.attr("clipPathUnits") {
        Some("objectBoundingBox") => [width, 0.0, 0.0, height, x, y],
        _ => [1.0, 0.0, 0.0, 1.0, x, y],
    };
    Some(outline(document, clip, element, [width, height], matrix))
}

fn outline(
    document: &Document,
    clip: NodeId,
    element: &Element,
    viewport: [f32; 2],
    matrix: Matrix,
) -> (Vec<OutlineCommand>, bool) {
    let mut out = Vec::new();
    let color = Color::BLACK;
    Renderer { document, color, viewport, is_clip: true, clips: HashMap::new(), out: &mut out }
        .element(clip, element, INITIAL, matrix);
    // Together they show what any of them does, which is only certain to work
    // out for a single one that uses the even-odd rule.
    let alone = out.len() == 1;
    let (mut path, mut rule) = (Vec::new(), false);
    for item in &out {
        let DisplayItem::Path { path: part, transform: [a, b, c, d, e, f], even_odd, .. } = item else {
            continue;
        };
        rule = alone && *even_odd;
        let place = |[x, y]: [f32; 2]| [a * x + c * y + e, b * x + d * y + f];
        path.extend(part.iter().map(|command| match *command {
            OutlineCommand::Move(to) => OutlineCommand::Move(place(to)),
            OutlineCommand::Line(to) => OutlineCommand::Line(place(to)),
            OutlineCommand::Quad(a, to) => OutlineCommand::Quad(place(a), place(to)),
            OutlineCommand::Cubic(a, b, to) => OutlineCommand::Cubic(place(a), place(b), place(to)),
            OutlineCommand::Close => OutlineCommand::Close,
        }));
    }
    (path, rule)
}

/// Draws a `<mask>` element for a box in `area`, and returns whether its
/// brightness counts: <https://drafts.fxtf.org/css-masking/#MaskElement>
pub fn mask(document: &Document, id: &str, area: [f32; 4], out: &mut Vec<DisplayItem>) -> bool {
    let Some((mask, element)) = document
        .element_by_id(document.root(), id)
        .and_then(|mask| Some((mask, document.element(mask).filter(|element| element.name == "mask")?)))
    else {
        // One that is missing has no effect.
        let whole = [-1e5, -1e5, 2e5, 2e5];
        out.push(DisplayItem::Rect { rect: whole, radii: Default::default(), color: Color::BLACK });
        return false;
    };
    let [x, y, width, height] = area;
    let in_box = |name: &str, default: bool| match element.attr(name) {
        Some("objectBoundingBox") => true,
        Some("userSpaceOnUse") => false,
        _ => default,
    };
    let by_box = in_box("maskUnits", true);
    let side = |name: &str, default: f32, size: f32| {
        let basis = if by_box { 1.0 } else { size };
        let value = element.attr(name).and_then(|value| length(value, basis)).unwrap_or(default * basis);
        if by_box { value * size } else { value }
    };
    let rect = [
        x + side("x", -0.1, width),
        y + side("y", -0.1, height),
        side("width", 1.2, width).max(0.0),
        side("height", 1.2, height).max(0.0),
    ];
    let matrix = match in_box("maskContentUnits", false) {
        true => [width, 0.0, 0.0, height, x, y],
        false => [1.0, 0.0, 0.0, 1.0, x, y],
    };
    out.push(DisplayItem::PushClip { rect, radii: Default::default() });
    let (color, viewport) = (Color::BLACK, [width, height]);
    let mut renderer = Renderer { document, color, viewport, is_clip: false, clips: HashMap::new(), out };
    let style = renderer.style(element, INITIAL);
    for child in document.children(mask) {
        if let Some(element) = document.element(child) {
            renderer.element(child, element, style, matrix);
        }
    }
    out.push(DisplayItem::Pop);
    let kind =
        element.attr("mask-type").or_else(|| element.attr("style")?.split_once("mask-type:").map(|s| s.1));
    !kind.is_some_and(|kind| kind.trim_start().starts_with("alpha"))
}

/// The id in a `url(#id)`.
fn reference(value: &str) -> Option<&str> {
    let inner = value.trim().strip_prefix("url(")?.strip_suffix(')')?;
    inner.trim_matches(|c: char| c == '"' || c == '\'' || c.is_ascii_whitespace()).strip_prefix('#')
}

/// How `preserveAspectRatio` places a view box: where it goes in the space left
/// over, whether it is stretched to fill it, and whether it covers it.
fn fitting(value: &str) -> ([f32; 2], bool, bool) {
    let mut words = value.split_ascii_whitespace();
    let align = words.next().unwrap_or("xMidYMid");
    let part = |name: &str| match align.split_once(name).map(|(_, rest)| rest.get(..3).unwrap_or("")) {
        Some("Min") => 0.0,
        Some("Max") => 1.0,
        _ => 0.5,
    };
    ([part("x"), part("Y")], align == "none", words.next() == Some("slice"))
}

/// A length in user units. Percentages are of `basis`.
fn length(value: &str, basis: f32) -> Option<f32> {
    let value = value.trim();
    let number = numbers(value).first().copied()?;
    let unit = value.trim_start_matches(|c: char| c.is_ascii_digit() || "+-.".contains(c));
    Some(match unit {
        "%" => number / 100.0 * basis,
        "in" => number * 96.0,
        "cm" => number * 96.0 / 2.54,
        "mm" => number * 96.0 / 25.4,
        "pt" => number * 96.0 / 72.0,
        "pc" => number * 16.0,
        "em" | "rem" => number * 16.0,
        "ex" => number * 8.0,
        _ => number,
    })
}

/// The HTML parser lowercases attribute names, `viewBox` included.
fn view_box(element: &Element) -> Option<[f32; 4]> {
    let values: [f32; 4] = numbers(element.attr("viewBox")?).try_into().ok()?;
    (values[2] > 0.0 && values[3] > 0.0).then_some(values)
}

struct Renderer<'a> {
    document: &'a Document,
    color: Color,
    /// What percentages refer to.
    viewport: [f32; 2],
    /// Whether only outlines matter.
    is_clip: bool,
    /// The `<clipPath>` elements used so far, by their id.
    clips: HashMap<String, Option<NodeId>>,
    out: &'a mut Vec<DisplayItem>,
}

impl Renderer<'_> {
    fn element(&mut self, id: NodeId, element: &Element, parent: Style, matrix: Matrix) {
        let style = self.style(element, parent);
        let matrix = match element.attr("transform").map(transform::parse) {
            Some(Some(own)) => multiply(matrix, own),
            _ => matrix,
        };
        let clipped = self.push_clip(element, matrix);
        self.shape(id, element, style, matrix);
        self.out.extend(clipped.then_some(DisplayItem::Pop));
    }

    /// Clips what follows if an element asks for it.
    fn push_clip(&mut self, element: &Element, matrix: Matrix) -> bool {
        let Some(id) = element.attr("clip-path").and_then(reference).filter(|_| !self.is_clip) else {
            return false;
        };
        let document = self.document;
        let find = || document.element_by_id(document.root(), id);
        let clip = *self.clips.entry(id.to_owned()).or_insert_with(find);
        let Some((clip, element)) = clip.and_then(|clip| Some((clip, document.element(clip)?))) else {
            return false;
        };
        if element.name != "clipPath" || element.attr("clipPathUnits") == Some("objectBoundingBox") {
            return false;
        }
        let (path, even_odd) = outline(document, clip, element, self.viewport, matrix);
        self.out.push(DisplayItem::PushClipPath { path: path.into(), even_odd });
        true
    }

    fn shape(&mut self, id: NodeId, element: &Element, style: Style, matrix: Matrix) {
        let [width, height] = self.viewport;
        let number = |name: &str| {
            let basis = match name {
                "x" | "width" | "cx" | "rx" | "x1" | "x2" => width,
                "y" | "height" | "cy" | "ry" | "y1" | "y2" => height,
                _ => width.hypot(height) / std::f32::consts::SQRT_2,
            };
            element.attr(name).and_then(|value| length(value, basis)).unwrap_or(0.0)
        };
        // Either radius stands in for the other.
        let radius = |name: &str, other: &str| match element.attr(name) {
            Some(value) if value.trim() != "auto" => number(name),
            _ => number(other),
        };
        let points = |close: bool| {
            let numbers = numbers(element.attr("points").unwrap_or(""));
            let mut path: Vec<_> =
                numbers.as_chunks::<2>().0.iter().map(|p| OutlineCommand::Line(*p)).collect();
            if let Some(OutlineCommand::Line(first)) = path.first().copied() {
                path[0] = OutlineCommand::Move(first);
                path.extend(close.then_some(OutlineCommand::Close));
            }
            path
        };
        let path = match element.name.as_str() {
            "clipPath" if !self.is_clip => return,
            "svg" | "g" | "a" | "clipPath" => {
                for child in self.document.children(id) {
                    if let Some(element) = self.document.element(child) {
                        self.element(child, element, style, matrix);
                    }
                }
                return;
            }
            "path" => parse_path(element.attr("d").unwrap_or("")),
            "rect" => {
                let area = [number("x"), number("y"), number("width"), number("height")];
                if area[2] <= 0.0 || area[3] <= 0.0 {
                    return;
                }
                rectangle(area, [radius("rx", "ry").max(0.0), radius("ry", "rx").max(0.0)])
            }
            "circle" => ellipse([number("cx"), number("cy")], [number("r"); 2]),
            "ellipse" => ellipse([number("cx"), number("cy")], [radius("rx", "ry"), radius("ry", "rx")]),
            "line" => vec![
                OutlineCommand::Move([number("x1"), number("y1")]),
                OutlineCommand::Line([number("x2"), number("y2")]),
            ],
            "polyline" => points(false),
            "polygon" => points(true),
            _ => return,
        };
        let fade = |color: Color, opacity: f32| Color {
            a: (f32::from(color.a) * (opacity * style.opacity).clamp(0.0, 1.0)).round() as u8,
            ..color
        };
        self.out.push(DisplayItem::Path {
            path: path.into(),
            transform: matrix,
            fill: style.fill.map(|c| fade(c, style.fill_opacity).into()),
            even_odd: style.even_odd,
            stroke: style.stroke.filter(|_| style.stroke_width > 0.0).map(|c| Stroke {
                brush: fade(c, style.stroke_opacity).into(),
                shape: StrokeShape {
                    cap: style.cap,
                    join: style.join,
                    ..StrokeShape::plain(style.stroke_width)
                },
            }),
        });
    }

    fn style(&self, element: &Element, mut style: Style) -> Style {
        // The style attribute overrides presentation attributes.
        let inline = element.attr("style").unwrap_or("").split(';').filter_map(|d| d.split_once(':'));
        let attributes = element.attributes.iter().map(|a| (a.name.as_str(), a.value.as_str()));
        for (name, value) in attributes.chain(inline) {
            let value = value.trim();
            let number = || numbers(value).first().copied();
            let paint = || match value {
                "none" => Some(None),
                _ if value.eq_ignore_ascii_case("currentcolor") => Some(Some(self.color)),
                // References to gradients and patterns are not supported.
                _ if value.starts_with("url(") => Some(None),
                _ => Color::from_css(value).map(Some),
            };
            match name.trim() {
                "fill" => style.fill = paint().unwrap_or(style.fill),
                "stroke" => style.stroke = paint().unwrap_or(style.stroke),
                "stroke-width" => style.stroke_width = number().unwrap_or(style.stroke_width),
                "fill-rule" if !self.is_clip => style.even_odd = value == "evenodd",
                "clip-rule" if self.is_clip => style.even_odd = value == "evenodd",
                "fill-opacity" => style.fill_opacity = number().unwrap_or(1.0),
                "stroke-opacity" => style.stroke_opacity = number().unwrap_or(1.0),
                "opacity" => style.opacity *= number().unwrap_or(1.0),
                "stroke-linecap" => {
                    style.cap = match value {
                        "round" => LineCap::Round,
                        "square" => LineCap::Square,
                        _ => LineCap::Butt,
                    };
                }
                "stroke-linejoin" => {
                    style.join = match value {
                        "round" => LineJoin::Round,
                        "bevel" => LineJoin::Bevel,
                        _ => LineJoin::Miter,
                    };
                }
                _ => {}
            }
        }
        style
    }
}
