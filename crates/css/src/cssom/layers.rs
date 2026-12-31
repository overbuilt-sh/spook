//! Backgrounds, masks and positions as text.

use super::sums::coordinates;
use super::{image, length, list, two, value_text, write_tokens};
use crate::syntax::{Cursor, Token, tokenize};
use crate::values::LengthPercentage;
use crate::values::background::{
    Attachment, BackgroundSize, BackgroundStyle, BoxArea, Composite, LayerTokens, MaskMode, Repeat,
    layer_tokens,
};

/// The longhands of `mask`, in the order that they are kept in here.
pub const MASK_PARTS: [&str; 8] = [
    "mask-image",
    "mask-position",
    "mask-size",
    "mask-repeat",
    "mask-origin",
    "mask-clip",
    "mask-composite",
    "mask-mode",
];
const MASK_INITIAL: [&str; 8] =
    ["none", "0% 0%", "auto", "repeat", "border-box", "border-box", "add", "match-source"];
const POSITION: usize = 1;
const SIZE: usize = 2;
const ORIGIN: usize = 4;
const CLIP: usize = 5;

/// The words in a value, and the commas and slashes between them. What is in
/// parentheses belongs together.
pub fn pieces(value: &str) -> Vec<String> {
    pieces_of(&tokenize(value))
}

pub fn pieces_of(tokens: &[Token]) -> Vec<String> {
    let (mut found, mut depth, mut start) = (Vec::new(), 0, 0);
    let mut end = |from: usize, to: usize| {
        if from < to {
            found.push(write_tokens(&tokens[from..to]));
        }
    };
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Function(_) | Token::OpenParen => depth += 1,
            Token::CloseParen => depth -= 1,
            Token::Whitespace if depth == 0 => {
                end(start, at);
                start = at + 1;
            }
            Token::Comma | Token::Delim('/') if depth == 0 => {
                end(start, at);
                // As a word, a comma has no space after it.
                end(at, at + 1);
                start = at + 1;
            }
            _ => {}
        }
    }
    end(start, tokens.len());
    found
}

/// Writes each item of a list with commas.
pub fn each(value: &str, write: impl Fn(&[&str]) -> Option<String>) -> Option<String> {
    let pieces = pieces(value);
    let words: Vec<&str> = pieces.iter().map(String::as_str).collect();
    let items: Option<Vec<_>> = words.split(|word| *word == ",").map(write).collect();
    items.map(|items| items.join(", "))
}

/// Serialize validated positions directly from the normalized tokens.
/// A function is one component even when it contains commas or is followed
/// immediately by the next coordinate.
pub fn positions(tokens: &[Token], axis: bool) -> Option<String> {
    if let [Token::Ident(word)] = tokens
        && (crate::values::WIDE_KEYWORDS.contains(&word.as_str()) || matches!(&**word, "auto" | "normal"))
    {
        return Some(word.clone());
    }
    let mut cursor = Cursor::new(tokens);
    let mut out = String::new();
    let mut parts = [const { String::new() }; 4];
    while !cursor.is_empty() {
        let mut count = 0;
        while !cursor.is_empty() && !cursor.eat(&Token::Comma) {
            let before = cursor.tokens();
            let part = match cursor.next()? {
                Token::Whitespace => continue,
                Token::Number(0.0) => "0px".to_owned(),
                Token::Function(_) => {
                    cursor.block(&Token::CloseParen);
                    write_tokens(&before[..before.len() - cursor.tokens().len()])
                }
                token => write_tokens(std::slice::from_ref(token)),
            };
            *parts.get_mut(count)? = part;
            count += 1;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        if axis {
            out.push_str(&parts[..count].join(" "));
        } else {
            out.push_str(&position(&parts.each_ref().map(String::as_str)[..count])?);
        }
    }
    Some(out)
}

/// Specified positions are already horizontal first, with both axes present.
pub fn position_axis(value: &str, horizontal: bool) -> Option<String> {
    each(value, |words| {
        let split = match *words {
            [_, _] | [_, "top" | "bottom", _] => 1,
            [_, _, _] | [_, _, _, _] => 2,
            _ => return None,
        };
        let (x, y) = words.split_at(split);
        let axis = if horizontal { x } else { y };
        Some(axis.join(" "))
    })
}

fn layer_positions(layers: &[LayerTokens]) -> Option<String> {
    let mut out = String::new();
    for layer in layers {
        if !out.is_empty() {
            out.push_str(", ");
        }
        if layer.position.is_empty() {
            out.push_str("0% 0%");
        } else {
            out.push_str(&positions(layer.position, false)?);
        }
    }
    Some(out)
}

pub fn background_positions(value: &str) -> Option<String> {
    layer_positions(&layer_tokens(&tokenize(value))?)
}

/// A position can be removed from a background without losing its size,
/// images, clip, or the color on the last layer.
pub const BACKGROUND: [&str; 8] = [
    "background-position",
    "background-image",
    "background-size",
    "background-repeat",
    "background-attachment",
    "background-origin",
    "background-clip",
    "background-color",
];

pub fn split_background(value: &str) -> Option<[String; 8]> {
    let tokens = tokenize(value);
    let layers = layer_tokens(&tokens)?;
    let text = |tokens: &[Token], initial: &str| {
        if tokens.is_empty() { initial.to_owned() } else { write_tokens(tokens) }
    };
    Some([
        layer_positions(&layers)?,
        list(&layers, |layer| text(layer.image, "none")),
        list(&layers, |layer| text(layer.size, "auto")),
        list(&layers, |layer| text(layer.repeat, "repeat")),
        list(&layers, |layer| text(layer.attachment, "scroll")),
        list(&layers, |layer| {
            let is_area = |token: &Token| matches!(token, Token::Ident(word) if word.eq_ignore_ascii_case("border-area"));
            let with_border = layer.clip.iter().any(is_area);
            text(layer.origin, if with_border { "border-box" } else { "padding-box" })
        }),
        list(&layers, |layer| text(layer.clip, "border-box")),
        text(layers.last()?.color, "transparent"),
    ])
}

/// If one axis has both an edge and a distance, a bare distance on the
/// other needs an explicit edge to keep its meaning in the shorthand.
pub fn join_positions([x, y]: [String; 2]) -> Option<String> {
    let (x, y) = (items(&x), items(&y));
    if x.len() != y.len() {
        return None;
    }
    let mut out = String::new();
    for (x, y) in x.iter().zip(&y) {
        if !out.is_empty() {
            out.push_str(", ");
        }
        let across = x.starts_with("left ") || x.starts_with("right ");
        let down = y.starts_with("top ") || y.starts_with("bottom ");
        if down && !across && !matches!(x.as_str(), "left" | "right" | "center") {
            out.push_str("left ");
        }
        out.push_str(x);
        out.push(' ');
        if across && !down && !matches!(y.as_str(), "top" | "bottom" | "center") {
            out.push_str("top ");
        }
        out.push_str(y);
    }
    Some(out)
}

/// A position with the horizontal part first, and with both parts:
/// <https://drafts.csswg.org/css-values-4/#position-serialization>
pub fn position(words: &[&str]) -> Option<String> {
    let is_down = |word: &str| matches!(word, "top" | "bottom");
    let is_across = |word: &str| matches!(word, "left" | "right");
    let is_word = |word: &str| is_down(word) || is_across(word) || word == "center";
    Some(match *words {
        [one] if is_down(one) => format!("center {one}"),
        [one] => format!("{one} center"),
        [first, second] if is_down(first) || is_across(second) => format!("{second} {first}"),
        [first, second] => format!("{first} {second}"),
        [a, b, c] => {
            // One of the words has no distance after it.
            let (first, second) = if is_word(b) {
                (a.to_owned(), format!("{b} {c}"))
            } else {
                (format!("{a} {b}"), c.to_owned())
            };
            let is_swapped = is_down(a) || is_across(if is_word(b) { b } else { c });
            if is_swapped { format!("{second} {first}") } else { format!("{first} {second}") }
        }
        [a, b, c, d] if is_down(a) => format!("{c} {d} {a} {b}"),
        [a, b, c, d] => format!("{a} {b} {c} {d}"),
        _ => return None,
    })
}

/// How a picture repeats, in one word if there is one.
pub fn repeat(words: &[&str]) -> Option<String> {
    Some(match *words {
        ["repeat", "no-repeat"] => "repeat-x".to_owned(),
        ["no-repeat", "repeat"] => "repeat-y".to_owned(),
        [one] => one.to_owned(),
        [x, y] => two(x.to_owned(), y.to_owned()),
        _ => return None,
    })
}

pub fn size(words: &[&str]) -> Option<String> {
    Some(match *words {
        ["auto", "auto"] => "auto".to_owned(),
        [one @ ("auto" | "cover" | "contain")] => one.to_owned(),
        [one] => format!("{one} auto"),
        [x, y] => format!("{x} {y}"),
        _ => return None,
    })
}

/// What a longhand of layers looks like, as a script wrote it.
pub fn longhand(name: &str, text: &str) -> Option<String> {
    let name = name.strip_prefix("-webkit-").unwrap_or(name);
    if crate::values::WIDE_KEYWORDS.contains(&text) {
        return None;
    }
    match name {
        "mask-repeat" | "background-repeat" => each(text, repeat),
        "mask-size" | "background-size" => each(text, size),
        "background-clip" => each(text, |words| {
            Some(if *words == ["text", "border-area"] {
                "border-area text".to_owned()
            } else {
                words.join(" ")
            })
        }),
        "mask" => Some(join(&layers(text)?)),
        _ => None,
    }
}

type Layer = [String; 8];

/// Takes a valid `mask` apart.
fn layers(value: &str) -> Option<Vec<Layer>> {
    let pieces = pieces(value);
    pieces.split(|piece| piece == ",").map(layer).collect()
}

fn layer(words: &[String]) -> Option<Layer> {
    let fits = |part: usize, word: &str| value_text(MASK_PARTS[part], word).is_some();
    let mut found: [Vec<&str>; 8] = Default::default();
    let mut words = words.iter().map(String::as_str).peekable();
    while let Some(word) = words.next() {
        if word == "/" {
            found[SIZE].extend(words.next());
            let is_size = |word: &&str| !matches!(*word, "cover" | "contain") && fits(SIZE, word);
            if !matches!(found[SIZE][..], ["cover" | "contain"]) {
                found[SIZE].extend(words.next_if(is_size));
            }
            continue;
        }
        let part = [0, 3, ORIGIN, CLIP, 6, 7].into_iter().find(|part| fits(*part, word)).unwrap_or(POSITION);
        found[if part == CLIP { ORIGIN } else { part }].push(word);
    }
    let boxes = std::mem::take(&mut found[ORIGIN]);
    let only_clips = |area: &str| matches!(area, "no-clip" | "text");
    let boxes = match boxes[..] {
        [] => ["border-box"; 2],
        [one] if only_clips(one) => ["border-box", one],
        [one] => [one; 2],
        [first, second, ..] if only_clips(first) => [second, first],
        [first, second, ..] => [first, second],
    };
    let mut layer = MASK_INITIAL.map(str::to_owned);
    for (part, words) in found.iter().enumerate().filter(|(_, words)| !words.is_empty()) {
        layer[part] = match part {
            POSITION => position(words)?,
            SIZE => size(words)?,
            3 => repeat(words)?,
            _ => words.join(" "),
        };
    }
    [layer[ORIGIN], layer[CLIP]] = boxes.map(str::to_owned);
    Some(layer)
}

/// The shortest `mask` that has these layers.
fn join(layers: &[Layer]) -> String {
    let write = |layer: &Layer| {
        let is_set = |part: usize| layer[part] != MASK_INITIAL[part];
        let mut words = Vec::new();
        if is_set(0) {
            words.push(layer[0].clone());
        }
        if is_set(SIZE) {
            words.push(format!("{} / {}", layer[POSITION], layer[SIZE]));
        } else if is_set(POSITION) {
            words.push(layer[POSITION].clone());
        }
        if is_set(3) {
            words.push(layer[3].clone());
        }
        let (origin, clip) = (&layer[ORIGIN], &layer[CLIP]);
        if origin != clip && (is_set(ORIGIN) || clip != "no-clip" && clip != "text") {
            words.extend([origin.clone(), clip.clone()]);
        } else if is_set(CLIP) {
            words.push(clip.clone());
        }
        words.extend([6, 7].into_iter().filter(|part| is_set(*part)).map(|part| layer[part].clone()));
        if words.is_empty() { "none".to_owned() } else { words.join(" ") }
    };
    layers.iter().map(write).collect::<Vec<_>>().join(", ")
}

/// One longhand of a `mask`.
pub fn mask_part(mask: &str, part: usize) -> Option<String> {
    let layers = layers(mask)?;
    Some(layers.iter().map(|layer| layer[part].as_str()).collect::<Vec<_>>().join(", "))
}

/// The `mask` that has these longhands. `None` if there is none.
pub fn mask(parts: &[String]) -> Option<String> {
    let lists: Vec<Vec<String>> = parts.iter().map(|part| items(part)).collect();
    let count = lists.first()?.len();
    if lists.len() != MASK_PARTS.len() || lists.iter().any(|list| list.len() != count) {
        return None;
    }
    let layer = |at: usize| std::array::from_fn(|part| lists[part][at].clone());
    Some(join(&(0..count).map(layer).collect::<Vec<Layer>>()))
}

fn items(value: &str) -> Vec<String> {
    let pieces = pieces(value);
    pieces.split(|piece| piece == ",").map(|words| words.join(" ")).collect()
}

/// The computed value of a property of layers, by the end of its name.
pub fn computed(style: &BackgroundStyle, part: &str) -> Option<String> {
    Some(match part {
        "image" => list(&style.images, image),
        "position-x" => coordinates(style.x.iter().map(|x| [x]))?,
        "position-y" => coordinates(style.y.iter().map(|y| [y]))?,
        // No shorthand can reproduce two lists of different lengths.
        "position" if style.x.len() != style.y.len() => return None,
        "position" => coordinates(style.x.iter().zip(&style.y).map(|(x, y)| [x, y]))?,
        "size" => list(&style.sizes, |size| match size {
            BackgroundSize::Cover => "cover".to_owned(),
            BackgroundSize::Contain => "contain".to_owned(),
            BackgroundSize::Sizes([None, None]) => "auto".to_owned(),
            BackgroundSize::Sizes(sizes) => {
                let side = |side: &Option<_>| side.as_ref().map_or_else(|| "auto".to_owned(), positive);
                format!("{} {}", side(&sizes[0]), side(&sizes[1]))
            }
        }),
        "repeat" => list(&style.repeats, |repeat| match repeat {
            [Repeat::Repeat, Repeat::No] => "repeat-x".to_owned(),
            [Repeat::No, Repeat::Repeat] => "repeat-y".to_owned(),
            both => {
                let [x, y] = both.map(|repeat| match repeat {
                    Repeat::Repeat => "repeat",
                    Repeat::No => "no-repeat",
                    Repeat::Space => "space",
                    Repeat::Round => "round",
                });
                two(x.to_owned(), y.to_owned())
            }
        }),
        "attachment" => list(&style.attachments, |attachment| {
            (match attachment {
                Attachment::Scroll => "scroll",
                Attachment::Local => "local",
                Attachment::Fixed => "fixed",
            })
            .to_owned()
        }),
        "origin" => list(&style.origins, |area| area_name(*area).to_owned()),
        "clip" => list(&style.clips, |area| area_name(*area).to_owned()),
        "blend-mode" => list(&style.blends, |mode| mode.name().to_owned()),
        "mode" => list(&style.modes, |mode| {
            (match mode {
                MaskMode::MatchSource => "match-source",
                MaskMode::Alpha => "alpha",
                MaskMode::Luminance => "luminance",
            })
            .to_owned()
        }),
        "composite" => list(&style.composites, |composite| {
            (match composite {
                Composite::Add => "add",
                Composite::Subtract => "subtract",
                Composite::Intersect => "intersect",
                Composite::Exclude => "exclude",
            })
            .to_owned()
        }),
        _ => return None,
    })
}

/// The computed value of `mask`.
pub fn computed_mask(style: &BackgroundStyle) -> Option<String> {
    let part = |name: &str| computed(style, name.trim_start_matches("mask-"));
    let parts: Option<Vec<String>> = MASK_PARTS.iter().map(|name| part(name)).collect();
    let count = style.images.len().max(1);
    let repeated = |part: String| {
        let items = items(&part);
        items.iter().cycle().take(count).cloned().collect::<Vec<_>>().join(", ")
    };
    mask(&parts?.into_iter().map(repeated).collect::<Vec<_>>())
}

/// A length that cannot be negative, whatever `calc()` makes of it.
pub fn positive(value: &LengthPercentage) -> String {
    match value {
        LengthPercentage::Px(n) if *n < 0.0 => "0px".to_owned(),
        value => length(value),
    }
}

fn area_name(area: BoxArea) -> &'static str {
    match area {
        BoxArea::Border => "border-box",
        BoxArea::Padding => "padding-box",
        BoxArea::Content => "content-box",
        BoxArea::Fill => "fill-box",
        BoxArea::Stroke => "stroke-box",
        BoxArea::View => "view-box",
        BoxArea::Text => "text",
        BoxArea::BorderArea => "border-area",
        BoxArea::BorderAreaText => "border-area text",
        BoxArea::All => "no-clip",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_have_two_parts() {
        let is =
            |from: &str, to: &str| assert_eq!(value_text("background-position", from).as_deref(), Some(to));
        is("top", "center top");
        assert_eq!(value_text("mask-position", "initial").as_deref(), Some("initial"));
        is("10%, center left", "10% center, left center");
        is("bottom 10% right 20%", "right 20% bottom 10%");
        is("bottom right 19%", "right 19% bottom");
        is("top 15px center", "center top 15px");
        is("center right 7%", "right 7% center");
        is("left 10px center", "left 10px center");
    }

    #[test]
    fn masks_are_taken_apart() {
        let is = |from: &str, to: &str| assert_eq!(value_text("mask", from).as_deref(), Some(to));
        is("none left top / auto auto", "left top");
        is("border-box no-clip", "no-clip");
        is("alpha none, url(a) 1px/2px repeat no-repeat", "alpha, url(\"a\") 1px center / 2px auto repeat-x");
        is(
            "intersect no-clip space round 1px 2px / contain stroke-box linear-gradient(red, blue) luminance",
            "linear-gradient(red, blue) 1px 2px / contain space round stroke-box no-clip intersect luminance",
        );
    }
}
