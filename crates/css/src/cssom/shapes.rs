//! Basic shapes as scripts see them:
//! <https://drafts.csswg.org/css-shapes/#basic-shape-serialization>

use super::{length, number, quoted, two};
use crate::values::LengthPercentage;
use crate::values::shape::{Argument, BasicShape, ClipPath, Radius, ShapeBox};

type Shape = BasicShape<LengthPercentage>;

/// Leaves out the box if it is the usual one.
pub fn text(clip: &ClipPath<LengthPercentage>, usual: ShapeBox) -> String {
    if let Some(address) = &clip.url {
        return format!("url({})", quoted(address));
    }
    let area = match clip.area {
        ShapeBox::Margin => "margin-box",
        ShapeBox::Border => "border-box",
        ShapeBox::HalfBorder => "half-border-box",
        ShapeBox::Padding => "padding-box",
        ShapeBox::Content => "content-box",
        ShapeBox::View => "view-box",
    };
    match &clip.shape {
        None => area.to_owned(),
        Some(shape) if clip.area == usual => basic(shape),
        Some(shape) => format!("{} {area}", basic(shape)),
    }
}

fn basic(shape: &Shape) -> String {
    let rule = |even_odd: bool| if even_odd { "evenodd, " } else { "" };
    match shape {
        Shape::Inset { edges, radii } => {
            let mut out = format!("inset({}", sides(edges.each_ref().map(length)));
            let [across, down] =
                [0, 1].map(|axis| sides(radii.each_ref().map(|radius| length(&radius[axis]))));
            if across != "0px" || down != "0px" {
                out += " round ";
                out += &across;
                if across != down {
                    out += " / ";
                    out += &down;
                }
            }
            out + ")"
        }
        Shape::Ellipse { circle, radii, at } => {
            let mut parts = Vec::new();
            let shown = if *circle { &radii[..1] } else { &radii[..] };
            if shown.iter().any(|radius| *radius != Radius::ClosestSide) {
                parts.extend(shown.iter().map(|radius| match radius {
                    Radius::ClosestSide => "closest-side".to_owned(),
                    Radius::FarthestSide => "farthest-side".to_owned(),
                    Radius::ClosestCorner => "closest-corner".to_owned(),
                    Radius::FarthestCorner => "farthest-corner".to_owned(),
                    Radius::Length(radius) => length(radius),
                }));
            }
            if let Some([x, y]) = at {
                parts.push(format!("at {} {}", length(x), length(y)));
            }
            format!("{}({})", if *circle { "circle" } else { "ellipse" }, parts.join(" "))
        }
        Shape::Polygon { even_odd, points } => {
            let points: Vec<_> = points.iter().map(|[x, y]| format!("{} {}", length(x), length(y))).collect();
            format!("polygon({}{})", rule(*even_odd), points.join(", "))
        }
        Shape::Path { even_odd, data } => format!("path({}{})", rule(*even_odd), quoted(&spaced(data))),
        Shape::Shape { even_odd, commands } => {
            let commands: Vec<_> = commands.iter().enumerate().map(|(i, c)| command(i == 0, c)).collect();
            format!("shape({}{})", if *even_odd { "evenodd " } else { "" }, commands.join(", "))
        }
    }
}

/// Up to four values, without those that repeat.
fn sides([top, right, bottom, left]: [String; 4]) -> String {
    if right != left {
        return [top, right, bottom, left].join(" ");
    }
    if top == bottom { two(top, right) } else { [top, right, bottom].join(" ") }
}

fn command(is_first: bool, (letter, arguments): &(char, Vec<Argument<LengthPercentage>>)) -> String {
    let all: Vec<String> = arguments
        .iter()
        .map(|argument| match argument {
            Argument::Across(l) | Argument::Down(l) | Argument::Radius(l) => length(l),
            Argument::Number(n) => number(*n),
        })
        .collect();
    let name = match letter.to_ascii_uppercase() {
        'M' if is_first => return format!("from {}", all.join(" ")),
        'M' => "move",
        'L' => "line",
        'H' => "hline",
        'V' => "vline",
        'Q' | 'C' => "curve",
        'T' | 'S' => "smooth",
        'A' => "arc",
        _ => return "close".to_owned(),
    };
    // The end comes last in SVG, and first here.
    let (rest, end) = all.split_at(all.len().saturating_sub(2));
    let mut out = format!("{name} {} ", if letter.is_ascii_lowercase() { "by" } else { "to" });
    if name.ends_with("line") {
        return out + &all.join(" ");
    }
    out += &end.join(" ");
    if name == "arc" {
        let [x, y, angle, large, clockwise] = rest else { return out };
        out += " of ";
        out += &two(x.clone(), y.clone());
        out += if clockwise == "1" { " cw" } else { "" };
        out += if large == "1" { " large" } else { "" };
        if angle != "0" {
            out += &format!(" rotate {angle}deg");
        }
    } else if !rest.is_empty() {
        let controls: Vec<_> = rest.chunks(2).map(|point| point.join(" ")).collect();
        out += " with ";
        out += &controls.join(" / ");
    }
    out
}

/// SVG path data with one space between everything.
fn spaced(data: &str) -> String {
    let mut out = String::new();
    let (mut has_point, mut last) = (false, ' ');
    for c in data.chars() {
        let is_exponent = matches!(c, 'e' | 'E');
        let is_command = c.is_ascii_alphabetic() && !is_exponent;
        let is_sign = matches!(c, '-' | '+') && !matches!(last, 'e' | 'E');
        let starts = is_command || last.is_ascii_alphabetic() && !matches!(last, 'e' | 'E') || is_sign;
        let is_space = c.is_ascii_whitespace() || c == ',';
        if (starts || is_space || c == '.' && has_point) && !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
            has_point = false;
        }
        if !is_space {
            has_point |= c == '.' || is_exponent;
            out.push(if c == 'z' { 'Z' } else { c });
        }
        last = c;
    }
    out.truncate(out.trim_end().len());
    out
}
