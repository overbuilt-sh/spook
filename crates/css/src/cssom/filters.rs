//! Filters as text:
//! <https://drafts.fxtf.org/filter-effects/#serialization-of-filter-functions>

use super::layers::pieces_of;
use super::{color_text, number, px, quoted, write_tokens};
use crate::syntax::{Cursor, Token};
use crate::values::Color;
use crate::values::filter::{Effect, Filter};

/// Filters as a script wrote them.
pub fn specified(tokens: &[Token]) -> String {
    let mut cursor = Cursor::new(tokens);
    let mut out = Vec::new();
    while let Some(token) = cursor.next() {
        match token {
            Token::Whitespace => {}
            Token::Function(name) => {
                let mut body = cursor.block(&Token::CloseParen);
                body.trim();
                let name = name.to_ascii_lowercase();
                out.push(format!("{name}({})", argument(&name, body.tokens())));
            }
            token => out.push(write_tokens(std::slice::from_ref(token))),
        }
    }
    out.join(" ")
}

fn argument(name: &str, tokens: &[Token]) -> String {
    match (name, tokens) {
        ("blur", [Token::Number(0.0)]) => "0px".to_owned(),
        ("hue-rotate", [Token::Number(0.0)]) => "0deg".to_owned(),
        ("drop-shadow", tokens) => shadow(tokens),
        // More than all of it is not possible.
        ("grayscale" | "invert" | "opacity" | "sepia", [Token::Number(n)]) if *n > 1.0 => "1".to_owned(),
        ("grayscale" | "invert" | "opacity" | "sepia", [Token::Percentage(n)]) if *n > 100.0 => {
            "100%".to_owned()
        }
        (_, tokens) => write_tokens(tokens),
    }
}

/// The color comes first.
fn shadow(tokens: &[Token]) -> String {
    let mut words = Vec::new();
    for word in pieces_of(tokens) {
        let tokens = crate::syntax::tokenize(&word);
        let mut cursor = Cursor::new(&tokens);
        let is_word = matches!(tokens[..], [Token::Ident(_)]);
        match Color::parse(&mut cursor) {
            _ if word == "0" => words.push("0px".to_owned()),
            Some(color) if !is_word => words.insert(0, color_text(color)),
            _ if is_word => words.insert(0, word),
            _ => words.push(word),
        }
    }
    words.join(" ")
}

/// The computed value.
pub fn computed(filters: Option<&[Filter<f32>]>, current: Color) -> String {
    let Some(filters) = filters else { return "none".to_owned() };
    let write = |filter: &Filter<f32>| match filter {
        Filter::Color(_, Effect { name: "hue-rotate", amount }) => {
            format!("hue-rotate({}deg)", number(*amount))
        }
        Filter::Color(_, Effect { name, amount }) => format!("{name}({})", number(*amount)),
        Filter::Blur(deviation) => format!("blur({})", px(deviation.max(0.0))),
        Filter::Shadow { offset: [x, y], deviation, color } => {
            let color = color_text(color.unwrap_or(current));
            format!("drop-shadow({color} {} {} {})", px(*x), px(*y), px(deviation.max(0.0)))
        }
        Filter::Reference(address) => format!("url({})", quoted(address)),
    };
    filters.iter().map(write).collect::<Vec<_>>().join(" ")
}
