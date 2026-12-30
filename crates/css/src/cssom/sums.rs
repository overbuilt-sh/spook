//! `calc()` in as few terms as possible:
//! <https://drafts.csswg.org/css-values-4/#calc-simplification>

use super::{number, px};
use crate::syntax::{Cursor, Token};
use crate::values::calc::{Calc, Rounding};
use crate::values::{Length, LengthPercentage, mix};

/// How deeply parentheses may nest.
const MAX_DEPTH: usize = 32;

/// Keep the percentage basis open for a differently sized box. Sampling
/// two sizes would turn `min(50%, 40px)` into a fixed percentage.
pub(super) fn coordinates<'a, const N: usize>(
    rows: impl IntoIterator<Item = [&'a LengthPercentage; N]>,
) -> Option<String> {
    let mut out = String::new();
    for row in rows {
        if !out.is_empty() {
            out.push_str(", ");
        }
        for (index, value) in row.into_iter().enumerate() {
            if index != 0 {
                out.push(' ');
            }
            coordinate(value, &mut out)?;
            if out.len() > crate::typed::MAX_TEXT_BYTES {
                return None;
            }
        }
    }
    Some(out)
}

fn coordinate(value: &LengthPercentage, out: &mut String) -> Option<()> {
    let LengthPercentage::Calc(calc) = value else {
        out.push_str(&super::length(value));
        return Some(());
    };
    let Some([fixed, percent]) = mix::sum(value).filter(|terms| terms.iter().all(|n| n.is_finite())) else {
        return write_calc(calc, 0, out);
    };
    if fixed == 0.0 {
        out.push_str(&number(percent));
        out.push('%');
    } else {
        let sign = if fixed < 0.0 { '-' } else { '+' };
        out.push_str(&format!("calc({}% {sign} {})", number(percent), px(fixed.abs())));
    }
    Some(())
}

/// Parsed functions can produce several nodes (e.g. clamp becomes a max
/// and a min). Keep a depth bound even for trees built by interpolation.
fn write_calc(calc: &Calc, depth: usize, out: &mut String) -> Option<()> {
    if depth > 4 * MAX_DEPTH || out.len() > crate::typed::MAX_TEXT_BYTES {
        return None;
    }
    let child = |item: &Calc, out: &mut String| write_calc(item, depth + 1, out);
    match calc {
        Calc::Length(Length::Px(n)) if n.is_finite() => out.push_str(&px(*n)),
        Calc::Length(Length::Percent(n)) if n.is_finite() => {
            out.push_str(&number(*n));
            out.push('%');
        }
        Calc::Length(_) => return None,
        Calc::Min(values) | Calc::Max(values) | Calc::Sum(values) => {
            let (start, separator) = match calc {
                Calc::Min(_) => ("min(", ", "),
                Calc::Max(_) => ("max(", ", "),
                _ => ("calc(", " + "),
            };
            out.push_str(start);
            for (index, term) in values.iter().enumerate() {
                if index > 0 {
                    if matches!(calc, Calc::Sum(_))
                        && let Calc::Scale(-1.0, inner) = term
                    {
                        out.push_str(" - ");
                        child(inner, out)?;
                        continue;
                    }
                    out.push_str(separator);
                }
                child(term, out)?;
            }
            out.push(')');
        }
        Calc::Scale(factor, inner) => {
            out.push_str("calc(");
            if factor.is_infinite() {
                out.push_str(if *factor < 0.0 { "-infinity" } else { "infinity" });
            } else {
                out.push_str(&number(*factor));
            }
            out.push_str(" * ");
            child(inner, out)?;
            out.push(')');
        }
        Calc::Abs(inner) => {
            out.push_str("abs(");
            child(inner, out)?;
            out.push(')');
        }
        Calc::Round(how, pair) => {
            out.push_str(match how {
                Rounding::Nearest => "round(",
                Rounding::Up => "round(up, ",
                Rounding::Down => "round(down, ",
                Rounding::ToZero => "round(to-zero, ",
                Rounding::Mod => "mod(",
                Rounding::Rem => "rem(",
            });
            child(&pair[0], out)?;
            out.push_str(", ");
            child(&pair[1], out)?;
            out.push(')');
        }
    }
    Some(())
}

/// A sum, as amounts of different units. Plain numbers have an empty unit.
type Terms = Vec<(String, f32)>;

/// Works out each `calc()` that is not more than a sum in the end. Others stay
/// as they are.
pub fn simplify(tokens: &[Token]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        out.push(token.clone());
        let Token::Function(name) = token else { continue };
        if !name.eq_ignore_ascii_case("calc") {
            continue;
        }
        let body = cursor.block(&Token::CloseParen);
        match sum(body, 0) {
            Some(terms) => write(terms, &mut out),
            None => out.extend(body.tokens().iter().cloned()),
        }
        out.push(Token::CloseParen);
    }
    out
}

fn write(mut terms: Terms, out: &mut Vec<Token>) {
    terms.sort_by(|(a, _), (b, _)| (a != "%", a).cmp(&(b != "%", b)));
    for (index, (unit, value)) in terms.into_iter().enumerate() {
        let mut value = value;
        if index > 0 {
            let sign = if value < 0.0 { '-' } else { '+' };
            out.extend([Token::Whitespace, Token::Delim(sign), Token::Whitespace]);
            value = value.abs();
        }
        out.push(match unit.as_str() {
            "" => Token::Number(value),
            "%" => Token::Percentage(value),
            _ => Token::Dimension(value, unit),
        });
    }
}

fn add(terms: &mut Terms, more: Terms, factor: f32) {
    for (unit, value) in more {
        match terms.iter_mut().find(|(other, _)| *other == unit) {
            Some((_, known)) => *known += value * factor,
            None => terms.push((unit, value * factor)),
        }
    }
}

fn sum(mut cursor: Cursor, depth: usize) -> Option<Terms> {
    cursor.trim();
    let mut terms = product(&mut cursor, depth)?;
    while !cursor.is_empty() {
        cursor.skip_whitespace();
        let factor = match cursor.next()? {
            Token::Delim('+') => 1.0,
            Token::Delim('-') => -1.0,
            _ => return None,
        };
        cursor.skip_whitespace();
        add(&mut terms, product(&mut cursor, depth)?, factor);
    }
    let is_finite = terms.iter().all(|(_, value)| value.is_finite());
    // Numbers only go with each other.
    let is_even = terms.len() == 1 || terms.iter().all(|(unit, _)| !unit.is_empty());
    (is_finite && is_even).then_some(terms)
}

fn product(cursor: &mut Cursor, depth: usize) -> Option<Terms> {
    let mut terms = value(cursor, depth)?;
    loop {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        let divides = match ahead.next() {
            Some(Token::Delim('*')) => false,
            Some(Token::Delim('/')) => true,
            _ => return Some(terms),
        };
        ahead.skip_whitespace();
        let other = value(&mut ahead, depth)?;
        *cursor = ahead;
        let number = |terms: &Terms| match terms.as_slice() {
            [(unit, value)] if unit.is_empty() => Some(*value),
            _ => None,
        };
        let factor = match (number(&other), divides) {
            (Some(n), true) => 1.0 / n,
            (Some(n), false) => n,
            (None, true) => return None,
            (None, false) => {
                let n = number(&terms)?;
                terms = other;
                n
            }
        };
        terms.iter_mut().for_each(|(_, value)| *value *= factor);
    }
}

fn value(cursor: &mut Cursor, depth: usize) -> Option<Terms> {
    let (unit, value) = match cursor.next()? {
        Token::Number(n) => (String::new(), *n),
        Token::Percentage(n) => ("%".to_owned(), *n),
        Token::Dimension(n, unit) => common(*n, unit),
        Token::OpenParen if depth < MAX_DEPTH => {
            return sum(cursor.block(&Token::CloseParen), depth + 1);
        }
        Token::Function(name) if name.eq_ignore_ascii_case("calc") && depth < MAX_DEPTH => {
            return sum(cursor.block(&Token::CloseParen), depth + 1);
        }
        _ => return None,
    };
    Some(vec![(unit, value)])
}

/// The same in the unit that all others of its kind are a fixed part of.
fn common(n: f32, unit: &str) -> (String, f32) {
    let (unit, factor) = match unit {
        "in" => ("px", 96.0),
        "cm" => ("px", 96.0 / 2.54),
        "mm" => ("px", 96.0 / 25.4),
        "q" => ("px", 96.0 / 101.6),
        "pt" => ("px", 96.0 / 72.0),
        "pc" => ("px", 16.0),
        "turn" => ("deg", 360.0),
        "grad" => ("deg", 0.9),
        "rad" => ("deg", 1.0f32.to_degrees()),
        "ms" => ("s", 0.001),
        unit => (unit, 1.0),
    };
    (unit.to_owned(), n * factor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cssom::write_tokens;
    use crate::syntax::tokenize;

    #[test]
    fn computed_coordinates_keep_their_percentage_basis() {
        let name = "perspective-origin";
        let style = |text: &str| {
            let declarations = crate::declarations_for(name, text);
            assert_eq!(declarations.len(), 1, "{text}");
            crate::lone_style(&declarations)
        };
        for text in [
            "clamp(12px, 25%, 40px) abs(10% - 30px)",
            "right min(10%, 20px) bottom max(10px, 20%)",
            "round(up, 25%, 10px) round(to-zero, 50%, 12px)",
            "mod(50%, 24px) rem(-25%, 10px)",
            "calc(2 * max(10%, 16px)) calc(100% - 123456px + 0.5%)",
        ] {
            let before = style(text);
            let value = before.value_text(name).unwrap();
            let after = style(&value);
            for size in [[0.0, 0.0], [60.0, 40.0], [320.0, 240.0]] {
                assert_eq!(
                    before.perspective_origin(size),
                    after.perspective_origin(size),
                    "{text} became {value} at {size:?}"
                );
            }
        }
    }

    #[test]
    fn sums_are_worked_out() {
        let is = |from: &str, to: &str| assert_eq!(write_tokens(&simplify(&tokenize(from))), to);
        is("calc(1px + 2em)", "calc(2em + 1px)");
        is("calc((12.5%*6 + 10in) / 4) 1px", "calc(18.75% + 240px) 1px");
        is("calc(2 + (7 - 5))", "calc(4)");
        is("calc(10px - 2 * (1em + 5px))", "calc(-2em + 0px)");
        is("calc(1px * sign(1em))", "calc(1px * sign(1em))");
        is("min(calc(1px + 1px), 2px)", "min(calc(2px), 2px)");
        is("calc(1 + 1px)", "calc(1 + 1px)");
    }
}
