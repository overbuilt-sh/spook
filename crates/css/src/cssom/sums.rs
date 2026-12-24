//! `calc()` in as few terms as possible:
//! <https://drafts.csswg.org/css-values-4/#calc-simplification>

use crate::syntax::{Cursor, Token};

/// How deeply parentheses may nest.
const MAX_DEPTH: usize = 32;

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

/// A single amount of something, with its unit.
pub fn single(item: Cursor) -> Option<(String, f32)> {
    let mut terms = sum(item, 0)?;
    terms.pop().filter(|_| terms.is_empty())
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
        "x" => ("dppx", 1.0),
        "dpi" => ("dppx", 1.0 / 96.0),
        "dpcm" => ("dppx", 2.54 / 96.0),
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
