//! Shorthands for sides and the properties they stand for, as text:
//! <https://drafts.csswg.org/cssom/#serialize-a-css-value>

use super::{DeclarationText, SIDES, four, layers, motion, two, value_text};
use crate::syntax::{Cursor, tokenize};
use crate::values::corner_parts as shorthand_parts;
use crate::values::inline::write as inline;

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
        ("inset", "") => with(&SIDES, "", ""),
        ("margin" | "padding", "") => with(&SIDES, &format!("{group}-"), ""),
        ("border", _) if is_line => with(&SIDES, "border-", &format!("-{rest}")),
        ("inset" | "margin" | "padding", "block" | "inline")
        | ("scroll", "margin-block" | "margin-inline" | "padding-block" | "padding-inline") => {
            with(&ends, &format!("{shorthand}-"), "")
        }
        ("scroll", "margin" | "padding") => with(&SIDES, &format!("{shorthand}-"), ""),
        ("corner", "shape") => ["top-left", "top-right", "bottom-right", "bottom-left"]
            .map(|corner| format!("corner-{corner}-shape"))
            .to_vec(),
        ("corner", "top-shape") => {
            ["corner-top-left-shape", "corner-top-right-shape"].map(str::to_owned).to_vec()
        }
        ("corner", "right-shape") => {
            ["corner-top-right-shape", "corner-bottom-right-shape"].map(str::to_owned).to_vec()
        }
        ("corner", "bottom-shape") => {
            ["corner-bottom-left-shape", "corner-bottom-right-shape"].map(str::to_owned).to_vec()
        }
        ("corner", "left-shape") => {
            ["corner-top-left-shape", "corner-bottom-left-shape"].map(str::to_owned).to_vec()
        }
        ("corner", "block-start-shape") => {
            ["corner-start-start-shape", "corner-start-end-shape"].map(str::to_owned).to_vec()
        }
        ("corner", "block-end-shape") => {
            ["corner-end-start-shape", "corner-end-end-shape"].map(str::to_owned).to_vec()
        }
        ("corner", "inline-start-shape") => {
            ["corner-start-start-shape", "corner-end-start-shape"].map(str::to_owned).to_vec()
        }
        ("corner", "inline-end-shape") => {
            ["corner-start-end-shape", "corner-end-end-shape"].map(str::to_owned).to_vec()
        }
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

/// The longhands of a shorthand that sets radius and shape together, in value
/// order, radii then shapes for each corner.
fn corner_longhands(shorthand: &str) -> Option<&'static [&'static str]> {
    Some(match shorthand {
        "corner-top-left" => &["border-top-left-radius", "corner-top-left-shape"],
        "corner-top-right" => &["border-top-right-radius", "corner-top-right-shape"],
        "corner-bottom-right" => &["border-bottom-right-radius", "corner-bottom-right-shape"],
        "corner-bottom-left" => &["border-bottom-left-radius", "corner-bottom-left-shape"],
        "corner-top" => &[
            "border-top-left-radius",
            "corner-top-left-shape",
            "border-top-right-radius",
            "corner-top-right-shape",
        ],
        "corner-right" => &[
            "border-top-right-radius",
            "corner-top-right-shape",
            "border-bottom-right-radius",
            "corner-bottom-right-shape",
        ],
        "corner-bottom" => &[
            "border-bottom-left-radius",
            "corner-bottom-left-shape",
            "border-bottom-right-radius",
            "corner-bottom-right-shape",
        ],
        "corner-left" => &[
            "border-top-left-radius",
            "corner-top-left-shape",
            "border-bottom-left-radius",
            "corner-bottom-left-shape",
        ],
        "corner" => &[
            "border-top-left-radius",
            "corner-top-left-shape",
            "border-top-right-radius",
            "corner-top-right-shape",
            "border-bottom-right-radius",
            "corner-bottom-right-shape",
            "border-bottom-left-radius",
            "corner-bottom-left-shape",
        ],
        "corner-block-start" => &[
            "border-start-start-radius",
            "corner-start-start-shape",
            "border-start-end-radius",
            "corner-start-end-shape",
        ],
        "corner-block-end" => &[
            "border-end-start-radius",
            "corner-end-start-shape",
            "border-end-end-radius",
            "corner-end-end-shape",
        ],
        "corner-inline-start" => &[
            "border-start-start-radius",
            "corner-start-start-shape",
            "border-end-start-radius",
            "corner-end-start-shape",
        ],
        "corner-inline-end" => &[
            "border-start-end-radius",
            "corner-start-end-shape",
            "border-end-end-radius",
            "corner-end-end-shape",
        ],
        "corner-start-start" => &["border-start-start-radius", "corner-start-start-shape"],
        "corner-start-end" => &["border-start-end-radius", "corner-start-end-shape"],
        "corner-end-start" => &["border-end-start-radius", "corner-end-start-shape"],
        "corner-end-end" => &["border-end-end-radius", "corner-end-end-shape"],
        _ => return None,
    })
}

/// The properties that a shorthand sets, if its value can be taken apart.
pub fn part_names(shorthand: &str) -> Option<Vec<String>> {
    if let Some(names) = corner_longhands(shorthand) {
        return Some(names.iter().map(|name| (*name).to_owned()).collect());
    }
    let names: &[&str] = match shorthand {
        "text-box" => &["text-box-trim", "text-box-edge"],
        "vertical-align" => &["baseline-source", "alignment-baseline", "baseline-shift"],
        "marker" => &["marker-start", "marker-mid", "marker-end"],
        "mask" => &layers::MASK_PARTS,
        _ => match motion::part_names(shorthand) {
            Some(names) => names,
            None => return side_names(shorthand),
        },
    };
    Some(names.iter().map(|name| (*name).to_owned()).collect())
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
    owners.into_iter().flat_map(parts).collect()
}

/// Removes a property, and all that it stands for. What is left of a shorthand
/// that sets more takes its place.
pub fn remove_declaration(list: &mut Vec<DeclarationText>, name: &str) {
    let removed = leaves(name);
    let rest = |d: DeclarationText| {
        let own = leaves(&d.name);
        if d.name == name || !own.iter().any(|part| removed.contains(part)) {
            return if d.name == name { Vec::new() } else { vec![d] };
        }
        let left = own.iter().filter(|part| !removed.contains(part) && **part != d.name);
        left.filter_map(|part| Some(DeclarationText { name: part.clone(), ..d.value_of(part)? }))
            .filter(|part| !part.value.is_empty())
            .collect()
    };
    *list = std::mem::take(list).into_iter().flat_map(rest).collect();
}

/// The shorthands that set a corner's shape, and which of their values.
fn corner_parts(name: &str) -> Option<&'static [(&'static str, usize)]> {
    Some(match name {
        "corner-top-left-shape" => &[("corner-shape", 0), ("corner-top-shape", 0), ("corner-left-shape", 0)],
        "corner-top-right-shape" => {
            &[("corner-shape", 1), ("corner-top-shape", 1), ("corner-right-shape", 0)]
        }
        "corner-bottom-right-shape" => {
            &[("corner-shape", 2), ("corner-bottom-shape", 1), ("corner-right-shape", 1)]
        }
        "corner-bottom-left-shape" => {
            &[("corner-shape", 3), ("corner-bottom-shape", 0), ("corner-left-shape", 1)]
        }
        "corner-start-start-shape" => &[("corner-block-start-shape", 0), ("corner-inline-start-shape", 0)],
        "corner-start-end-shape" => &[("corner-block-start-shape", 1), ("corner-inline-end-shape", 0)],
        "corner-end-start-shape" => &[("corner-block-end-shape", 0), ("corner-inline-start-shape", 1)],
        "corner-end-end-shape" => &[("corner-block-end-shape", 1), ("corner-inline-end-shape", 1)],
        _ => return None,
    })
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

/// The width, style and color in the value of a border.
fn line_parts(value: &str) -> Option<[Option<&str>; 3]> {
    let mut parts = [None; 3];
    for word in words(value) {
        let fits = ["border-top-width", "border-top-style", "border-top-color"]
            .map(|name| value_text(name, word).is_some());
        let at = (0..3).find(|at| fits[*at] && parts[*at].is_none())?;
        parts[at] = Some(word);
    }
    Some(parts)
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

impl DeclarationText {
    /// Whether the value can be taken apart as text.
    fn is_plain(&self) -> bool {
        let keywords = ["inherit", "initial", "unset", "revert", "revert-layer"];
        !self.value.contains("var(") && !keywords.contains(&self.value.as_str())
    }

    /// What each part of a value has that cannot be taken apart. With variables
    /// that is not known yet.
    fn undivided(&self) -> Self {
        if self.value.contains("var(") { self.with("") } else { self.clone() }
    }

    fn with(&self, value: &str) -> Self {
        Self { value: value.to_owned(), ..self.clone() }
    }

    /// The value of a property that this sets as well, if it is a border or a
    /// shorthand for sides.
    pub fn value_of(&self, name: &str) -> Option<Self> {
        if let Some((shorthand, side)) = side_of(name)
            && let Some(part) = ["width", "style", "color"].iter().position(|part| name.ends_with(part))
            && is_line(&self.name)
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
        if let Some(own) = name.strip_prefix("border-")
            && is_line(name)
            && is_line(&self.name)
            && (self.name == "border" || name.starts_with(&format!("{}-", self.name)))
            && !own.is_empty()
        {
            return Some(self.clone());
        }
        if matches!(self.name.as_str(), "animation" | "transition") && name.starts_with(&self.name) {
            if !self.is_plain() {
                return Some(self.undivided());
            }
            return Some(self.with(&motion::part(&self.name, &self.value, name)?));
        }
        if matches!(self.name.as_str(), "text-box" | "vertical-align" | "marker" | "mask") {
            let at = part_names(&self.name)?.iter().position(|part| part == name)?;
            if !self.is_plain() {
                return Some(self.undivided());
            }
            match self.name.as_str() {
                "marker" => return Some(self.clone()),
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
        if let Some(names) = corner_longhands(&self.name)
            && let Some(at) = names.iter().position(|longhand| *longhand == name)
        {
            if !self.is_plain() {
                return Some(self.undivided());
            }
            let tokens = tokenize(&self.value);
            let parts = shorthand_parts(Cursor::new(&tokens), names.len() / 2)?;
            let corner = at / 2;
            let text = if at % 2 == 0 { parts.radius_text(corner)? } else { parts.shape_text(corner)? };
            return Some(self.with(&text));
        }
        if let Some(candidates) = corner_parts(name)
            && let Some((shorthand, part)) = candidates.iter().find(|(shorthand, _)| *shorthand == self.name)
        {
            if !self.is_plain() {
                return Some(self.undivided());
            }
            let words = words(&self.value);
            let at = if *shorthand == "corner-shape" {
                match words.len() {
                    1 => 0,
                    2 => [0, 1, 0, 1][*part],
                    3 => [0, 1, 2, 1][*part],
                    4 => [0, 1, 2, 3][*part],
                    _ => return None,
                }
            } else {
                *part.min(&(words.len().saturating_sub(1)))
            };
            return Some(self.with(words.get(at)?));
        }
        let (shorthand, side) = side_of(name)?;
        if shorthand != self.name {
            return None;
        }
        if !self.is_plain() {
            return Some(self.undivided());
        }
        let count = side_names(&shorthand)?.len();
        Some(self.with(spread(&self.value, count)?[side]))
    }
}

/// The value of a property among declarations, also if only its shorthand or
/// all that it stands for is there.
pub fn find_sided(list: &[DeclarationText], name: &str) -> Option<DeclarationText> {
    let direct = |name: &str| {
        let set = |d: &DeclarationText| if d.name == name { Some(d.clone()) } else { d.value_of(name) };
        list.iter().enumerate().rev().find_map(|(at, d)| Some((at, set(d)?)))
    };
    let whole = direct(name);
    let Some(names) = part_names(name) else { return whole.map(|(_, whole)| whole) };
    // Parts that are set later change what the whole is.
    let is_changed = |at: usize| list[at + 1..].iter().any(|d| names.contains(&d.name));
    if let Some((_, whole)) = whole.as_ref().filter(|(at, _)| !is_changed(*at)) {
        return Some(whole.clone());
    }
    // There may be no way to write that.
    let nothing = whole.map(|(_, whole)| DeclarationText { important: false, ..whole.with("") });
    let sides: Option<Vec<_>> = names.iter().map(|side| direct(side).map(|(_, side)| side)).collect();
    let Some(sides) = sides else { return nothing };
    let first = sides.first()?.clone();
    let agree = sides.iter().all(|side| side.important == first.important && side.is_plain());
    if !agree {
        let same = sides.iter().all(|side| side.value == first.value && side.important == first.important);
        return same.then_some(first).or(nothing);
    }
    let values = sides.into_iter().map(|side| side.value);
    let value = match name {
        "text-box" => value_text(name, &values.collect::<Vec<_>>().join(" "))?,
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
        "animation" | "transition" => match motion::join(name, &values.collect::<Vec<_>>()) {
            Some(value) => value,
            None => return nothing,
        },
        "mask" => match layers::mask(&values.collect::<Vec<_>>()) {
            Some(mask) => mask,
            None => return nothing,
        },
        _ => join_sides(values.collect()),
    };
    Some(DeclarationText { name: name.to_owned(), value, ..first })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declaration_texts;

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
        is("border-block: 2px solid rgb(1, 2, 3)", "border-block-end-color", "rgb(1, 2, 3)");
        is("border-inline-start: solid", "border-inline-start-width", "medium");
        is("corner-top: 10px bevel", "border-top-left-radius", "10px");
        is("corner-top: 10px bevel", "corner-top-right-shape", "bevel");
        is("corner-block-start: bevel 10px 20px", "border-start-end-radius", "20px");
        is("corner-inline-start: scoop 10px / 5px", "border-end-start-radius", "10px 5px");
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
        assert_eq!(left("border: 1px solid", "border-width").matches("style").count(), 4);
        assert_eq!(left("border-top-color: red; border-top-width: 1px", "border"), "");
        assert_eq!(left("mask: none", "mask-clip").matches("mask-").count(), 7);
        assert_eq!(left("color: red", "margin"), "color: red;");
    }
}
