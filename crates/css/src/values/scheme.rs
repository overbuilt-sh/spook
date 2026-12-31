//! Light and dark: <https://drafts.csswg.org/css-color-adjust/>

use super::Color;
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// The value of `color-scheme`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColorScheme {
    /// The schemes as they were written, or `None` for `normal`.
    words: Option<Rc<str>>,
    light: bool,
    dark: bool,
    /// Whether the page supports light and dark, which counts where this is `normal`. It is inherited.
    page: [bool; 2],
}

impl ColorScheme {
    /// What an element has that says nothing, on a page that supports these schemes.
    pub fn of_page(&self) -> Self {
        Self { page: [self.light, self.dark], ..Self::default() }
    }

    /// The same on the page of another one.
    pub fn on_page_of(&self, other: &Self) -> Self {
        Self { page: other.page, ..self.clone() }
    }

    pub fn is_of_page(&self) -> bool {
        self.page != [false; 2]
    }

    pub fn parse(cursor: &mut Cursor) -> Option<Self> {
        let mut words: Vec<String> = Vec::new();
        cursor.skip_whitespace();
        while let Some(Token::Ident(word)) = cursor.peek() {
            let lower = word.to_ascii_lowercase();
            let is_known = matches!(lower.as_str(), "normal" | "light" | "dark" | "only");
            words.push(if is_known { lower } else { word.clone() });
            cursor.next();
            cursor.skip_whitespace();
        }
        let has = |name: &str| words.iter().any(|word| word == name);
        let (light, dark) = (has("light"), has("dark"));
        if words == ["normal"] {
            return Some(Self::default());
        }
        if let Some(at) = words.iter().position(|word| word == "only") {
            // It stands at either end, and is written last.
            if words.len() == 1 || (at > 0 && at + 1 < words.len()) {
                return None;
            }
            let only = words.remove(at);
            words.push(only);
        }
        let is_wrong = |word: &String| {
            ["normal", "default", "inherit", "initial", "unset", "revert", "revert-layer"]
                .iter()
                .any(|wrong| word.eq_ignore_ascii_case(wrong))
        };
        let once = words.iter().filter(|word| *word == "only").count() <= 1;
        (!words.is_empty() && once && !words.iter().any(is_wrong)).then(|| Self {
            words: Some(words.join(" ").into()),
            light,
            dark,
            page: [false; 2],
        })
    }

    pub fn text(&self) -> &str {
        self.words.as_deref().unwrap_or("normal")
    }

    /// Whether something with this value is dark, for a user who prefers that
    /// or not.
    pub fn is_dark(&self, prefers_dark: bool) -> bool {
        let [light, dark] = if self.words.is_some() { [self.light, self.dark] } else { self.page };
        dark && (prefers_dark || !light)
    }
}

/// The colors of the system that differ, in light and dark. Others that do not
/// have a name for a color of their own are in the list of all colors.
#[rustfmt::skip]
const SYSTEM: &[(&str, u32, u32)] = &[
    ("canvas", 0xffffff, 0x121212), ("canvastext", 0x000000, 0xffffff), ("linktext", 0x0000ee, 0x9e9eff),
    ("visitedtext", 0x551a8b, 0xd0adf0), ("activetext", 0xff0000, 0xff9e9e),
    ("buttonface", 0xefefef, 0x4a4a4a), ("buttontext", 0x000000, 0xffffff),
    ("buttonborder", 0x767676, 0x858585), ("field", 0xffffff, 0x2b2b2b), ("fieldtext", 0x000000, 0xffffff),
    ("highlighttext", 0x000000, 0xffffff), ("highlight", 0xb5d5ff, 0x3f638b),
    ("selecteditem", 0xb5d5ff, 0x3f638b), ("selecteditemtext", 0x000000, 0xffffff),
    ("graytext", 0x808080, 0x9a9a9a), ("accentcolor", 0x0075ff, 0x99c8ff),
    ("accentcolortext", 0xffffff, 0x000000),
];

fn system(token: &Token) -> Option<&'static (&'static str, u32, u32)> {
    let Token::Ident(word) = token else { return None };
    SYSTEM.iter().find(|(name, ..)| word.eq_ignore_ascii_case(name))
}

/// A system keyword used as the color itself, including in a background
/// shorthand. A keyword inside a gradient or color-mix is only an input.
pub(crate) fn uses_system_color(tokens: &[Token], dark: bool) -> bool {
    system_on_side(tokens, dark, 0)
}

fn system_on_side(tokens: &[Token], dark: bool, depth: usize) -> bool {
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        if system(token).is_some() {
            return true;
        }
        if let Token::Function(name) = token {
            let body = cursor.block(&Token::CloseParen);
            if depth < 16 && name.eq_ignore_ascii_case("light-dark") {
                let sides = body.split_commas();
                if let [light, of_dark] = sides[..] {
                    let side = if dark { of_dark } else { light };
                    if system_on_side(side.tokens(), dark, depth + 1) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// What is behind a page, and its text, unless it says something else.
pub fn canvas(dark: bool) -> [Color; 2] {
    if dark { [Color::rgb(0x12, 0x12, 0x12), Color::WHITE] } else { [Color::WHITE, Color::BLACK] }
}

/// Whether a value has colors that are not the same in light and dark. Other
/// properties can have names that look like colors.
pub fn has_two_sides(property: &str, tokens: &[Token]) -> bool {
    let has_colors = || {
        ["color", "background", "border", "outline", "shadow", "fill", "stroke", "filter", "mask", "rule"]
            .iter()
            .any(|part| property.contains(part))
            || matches!(property, "text-decoration" | "text-emphasis")
    };
    tokens.iter().any(|token| match token {
        Token::Function(name) => name.eq_ignore_ascii_case("light-dark"),
        token => system(token).is_some(),
    }) && has_colors()
}

/// Leaves only the colors for one of them.
pub fn one_side(tokens: &[Token], dark: bool) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    write_side(Cursor::new(tokens), dark, &mut out, 0);
    out
}

fn write_side(mut cursor: Cursor, dark: bool, out: &mut Vec<Token>, depth: usize) {
    while let Some(token) = cursor.next() {
        match token {
            Token::Function(name) if depth < 16 && name.eq_ignore_ascii_case("light-dark") => {
                let sides = cursor.block(&Token::CloseParen).split_commas();
                if let [light, of_dark] = sides[..] {
                    let mut side = if dark { of_dark } else { light };
                    side.trim();
                    match side.peek() {
                        // Neither a color nor a picture, although some places take the address of one.
                        Some(Token::String(_)) => out.push(Token::BadString),
                        _ => write_side(side, dark, out, depth + 1),
                    }
                }
            }
            token => out.push(match system(token) {
                Some((_, light, of_dark)) => {
                    let digits = format!("{:06x}", if dark { of_dark } else { light });
                    let is_id = !digits.starts_with(|c: char| c.is_ascii_digit());
                    Token::Hash(digits, is_id)
                }
                None => token.clone(),
            }),
        }
    }
}
