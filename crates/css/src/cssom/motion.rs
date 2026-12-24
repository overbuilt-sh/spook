//! Animations and transitions as text.

use super::{declarations_for, list, number, quoted, write_ident};
use crate::values::easing::{Easing, Jump};
use crate::values::motion::{
    BEHAVIORS, COMPOSITES, DIRECTIONS, FILLS, MotionPart, MotionStyle, MotionValues, STATES, TIMELINES,
    Target, cycled,
};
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
                MotionPart::Timeline => &TIMELINES,
                _ => &BEHAVIORS,
            };
            list(all, |value| word(words, value))
        }
        MotionValues::Targets(all) => list(all, |target| match target {
            Target::All => "all".to_owned(),
            Target::Named(name) => ident(name),
        }),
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
        let values = style.get(*part);
        let is_apart = matches!(part, MotionPart::Composition | MotionPart::Timeline);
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
            if *value != usual.get(*part) || has_delay {
                words.push(text(*part, value));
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
            "animation-composition",
            "animation-timeline",
        ]),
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
        (_, [part]) => text(*part, &style.get(*part)),
        _ => written,
    }
}

/// The computed value of a property that is named without `-webkit-`.
pub fn computed(style: &MotionStyle, name: &str) -> Option<String> {
    match name {
        "animation" => return Some(shorthand_text(style, &MotionPart::ANIMATION)),
        "transition" => return Some(shorthand_text(style, &MotionPart::TRANSITION)),
        _ => {}
    }
    let part = MotionPart::from_name(name)?;
    let mut values = style.get(part);
    // For the time of the document `auto` means that it takes none.
    if let MotionValues::Times(times) = &mut values
        && style.timelines == [true]
    {
        times.iter_mut().for_each(|time| _ = time.get_or_insert(0.0));
    }
    Some(text(part, &values))
}
