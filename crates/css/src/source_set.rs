//! Choosing one of several pictures by how large it is shown:
//! <https://html.spec.whatwg.org/multipage/images.html#srcset-attributes>

use crate::cascade::Viewport;
use crate::cssom::media_matches;
use crate::syntax::{Cursor, MediaQueryList, Token, eat_word, tokenize};
use crate::values::{Length, length_in};
use spook_dom::{Document, Element, NodeId};

/// What an address in a `srcset` says about its picture.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Descriptor {
    /// How many of its pixels are as wide as one of CSS.
    Density(f64),
    /// How many pixels wide it is.
    Width(f64),
}

/// The picture to show, and how many of its pixels are as wide as one of CSS.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceChoice {
    pub address: String,
    pub density: f64,
}

/// The kinds of pictures that we can show.
const PICTURES: [&str; 10] =
    ["png", "apng", "jpeg", "jpg", "gif", "webp", "svg+xml", "bmp", "x-icon", "vnd.microsoft.icon"];

/// Whether a type of file is a picture that we can show.
pub fn is_picture_type(kind: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    kind.strip_prefix("image/").is_some_and(|kind| PICTURES.contains(&kind))
}

/// The `<source>` that an `<img>` takes its picture from, if it is not its own.
pub(crate) fn source_of(document: &Document, image: NodeId, viewport: Viewport) -> Option<&Element> {
    let is_picture = |id: &NodeId| document.element(*id).is_some_and(|e| e.is_html("picture"));
    let picture = document.parent(image).filter(is_picture)?;
    let before = document.children(picture).take_while(|id| *id != image);
    before.filter_map(|id| document.element(id)).filter(|e| e.is_html("source")).find(|source| {
        source.attr("srcset").is_some_and(|set| !parse(set).is_empty())
            && source.attr("media").is_none_or(|media| media_matches(media, viewport))
            && source.attr("type").is_none_or(|kind| kind.trim().is_empty() || is_picture_type(kind))
    })
}

/// The best picture of a `srcset` and a `src` for a screen that has `ratio`
/// pixels for one of CSS.
pub fn choose_source(
    set: &str,
    sizes: &str,
    fallback: Option<&str>,
    viewport: Viewport,
    ratio: f64,
) -> Option<SourceChoice> {
    choose_source_with_width(set, sizes, fallback, viewport, ratio, None)
}

/// Resolve `auto` in list order when the image has a rendered width.
pub fn choose_source_with_width(
    set: &str,
    sizes: &str,
    fallback: Option<&str>,
    viewport: Viewport,
    ratio: f64,
    auto: Option<f64>,
) -> Option<SourceChoice> {
    let found = parse(set);
    let has_widths = found.iter().any(|(_, descriptor)| matches!(descriptor, Descriptor::Width(_)));
    let size = if has_widths { source_size(sizes, viewport, auto) } else { 0.0 };
    let mut choices: Vec<SourceChoice> = Vec::with_capacity(found.len() + 1);
    let mut add = |address: &str, density: f64| {
        if choices.iter().all(|known| known.density != density) {
            choices.push(SourceChoice { address: address.to_owned(), density });
        }
    };
    for (address, descriptor) in found {
        add(
            address,
            match descriptor {
                Descriptor::Density(density) => density,
                Descriptor::Width(width) => width / size,
            },
        );
    }
    if let Some(fallback) = fallback.filter(|address| !address.trim().is_empty() && !has_widths) {
        add(fallback, 1.0);
    }
    let sharp = choices.iter().filter(|choice| choice.density >= ratio);
    let best = sharp.min_by(|a, b| a.density.total_cmp(&b.density));
    best.or_else(|| choices.iter().max_by(|a, b| a.density.total_cmp(&b.density))).cloned()
}

/// <https://html.spec.whatwg.org/multipage/images.html#parse-a-srcset-attribute>
fn parse(set: &str) -> Vec<(&str, Descriptor)> {
    let mut found = Vec::new();
    let mut rest = set;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            return found;
        }
        let end = rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len());
        let (address, after) = rest.split_at(end);
        let plain = address.trim_end_matches(',');
        if plain.len() < address.len() {
            found.push((plain, Descriptor::Density(1.0)));
            rest = after;
            continue;
        }
        let mut depth = 0;
        let end = after.find(|c| {
            match c {
                '(' => depth = 1,
                ')' => depth = 0,
                _ => {}
            }
            c == ',' && depth == 0
        });
        let (descriptors, after) = after.split_at(end.unwrap_or(after.len()));
        rest = after;
        found.extend(descriptor(descriptors).map(|descriptor| (address, descriptor)));
    }
}

fn descriptor(text: &str) -> Option<Descriptor> {
    let (mut width, mut density, mut height) = (None, None, None);
    for word in text.split_ascii_whitespace() {
        let whole = |digits: &str| {
            let is_whole = digits.bytes().all(|b| b.is_ascii_digit());
            digits.parse::<f64>().ok().filter(|number| is_whole && *number > 0.0)
        };
        let (place, number) = match (word.strip_suffix('w'), word.strip_suffix('x'), word.strip_suffix('h')) {
            (Some(digits), ..) if density.is_none() => (&mut width, whole(digits)?),
            (_, Some(digits), _) if width.is_none() && height.is_none() => (&mut density, float(digits)?),
            (.., Some(digits)) if density.is_none() => (&mut height, whole(digits)?),
            _ => return None,
        };
        if place.replace(number).is_some() {
            return None;
        }
    }
    match (width, density, height) {
        (Some(width), None, _) => Some(Descriptor::Width(width)),
        (None, density, None) => Some(Descriptor::Density(density.unwrap_or(1.0))),
        _ => None,
    }
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-floating-point-number>
fn float(digits: &str) -> Option<f64> {
    let is_usual = digits.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.')
        && digits.ends_with(|c: char| c.is_ascii_digit())
        && digits.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
    digits.parse().ok().filter(|number: &f64| is_usual && *number >= 0.0 && number.is_finite())
}

/// How wide a picture will be, in pixels of CSS:
/// <https://html.spec.whatwg.org/multipage/images.html#parse-a-sizes-attribute>
fn source_size(sizes: &str, viewport: Viewport, auto: Option<f64>) -> f64 {
    let whole = f64::from(viewport.width);
    if sizes.trim().is_empty() {
        return whole;
    }
    let tokens = tokenize(sizes);
    let size = |mut part: Cursor| {
        part.trim();
        let start = last_value(part.tokens());
        let (condition, value) = part.tokens().split_at(start);
        let is_function = matches!(value.first(), Some(Token::Function(_)));
        let mut value = Cursor::new(value);
        let size = if eat_word(&mut value, "auto") {
            auto? as f32
        } else {
            let length = Length::without_percentages(&mut value)?;
            if length.has_anchor() {
                return None;
            }
            length_in(&length, [viewport.width, viewport.height])
        };
        let size = match size {
            size if !size.is_finite() => return None,
            size if is_function => size.max(0.0),
            size => size,
        };
        let mut condition = Cursor::new(condition);
        condition.trim();
        let mut start = condition;
        eat_word(&mut start, "not");
        start.skip_whitespace();
        // Kinds of media are not allowed here.
        let is_condition =
            matches!(start.peek(), Some(Token::OpenParen | Token::Function(_))) || condition.is_empty();
        let is_condition = is_condition && is_balanced(condition.tokens());
        let matches = || condition.is_empty() || MediaQueryList::parse(condition).matches(viewport);
        (value.is_empty() && size >= 0.0 && is_condition && matches()).then_some(f64::from(size))
    };
    Cursor::new(&tokens).split_commas().into_iter().find_map(size).unwrap_or(whole)
}

/// Whether every bracket is closed by one of its kind.
fn is_balanced(tokens: &[Token]) -> bool {
    let mut open = Vec::new();
    let is_right = |token: &Token| {
        match token {
            Token::Function(_) | Token::OpenParen => open.push(Token::CloseParen),
            Token::OpenSquare => open.push(Token::CloseSquare),
            Token::OpenCurly => open.push(Token::CloseCurly),
            Token::CloseParen | Token::CloseSquare | Token::CloseCurly => {
                return open.pop().as_ref() == Some(token);
            }
            _ => {}
        }
        true
    };
    tokens.iter().all(is_right) && open.is_empty()
}

/// Where the last value starts, which may be a function.
fn last_value(tokens: &[Token]) -> usize {
    let (mut depth, mut start) = (0, 0);
    for (at, token) in tokens.iter().enumerate() {
        if depth == 0 && *token != Token::Whitespace {
            start = at;
        }
        match token {
            Token::CloseParen | Token::CloseSquare | Token::CloseCurly => depth -= 1,
            Token::Function(_) | Token::OpenParen | Token::OpenSquare | Token::OpenCurly => depth += 1,
            _ => {}
        }
        depth = depth.max(0);
    }
    start
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Viewport = Viewport::screen(800.0, 600.0);

    fn choose(set: &str, sizes: &str, ratio: f64) -> String {
        let choice = choose_source(set, sizes, Some("src"), VIEW, ratio);
        choice.map_or(String::new(), |choice| format!("{} {}", choice.address, choice.density))
    }

    #[test]
    fn the_sharpest_that_is_needed_is_chosen() {
        let set = "a 1.5x, b 2x, c 3x";
        assert_eq!(
            [1.0, 1.2, 2.0, 5.0].map(|ratio| choose(set, "", ratio)),
            ["src 1", "a 1.5", "b 2", "c 3"]
        );
        let widths = "a 400w, b 800w 600h,c 1600w";
        assert_eq!([1.0, 2.0, 9.0].map(|ratio| choose(widths, "", ratio)), ["b 1", "c 2", "c 2"]);
        assert_eq!(choose(widths, "(min-width: 900px) 10px, calc(50vw + 0px)", 1.0), "a 1");
        assert_eq!(choose("", "", 2.0), "src 1");
        assert_eq!(choose("a, b 1x", "", 1.0), "a 1");
    }

    #[test]
    fn sets_are_read_as_specified() {
        let addresses = |set| parse(set).into_iter().map(|(address, _)| address).collect::<Vec<_>>();
        assert_eq!(addresses(",a, data:,x 2x ,b,"), ["a", "data:,x", "b"]);
        assert_eq!(addresses("a 1w 1x, b 1h, c 1x 1x, d -1x, e 0w, f +1x, g 1.x, h 1q, i (,) , j"), ["j"]);
        assert_eq!(parse("a 1e1x 	"), [("a", Descriptor::Density(10.0))]);
    }

    #[test]
    fn sizes_resolve_calculated_media_limits_in_the_current_view() {
        let tokens = tokenize("(min-width: calc(50vw + 150px))");
        let query = MediaQueryList::parse(Cursor::new(&tokens));
        assert!(!query.matches(Viewport::screen(299.0, 200.0)));
        assert!(query.matches(Viewport::screen(300.0, 200.0)));
        assert!(!query.matches(Viewport::screen(200.0, 200.0)));

        let sizes = "(calc(100vh + 100px) < width <= 150vh) calc(50vw - 20px), 100px";
        assert_eq!(source_size(sizes, VIEW, None), 380.0);
        assert_eq!(source_size(sizes, Viewport::screen(800.0, 700.0), None), 100.0);
        assert_eq!(source_size(sizes, Viewport::screen(800.0, 500.0), None), 100.0);
        assert_eq!(source_size("calc(50% + 20px), 80px", VIEW, None), 80.0);
        assert_eq!(source_size("(min-width: calc(10% + 1px)) 40px, 80px", VIEW, None), 80.0);
    }

    #[test]
    fn responsive_math_resolves_each_bound_in_the_current_view() {
        let sizes = "clamp(10em, min(50vw, 50vh + 2rem), max(20rem, 25vw))";
        for (width, height, expected) in
            [(200.0, 600.0, 160.0), (800.0, 400.0, 232.0), (800.0, 600.0, 320.0), (1600.0, 900.0, 400.0)]
        {
            assert_eq!(source_size(sizes, Viewport::screen(width, height), None), expected);
        }
        assert_eq!(choose("small 300w, medium 320w, large 640w", sizes, 1.0), "medium 1");
        assert_eq!(source_size("clamp(30em, 50vw, 10rem)", VIEW, None), 480.0);
        assert_eq!(source_size("min(10em, infinity * 1px)", VIEW, None), 160.0);
    }

    #[test]
    fn invalid_math_branches_skip_the_whole_source_size() {
        for invalid in [
            "min(25vw, 0px / 0)",
            "max(0em / 0, 25vh)",
            "clamp(1rem, min(20vw, 0vh / 0), 30em)",
            "clamp(1rem, 20vw, NaN * 1px)",
            "calc(max(2, 0 / 0) * 1em)",
            "calc(min(NaN, 2) * 1vw)",
            "min(10vw, 20%)",
            "max(1em, 2)",
            "clamp(1rem, 50vw, bogus(2px))",
            "clamp(1rem, 50vw)",
            "min(1em,, 20vh)",
        ] {
            let sizes = format!("(width >= 400px) {invalid}, max(10rem, 50vh)");
            assert_eq!(source_size(&sizes, VIEW, None), 300.0, "{invalid}");
            assert_eq!(source_size(invalid, VIEW, None), 800.0, "{invalid}");
        }
    }

    #[test]
    fn sizes_depend_on_the_view() {
        let of = |sizes| source_size(sizes, VIEW, None);
        let sizes = "(width < 500px) 100px, auto, 50vw";
        assert_eq!(source_size(sizes, VIEW, Some(120.0)), 120.0);
        assert_eq!(of(sizes), 400.0);
        assert_eq!([of(""), of("50vw"), of("2em"), of("min(-9px, 10vh)")], [800.0, 400.0, 32.0, 0.0]);
        assert_eq!(of("(width < 800px) 1px, not (width: 1px) 2px, 3px"), 2.0);
        assert_eq!(
            of(
                "auto, calc(0px / 0), calc(-1px / 0), not print 1px, (]) 1px, screen 1px, -1px, 50%, 1px 2px, 1, 4px"
            ),
            4.0
        );
        assert_eq!(of("((width) or (x)) 1px, 2px"), 1.0);
        assert_eq!([of("x"), of("(width) min(5px, 9px")], [800.0, 5.0]);
    }
}
