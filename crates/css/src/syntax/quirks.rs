//! What style sheets may leave out in pages without a doctype.

use super::tokenizer::{Token, tokenize_with_starts};
use std::borrow::Cow;

/// <https://quirks.spec.whatwg.org/#the-unitless-length-quirk>
const LENGTHS: &[&str] = &[
    "background-position",
    "border-bottom-width",
    "border-left-width",
    "border-right-width",
    "border-spacing",
    "border-top-width",
    "border-width",
    "bottom",
    "clip",
    "font-size",
    "height",
    "left",
    "letter-spacing",
    "margin",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "padding",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "right",
    "text-indent",
    "top",
    "vertical-align",
    "width",
    "word-spacing",
];

/// <https://quirks.spec.whatwg.org/#the-hashless-hex-color-quirk>
const COLORS: &[&str] = &[
    "background-color",
    "border-bottom-color",
    "border-color",
    "border-left-color",
    "border-right-color",
    "border-top-color",
    "color",
];

/// Adds the units of lengths and the `#` of colors to a style sheet or
/// declarations of a page in quirks mode, where a few properties need neither.
pub fn without_quirks(css: &str) -> Cow<'_, str> {
    let (tokens, starts) = tokenize_with_starts(css);
    let mut reader = Reader { css, tokens: &tokens, starts: &starts, edits: Vec::new() };
    let mut at = 0;
    // Whether a declaration can start here.
    let mut is_start = true;
    while let Some(token) = tokens.get(at) {
        at += 1;
        match token {
            Token::Whitespace | Token::HtmlComment => {}
            // Queries have the names of properties as well.
            Token::AtKeyword(name) if !name.eq_ignore_ascii_case("supports") => {
                at = reader.end(at, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
            }
            Token::Ident(name) if is_start => {
                let colon = at + usize::from(tokens.get(at) == Some(&Token::Whitespace));
                if tokens.get(colon) == Some(&Token::Colon) {
                    at = reader.declaration(&name.to_ascii_lowercase(), colon + 1);
                }
                is_start = false;
            }
            Token::OpenCurly | Token::CloseCurly | Token::Semicolon | Token::OpenParen => is_start = true,
            _ => is_start = false,
        }
    }
    reader.edited()
}

/// The same for the value of one property.
pub fn value_without_quirks<'a>(name: &str, value: &'a str) -> Cow<'a, str> {
    let (tokens, starts) = tokenize_with_starts(value);
    let mut reader = Reader { css: value, tokens: &tokens, starts: &starts, edits: Vec::new() };
    reader.value(name, 0, tokens.len());
    reader.edited()
}

struct Reader<'a, 'b> {
    css: &'a str,
    tokens: &'b [Token],
    starts: &'b [usize],
    /// Which bytes become what.
    edits: Vec<(usize, usize, String)>,
}

impl<'a> Reader<'a, '_> {
    /// The first token from `at` that stops it and is in no bracket since then.
    fn end(&self, at: usize, stops: impl Fn(&Token) -> bool) -> usize {
        let mut depth = 0_usize;
        for (index, token) in self.tokens.iter().enumerate().skip(at) {
            if depth == 0 && stops(token) {
                return index;
            }
            match token {
                Token::Function(_) | Token::OpenParen | Token::OpenSquare | Token::OpenCurly => depth += 1,
                Token::CloseParen | Token::CloseSquare | Token::CloseCurly => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        self.tokens.len()
    }

    /// Reads what comes after the colon, and returns where to go on.
    fn declaration(&mut self, name: &str, start: usize) -> usize {
        let is_custom = name.starts_with("--");
        if !is_custom && !LENGTHS.contains(&name) && !COLORS.contains(&name) {
            return start;
        }
        let end = self.end(start, |token| match token {
            Token::Semicolon | Token::CloseCurly | Token::CloseParen => true,
            Token::OpenCurly => !is_custom,
            _ => false,
        });
        // Otherwise this was a selector.
        if self.tokens.get(end) != Some(&Token::OpenCurly) {
            self.value(name, start, end);
        }
        end
    }

    fn value(&mut self, name: &str, start: usize, end: usize) {
        let (has_lengths, has_colors) = (LENGTHS.contains(&name), COLORS.contains(&name));
        if !has_lengths && !has_colors {
            return;
        }
        // What these stand for is only known later.
        let is_open = |token: &Token| match token {
            Token::Function(name) => {
                name.starts_with("--")
                    || ["var", "env", "attr", "if", "inherit"]
                        .iter()
                        .any(|own| name.eq_ignore_ascii_case(own))
            }
            _ => false,
        };
        if self.tokens[start..end].iter().any(is_open) {
            return;
        }
        let tokens = self.tokens;
        let (mut depth, mut in_rect) = (0_usize, false);
        for (index, token) in tokens.iter().enumerate().take(end).skip(start) {
            match token {
                Token::Function(function) => {
                    in_rect = depth == 0 && name == "clip" && function.eq_ignore_ascii_case("rect");
                    depth += 1;
                }
                Token::OpenParen | Token::OpenSquare | Token::OpenCurly => depth += 1,
                Token::CloseParen | Token::CloseSquare | Token::CloseCurly => depth = depth.saturating_sub(1),
                Token::Number(n) if has_lengths && (depth == 0 || depth == 1 && in_rect) => {
                    if *n != 0.0 {
                        let text = format!("{}px", self.text(index));
                        self.replace(index, text);
                    }
                }
                token if has_colors && depth == 0 => {
                    if let Some(color) = color(token, self.text(index)) {
                        self.replace(index, color);
                    }
                }
                _ => {}
            }
        }
    }

    /// How a token is written, without comments after it.
    fn text(&self, index: usize) -> &'a str {
        let end = self.starts.get(index + 1).copied().unwrap_or(self.css.len());
        let text = &self.css[self.starts[index]..end];
        text.split_once("/*").map_or(text, |(text, _)| text)
    }

    fn replace(&mut self, index: usize, mut text: String) {
        let start = self.starts[index];
        let end = start + self.text(index).len();
        // It must not become one with what follows.
        if self.css[end..].starts_with(|c: char| !c.is_ascii_whitespace() && !";,!/)}".contains(c)) {
            text.push(' ');
        }
        self.edits.push((start, end, text));
    }

    fn edited(self) -> Cow<'a, str> {
        if self.edits.is_empty() {
            return self.css.into();
        }
        let mut edited = String::with_capacity(self.css.len() + 2 * self.edits.len());
        let mut last = 0;
        for (start, end, text) in self.edits {
            edited.push_str(&self.css[last..start]);
            edited.push_str(&text);
            last = end;
        }
        edited.push_str(&self.css[last..]);
        edited.into()
    }
}

/// The color that a token without a `#` stands for. `text` is how it is written.
fn color(token: &Token, text: &str) -> Option<String> {
    let digits = match token {
        Token::Ident(name) if matches!(name.len(), 3 | 6) => name.clone(),
        Token::Number(_) | Token::Dimension(..) => {
            let text = text.strip_prefix('+').unwrap_or(text);
            let count = text.bytes().take_while(u8::is_ascii_digit).count();
            let (whole, rest) = text.split_at(count);
            let mut after = rest.bytes();
            // Neither fractions nor exponents.
            let is_whole = match after.next() {
                Some(b'.') => false,
                Some(b'e' | b'E') => !after.next().is_some_and(|b| b.is_ascii_digit() || b"+-".contains(&b)),
                _ => true,
            };
            if whole.is_empty() || !is_whole {
                return None;
            }
            let unit = if let Token::Dimension(_, unit) = token { unit.as_str() } else { "" };
            let digits = [whole.trim_start_matches('0'), unit].concat();
            format!("{digits:0>6}")
        }
        _ => return None,
    };
    let is_color = matches!(digits.len(), 3 | 6) && digits.bytes().all(|b| b.is_ascii_hexdigit());
    is_color.then(|| format!("#{digits}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_need_no_units() {
        for (css, expected) in [
            ("a{width:100;height:1.5}", "a{width:100px;height:1.5px}"),
            ("a { MARGIN : 1 -2 +3 0 !important }", "a { MARGIN : 1px -2px +3px 0 !important }"),
            ("a{margin:1-2/**/3}", "a{margin:1px -2px/**/3px}"),
            ("a{clip:rect(1,2,auto,3)}", "a{clip:rect(1px,2px,auto,3px)}"),
            ("@media (width:100){a{b{top:1}left:2}}", "@media (width:100){a{b{top:1px}left:2px}}"),
            ("@supports (width:1) and (not (top:2)){}", "@supports (width:1px) and (not (top:2px)){}"),
            ("/* ä */a{left:7}", "/* ä */a{left:7px}"),
            ("left:7", "left:7px"),
        ] {
            assert_eq!(without_quirks(css), expected);
        }
        for css in [
            "a{width:calc(1);margin:var(--a) 1}",
            "a{line-height:2;border:1 solid;outline-width:1;font:40 serif;inset:1}",
            "a{--b:{width:1};--c:1;opacity:1}",
            "a{width:1a;height:\\31 }",
            "top:hover{z-index:1}",
            "@container (width:1){} @import url(a) (width:1);",
        ] {
            assert!(matches!(without_quirks(css), Cow::Borrowed(_)), "{css}");
        }
    }

    #[test]
    fn colors_need_no_hash() {
        let read = |value: &str| value_without_quirks("color", value).into_owned();
        for (value, expected) in [
            ("abc", "#abc"),
            ("AABBCC", "#AABBCC"),
            ("123", "#000123"),
            ("+12a", "#00012a"),
            ("000", "#000000"),
            ("112233", "#112233"),
            ("12\\33 ", "#000123"),
            ("\\31 23", "#123"),
        ] {
            assert_eq!(read(value), expected);
        }
        for value in
            ["aaaa", "-123", "1.0", "1e1", "1e1a", "1234567", "1abcdef", "red", "#1", "abg", "rgb(1 2 3)"]
        {
            assert_eq!(read(value), value);
        }
        assert_eq!(without_quirks("a{border-color:123 abc}"), "a{border-color:#000123 #abc}");
        assert_eq!(
            without_quirks("a{background:abc;border:1px solid abc}"),
            "a{background:abc;border:1px solid abc}"
        );
    }
}
