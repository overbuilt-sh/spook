//! Math functions as they are written back, in as few terms as possible:
//! <https://drafts.csswg.org/css-values-4/#calc-simplification> and
//! <https://drafts.csswg.org/css-values-4/#calc-serialize>

use crate::syntax::{Cursor, Token};
use crate::values::calc::{self, Rounding};

/// How deeply parentheses may nest.
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq)]
enum Node {
    /// Plain numbers have an empty unit, and percentages have `%`.
    Amount(f64, String),
    Sum(Vec<Self>),
    Product(Vec<Self>),
    Negated(Box<Self>),
    /// One divided by it.
    Inverse(Box<Self>),
    /// A function that is not worked out, with the word before its arguments.
    Call(String, Option<String>, Vec<Self>),
    /// What only an element can tell.
    Other(Vec<Token>),
}

/// Works out each math function as far as that is possible without an element.
pub fn simplify(tokens: &[Token]) -> Vec<Token> {
    simplify_in(tokens, 0)
}

fn simplify_in(tokens: &[Token], depth: usize) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        if let Token::Function(name) = token
            && calc::is_math(name)
        {
            let mut ahead = cursor;
            if let Some(node) = function(name, ahead.block(&Token::CloseParen), depth) {
                cursor = ahead;
                // One in `calc()` stays in there, as WPT's
                // calc-complex-unresolved-serialize wants it. The standard would
                // take the outer one away.
                write_whole(&node, name.eq_ignore_ascii_case("calc"), &mut out);
                continue;
            }
        }
        out.push(token.clone());
    }
    out
}

/// Tokens keep fewer digits than sums need. This is the number as it was written.
fn exact(n: f32) -> f64 {
    n.to_string().parse().unwrap_or(f64::from(n))
}

fn plain(n: f64) -> Node {
    Node::Amount(n, String::new())
}

fn function(name: &str, mut body: Cursor, depth: usize) -> Option<Node> {
    if depth > MAX_DEPTH {
        return None;
    }
    let name = name.to_ascii_lowercase();
    body.trim();
    let mut word = None;
    if let Some(Token::Ident(first)) = body.peek() {
        let first = first.to_ascii_lowercase();
        let mut ahead = body;
        ahead.next();
        ahead.skip_whitespace();
        let is_word = match name.as_str() {
            "round" => calc::rounding(&first).is_some() && ahead.eat(&Token::Comma),
            "progress" => first == "no-clamp",
            _ => false,
        };
        if is_word {
            body = ahead;
            word = Some(first).filter(|word| word != "nearest");
        }
    }
    let arguments = body.split_commas().into_iter().map(|part| sum(part, depth + 1));
    call(name, word, arguments.collect::<Option<_>>()?)
}

fn sum(mut cursor: Cursor, depth: usize) -> Option<Node> {
    cursor.trim();
    let mut terms = vec![product(&mut cursor, depth)?];
    while !cursor.is_empty() {
        cursor.skip_whitespace();
        let is_less = match cursor.next()? {
            Token::Delim('+') => false,
            Token::Delim('-') => true,
            _ => return None,
        };
        cursor.skip_whitespace();
        let term = product(&mut cursor, depth)?;
        terms.push(if is_less { negated(term) } else { term });
    }
    Some(added(terms))
}

fn product(cursor: &mut Cursor, depth: usize) -> Option<Node> {
    let mut factors = vec![value(cursor, depth)?];
    loop {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        let divides = match ahead.next() {
            Some(Token::Delim('*')) => false,
            Some(Token::Delim('/')) => true,
            _ => break,
        };
        ahead.skip_whitespace();
        let factor = value(&mut ahead, depth)?;
        *cursor = ahead;
        factors.push(if divides { inverse(factor) } else { factor });
    }
    Some(if factors.len() == 1 { factors.remove(0) } else { multiplied(factors) })
}

fn value(cursor: &mut Cursor, depth: usize) -> Option<Node> {
    if depth > MAX_DEPTH {
        return None;
    }
    Some(match cursor.next()? {
        Token::Number(n) => plain(exact(*n)),
        Token::Percentage(n) => Node::Amount(exact(*n), "%".to_owned()),
        Token::Dimension(n, unit) => common(exact(*n), unit),
        Token::OpenParen => sum(cursor.block(&Token::CloseParen), depth + 1)?,
        Token::Function(name) if calc::is_math(name) => {
            function(name, cursor.block(&Token::CloseParen), depth + 1)?
        }
        Token::Function(name) => {
            let mut tokens = vec![Token::Function(name.clone())];
            tokens.extend(simplify_in(cursor.block(&Token::CloseParen).tokens(), depth + 1));
            tokens.push(Token::CloseParen);
            Node::Other(tokens)
        }
        Token::Ident(word) => match word.to_ascii_lowercase().as_str() {
            "pi" => plain(std::f64::consts::PI),
            "e" => plain(std::f64::consts::E),
            "infinity" => plain(f64::INFINITY),
            "-infinity" => plain(f64::NEG_INFINITY),
            "nan" => plain(f64::NAN),
            _ => Node::Other(vec![Token::Ident(word.clone())]),
        },
        _ => return None,
    })
}

/// The same in the unit that all others of its kind are a fixed part of.
fn common(n: f64, unit: &str) -> Node {
    let unit = unit.to_ascii_lowercase();
    let (unit, factor) = match unit.as_str() {
        "in" => ("px", 96.0),
        "cm" => ("px", 96.0 / 2.54),
        "mm" => ("px", 96.0 / 25.4),
        "q" => ("px", 96.0 / 101.6),
        "pt" => ("px", 96.0 / 72.0),
        "pc" => ("px", 16.0),
        "turn" => ("deg", 360.0),
        "grad" => ("deg", 0.9),
        "rad" => ("deg", 1.0f64.to_degrees()),
        "ms" => ("s", 0.001),
        "x" => ("dppx", 1.0),
        "dpi" => ("dppx", 1.0 / 96.0),
        "dpcm" => ("dppx", 2.54 / 96.0),
        unit => (unit, 1.0),
    };
    Node::Amount(n * factor, unit.to_owned())
}

fn negated(node: Node) -> Node {
    let is_amount = |node: &Node| matches!(node, Node::Amount(..));
    match node {
        Node::Amount(n, unit) => Node::Amount(-n, unit),
        Node::Negated(inner) => *inner,
        Node::Sum(terms) if terms.iter().all(is_amount) => {
            Node::Sum(terms.into_iter().map(negated).collect())
        }
        node => Node::Negated(Box::new(node)),
    }
}

fn inverse(node: Node) -> Node {
    match node {
        Node::Amount(n, unit) if unit.is_empty() => plain(1.0 / n),
        Node::Inverse(inner) => *inner,
        node => Node::Inverse(Box::new(node)),
    }
}

fn added(terms: Vec<Node>) -> Node {
    let mut all: Vec<Node> = Vec::with_capacity(terms.len());
    let flat = terms.into_iter().flat_map(|term| match term {
        Node::Sum(inner) => inner,
        term => vec![term],
    });
    for term in flat {
        if let Node::Amount(n, unit) = &term {
            let same = all.iter_mut().find_map(|known| match known {
                Node::Amount(sum, other) if other == unit => Some(sum),
                _ => None,
            });
            if let Some(sum) = same {
                *sum += n;
                continue;
            }
        }
        all.push(term);
    }
    if all.len() == 1 { all.remove(0) } else { Node::Sum(all) }
}

fn multiplied(factors: Vec<Node>) -> Node {
    let mut number = None;
    let mut others = Vec::new();
    let flat = factors.into_iter().flat_map(|factor| match factor {
        Node::Product(inner) => inner,
        factor => vec![factor],
    });
    for factor in flat {
        match factor {
            Node::Amount(n, unit) if unit.is_empty() => number = Some(number.unwrap_or(1.0) * n),
            factor => others.push(factor),
        }
    }
    if let Some(amount) = one_amount(number.unwrap_or(1.0), &others) {
        return amount;
    }
    let Some(number) = number else { return Node::Product(others) };
    if let [Node::Sum(terms)] = others.as_slice()
        && terms.iter().all(|term| matches!(term, Node::Amount(..)))
    {
        let times = |term: &Node| match term {
            Node::Amount(n, unit) => Node::Amount(n * number, unit.clone()),
            term => term.clone(),
        };
        return Node::Sum(terms.iter().map(times).collect());
    }
    others.insert(0, plain(number));
    Node::Product(others)
}

/// What amounts come to together, if their units leave no more than one.
fn one_amount(number: f64, factors: &[Node]) -> Option<Node> {
    let mut total = number;
    let mut powers: Vec<(&str, i32)> = Vec::new();
    for factor in factors {
        let (n, unit, power) = match factor {
            Node::Amount(n, unit) => (*n, unit, 1),
            Node::Inverse(inner) => match &**inner {
                Node::Amount(n, unit) => (1.0 / n, unit, -1),
                _ => return None,
            },
            _ => return None,
        };
        total *= n;
        match powers.iter_mut().find(|(other, _)| other == unit) {
            Some((_, known)) => *known += power,
            None => powers.push((unit.as_str(), power)),
        }
    }
    powers.retain(|(_, power)| *power != 0);
    match powers.as_slice() {
        [] => Some(plain(total)),
        [(unit, 1)] => Some(Node::Amount(total, (*unit).to_owned())),
        _ => None,
    }
}

/// Whether amounts in this unit are known before there is an element.
fn is_fixed(unit: &str) -> bool {
    matches!(unit, "" | "px" | "deg" | "s" | "dppx" | "hz" | "khz")
}

fn extreme(name: &str, a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    // Negative zero is less than zero.
    let takes_first = if a == b { a.is_sign_negative() } else { a < b };
    if takes_first == (name == "min") { a } else { b }
}

fn call(name: String, word: Option<String>, mut arguments: Vec<Node>) -> Option<Node> {
    let count = arguments.len();
    if matches!(name.as_str(), "calc" | "-webkit-calc") {
        return if count == 1 { arguments.pop() } else { None };
    }
    if name == "clamp" {
        let is_open = |node: &Node| {
            matches!(node, Node::Other(tokens)
                if matches!(tokens.as_slice(), [Token::Ident(word)] if word.eq_ignore_ascii_case("none")))
        };
        let [low, _, high] = arguments.as_slice() else { return None };
        let open = [is_open(low), is_open(high)];
        if open != [false, false] {
            if open[1] {
                arguments.pop();
            }
            if open[0] {
                arguments.remove(0);
            }
            let name = if open[0] { "min" } else { "max" };
            return call(name.to_owned(), None, arguments);
        }
    }
    let is_extreme = matches!(name.as_str(), "min" | "max");
    if is_extreme {
        // What percentages are parts of may be less than nothing, which turns
        // their order around.
        let mut left: Vec<Node> = Vec::with_capacity(count);
        for argument in arguments {
            if let Node::Amount(n, unit) = &argument
                && unit != "%"
            {
                let same = left.iter_mut().find_map(|known| match known {
                    Node::Amount(best, other) if other == unit => Some(best),
                    _ => None,
                });
                if let Some(best) = same {
                    *best = extreme(&name, *best, *n);
                    continue;
                }
            }
            left.push(argument);
        }
        return Some(if left.len() == 1 { left.remove(0) } else { Node::Call(name, word, left) });
    }
    Some(worked_out(&name, word.as_deref(), &arguments).unwrap_or(Node::Call(name, word, arguments)))
}

/// The result of a function, if all that it needs is known.
fn worked_out(name: &str, word: Option<&str>, arguments: &[Node]) -> Option<Node> {
    let Node::Amount(_, unit) = arguments.first()? else { return None };
    let numbers = arguments.iter().map(|argument| match argument {
        Node::Amount(n, other) if other == unit => Some(*n),
        _ => None,
    });
    let numbers = numbers.collect::<Option<Vec<_>>>()?;
    let same = |n: f64| Some(Node::Amount(n, unit.clone()));
    let is_fixed = is_fixed(unit);
    match (name, numbers.as_slice()) {
        ("clamp", &[low, n, high]) if unit != "%" => {
            return same(extreme("max", low, extreme("min", n, high)));
        }
        ("abs", [n]) if unit != "%" => return same(n.abs()),
        ("hypot", all) if unit != "%" => return same(all.iter().map(|n| n * n).sum::<f64>().sqrt()),
        ("sign", &[n]) if is_fixed => {
            return Some(plain(if n == 0.0 || n.is_nan() { n } else { n.signum() }));
        }
        ("round", &[n]) if unit.is_empty() => return same(rounded(name, word, n, 1.0)),
        ("round" | "mod" | "rem", &[n, step]) if is_fixed => return same(rounded(name, word, n, step)),
        ("progress", &[n, start, end]) if is_fixed || unit == "%" => {
            return Some(plain(calc::progress([n, start, end], word.is_none())));
        }
        ("atan2", [y, x]) if is_fixed => {
            return Some(Node::Amount(y.atan2(*x).to_degrees(), "deg".to_owned()));
        }
        _ => {}
    }
    let angle = |radians: f64| Some(Node::Amount(radians.to_degrees(), "deg".to_owned()));
    if let ("sin" | "cos" | "tan", &[n]) = (name, numbers.as_slice()) {
        let n = match unit.as_str() {
            "" => n,
            "deg" => n.to_radians(),
            _ => return None,
        };
        return Some(plain(match name {
            "sin" => n.sin(),
            "cos" => n.cos(),
            _ => n.tan(),
        }));
    }
    if !unit.is_empty() {
        return None;
    }
    Some(plain(match (name, numbers.as_slice()) {
        ("asin", [n]) => return angle(n.asin()),
        ("acos", [n]) => return angle(n.acos()),
        ("atan", [n]) => return angle(n.atan()),
        ("sqrt", [n]) => n.sqrt(),
        ("exp", [n]) => n.exp(),
        ("log", [n]) => n.ln(),
        ("log", [n, base]) => n.log(*base),
        ("pow", [n, power]) => n.powf(*power),
        _ => return None,
    }))
}

fn rounded(name: &str, word: Option<&str>, n: f64, step: f64) -> f64 {
    let how = match name {
        "mod" => Rounding::Mod,
        "rem" => Rounding::Rem,
        _ => word.and_then(calc::rounding).unwrap_or(Rounding::Nearest),
    };
    exact(calc::round(how, n as f32, step as f32))
}

/// Writes a function of its own as it is, unless it already was in `calc()`. Anything else goes in there.
fn write_whole(node: &Node, is_in_calc: bool, out: &mut Vec<Token>) {
    if !is_in_calc && matches!(node, Node::Call(..)) {
        return write(node, false, out);
    }
    out.push(Token::Function("calc".to_owned()));
    write(node, false, out);
    out.push(Token::CloseParen);
}

fn sorted(nodes: &[Node]) -> Vec<&Node> {
    let mut nodes: Vec<&Node> = nodes.iter().collect();
    nodes.sort_by_key(|node| match *node {
        Node::Amount(_, unit) => (if unit.is_empty() { 0 } else { 1 + u8::from(unit != "%") }, unit.as_str()),
        _ => (3, ""),
    });
    nodes
}

fn operator(sign: char, out: &mut Vec<Token>) {
    out.extend([Token::Whitespace, Token::Delim(sign), Token::Whitespace]);
}

/// Sums and products are in parentheses if they are a part of something else.
fn write(node: &Node, is_part: bool, out: &mut Vec<Token>) {
    let has_parentheses = is_part
        && match node {
            Node::Amount(n, unit) => !n.is_finite() && !unit.is_empty(),
            Node::Call(..) | Node::Other(_) => false,
            _ => true,
        };
    if has_parentheses {
        out.push(Token::OpenParen);
    }
    match node {
        Node::Amount(n, unit) => write_amount(*n, unit, out),
        Node::Sum(terms) => {
            for (index, term) in sorted(terms).into_iter().enumerate() {
                match term {
                    _ if index == 0 => write(term, true, out),
                    Node::Negated(inner) => {
                        operator('-', out);
                        write(inner, true, out);
                    }
                    Node::Amount(n, unit) if *n < 0.0 => {
                        operator('-', out);
                        write(&Node::Amount(-n, unit.clone()), true, out);
                    }
                    term => {
                        operator('+', out);
                        write(term, true, out);
                    }
                }
            }
        }
        Node::Product(factors) => {
            for (index, factor) in sorted(factors).into_iter().enumerate() {
                match factor {
                    _ if index == 0 => write(factor, true, out),
                    Node::Inverse(inner) => {
                        operator('/', out);
                        write(inner, true, out);
                    }
                    factor => {
                        operator('*', out);
                        write(factor, true, out);
                    }
                }
            }
        }
        Node::Negated(inner) => {
            out.push(Token::Number(-1.0));
            operator('*', out);
            write(inner, true, out);
        }
        Node::Inverse(inner) => {
            out.push(Token::Number(1.0));
            operator('/', out);
            write(inner, true, out);
        }
        Node::Call(name, word, arguments) => {
            out.push(Token::Function(name.clone()));
            if let Some(word) = word {
                out.push(Token::Ident(word.clone()));
                if name == "round" {
                    out.push(Token::Comma);
                }
                out.push(Token::Whitespace);
            }
            for (index, argument) in arguments.iter().enumerate() {
                if index > 0 {
                    out.extend([Token::Comma, Token::Whitespace]);
                }
                write(argument, false, out);
            }
            out.push(Token::CloseParen);
        }
        Node::Other(tokens) => out.extend(tokens.iter().cloned()),
    }
    if has_parentheses {
        out.push(Token::CloseParen);
    }
}

fn write_amount(n: f64, unit: &str, out: &mut Vec<Token>) {
    let with_unit = |n: f32| match unit {
        "" => Token::Number(n),
        "%" => Token::Percentage(n),
        unit => Token::Dimension(n, unit.to_owned()),
    };
    if n.is_finite() {
        out.push(with_unit(n.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32));
        return;
    }
    let word = match n {
        f64::INFINITY => "infinity",
        f64::NEG_INFINITY => "-infinity",
        _ => "NaN",
    };
    out.push(Token::Ident(word.to_owned()));
    if !unit.is_empty() {
        operator('*', out);
        out.push(with_unit(1.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cssom::write_tokens;
    use crate::syntax::tokenize;

    fn is(from: &str, to: &str) {
        let once = write_tokens(&simplify(&tokenize(from)));
        assert_eq!(once, to, "{from}");
        assert_eq!(write_tokens(&simplify(&tokenize(&once))), to, "{from}, again");
    }

    #[test]
    fn sums_are_worked_out() {
        is("calc(1px + 2em)", "calc(2em + 1px)");
        is("calc((12.5%*6 + 10in) / 4) 1px", "calc(18.75% + 240px) 1px");
        is("calc(2 + (7 - 5))", "calc(4)");
        is("calc(10px - 2 * (1em + 5px))", "calc(-2em + 0px)");
        is("calc(1px * sign(1em))", "calc(1px * sign(1em))");
        is("min(calc(1px + 1px), 2px)", "calc(2px)");
        is("calc(1 + 1px)", "calc(1 + 1px)");
        is("calc(0.1 + 0.2)", "calc(0.3)");
        is("calc(6px / 2px)", "calc(3)");
        is("calc(g * .5 + anchor(--a top, calc(1px + 1px)))", "calc((0.5 * g) + anchor(--a top, calc(2px)))");
    }

    #[test]
    fn functions_are_worked_out_where_that_takes_no_element() {
        is("min(180px, calc(80vw - 24px + 1em))", "min(180px, 1em - 24px + 80vw)");
        is("max(1em, 3px, 2em, 4px)", "max(2em, 4px)");
        is("min(1%, 2%)", "min(1%, 2%)");
        is("min(1% + 1in)", "calc(1% + 96px)");
        is(
            "calc(1px - max(0px, (max(1em, 1px) - 1px) / 2))",
            "calc(1px - max(0px, 0.5 * (-1px + max(1em, 1px))))",
        );
        is("calc(2 * (.2 * min(1em, 1px)) + 1px)", "calc(1px + (0.4 * min(1em, 1px)))");
        is("clamp(30px, 100px, 20px)", "calc(30px)");
        is("clamp(none, 2px, 3em) clamp(1em, 2px, none)", "min(2px, 3em) max(1em, 2px)");
        is("calc(0px - clamp(1px, 1em, 1vh))", "calc(0px - clamp(1px, 1em, 1vh))");
        is("round(up, 7px, 5px) round(nearest, 1em, 5px) mod(1, 0)", "calc(10px) round(1em, 5px) calc(NaN)");
        is("round(to-zero, 1em, 5px)", "round(to-zero, 1em, 5px)");
        is("progress(no-clamp 200px, 0px, 100px) progress(1%, 0%, 100%)", "calc(2) calc(0.01)");
        is("progress(no-clamp 10em, 0px, 10rem)", "progress(no-clamp 10em, 0px, 10rem)");
        is("rotate(acos(0.5)) rotate(atan2(1s, 1000ms))", "rotate(calc(60deg)) rotate(calc(45deg))");
        is("calc(pow(2, sign(1em - 18px)))", "calc(pow(2, sign(1em - 18px)))");
        is("scale(hypot(3, 4)) sign(-2px) abs(-1em)", "scale(calc(5)) calc(-1) calc(1em)");
    }

    #[test]
    fn numbers_without_end_keep_their_unit() {
        is("calc(1deg * iNFinIty)", "calc(infinity * 1deg)");
        is("calc(1px * (infinity - infinity))", "calc(NaN * 1px)");
        is("calc(1 / -0)", "calc(-infinity)");
        is("calc(1em + 1px * infinity)", "calc(1em + (infinity * 1px))");
        is("max(1, min(10, NaN))", "calc(NaN)");
        is("clamp(-infinity * 1px, 0px, infinity * 1px)", "calc(0px)");
    }
}
