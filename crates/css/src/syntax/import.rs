//! `@import`: <https://drafts.csswg.org/css-cascade/#at-import>

use super::{Cursor, Token, layer_name, tokenize};
use std::fmt::Write;
use std::mem::take;

/// A style sheet that another one asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Import {
    pub url: String,
    /// The `@layer` statements between it and the one before.
    pub before: String,
    /// At-rules to put the style sheet in, innermost first.
    pub wrappers: Vec<String>,
}

/// The imports of a style sheet, which only count before any other rule.
pub fn imports(css: &str) -> Vec<Import> {
    let mut found = Vec::new();
    // Most style sheets have none, and need not be read twice for it.
    if !css.to_ascii_lowercase().contains("@import") {
        return found;
    }
    let tokens = tokenize(css);
    let mut before = String::new();
    let mut cursor = Cursor::new(&tokens);
    loop {
        while matches!(cursor.peek(), Some(Token::Whitespace | Token::HtmlComment)) {
            cursor.next();
        }
        let Some(Token::AtKeyword(name)) = cursor.next() else { return found };
        let mut prelude = cursor.take_until(|t| matches!(t, Token::Semicolon | Token::OpenCurly));
        if cursor.next() == Some(&Token::OpenCurly) {
            return found;
        }
        prelude.trim();
        match name.to_ascii_lowercase().as_str() {
            "import" => {
                found.extend(import(prelude).map(|found| Import { before: take(&mut before), ..found }))
            }
            "layer" => _ = write!(before, "@layer {};", write(prelude)),
            "charset" => {}
            _ => return found,
        }
    }
}

fn import(mut cursor: Cursor) -> Option<Import> {
    let url = match cursor.next()? {
        Token::String(url) | Token::Url(url) => url.clone(),
        Token::Function(name) if name.eq_ignore_ascii_case("url") => {
            let mut body = cursor.block(&Token::CloseParen);
            body.skip_whitespace();
            let Token::String(url) = body.next()? else { return None };
            url.clone()
        }
        _ => return None,
    };
    let mut wrappers = Vec::new();
    cursor.skip_whitespace();
    match cursor.peek() {
        Some(Token::Ident(word)) if word.eq_ignore_ascii_case("layer") => {
            cursor.next();
            wrappers.push("layer".to_owned());
        }
        Some(Token::Function(name)) if name.eq_ignore_ascii_case("layer") => {
            let mut after = cursor;
            after.next();
            let name = after.block(&Token::CloseParen);
            // Anything else is a media query that nobody knows.
            if layer_name(name, &[]).is_some() {
                wrappers.push(format!("layer {}", write(name)));
                cursor = after;
            }
        }
        _ => {}
    }
    cursor.skip_whitespace();
    if matches!(cursor.peek(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("scope")) {
        cursor.next();
        let mut inside = cursor.block(&Token::CloseParen);
        inside.trim();
        // Without parentheses, all of it is where the scope starts.
        let is_prelude = inside.is_empty() || inside.peek() == Some(&Token::OpenParen);
        let inside = write(inside);
        wrappers.push(if is_prelude { format!("scope {inside}") } else { format!("scope ({inside})") });
        cursor.skip_whitespace();
    }
    if matches!(cursor.peek(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("supports")) {
        cursor.next();
        wrappers.push(format!("supports ({})", write(cursor.block(&Token::CloseParen))));
        cursor.skip_whitespace();
    }
    if !cursor.is_empty() {
        wrappers.push(format!("media {}", write(cursor)));
    }
    Some(Import { url, before: String::new(), wrappers })
}

/// Turns tokens back into text.
fn write(mut cursor: Cursor) -> String {
    let mut css = String::new();
    while let Some(token) = cursor.next() {
        let _ = match token {
            Token::Ident(name) => write!(css, "{name}"),
            Token::Function(name) => write!(css, "{name}("),
            Token::AtKeyword(name) => write!(css, "@{name}"),
            Token::Hash(name, _) => write!(css, "#{name}"),
            Token::String(text) => write!(css, "{text:?}"),
            Token::Number(n) => write!(css, "{n}"),
            Token::Percentage(n) => write!(css, "{n}%"),
            Token::Dimension(n, unit) => write!(css, "{n}{unit}"),
            Token::Whitespace => write!(css, " "),
            Token::Colon => write!(css, ":"),
            Token::Comma => write!(css, ","),
            Token::OpenParen => write!(css, "("),
            Token::CloseParen => write!(css, ")"),
            Token::OpenSquare => write!(css, "["),
            Token::CloseSquare => write!(css, "]"),
            Token::Delim(c) => write!(css, "{c}"),
            // Nothing else can be part of a condition.
            _ => Ok(()),
        };
    }
    css
}
