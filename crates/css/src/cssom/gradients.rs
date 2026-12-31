//! Computed gradients as text:
//! <https://drafts.csswg.org/css-images-4/#serialization>

use super::layers::positive;
use super::{color_text, length, number};
use crate::values::LengthPercentage;
use crate::values::color_space::{HueMethod, Space};
use crate::values::image::{Extent, Gradient, Shape, Stop, StopColor};

type Length = LengthPercentage;

pub fn text(gradient: &Gradient<Length>) -> String {
    let color = |stop: &Stop<Length>| match stop.color {
        StopColor::Color(color) => Some(color_text(color.to_srgb())),
        StopColor::Current | StopColor::Derived(_) | StopColor::Hint => None,
    };
    if let ([only], Shape::Linear(0.0)) = (gradient.stops.as_slice(), &gradient.shape)
        && only.at.is_none()
    {
        return format!("image({})", color(only).unwrap_or_default());
    }
    if let Shape::Between(from, to) = &gradient.shape {
        return between(gradient, from, to, &color);
    }
    let (kind, mut first) = match &gradient.shape {
        Shape::Between(..) => return String::new(),
        Shape::Linear(angle) => ("linear", vec![degrees(*angle)]),
        // This is where they go anyway.
        Shape::Corner([0.0, 1.0]) => ("linear", Vec::new()),
        Shape::Corner([x, y]) => {
            let word = |along: f32, before, after| match along {
                0.0 => None,
                along => Some(if along < 0.0 { before } else { after }),
            };
            let words = [word(*x, "left", "right"), word(*y, "top", "bottom")];
            let words = words.into_iter().flatten().collect::<Vec<_>>().join(" ");
            ("linear", vec![format!("to {words}")])
        }
        Shape::Radial { circle, size, at } => {
            let mut words: Vec<String> = match size {
                Extent::Radii([x, _]) if *circle => vec![positive(x)],
                Extent::Radii(radii) => radii.iter().map(positive).collect(),
                _ if *circle => vec!["circle".to_owned()],
                _ => Vec::new(),
            };
            let extent = match size {
                Extent::ClosestSide => Some("closest-side"),
                Extent::FarthestSide => Some("farthest-side"),
                Extent::ClosestCorner => Some("closest-corner"),
                Extent::FarthestCorner | Extent::Radii(_) => None,
            };
            words.extend(extent.map(str::to_owned));
            words.extend(center(at));
            ("radial", words)
        }
        Shape::Conic { from, at } => {
            let from = (*from != 0.0).then(|| format!("from {}", degrees(*from)));
            ("conic", from.into_iter().chain(center(at)).collect())
        }
    };
    // Without a word, old kinds of colors mix in the space that they are from.
    let is_old = |stop: &Stop<Length>| !matches!(stop.color, StopColor::Color(color) if !color.legacy);
    let usual = if gradient.stops.iter().all(is_old) { Space::Srgb } else { Space::Oklab };
    if let Some((space, method)) = gradient.mixing.filter(|(space, _)| *space != usual) {
        first.push(format!("in {}{}", space.name(), way(method)));
    }
    let mut parts = Vec::new();
    if !first.is_empty() {
        parts.push(first.join(" "));
    }
    for stop in &gradient.stops {
        let at = stop.at.as_ref().map(|at| match at {
            Length::Percent(share) if stop.turned => format!("{}deg", number(rounded(share * 3.6))),
            at => length(at),
        });
        parts.push(color(stop).into_iter().chain(at).collect::<Vec<_>>().join(" "));
    }
    let repeating = if gradient.repeating { "repeating-" } else { "" };
    format!("{repeating}{kind}-gradient({})", parts.join(", "))
}

/// Only the old functions can say this.
fn between(
    gradient: &Gradient<Length>,
    from: &[Length; 2],
    to: &[Length; 2],
    color: &dyn Fn(&Stop<Length>) -> Option<String>,
) -> String {
    let edge = |at: &Length| match at {
        Length::Percent(0.0) => Some(0usize),
        Length::Percent(100.0) => Some(1),
        _ => None,
    };
    let corner = |at: &[Length; 2]| Some([edge(&at[0])?, edge(&at[1])?]);
    if let (Some([x, y]), Some(end)) = (corner(from), corner(to))
        && end == [1 - x, 1 - y]
    {
        let mut parts = vec![format!("{} {}", ["left", "right"][x], ["top", "bottom"][y])];
        parts.extend(gradient.stops.iter().map(|stop| {
            let at = stop.at.as_ref().map(length);
            color(stop).into_iter().chain(at).collect::<Vec<_>>().join(" ")
        }));
        let repeating = if gradient.repeating { "repeating-" } else { "" };
        return format!("-webkit-{repeating}linear-gradient({})", parts.join(", "));
    }
    let point = |[x, y]: &[Length; 2]| {
        let part = |at: &Length| match at {
            Length::Px(n) => number(*n),
            at => length(at),
        };
        format!("{} {}", part(x), part(y))
    };
    let mut parts = vec!["linear".to_owned(), point(from), point(to)];
    parts.extend(gradient.stops.iter().map(|stop| {
        let at = stop.at.as_ref().map(length).unwrap_or_default();
        format!("color-stop({at}, {})", color(stop).unwrap_or_default())
    }));
    format!("-webkit-gradient({})", parts.join(", "))
}

fn center(at: &[Length; 2]) -> Option<String> {
    let is_middle = at.iter().all(|at| *at == Length::Percent(50.0));
    (!is_middle).then(|| format!("at {} {}", length(&at[0]), length(&at[1])))
}

/// Angles are kept in other units, which costs some precision.
fn rounded(n: f32) -> f32 {
    (n * 1e4).round() / 1e4
}

pub(super) fn degrees(angle: f32) -> String {
    format!("{}deg", number(rounded(angle.to_degrees())))
}

fn way(method: HueMethod) -> &'static str {
    match method {
        HueMethod::Shorter => "",
        HueMethod::Longer => " longer hue",
        HueMethod::Increasing => " increasing hue",
        HueMethod::Decreasing => " decreasing hue",
    }
}
