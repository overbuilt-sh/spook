//! Math functions: <https://drafts.csswg.org/css-values/#math>
//!
//! Numbers are worked out while parsing. Lengths stay a tree until every unit
//! in it is known, which for percentages is during layout.

use super::Length;
use super::anchor::AnchorFunction;
use crate::syntax::{Cursor, Token};

/// How deeply math functions and parentheses may nest.
const MAX_DEPTH: usize = 32;

/// An expression whose result is a length.
#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    Length(Length),
    Sum(Vec<Calc>),
    Scale(f32, Box<Calc>),
    Min(Vec<Calc>),
    Max(Vec<Calc>),
    Abs(Box<Calc>),
    Round(Rounding, Box<[Calc; 2]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    Nearest,
    Up,
    Down,
    ToZero,
    /// `mod()`, with the sign of the divisor.
    Mod,
    /// `rem()`, with the sign of the dividend.
    Rem,
}

impl From<Length> for Calc {
    fn from(length: Length) -> Self {
        match length {
            Length::Calc(calc) => (*calc).clone(),
            length => Self::Length(length),
        }
    }
}

impl Calc {
    /// Replaces every leaf.
    pub fn map(&self, leaf: &impl Fn(&Length) -> Length) -> Self {
        let all = |list: &[Self]| list.iter().map(|c| c.map(leaf)).collect();
        match self {
            Self::Length(length) => match leaf(length) {
                Length::Calc(inner) => (*inner).clone(),
                length => Self::Length(length),
            },
            Self::Sum(list) => Self::Sum(all(list)),
            Self::Min(list) => Self::Min(all(list)),
            Self::Max(list) => Self::Max(all(list)),
            Self::Scale(factor, inner) => Self::Scale(*factor, Box::new(inner.map(leaf))),
            Self::Abs(inner) => Self::Abs(Box::new(inner.map(leaf))),
            Self::Round(how, pair) => Self::Round(*how, Box::new([pair[0].map(leaf), pair[1].map(leaf)])),
        }
    }

    /// The same for something this many times as large, once it is computed.
    pub fn zoomed(&self, by: f32) -> Self {
        self.map(&|leaf| match leaf {
            Length::Px(px) => Length::Px(px * by),
            Length::Anchor(function) => Length::Anchor(function.zoomed(by).into()),
            other => other.clone(),
        })
    }

    pub fn has_percentage(&self) -> bool {
        !self.all(&|length| !matches!(length, Length::Percent(_) | Length::Anchor(_)))
    }

    pub fn has_anchor(&self) -> bool {
        !self.all(&|length| !matches!(length, Length::Anchor(_)))
    }

    /// Whether it has percentages and nothing else.
    pub fn is_percentage(&self) -> bool {
        self.all(&|length| matches!(length, Length::Percent(_)))
    }

    /// Whether its lengths mean the same for every element.
    pub fn is_absolute(&self) -> bool {
        self.all(&|length| matches!(length, Length::Px(_) | Length::Percent(_)))
    }

    /// Whether something is true for every leaf.
    pub(crate) fn all(&self, is_so: &impl Fn(&Length) -> bool) -> bool {
        let all = |list: &[Self]| list.iter().all(|calc| calc.all(is_so));
        match self {
            Self::Length(length) => is_so(length),
            Self::Sum(list) | Self::Min(list) | Self::Max(list) => all(list),
            Self::Scale(_, inner) | Self::Abs(inner) => inner.all(is_so),
            Self::Round(_, pair) => all(&pair[..]),
        }
    }

    /// Whether some part is not a number, which makes all of it zero.
    pub fn is_nan(&self) -> bool {
        match self {
            Self::Length(_) => false,
            Self::Sum(list) | Self::Min(list) | Self::Max(list) => list.iter().any(Self::is_nan),
            Self::Scale(factor, inner) => factor.is_nan() || inner.is_nan(),
            Self::Abs(inner) => inner.is_nan(),
            Self::Round(_, pair) => pair.iter().any(Self::is_nan),
        }
    }

    /// The result in pixels, given what each leaf comes to.
    pub fn evaluate(&self, leaf: &impl Fn(&Length) -> f32) -> f32 {
        finite(self.compute(leaf))
    }

    /// The same, but it may not be finite.
    pub fn compute(&self, leaf: &impl Fn(&Length) -> f32) -> f32 {
        let all = |list: &[Self]| list.iter().map(|c| c.compute(leaf)).collect::<Vec<_>>();
        match self {
            Self::Length(length) => leaf(length),
            Self::Sum(list) => all(list).iter().sum(),
            Self::Scale(factor, inner) => factor * inner.compute(leaf),
            Self::Min(list) => extremum(list.iter().map(|c| c.compute(leaf)), f32::min),
            Self::Max(list) => extremum(list.iter().map(|c| c.compute(leaf)), f32::max),
            Self::Abs(inner) => inner.compute(leaf).abs(),
            Self::Round(how, pair) => round(*how, pair[0].compute(leaf), pair[1].compute(leaf)),
        }
    }
}

/// How far a value is from one to another, from 0 to 1 unless it may go past them.
pub(crate) fn progress([value, start, end]: [f64; 3], is_clamped: bool) -> f64 {
    let share = match value - start {
        way if start != end => way / (end - start),
        way if is_clamped || way == 0.0 => 0.0,
        way => way * f64::INFINITY,
    };
    // Not a number stays what it is.
    if is_clamped { share.clamp(0.0, 1.0) } else { share }
}

/// CSS propagates NaN even from a losing branch of min(), max() or clamp().
/// The primitive comparisons discard it when the other operand is a number.
fn extremum(mut values: impl Iterator<Item = f32>, compare: fn(f32, f32) -> f32) -> f32 {
    let Some(mut result) = values.next() else { return f32::NAN };
    for value in values {
        if result.is_nan() || value.is_nan() {
            return f32::NAN;
        }
        // Negative zero is less than zero.
        result = if result == value && result.is_sign_negative() != value.is_sign_negative() {
            if compare(0.0, 1.0) == 0.0 { -0.0 } else { 0.0 }
        } else {
            compare(result, value)
        };
    }
    result
}

/// Overflow and division by zero must not spread through layout.
pub fn finite(value: f32) -> f32 {
    if value.is_nan() { 0.0 } else { value.clamp(-1e9, 1e9) }
}

/// <https://drafts.csswg.org/css-values-4/#round-infinities>
pub(crate) fn round(how: Rounding, value: f32, step: f32) -> f32 {
    let has_remainder = matches!(how, Rounding::Mod | Rounding::Rem);
    if step == 0.0 || value.is_infinite() && (step.is_infinite() || has_remainder) {
        return f32::NAN;
    }
    if value.is_infinite() {
        return value;
    }
    if step.is_infinite() {
        return match how {
            Rounding::Up if value > 0.0 => f32::INFINITY,
            Rounding::Down if value < 0.0 => f32::NEG_INFINITY,
            Rounding::Mod if value.is_sign_negative() != step.is_sign_negative() => f32::NAN,
            Rounding::Mod | Rounding::Rem => value,
            _ => 0.0f32.copysign(value),
        };
    }
    let step = if has_remainder { step } else { step.abs() };
    match how {
        Rounding::Nearest => (value / step + 0.5).floor() * step,
        Rounding::Up => (value / step).ceil() * step,
        Rounding::Down => (value / step).floor() * step,
        Rounding::ToZero => (value / step).trunc() * step,
        Rounding::Mod => value - (value / step).floor() * step,
        Rounding::Rem => value % step,
    }
}

/// An intermediate value and its angle exponent. Angles are in radians.
/// Dividing a length by an angle gives it exponent -1, which a later
/// multiplication can cancel even across parentheses or a nested `calc()`.
enum Term {
    Scalar(f32, i32),
    Length(Calc, i32),
    /// Anything else on the way to one of these, such as a length by a length.
    Other(f32, Powers),
}

/// The exponents of angles, pixels and seconds.
type Powers = [i32; 3];

impl Term {
    fn new(n: f32, powers: Powers) -> Self {
        match powers {
            [power, 0, 0] => Self::Scalar(n, power),
            [power, 1, 0] => Self::Length(Calc::Length(Length::Px(n)), power),
            powers => Self::Other(n, powers),
        }
    }

    /// How much this is, if that is the same for every element.
    fn amount(&self) -> Option<(f32, Powers)> {
        match self {
            Self::Scalar(n, power) => Some((*n, [*power, 0, 0])),
            Self::Other(n, powers) => Some((*n, *powers)),
            Self::Length(calc, power) => {
                let n = calc.compute(&|length| match length {
                    Length::Px(n) => *n,
                    _ => 0.0,
                });
                calc.all(&|length| matches!(length, Length::Px(_))).then_some((n, [*power, 1, 0]))
            }
        }
    }

    fn angle_power(&self) -> i32 {
        match self {
            Self::Scalar(_, power) | Self::Length(_, power) | Self::Other(_, [power, ..]) => *power,
        }
    }
}

/// Reads a math function that results in a length or percentage.
pub fn parse_length(cursor: &mut Cursor) -> Option<Length> {
    parse(cursor, |term| match term {
        Term::Length(Calc::Length(Length::Px(n)), 0) => Some(Length::Px(finite(n))),
        Term::Length(Calc::Length(length), 0) => Some(length),
        Term::Length(calc, 0) => Some(Length::Calc(calc.into())),
        _ => None,
    })
}

/// Reads a math function that results in a plain number.
pub fn parse_number(cursor: &mut Cursor) -> Option<f32> {
    parse(cursor, |term| match term {
        Term::Scalar(n, 0) => Some(finite(n)),
        _ => None,
    })
}

pub fn parse_angle(cursor: &mut Cursor) -> Option<f32> {
    parse(cursor, |term| match term {
        Term::Scalar(n, 1) => Some(finite(n)),
        _ => None,
    })
}

/// Reads a resolution in pixels per CSS pixel. Those in math functions are added
/// up like angles, which also have just one unit in the end.
pub fn parse_resolution(cursor: &mut Cursor) -> Option<f32> {
    if let Some(Token::Dimension(n, unit)) = cursor.peek() {
        let density = resolution(*n, unit)?;
        cursor.next();
        return Some(density);
    }
    let mut ahead = *cursor;
    let all = ahead.tokens();
    let Token::Function(_) = ahead.next()? else { return None };
    ahead.block(&Token::CloseParen);
    let own = &all[..all.len() - ahead.tokens().len()];
    let turned = own.iter().map(|token| match token {
        Token::Dimension(n, unit) => match resolution(*n, unit) {
            Some(density) => Some(Token::Dimension(density, "rad".to_owned())),
            None => angle(*n, unit).is_none().then(|| token.clone()),
        },
        token => Some(token.clone()),
    });
    let density = parse_angle(&mut Cursor::new(&turned.collect::<Option<Vec<_>>>()?))?;
    *cursor = ahead;
    Some(density)
}

fn resolution(n: f32, unit: &str) -> Option<f32> {
    Some(match unit.to_ascii_lowercase().as_str() {
        "x" | "dppx" => n,
        "dpi" => n / 96.0,
        "dpcm" => n * 2.54 / 96.0,
        _ => return None,
    })
}

/// Reads a number, or a percentage as a part of one. Either can be a math
/// function.
pub fn share(cursor: &mut Cursor) -> Option<f32> {
    let share = match cursor.peek()? {
        Token::Number(n) => *n,
        Token::Percentage(percent) => percent / 100.0,
        _ => {
            return parse(cursor, |term| match term {
                Term::Scalar(n, 0) => Some(finite(n)),
                Term::Length(calc, 0) => {
                    let is_share = |length: &Length| matches!(length, Length::Percent(_));
                    let part = |length: &Length| match length {
                        Length::Percent(percent) => percent / 100.0,
                        _ => 0.0,
                    };
                    calc.all(&is_share).then(|| calc.evaluate(&part))
                }
                _ => None,
            });
        }
    };
    cursor.next();
    Some(share)
}

/// Replaces every `sign()` of a length by its result, which only an element
/// knows. `None` if one of them is wrong.
pub fn with_signs(tokens: &[Token], result: &dyn Fn(&Length) -> f32) -> Option<Vec<Token>> {
    replace_signs(tokens, result, 0)
}

/// The same once every other length in a math function is in pixels, so that
/// lengths can make numbers: `calc(100vw / 1px)`. `None` if there are none.
pub fn with_lengths(tokens: &[Token], result: &dyn Fn(&Length) -> f32) -> Option<Vec<Token>> {
    let mut is_inside = vec![false];
    let mut has_changed = false;
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        let inside = is_inside.last().copied().unwrap_or_default();
        match token {
            Token::Function(name) => is_inside.push(inside || is_math(name)),
            Token::OpenParen => is_inside.push(inside),
            Token::CloseParen => _ = is_inside.pop(),
            _ => {}
        }
        let length = match token {
            Token::Dimension(n, unit) if inside && angle(*n, unit).is_none() => {
                super::property::simple_length(&mut Cursor::new(std::slice::from_ref(token)))
            }
            _ => None,
        };
        out.push(match length.filter(|length| !matches!(length, Length::Px(_))) {
            Some(length) => {
                has_changed = true;
                Token::Dimension(result(&length), "px".to_owned())
            }
            None => token.clone(),
        });
    }
    if has_changed { with_signs(&out, result) } else { None }
}

const MATH: [&str; 23] = [
    "calc",
    "-webkit-calc",
    "min",
    "max",
    "clamp",
    "hypot",
    "abs",
    "sign",
    "round",
    "mod",
    "rem",
    "sqrt",
    "pow",
    "exp",
    "log",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    "atan2",
    "progress",
];

pub(crate) fn is_math(name: &str) -> bool {
    MATH.contains(&&*name.to_ascii_lowercase())
}

/// Whether what is in a function is worked out, or replaced by something else.
pub fn is_calculated(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    MATH.contains(&&*name) || matches!(&*name, "var" | "env" | "attr")
}

/// Whether there is a `sign()` of a percentage where only lengths can be parts
/// of something: in functions other than those for math, or anywhere if `all`.
pub fn has_loose_sign(tokens: &[Token], all: bool) -> bool {
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else { continue };
        let name = name.to_ascii_lowercase();
        let body = cursor.block(&Token::CloseParen).tokens();
        let is_loose = match &*name {
            "sign" => all && body.iter().any(|token| matches!(token, Token::Percentage(_))),
            _ => false,
        };
        if is_loose || has_loose_sign(body, all || !MATH.contains(&&*name)) {
            return true;
        }
    }
    false
}

fn replace_signs(tokens: &[Token], result: &dyn Fn(&Length) -> f32, depth: usize) -> Option<Vec<Token>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut cursor = Cursor::new(tokens);
    let mut out = Vec::with_capacity(tokens.len());
    while let Some(token) = cursor.next() {
        if !matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("sign")) {
            out.push(token.clone());
            continue;
        }
        let body = replace_signs(cursor.block(&Token::CloseParen).tokens(), result, depth + 1)?;
        let sign = match sum(Cursor::new(&body), 1)? {
            Term::Scalar(n, 0 | 1) | Term::Other(n, _) => n,
            Term::Length(calc, 0) => {
                let is_part = |length: &Length| matches!(length, Length::Percent(_));
                // Known gap: what these are parts of is only known in layout.
                if calc.has_percentage() && !calc.all(&is_part) {
                    return None;
                }
                result(&Length::Calc(calc.into()))
            }
            _ => return None,
        };
        out.push(Token::Number(if sign == 0.0 || sign.is_nan() { 0.0 } else { sign.signum() }));
    }
    Some(out)
}

/// Consume the function only if its final dimension fits the property.
fn parse<T>(cursor: &mut Cursor, finish: impl FnOnce(Term) -> Option<T>) -> Option<T> {
    let mut ahead = *cursor;
    let Token::Function(name) = ahead.next()? else { return None };
    let result = finish(function(name, ahead.block(&Token::CloseParen), 0)?)?;
    *cursor = ahead;
    Some(result)
}

fn function(name: &str, mut body: Cursor, depth: usize) -> Option<Term> {
    if depth > MAX_DEPTH {
        return None;
    }
    if name == "clamp" {
        return clamp(body, depth);
    }
    if matches!(name, "anchor" | "anchor-size") {
        let function = AnchorFunction::parse(name, body)?;
        return Some(Term::Length(Calc::Length(Length::Anchor(function.into())), 0));
    }
    let mut how = Rounding::Nearest;
    if name == "round" {
        body.skip_whitespace();
        if let Some(Token::Ident(word)) = body.peek()
            && let Some(rounding) = rounding(word)
        {
            how = rounding;
            body.next();
            body.skip_whitespace();
            if !body.eat(&Token::Comma) {
                return None;
            }
        }
    }
    let mut is_clamped = true;
    if name == "progress" {
        body.skip_whitespace();
        if matches!(body.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("no-clamp")) {
            body.next();
            is_clamped = false;
        }
    }
    let mut arguments =
        body.split_commas().into_iter().map(|c| sum(c, depth + 1)).collect::<Option<Vec<_>>>()?;
    let count = arguments.len();
    match name {
        "calc" | "-webkit-calc" if count == 1 => arguments.pop(),
        "min" | "max" | "hypot" => combine(name, arguments),
        "progress" => {
            let known = arguments.iter().map(constant).collect::<Option<Vec<_>>>()?;
            let [(value, kind), (start, first), (end, second)] = known[..] else { return None };
            let is_same = kind == first && kind == second;
            // No unit is a square or a part of one.
            let is_plain = matches!(kind.0, [0, 0, 0] | [1, 0, 0] | [0, 1, 0] | [0, 0, 1]);
            (is_same && is_plain)
                .then(|| Term::Scalar(progress([value, start, end].map(f64::from), is_clamped) as f32, 0))
        }
        "atan2" => {
            let known = arguments.iter().map(constant).collect::<Option<Vec<_>>>()?;
            let [(y, kind), (x, other)] = known[..] else { return None };
            (kind == other && !kind.1).then(|| Term::Scalar(y.atan2(x), 1))
        }
        "asin" | "acos" | "atan" => match arguments[..] {
            [Term::Scalar(n, 0)] => {
                let angle = match name {
                    "asin" => n.asin(),
                    "acos" => n.acos(),
                    _ => n.atan(),
                };
                Some(Term::Scalar(angle, 1))
            }
            _ => None,
        },
        "abs" => match arguments.pop().filter(|_| count == 1)? {
            Term::Scalar(n, power) => Some(Term::Scalar(n.abs(), power)),
            Term::Other(n, powers) => Some(Term::Other(n.abs(), powers)),
            Term::Length(calc, power) => Some(Term::Length(Calc::Abs(Box::new(calc)), power)),
        },
        "round" | "mod" | "rem" => {
            let how = match name {
                "mod" => Rounding::Mod,
                "rem" => Rounding::Rem,
                _ => how,
            };
            if name == "round" && count == 1 {
                arguments.push(Term::Scalar(1.0, 0));
            }
            match <[Term; 2]>::try_from(arguments).ok()? {
                [Term::Scalar(a, p), Term::Scalar(b, q)] if p == q => Some(Term::Scalar(round(how, a, b), p)),
                [Term::Other(a, p), Term::Other(b, q)] if p == q => Some(Term::Other(round(how, a, b), p)),
                [Term::Length(a, p), Term::Length(b, q)] if p == q => {
                    Some(Term::Length(Calc::Round(how, Box::new([a, b])), p))
                }
                _ => None,
            }
        }
        _ => {
            let numbers = arguments.iter().map(|term| match term {
                Term::Scalar(n, 0) => Some(*n),
                Term::Scalar(n, 1) if matches!(name, "sin" | "cos" | "tan" | "sign") => Some(*n),
                Term::Other(n, _) if name == "sign" => Some(*n),
                _ => None,
            });
            number_function(name, &numbers.collect::<Option<Vec<_>>>()?).map(|n| Term::Scalar(n, 0))
        }
    }
}

/// Either end can be open. A maximum below the minimum loses to it.
fn clamp(body: Cursor, depth: usize) -> Option<Term> {
    let [low, value, high] = body.split_commas()[..] else { return None };
    let is_open = |mut end: Cursor| {
        end.trim();
        matches!(end.tokens(), [Token::Ident(word)] if word.eq_ignore_ascii_case("none"))
    };
    let mut value = sum(value, depth + 1)?;
    if !is_open(high) {
        value = combine("min", vec![value, sum(high, depth + 1)?])?;
    }
    if !is_open(low) {
        value = combine("max", vec![sum(low, depth + 1)?, value])?;
    }
    Some(value)
}

/// An argument that is the same for every element, and what kind it is: its
/// dimensions, and whether it is a percentage.
fn constant(term: &Term) -> Option<(f32, (Powers, bool))> {
    if let Some((n, powers)) = term.amount() {
        return Some((n, (powers, false)));
    }
    let Term::Length(calc, power) = term else { return None };
    let percent = |length: &Length| match length {
        Length::Percent(n) => *n,
        _ => 0.0,
    };
    calc.is_percentage().then(|| (calc.compute(&percent), ([*power, 1, 0], true)))
}

pub(crate) fn rounding(word: &str) -> Option<Rounding> {
    Some(match word.to_ascii_lowercase().as_str() {
        "nearest" => Rounding::Nearest,
        "up" => Rounding::Up,
        "down" => Rounding::Down,
        "to-zero" => Rounding::ToZero,
        _ => return None,
    })
}

fn number_function(name: &str, arguments: &[f32]) -> Option<f32> {
    Some(match (name, arguments) {
        ("sqrt", [n]) => n.sqrt(),
        ("pow", [n, power]) => n.powf(*power),
        ("exp", [n]) => n.exp(),
        ("log", [n]) => n.ln(),
        ("log", [n, base]) => n.log(*base),
        ("sin", [n]) => n.sin(),
        ("cos", [n]) => n.cos(),
        ("tan", [n]) => n.tan(),
        ("sign", [n]) => {
            if *n == 0.0 || n.is_nan() {
                *n
            } else {
                n.signum()
            }
        }
        _ => return None,
    })
}

/// Joins arguments that must all be of the same type.
fn combine(name: &str, arguments: Vec<Term>) -> Option<Term> {
    let power = arguments.first()?.angle_power();
    let mut numbers = Vec::new();
    // How many of those there are that are neither, and what they are.
    let (mut others, mut other): (usize, Option<Powers>) = (0, None);
    let mut lengths = Vec::new();
    for argument in arguments {
        match argument {
            Term::Scalar(n, p) if p == power && other.is_none() => numbers.push(n),
            Term::Length(calc, p) if p == power && other.is_none() => lengths.push(calc),
            Term::Other(n, p) if other.is_none_or(|own| own == p) && numbers.len() == others => {
                numbers.push(n);
                others += 1;
                other = Some(p);
            }
            _ => return None,
        }
    }
    if lengths.is_empty() {
        let numbers = numbers.into_iter();
        let result = match name {
            "min" => extremum(numbers, f32::min),
            "max" => extremum(numbers, f32::max),
            _ => numbers.map(|n| n * n).sum::<f32>().sqrt(),
        };
        return Some(Term::new(result, other.unwrap_or([power, 0, 0])));
    }
    match name {
        _ if !numbers.is_empty() => None,
        "hypot" if lengths.iter().all(|calc| calc.all(&|length| matches!(length, Length::Px(_)))) => {
            let squares = lengths.iter().map(|calc| {
                calc.compute(&|length| match length {
                    Length::Px(n) => *n,
                    _ => 0.0,
                })
            });
            let total = squares.map(|n| n * n).sum::<f32>().sqrt();
            Some(Term::Length(Calc::Length(Length::Px(total)), power))
        }
        "min" => Some(Term::Length(Calc::Min(lengths), power)),
        "max" => Some(Term::Length(Calc::Max(lengths), power)),
        _ => None,
    }
}

/// `a + b - c`. The operators need white space around them.
fn sum(mut cursor: Cursor, depth: usize) -> Option<Term> {
    cursor.skip_whitespace();
    let mut total = product(&mut cursor, depth)?;
    loop {
        let spaced = cursor.skip_whitespace();
        let negative = match cursor.next() {
            None => return Some(total),
            Some(Token::Delim('+')) => false,
            Some(Token::Delim('-')) => true,
            Some(_) => return None,
        };
        if !spaced || !cursor.skip_whitespace() {
            return None;
        }
        total = match (total, product(&mut cursor, depth)?) {
            (Term::Scalar(a, p), Term::Scalar(b, q)) if p == q => {
                Term::Scalar(if negative { a - b } else { a + b }, p)
            }
            (Term::Other(a, p), Term::Other(b, q)) if p == q => {
                Term::Other(if negative { a - b } else { a + b }, p)
            }
            (Term::Length(a, p), Term::Length(b, q)) if p == q => {
                let b = if negative { Calc::Scale(-1.0, Box::new(b)) } else { b };
                let sum = match a {
                    Calc::Sum(mut list) => {
                        list.push(b);
                        Calc::Sum(list)
                    }
                    a => Calc::Sum(vec![a, b]),
                };
                Term::Length(sum, p)
            }
            _ => return None,
        };
    }
}

/// `a * b / c`. Accumulate scalar factors and their dimensions separately
/// from the one length or percentage that may still depend on layout.
fn product(cursor: &mut Cursor, depth: usize) -> Option<Term> {
    let mut factor = 1.0;
    let mut powers: Powers = [0; 3];
    let mut length = None;
    let mut divide = false;
    loop {
        let (n, own) = match value(cursor, depth)? {
            Term::Length(calc, power) if !divide && length.is_none() => {
                length = Some(calc);
                (1.0, [power, 0, 0])
            }
            // Of more than one length, all have to be known.
            term => term.amount()?,
        };
        if divide {
            factor /= n;
        } else {
            factor *= n;
        }
        for (power, own) in powers.iter_mut().zip(own) {
            *power = if divide { power.checked_sub(own)? } else { power.checked_add(own)? };
        }
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        divide = match ahead.next() {
            Some(Token::Delim('*')) => false,
            Some(Token::Delim('/')) => true,
            _ => break,
        };
        ahead.skip_whitespace();
        *cursor = ahead;
    }
    // At most one scale node even for very long products.
    let [power, pixels, seconds] = powers;
    Some(match length {
        None => Term::new(factor, powers),
        Some(calc) if pixels != 0 || seconds != 0 => {
            let (n, _) = Term::Length(calc, power).amount()?;
            Term::new(factor * n, [power, pixels.checked_add(1)?, seconds])
        }
        Some(calc) if factor == 1.0 => Term::Length(calc, power),
        Some(calc) => Term::Length(Calc::Scale(factor, Box::new(calc)), power),
    })
}

fn value(cursor: &mut Cursor, depth: usize) -> Option<Term> {
    match cursor.peek()? {
        Token::Number(n) => {
            cursor.next();
            Some(Term::Scalar(*n, 0))
        }
        Token::OpenParen => {
            cursor.next();
            let body = cursor.block(&Token::CloseParen);
            if depth > MAX_DEPTH { None } else { sum(body, depth + 1) }
        }
        Token::Function(name) => {
            cursor.next();
            function(name, cursor.block(&Token::CloseParen), depth + 1)
        }
        Token::Ident(word) => {
            let n = match word.to_ascii_lowercase().as_str() {
                "pi" => std::f32::consts::PI,
                "e" => std::f32::consts::E,
                "infinity" => f32::INFINITY,
                "-infinity" => f32::NEG_INFINITY,
                "nan" => f32::NAN,
                _ => return None,
            };
            cursor.next();
            Some(Term::Scalar(n, 0))
        }
        Token::Dimension(n, unit) if angle(*n, unit).is_some() => {
            cursor.next();
            angle(*n, unit).map(|angle| Term::Scalar(angle, 1))
        }
        Token::Dimension(n, unit) if unit.eq_ignore_ascii_case("s") || unit.eq_ignore_ascii_case("ms") => {
            cursor.next();
            Some(Term::Other(if unit.len() == 1 { *n } else { *n / 1000.0 }, [0, 0, 1]))
        }
        _ => super::property::simple_length(cursor).map(|l| Term::Length(Calc::Length(l), 0)),
    }
}

/// An angle in degrees, as exact as it is written.
pub fn degrees(n: f32, unit: &str) -> Option<f64> {
    let n = f64::from(n);
    Some(match unit {
        "deg" => n,
        "grad" => n * 0.9,
        "turn" => n * 360.0,
        "rad" => n.to_degrees(),
        _ => return None,
    })
}

/// An angle in radians, which is also what `sin()` makes of a plain number.
pub fn angle(n: f32, unit: &str) -> Option<f32> {
    Some(match unit {
        "deg" => n.to_radians(),
        "grad" => (n * 0.9).to_radians(),
        "turn" => n * std::f32::consts::TAU,
        "rad" => n,
        _ => return None,
    })
}
