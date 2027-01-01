//! Shorthands for sides and the properties they stand for, as text:
//! <https://drafts.csswg.org/cssom/#serialize-a-css-value>

use super::{DeclarationText, SIDES, border_image, flexes, four, grids, layers, motion, two, value_text};
use crate::cascade::has_substitutions;
use crate::corners;
use crate::syntax::tokenize;
use crate::values::clamp::{self, LineClamp};
use crate::values::columns::gaps;
use crate::values::inline::write as inline;
use crate::values::{WIDE_KEYWORDS, position_try, route};
use std::borrow::Cow;

/// The properties that a shorthand for sides sets, in the order of its values:
/// all four sides, or the start and the end in one direction.
pub fn side_names(shorthand: &str) -> Option<Vec<String>> {
    let (group, rest) = shorthand.split_once('-').unwrap_or((shorthand, ""));
    let is_line = matches!(rest, "width" | "style" | "color");
    let with = |sides: &[&str], prefix: &str, suffix: &str| {
        sides.iter().map(|side| format!("{prefix}{side}{suffix}")).collect::<Vec<_>>()
    };
    let ends = ["start", "end"];
    Some(match (group, rest) {
        ("corner", _) => {
            let indices = corners::shape_indices(shorthand)?;
            let logical = rest.starts_with("block-") || rest.starts_with("inline-");
            let names = if logical { corners::LOGICAL } else { corners::PHYSICAL };
            indices.iter().map(|&i| names[usize::from(i)].to_owned()).collect()
        }
        ("border", _) if let Some(indices) = corners::side_radii(shorthand) => {
            let logical = rest.starts_with("block-") || rest.starts_with("inline-");
            let names = if logical { LOGICAL_CORNERS } else { CORNERS };
            indices.iter().map(|&i| names[usize::from(i)].to_owned()).collect()
        }
        ("inset", "") => with(&SIDES, "", ""),
        ("gap", "") => with(&["row", "column"], "", "-gap"),
        ("overflow", "") => with(&["x", "y"], "overflow-", ""),
        ("margin" | "padding", "") => with(&SIDES, &format!("{group}-"), ""),
        ("border", _) if is_line => with(&SIDES, "border-", &format!("-{rest}")),
        ("inset" | "margin" | "padding", "block" | "inline")
        | ("scroll", "margin-block" | "margin-inline" | "padding-block" | "padding-inline") => {
            with(&ends, &format!("{shorthand}-"), "")
        }
        ("scroll", "margin" | "padding") => with(&SIDES, &format!("{shorthand}-"), ""),
        ("border", _) => {
            let (axis, part) = rest.split_once('-')?;
            if !matches!(axis, "block" | "inline") || !matches!(part, "width" | "style" | "color") {
                return None;
            }
            with(&ends, &format!("border-{axis}-"), &format!("-{part}"))
        }
        _ => return None,
    })
}

const CORNERS: [&str; 4] = [
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
];
const LOGICAL_CORNERS: [&str; 4] = [
    "border-start-start-radius",
    "border-start-end-radius",
    "border-end-end-radius",
    "border-end-start-radius",
];

/// The properties that a shorthand sets, if its value can be taken apart.
pub fn part_names(shorthand: &str) -> Option<Vec<String>> {
    if shorthand.contains("rule-inset") {
        let indices = gaps::indices(shorthand)?;
        return (indices.len() > 1)
            .then(|| indices.into_iter().map(|i| gaps::INSETS[usize::from(i)].to_owned()).collect());
    }
    let names: &[&str] = match shorthand {
        "outline" => &OUTLINE,
        "column-rule" => &["column-rule-width", "column-rule-style", "column-rule-color"],
        "row-rule" => &["row-rule-width", "row-rule-style", "row-rule-color"],
        "rule" => &[
            "column-rule-width",
            "column-rule-style",
            "column-rule-color",
            "row-rule-width",
            "row-rule-style",
            "row-rule-color",
        ],
        "rule-width" => &["column-rule-width", "row-rule-width"],
        "rule-style" => &["column-rule-style", "row-rule-style"],
        "rule-color" => &["column-rule-color", "row-rule-color"],
        "rule-break" => &["column-rule-break", "row-rule-break"],
        "rule-visibility-items" => &["column-rule-visibility-items", "row-rule-visibility-items"],
        "place-content" => &["align-content", "justify-content"],
        "place-items" => &["align-items", "justify-items"],
        "place-self" => &["align-self", "justify-self"],
        "flex" => &flexes::PARTS,
        "flex-flow" => &flexes::FLOW_PARTS,
        "grid" => &grids::PARTS,
        "grid-template" => &grids::TEMPLATE_PARTS,
        "grid-area" => &["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"],
        "grid-row" => &["grid-row-start", "grid-row-end"],
        "grid-column" => &["grid-column-start", "grid-column-end"],
        "offset" => &route::PARTS,
        "position-try" => &["position-try-order", "position-try-fallbacks"],
        "text-box" => &["text-box-trim", "text-box-edge"],
        "text-emphasis" => &["text-emphasis-style", "text-emphasis-color"],
        "text-decoration" => &DECORATION,
        "vertical-align" => &["baseline-source", "alignment-baseline", "baseline-shift"],
        "marker" => &["marker-start", "marker-mid", "marker-end"],
        "line-clamp" | "-webkit-line-clamp" => &clamp::PARTS,
        "background-position" => &["background-position-x", "background-position-y"],
        "mask" => &layers::MASK_PARTS,
        "border-image" => &border_image::PARTS,
        "border-radius" => &CORNERS,
        _ => match motion::part_names(shorthand) {
            Some(names) => names,
            None => return side_names(shorthand),
        },
    };
    Some(names.iter().map(|name| (*name).to_owned()).collect())
}

/// The values of all that `offset` sets, in the order of [`route::PARTS`].
pub fn offset(value: &str) -> Option<Vec<String>> {
    let tokens = crate::syntax::tokenize(value);
    let values = route::split(crate::syntax::Cursor::new(&tokens))?;
    let text = |(at, value): (usize, &[crate::syntax::Token])| match value {
        [] => Some(route::INITIAL[at].to_owned()),
        value => value_text(route::PARTS[at], &super::write_tokens(value)),
    };
    values.into_iter().enumerate().map(text).collect()
}

/// The shortest way to write them.
pub fn join_offset(values: &[String]) -> String {
    let [position, path, distance, turn, anchor] = values else { return String::new() };
    let is_straight =
        matches!(turn.as_str(), "auto" | "auto 0deg" | "auto 0rad" | "auto 0turn" | "auto 0grad");
    let mut out: Vec<&str> = Vec::new();
    let has_more = distance != "0px" || !is_straight;
    out.extend((position != "normal").then_some(position.as_str()));
    out.extend((path != "none" || has_more).then_some(path.as_str()));
    out.extend((distance != "0px").then_some(distance.as_str()));
    out.extend((!is_straight).then_some(turn.as_str()));
    if out.is_empty() {
        out.push("none");
    }
    if anchor != "auto" {
        out.extend(["/", anchor.as_str()]);
    }
    out.join(" ")
}

/// All the longhands that a property stands for, which is itself if it is one.
fn leaves(name: &str) -> Vec<String> {
    if !is_line(name) {
        return part_names(name).unwrap_or_else(|| vec![name.to_owned()]);
    }
    let owners: Vec<String> = match name {
        "border" => SIDES.iter().map(|side| format!("border-{side}")).collect(),
        "border-block" | "border-inline" => ["start", "end"].map(|end| format!("{name}-{end}")).into(),
        _ => vec![name.to_owned()],
    };
    let parts = |owner: String| ["width", "style", "color"].map(|part| format!("{owner}-{part}"));
    let pictures = border_image::PARTS.iter().filter(|_| name == "border").map(|part| (*part).to_owned());
    owners.into_iter().flat_map(parts).chain(pictures).collect()
}

/// The names of all properties that are set, each once.
pub fn declared_names(list: &[DeclarationText]) -> Vec<String> {
    let mut names: Vec<String> = Vec::with_capacity(list.len());
    for d in list {
        let own = match d.name.as_str() {
            "background" => {
                let layers = layers::BACKGROUND.iter().filter(|part| **part != "background-position");
                let axes = ["background-position-x", "background-position-y"];
                layers.chain(&axes).map(|part| (*part).to_owned()).collect()
            }
            name => leaves(name),
        };
        names.extend(own);
    }
    if names.len() > list.len() {
        let mut seen = std::collections::HashSet::new();
        let is_new: Vec<bool> = names.iter().map(|name| seen.insert(name.clone())).collect();
        let mut is_new = is_new.into_iter();
        names.retain(|_| is_new.next() == Some(true));
    }
    names
}

/// Removes a property, and all that it stands for. What is left of a shorthand
/// that sets more takes its place.
pub fn remove_declaration(list: &mut Vec<DeclarationText>, name: &str) {
    remove_parts(list, name, false);
}

fn remove_parts(list: &mut Vec<DeclarationText>, name: &str, replacing: bool) {
    if name == "all" {
        list.retain(|d| d.name != name && !is_part_of_all(&d.name));
        return;
    }
    if name == "background" {
        list.retain(|d| d.name != name && !is_background_part(&d.name));
        return;
    }
    let position = is_background_position(name);
    if position
        && let Some(at) = list.iter().position(|d| d.name == "background")
        && let Some(parts) = list[at].split_background()
    {
        list.splice(at..=at, parts);
    }
    let removed = leaves(name);
    let rest = |d: DeclarationText| {
        let own = leaves(&d.name);
        if d.name == name || !own.iter().any(|part| removed.contains(part)) {
            return if d.name == name { Vec::new() } else { vec![d] };
        }
        // Pending substitutions cannot be split. A later declaration still
        // overrides the shared corners once the variable has been resolved.
        if replacing && is_pending(&d.value) && own.iter().any(|part| !removed.contains(part)) {
            return vec![d];
        }
        let left = own.iter().filter(|part| !removed.contains(part) && **part != d.name);
        left.filter_map(|part| Some(DeclarationText { name: part.clone(), ..d.value_of(part)? }))
            .filter(|part| !part.value.is_empty())
            .collect()
    };
    let remaining = std::mem::take(list).into_iter().flat_map(rest);
    if !position {
        *list = remaining.collect();
        return;
    }
    // A surviving axis may also have been supplied separately. Keep the
    // winning declaration once so the next edit reaches that declaration.
    for d in remaining {
        if is_background_part(&d.name)
            && let Some(old) = list.iter_mut().find(|known| known.name == d.name)
        {
            if d.important || !old.important {
                *old = d;
            }
        } else {
            list.push(d);
        }
    }
}

fn is_background_position(name: &str) -> bool {
    matches!(name, "background-position" | "background-position-x" | "background-position-y")
}

fn is_background_part(name: &str) -> bool {
    is_background_position(name) || layers::BACKGROUND.contains(&name)
}

/// The shorthand for sides that sets a property, and which of its sides it is.
pub fn side_of(name: &str) -> Option<(String, usize)> {
    let mut parts: Vec<&str> = name.split('-').collect();
    let at = parts.iter().rposition(|part| SIDES.contains(part) || matches!(*part, "start" | "end"))?;
    parts.remove(at);
    let shorthand = if parts.is_empty() { "inset".to_owned() } else { parts.join("-") };
    let side = side_names(&shorthand)?.iter().position(|side| side == name)?;
    Some((shorthand, side))
}

/// The values of a shorthand for sides in as few words as possible.
pub fn join_sides(values: Vec<String>) -> String {
    match <[String; 4]>::try_from(values) {
        Ok(all) => four(all),
        Err(values) => {
            let mut values = values.into_iter();
            two(values.next().unwrap_or_default(), values.next().unwrap_or_default())
        }
    }
}

/// The same for a shorthand with a name, as some have a way of their own.
pub fn join_values(name: &str, values: Vec<String>) -> String {
    match <[String; 2]>::try_from(values) {
        Ok(pair) if corners::side_radii(name).is_some() => join_side_corners(pair),
        Ok(pair) => join_sides(pair.into()),
        Err(values) => join_sides(values),
    }
}

/// The words of a value. What is in parentheses belongs together.
pub fn words(value: &str) -> Vec<&str> {
    let (mut depth, mut start) = (0, 0);
    let mut found = Vec::new();
    for (at, c) in value.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ' ' if depth == 0 => {
                found.push(&value[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(&value[start..]);
    found.retain(|word| !word.is_empty());
    found
}

/// What a value of `place-content`, `place-items` or `place-self` means for
/// each direction.
fn placements(name: &str, value: &str) -> Option<[String; 2]> {
    let mut found: Vec<String> = Vec::new();
    for word in words(value) {
        let count = found.len();
        match found.last_mut() {
            Some(last)
                if matches!(last.as_str(), "first" | "last" | "safe" | "unsafe")
                    || last.as_str() == "legacy" && matches!(word, "left" | "right" | "center") =>
            {
                *last = format!("{last} {word}");
            }
            // Only the second value can have this, also at its end.
            Some(last) if count == 2 && word == "legacy" => *last = format!("legacy {last}"),
            _ => found.push(word.to_owned()),
        }
    }
    let mut found = found.into_iter();
    let first = found.next()?;
    let second = found.next().unwrap_or_else(|| match name {
        "place-content" if first.ends_with("baseline") => "start".to_owned(),
        _ => first.clone(),
    });
    Some([first, second])
}

/// Shorthands for sides that are written as one when all sides are there.
const SIDED: &[(&str, &[&str])] = &[
    ("margin", &["margin-top", "margin-right", "margin-bottom", "margin-left"]),
    ("padding", &["padding-top", "padding-right", "padding-bottom", "padding-left"]),
    ("inset", &["top", "right", "bottom", "left"]),
    (
        "scroll-margin",
        &["scroll-margin-top", "scroll-margin-right", "scroll-margin-bottom", "scroll-margin-left"],
    ),
    (
        "scroll-padding",
        &["scroll-padding-top", "scroll-padding-right", "scroll-padding-bottom", "scroll-padding-left"],
    ),
    ("overflow", &["overflow-x", "overflow-y"]),
    ("margin-block", &["margin-block-start", "margin-block-end"]),
    ("margin-inline", &["margin-inline-start", "margin-inline-end"]),
    ("padding-block", &["padding-block-start", "padding-block-end"]),
    ("padding-inline", &["padding-inline-start", "padding-inline-end"]),
    ("inset-block", &["inset-block-start", "inset-block-end"]),
    ("inset-inline", &["inset-inline-start", "inset-inline-end"]),
    ("scroll-margin-block", &["scroll-margin-block-start", "scroll-margin-block-end"]),
    ("scroll-margin-inline", &["scroll-margin-inline-start", "scroll-margin-inline-end"]),
    ("scroll-padding-block", &["scroll-padding-block-start", "scroll-padding-block-end"]),
    ("scroll-padding-inline", &["scroll-padding-inline-start", "scroll-padding-inline-end"]),
];

/// What a property and the one that it is after mapping to the writing mode are
/// part of, and whether it still has to be mapped:
/// <https://drafts.csswg.org/css-logical/#logical-property-group>
fn logical_group(name: &str) -> Option<(&'static str, bool)> {
    let is_mapped = name.split('-').any(|part| matches!(part, "block" | "inline" | "start" | "end"));
    let group = match name {
        "top" | "right" | "bottom" | "left" => "inset",
        "width" | "height" | "inline-size" | "block-size" => "size",
        "min-width" | "min-height" | "min-inline-size" | "min-block-size" => "min-size",
        "max-width" | "max-height" | "max-inline-size" | "max-block-size" => "max-size",
        _ => {
            let groups =
                ["margin", "padding", "inset", "scroll-margin", "scroll-padding", "border", "overflow"];
            groups.into_iter().find(|group| {
                name.strip_prefix(group).is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            })?
        }
    };
    Some((group, is_mapped))
}

/// Whether two properties can set the same thing, but only one depends on the
/// writing mode. The order of these matters.
fn is_other_kind(name: &str, other: &str) -> bool {
    let (Some(one), Some(other)) = (logical_group(name), logical_group(other)) else { return false };
    one.0 == other.0 && one.1 != other.1
}

/// Whether nobody knows what a value sets before its element does.
fn is_pending(value: &str) -> bool {
    value.contains('(') && has_substitutions(&tokenize(value))
}

/// Leaves one declaration for each side. They stay apart, as scripts can ask
/// for the order in which they were set.
pub fn settle_sides(list: &mut Vec<DeclarationText>) {
    for (name, sides) in SIDED {
        if list.len() > 1 && list.iter().any(|d| d.name == *name) {
            settle(list, name, sides);
        }
    }
}

fn settle(list: &mut Vec<DeclarationText>, name: &str, sides: &[&str]) {
    let is_own = |d: &DeclarationText| d.name == name || sides.contains(&&*d.name);
    if list.iter().filter(|d| is_own(d)).count() < 2 {
        return;
    }
    let mut set: Vec<Option<(usize, DeclarationText)>> = vec![None; sides.len()];
    for (at, d) in list.iter().enumerate().filter(|(_, d)| is_own(d)) {
        for (side, known) in sides.iter().zip(&mut set) {
            let part = match d.name == name {
                // With variables nobody knows yet.
                true => match d.part(side) {
                    Some(part) => part,
                    None => return,
                },
                false if d.name == *side => d.clone(),
                false => continue,
            };
            if known.as_ref().is_none_or(|(_, known)| d.important || !known.important) {
                *known = Some((at, part));
            }
        }
    }
    let mut settled = Vec::with_capacity(list.len() + sides.len());
    for (at, d) in std::mem::take(list).into_iter().enumerate() {
        let is_all_there_is = || set.iter().all(|side| side.as_ref().is_some_and(|(from, _)| *from == at));
        if !is_own(&d) || is_all_there_is() {
            settled.push(d);
        } else {
            settled.extend(set.iter().flatten().filter(|(from, _)| *from == at).map(|(_, d)| d.clone()));
        }
    }
    *list = settled;
}

/// Sets one of these sides, or all of them. Those that are there already keep
/// their places: <https://drafts.csswg.org/cssom/#set-a-css-declaration>
fn set_sides(new: DeclarationText, list: &mut Vec<DeclarationText>, name: &str, sides: &[&str]) {
    let apart = |d: &DeclarationText| sides.iter().map(|side| d.part(side)).collect::<Option<Vec<_>>>();
    let whole = list.iter().position(|d| d.name == name);
    if new.name != name {
        if let Some(at) = whole
            && let Some(parts) = apart(&list[at])
        {
            list.splice(at..=at, parts);
        }
        return new.set_one(list);
    }
    let is_own = |d: &DeclarationText| d.name == name || sides.contains(&&*d.name);
    let Some(first) = list.iter().position(is_own) else { return list.push(new) };
    if whole.is_none()
        && let Some(parts) = apart(&new)
    {
        return parts.into_iter().for_each(|part| part.set_one(list));
    }
    let is_late = list[first..].iter().any(|d| is_other_kind(name, &d.name));
    list.retain(|d| !is_own(d));
    list.insert(if is_late { list.len() } else { first }, new);
}

/// The other shorthands that are written if all their parts are there, with the
/// largest first.
static JOINED: &[(&str, &[&str])] = &[
    ("border-width", &["border-top-width", "border-right-width", "border-bottom-width", "border-left-width"]),
    ("border-style", &["border-top-style", "border-right-style", "border-bottom-style", "border-left-style"]),
    ("border-color", &["border-top-color", "border-right-color", "border-bottom-color", "border-left-color"]),
    ("border-radius", &CORNERS),
    ("outline", &OUTLINE),
    ("text-decoration", &DECORATION),
    ("flex", &flexes::PARTS),
    ("flex-flow", &flexes::FLOW_PARTS),
    ("gap", &["row-gap", "column-gap"]),
    ("place-content", &["align-content", "justify-content"]),
    ("place-items", &["align-items", "justify-items"]),
    ("place-self", &["align-self", "justify-self"]),
];

/// The declarations as they are written, with shorthands for those that can be
/// one: <https://drafts.csswg.org/cssom/#serialize-a-css-declaration-block>
pub fn join(list: &[DeclarationText]) -> Cow<'_, [DeclarationText]> {
    let mut joined = Cow::Borrowed(list);
    for (name, parts) in SIDED.iter().chain(JOINED) {
        if let Some((at, whole)) = join_one(&joined, name, parts) {
            let list = joined.to_mut();
            // The first part is where it goes, and the others are after that.
            list[at] = whole;
            list.retain(|d| !parts.contains(&&*d.name));
        }
    }
    joined
}

/// The shorthand for these parts, and where the first one is.
fn join_one(list: &[DeclarationText], name: &str, parts: &[&str]) -> Option<(usize, DeclarationText)> {
    // Most lists have none of these.
    let find = |part: &&str| list.iter().position(|d| d.name == *part);
    let places: Vec<usize> = parts.iter().map(find).collect::<Option<_>>()?;
    let (from, to) = (*places.iter().min()?, *places.iter().max()?);
    let is_between = |d: &DeclarationText| {
        !parts.contains(&&*d.name)
            && (is_other_kind(name, &d.name) || d.name == name || parts.iter().any(|part| d.sets(part)))
    };
    if list[from..=to].iter().any(is_between) {
        return None;
    }
    let all: Vec<DeclarationText> = places.iter().map(|at| list[*at].clone()).collect();
    if all.iter().any(|d| d.important != all[0].important) {
        return None;
    }
    let whole = find_sided(&all, name)?;
    let is_known = !whole.value.is_empty() && !is_pending(&whole.value);
    let is_valid = is_known && value_text(name, &whole.value).is_some();
    is_valid.then(|| (from, DeclarationText { name: name.to_owned(), ..whole }))
}

/// Writes both parts of these as one, if there is a value for that:
/// <https://drafts.csswg.org/cssom/#serialize-a-css-declaration-block>
pub fn merge_pairs(list: &mut Vec<DeclarationText>) {
    for name in ["gap", "place-content", "place-items", "place-self"] {
        let Some(parts) = part_names(name) else { continue };
        let Some(at) = list.iter().position(|d| parts.contains(&d.name)) else { continue };
        let Some(whole) = find_sided(list, name) else { continue };
        if whole.value.is_empty() || is_pending(&whole.value) {
            continue;
        }
        let at = list.iter().position(|d| d.name == name).map_or(at, |own| own.min(at));
        list.retain(|d| d.name != name && !parts.contains(&d.name));
        list.insert(at, DeclarationText { name: name.to_owned(), ..whole });
    }
}

/// What a value of a shorthand for sides means for each of them.
fn spread(value: &str, count: usize) -> Option<Vec<&str>> {
    let words = words(value);
    let pick: &[usize] = match (words.len(), count) {
        (1, 2) => &[0, 0],
        (2, 2) => &[0, 1],
        (1, 4) => &[0, 0, 0, 0],
        (2, 4) => &[0, 1, 0, 1],
        (3, 4) => &[0, 1, 2, 1],
        (4, 4) => &[0, 1, 2, 3],
        _ => return None,
    };
    Some(pick.iter().map(|at| words[*at]).collect())
}

const DECORATION: [&str; 4] =
    ["text-decoration-line", "text-decoration-thickness", "text-decoration-style", "text-decoration-color"];
const OUTLINE: [&str; 3] = ["outline-width", "outline-style", "outline-color"];

/// The width, style and color in the value of a border or an outline.
fn line_parts(value: &str) -> Option<[Option<&str>; 3]> {
    let mut parts = [None; 3];
    for word in words(value) {
        // Only outlines have a style more, `auto`.
        let fits = ["border-top-width", "border-top-style", "border-top-color"]
            .map(|name| value_text(name, word).is_some() || name.ends_with("style") && word == "auto");
        let at = (0..3).find(|at| fits[*at] && parts[*at].is_none())?;
        parts[at] = Some(word);
    }
    Some(parts)
}

fn gap_rule(parts: [&str; 3]) -> String {
    let mut words = Vec::new();
    for (part, initial) in parts.into_iter().zip(["medium", "none", "currentcolor"]) {
        if part != initial {
            words.push(part);
        }
    }
    if words.is_empty() { "medium".into() } else { words.join(" ") }
}

pub(super) fn inset_parts(name: &str, tokens: &[crate::syntax::Token]) -> Option<Vec<String>> {
    gaps::inset_values(name, crate::syntax::Cursor::new(tokens), |cursor| {
        let before = cursor.tokens();
        gaps::inset(cursor)?;
        let text = super::write_tokens(&before[..before.len() - cursor.tokens().len()]);
        Some(if text == "0" { "0px".into() } else { text })
    })
}

pub(super) fn join_insets(name: &str, values: &[String]) -> String {
    let values = if name.starts_with("rule-") {
        let (a, b) = values.split_at(values.len() / 2);
        if a != b {
            return String::new();
        }
        a
    } else {
        values
    };
    if values.iter().all(|v| v == &values[0]) {
        return values[0].clone();
    }
    match values {
        [a, b, c, d] => format!("{a} {b} / {c} {d}"),
        [a, b] if name.ends_with("-cap") || name.ends_with("-junction") => format!("{a} {b}"),
        _ => String::new(),
    }
}

pub(super) fn rules(value: &str, part: Option<usize>) -> Option<String> {
    let tokens = crate::syntax::tokenize(value);
    let parts = crate::values::columns::gaps::list(crate::syntax::Cursor::new(&tokens), |p| {
        let text = super::write_tokens(p.tokens());
        let [w, s, c] = line_parts(&text)?;
        let parts = [w.unwrap_or("medium"), s.unwrap_or("none"), c.unwrap_or("currentcolor")];
        Some(if let Some(i) = part { parts[i].to_owned() } else { gap_rule(parts) })
    })?;
    Some(parts.text(Clone::clone))
}

fn join_rules(values: &[String]) -> Option<String> {
    let (first, second) = values.split_at(if values.len() == 2 { 1 } else { 3 });
    if !second.is_empty() && first != second {
        return None;
    }
    if first.len() == 1 {
        return Some(first[0].clone());
    }
    let list = |text: &str| {
        let tokens = crate::syntax::tokenize(text);
        crate::values::columns::gaps::list(crate::syntax::Cursor::new(&tokens), |p| {
            Some(super::write_tokens(p.tokens()))
        })
    };
    let both = list(&first[0])?.zip(&list(&first[1])?, |w, s| (w.clone(), s.clone()))?;
    Some(both.zip(&list(&first[2])?, |(w, s), c| gap_rule([w, s, c]))?.text(Clone::clone))
}

/// The two radii of each corner in a value of `border-radius`.
fn corners(value: &str) -> Option<[String; 4]> {
    let spaced = border_image::spaced(value);
    let words = words(&spaced);
    let (across, down) = match words.iter().position(|word| *word == "/") {
        Some(at) => (&words[..at], &words[at + 1..]),
        None => (&words[..], &words[..]),
    };
    let (across, down) = (across.join(" "), down.join(" "));
    let (across, down) = (spread(&across, 4)?, spread(&down, 4)?);
    Some([0, 1, 2, 3].map(|at| two(across[at].to_owned(), down[at].to_owned())))
}

/// Writes `border-radius` in as few words as possible.
pub fn join_corners(corners: &[String; 4]) -> String {
    let radii = |at: usize| {
        four(corners.each_ref().map(|corner| {
            let words = words(corner);
            words.get(at).or(words.first()).map(|word| (*word).to_owned()).unwrap_or_default()
        }))
    };
    let (across, down) = (radii(0), radii(1));
    if across == down { across } else { format!("{across} / {down}") }
}

pub fn order_corners(value: &str) -> String {
    corners(value).map_or_else(|| value.to_owned(), |corners| join_corners(&corners))
}

/// The radii of both corners in a value like that of `border-top-radius`.
pub fn side_corners(value: &str) -> Option<[String; 2]> {
    let spaced = border_image::spaced(value);
    let words = words(&spaced);
    let (first, second) = match words.iter().position(|word| *word == "/") {
        Some(at) => (&words[..at], &words[at + 1..]),
        None => (&words[..], &words[..]),
    };
    let one = |radii: &[&str]| match radii {
        [both] => Some((*both).to_owned()),
        [across, down] => Some(two((*across).to_owned(), (*down).to_owned())),
        _ => None,
    };
    Some([one(first)?, one(second)?])
}

pub fn join_side_corners([first, second]: [String; 2]) -> String {
    if first == second { first } else { format!("{first} / {second}") }
}

/// Puts the value of a border in the order that everyone expects.
pub fn order_line(value: &str) -> String {
    let Some(parts) = line_parts(value) else { return value.to_owned() };
    parts.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// Whether a property is a border with its width, style and color.
pub fn is_line(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("border") else { return false };
    let mut parts = rest.split('-').skip(1);
    parts.all(|part| SIDES.contains(&part) || matches!(part, "block" | "inline" | "start" | "end"))
}

fn is_part_of_all(name: &str) -> bool {
    !matches!(name, "all" | "direction" | "unicode-bidi") && !name.starts_with("--")
}

impl DeclarationText {
    fn split_background(&self) -> Option<Vec<Self>> {
        let values = if WIDE_KEYWORDS.contains(&self.value.as_str()) {
            std::array::from_fn(|_| self.value.clone())
        } else {
            layers::split_background(&self.value)?
        };
        let part = |(name, value): (&str, String)| Self { name: name.to_owned(), value, ..*self };
        Some(layers::BACKGROUND.into_iter().zip(values).map(part).collect())
    }

    /// Sets a property through the CSSOM.
    pub fn set_in(self, list: &mut Vec<Self>) {
        let is_side = |name: &str| corners::side_radii(name).is_some();
        let has_corners = self.name.starts_with("corner-")
            || is_side(&self.name)
            || self.name.ends_with("-radius") && list.iter().any(|d| is_side(&d.name));
        if has_corners {
            // Shorthands can have just one corner in common. A replacement
            // must follow every earlier declaration that sets any of its corners.
            remove_parts(list, &self.name, true);
            list.push(self);
            return;
        }
        let sided = SIDED.iter().find(|(whole, sides)| *whole == self.name || sides.contains(&&*self.name));
        if let Some((whole, sides)) = sided {
            return set_sides(self, list, whole, sides);
        }
        // Replacing one axis also replaces an earlier !important value
        // supplied by a shorthand, leaving its other layers intact.
        if is_background_position(&self.name)
            && list.iter().any(|d| {
                (d.name == "background" || d.name == "background-position" && d.name != self.name)
                    && !is_pending(&d.value)
            })
        {
            remove_declaration(list, &self.name);
        } else {
            list.retain(|d| !self.replaces(&d.name));
        }
        // What a script sets counts, also after an important shorthand.
        if !self.important
            && let Some(at) = list.iter().rposition(|d| d.important && d.name != "all" && d.sets(&self.name))
        {
            match list[at].split_background() {
                Some(parts) if list[at].name == "background" => _ = list.splice(at..=at, parts),
                _ => remove_parts(list, &self.name, true),
            }
        }
        self.set_one(list);
    }

    /// Sets this and nothing that it is a shorthand for. What is set last
    /// counts, so it goes after all that would override it, also in only some
    /// writing modes.
    fn set_one(self, list: &mut Vec<Self>) {
        match list.iter().position(|d| d.name == self.name) {
            Some(at)
                if list[at + 1..]
                    .iter()
                    .any(|d| is_other_kind(&self.name, &d.name) || d.sets(&self.name)) =>
            {
                list.remove(at);
                list.push(self);
            }
            Some(at) => list[at] = self,
            None => list.push(self),
        }
    }

    /// Whether this is a shorthand that sets a property.
    fn sets(&self, name: &str) -> bool {
        self.name != name && self.value_of(name).is_some()
    }

    /// The declaration of one property that this shorthand sets, if its value
    /// is known.
    fn part(&self, name: &str) -> Option<Self> {
        let part = self.value_of(name).filter(|part| !part.value.is_empty())?;
        Some(Self { name: name.to_owned(), ..part })
    }

    /// Whether the value can be taken apart as text.
    pub(super) fn is_plain(&self) -> bool {
        !is_pending(&self.value) && !WIDE_KEYWORDS.contains(&self.value.as_str())
    }

    /// Whether this is `all` and sets a property.
    pub(super) fn is_whole_of(&self, name: &str) -> bool {
        self.name == "all" && is_part_of_all(name)
    }

    /// What each part of a value has that cannot be taken apart. With variables
    /// that is not known yet.
    fn undivided(&self) -> Self {
        if is_pending(&self.value) { self.with("") } else { self.clone() }
    }

    fn with(&self, value: &str) -> Self {
        Self { value: value.to_owned(), ..self.clone() }
    }

    /// Whether a new declaration supersedes a different property. This
    /// does not need to parse a new background again for each old field.
    pub fn replaces(&self, name: &str) -> bool {
        match self.name.as_str() {
            "background" => is_background_part(name),
            "background-position" => matches!(name, "background-position-x" | "background-position-y"),
            // They set the same.
            "line-clamp" if name == "-webkit-line-clamp" => true,
            "-webkit-line-clamp" if name == "line-clamp" => true,
            _ => self.value_of(name).is_some(),
        }
    }

    /// The value of a property that this shorthand also sets.
    pub fn value_of(&self, name: &str) -> Option<Self> {
        if self.name == "background" && !is_background_position(name) {
            let at = layers::BACKGROUND.iter().position(|part| *part == name)?;
            if !self.is_plain() {
                return Some(self.undivided());
            }
            return Some(self.with(&layers::split_background(&self.value)?[at]));
        }
        if matches!(self.name.as_str(), "background" | "background-position") {
            if !is_background_position(name) || self.name == name {
                return None;
            }
            if !self.is_plain() {
                return Some(self.undivided());
            }
            let axis = |value: &str| layers::position_axis(value, name == "background-position-x");
            let value = match (self.name.as_str(), name) {
                ("background", "background-position") => layers::background_positions(&self.value)?,
                ("background", _) => axis(&layers::background_positions(&self.value)?)?,
                _ => axis(&self.value)?,
            };
            return Some(Self { value, name: self.name.clone(), important: self.important });
        }
        if self.name.contains("rule")
            && let Some(parts) = part_names(&self.name)
        {
            let at = parts.iter().position(|p| p == name)?;
            if !self.is_plain() {
                return Some(self.undivided());
            }
            if self.name.contains("rule-inset") {
                let tokens = crate::syntax::tokenize(&self.value);
                return Some(self.with(&inset_parts(&self.name, &tokens)?[at]));
            }
            return Some(if parts.len() == 2 {
                self.clone()
            } else {
                self.with(&rules(&self.value, Some(at % 3))?)
            });
        }
        if self.is_whole_of(name) {
            return Some(self.undivided());
        }
        // Most declarations are not about lines, and that is quick to tell.
        if is_line(&self.name)
            && let Some(part) = ["width", "style", "color"].iter().position(|part| name.ends_with(part))
            && let Some((shorthand, side)) = side_of(name)
        {
            // `border-top-width` is in `border-top` and in `border`, and
            // `border-block-start-width` in `border-block-start` and more.
            let own = name.rsplit_once('-').map_or("", |(own, _)| own);
            let around = if side < 2 && shorthand.matches('-').count() == 2 {
                own.rsplit_once('-').map_or("", |(around, _)| around)
            } else {
                "border"
            };
            if self.name == own || self.name == around {
                if !self.is_plain() {
                    return Some(self.undivided());
                }
                let initial = ["medium", "none", "currentcolor"][part];
                return Some(self.with(line_parts(&self.value)?[part].unwrap_or(initial)));
            }
        }
        if self.name == "outline"
            && let Some(part) = OUTLINE.iter().position(|part| *part == name)
        {
            if !self.is_plain() {
                return Some(self.undivided());
            }
            let initial = ["medium", "none", "currentcolor"][part];
            return Some(self.with(line_parts(&self.value)?[part].unwrap_or(initial)));
        }
        if let Some(own) = name.strip_prefix("border-")
            && is_line(name)
            && is_line(&self.name)
            && (self.name == "border" || name.starts_with(&format!("{}-", self.name)))
            && !own.is_empty()
        {
            return Some(self.clone());
        }
        if self.name == "border"
            && let Some(at) = border_image::PARTS.iter().position(|part| *part == name)
        {
            return Some(if self.is_plain() {
                self.with(border_image::INITIAL[at])
            } else {
                self.undivided()
            });
        }
        if motion::part_names(&self.name).is_some_and(|names| names.contains(&name)) {
            if !self.is_plain() {
                return Some(self.undivided());
            }
            return Some(self.with(&motion::part(&self.name, &self.value, name)?));
        }
        if matches!(self.name.as_str(), "place-content" | "place-items" | "place-self") {
            let at = part_names(&self.name)?.iter().position(|part| part == name)?;
            if !self.is_plain() {
                return Some(self.undivided());
            }
            return Some(self.with(&placements(&self.name, &self.value)?[at]));
        }
        if matches!(self.name.as_str(), "flex" | "flex-flow") {
            let at = part_names(&self.name)?.iter().position(|part| part == name)?;
            if !self.is_plain() {
                return Some(self.undivided());
            }
            return Some(match self.name.as_str() {
                "flex" => self.with(&flexes::split(&self.value)?[at]),
                _ => self.with(&flexes::split_flow(&self.value)[at]),
            });
        }
        if matches!(self.name.as_str(), "grid" | "grid-template") {
            let is_inner = self.name == "grid" && name == "grid-template";
            let at = part_names(&self.name)?.iter().position(|part| part == name);
            if !is_inner && at.is_none() {
                return None;
            }
            if !self.is_plain() {
                return Some(self.undivided());
            }
            let parts = grids::split(&crate::syntax::tokenize(&self.value))?;
            return Some(match at {
                Some(at) => self.with(&parts[at]),
                None => self.with(&grids::whole(&parts[0], &parts[1], &parts[2]).unwrap_or_default()),
            });
        }
        if matches!(
            self.name.as_str(),
            "text-box"
                | "text-emphasis"
                | "text-decoration"
                | "grid-area"
                | "grid-row"
                | "grid-column"
                | "vertical-align"
                | "marker"
                | "line-clamp"
                | "-webkit-line-clamp"
                | "mask"
                | "border-image"
                | "border-radius"
                | "position-try"
                | "offset"
        ) {
            let at = part_names(&self.name)?.iter().position(|part| part == name)?;
            if !self.is_plain() {
                return Some(self.undivided());
            }
            match self.name.as_str() {
                "text-emphasis" => {
                    let tokens = crate::syntax::tokenize(&self.value);
                    return Some(self.with(&super::emphasis_parts(crate::syntax::Cursor::new(&tokens))?[at]));
                }
                "text-decoration" => return Some(self.with(&super::decoration_parts(&self.value)?[at])),
                "grid-area" | "grid-row" | "grid-column" => {
                    let values = super::declarations_for(&self.name, &self.value);
                    let super::Value::GridLine(line) = &values.get(at)?.value else { return None };
                    return Some(self.with(&super::grid_line(line)));
                }
                "marker" => return Some(self.clone()),
                "line-clamp" | "-webkit-line-clamp" => {
                    let clamp = LineClamp::read(&self.value, self.name != "line-clamp")?;
                    return Some(self.with(&clamp.parts()[at]));
                }
                "position-try" => return Some(self.with(position_try::part(&self.value, at))),
                "offset" => return Some(self.with(&offset(&self.value)?[at])),
                "border-radius" => return Some(self.with(&corners(&self.value)?[at])),
                "border-image" => return Some(self.with(&border_image::parts(&self.value)[at])),
                "mask" => return Some(self.with(&layers::mask_part(&self.value, at)?)),
                _ => {}
            }
            let words = words(&self.value);
            if self.name == "vertical-align" {
                return Some(self.with(inline::vertical_align_parts(&words)[at]));
            }
            let (trims, edges): (Vec<_>, Vec<_>) =
                words.into_iter().partition(|word| word.starts_with("trim-") || *word == "none");
            let (trim, edge) = match (trims.first(), edges.join(" ")) {
                (None, edge) if edge == "normal" => ("none", "auto".to_owned()),
                (trim, edge) if edge.is_empty() => (*trim.unwrap_or(&"none"), "auto".to_owned()),
                (trim, edge) => (*trim.unwrap_or(&"trim-both"), edge),
            };
            return Some(self.with(if at == 0 { trim } else { &edge }));
        }
        // Several shorthands can set the same corner. Look it up in this
        // declaration's expansion, which also fixes the order on each side.
        let parts = side_names(&self.name)?;
        let side = parts.iter().position(|part| part == name)?;
        if !self.is_plain() {
            return Some(self.undivided());
        }
        if corners::side_radii(&self.name).is_some() {
            return Some(self.with(&side_corners(&self.value)?[side]));
        }
        Some(self.with(spread(&self.value, parts.len())?[side]))
    }
}

/// The value of a property among declarations, also if only its shorthand or
/// all that it stands for is there.
pub fn find_sided(list: &[DeclarationText], name: &str) -> Option<DeclarationText> {
    let direct = |name: &str| {
        let set = |d: &DeclarationText| if d.name == name { Some(d.clone()) } else { d.value_of(name) };
        let find = |(at, d)| Some((at, set(d)?));
        let mut items = list.iter().enumerate().rev();
        if is_background_position(name)
            && let Some(important) = items.clone().filter(|(_, d)| d.important).find_map(find)
        {
            return Some(important);
        }
        items.find_map(find)
    };
    let whole = direct(name);
    if name == "all" {
        // Nothing stands for all if one of them has a value of its own.
        return whole.map(|(at, whole)| {
            if list[at + 1..].iter().any(|d| is_part_of_all(&d.name)) { whole.with("") } else { whole }
        });
    }
    let Some(names) = part_names(name) else { return whole.map(|(_, whole)| whole) };
    // Parts that are set later change what the whole is.
    let is_changed = |at: usize| {
        if name == "background-position" {
            return list.iter().enumerate().any(|(index, d)| {
                names.contains(&d.name) && (d.important, index) > (list[at].important, at)
            });
        }
        list[at + 1..].iter().any(|d| {
            names.contains(&d.name)
                || (name.contains("rule") || name.starts_with("corner-") || name.ends_with("-radius"))
                    && part_names(&d.name).is_some_and(|v| v.iter().any(|n| names.contains(n)))
                || name == "grid" && d.name == "grid-template"
                || name.ends_with("line-clamp") && d.name.ends_with("line-clamp")
                || name == "grid-area" && matches!(d.name.as_str(), "grid-row" | "grid-column")
        })
    };
    if let Some((_, whole)) = whole.as_ref().filter(|(at, _)| !is_changed(*at)) {
        return Some(whole.clone());
    }
    // There may be no way to write that.
    let nothing = whole.map(|(_, whole)| DeclarationText { important: false, ..whole.with("") });
    let sides: Option<Vec<_>> = names.iter().map(|side| direct(side).map(|(_, side)| side)).collect();
    let Some(sides) = sides else { return nothing };
    if name == "background-position" && sides.iter().any(|d| d.value.is_empty() || is_pending(&d.value)) {
        return None;
    }
    let first = sides.first()?.clone();
    let agree = sides.iter().all(|side| side.important == first.important && side.is_plain());
    if !agree {
        let same = sides.iter().all(|side| side.value == first.value && side.important == first.important);
        return same.then_some(first).or(nothing);
    }
    let values = sides.into_iter().map(|side| side.value);
    let value = match name {
        _ if name.contains("rule-inset") => join_insets(name, &values.collect::<Vec<_>>()),
        _ if name.contains("rule") => join_rules(&values.collect::<Vec<_>>()).unwrap_or_default(),
        "grid-row" | "grid-column" | "grid-area" => {
            value_text(name, &values.collect::<Vec<_>>().join(" / "))?
        }
        "grid" | "grid-template" => {
            let values: Vec<_> = values.collect();
            let whole = match <&[String; 6]>::try_from(&values[..]) {
                Ok(all) => grids::all(all),
                Err(_) => grids::whole(&values[0], &values[1], &values[2]),
            };
            match whole {
                Some(whole) => whole,
                None => return nothing,
            }
        }
        "outline" => {
            let values: Vec<_> = values.collect();
            gap_rule([&values[0], &values[1], &values[2]])
        }
        "flex" => values.collect::<Vec<_>>().join(" "),
        "flex-flow" => flexes::flow(<[String; 2]>::try_from(values.collect::<Vec<_>>()).ok()?),
        "text-box" | "text-emphasis" | "text-decoration" | "position-try" => {
            value_text(name, &values.collect::<Vec<_>>().join(" "))?
        }
        "offset" => join_offset(&values.collect::<Vec<_>>()),
        "vertical-align" => {
            let values: Vec<_> = values.collect();
            inline::vertical_align(&values[0], &values[1], &values[2])
        }
        "marker" => {
            let values: Vec<_> = values.collect();
            if values.iter().any(|value| *value != values[0]) {
                return nothing;
            }
            values[0].clone()
        }
        "line-clamp" | "-webkit-line-clamp" => {
            LineClamp::join(&values.collect::<Vec<_>>())?.text(name != "line-clamp")
        }
        _ if motion::part_names(name).is_some() => match motion::join(name, &values.collect::<Vec<_>>()) {
            Some(value) => value,
            None => return nothing,
        },
        "border-radius" => join_corners(&values.collect::<Vec<_>>().try_into().ok()?),
        "border-image" => border_image::join(&values.collect::<Vec<_>>().try_into().ok()?),
        "background-position" => layers::join_positions(values.collect::<Vec<_>>().try_into().ok()?)?,
        "mask" => match layers::mask(&values.collect::<Vec<_>>()) {
            Some(mask) => mask,
            None => return nothing,
        },
        _ => join_values(name, values.collect()),
    };
    Some(DeclarationText { name: name.to_owned(), value, ..first })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declaration_texts;

    #[test]
    fn values_that_wait_for_their_element_stay_in_one_piece() {
        for whole in ["random-item(auto, 1px, 2px)", "env(a, 1px)", "if(else: 1px)", "--f() 2px", "VAR(--a)"]
        {
            let list = declaration_texts(&format!("padding: {whole}; padding-bottom: {whole}"));
            let names: Vec<_> = list.iter().map(|d| d.name.as_str()).collect();
            assert_eq!(names, ["padding", "padding-bottom"], "{whole}");
            assert_eq!(join(&list).len(), 2, "{whole}");
            assert_eq!(find_sided(&list, "padding-top").map(|d| d.value).as_deref(), Some(""), "{whole}");
        }
        let list = declaration_texts("padding: calc(1px + 1em); padding-bottom: 2px");
        assert_eq!(list.len(), 4);
    }

    #[test]
    fn outlines_are_taken_apart() {
        let mut list = declaration_texts("outline: RIDGE blue 3px; outline-offset: 2px");
        let text = |list: &[DeclarationText], name: &str| find_sided(list, name).map(|d| d.value);
        assert_eq!(text(&list, "outline").as_deref(), Some("3px ridge blue"));
        let parts = OUTLINE.map(|name| text(&list, name).unwrap());
        assert_eq!(parts, ["3px", "ridge", "blue"]);
        remove_declaration(&mut list, "outline-style");
        let names: Vec<_> = list.iter().map(|d| (d.name.as_str(), d.value.as_str())).collect();
        assert!(names.contains(&("outline-width", "3px")) && names.contains(&("outline-color", "blue")));
        assert_eq!((names.len(), text(&list, "outline")), (3, None));
        for (value, wanted) in [("auto", ["medium", "auto", "currentcolor"]), ("inherit", ["inherit"; 3])] {
            let list = declaration_texts(&format!("outline: {value}"));
            assert_eq!(OUTLINE.map(|name| text(&list, name).unwrap()), wanted);
        }
        let list = declaration_texts("outline-color: red; outline-width: medium; outline-style: dotted");
        assert_eq!(text(&list, "outline").as_deref(), Some("dotted red"));
    }

    #[test]
    fn background_positions_keep_layers_when_an_axis_changes() {
        let (pair, x, y) = ("background-position", "background-position-x", "background-position-y");
        let mut list = declaration_texts(
            "background: linear-gradient(red, blue) top right 2em / cover no-repeat padding-box content-box,
                         none center bottom min(10%, 2em) / 10px 20px local red !important",
        );
        let read = |list: &[DeclarationText], name| find_sided(list, name).unwrap().value;
        assert_eq!(read(&list, pair), "right 2em top, center bottom min(10%, 2em)");
        assert_eq!(read(&list, x), "right 2em, center");
        assert_eq!(read(&list, y), "top, bottom min(10%, 2em)");
        remove_declaration(&mut list, x);
        assert!(find_sided(&list, x).is_none());
        assert!(find_sided(&list, pair).is_none());
        assert!(list.iter().all(|d| d.important));
        assert_eq!(read(&list, y), "top, bottom min(10%, 2em)");
        assert_eq!(read(&list, "background-size"), "cover, 10px 20px");
        assert_eq!(read(&list, "background-attachment"), "scroll, local");
        assert_eq!(read(&list, "background-origin"), "padding-box, padding-box");
        assert_eq!(read(&list, "background-clip"), "content-box, border-box");
        assert_eq!(read(&list, "background-color"), "red");
        assert_eq!(read(&list, "background-image"), "linear-gradient(red, blue), none");
        list.extend(declaration_texts("background-position-x: right 0, 10% !important"));
        assert_eq!(read(&list, pair), "right 0px top, left 10% bottom min(10%, 2em)");
        remove_declaration(&mut list, pair);
        assert!(find_sided(&list, y).is_none());
        assert_eq!(read(&list, "background-repeat"), "no-repeat, repeat");
        assert_eq!(read(&declaration_texts("background: red"), pair), "0% 0%");
        assert_eq!(read(&declaration_texts("background: inherit"), pair), "inherit");
        // The other parts can be read as well, whatever is left out.
        let list = declaration_texts("background: border-area linear-gradient(red, blue), text red");
        assert_eq!(read(&list, "background-image"), "linear-gradient(red, blue), none");
        assert_eq!(read(&list, "background-origin"), "border-box, padding-box");
        assert_eq!(read(&list, "background-clip"), "border-area, text");
        assert_eq!(read(&list, "background-color"), "red");
        let list = declaration_texts("background: linear-gradient(red, blue)");
        assert_eq!(read(&list, "background-color"), "transparent");
        assert_eq!(read(&declaration_texts("background: inherit"), "background-size"), "inherit");
        assert_eq!(read(&declaration_texts("background: var(--a) red"), "background-color"), "");
        let list = declaration_texts("background: red; background-color: blue");
        assert_eq!(read(&list, "background-color"), "blue");
        let mixed =
            declaration_texts("background-position-x: left; background-position-y: bottom !important");
        assert!(find_sided(&mixed, pair).is_none());
    }

    #[test]
    fn editing_corner_and_background_shorthands_keeps_unrelated_parts() {
        let mut list = declaration_texts(
            "background: none left top, none right bottom red !important; corner-shape: scoop round",
        );
        for change in declaration_texts("corner-top-shape: notch; background-position-x: 10%, 80%") {
            change.set_in(&mut list);
        }
        let read = |name| find_sided(&list, name).unwrap();
        assert_eq!(read("corner-shape").value, "notch notch scoop round");
        assert_eq!(read("background-position-x").value, "10%, 80%");
        assert!(!read("background-position-x").important);
        assert_eq!(read("background-position-y").value, "top, bottom");
        assert!(read("background-position-y").important);
        assert_eq!(read("background-color").value, "red");
    }

    #[test]
    fn corner_shape_shorthands_share_corners() {
        for (name, input, expected) in [
            ("corner-shape", "ROUND scoop round scoop", "round scoop"),
            ("corner-top-left-shape", "superellipse(  -.5 )", "superellipse(-0.5)"),
            ("corner-start-end-shape", "superellipse(calc(.5 * 4))", "superellipse(calc(2))"),
            ("corner-inline-start-shape", "notch notch", "notch"),
            ("corner-shape", "bevel superellipse(0)", "bevel superellipse(0)"),
        ] {
            assert_eq!(value_text(name, input).as_deref(), Some(expected));
        }
        for invalid in [
            "none",
            "10px",
            "notch round bevel scoop square",
            "round / scoop",
            "superellipse()",
            "superellipse(1 2)",
            "superellipse(50%)",
            "superellipse(1, 2)",
            "superellipse(calc(1px + 2px))",
            "superellipse(round)",
        ] {
            assert_eq!(value_text("corner-shape", invalid), None, "{invalid}");
        }
        assert_eq!(value_text("corner-block-start-shape", "round bevel scoop"), None);
        assert_eq!(value_text("corner-end-start-shape", "square notch"), None);

        let mut list = declaration_texts("corner-shape: round scoop; corner-bottom-shape: square bevel");
        assert_eq!(find_sided(&list, "corner-shape").unwrap().value, "round scoop bevel square");
        assert_eq!(find_sided(&list, "corner-left-shape").unwrap().value, "round square");
        remove_declaration(&mut list, "corner-top-shape");
        assert!(find_sided(&list, "corner-shape").is_none());
        assert_eq!(find_sided(&list, "corner-bottom-right-shape").unwrap().value, "bevel");
        let list = declaration_texts("corner-inline-end-shape: notch superellipse(3)");
        assert_eq!(find_sided(&list, "corner-start-end-shape").unwrap().value, "notch");
        assert_eq!(find_sided(&list, "corner-end-end-shape").unwrap().value, "superellipse(3)");
    }

    #[test]
    fn radii_of_a_side_share_corners() {
        for (name, input, expected) in [
            ("border-top-radius", "1px 0", "1px 0px"),
            ("border-bottom-radius", "1px 1px / 2px 2px", "1px / 2px"),
            ("border-block-end-radius", "1px 2%/1px 2%", "1px 2%"),
            ("border-inline-start-radius", "1px / 1px 2%", "1px / 1px 2%"),
            ("border-left-radius", "INHERIT", "inherit"),
        ] {
            assert_eq!(value_text(name, input).as_deref(), Some(expected), "{name}: {input}");
        }
        for invalid in ["auto", "-1px", "1px 2px 3px", "1px /", "/ 1px", "1px / 2px / 3px"] {
            assert_eq!(value_text("border-top-radius", invalid), None, "{invalid}");
        }
        let mut list = declaration_texts("border-radius: 1px; border-bottom-radius: 2px 3px / 4px");
        let read = |list: &[DeclarationText], name: &str| find_sided(list, name).map(|d| d.value);
        assert_eq!(read(&list, "border-bottom-left-radius").as_deref(), Some("2px 3px"));
        assert_eq!(read(&list, "border-right-radius").as_deref(), Some("1px / 4px"));
        assert_eq!(read(&list, "border-radius").as_deref(), Some("1px 1px 4px 2px / 1px 1px 4px 3px"));
        for change in declaration_texts("border-left-radius: 5px") {
            change.set_in(&mut list);
        }
        assert_eq!(read(&list, "border-radius").as_deref(), Some("5px 1px 4px 5px"));
        remove_declaration(&mut list, "border-top-right-radius");
        assert_eq!(read(&list, "border-radius"), None);
        assert_eq!(read(&list, "border-bottom-radius").as_deref(), Some("5px / 4px"));
        let list = declaration_texts("border-inline-end-radius: 1px / 2px");
        assert_eq!(read(&list, "border-start-end-radius").as_deref(), Some("1px"));
        assert_eq!(read(&list, "border-end-end-radius").as_deref(), Some("2px"));
    }

    #[test]
    fn sides_and_shorthands_know_each_other() {
        let find = |css: &str, name: &str| find_sided(&declaration_texts(css), name).map(|d| d.value);
        let is = |css: &str, name: &str, value: &str| {
            assert_eq!(find(css, name).as_deref(), Some(value), "{name} of {css}");
        };
        is("margin-block: 1px 2px", "margin-block-end", "2px");
        is("margin-inline-start: 1px; margin-inline-end: 1px", "margin-inline", "1px");
        is("inset: 1px 2px 3px", "left", "2px");
        is("scroll-margin: 1px 2px 3px", "scroll-margin-left", "2px");
        is("scroll-padding-block: auto 3px", "scroll-padding-block-end", "3px");
        is("border: 2px solid red", "border-left-style", "solid");
        is("border: 2px solid red", "border-image-slice", "100%");
        is("border-radius: 1px 2px / 3px", "border-top-right-radius", "2px 3px");
        is(
            "border-radius: 1px 2px 1px; border-top-left-radius: 4px 5px",
            "border-radius",
            "4px 2px 1px / 5px 2px 1px",
        );
        is("border-block: 2px solid rgb(1, 2, 3)", "border-block-end-color", "rgb(1, 2, 3)");
        is("border-inline-start: solid", "border-inline-start-width", "medium");
        is("padding-block: var(--a)", "padding-block-start", "");
        assert_eq!(find("margin-block: 1px", "margin-inline-start"), None);
        assert_eq!(find("margin-inline-start: 1px", "margin-inline"), None);
        assert_eq!(order_line("red double thin"), "thin double red");
    }

    #[test]
    fn parts_of_shorthands_can_be_removed() {
        let left = |css: &str, name: &str| {
            let mut list = declaration_texts(css);
            remove_declaration(&mut list, name);
            crate::write_declarations(&list)
        };
        assert_eq!(
            left("margin: 1px 2px", "margin-top"),
            "margin-right: 2px; margin-bottom: 1px; margin-left: 2px;"
        );
        assert_eq!(left("margin-top: 1px; color: red", "margin"), "color: red;");
        assert_eq!(
            left("border-top: 1px solid red", "border-top-style"),
            "border-top-width: 1px; border-top-color: red;"
        );
        let rest = left("border: 1px solid", "border-width");
        assert!(rest.starts_with("border-style: solid; border-color: currentcolor; border-image-"), "{rest}");
        assert_eq!(left("border-top-color: red; border-top-width: 1px", "border"), "");
        assert_eq!(left("mask: none", "mask-clip").matches("mask-").count(), 7);
        assert_eq!(left("color: red", "margin"), "color: red;");
        assert_eq!(left("color: red; direction: rtl; margin: 0; --a: b", "all"), "direction: rtl; --a: b;");
    }

    #[test]
    fn there_is_one_declaration_for_each_side() {
        let write = |css: &str| crate::write_declarations(&declaration_texts(css));
        for (css, text) in [
            ("margin-right: 1px; margin-left: 1px; margin-top: 1px; margin-bottom: 1px", "margin: 1px;"),
            ("margin: 1px; color: red; margin-left: 2px", "margin: 1px 1px 1px 2px; color: red;"),
            ("padding: 1px !important; padding-left: 2px", "padding: 1px !important;"),
            ("color: red !important; color: blue", "color: red !important;"),
            ("background: red !important; background-color: blue", "background: red !important;"),
            ("inset: 1px; left: 2px !important", "top: 1px; right: 1px; bottom: 1px; left: 2px !important;"),
            ("overflow-x: initial; overflow-y: initial", "overflow: initial;"),
            ("overflow-x: scroll; overflow-y: hidden", "overflow: scroll hidden;"),
            ("margin: var(--a); margin-left: 1px", "margin: var(--a); margin-left: 1px;"),
            // The order of these counts.
            (
                "overflow-x: clip; margin: 1px; margin-inline-start: 2px; margin-left: 3px",
                "overflow-x: clip; margin-top: 1px; margin-right: 1px; margin-bottom: 1px; \
                 margin-inline-start: 2px; margin-left: 3px;",
            ),
            ("width: 1px; all: inherit; height: inherit; --a: b", "all: inherit; --a: b;"),
            ("all: inherit; width: 1px", "all: inherit; width: 1px;"),
        ] {
            assert_eq!(write(css), text, "{css}");
        }
        let set = |css: &str, name: &str, value: &str| {
            let mut list = declaration_texts(css);
            let (name, value) = (name.to_owned(), value.to_owned());
            DeclarationText { name, value, important: false }.set_in(&mut list);
            crate::write_declarations(&list)
        };
        assert_eq!(set("margin: 1px !important", "margin", "2px"), "margin: 2px;");
        assert_eq!(set("margin-left: 1px; color: red", "margin", "2px"), "margin: 2px; color: red;");
        assert_eq!(set("margin: 1px; color: red", "margin", "var(--a)"), "margin: var(--a); color: red;");
        assert_eq!(set("row-gap: 1px; color: red", "column-gap", "2px"), "gap: 1px 2px; color: red;");
        assert_eq!(set("background: red !important", "background-color", "lime").matches("lime;").count(), 1);
        assert_eq!(
            set("outline: 1px solid !important", "outline-width", "2px").matches("!important").count(),
            2
        );
        let names = |css: &str| declared_names(&declaration_texts(css)).join(",");
        assert_eq!(
            names("left: 0; margin: 1px; top: 0; margin-top: 2px"),
            "left,margin-right,margin-bottom,margin-left,top,margin-top"
        );
        assert_eq!(names("border: 1px solid; border-top-color: red").split(',').count(), 17);
        assert_eq!(names("background: red").split(',').count(), 9);
        // What is set after a shorthand counts.
        assert_eq!(
            set("border-top-color: blue; border: 1px solid red", "border-top-color", "lime"),
            "border: 1px solid red; border-top-color: lime;"
        );
        assert_eq!(
            write(
                "border-top-width: 1px; border-left-width: 1px; border-right: 2px solid; \
                   border-right-width: 1px; border-bottom-width: 1px"
            ),
            "border-top-width: 1px; border-left-width: 1px; border-right: 2px solid; \
             border-right-width: 1px; border-bottom-width: 1px;"
        );
        assert_eq!(set("inset: 1px; color: red", "left", "2px"), "inset: 1px 1px 1px 2px; color: red;");
        assert_eq!(set("width: 1px; height: 2px", "width", "3px"), "width: 3px; height: 2px;");
        assert_eq!(set("width: 1px; inline-size: 2px", "width", "1px"), "inline-size: 2px; width: 1px;");
        assert_eq!(find_sided(&declaration_texts("all: unset; top: 0"), "all").unwrap().value, "");
    }
}
