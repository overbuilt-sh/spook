//! Draws the parts of form controls that no style sheet describes.

use spook_bindings::gauges::{self, HANDLE, Level, Meter};
use spook_css::svg::SvgProperty;
use spook_css::{BorderStyle, Color, ComputedStyle};
use spook_dom::forms::Sign;
use spook_dom::moments::ICON;
use spook_dom::{Document, NodeId};
use spook_graphics::{DisplayItem, LineCap, LineJoin, Stroke, StrokeShape};
use spook_layout::{Fragment, Rect, control_text, end_sign};
use spook_text::OutlineCommand;

const GRAY: Color = Color::rgb(142, 142, 147);
const GOOD: Color = Color::rgb(16, 124, 16);
const FAIR: Color = Color::rgb(255, 185, 0);
const BAD: Color = Color::rgb(216, 59, 1);

/// The color for what is chosen, and one that can be seen on it.
fn accent(style: &ComputedStyle) -> [Color; 2] {
    let color = style.svg.color(SvgProperty::AccentColor, style.color);
    // Others cannot be seen on something light.
    let light = [(color.r, 0.2126), (color.g, 0.7152), (color.b, 0.0722)]
        .map(|(part, share)| (f32::from(part) / 255.0).powf(2.2) * share);
    [color, if light.iter().sum::<f32>() > 0.4 { Color::BLACK } else { Color::WHITE }]
}

/// What a bar runs in, below the part that is full.
fn groove(style: &ComputedStyle) -> Color {
    if style.dark { Color::rgb(80, 80, 80) } else { Color::rgb(222, 222, 222) }
}

/// The part of a rectangle between two shares of its length, from where text
/// starts.
fn part(style: &ComputedStyle, rect: Rect, [from, to]: [f32; 2]) -> [f32; 4] {
    let [from, to] = if style.rtl { [1.0 - to, 1.0 - from] } else { [from, to] };
    if style.writing.is_vertical() {
        [rect.x, rect.y + rect.height * from, rect.width, rect.height * (to - from)]
    } else {
        [rect.x + rect.width * from, rect.y, rect.width * (to - from), rect.height]
    }
}

/// A bar that is full between two shares of its length.
fn bar(style: &ComputedStyle, rect: Rect, full: [f32; 2], color: Color, items: &mut Vec<DisplayItem>) {
    let is_plain = style.appearance.is_native() && !style.is_decorated;
    // It is as thin as others draw it, unless the page asks for its own look.
    let thick = if style.writing.is_vertical() { rect.width } else { rect.height };
    let inset = if is_plain { (thick - 8.0 * style.scale).max(0.0) / 2.0 } else { 0.0 };
    let rect = if style.writing.is_vertical() {
        Rect { x: rect.x + inset, width: rect.width - 2.0 * inset, ..rect }
    } else {
        Rect { y: rect.y + inset, height: rect.height - 2.0 * inset, ..rect }
    };
    let radius = if is_plain { rect.width.min(rect.height) / 2.0 } else { 0.0 };
    let radii = [[radius; 2]; 4];
    if is_plain {
        let rect = [rect.x, rect.y, rect.width, rect.height];
        items.push(DisplayItem::Rect { rect, radii, color: groove(style) });
    }
    if full[1] > full[0] {
        items.push(DisplayItem::Rect { rect: part(style, rect, full), radii, color });
    }
}

fn progress(
    (value, max): (Option<f64>, f64),
    style: &ComputedStyle,
    rect: Rect,
    items: &mut Vec<DisplayItem>,
) {
    // Something is going on, but nobody knows how far it is.
    let full = value.map_or([0.35, 0.65], |value| [0.0, (value / max) as f32]);
    bar(style, rect, full, accent(style)[0], items);
}

fn slider(
    document: &Document,
    node: NodeId,
    style: &ComputedStyle,
    rect: Rect,
    items: &mut Vec<DisplayItem>,
) {
    let Some(share) = gauges::slider(document, node) else { return };
    let is_vertical = style.writing.is_vertical();
    let handle = HANDLE as f32 * style.scale;
    let (length, thick) = if is_vertical { (rect.height, rect.width) } else { (rect.width, rect.height) };
    let share = if style.rtl { 1.0 - share as f32 } else { share as f32 };
    let middle = (length - handle).max(0.0) * share + handle / 2.0;
    // Along the slider, across it, and how large that is.
    let area = |along: f32, across: f32, long: f32, wide: f32| {
        if is_vertical {
            [rect.x + across, rect.y + along, wide, long]
        } else {
            [rect.x + along, rect.y + across, long, wide]
        }
    };
    let is_disabled = document.is_disabled(node);
    let color = if is_disabled { GRAY } else { accent(style)[0] };
    // Pages that draw their own bar still need something to take hold of.
    if style.appearance.is_native() {
        let wide = 4.0 * style.scale;
        let radii = [[wide / 2.0; 2]; 4];
        let across = (thick - wide) / 2.0;
        items.push(DisplayItem::Rect { rect: area(0.0, across, length, wide), radii, color: groove(style) });
        let full = if style.rtl {
            area(middle, across, length - middle, wide)
        } else {
            area(0.0, across, middle, wide)
        };
        items.push(DisplayItem::Rect { rect: full, radii, color });
    }
    let rect = area(middle - handle / 2.0, (thick - handle) / 2.0, handle, handle);
    items.push(DisplayItem::Rect { rect, radii: [[handle / 2.0; 2]; 4], color });
}

/// The color that was chosen, inside of the border and the padding.
fn swatch(document: &Document, node: NodeId, fragment: &Fragment, rect: Rect, items: &mut Vec<DisplayItem>) {
    let Fragment { border, style, .. } = fragment;
    let padding = |length: &spook_css::LengthPercentage| length.resolve(rect.width);
    let (left, top) = (border.left + padding(&style.padding.left), border.top + padding(&style.padding.top));
    let width = rect.width - left - border.right - padding(&style.padding.right);
    let height = rect.height - top - border.bottom - padding(&style.padding.bottom);
    let value = spook_bindings::control_value(document, node);
    let byte =
        |at: usize| value.get(at..at + 2).and_then(|text| u8::from_str_radix(text, 16).ok()).unwrap_or(0);
    let mut color = Color::rgb(byte(1), byte(3), byte(5));
    if document.is_disabled(node) {
        color.a = 100;
    }
    let radius = 2.0 * style.scale;
    if width > 0.0 && height > 0.0 {
        let rect = [rect.x + left, rect.y + top, width, height];
        items.push(DisplayItem::Rect { rect, radii: [[radius; 2]; 4], color });
    }
}

/// The sign that opens the picker of a date or time: a clock, or a calendar.
fn picker_icon(is_clock: bool, fragment: &Fragment, rect: Rect, items: &mut Vec<DisplayItem>) {
    use OutlineCommand::{Close, Cubic, Line, Move};
    let style = &*fragment.style;
    let [left, top, width, height] = fragment.content_area();
    let side = ICON * style.scale;
    let x = rect.x + if style.rtl { left } else { left + width - side };
    let y = rect.y + top + (height - side) / 2.0;
    let path = if is_clock {
        // How far the points between are, for something round.
        const BEND: f32 = 3.6;
        vec![
            Move([8.0, 1.5]),
            Cubic([8.0 + BEND, 1.5], [14.5, 8.0 - BEND], [14.5, 8.0]),
            Cubic([14.5, 8.0 + BEND], [8.0 + BEND, 14.5], [8.0, 14.5]),
            Cubic([8.0 - BEND, 14.5], [1.5, 8.0 + BEND], [1.5, 8.0]),
            Cubic([1.5, 8.0 - BEND], [8.0 - BEND, 1.5], [8.0, 1.5]),
            Close,
            Move([8.0, 4.5]),
            Line([8.0, 8.0]),
            Line([10.5, 9.5]),
        ]
    } else {
        vec![
            Move([2.0, 3.0]),
            Line([14.0, 3.0]),
            Line([14.0, 14.0]),
            Line([2.0, 14.0]),
            Close,
            Move([2.0, 6.5]),
            Line([14.0, 6.5]),
            Move([5.0, 1.5]),
            Line([5.0, 4.0]),
            Move([11.0, 1.5]),
            Line([11.0, 4.0]),
        ]
    };
    let shape = StrokeShape { cap: LineCap::Round, join: LineJoin::Round, ..StrokeShape::plain(1.3) };
    items.push(DisplayItem::Path {
        path: path.into(),
        transform: [style.scale, 0.0, 0.0, style.scale, x, y],
        fill: None,
        even_odd: false,
        stroke: Some(Stroke { brush: style.color.into(), shape }),
    });
}

/// What is at the end of a text control: arrows that count, or a cross that
/// empties it.
fn end(sign: Sign, fragment: &Fragment, rect: Rect, items: &mut Vec<DisplayItem>) {
    use OutlineCommand::{Line, Move};
    let style = &*fragment.style;
    let [left, top, width, height] = fragment.content_area();
    let scale = style.scale;
    // It is at the very end of its room.
    let side = 14.0 * scale;
    let x = rect.x + if style.rtl { left } else { left + width - side };
    let y = rect.y + top + (height - side) / 2.0;
    let mut color = style.color;
    let path = match sign {
        Sign::Arrows => {
            color.a = (f32::from(color.a) * 0.6) as u8;
            vec![
                Move([4.0, 5.0]),
                Line([7.0, 2.0]),
                Line([10.0, 5.0]),
                Move([4.0, 9.0]),
                Line([7.0, 12.0]),
                Line([10.0, 9.0]),
            ]
        }
        Sign::Clear => {
            items.push(DisplayItem::Rect {
                rect: [x, y, side, side],
                radii: [[side / 2.0; 2]; 4],
                color: GRAY,
            });
            color = Color::WHITE;
            vec![Move([4.6, 4.6]), Line([9.4, 9.4]), Move([9.4, 4.6]), Line([4.6, 9.4])]
        }
    };
    let shape = StrokeShape { cap: LineCap::Round, join: LineJoin::Round, ..StrokeShape::plain(1.4) };
    items.push(DisplayItem::Path {
        path: path.into(),
        transform: [scale, 0.0, 0.0, scale, x, y],
        fill: None,
        even_odd: false,
        stroke: Some(Stroke { brush: color.into(), shape }),
    });
}

/// Draws a control, whose border box is at `rect`.
pub fn draw(
    document: &Document,
    node: NodeId,
    fragment: &Fragment,
    rect: Rect,
    items: &mut Vec<DisplayItem>,
) {
    let Some(element) = document.element(node) else { return };
    let style = &*fragment.style;
    if !style.visible {
        return;
    }
    if element.is_html("progress") {
        return progress(gauges::progress(element), style, rect, items);
    }
    if element.is_html("meter") {
        let meter = Meter::of(element);
        let color = match meter.level() {
            Level::Good => GOOD,
            Level::Fair => FAIR,
            Level::Bad => BAD,
        };
        return bar(style, rect, [0.0, meter.share() as f32], color, items);
    }
    let kind = if element.is_html("input") { element.input_type() } else { "" };
    match kind {
        "range" => return slider(document, node, style, rect, items),
        "color" => return swatch(document, node, fragment, rect, items),
        _ => {}
    }
    if element.is_dated() {
        return picker_icon(kind == "time", fragment, rect, items);
    }
    if let Some(sign) = end_sign(document, node, style) {
        return end(sign, fragment, rect, items);
    }
    // The rest looks like the page wants it to.
    if !style.appearance.is_native() {
        return;
    }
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
    if element.is_html("select") {
        if control_text(document, node).is_some() {
            let (x, y) = (rect.x + rect.width - 14.0 * zoom, rect.y + rect.height / 2.0 - 2.0 * zoom);
            items.push(line(
                [[0.0, 0.0], [4.0, 4.0], [8.0, 0.0]],
                style.color,
                1.5,
                [zoom, 0.0, 0.0, zoom, x, y],
            ));
        }
        return;
    }
    if !matches!(kind, "checkbox" | "radio") {
        return;
    }
    let is_on = element.is_checked();
    let is_mixed = kind == "checkbox" && element.extra.as_ref().is_some_and(|extra| extra.indeterminate);
    let [accent, on_it] = accent(style);
    let mut color = if is_on || is_mixed { accent } else { GRAY };
    if document.is_disabled(node) {
        color.a = 100;
    }
    let side = rect.width.min(rect.height);
    let radius = if kind == "radio" { side / 2.0 } else { side * 0.2 };
    let radii = [[radius; 2]; 4];
    let field = if style.dark { Color::rgb(43, 43, 43) } else { Color::WHITE };
    let is_filled = kind == "checkbox" && (is_on || is_mixed);
    items.push(DisplayItem::Rect { rect: area, radii, color: if is_filled { color } else { field } });
    if !is_filled {
        items.push(DisplayItem::Border {
            rect: area,
            radii,
            widths: [zoom; 4],
            colors: [color; 4],
            styles: [BorderStyle::Solid; 4],
        });
    }
    let place = [side / 13.0, 0.0, 0.0, side / 13.0, rect.x, rect.y];
    if is_mixed {
        items.push(line([[3.5, 6.5], [6.5, 6.5], [9.5, 6.5]], on_it, 2.0, place));
    } else if is_filled {
        items.push(line([[3.0, 6.8], [5.5, 9.2], [10.0, 4.0]], on_it, 2.0, place));
    } else if is_on {
        let inset = side * 0.23;
        let dot = [rect.x + inset, rect.y + inset, rect.width - 2.0 * inset, rect.height - 2.0 * inset];
        items.push(DisplayItem::Rect { rect: dot, radii: [[side / 2.0 - inset; 2]; 4], color });
    }
}
