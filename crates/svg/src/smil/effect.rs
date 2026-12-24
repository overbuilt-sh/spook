//! What animations make of attributes and properties:
//! <https://www.w3.org/TR/SMIL3/smil-animation.html#animationNS-AnimationSandwichModel>

use super::timing::Progress;
use super::value::{Kind, Units, Value, color, kind, parse};
use crate::Track;
use crate::matrix::{IDENTITY, Matrix, multiply, rotation, translation};
use crate::path::parse_path;
use crate::scene::{Side, href};
use spook_css::path::{absolute, segments};
use spook_css::svg::{SvgProperty, is_attribute, numbers, transform_functions};
use spook_dom::{Document, Element, NodeId};
use spook_text::OutlineCommand;

/// What animations have to know about the page.
pub trait Around {
    /// How many pixels a unit is at an element.
    fn unit(&self, node: NodeId, unit: &str, side: Side) -> f32;
    /// What a property of an element is without what animates that, or what it
    /// would be with a value. `None` if there is no such value.
    fn computed(&self, node: NodeId, property: &str, value: Option<&str>) -> Option<String>;
    /// The outline of a shape.
    fn outline(&self, node: NodeId) -> Vec<OutlineCommand>;
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Discrete,
    Linear,
    Paced,
    Spline,
}

/// What the attributes of an animation say about its values.
pub struct Values<'a> {
    element: &'a Element,
    mode: Mode,
    /// Times, with splines for what is between them. `None` if they are wrong.
    keys: Option<Keys>,
    list: List<'a>,
}

#[derive(Default)]
struct Keys {
    times: Vec<f64>,
    points: Vec<f64>,
    splines: Vec<[f64; 4]>,
}

enum List<'a> {
    Values(Vec<&'a str>),
    FromTo(&'a str, &'a str),
    FromBy(&'a str, &'a str),
    To(&'a str),
    By(&'a str),
    Nothing,
}

/// The parts between semicolons, of which the last can be empty.
fn split(text: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = text.split(';').map(str::trim_ascii).collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    parts
}

impl Keys {
    fn new(element: &Element, mode: Mode) -> Option<Self> {
        let list = |name: &str| -> Option<Vec<f64>> {
            let Some(text) = element.attr(name) else { return Some(Vec::new()) };
            let read = |part: &str| part.parse().ok().filter(|n: &f64| (0.0..=1.0).contains(n));
            split(text).into_iter().map(read).collect::<Option<Vec<_>>>().filter(|list| !list.is_empty())
        };
        let points = list("keyPoints")?;
        // One speed needs no times.
        if mode == Mode::Paced && points.is_empty() {
            return Some(Self::default());
        }
        let times = list("keyTimes")?;
        let is_ordered = times.windows(2).all(|pair| pair[0] <= pair[1]);
        let is_whole = times.last().is_none_or(|last| *last == 1.0) || mode == Mode::Discrete;
        if times.first().is_some_and(|first| *first != 0.0) || !is_ordered || !is_whole {
            return None;
        }
        let mut splines = Vec::new();
        if mode == Mode::Spline {
            for part in split(element.attr("keySplines")?) {
                let four = <[f32; 4]>::try_from(numbers(part)?).ok()?;
                if four.iter().any(|n| !(0.0..=1.0).contains(n)) {
                    return None;
                }
                splines.push(four.map(f64::from));
            }
        }
        Some(Self { times, points, splines })
    }

    /// Where something is in a list of values: after which one, and how far on
    /// the way to the next.
    fn place(&self, part: f64, count: usize, mode: Mode, paced: Option<Vec<f64>>) -> Option<(usize, f64)> {
        if count == 0 || !self.times.is_empty() && mode != Mode::Paced && self.times.len() != count {
            return None;
        }
        let even = |n: usize| n as f64 / (count - 1).max(1) as f64;
        let times = match (paced, self.times.is_empty()) {
            (Some(paced), _) => paced,
            (None, false) => self.times.clone(),
            (None, true) if mode == Mode::Discrete => {
                return Some((((part * count as f64) as usize).min(count - 1), 0.0));
            }
            (None, true) => (0..count).map(even).collect(),
        };
        if mode == Mode::Spline && self.splines.len() + 1 != count {
            return None;
        }
        let after = times.partition_point(|time| *time <= part).saturating_sub(1);
        if mode == Mode::Discrete || count == 1 {
            return Some((after.min(count - 1), 0.0));
        }
        let index = after.min(count - 2);
        let (from, to) = (times[index], times[index + 1]);
        let mut share = if to > from { ((part - from) / (to - from)).clamp(0.0, 1.0) } else { 1.0 };
        if mode == Mode::Spline {
            share = ease(self.splines[index], share);
        }
        Some((index, share))
    }
}

/// How far a curve is along at a time.
fn ease([x1, y1, x2, y2]: [f64; 4], time: f64) -> f64 {
    let at = |a: f64, b: f64, t: f64| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..40 {
        let middle = f64::midpoint(low, high);
        if at(x1, x2, middle) < time { low = middle } else { high = middle }
    }
    at(y1, y2, f64::midpoint(low, high))
}

/// Times for one speed on a way with these parts.
fn paces(parts: impl Iterator<Item = Option<f32>>) -> Option<Vec<f64>> {
    let (mut sum, mut times) = (0.0, vec![0.0]);
    for part in parts {
        sum += f64::from(part?);
        times.push(sum);
    }
    (sum > 0.0).then(|| times.iter().map(|time| time / sum).collect())
}

impl<'a> Values<'a> {
    pub fn new(element: &'a Element) -> Self {
        let usual = if element.name == "animateMotion" { Mode::Paced } else { Mode::Linear };
        let mode = match element.attr("calcMode").map(str::trim_ascii) {
            _ if element.name == "set" => Mode::Discrete,
            Some("discrete") => Mode::Discrete,
            Some("linear") => Mode::Linear,
            Some("paced") => Mode::Paced,
            Some("spline") => Mode::Spline,
            _ => usual,
        };
        let attr = |name: &str| element.attr(name);
        let list = match (attr("values"), attr("from"), attr("to"), attr("by")) {
            _ if element.name == "set" => attr("to").map_or(List::Nothing, List::To),
            (Some(values), ..) => List::Values(split(values)),
            (_, Some(from), Some(to), _) => List::FromTo(from, to),
            (_, Some(from), _, Some(by)) => List::FromBy(from, by),
            (_, None, Some(to), _) => List::To(to),
            (_, None, _, Some(by)) => List::By(by),
            _ => List::Nothing,
        };
        let keys = if element.name == "set" { Some(Keys::default()) } else { Keys::new(element, mode) };
        Self { element, mode, keys, list }
    }

    fn accumulates(&self) -> bool {
        self.element.attr("accumulate") == Some("sum") && !matches!(self.list, List::To(_))
    }

    fn is_sum(&self) -> bool {
        self.element.attr("additive") == Some("sum") && !matches!(self.list, List::To(_))
            || matches!(self.list, List::By(_))
    }

    /// The value for now, given the one `under` it. `None` if this has no
    /// effect.
    fn apply(
        &self,
        progress: Progress,
        under: impl FnOnce() -> Option<Value>,
        read: impl Fn(&str) -> Option<Value>,
        units: Units,
    ) -> Option<Value> {
        let keys = self.keys.as_ref()?;
        if self.element.name == "set" {
            return if let List::To(to) = self.list { read(to) } else { None };
        }
        let mut under = Some(under);
        let mut below = || under.take().and_then(|under| under());
        let mut base = None;
        let list: Vec<Value> = match &self.list {
            List::Values(list) => list.iter().map(|text| read(text)).collect::<Option<_>>()?,
            List::FromTo(from, to) => vec![read(from)?, read(to)?],
            List::FromBy(from, by) => {
                let from = read(from)?;
                let to = from.add(&read(by)?, 1.0, units)?;
                vec![from, to]
            }
            List::To(to) => {
                let to = read(to)?;
                vec![below().unwrap_or_else(|| to.zero()), to]
            }
            List::By(by) => {
                let by = read(by)?;
                vec![by.zero(), by]
            }
            List::Nothing => return None,
        };
        let is_word = |value: &Value| value.is_word();
        if matches!(self.list, List::By(_) | List::FromBy(..)) && list.iter().any(is_word) {
            return None;
        }
        // What cannot be mixed jumps.
        let mode = if list.iter().all(is_word) { Mode::Discrete } else { self.mode };
        let paced = (mode == Mode::Paced)
            .then(|| paces(list.windows(2).map(|pair| pair[0].distance(&pair[1], units))))
            .flatten();
        let mode = if mode == Mode::Paced && paced.is_none() { Mode::Linear } else { mode };
        let (mut index, share) = keys.place(progress.part, list.len(), mode, paced)?;
        // Others stay with the first one of two a moment longer.
        if self.mode != Mode::Discrete
            && progress.part == 0.5
            && keys.times.is_empty()
            && matches!(self.list, List::FromTo(..))
        {
            index = 0;
        }
        let mut value = match (mode, list.get(index + 1)) {
            (Mode::Discrete, _) | (_, None) => list[index].clone(),
            (_, Some(next)) => match list[index].mix(next, share, units) {
                Some(value) => value,
                None => {
                    if share < 0.5 {
                        list[index].clone()
                    } else {
                        next.clone()
                    }
                }
            },
        };
        if self.accumulates()
            && progress.repetition > 0
            && let Some(last) = list.last()
            && !last.is_word()
        {
            value = value.add(last, progress.repetition as f32, units)?;
        }
        if self.is_sum() && !value.is_word() {
            base = below().or(base);
            match base {
                Some(Value::Word(_)) | None => {}
                Some(base) => value = base.add(&value, 1.0, units)?,
            }
        }
        Some(value)
    }

    /// The same for `<animateTransform>`, whose values are parts of lists.
    pub fn transform(&self, progress: Progress, under: &str) -> Option<String> {
        let kind = self.element.attr("type").unwrap_or("translate");
        let read = |text: &str| {
            let list = numbers(text)?;
            Some(Value::Numbers(match (kind, &list[..]) {
                ("translate", [x]) => vec![*x, 0.0],
                ("scale", [x]) => vec![*x, *x],
                ("rotate", [angle]) => vec![*angle, 0.0, 0.0],
                ("translate" | "scale", [_, _]) | ("rotate", [_, _, _]) | ("skewX" | "skewY", [_]) => list,
                _ => return None,
            }))
        };
        // There is no value below this one that it could start from.
        let value = self.apply(progress, || None, read, &|_| 1.0)?;
        let own = format!("{kind}({})", value.text());
        Some(if self.is_sum() && !under.trim_ascii().is_empty() { format!("{under} {own}") } else { own })
    }

    /// The same for `<animateMotion>`.
    pub fn motion(
        &self,
        document: &Document,
        node: NodeId,
        progress: Progress,
        under: Matrix,
        around: &dyn Around,
    ) -> Option<Matrix> {
        let keys = self.keys.as_ref()?;
        let point = |text: &str| <[f32; 2]>::try_from(numbers(text)?).ok();
        let line = |points: &[[f32; 2]]| -> Vec<OutlineCommand> {
            let first = points.first().map(|first| OutlineCommand::Move(*first));
            first.into_iter().chain(points.iter().skip(1).map(|to| OutlineCommand::Line(*to))).collect()
        };
        let mpath =
            document.children(node).filter_map(|child| document.element(child)).find(|e| e.name == "mpath");
        let mut is_path = true;
        let path = if let Some(mpath) = mpath {
            let shape = target_of(document, node, href(mpath)?)?;
            around.outline(shape)
        } else if let Some(path) = self.element.attr("path") {
            parse_path(path)
        } else {
            is_path = false;
            match &self.list {
                List::Values(list) => line(&list.iter().map(|text| point(text)).collect::<Option<Vec<_>>>()?),
                List::FromTo(from, to) => line(&[point(from)?, point(to)?]),
                List::FromBy(from, by) => {
                    let (from, by) = (point(from)?, point(by)?);
                    line(&[from, [from[0] + by[0], from[1] + by[1]]])
                }
                List::To(to) | List::By(to) => line(&[[0.0; 2], point(to)?]),
                List::Nothing => return None,
            }
        };
        if path.is_empty() {
            return None;
        }
        let track = Track::new(&path);
        // How far along each of the points is.
        let stops =
            || -> Vec<f32> { (1..=path.len()).map(|end| Track::new(&path[..end]).length()).collect() };
        let corners = || corners(&path);
        let (mut at, angle) = if keys.points.is_empty() {
            let is_even = is_path && keys.times.is_empty() && self.mode != Mode::Discrete;
            if self.mode == Mode::Paced || is_even {
                let share = match self.mode {
                    Mode::Spline => keys.place(progress.part, 2, Mode::Spline, None)?.1 as f32,
                    _ => progress.part as f32,
                };
                track.at(track.length() * share)?
            } else {
                let (index, share) = keys.place(progress.part, path.len(), self.mode, None)?;
                let stops = stops();
                let next = stops.get(index + 1).copied().unwrap_or(stops[index]);
                let (at, angle) = track.at(stops[index] + (next - stops[index]) * share as f32)?;
                // A jump has two places at the same distance.
                (if share == 0.0 { corners()[index] } else { at }, angle)
            }
        } else {
            let mode = if self.mode == Mode::Paced { Mode::Linear } else { self.mode };
            let (index, share) = keys.place(progress.part, keys.points.len(), mode, None)?;
            let next = keys.points.get(index + 1).copied().unwrap_or(keys.points[index]);
            let place = keys.points[index] + (next - keys.points[index]) * share;
            track.at(track.length() * place as f32)?
        };
        if self.accumulates() && progress.repetition > 0 {
            let end = corners().last().copied().unwrap_or_default();
            at = [0, 1].map(|n| at[n] + end[n] * progress.repetition as f32);
        }
        let turn = match self.element.attr("rotate").map(str::trim_ascii) {
            Some("auto") => angle,
            Some("auto-reverse") => angle + std::f32::consts::PI,
            Some(angle) => angle.parse().map_or(0.0, f32::to_radians),
            None => 0.0,
        };
        let mut own = translation(at[0], at[1]);
        if turn != 0.0 {
            own = multiply(own, rotation(turn));
        }
        Some(if self.is_sum() { multiply(under, own) } else { own })
    }

    /// The same for an attribute or a property.
    pub fn value(
        &self,
        (node, target): (NodeId, &Element),
        name: &str,
        progress: Progress,
        under: Option<Value>,
        around: &dyn Around,
    ) -> Option<Value> {
        let kind = kind(&target.name, name);
        let is_property = is_property(&target.name, name);
        let is_shape = kind == Kind::Path && matches!(self.list, List::FromTo(..));
        let read = |text: &str| {
            if let Some(value) = parse(kind, text) {
                return Some(value);
            }
            if is_shape && !is_word(text) {
                // Paths count up to where they are wrong.
                return Some(Value::Path(absolute(segments(text))));
            }
            if !is_property {
                return None;
            }
            let computed = around.computed(node, name, Some(text))?;
            Some(parse(kind, &computed).unwrap_or_else(|| Value::Word(text.to_owned())))
        };
        let side = if let Kind::Length(side) | Kind::Lengths(side) = kind { side } else { Side::Both };
        let units = |unit: &str| match unit {
            "" | "px" | "deg" => 1.0,
            "in" => 96.0,
            "cm" => 96.0 / 2.54,
            "mm" => 96.0 / 25.4,
            "q" => 96.0 / 101.6,
            "pt" => 96.0 / 72.0,
            "pc" => 16.0,
            "rad" => 180.0 / std::f32::consts::PI,
            "grad" => 0.9,
            "turn" => 360.0,
            unit => around.unit(node, unit, side),
        };
        let under = || under.or_else(|| base(node, target, name, kind, around));
        self.apply(progress, under, read, &units)
    }
}

/// Whether every property has a value like this.
fn is_word(text: &str) -> bool {
    matches!(text.trim_ascii(), "inherit" | "initial" | "unset" | "revert" | "revert-layer")
}

/// The points between the commands of a path.
fn corners(path: &[OutlineCommand]) -> Vec<[f32; 2]> {
    let mut start = [0.0; 2];
    let one = |command: &OutlineCommand| match *command {
        OutlineCommand::Move(to) => {
            start = to;
            to
        }
        OutlineCommand::Line(to) | OutlineCommand::Quad(_, to) | OutlineCommand::Cubic(_, _, to) => to,
        OutlineCommand::Close => start,
    };
    path.iter().map(one).collect()
}

/// Whether an attribute only sets a property.
pub fn is_property(tag: &str, name: &str) -> bool {
    is_attribute(tag, name)
}

/// Whether an attribute sets a property and has a value in the DOM too.
pub fn is_both(tag: &str, name: &str) -> bool {
    use SvgProperty as P;
    let known = SvgProperty::from_name(name);
    let is_place = matches!(known, Some(P::X | P::Y | P::Cx | P::Cy | P::R | P::Rx | P::Ry));
    is_property(tag, name) && (is_place || matches!(name, "width" | "height"))
}

/// What there is without any animation.
fn base(node: NodeId, target: &Element, name: &str, kind: Kind, around: &dyn Around) -> Option<Value> {
    let is_property = is_property(&target.name, name);
    if (!is_property || is_both(&target.name, name) || kind == Kind::Path)
        && let Some(value) = target.attr(name).and_then(|text| parse(kind, text))
    {
        return Some(value);
    }
    if is_property {
        let computed = around.computed(node, name, None)?;
        let value = if kind == Kind::Color { color(&computed) } else { parse(kind, &computed) };
        return value.or(Some(Value::Word(computed)));
    }
    let usual = match (target.name.as_str(), name) {
        ("linearGradient", "x2") | ("svg", "width" | "height") => "100%",
        ("radialGradient", "cx" | "cy" | "r") => "50%",
        ("filter" | "mask", "x" | "y") => "-10%",
        ("filter" | "mask", "width" | "height") => "120%",
        (_, "markerWidth" | "markerHeight") => "3",
        _ => return None,
    };
    parse(kind, usual)
}

/// The element that an address refers to, which is used by `from`.
pub fn target_of(document: &Document, from: NodeId, address: &str) -> Option<NodeId> {
    by_id(document, from, address.trim_ascii().strip_prefix('#')?)
}

/// The element with an ID in the tree that `from` is in.
pub fn by_id(document: &Document, from: NodeId, id: &str) -> Option<NodeId> {
    let is_it = |node: &NodeId| document.element(*node).is_some_and(|element| element.attr("id") == Some(id));
    document.descendants(document.root_of(from)).find(is_it)
}

/// The attribute that `<animateTransform>` can change.
pub fn takes_transform(tag: &str, name: &str) -> bool {
    match name {
        "gradientTransform" => matches!(tag, "linearGradient" | "radialGradient"),
        "patternTransform" => tag == "pattern",
        _ => name == "transform",
    }
}

/// What a `transform` attribute says, if that is right.
pub fn list_of(text: Option<&str>) -> &str {
    text.filter(|text| transform_functions(text).is_some()).unwrap_or("")
}

pub const NO_MOTION: Matrix = IDENTITY;
