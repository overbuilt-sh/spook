//! Colors as they are written back:
//! <https://drafts.csswg.org/css-color-4/#serializing-color-values> and
//! <https://drafts.csswg.org/css-color-5/#serial-color-mix>

use super::{calculation, color_text, number, write_tokens};
use crate::syntax::{Cursor, Token};
use crate::values::Color;
use crate::values::calc;
use crate::values::color::parse_any;

/// How deeply colors may be made of others.
const MAX_DEPTH: usize = 16;

/// The text of a value that is one color and nothing else, unless that is only
/// a word.
pub(super) fn specified(mut value: Cursor) -> Option<String> {
    value.trim();
    if !matches!(value.peek()?, Token::Hash(..) | Token::Function(_)) {
        return None;
    }
    whole(value, 0)
}

fn whole(mut cursor: Cursor, depth: usize) -> Option<String> {
    cursor.trim();
    let text = color(&mut cursor, depth)?;
    cursor.is_empty().then_some(text)
}

fn color(cursor: &mut Cursor, depth: usize) -> Option<String> {
    let start = *cursor;
    match cursor.next()? {
        Token::Hash(..) => Color::parse(&mut { start }).map(color_text),
        Token::Ident(word) => Some(word.to_ascii_lowercase()),
        Token::Function(name) if depth < MAX_DEPTH => {
            let mut body = cursor.block(&Token::CloseParen);
            body.trim();
            let name = match name.to_ascii_lowercase().as_str() {
                "rgba" => "rgb".to_owned(),
                "hsla" => "hsl".to_owned(),
                name => name.to_owned(),
            };
            match name.as_str() {
                "color-mix" => mix(body, depth + 1),
                "contrast-color" => Some(format!("contrast-color({})", whole(body, depth + 1)?)),
                "light-dark" => {
                    let colors = body.split_commas().into_iter().map(|part| whole(part, depth + 1));
                    Some(format!("light-dark({})", colors.collect::<Option<Vec<_>>>()?.join(", ")))
                }
                _ if is_word(body.peek(), "from") => relative(&name, body, depth + 1),
                "rgb" | "hsl" | "hwb" => match parse_any(&mut { start }, None, 0) {
                    Some(color) => Some(color.text().unwrap_or_else(|| color_text(color.to_srgb()))),
                    None => absolute(&name, body),
                },
                "lab" | "oklab" | "lch" | "oklch" | "color" => absolute(&name, body),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_word(token: Option<&Token>, expected: &str) -> bool {
    matches!(token, Some(Token::Ident(word)) if word.eq_ignore_ascii_case(expected))
}

/// One value: a single token, or a function with all that is in it.
fn piece(cursor: &mut Cursor) -> Option<Vec<Token>> {
    let before = cursor.tokens();
    if let Token::Function(_) = cursor.next()? {
        cursor.block(&Token::CloseParen);
    }
    let taken = &before[..before.len() - cursor.tokens().len()];
    let lower = |token: &Token| match token {
        Token::Ident(word) => Token::Ident(word.to_ascii_lowercase()),
        token => token.clone(),
    };
    let mut tokens: Vec<Token> = taken.iter().map(lower).collect();
    if matches!(tokens[0], Token::Function(_)) && tokens.last() != Some(&Token::CloseParen) {
        tokens.push(Token::CloseParen);
    }
    Some(calculation::simplify(&tokens))
}

/// The values of a color function, and its alpha.
type Pieces = (Vec<Vec<Token>>, Option<Vec<Token>>);

fn pieces(mut body: Cursor) -> Option<Pieces> {
    let mut values = Vec::new();
    let mut alpha = None;
    body.skip_whitespace();
    while !body.is_empty() {
        let is_alpha = body.eat(&Token::Delim('/')) || body.eat(&Token::Comma) && values.len() == 3;
        body.skip_whitespace();
        let value = piece(&mut body)?;
        body.skip_whitespace();
        if is_alpha {
            alpha = Some(value);
        } else {
            values.push(value);
        }
    }
    Some((values, alpha))
}

/// `xyz` is short for one with a name of its own.
fn space_name(piece: &[Token]) -> Option<String> {
    let [Token::Ident(name)] = piece else { return None };
    Some(if name == "xyz" { "xyz-d65".to_owned() } else { name.clone() })
}

/// Colors that are made of another one stay as they are written.
fn relative(name: &str, mut body: Cursor, depth: usize) -> Option<String> {
    body.next();
    body.skip_whitespace();
    let origin = color(&mut body, depth)?;
    let (values, alpha) = pieces(body)?;
    let mut out = format!("{name}(from {origin}");
    for (index, value) in values.iter().enumerate() {
        out.push(' ');
        match space_name(value).filter(|_| index == 0 && name == "color") {
            Some(space) => out.push_str(&space),
            None => out.push_str(&write_tokens(value)),
        }
    }
    if let Some(alpha) = alpha {
        out.push_str(" / ");
        out.push_str(&write_tokens(&alpha));
    }
    out.push(')');
    Some(out)
}

/// Percentages and angles become numbers, but what is calculated stays.
fn absolute(name: &str, body: Cursor) -> Option<String> {
    let (mut values, alpha) = pieces(body)?;
    let mut out = format!("{name}(");
    if name == "color" {
        out.push_str(&space_name(values.first()?)?);
        out.push(' ');
        values.remove(0);
    }
    let hue = match name {
        "hsl" | "hwb" => 0,
        "lch" | "oklch" => 2,
        _ => 3,
    };
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        let percent = match (name, index) {
            ("rgb", _) => 2.55,
            ("hsl" | "hwb", _) | ("lab" | "lch", 0) => 1.0,
            ("lab", _) => 1.25,
            ("lch", _) => 1.5,
            ("oklab" | "oklch", 1 | 2) => 0.004,
            _ => 0.01,
        };
        let plain = match value.as_slice() {
            [Token::Number(n)] => f64::from(*n),
            [Token::Percentage(n)] => f64::from(*n) * percent,
            [Token::Dimension(n, unit)] => f64::from(calc::angle(*n, unit)?).to_degrees(),
            tokens => {
                out.push_str(&write_tokens(tokens));
                continue;
            }
        };
        let plain = match (name, index) {
            _ if index == hue => plain.rem_euclid(360.0),
            ("lab" | "lch", 0) => plain.clamp(0.0, 100.0),
            ("oklab" | "oklch", 0) => plain.clamp(0.0, 1.0),
            ("hsl" | "lch" | "oklch", 1) => plain.max(0.0),
            _ => plain,
        };
        out.push_str(&number(plain as f32));
    }
    let alpha = alpha.map(|alpha| match alpha.as_slice() {
        [Token::Number(n)] => number(n.clamp(0.0, 1.0)),
        [Token::Percentage(n)] => number((n / 100.0).clamp(0.0, 1.0)),
        tokens => write_tokens(tokens),
    });
    if let Some(alpha) = alpha.filter(|alpha| alpha != "1") {
        out.push_str(" / ");
        out.push_str(&alpha);
    }
    out.push(')');
    Some(out)
}

fn mix(body: Cursor, depth: usize) -> Option<String> {
    let mut parts = body.split_commas();
    parts.iter_mut().for_each(Cursor::trim);
    let mut out = "color-mix(".to_owned();
    if is_word(parts.first()?.peek(), "in") {
        let (words, _) = pieces(parts.remove(0))?;
        let space = space_name(words.get(1)?)?;
        let method = words.get(2).map(|word| write_tokens(word)).filter(|word| word != "shorter");
        // This is what is used without any.
        if space != "oklab" {
            out.push_str("in ");
            out.push_str(&space);
            if let Some(method) = method {
                out.push(' ');
                out.push_str(&method);
                out.push_str(" hue");
            }
            out.push_str(", ");
        }
    }
    let mut colors = Vec::new();
    for mut part in parts {
        let share = |part: &mut Cursor| {
            let mut ahead = *part;
            let value = piece(&mut ahead)?;
            let is_share = match value.first()? {
                Token::Percentage(_) => true,
                Token::Function(name) => calc::is_math(name),
                _ => false,
            };
            ahead.skip_whitespace();
            is_share.then(|| {
                *part = ahead;
                value
            })
        };
        let before = share(&mut part);
        let text = color(&mut part, depth)?;
        part.skip_whitespace();
        let share = before.or_else(|| share(&mut part));
        if !part.is_empty() {
            return None;
        }
        colors.push((text, share));
    }
    fill_shares(&mut colors);
    for (index, (text, share)) in colors.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(text);
        if let Some(share) = share {
            out.push(' ');
            out.push_str(&write_tokens(share));
        }
    }
    out.push(')');
    Some(out)
}

/// Colors without a share get what is left, and shares that are all the same
/// anyway go away.
fn fill_shares(colors: &mut [(String, Option<Vec<Token>>)]) {
    let mut given = 0.0;
    let mut open = 0;
    for (_, share) in colors.iter() {
        match share.as_deref() {
            None => open += 1,
            Some([Token::Percentage(n)]) => given += n,
            Some(_) => return,
        }
    }
    if open == colors.len() {
        return;
    }
    let rest = (100.0 - given).max(0.0) / open.max(1) as f32;
    let same = 100.0 / colors.len() as f32;
    let is_same = |share: &Option<Vec<Token>>| match share.as_deref() {
        Some([Token::Percentage(n)]) => *n == same,
        _ => rest == same,
    };
    let is_even = colors.iter().all(|(_, share)| is_same(share));
    for (_, share) in colors {
        if is_even {
            *share = None;
        } else if share.is_none() {
            *share = Some(vec![Token::Percentage(rest)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize;

    #[test]
    fn colors_are_written_as_they_were_meant() {
        let is = |from: &str, to: &str| {
            assert_eq!(specified(Cursor::new(&tokenize(from))).as_deref(), Some(to), "{from}");
            assert_eq!(specified(Cursor::new(&tokenize(to))).as_deref(), Some(to), "{from}, again");
        };
        is("#FEDCBA", "rgb(254, 220, 186)");
        is("rgba(2, 3, 4, 50%)", "rgba(2, 3, 4, 0.5)");
        is("rgb(20% none none)", "color(srgb 0.2 none none)");
        is("hsl(120 30 none / 0.5)", "hsl(120 30% none / 0.5)");
        is("hsla(calc(50deg + sign(1em - 10px) * 10deg), -10%, 0%, 50%)", {
            "hsl(calc(50deg + (10deg * sign(1em - 10px))) 0 0 / 0.5)"
        });
        is("lab(400 50% -20%/50%)", "lab(100 62.5 -25 / 0.5)");
        is("lch(10 -20 -700deg / 110%)", "lch(10 0 20)");
        is("oklab(calc(0.5 * 3) 20% none / none)", "oklab(calc(1.5) 0.08 none / none)");
        is("color(xyz 10% .2 -160 / -1)", "color(xyz-d65 0.1 0.2 -160 / 0)");
        is("rgba(from RED r calc(g * 2) 10% / 1)", "rgb(from red r calc(2 * g) 10% / 1)");
        is("alpha(from lch(50% 20 30) / calc(alpha + .1))", "alpha(from lch(50 20 30) / calc(0.1 + alpha))");
        is("contrast-color(light-dark(#fff, Red))", "contrast-color(light-dark(rgb(255, 255, 255), red))");
        is("color-mix(in hsl shorter hue, red 25%, blue)", "color-mix(in hsl, red 25%, blue 75%)");
        is("color-mix(in oklab, 50% red, blue)", "color-mix(red, blue)");
        is("color-mix(in lch longer hue, red, lime, blue)", "color-mix(in lch longer hue, red, lime, blue)");
    }
}
