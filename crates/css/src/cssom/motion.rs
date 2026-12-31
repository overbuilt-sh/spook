//! Animations and transitions as text.

use super::{declarations_for, list, number, quoted, write_ident};
use crate::values::easing::{Easing, Jump};
use crate::values::motion::{
    BEHAVIORS, COMPOSITES, DIRECTIONS, FILLS, MotionPart, MotionStyle, MotionValues, STATES, Target, cycled,
    is_taken, needs_quotes,
};
use crate::values::timeline::{self, Scope, Timeline};
use crate::values::{Declaration, Longhand, Value};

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
        Some(name) if needs_quotes(name) => quoted(name),
        Some(name) => ident(name),
    }
}

fn seconds(time: &Option<f64>) -> String {
    time.map_or_else(|| "auto".to_owned(), |time| format!("{}s", number((time / 1000.0) as f32)))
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
        MotionValues::Timelines(all) => list(all, |value| timeline::timeline_text(value, ident)),
        MotionValues::Ranges(all) => {
            let usual = if part == MotionPart::RangeEnd { 100.0 } else { 0.0 };
            list(all, |edge| timeline::range_edge_text(edge, usual))
        }
        MotionValues::Axes(all) => list(all, |axis| timeline::axis_text(*axis).to_owned()),
        MotionValues::Insets(all) => list(all, timeline::inset_text),
        MotionValues::Scope(Scope::None) => "none".to_owned(),
        MotionValues::Scope(Scope::All) => "all".to_owned(),
        MotionValues::Scope(Scope::Names(names)) => list(&**names, |name| ident(name)),
    }
}

/// The value of `animation-range`, `scroll-timeline` or `view-timeline`. Empty
/// if the lists do not go together.
fn timeline_shorthand_text(style: &MotionStyle, parts: &[MotionPart]) -> String {
    let values: Vec<_> = parts.iter().map(|part| style.get(*part)).collect();
    let items: Vec<String> = match &values[..] {
        [MotionValues::Ranges(starts), MotionValues::Ranges(ends)] if starts.len() == ends.len() => {
            starts.iter().zip(ends).map(|(start, end)| timeline::range_text(start, end)).collect()
        }
        [MotionValues::Names(names), MotionValues::Axes(axes), rest @ ..] if names.len() == axes.len() => {
            let insets = match rest {
                [MotionValues::Insets(insets)] if insets.len() == names.len() => insets.clone(),
                [] => vec![Default::default(); names.len()],
                _ => return String::new(),
            };
            let one = |((own, axis), inset): ((&_, &_), &_)| {
                let mut words = vec![name(own)];
                words.extend(timeline::axis_and_inset_text(*axis, inset));
                words.join(" ")
            };
            names.iter().zip(axes).zip(&insets).map(one).collect()
        }
        _ => Vec::new(),
    };
    items.join(", ")
}

/// Whether a property, named without `-webkit-`, is one of those in here.
pub fn has(name: &str) -> bool {
    name.starts_with("animation")
        || name.starts_with("transition")
        || name.starts_with("scroll-timeline")
        || name.starts_with("view-timeline")
        || name == "timeline-scope"
}

/// The value of `animation` or `transition`, which says nothing that would be so
/// anyway. Empty if the lists do not go together.
pub fn shorthand_text(style: &MotionStyle, parts: &[MotionPart]) -> String {
    if !parts.contains(&MotionPart::Name) && !parts.contains(&MotionPart::TransitionProperty) {
        return timeline_shorthand_text(style, parts);
    }
    let usual = MotionStyle::default();
    let is_transition = parts.contains(&MotionPart::TransitionProperty);
    let count = if is_transition { style.targets.len() } else { style.names.len() };
    if count == 0 {
        return "none".to_owned();
    }
    let mut items: Vec<Vec<String>> = vec![Vec::new(); count];
    for part in parts {
        let values = style.get(*part);
        let is_apart = matches!(part, MotionPart::Timeline | MotionPart::RangeStart | MotionPart::RangeEnd);
        if is_apart {
            // There is no way to say this.
            if values != usual.get(*part) {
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
            // Else the name would be taken for this.
            let own = style.names.get(index).filter(|_| !is_transition).and_then(Option::as_deref);
            let is_like_name = own.is_some_and(|name| !needs_quotes(name) && is_taken(*part, name));
            if *value != usual.get(*part) || has_delay || is_like_name {
                let text = text(*part, value);
                // Without a timeline, that is the same.
                let is_auto = has_delay && text == "auto";
                words.push(if is_auto { "0s".to_owned() } else { text });
            }
        }
    }
    let nothing = if is_transition { "all" } else { "none" };
    list(items, |words| if words.is_empty() { nothing.to_owned() } else { words.join(" ") })
}

/// The properties that `animation` or `transition` sets.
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
            "animation-timeline",
            "animation-range-start",
            "animation-range-end",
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
    for declaration in declarations_for(name, value) {
        if let (Longhand::Motion(part), Value::Motion(values)) = (declaration.property, &declaration.value) {
            style.set(part, values);
        }
    }
    style
}

/// What the value of a shorthand means for one of the properties that it sets.
pub fn part(shorthand: &str, value: &str, name: &str) -> Option<String> {
    let part = MotionPart::from_name(name)?;
    Some(text(part, &read(shorthand, value).get(part)))
}

/// The value of a shorthand that sets properties to these values, if there is
/// one.
pub fn join(shorthand: &str, values: &[String]) -> Option<String> {
    let names = part_names(shorthand)?;
    let mut style = MotionStyle::default();
    let mut parts = Vec::new();
    for (name, value) in names.iter().zip(values) {
        let part = MotionPart::from_name(name)?;
        style.set(part, &read(name, value).get(part));
        parts.push(part);
    }
    Some(shorthand_text(&style, &parts)).filter(|text| !text.is_empty())
}

/// A value as it was written, given what it sets. Longhands keep their units.
pub fn specified(name: &str, written: String, declarations: &[Declaration]) -> String {
    let mut style = MotionStyle::default();
    let mut parts = Vec::new();
    for declaration in declarations {
        let (Longhand::Motion(part), Value::Motion(values)) = (declaration.property, &declaration.value)
        else {
            return written;
        };
        style.set(part, values);
        parts.push(part);
    }
    match (name, &parts[..]) {
        _ if parts.len() > 1 => shorthand_text(&style, &parts),
        (
            _,
            [
                MotionPart::Duration
                | MotionPart::Delay
                | MotionPart::TransitionDuration
                | MotionPart::TransitionDelay,
            ],
        ) => written,
        (_, [part]) => text(*part, &style.get(*part)),
        _ => written,
    }
}

/// The computed value of a property that is named without `-webkit-`.
pub fn computed(style: &MotionStyle, name: &str) -> Option<String> {
    match name {
        "animation" => return Some(shorthand_text(style, &MotionPart::ANIMATION)),
        "transition" => return Some(shorthand_text(style, &MotionPart::TRANSITION)),
        "animation-range" => return Some(shorthand_text(style, &MotionPart::RANGE)),
        "scroll-timeline" => return Some(shorthand_text(style, &MotionPart::SCROLL_TIMELINE)),
        "view-timeline" => return Some(shorthand_text(style, &MotionPart::VIEW_TIMELINE)),
        _ => {}
    }
    let part = MotionPart::from_name(name)?;
    let mut values = style.get(part);
    // For the time of the document `auto` means that it takes none.
    if let MotionValues::Times(times) = &mut values
        && style.timelines == [Timeline::Auto]
    {
        times.iter_mut().for_each(|time| _ = time.get_or_insert(0.0));
    }
    Some(text(part, &values))
}
