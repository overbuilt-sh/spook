//! Animations and transitions as text.

use super::{declarations_for, length as length_percentage, list, number, quoted, write_ident};
use crate::values::calc::{Calc, Rounding};
use crate::values::easing::{Easing, Jump};
use crate::values::motion::{
    BEHAVIORS, COMPOSITES, DIRECTIONS, FILLS, MotionPart, MotionStyle, MotionValues, STATES, Target, cycled,
    values as property_values,
};
use crate::values::timeline::{
    Axis, Inset, RangeBound, RangeName, Scroller, Timeline, TimelineScope, ViewFunction,
};
use crate::values::{Declaration, Length, LengthPercentage, Longhand, Value};

pub fn easing(easing: &Easing) -> String {
    if let Some(word) = easing.word() {
        return word.to_owned();
    }
    let decimal = |n: f64| number(n as f32);
    match easing {
        Easing::Linear => "linear".to_owned(),
        Easing::Points(points) => {
            let point = |[at, value]: &[f64; 2]| format!("{} {}%", decimal(*value), decimal(at * 100.0));
            format!("linear({})", list(points.iter(), point))
        }
        Easing::Cubic(curve) => format!("cubic-bezier({})", list(curve, |n| decimal(*n))),
        Easing::Steps(count, jump) => match jump {
            Jump::Start => format!("steps({count}, start)"),
            Jump::End => format!("steps({count})"),
            Jump::None => format!("steps({count}, jump-none)"),
            Jump::Both => format!("steps({count}, jump-both)"),
        },
    }
}

fn word<T: PartialEq>(words: &[(&'static str, T)], value: &T) -> String {
    words.iter().find(|(_, known)| known == value).map_or("", |(name, _)| name).to_owned()
}

fn ident(name: &str) -> String {
    let mut out = String::new();
    write_ident(name, &mut out);
    out
}

fn name(name: &Option<std::rc::Rc<str>>) -> String {
    match name {
        None => "none".to_owned(),
        Some(name)
            if matches!(&**name, "none" | "initial" | "inherit" | "unset" | "revert" | "default" | "") =>
        {
            quoted(name)
        }
        Some(name) => ident(name),
    }
}

fn seconds(time: &Option<f64>) -> String {
    time.map_or_else(|| "auto".to_owned(), |time| format!("{}s", number((time / 1000.0) as f32)))
}

fn axis_text(axis: Axis) -> &'static str {
    match axis {
        Axis::Block => "block",
        Axis::Inline => "inline",
        Axis::X => "x",
        Axis::Y => "y",
    }
}

fn scroller_text(scroller: Scroller) -> &'static str {
    match scroller {
        Scroller::Nearest => "nearest",
        Scroller::Root => "root",
        Scroller::SelfBox => "self",
    }
}

fn range_name_text(name: RangeName) -> &'static str {
    match name {
        RangeName::Cover => "cover",
        RangeName::Contain => "contain",
        RangeName::Entry => "entry",
        RangeName::Exit => "exit",
        RangeName::EntryCrossing => "entry-crossing",
        RangeName::ExitCrossing => "exit-crossing",
        RangeName::Scroll => "scroll",
    }
}

/// A length as it was written.
fn specified_length(length: &Length) -> String {
    let with = |n: f32, unit: &str| format!("{}{unit}", number(n));
    match length {
        Length::Px(n) => with(*n, "px"),
        Length::Em(n) => with(*n, "em"),
        Length::Rem(n) => with(*n, "rem"),
        Length::Percent(n) => with(*n, "%"),
        Length::Vw(n) => with(*n, "vw"),
        Length::Vh(n) => with(*n, "vh"),
        Length::Vi(n) => with(*n, "vi"),
        Length::Vb(n) => with(*n, "vb"),
        Length::Vmin(n) => with(*n, "vmin"),
        Length::Vmax(n) => with(*n, "vmax"),
        Length::Font(n, unit) => match unit {
            crate::values::FontUnit::X => with(*n, "ex"),
            crate::values::FontUnit::Zero => with(*n, "ch"),
            crate::values::FontUnit::Capital => with(*n, "cap"),
            crate::values::FontUnit::Ideograph => with(*n, "ic"),
            crate::values::FontUnit::Line => with(*n, "lh"),
            _ => with(*n, "em"),
        },
        Length::RootFont(n, unit) => match unit {
            crate::values::FontUnit::X => with(*n, "rex"),
            crate::values::FontUnit::Zero => with(*n, "rch"),
            crate::values::FontUnit::Capital => with(*n, "rcap"),
            crate::values::FontUnit::Ideograph => with(*n, "ric"),
            crate::values::FontUnit::Line => with(*n, "rlh"),
            _ => with(*n, "rem"),
        },
        Length::Calc(calc) => format!("calc({})", calc_text(calc)),
    }
}

fn calc_text(calc: &Calc) -> String {
    match calc {
        Calc::Length(length) => specified_length(length),
        Calc::Sum(parts) => parts.iter().map(calc_text).collect::<Vec<_>>().join(" + "),
        Calc::Scale(factor, inner) => format!("{} * {}", number(*factor), calc_text(inner)),
        Calc::Min(parts) => format!("min({})", parts.iter().map(calc_text).collect::<Vec<_>>().join(", ")),
        Calc::Max(parts) => format!("max({})", parts.iter().map(calc_text).collect::<Vec<_>>().join(", ")),
        Calc::Abs(inner) => format!("abs({})", calc_text(inner)),
        Calc::Round(rounding, pair) => {
            let name = match rounding {
                Rounding::Nearest => "round",
                Rounding::Up => "round-up",
                Rounding::Down => "round-down",
                Rounding::ToZero => "round-to-zero",
                Rounding::Mod => "mod",
                Rounding::Rem => "rem",
            };
            format!("{name}({}, {})", calc_text(&pair[0]), calc_text(&pair[1]))
        }
    }
}

fn inset_text<L>(inset: &Inset<L>, length: &dyn Fn(&L) -> String) -> String {
    match inset {
        Inset::Auto => "auto".to_owned(),
        Inset::Offset(value) => length(value),
    }
}

fn inset_parts_text<L>(pair: &[Inset<L>; 2], length: &dyn Fn(&L) -> String) -> String {
    let [start, end] = pair;
    let (start, end) = (inset_text(start, length), inset_text(end, length));
    if start == end { start } else { format!("{start} {end}") }
}

fn view_text<L>(view: &ViewFunction<L>, length: &dyn Fn(&L) -> String) -> String {
    let mut parts = Vec::new();
    if view.axis != Axis::Block {
        parts.push(axis_text(view.axis).to_owned());
    }
    let start = inset_text(&view.start, length);
    let end = inset_text(&view.end, length);
    let insets = if start == end { start } else { format!("{start} {end}") };
    if insets != "auto" {
        parts.push(insets);
    }
    format!("view({})", parts.join(" "))
}

fn timeline_text<L>(timeline: &Timeline<L>, length: &dyn Fn(&L) -> String) -> String {
    match timeline {
        Timeline::Auto => "auto".to_owned(),
        Timeline::None => "none".to_owned(),
        Timeline::Named(name) => ident(name),
        Timeline::Scroll { scroller, axis } => {
            let mut parts = Vec::new();
            if *scroller != Scroller::Nearest {
                parts.push(scroller_text(*scroller).to_owned());
            }
            if *axis != Axis::Block {
                parts.push(axis_text(*axis).to_owned());
            }
            format!("scroll({})", parts.join(" "))
        }
        Timeline::View(view) => view_text(view, length),
    }
}

fn range_bound_text<L>(bound: &RangeBound<L>, length: &dyn Fn(&L) -> String) -> String {
    match bound {
        RangeBound::Normal => "normal".to_owned(),
        RangeBound::Offset(value) => length(value),
        RangeBound::Named { name, offset } => {
            format!("{} {}", range_name_text(*name), length(offset))
        }
    }
}

fn range_item_text<L>(start: &RangeBound<L>, end: &RangeBound<L>, length: &dyn Fn(&L) -> String) -> String {
    let start_text = range_bound_text(start, length);
    let end_text = range_bound_text(end, length);
    if matches!(end, RangeBound::Normal) {
        if matches!(start, RangeBound::Named { .. }) {
            return format!("{start_text} normal");
        }
        return start_text;
    }
    if matches!(start, RangeBound::Normal) {
        return format!("normal {end_text}");
    }
    if let (RangeBound::Named { name: start_name, .. }, RangeBound::Named { name: end_name, offset }) =
        (start, end)
        && start_name == end_name
        && length(offset) == "100%"
    {
        return start_text;
    }
    format!("{start_text} {end_text}")
}

fn scope_text(scope: &TimelineScope) -> String {
    match scope {
        TimelineScope::None => "none".to_owned(),
        TimelineScope::All => "all".to_owned(),
        TimelineScope::Names(names) => list(names, |name| ident(name)),
    }
}

fn names_at<'a>(
    list: &'a [Option<std::rc::Rc<str>>],
    default: &'a [Option<std::rc::Rc<str>>],
) -> &'a [Option<std::rc::Rc<str>>] {
    if list.is_empty() { default } else { list }
}

/// The value of one of the properties.
pub fn text(part: MotionPart, values: &MotionValues) -> String {
    match values {
        MotionValues::Names(names) => list(names, name),
        MotionValues::Times(times) => list(times, seconds),
        MotionValues::Easings(easings) => list(easings, easing),
        MotionValues::Counts(counts) => list(counts, |count| match count.is_finite() {
            true => number(*count as f32),
            false => "infinite".to_owned(),
        }),
        MotionValues::Directions(all) => list(all, |value| word(&DIRECTIONS, value)),
        MotionValues::Fills(all) => list(all, |value| word(&FILLS, value)),
        MotionValues::Composites(all) => list(all, |value| word(&COMPOSITES, value)),
        MotionValues::Flags(all) => {
            let words = match part {
                MotionPart::State => &STATES,
                _ => &BEHAVIORS,
            };
            list(all, |value| word(words, value))
        }
        MotionValues::Targets(all) => list(all, |target| match target {
            Target::All => "all".to_owned(),
            Target::Named(name) => ident(name),
        }),
        MotionValues::Timelines(all) => list(all, |timeline| timeline_text(timeline, &specified_length)),
        MotionValues::Ranges(all) => list(all, |bound| range_bound_text(bound, &specified_length)),
        MotionValues::Axes(all) => list(all, |axis| axis_text(*axis).to_owned()),
        MotionValues::Insets(all) => list(all, |pair| inset_parts_text(pair, &specified_length)),
        MotionValues::Scopes(scope) => scope_text(scope),
    }
}

/// The value of `animation` or `transition`, which says nothing that would be so
/// anyway. Empty if the lists do not go together.
pub fn shorthand_text(style: &MotionStyle, parts: &[MotionPart]) -> String {
    let usual = MotionStyle::default();
    let is_transition = parts.contains(&MotionPart::TransitionProperty);
    let count = if is_transition { style.targets.len() } else { style.names.len() };
    if count == 0 {
        return "none".to_owned();
    }
    let mut items: Vec<Vec<String>> = vec![Vec::new(); count];
    for part in parts {
        // Reset-only subproperties have no place in the shorthand.
        let is_reset = match part {
            MotionPart::Timeline => {
                !(style.timelines.is_empty() || matches!(style.timelines.as_slice(), [Timeline::Auto]))
            }
            MotionPart::RangeStart => {
                !(style.ranges_start.is_empty()
                    || matches!(style.ranges_start.as_slice(), [RangeBound::Normal]))
            }
            MotionPart::RangeEnd => {
                !(style.ranges_end.is_empty() || matches!(style.ranges_end.as_slice(), [RangeBound::Normal]))
            }
            _ => false,
        };
        if is_reset {
            return String::new();
        }
        if matches!(part, MotionPart::Timeline | MotionPart::RangeStart | MotionPart::RangeEnd) {
            continue;
        }
        let values = property_values(style, *part);
        if matches!(part, MotionPart::Composition) {
            // There is no way to say this.
            if values != property_values(&usual, *part) {
                return String::new();
            }
            continue;
        }
        let values = values.split();
        if values.len() != count {
            return String::new();
        }
        for (index, (words, value)) in items.iter_mut().zip(&values).enumerate() {
            // The first time is always the duration.
            let has_delay = match part {
                MotionPart::Duration => cycled(&style.delays, index) != Some(Some(0.0)),
                MotionPart::TransitionDuration => cycled(&style.target_delays, index) != Some(Some(0.0)),
                _ => false,
            };
            if *value != property_values(&usual, *part) || has_delay {
                words.push(text(*part, value));
            }
        }
    }
    let nothing = if is_transition { "all" } else { "none" };
    list(items, |words| if words.is_empty() { nothing.to_owned() } else { words.join(" ") })
}

/// The properties that a shorthand sets, in the order that its values get them.
pub fn part_names(shorthand: &str) -> Option<&'static [&'static str]> {
    match shorthand {
        "animation" => Some(&[
            "animation-duration",
            "animation-timing-function",
            "animation-delay",
            "animation-iteration-count",
            "animation-direction",
            "animation-fill-mode",
            "animation-play-state",
            "animation-name",
            "animation-composition",
            "animation-timeline",
        ]),
        "animation-range" => Some(&["animation-range-start", "animation-range-end"]),
        "scroll-timeline" => Some(&["scroll-timeline-name", "scroll-timeline-axis"]),
        "view-timeline" => Some(&["view-timeline-name", "view-timeline-axis", "view-timeline-inset"]),
        "transition" => Some(&[
            "transition-property",
            "transition-duration",
            "transition-timing-function",
            "transition-delay",
            "transition-behavior",
        ]),
        _ => None,
    }
}

fn read(name: &str, value: &str) -> MotionStyle {
    let mut style = MotionStyle::default();
    let zero = |_: &Length| LengthPercentage::Px(0.0);
    for declaration in declarations_for(name, value) {
        if let (Longhand::Motion(part), Value::Motion(values)) = (declaration.property, &declaration.value) {
            style.apply(part, values, &zero);
        }
    }
    style
}

/// The values that declarations of a timeline property set, as written.
fn read_timeline(declarations: &[Declaration]) -> Option<Vec<(MotionPart, MotionValues)>> {
    let mut found = Vec::new();
    for declaration in declarations {
        match (declaration.property, &declaration.value) {
            (Longhand::Motion(part), Value::Motion(values)) => found.push((part, (**values).clone())),
            _ => return None,
        }
    }
    Some(found)
}

fn find(found: &[(MotionPart, MotionValues)], part: MotionPart) -> Option<&MotionValues> {
    found.iter().find(|(own, _)| *own == part).map(|(_, values)| values)
}

fn timeline_specified(name: &str, declarations: &[Declaration]) -> String {
    let Some(found) = read_timeline(declarations) else {
        return String::new();
    };
    match name {
        "animation-timeline" => {
            let Some(MotionValues::Timelines(all)) = find(&found, MotionPart::Timeline) else {
                return String::new();
            };
            list(all, |timeline| timeline_text(timeline, &specified_length))
        }
        "animation-range-start" => {
            let Some(MotionValues::Ranges(all)) = find(&found, MotionPart::RangeStart) else {
                return String::new();
            };
            list(all, |bound| range_bound_text(bound, &specified_length))
        }
        "animation-range-end" => {
            let Some(MotionValues::Ranges(all)) = find(&found, MotionPart::RangeEnd) else {
                return String::new();
            };
            list(all, |bound| range_bound_text(bound, &specified_length))
        }
        "animation-range" => {
            let (Some(MotionValues::Ranges(starts)), Some(MotionValues::Ranges(ends))) =
                (find(&found, MotionPart::RangeStart), find(&found, MotionPart::RangeEnd))
            else {
                return String::new();
            };
            if starts.len() != ends.len() {
                return String::new();
            }
            list(starts.iter().zip(ends), |(start, end)| range_item_text(start, end, &specified_length))
        }
        "scroll-timeline-name" | "view-timeline-name" => {
            let part =
                if name == "scroll-timeline-name" { MotionPart::ScrollName } else { MotionPart::ViewName };
            let Some(MotionValues::Names(all)) = find(&found, part) else {
                return String::new();
            };
            list(all, name_text)
        }
        "scroll-timeline-axis" | "view-timeline-axis" => {
            let part =
                if name == "scroll-timeline-axis" { MotionPart::ScrollAxis } else { MotionPart::ViewAxis };
            let Some(MotionValues::Axes(all)) = find(&found, part) else {
                return String::new();
            };
            list(all, |axis| axis_text(*axis).to_owned())
        }
        "view-timeline-inset" => {
            let Some(MotionValues::Insets(all)) = find(&found, MotionPart::ViewInset) else {
                return String::new();
            };
            list(all, |pair| inset_parts_text(pair, &specified_length))
        }
        "timeline-scope" => {
            let Some(MotionValues::Scopes(scope)) = find(&found, MotionPart::Scope) else {
                return String::new();
            };
            scope_text(scope)
        }
        "scroll-timeline" => {
            let (Some(MotionValues::Names(names)), Some(MotionValues::Axes(axes))) =
                (find(&found, MotionPart::ScrollName), find(&found, MotionPart::ScrollAxis))
            else {
                return String::new();
            };
            if names.len() != axes.len() {
                return String::new();
            }
            list(names.iter().zip(axes), |(name, axis)| {
                let name = name_text(name);
                if *axis == Axis::Block { name } else { format!("{name} {}", axis_text(*axis)) }
            })
        }
        "view-timeline" => {
            let (
                Some(MotionValues::Names(names)),
                Some(MotionValues::Axes(axes)),
                Some(MotionValues::Insets(insets)),
            ) = (
                find(&found, MotionPart::ViewName),
                find(&found, MotionPart::ViewAxis),
                find(&found, MotionPart::ViewInset),
            )
            else {
                return String::new();
            };
            if names.len() != axes.len() || names.len() != insets.len() {
                return String::new();
            }
            list(names.iter().zip(axes).zip(insets), |((name, axis), insets)| {
                let mut parts = vec![name_text(name)];
                if *axis != Axis::Block {
                    parts.push(axis_text(*axis).to_owned());
                }
                let insets = inset_parts_text(insets, &specified_length);
                if insets != "auto" {
                    parts.push(insets);
                }
                parts.join(" ")
            })
        }
        _ => String::new(),
    }
}

fn name_text(item: &Option<std::rc::Rc<str>>) -> String {
    name(item)
}

/// What the value of a shorthand means for one of the properties that it sets.
pub fn part(shorthand: &str, value: &str, name: &str) -> Option<String> {
    let part = MotionPart::from_name(name)?;
    if matches!(shorthand, "animation-range" | "scroll-timeline" | "view-timeline") {
        let declarations = declarations_for(shorthand, value);
        if declarations.iter().any(|d| !matches!(d.value, Value::Motion(_))) {
            return Some(value.trim().to_owned());
        }
        let found = read_timeline(&declarations)?;
        let only = find(&found, part)?;
        let piece = text(part, only);
        return Some(piece);
    }
    let style = read(shorthand, value);
    Some(text(part, &property_values(&style, part)))
}

fn parse_one(name: &str, value: &str) -> Option<MotionValues> {
    let declarations = declarations_for(name, value);
    let [Declaration { property: Longhand::Motion(_), value: Value::Motion(values), .. }] =
        declarations.as_slice()
    else {
        return None;
    };
    Some((**values).clone())
}

fn join_timeline(shorthand: &str, values: &[String]) -> Option<String> {
    match shorthand {
        "scroll-timeline" => {
            let (Some(MotionValues::Names(names)), Some(MotionValues::Axes(axes))) = (
                parse_one("scroll-timeline-name", &values[0]),
                parse_one("scroll-timeline-axis", &values[1]),
            ) else {
                return None;
            };
            if names.len() != axes.len() {
                return None;
            }
            let items: Vec<String> = names
                .iter()
                .zip(&axes)
                .map(|(name, axis)| {
                    let name = name_text(name);
                    if *axis == Axis::Block { name } else { format!("{name} {}", axis_text(*axis)) }
                })
                .collect();
            Some(items.join(", "))
        }
        "view-timeline" => {
            let (
                Some(MotionValues::Names(names)),
                Some(MotionValues::Axes(axes)),
                Some(MotionValues::Insets(insets)),
            ) = (
                parse_one("view-timeline-name", &values[0]),
                parse_one("view-timeline-axis", &values[1]),
                parse_one("view-timeline-inset", &values[2]),
            )
            else {
                return None;
            };
            if names.len() != axes.len() || names.len() != insets.len() {
                return None;
            }
            let items: Vec<String> = names
                .iter()
                .zip(&axes)
                .zip(&insets)
                .map(|((name, axis), insets)| {
                    let mut parts = vec![name_text(name)];
                    if *axis != Axis::Block {
                        parts.push(axis_text(*axis).to_owned());
                    }
                    let insets = inset_parts_text(insets, &specified_length);
                    if insets != "auto" {
                        parts.push(insets);
                    }
                    parts.join(" ")
                })
                .collect();
            Some(items.join(", "))
        }
        "animation-range" => {
            let (Some(MotionValues::Ranges(starts)), Some(MotionValues::Ranges(ends))) = (
                parse_one("animation-range-start", &values[0]),
                parse_one("animation-range-end", &values[1]),
            ) else {
                return None;
            };
            if starts.len() != ends.len() {
                return None;
            }
            Some(list(starts.iter().zip(&ends), |(start, end)| {
                range_item_text(start, end, &specified_length)
            }))
        }
        _ => None,
    }
}

/// The value of a shorthand that sets properties to these values, if there is
/// one.
pub fn join(shorthand: &str, values: &[String]) -> Option<String> {
    if matches!(shorthand, "animation-range" | "scroll-timeline" | "view-timeline") {
        return join_timeline(shorthand, values);
    }
    let names = part_names(shorthand)?;
    let mut style = MotionStyle::default();
    let zero = |_: &Length| LengthPercentage::Px(0.0);
    let mut parts = Vec::new();
    for (name, value) in names.iter().zip(values) {
        let part = MotionPart::from_name(name)?;
        let read_style = read(name, value);
        style.apply(part, &property_values(&read_style, part), &zero);
        parts.push(part);
    }
    Some(shorthand_text(&style, &parts)).filter(|text| !text.is_empty())
}

/// A value as it was written, given what it sets. Longhands keep their units.
pub fn specified(name: &str, written: String, declarations: &[Declaration]) -> String {
    if matches!(
        name,
        "animation-timeline"
            | "animation-range"
            | "animation-range-start"
            | "animation-range-end"
            | "scroll-timeline"
            | "scroll-timeline-name"
            | "scroll-timeline-axis"
            | "view-timeline"
            | "view-timeline-name"
            | "view-timeline-axis"
            | "view-timeline-inset"
            | "timeline-scope"
    ) {
        if declarations.iter().any(|d| !matches!(d.value, Value::Motion(_))) {
            return written;
        }
        let text = timeline_specified(name, declarations);
        return if text.is_empty() { written } else { text };
    }
    let mut style = MotionStyle::default();
    let mut parts = Vec::new();
    let zero = |_: &Length| LengthPercentage::Px(0.0);
    for declaration in declarations {
        let (Longhand::Motion(part), Value::Motion(values)) = (declaration.property, &declaration.value)
        else {
            return written;
        };
        style.apply(part, values, &zero);
        parts.push(part);
    }
    match (name, &parts[..]) {
        ("animation" | "transition", _) => shorthand_text(&style, &parts),
        (
            _,
            [
                MotionPart::Duration
                | MotionPart::Delay
                | MotionPart::TransitionDuration
                | MotionPart::TransitionDelay,
            ],
        ) => written,
        (_, [part]) => text(*part, &property_values(&style, *part)),
        _ => written,
    }
}

fn compressed_inset(pair: &[Inset<LengthPercentage>; 2]) -> String {
    inset_parts_text(pair, &length_percentage)
}

/// The computed value of a property that is named without `-webkit-`.
pub fn computed(style: &MotionStyle, name: &str) -> Option<String> {
    match name {
        "animation" => return Some(shorthand_text(style, &MotionPart::ANIMATION)),
        "transition" => return Some(shorthand_text(style, &MotionPart::TRANSITION)),
        _ => {}
    }
    let default_insets = [[Inset::Auto, Inset::Auto]];
    let insets = if style.view_insets.is_empty() { &default_insets[..] } else { &style.view_insets[..] };
    match name {
        "animation-timeline" => {
            let default = [Timeline::Auto];
            let all = if style.timelines.is_empty() { &default[..] } else { &style.timelines[..] };
            return Some(list(all, |timeline| timeline_text(timeline, &length_percentage)));
        }
        "animation-range-start" => {
            let default = [RangeBound::Normal];
            let all = if style.ranges_start.is_empty() { &default[..] } else { &style.ranges_start[..] };
            return Some(list(all, |bound| range_bound_text(bound, &length_percentage)));
        }
        "animation-range-end" => {
            let default = [RangeBound::Normal];
            let all = if style.ranges_end.is_empty() { &default[..] } else { &style.ranges_end[..] };
            return Some(list(all, |bound| range_bound_text(bound, &length_percentage)));
        }
        "animation-range" => {
            let default_start = [RangeBound::Normal];
            let default_end = [RangeBound::Normal];
            let starts =
                if style.ranges_start.is_empty() { &default_start[..] } else { &style.ranges_start[..] };
            let ends = if style.ranges_end.is_empty() { &default_end[..] } else { &style.ranges_end[..] };
            let count = starts.len().max(ends.len());
            let items: Vec<String> = (0..count)
                .map(|index| {
                    let start = &starts[index % starts.len()];
                    let end = &ends[index % ends.len()];
                    range_item_text(start, end, &length_percentage)
                })
                .collect();
            return Some(items.join(", "));
        }
        "scroll-timeline-name" | "view-timeline-name" => {
            let names = if name == "scroll-timeline-name" { &style.scroll_names } else { &style.view_names };
            let default = [None];
            return Some(list(names_at(names, &default), name_text));
        }
        "scroll-timeline-axis" | "view-timeline-axis" => {
            let axes = if name == "scroll-timeline-axis" { &style.scroll_axes } else { &style.view_axes };
            let default = [Axis::Block];
            let all = if axes.is_empty() { &default[..] } else { &axes[..] };
            return Some(list(all, |axis| axis_text(*axis).to_owned()));
        }
        "view-timeline-inset" => {
            return Some(list(insets, compressed_inset));
        }
        "timeline-scope" => return Some(scope_text(&style.scope)),
        "scroll-timeline" | "view-timeline" => {
            let is_view = name == "view-timeline";
            let name_default = [None];
            let axis_default = [Axis::Block];
            let names = if is_view { &style.view_names } else { &style.scroll_names };
            let names = if names.is_empty() { &name_default[..] } else { &names[..] };
            let axes = if is_view { &style.view_axes } else { &style.scroll_axes };
            let axes = if axes.is_empty() { &axis_default[..] } else { &axes[..] };
            let insets = if is_view {
                if style.view_insets.is_empty() { &default_insets[..] } else { &style.view_insets[..] }
            } else {
                &[][..]
            };
            if names.len() != axes.len() || (is_view && names.len() != insets.len()) {
                return Some(String::new());
            }
            let items: Vec<String> = (0..names.len())
                .map(|index| {
                    let mut parts = vec![name_text(&names[index])];
                    if axes[index] != Axis::Block {
                        parts.push(axis_text(axes[index]).to_owned());
                    }
                    if is_view {
                        let text = compressed_inset(&insets[index]);
                        if text != "auto" {
                            parts.push(text);
                        }
                    }
                    parts.join(" ")
                })
                .collect();
            return Some(items.join(", "));
        }
        _ => {}
    }
    let part = MotionPart::from_name(name)?;
    let mut values = property_values(style, part);
    // For the time of the document `auto` means that it takes none.
    let is_time = style.timelines.is_empty()
        || style.timelines.iter().all(|timeline| matches!(timeline, Timeline::Auto));
    if let MotionValues::Times(times) = &mut values
        && is_time
    {
        times.iter_mut().for_each(|time| _ = time.get_or_insert(0.0));
    }
    Some(text(part, &values))
}
