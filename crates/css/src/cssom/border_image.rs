//! `border-image` as text.

use super::parts::words;
use super::{four, image, length, number, two};
use crate::syntax::{Cursor, tokenize};
use crate::values::LengthPercentage;
use crate::values::border_image::{BorderImageStyle, EdgeSize, Filling};
use crate::values::image::image as read_image;

pub const PARTS: [&str; 5] = [
    "border-image-source",
    "border-image-slice",
    "border-image-width",
    "border-image-outset",
    "border-image-repeat",
];
/// What a shorthand sets that has none of them.
pub const INITIAL: [&str; 5] = ["none", "100%", "1", "0", "stretch"];

fn is_repeat(word: &str) -> bool {
    ["stretch", "repeat", "round", "space"].iter().any(|own| word.eq_ignore_ascii_case(own))
}

/// Up to four words in as few as possible.
fn shorten(value: &str) -> String {
    let own = words(value);
    let at = |index: usize| own[index].to_owned();
    match own.len() {
        1 => at(0),
        2 => four([at(0), at(1), at(0), at(1)]),
        3 => four([at(0), at(1), at(2), at(1)]),
        4 => four([at(0), at(1), at(2), at(3)]),
        _ => value.to_owned(),
    }
}

/// A value of `border-image-slice` with `fill` at the end.
fn slice(value: &str) -> String {
    let (fill, edges): (Vec<_>, Vec<_>) =
        words(value).into_iter().partition(|word| word.eq_ignore_ascii_case("fill"));
    let edges = shorten(&edges.join(" "));
    if fill.is_empty() { edges } else { format!("{edges} fill") }
}

/// The value of each part that a shorthand sets.
pub fn parts(value: &str) -> [String; 5] {
    let mut found = INITIAL.map(str::to_owned);
    let mut lists: Vec<Vec<&str>> = vec![Vec::new()];
    let (mut source, mut repeat) = (None, Vec::new());
    let spaced = spaced(value);
    for word in words(&spaced) {
        if word == "/" {
            lists.push(Vec::new());
        } else if is_repeat(word) {
            repeat.push(word);
        } else if source.is_none() && read_image(&mut Cursor::new(&tokenize(word))).is_some() {
            source = Some(word);
        } else if let Some(list) = lists.last_mut() {
            list.push(word);
        }
    }
    if let Some(source) = source {
        found[0] = source.to_owned();
    }
    for (part, list) in found[1..4].iter_mut().zip(&lists) {
        if !list.is_empty() {
            *part = list.join(" ");
        }
    }
    found[1] = slice(&found[1]);
    (found[2], found[3]) = (shorten(&found[2]), shorten(&found[3]));
    if !repeat.is_empty() {
        found[4] = specified("border-image-repeat", &repeat.join(" "));
    }
    found
}

/// Puts spaces around the slashes that are not in parentheses.
pub fn spaced(value: &str) -> String {
    let mut depth = 0;
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '/' if depth == 0 => {
                out.push_str(" / ");
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

/// The shorthand for these values, without what goes without saying.
pub fn join(values: &[String; 5]) -> String {
    let [source, slice, width, outset, repeat] = values;
    let is_set = |at: usize| values[at] != INITIAL[at];
    let mut out = Vec::new();
    if is_set(0) {
        out.push(source.clone());
    }
    if is_set(1) || is_set(2) || is_set(3) {
        let mut sizes = slice.clone();
        if is_set(2) {
            sizes += &format!(" / {width}");
        }
        if is_set(3) {
            sizes += &format!("{} / {outset}", if is_set(2) { "" } else { " /" });
        }
        out.push(sizes);
    }
    if is_set(4) {
        out.push(repeat.clone());
    }
    if out.is_empty() { "none".to_owned() } else { out.join(" ") }
}

/// A value that somebody wrote, the way that everyone expects.
pub fn specified(name: &str, value: &str) -> String {
    match name {
        "border-image" => join(&parts(value)),
        "border-image-slice" => slice(value),
        "border-image-repeat" => match words(value)[..] {
            [across, down] => two(across.to_owned(), down.to_owned()),
            _ => value.to_owned(),
        },
        "border-image-width" | "border-image-outset" => shorten(value),
        _ => value.to_owned(),
    }
}

pub fn computed(style: &BorderImageStyle, name: &str) -> Option<String> {
    let edges = |edges: &[EdgeSize<LengthPercentage>; 4]| {
        four(edges.each_ref().map(|edge| match edge {
            EdgeSize::Auto => "auto".to_owned(),
            EdgeSize::Number(n) => number(*n),
            EdgeSize::Length(own) => length(own),
        }))
    };
    let word = |filling| match filling {
        Filling::Stretch => "stretch".to_owned(),
        Filling::Repeat => "repeat".to_owned(),
        Filling::Round => "round".to_owned(),
        Filling::Space => "space".to_owned(),
    };
    Some(match name {
        "border-image" => join(&PARTS.map(|part| computed(style, part).unwrap_or_default())),
        "border-image-source" => image(&style.source),
        "border-image-slice" => format!("{}{}", edges(&style.slice), if style.fills { " fill" } else { "" }),
        "border-image-width" => edges(&style.width),
        "border-image-outset" => edges(&style.outset),
        "border-image-repeat" => two(word(style.repeat[0]), word(style.repeat[1])),
        _ => return None,
    })
}
