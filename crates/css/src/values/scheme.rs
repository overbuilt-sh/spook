//! Light and dark: <https://drafts.csswg.org/css-color-adjust/>

use super::Color;
use super::color_space::AnyColor;
use crate::cssom::write_tokens;
use crate::syntax::{Cursor, Token, tokenize};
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
    ("accentcolortext", 0xffffff, 0x000000), ("-webkit-focus-ring-color", 0x0075ff, 0x99c8ff),
    // Old names, which stand for others.
    ("activeborder", 0x767676, 0x858585), ("activecaption", 0xffffff, 0x121212),
    ("appworkspace", 0xffffff, 0x121212), ("background", 0xffffff, 0x121212),
    ("buttonhighlight", 0xefefef, 0x4a4a4a), ("buttonshadow", 0xefefef, 0x4a4a4a),
    ("captiontext", 0x000000, 0xffffff), ("inactiveborder", 0x767676, 0x858585),
    ("inactivecaption", 0xffffff, 0x121212), ("inactivecaptiontext", 0x808080, 0x9a9a9a),
    ("infobackground", 0xffffff, 0x121212), ("infotext", 0x000000, 0xffffff), ("menu", 0xffffff, 0x121212),
    ("menutext", 0x000000, 0xffffff), ("scrollbar", 0xffffff, 0x121212),
    ("threeddarkshadow", 0x767676, 0x858585), ("threedface", 0xefefef, 0x4a4a4a),
    ("threedhighlight", 0x767676, 0x858585), ("threedlightshadow", 0x767676, 0x858585),
    ("threedshadow", 0x767676, 0x858585), ("window", 0xffffff, 0x121212),
    ("windowframe", 0x767676, 0x858585), ("windowtext", 0x000000, 0xffffff),
    ("-webkit-link", 0x0000ee, 0x9e9eff), ("-webkit-activelink", 0xff0000, 0xff9e9e),
    ("-webkit-text", 0x000000, 0xffffff),
];

/// What the colors of the system go by in an element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Sides {
    pub dark: bool,
    /// Its `accent-color`, unless that is `auto`.
    pub accent: Option<Color>,
}

impl Sides {
    /// A color of the system, if a token is one.
    fn color(self, token: &Token) -> Option<Color> {
        let (name, light, of_dark) = system(token)?;
        Some(match (self.accent, *name) {
            (Some(accent), "accentcolor") => accent,
            (Some(accent), "accentcolortext") => AnyColor::from(accent).contrasting(),
            _ => {
                let [_, r, g, b] = if self.dark { of_dark } else { light }.to_be_bytes();
                Color::rgb(r, g, b)
            }
        })
    }
}

/// Whether a value has a color that goes by `accent-color`.
pub(crate) fn uses_accent(tokens: &[Token]) -> bool {
    tokens.iter().any(|token| system(token).is_some_and(|(name, ..)| name.starts_with("accentcolor")))
}

/// The text of a color with this accent in place of its names.
pub fn with_accent(text: &str, accent: Color) -> String {
    write_tokens(&one_side(&tokenize(text), Sides { dark: false, accent: Some(accent) }))
}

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
    let is_two_sided =
        |token: &Token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("light-dark"));
    // These have pictures, but other words in them can be the names of colors.
    if property.starts_with("list-style") || matches!(property, "content" | "cursor") {
        return tokens.iter().any(is_two_sided);
    }
    tokens.iter().any(|token| is_two_sided(token) || system(token).is_some()) && has_colors()
}

/// Leaves only the colors for one of them.
pub fn one_side(tokens: &[Token], sides: Sides) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    write_side(Cursor::new(tokens), sides, &mut out, 0);
    out
}

fn write_side(mut cursor: Cursor, sides: Sides, out: &mut Vec<Token>, depth: usize) {
    while let Some(token) = cursor.next() {
        match token {
            Token::Function(name) if depth < 16 && name.eq_ignore_ascii_case("light-dark") => {
                let both = cursor.block(&Token::CloseParen).split_commas();
                if let [light, of_dark] = both[..] {
                    let mut side = if sides.dark { of_dark } else { light };
                    side.trim();
                    match side.peek() {
                        // Neither a color nor a picture, although some places take the address of one.
                        Some(Token::String(_)) => out.push(Token::BadString),
                        // A picture that shows nothing, which is not the same as none:
                        // <https://drafts.csswg.org/css-color-5/#light-dark>
                        Some(Token::Ident(word))
                            if side.tokens().len() == 1 && word.eq_ignore_ascii_case("none") =>
                        {
                            out.push(Token::Function("image".to_owned()));
                            out.push(Token::Ident("transparent".to_owned()));
                            out.push(Token::CloseParen);
                        }
                        _ => write_side(side, sides, out, depth + 1),
                    }
                }
            }
            token => out.push(match sides.color(token) {
                Some(Color { r, g, b, a }) => {
                    let mut digits = format!("{r:02x}{g:02x}{b:02x}");
                    if a < 255 {
                        digits += &format!("{a:02x}");
                    }
                    let is_id = !digits.starts_with(|c: char| c.is_ascii_digit());
                    Token::Hash(digits, is_id)
                }
                None => token.clone(),
            }),
        }
    }
}
