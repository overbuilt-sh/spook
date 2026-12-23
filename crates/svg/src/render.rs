use crate::path::{ellipse, numbers, parse_path, rectangle};
use crate::transform::{self, Matrix, multiply};
use spook_css::Color;
use spook_dom::{Document, Element, NodeId};
use spook_graphics::{DisplayItem, LineCap, LineJoin, Stroke};
use spook_text::OutlineCommand;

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
/// pixels. `color` is what `currentColor` means.
pub fn render(document: &Document, svg: NodeId, area: [f32; 4], color: Color, out: &mut Vec<DisplayItem>) {
    let Some(element) = document.element(svg) else { return };
    let [x, y, width, height] = area;
    let matrix = match view_box(element) {
        // Fit the whole view box, centered: `preserveAspectRatio="xMidYMid"`.
        Some([left, top, w, h]) => {
            let scale = (width / w).min(height / h);
            let (dx, dy) = ((width - w * scale) / 2.0, (height - h * scale) / 2.0);
            [scale, 0.0, 0.0, scale, x + dx - left * scale, y + dy - top * scale]
        }
        None => [1.0, 0.0, 0.0, 1.0, x, y],
    };
    let style = Style {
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
    Renderer { document, color, out }.element(svg, element, style, matrix);
}

/// The HTML parser lowercases attribute names, `viewBox` included.
fn view_box(element: &Element) -> Option<[f32; 4]> {
    let values: [f32; 4] = numbers(element.attr("viewbox")?).try_into().ok()?;
    (values[2] > 0.0 && values[3] > 0.0).then_some(values)
}

struct Renderer<'a> {
    document: &'a Document,
    color: Color,
    out: &'a mut Vec<DisplayItem>,
}

impl Renderer<'_> {
    fn element(&mut self, id: NodeId, element: &Element, parent: Style, matrix: Matrix) {
        let style = self.style(element, parent);
        let matrix = match element.attr("transform").map(transform::parse) {
            Some(Some(own)) => multiply(matrix, own),
            _ => matrix,
        };
        let number = |name: &str| element.attr(name).and_then(|v| numbers(v).first().copied()).unwrap_or(0.0);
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
            "svg" | "g" | "a" => {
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
                // Either radius stands in for the other.
                let radius = |name: &str, other: &str| {
                    if element.attr(name).is_some() { number(name) } else { number(other) }
                };
                rectangle(area, [radius("rx", "ry").max(0.0), radius("ry", "rx").max(0.0)])
            }
            "circle" => ellipse([number("cx"), number("cy")], [number("r"); 2]),
            "ellipse" => ellipse([number("cx"), number("cy")], [number("rx"), number("ry")]),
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
            fill: style.fill.map(|c| fade(c, style.fill_opacity)),
            even_odd: style.even_odd,
            stroke: style.stroke.filter(|_| style.stroke_width > 0.0).map(|c| Stroke {
                color: fade(c, style.stroke_opacity),
                width: style.stroke_width,
                cap: style.cap,
                join: style.join,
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
                "fill-rule" => style.even_odd = value == "evenodd",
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
