//! Basic shapes as scripts see them:
//! <https://drafts.csswg.org/css-shapes/#basic-shape-serialization>

use super::gradients::degrees;
use super::layers::{pieces_of, position, positive};
use super::{four, number, quoted, two, write_tokens};
use crate::syntax::{Cursor, Token};
use crate::values::LengthPercentage;
use crate::values::path;
use crate::values::route::{Facing, RaySize, Route, RouteBox, Way};
use crate::values::shape::{Argument, BasicShape, ClipPath, Radius, ShapeBox};

type Shape = BasicShape<LengthPercentage>;

/// Without a length that is nothing.
pub fn length(value: &LengthPercentage) -> String {
    let fixed = value.resolve(0.0);
    match value {
        LengthPercentage::Calc(_) if fixed == 0.0 => format!("{}%", number(value.resolve(100.0))),
        value => super::length(value),
    }
}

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

/// `offset-path`.
pub fn route(route: &Route<LengthPercentage>) -> String {
    let area = route.area.unwrap_or(RouteBox::Border);
    let way = match &route.way {
        Way::Ray(ray) => {
            let mut parts = vec![degrees(ray.angle)];
            parts.extend((ray.size != RaySize::ClosestSide).then(|| ray.size.name().to_owned()));
            parts.extend(ray.contain.then(|| "contain".to_owned()));
            parts.extend(ray.at.as_ref().map(|[x, y]| format!("at {} {}", length(x), length(y))));
            format!("ray({})", parts.join(" "))
        }
        Way::Outline(ClipPath { shape: None, url: None, .. }) => return area.name().to_owned(),
        Way::Outline(shape) => text(shape, ShapeBox::Border),
    };
    if area == RouteBox::Border { way } else { format!("{way} {}", area.name()) }
}

/// `offset-rotate`.
pub fn facing(facing: Facing) -> String {
    match facing {
        Facing { follows: true, angle: 0.0 } => "auto".to_owned(),
        Facing { follows: true, angle } => format!("auto {}", degrees(angle)),
        Facing { follows: false, angle } => degrees(angle),
    }
}

/// The arguments of `ray()` in their usual order.
fn ray(words: &[&str]) -> String {
    let is_angle = |word: &str| {
        let word = word.trim_end_matches(')').to_ascii_lowercase();
        ["deg", "rad", "turn"].iter().any(|unit| word.ends_with(unit))
    };
    let (mut angle, mut size, mut contain, mut at) = (None, None, None, Vec::new());
    let mut is_place = false;
    for word in words {
        match *word {
            "contain" => (contain, is_place) = (Some("contain".to_owned()), false),
            "sides" | "closest-side" | "closest-corner" | "farthest-side" | "farthest-corner" => {
                size = Some(*word).filter(|size| *size != "closest-side").map(str::to_owned);
                is_place = false;
            }
            "at" => is_place = true,
            word if is_angle(word) => (angle, is_place) = (Some(word.to_owned()), false),
            word if is_place => at.push(word),
            _ => {}
        }
    }
    let at = position(&at).map(|at| format!("at {at}"));
    [angle, size, contain, at].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

fn basic(shape: &Shape) -> String {
    let rule = |even_odd: bool| if even_odd { "evenodd, " } else { "" };
    match shape {
        Shape::Inset { edges, radii } => {
            let mut out = format!("inset({}", four(edges.each_ref().map(length)));
            let [across, down] =
                [0, 1].map(|axis| four(radii.each_ref().map(|radius| positive(&radius[axis]))));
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
                    Radius::Length(radius) => positive(radius),
                }));
            }
            if let Some([x, y]) = at {
                parts.push(format!("at {} {}", length(x), length(y)));
            }
            format!("{}({})", if *circle { "circle" } else { "ellipse" }, parts.join(" "))
        }
        Shape::Polygon { even_odd, round, points } => {
            let round = Some(positive(round)).filter(|round| round != "0px");
            let first = [even_odd.then(|| "evenodd".to_owned()), round.map(|round| format!("round {round}"))];
            let first: Vec<_> = first.into_iter().flatten().collect();
            let points = points.iter().map(|[x, y]| format!("{} {}", length(x), length(y)));
            let parts: Vec<_> =
                Some(first.join(" ")).filter(|f| !f.is_empty()).into_iter().chain(points).collect();
            format!("polygon({})", parts.join(", "))
        }
        Shape::Path { even_odd, data } => format!("path({}{})", rule(*even_odd), quoted(&canonical(data))),
        Shape::Shape { even_odd, commands } => {
            let commands: Vec<_> = commands.iter().enumerate().map(|(i, c)| command(i == 0, c)).collect();
            format!("shape({}{})", if *even_odd { "evenodd " } else { "" }, commands.join(", "))
        }
    }
}

fn command(is_first: bool, (letter, arguments): &(char, Vec<Argument<LengthPercentage>>)) -> String {
    let mut all: Vec<String> = Vec::new();
    for argument in arguments {
        match argument {
            Argument::Across(l) | Argument::Down(l) => all.push(length(l)),
            Argument::Radius(l) => all.push(positive(l)),
            Argument::Number(n) => all.push(number(*n)),
            // Belongs to the point before.
            Argument::From(anchor) => {
                let last = all.last_mut();
                last.into_iter().for_each(|last| *last += &format!(" from {}", anchor.name()));
            }
        }
    }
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
fn canonical(data: &str) -> String {
    path::text(&path::segments(data).collect::<Vec<_>>())
}

/// `clip-path` or `shape-outside` as a script wrote it, after it was found to
/// be valid.
pub fn specified(tokens: &[Token], usual: &str) -> String {
    let mut cursor = Cursor::new(tokens);
    let (mut shape, mut area) = (None, None);
    while let Some(token) = cursor.next() {
        match token {
            Token::Function(name) => {
                let mut body = cursor.block(&Token::CloseParen);
                body.trim();
                let name = name.to_ascii_lowercase();
                shape = Some(format!("{name}({})", arguments(&name, body)));
            }
            Token::Whitespace => {}
            token => area = Some(write_tokens(std::slice::from_ref(token))),
        }
    }
    if shape.is_some() {
        area = area.filter(|area| area != usual);
    }
    shape.into_iter().chain(area).collect::<Vec<_>>().join(" ")
}

fn arguments(name: &str, body: Cursor) -> String {
    let items: Vec<Vec<String>> = body.split_commas().iter().map(|part| pieces_of(part.tokens())).collect();
    let items: Vec<Vec<&str>> =
        items.iter().map(|words| words.iter().map(String::as_str).collect()).collect();
    let Some(first) = items.first() else { return String::new() };
    match name {
        "inset" | "rect" | "xywh" => inset(first, name == "inset"),
        "ray" => ray(first),
        "circle" | "ellipse" => {
            let (radii, at) =
                first.split_at(first.iter().position(|word| *word == "at").unwrap_or(first.len()));
            let mut words: Vec<String> = Vec::new();
            if radii.iter().any(|radius| *radius != "closest-side") {
                words.extend(radii.iter().map(|radius| (*radius).to_owned()));
            }
            words.extend(at.get(1..).and_then(position).map(|at| format!("at {at}")));
            words.join(" ")
        }
        "polygon" => {
            let mut parts: Vec<String> = items.iter().map(|words| words.join(" ")).collect();
            let head = parts[0].trim_start_matches("nonzero").trim_start();
            parts[0] = head.trim_end_matches("round 0px").trim_end().to_owned();
            parts.retain(|part| !part.is_empty());
            parts.join(", ")
        }
        "path" => {
            let Some(Token::String(data)) = body.tokens().last() else { return String::new() };
            let rule = if first[0] == "evenodd" { "evenodd, " } else { "" };
            format!("{rule}{}", quoted(&canonical(data)))
        }
        "shape" => {
            let commands: Vec<String> = items.iter().map(|words| written(words)).collect();
            commands.join(", ").trim_start_matches("nonzero ").to_owned()
        }
        _ => write_tokens(body.tokens()),
    }
}

/// Distances and what comes after `round`. All four sides of other rectangles
/// are written out.
fn inset(words: &[&str], is_short: bool) -> String {
    let all = |words: &[&str]| -> String {
        let at = |index: usize| (*words.get(index).unwrap_or(&"")).to_owned();
        match words.len() {
            2 => two(at(0), at(1)),
            3 => four([at(0), at(1), at(2), at(1)]),
            4 => four([at(0), at(1), at(2), at(3)]),
            _ => at(0),
        }
    };
    let (edges, radii) =
        words.split_at(words.iter().position(|word| *word == "round").unwrap_or(words.len()));
    let edges = if is_short { all(edges) } else { edges.join(" ") };
    let mut radii = radii.get(1..).unwrap_or_default().split(|word| *word == "/").map(all);
    let across = radii.next().unwrap_or_default();
    let down = radii.next().unwrap_or_else(|| across.clone());
    match (across.as_str(), down.as_str()) {
        ("" | "0px", "" | "0px") => edges,
        _ if across == down => format!("{edges} round {across}"),
        _ => format!("{edges} round {across} / {down}"),
    }
}

/// A command of `shape()`, without what goes without saying.
fn written(words: &[&str]) -> String {
    let is_relative = words.contains(&"by");
    let mut out: Vec<String> = Vec::new();
    // Points are what is between other words.
    let mut point: Vec<&str> = Vec::new();
    let mut words = words.iter().copied().peekable();
    let is_line = matches!(words.peek(), Some(&"hline" | &"vline"));
    let flush = |point: &mut Vec<&str>, out: &mut Vec<String>| {
        if !point.is_empty() {
            let text = if is_line { None } else { position(point) };
            out.push(text.unwrap_or_else(|| point.join(" ")));
            point.clear();
        }
    };
    while let Some(word) = words.next() {
        match word {
            "nonzero" | "evenodd" | "move" | "line" | "hline" | "vline" | "curve" | "smooth" | "arc"
            | "close" | "to" | "by" | "with" | "cw" | "large" => {
                flush(&mut point, &mut out);
                out.push(word.to_owned());
            }
            "/" => {
                flush(&mut point, &mut out);
                out.push("/".to_owned());
            }
            "from" => {
                flush(&mut point, &mut out);
                let usual = if is_relative { "start" } else { "origin" };
                match words.next_if(|word| matches!(*word, "start" | "end" | "origin")) {
                    None => out.push("from".to_owned()),
                    Some(anchor) if anchor != usual => out.push(format!("from {anchor}")),
                    Some(_) => {}
                }
            }
            "ccw" | "small" => flush(&mut point, &mut out),
            "of" => {
                flush(&mut point, &mut out);
                out.push("of".to_owned());
                let is_radius = |word: &&str| !matches!(*word, "cw" | "ccw" | "large" | "small" | "rotate");
                out.extend(words.next().map(str::to_owned));
                out.extend(words.next_if(is_radius).map(str::to_owned));
            }
            "rotate" => {
                flush(&mut point, &mut out);
                let angle = words.next().filter(|angle| !matches!(*angle, "0" | "0deg" | "0px"));
                out.extend(angle.map(|angle| format!("rotate {angle}")));
            }
            word => point.push(word),
        }
    }
    flush(&mut point, &mut out);
    // What is said of an arc has an order.
    let order = |word: &String| match word.as_str() {
        "cw" => 1,
        "large" => 2,
        word if word.starts_with("rotate ") => 3,
        _ => 0,
    };
    out.sort_by_key(order);
    out.join(" ")
}

/// Turns zeros into lengths.
pub fn with_units(tokens: &mut [Token]) {
    for token in tokens.iter_mut().filter(|token| **token == Token::Number(0.0)) {
        *token = Token::Dimension(0.0, "px".to_owned());
    }
}

#[cfg(test)]
mod tests {
    use crate::value_text;

    #[test]
    fn shapes_are_short() {
        let is =
            |from: &str, to: &str| assert_eq!(value_text("clip-path", from).as_deref(), Some(to), "{from}");
        is("border-box circle(closest-side at top)", "circle(at center top)");
        is("ellipse(3% 4px) margin-box", "ellipse(3% 4px) margin-box");
        is("inset(0 1px 0 1px round 0 1px / 2px)", "inset(0px 1px round 0px 1px / 2px)");
        is("rect(0 100% auto 4em round 0)", "rect(0px 100% auto 4em)");
        is("polygon(nonzero round 0, 0 0, 1px 1px)", "polygon(0px 0px, 1px 1px)");
        is("path(nonzero, 'M20,20h60z')", "path(\"M 20 20 h 60 Z\")");
        is(
            "shape(nonzero from top left, arc to 1px 2px of 3px ccw small rotate 0deg, hline to left)",
            "shape(from left top, arc to 1px 2px of 3px, hline to left)",
        );
        is(
            "shape(from center, curve by 1px 2px with 3px 4px from start / 5px 6px from end, close)",
            "shape(from center center, curve by 1px 2px with 3px 4px / 5px 6px from end, close)",
        );
        for wrong in [
            "ellipse(3%)",
            "shape(from 0 0)",
            "path('')",
            "polygon(round 1%, 0 0)",
            "polygon(round 1px nonzero, 0 0)",
        ] {
            assert_eq!(value_text("clip-path", wrong), None, "{wrong}");
        }
    }
}
