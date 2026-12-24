//! Math functions: <https://drafts.csswg.org/css-values/#math>
//!
//! A math function becomes a calculation tree whose leaves keep their units.
//! Parsing checks the types of every operation; the tree is simplified as far
//! as the units allow, and is only worked out to a number when a property
//! needs one or when an element lets the units resolve.

use super::{FontUnit, Length, ViewportUnit};
use crate::syntax::{Cursor, Token};

/// How deeply math functions and parentheses may nest.
const MAX_DEPTH: usize = 32;

/// A rounding strategy for `round()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    Nearest,
    Up,
    Down,
    ToZero,
    Mod,
    Rem,
}

/// A math function that has not become a plain value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathFn {
    Min,
    Max,
    Clamp,
    Round(Rounding),
    Mod,
    Rem,
    Abs,
    Sign,
    Hypot,
    Sqrt,
    Pow,
    Exp,
    Log,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Progress { no_clamp: bool },
}

impl MathFn {
    fn name(self) -> &'static str {
        match self {
            Self::Min => "min",
            Self::Max => "max",
            Self::Clamp => "clamp",
            Self::Round(_) => "round",
            Self::Mod => "mod",
            Self::Rem => "rem",
            Self::Abs => "abs",
            Self::Sign => "sign",
            Self::Hypot => "hypot",
            Self::Sqrt => "sqrt",
            Self::Pow => "pow",
            Self::Exp => "exp",
            Self::Log => "log",
            Self::Sin => "sin",
            Self::Cos => "cos",
            Self::Tan => "tan",
            Self::Asin => "asin",
            Self::Acos => "acos",
            Self::Atan => "atan",
            Self::Atan2 => "atan2",
            Self::Progress { .. } => "progress",
        }
    }
}

/// A calculation tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    Number(f32),
    /// A length, or a percentage in a length.
    Length(Length),
    /// Degrees, clockwise.
    Angle(f32),
    /// Seconds.
    Time(f32),
    Frequency(f32),
    /// Dots per CSS pixel.
    Resolution(f32),
    Flex(f32),
    Sum(Vec<Calc>),
    Product(Vec<Calc>),
    Negate(Box<Calc>),
    Invert(Box<Calc>),
    /// Kept for values made by interpolation, which multiply a whole tree.
    Scale(f32, Box<Calc>),
    Call(MathFn, Vec<Calc>),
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
    /// Replaces every length leaf.
    pub fn map(&self, leaf: &impl Fn(&Length) -> Length) -> Self {
        let all = |list: &[Self]| list.iter().map(|c| c.map(leaf)).collect();
        match self {
            Self::Number(n) => Self::Number(*n),
            Self::Length(length) => Self::Length(leaf(length)),
            Self::Angle(a) => Self::Angle(*a),
            Self::Time(t) => Self::Time(*t),
            Self::Frequency(f) => Self::Frequency(*f),
            Self::Resolution(r) => Self::Resolution(*r),
            Self::Flex(f) => Self::Flex(*f),
            Self::Sum(list) => Self::Sum(all(list)),
            Self::Product(list) => Self::Product(all(list)),
            Self::Negate(inner) => Self::Negate(Box::new(inner.map(leaf))),
            Self::Invert(inner) => Self::Invert(Box::new(inner.map(leaf))),
            Self::Scale(factor, inner) => Self::Scale(*factor, Box::new(inner.map(leaf))),
            Self::Call(function, args) => Self::Call(*function, all(args)),
        }
    }

    /// The same for something this many times as large, once it is computed.
    pub fn zoomed(&self, by: f32) -> Self {
        self.map(&|leaf| match leaf {
            Length::Px(px) => Length::Px(px * by),
            other => other.clone(),
        })
    }

    pub fn has_percentage(&self) -> bool {
        match self {
            Self::Length(Length::Percent(_)) => true,
            Self::Length(_) => false,
            Self::Sum(list) | Self::Product(list) => list.iter().any(Self::has_percentage),
            Self::Negate(inner) | Self::Invert(inner) | Self::Scale(_, inner) => inner.has_percentage(),
            Self::Call(_, args) => args.iter().any(Self::has_percentage),
            _ => false,
        }
    }

    /// Whether every length in this is a percentage, so it can be worked out
    /// without knowing an element.
    fn has_only_percent_values(&self) -> bool {
        match self {
            Self::Length(Length::Percent(_)) | Self::Number(_) => true,
            Self::Length(_) => false,
            Self::Angle(_) | Self::Time(_) | Self::Frequency(_) | Self::Resolution(_) | Self::Flex(_) => true,
            Self::Sum(list) | Self::Product(list) => list.iter().all(Self::has_only_percent_values),
            Self::Negate(inner) | Self::Invert(inner) | Self::Scale(_, inner) => {
                inner.has_only_percent_values()
            }
            Self::Call(_, args) => args.iter().all(Self::has_only_percent_values),
        }
    }

    /// Whether some part is not a number, which makes all of it zero.
    pub fn is_nan(&self) -> bool {
        self.eval(&|length| leaf_number(length)).is_nan()
    }

    /// The result in pixels, given what each leaf comes to.
    pub fn evaluate(&self, leaf: &impl Fn(&Length) -> f32) -> f32 {
        finite(self.compute(leaf))
    }

    /// The same, but it may not be finite.
    pub fn compute(&self, leaf: &impl Fn(&Length) -> f32) -> f32 {
        self.eval(leaf) as f32
    }

    fn eval(&self, leaf: &impl Fn(&Length) -> f32) -> f64 {
        match self {
            Self::Number(n) => f64::from(*n),
            Self::Length(length) => f64::from(leaf(length)),
            Self::Angle(a) | Self::Time(a) | Self::Frequency(a) | Self::Resolution(a) | Self::Flex(a) => {
                f64::from(*a)
            }
            Self::Sum(list) => list.iter().map(|c| c.eval(leaf)).sum(),
            Self::Product(list) => list.iter().map(|c| c.eval(leaf)).product(),
            Self::Negate(inner) => -inner.eval(leaf),
            Self::Invert(inner) => 1.0 / inner.eval(leaf),
            Self::Scale(factor, inner) => f64::from(*factor) * inner.eval(leaf),
            Self::Call(function, args) => {
                let values: Vec<f64> = args.iter().map(|arg| arg.eval(leaf)).collect();
                eval_call(*function, &values, args)
            }
        }
    }
}

fn leaf_number(length: &Length) -> f32 {
    match *length {
        Length::Px(n)
        | Length::Em(n)
        | Length::Rem(n)
        | Length::Font(n, _)
        | Length::RootFont(n, _)
        | Length::Vw(n)
        | Length::Vh(n)
        | Length::Vmin(n)
        | Length::Vmax(n)
        | Length::Vi(n)
        | Length::Vb(n)
        | Length::Percent(n) => n,
        Length::Viewport(n, _) => n,
        Length::Calc(_) => 0.0,
    }
}

/// Overflow and division by zero must not spread through layout.
pub fn finite(value: f32) -> f32 {
    if value.is_nan() { 0.0 } else { value.clamp(-1e9, 1e9) }
}

/// A number as CSS writes it: at most six digits after the point.
pub(crate) fn format_number(n: f32) -> String {
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.is_infinite() {
        return if n.is_sign_negative() { "-infinity".to_owned() } else { "infinity".to_owned() };
    }
    let text = format!("{:.6}", f64::from(n));
    // What was written with few digits is shown with few digits.
    let short = n.to_string();
    let text = if short.len() < text.len() && !short.contains('e') { short } else { text };
    if !text.contains('.') {
        return text;
    }
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if matches!(text, "-0" | "") { "0".to_owned() } else { text.to_owned() }
}

/// The unit of a leaf, to check arithmetic and combine like with like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LengthKey {
    Px,
    Em,
    Rem,
    Font(FontUnit),
    RootFont(FontUnit),
    Vw,
    Vh,
    Vmin,
    Vmax,
    Vi,
    Vb,
    Viewport(ViewportUnit),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitKey {
    Number,
    Percent,
    Length(LengthKey),
    Angle,
    Time,
    Frequency,
    Resolution,
    Flex,
}

impl UnitKey {
    fn text(self) -> &'static str {
        match self {
            Self::Number => "",
            Self::Percent => "%",
            Self::Length(LengthKey::Px) => "px",
            Self::Length(LengthKey::Em) => "em",
            Self::Length(LengthKey::Rem) => "rem",
            Self::Length(LengthKey::Font(FontUnit::X)) => "ex",
            Self::Length(LengthKey::Font(FontUnit::Zero)) => "ch",
            Self::Length(LengthKey::Font(FontUnit::Capital)) => "cap",
            Self::Length(LengthKey::Font(FontUnit::Ideograph)) => "ic",
            Self::Length(LengthKey::Font(FontUnit::Line)) => "lh",
            Self::Length(LengthKey::Font(FontUnit::Script)) => "em",
            Self::Length(LengthKey::Font(FontUnit::InnerScript)) => "em",
            Self::Length(LengthKey::RootFont(FontUnit::X)) => "rex",
            Self::Length(LengthKey::RootFont(FontUnit::Zero)) => "rch",
            Self::Length(LengthKey::RootFont(FontUnit::Capital)) => "rcap",
            Self::Length(LengthKey::RootFont(FontUnit::Ideograph)) => "ric",
            Self::Length(LengthKey::RootFont(FontUnit::Line)) => "rlh",
            Self::Length(LengthKey::RootFont(FontUnit::Script)) => "rem",
            Self::Length(LengthKey::RootFont(FontUnit::InnerScript)) => "rem",
            Self::Length(LengthKey::Vw) => "vw",
            Self::Length(LengthKey::Vh) => "vh",
            Self::Length(LengthKey::Vmin) => "vmin",
            Self::Length(LengthKey::Vmax) => "vmax",
            Self::Length(LengthKey::Vi) => "vi",
            Self::Length(LengthKey::Vb) => "vb",
            Self::Length(LengthKey::Viewport(unit)) => unit.name(),
            Self::Angle => "deg",
            Self::Time => "s",
            Self::Frequency => "Hz",
            Self::Resolution => "dppx",
            Self::Flex => "fr",
        }
    }

    /// Where a term belongs in the order that serialization sorts by.
    fn order(self) -> (u8, &'static str) {
        match self {
            Self::Number => (0, ""),
            Self::Percent => (1, ""),
            other => (2, other.text()),
        }
    }
}

/// The length unit of a plain length leaf.
fn length_key(length: &Length) -> Option<LengthKey> {
    Some(match length {
        Length::Px(_) => LengthKey::Px,
        Length::Em(_) => LengthKey::Em,
        Length::Rem(_) => LengthKey::Rem,
        Length::Font(_, FontUnit::X) => LengthKey::Font(FontUnit::X),
        Length::Font(_, FontUnit::Zero) => LengthKey::Font(FontUnit::Zero),
        Length::Font(_, FontUnit::Capital) => LengthKey::Font(FontUnit::Capital),
        Length::Font(_, FontUnit::Ideograph) => LengthKey::Font(FontUnit::Ideograph),
        Length::Font(_, FontUnit::Line) => LengthKey::Font(FontUnit::Line),
        Length::Font(_, FontUnit::Script) => LengthKey::Font(FontUnit::Script),
        Length::Font(_, FontUnit::InnerScript) => LengthKey::Font(FontUnit::InnerScript),
        Length::RootFont(_, FontUnit::X) => LengthKey::RootFont(FontUnit::X),
        Length::RootFont(_, FontUnit::Zero) => LengthKey::RootFont(FontUnit::Zero),
        Length::RootFont(_, FontUnit::Capital) => LengthKey::RootFont(FontUnit::Capital),
        Length::RootFont(_, FontUnit::Ideograph) => LengthKey::RootFont(FontUnit::Ideograph),
        Length::RootFont(_, FontUnit::Line) => LengthKey::RootFont(FontUnit::Line),
        Length::RootFont(_, FontUnit::Script) => LengthKey::RootFont(FontUnit::Script),
        Length::RootFont(_, FontUnit::InnerScript) => LengthKey::RootFont(FontUnit::InnerScript),
        Length::Vw(_) => LengthKey::Vw,
        Length::Vh(_) => LengthKey::Vh,
        Length::Vmin(_) => LengthKey::Vmin,
        Length::Vmax(_) => LengthKey::Vmax,
        Length::Vi(_) => LengthKey::Vi,
        Length::Vb(_) => LengthKey::Vb,
        Length::Viewport(_, unit) => LengthKey::Viewport(*unit),
        Length::Percent(_) | Length::Calc(_) => return None,
    })
}

fn length_with(length: &Length, value: f32) -> Option<Length> {
    Some(match length {
        Length::Px(_) => Length::Px(value),
        Length::Em(_) => Length::Em(value),
        Length::Rem(_) => Length::Rem(value),
        Length::Font(_, unit) => Length::Font(value, *unit),
        Length::RootFont(_, unit) => Length::RootFont(value, *unit),
        Length::Vw(_) => Length::Vw(value),
        Length::Vh(_) => Length::Vh(value),
        Length::Vmin(_) => Length::Vmin(value),
        Length::Vmax(_) => Length::Vmax(value),
        Length::Vi(_) => Length::Vi(value),
        Length::Vb(_) => Length::Vb(value),
        Length::Viewport(_, unit) => Length::Viewport(value, *unit),
        Length::Percent(_) | Length::Calc(_) => return None,
    })
}

impl Calc {
    /// The unit and number of a plain leaf.
    fn leaf(&self) -> Option<(UnitKey, f32)> {
        Some(match self {
            Self::Number(n) => (UnitKey::Number, *n),
            Self::Length(Length::Percent(p)) => (UnitKey::Percent, *p),
            Self::Length(length) => (UnitKey::Length(length_key(length)?), leaf_number(length)),
            Self::Angle(a) => (UnitKey::Angle, *a),
            Self::Time(t) => (UnitKey::Time, *t),
            Self::Frequency(f) => (UnitKey::Frequency, *f),
            Self::Resolution(r) => (UnitKey::Resolution, *r),
            Self::Flex(f) => (UnitKey::Flex, *f),
            _ => return None,
        })
    }

    fn from_leaf(key: UnitKey, value: f32) -> Self {
        match key {
            UnitKey::Number => Self::Number(value),
            UnitKey::Percent => Self::Length(Length::Percent(value)),
            UnitKey::Length(key) => {
                let length = match key {
                    LengthKey::Px => Length::Px(value),
                    LengthKey::Em => Length::Em(value),
                    LengthKey::Rem => Length::Rem(value),
                    LengthKey::Font(unit) => Length::Font(value, unit),
                    LengthKey::RootFont(unit) => Length::RootFont(value, unit),
                    LengthKey::Vw => Length::Vw(value),
                    LengthKey::Vh => Length::Vh(value),
                    LengthKey::Vmin => Length::Vmin(value),
                    LengthKey::Vmax => Length::Vmax(value),
                    LengthKey::Vi => Length::Vi(value),
                    LengthKey::Vb => Length::Vb(value),
                    LengthKey::Viewport(unit) => Length::Viewport(value, unit),
                };
                Self::Length(length)
            }
            UnitKey::Angle => Self::Angle(value),
            UnitKey::Time => Self::Time(value),
            UnitKey::Frequency => Self::Frequency(value),
            UnitKey::Resolution => Self::Resolution(value),
            UnitKey::Flex => Self::Flex(value),
        }
    }
}

/// How percentages are typed in the place a math function is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    /// A length or percentage, as in `width`. Percentages are lengths.
    Length,
    /// A number or percentage, as in opacity.
    Percent,
    /// No percentages, as in an angle or a plain number.
    None,
}

/// How percentages are typed for a property that needs a math function worked
/// out into a single value.
pub(crate) fn math_hint(property: &str) -> Hint {
    match property {
        "opacity"
        | "shape-image-threshold"
        | "fill-opacity"
        | "stroke-opacity"
        | "flood-opacity"
        | "stop-opacity"
        | "scale"
        | "font-width"
        | "font-stretch" => Hint::Percent,
        "line-height" => Hint::Length,
        _ => Hint::None,
    }
}

/// The exponents of the base types of a calculation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Type {
    e: [i8; 7],
}

const LENGTH: usize = 0;
const ANGLE: usize = 1;
const TIME: usize = 2;
const FREQUENCY: usize = 3;
const RESOLUTION: usize = 4;
const FLEX: usize = 5;
const PERCENT: usize = 6;

impl Type {
    fn empty() -> Self {
        Self { e: [0; 7] }
    }

    fn of(index: usize) -> Self {
        let mut e = [0; 7];
        e[index] = 1;
        Self { e }
    }

    fn is_number(self) -> bool {
        self.e.iter().all(|&n| n == 0)
    }

    fn is(self, index: usize) -> bool {
        self.e[index] == 1 && self.e.iter().enumerate().all(|(i, &n)| i == index || n == 0)
    }

    /// The common type of two values that are added or compared.
    fn add(self, other: Self) -> Option<Self> {
        if self.e == other.e {
            return Some(self);
        }
        // A percentage can join a value of a non-number type.
        let pure = |ty: Self, index: usize| ty.is(index);
        for index in [LENGTH, ANGLE, TIME, FREQUENCY, RESOLUTION, FLEX] {
            if (pure(self, PERCENT) && other.is(index)) || (pure(other, PERCENT) && self.is(index)) {
                return Some(other.max_by_sum(self, index));
            }
        }
        None
    }

    fn max_by_sum(self, other: Self, index: usize) -> Self {
        if self.e[index] == 1 { self } else { other }
    }

    fn multiply(self, other: Self) -> Option<Self> {
        let mut e = [0; 7];
        for (slot, (a, b)) in e.iter_mut().zip(self.e.iter().zip(other.e.iter())) {
            let n = i16::from(*a) + i16::from(*b);
            *slot = i8::try_from(n).ok()?;
        }
        Some(Self { e })
    }

    fn invert(self) -> Self {
        Self { e: self.e.map(|n| -n) }
    }
}

/// Reads a length or percentage, or a math function for one.
pub fn parse_length(cursor: &mut Cursor) -> Option<Length> {
    match math(cursor, Hint::Length)? {
        (calc, ty) if ty.is(LENGTH) => {
            let calc = simplify(calc);
            Some(match calc {
                Calc::Length(length) => length,
                other => Length::Calc(other.into()),
            })
        }
        _ => None,
    }
}

/// Reads a plain number, or a math function for one.
pub fn parse_number(cursor: &mut Cursor) -> Option<f32> {
    let (calc, ty) = math(cursor, Hint::None)?;
    if !ty.is_number() {
        return None;
    }
    let calc = simplify(calc);
    match calc {
        Calc::Number(n) => Some(finite(n)),
        _ => None,
    }
}

/// Reads a number, or a percentage as a part of one.
pub fn share(cursor: &mut Cursor) -> Option<f32> {
    match cursor.peek()? {
        Token::Number(n) => {
            let n = *n;
            cursor.next();
            return Some(n);
        }
        Token::Percentage(percent) => {
            let percent = *percent;
            cursor.next();
            return Some(percent / 100.0);
        }
        _ => {}
    }
    let (calc, ty) = math(cursor, Hint::Percent)?;
    let calc = simplify(calc);
    match (calc, ty.e) {
        (Calc::Number(n), e) if e.iter().all(|&n| n == 0) => Some(finite(n)),
        (Calc::Length(Length::Percent(p)), e) if ty_is_percent(&e) => Some(finite(p / 100.0)),
        (other, e) if ty_is_percent(&e) && other.has_only_percent_values() => {
            // A percentage built by an operation that could not be folded.
            Some(finite(other.compute(&leaf_number) / 100.0))
        }
        _ => None,
    }
}

fn ty_is_percent(e: &[i8; 7]) -> bool {
    e[PERCENT] == 1 && e.iter().enumerate().all(|(i, &n)| i == PERCENT || n == 0)
}

/// Reads an angle, in radians.
pub fn parse_angle(cursor: &mut Cursor) -> Option<f32> {
    let (calc, ty) = math(cursor, Hint::None)?;
    if !ty.is(ANGLE) {
        return None;
    }
    let calc = simplify(calc);
    match calc {
        Calc::Angle(degrees) => Some(degrees.to_radians()),
        other => Some(other.compute(&leaf_number).to_radians()),
    }
}

/// Reads a time, in milliseconds.
pub fn parse_time(cursor: &mut Cursor) -> Option<f64> {
    let (calc, ty) = math(cursor, Hint::None)?;
    if !ty.is(TIME) {
        return None;
    }
    let calc = simplify(calc);
    let seconds = match calc {
        Calc::Time(seconds) => f64::from(seconds),
        other => other.compute(&leaf_number) as f64,
    };
    Some(seconds * 1000.0)
}

/// Reads a resolution, in dots per CSS pixel.
pub fn parse_resolution(cursor: &mut Cursor) -> Option<f32> {
    if let Some(Token::Dimension(n, unit)) = cursor.peek() {
        let dppx = resolution_dppx(&unit.to_ascii_lowercase())?;
        let n = *n;
        cursor.next();
        return Some(n * dppx);
    }
    let (calc, ty) = math(cursor, Hint::None)?;
    if !ty.is(RESOLUTION) {
        return None;
    }
    let calc = simplify(calc);
    Some(match calc {
        Calc::Resolution(dppx) => dppx,
        other => other.compute(&leaf_number),
    })
}

/// Whether what is in a function is worked out, or replaced by something else.
pub fn is_calculated(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        &*name,
        "calc"
            | "-webkit-calc"
            | "min"
            | "max"
            | "clamp"
            | "hypot"
            | "abs"
            | "sign"
            | "round"
            | "mod"
            | "rem"
            | "sqrt"
            | "pow"
            | "exp"
            | "log"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "atan2"
            | "progress"
            | "var"
            | "env"
            | "attr"
    )
}

pub(crate) fn is_math_function(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        &*name,
        "calc"
            | "-webkit-calc"
            | "min"
            | "max"
            | "clamp"
            | "hypot"
            | "abs"
            | "sign"
            | "round"
            | "mod"
            | "rem"
            | "sqrt"
            | "pow"
            | "exp"
            | "log"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "atan2"
            | "progress"
    )
}

/// Reads a math function at the cursor, with the given percent typing.
fn math(cursor: &mut Cursor, hint: Hint) -> Option<(Calc, Type)> {
    let mut ahead = *cursor;
    let Token::Function(name) = ahead.next()? else { return None };
    if !is_math_function(name) {
        return None;
    }
    let body = ahead.block(&Token::CloseParen);
    let result = function(name, body, hint, 0)?;
    *cursor = ahead;
    Some(result)
}

fn function(name: &str, mut body: Cursor, hint: Hint, depth: usize) -> Option<(Calc, Type)> {
    if depth > MAX_DEPTH {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let mut strategy = None;
    let mut no_clamp = false;
    if lower == "round" {
        body.skip_whitespace();
        if let Some(Token::Ident(word)) = body.peek()
            && let Some(how) = rounding(word)
        {
            strategy = Some(how);
            body.next();
            body.skip_whitespace();
            if !body.eat(&Token::Comma) {
                return None;
            }
        }
    } else if lower == "progress" {
        body.skip_whitespace();
        if let Some(Token::Ident(word)) = body.peek()
            && word.eq_ignore_ascii_case("no-clamp")
        {
            no_clamp = true;
            body.next();
            body.skip_whitespace();
        }
    }
    let parts = body.split_commas();
    match lower.as_str() {
        "calc" | "-webkit-calc" => {
            if parts.len() != 1 {
                return None;
            }
            sum(parts.into_iter().next()?, hint, depth + 1)
        }
        "min" | "max" => {
            let mut arguments = Vec::new();
            let mut ty: Option<Type> = None;
            for part in parts {
                let (calc, argument_type) = sum(part, hint, depth + 1)?;
                ty = Some(match ty {
                    None => argument_type,
                    Some(known) => known.add(argument_type)?,
                });
                arguments.push(calc);
            }
            let ty = ty?;
            if arguments.is_empty() {
                return None;
            }
            let function = if lower == "min" { MathFn::Min } else { MathFn::Max };
            Some((Calc::Call(function, arguments), ty))
        }
        "clamp" => {
            if parts.len() != 3 {
                return None;
            }
            let mut arguments = Vec::new();
            let mut ty: Option<Type> = None;
            for (index, part) in parts.into_iter().enumerate() {
                let mut part = part;
                part.trim();
                let is_none =
                    matches!(part.tokens(), [Token::Ident(word)] if word.eq_ignore_ascii_case("none"));
                if is_none {
                    if index == 1 {
                        return None;
                    }
                    arguments.push(None);
                    continue;
                }
                let (calc, argument_type) = sum(part, hint, depth + 1)?;
                ty = Some(match ty {
                    None => argument_type,
                    Some(known) => known.add(argument_type)?,
                });
                arguments.push(Some(calc));
            }
            let [least, value, most] = <[Option<Calc>; 3]>::try_from(arguments).ok()?;
            let value = value?;
            let value_ty = ty?;
            Some(match (least, most) {
                (None, None) => (value, value_ty),
                (None, Some(most)) => (Calc::Call(MathFn::Min, vec![value, most]), value_ty),
                (Some(least), None) => (Calc::Call(MathFn::Max, vec![least, value]), value_ty),
                (Some(least), Some(most)) => (Calc::Call(MathFn::Clamp, vec![least, value, most]), value_ty),
            })
        }
        "round" | "mod" | "rem" => {
            let mut arguments = Vec::new();
            let mut ty: Option<Type> = None;
            for part in parts {
                let (calc, argument_type) = sum(part, hint, depth + 1)?;
                ty = Some(match ty {
                    None => argument_type,
                    Some(known) => known.add(argument_type)?,
                });
                arguments.push(calc);
            }
            let ty = ty?;
            if lower == "round" {
                if arguments.len() == 1 {
                    if !ty.is_number() {
                        return None;
                    }
                    arguments.push(Calc::Number(1.0));
                } else if arguments.len() != 2 {
                    return None;
                }
                let how = strategy.unwrap_or(Rounding::Nearest);
                Some((Calc::Call(MathFn::Round(how), arguments), ty))
            } else {
                if arguments.len() != 2 {
                    return None;
                }
                let function = if lower == "mod" { MathFn::Mod } else { MathFn::Rem };
                Some((Calc::Call(function, arguments), ty))
            }
        }
        "abs" => {
            let [part] = <[Cursor; 1]>::try_from(parts).ok()?;
            let (calc, ty) = sum(part, hint, depth + 1)?;
            Some((Calc::Call(MathFn::Abs, vec![calc]), ty))
        }
        "sign" => {
            let [part] = <[Cursor; 1]>::try_from(parts).ok()?;
            let (calc, ty) = sum(part, hint, depth + 1)?;
            let _ = ty;
            Some((Calc::Call(MathFn::Sign, vec![calc]), Type::empty()))
        }
        "hypot" => {
            if parts.is_empty() {
                return None;
            }
            let mut arguments = Vec::new();
            let mut ty: Option<Type> = None;
            for part in parts {
                let (calc, argument_type) = sum(part, hint, depth + 1)?;
                ty = Some(match ty {
                    None => argument_type,
                    Some(known) => known.add(argument_type)?,
                });
                arguments.push(calc);
            }
            Some((Calc::Call(MathFn::Hypot, arguments), ty?))
        }
        "sqrt" | "exp" | "log" => {
            let count = parts.len();
            if (lower == "log" && !(count == 1 || count == 2)) || (lower != "log" && count != 1) {
                return None;
            }
            let mut arguments = Vec::new();
            for part in parts {
                let (calc, ty) = sum(part, hint, depth + 1)?;
                if !ty.is_number() {
                    return None;
                }
                arguments.push(calc);
            }
            let function = match lower.as_str() {
                "sqrt" => MathFn::Sqrt,
                "exp" => MathFn::Exp,
                _ => MathFn::Log,
            };
            Some((Calc::Call(function, arguments), Type::empty()))
        }
        "pow" => {
            let [first, second] = <[Cursor; 2]>::try_from(parts).ok()?;
            let (first, first_ty) = sum(first, hint, depth + 1)?;
            let (second, second_ty) = sum(second, hint, depth + 1)?;
            if !first_ty.is_number() || !second_ty.is_number() {
                return None;
            }
            Some((Calc::Call(MathFn::Pow, vec![first, second]), Type::empty()))
        }
        "sin" | "cos" | "tan" => {
            let [part] = <[Cursor; 1]>::try_from(parts).ok()?;
            let (calc, ty) = sum(part, hint, depth + 1)?;
            if !(ty.is_number() || ty.is(ANGLE)) {
                return None;
            }
            let function = match lower.as_str() {
                "sin" => MathFn::Sin,
                "cos" => MathFn::Cos,
                _ => MathFn::Tan,
            };
            Some((Calc::Call(function, vec![calc]), Type::empty()))
        }
        "asin" | "acos" | "atan" => {
            let [part] = <[Cursor; 1]>::try_from(parts).ok()?;
            let (calc, ty) = sum(part, hint, depth + 1)?;
            if !ty.is_number() {
                return None;
            }
            let function = match lower.as_str() {
                "asin" => MathFn::Asin,
                "acos" => MathFn::Acos,
                _ => MathFn::Atan,
            };
            Some((Calc::Call(function, vec![calc]), Type::of(ANGLE)))
        }
        "atan2" => {
            let [first, second] = <[Cursor; 2]>::try_from(parts).ok()?;
            let (first, first_ty) = sum(first, hint, depth + 1)?;
            let (second, second_ty) = sum(second, hint, depth + 1)?;
            first_ty.add(second_ty)?;
            Some((Calc::Call(MathFn::Atan2, vec![first, second]), Type::of(ANGLE)))
        }
        "progress" => {
            if parts.len() != 3 {
                return None;
            }
            let mut arguments = Vec::new();
            let mut ty: Option<Type> = None;
            for part in parts {
                let (calc, argument_type) = sum(part, hint, depth + 1)?;
                ty = Some(match ty {
                    None => argument_type,
                    Some(known) => known.add(argument_type)?,
                });
                arguments.push(calc);
            }
            ty?;
            Some((Calc::Call(MathFn::Progress { no_clamp }, arguments), Type::empty()))
        }
        _ => None,
    }
}

fn rounding(word: &str) -> Option<Rounding> {
    Some(match word.to_ascii_lowercase().as_str() {
        "nearest" => Rounding::Nearest,
        "up" => Rounding::Up,
        "down" => Rounding::Down,
        "to-zero" => Rounding::ToZero,
        _ => return None,
    })
}

/// `a + b - c`. The operators need white space around them.
fn sum(mut cursor: Cursor, hint: Hint, depth: usize) -> Option<(Calc, Type)> {
    if depth > MAX_DEPTH {
        return None;
    }
    cursor.skip_whitespace();
    let (mut calc, mut ty) = product(&mut cursor, hint, depth)?;
    let mut terms = vec![calc];
    loop {
        let spaced = cursor.skip_whitespace();
        let negative = match cursor.next() {
            None => break,
            Some(Token::Delim('+')) => false,
            Some(Token::Delim('-')) => true,
            Some(_) => return None,
        };
        if !spaced || !cursor.skip_whitespace() {
            return None;
        }
        let (term, term_ty) = product(&mut cursor, hint, depth)?;
        ty = ty.add(term_ty)?;
        terms.push(if negative { Calc::Negate(Box::new(term)) } else { term });
    }
    calc = if terms.len() == 1 { terms.pop()? } else { Calc::Sum(terms) };
    Some((calc, ty))
}

/// `a * b / c`.
fn product(cursor: &mut Cursor, hint: Hint, depth: usize) -> Option<(Calc, Type)> {
    let (first, mut ty) = value(cursor, hint, depth)?;
    let mut factors = vec![first];
    loop {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        let divide = match ahead.next() {
            Some(Token::Delim('*')) => false,
            Some(Token::Delim('/')) => true,
            _ => break,
        };
        ahead.skip_whitespace();
        let (factor, factor_ty) = value(&mut ahead, hint, depth)?;
        ty = if divide { ty.multiply(factor_ty.invert())? } else { ty.multiply(factor_ty)? };
        factors.push(if divide { Calc::Invert(Box::new(factor)) } else { factor });
        *cursor = ahead;
    }
    let calc = if factors.len() == 1 { factors.pop()? } else { Calc::Product(factors) };
    Some((calc, ty))
}

fn value(cursor: &mut Cursor, hint: Hint, depth: usize) -> Option<(Calc, Type)> {
    if depth > MAX_DEPTH {
        return None;
    }
    match cursor.peek()? {
        Token::Number(n) => {
            let n = *n;
            cursor.next();
            Some((Calc::Number(n), Type::empty()))
        }
        Token::Percentage(percent) => {
            let percent = *percent;
            let ty = match hint {
                Hint::None => return None,
                Hint::Length => Type::of(LENGTH),
                // A percentage keeps its own type unless it is part of a length.
                Hint::Percent => Type::of(PERCENT),
            };
            cursor.next();
            Some((Calc::Length(Length::Percent(percent)), ty))
        }
        Token::OpenParen => {
            cursor.next();
            let body = cursor.block(&Token::CloseParen);
            sum(body, hint, depth + 1)
        }
        Token::Function(name) => {
            let name = name.clone();
            cursor.next();
            function(&name, cursor.block(&Token::CloseParen), hint, depth + 1)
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
            Some((Calc::Number(n), Type::empty()))
        }
        Token::Dimension(_, _) => {
            let (calc, ty) = dimension(cursor)?;
            Some((calc, ty))
        }
        _ => None,
    }
}

fn dimension(cursor: &mut Cursor) -> Option<(Calc, Type)> {
    let (n, unit) = match cursor.peek()? {
        Token::Dimension(n, unit) => (*n, unit.clone()),
        _ => return None,
    };
    let lower = unit.to_ascii_lowercase();
    if let Some(degrees) = angle_degrees(&lower) {
        cursor.next();
        return Some((Calc::Angle(n * degrees), Type::of(ANGLE)));
    }
    if let Some(seconds) = time_seconds(&lower) {
        cursor.next();
        return Some((Calc::Time(n * seconds), Type::of(TIME)));
    }
    if let Some(dppx) = resolution_dppx(&lower) {
        cursor.next();
        return Some((Calc::Resolution(n * dppx), Type::of(RESOLUTION)));
    }
    if lower == "fr" {
        cursor.next();
        return Some((Calc::Flex(n), Type::of(FLEX)));
    }
    if lower == "hz" {
        cursor.next();
        return Some((Calc::Frequency(n), Type::of(FREQUENCY)));
    }
    if lower == "khz" {
        cursor.next();
        return Some((Calc::Frequency(n * 1000.0), Type::of(FREQUENCY)));
    }
    let length = super::property::simple_length(cursor)?;
    Some((Calc::Length(length), Type::of(LENGTH)))
}

/// Degrees per unit, or `None` if this is not an angle.
fn angle_degrees(unit: &str) -> Option<f32> {
    Some(match unit {
        "deg" => 1.0,
        "grad" => 0.9,
        "turn" => 360.0,
        "rad" => 1.0f32.to_degrees(),
        _ => return None,
    })
}

fn time_seconds(unit: &str) -> Option<f32> {
    Some(match unit {
        "s" => 1.0,
        "ms" => 0.001,
        _ => return None,
    })
}

fn resolution_dppx(unit: &str) -> Option<f32> {
    Some(match unit {
        "x" | "dppx" => 1.0,
        "dpi" => 1.0 / 96.0,
        "dpcm" => 2.54 / 96.0,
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

/// Simplifies a tree to the extent its units allow.
pub(crate) fn simplify(calc: Calc) -> Calc {
    match calc {
        Calc::Number(_)
        | Calc::Length(_)
        | Calc::Angle(_)
        | Calc::Time(_)
        | Calc::Frequency(_)
        | Calc::Resolution(_)
        | Calc::Flex(_) => calc,
        Calc::Negate(inner) => {
            let inner = simplify(*inner);
            match inner {
                Calc::Number(n) => Calc::Number(-n),
                Calc::Length(length) => length_with(&length, -leaf_number(&length))
                    .map_or(Calc::Negate(Box::new(Calc::Length(length))), Calc::Length),
                Calc::Angle(a) => Calc::Angle(-a),
                Calc::Time(t) => Calc::Time(-t),
                Calc::Frequency(f) => Calc::Frequency(-f),
                Calc::Resolution(r) => Calc::Resolution(-r),
                Calc::Flex(f) => Calc::Flex(-f),
                Calc::Negate(inner) => *inner,
                Calc::Sum(list) => {
                    simplify(Calc::Sum(list.into_iter().map(|term| Calc::Negate(Box::new(term))).collect()))
                }
                other => Calc::Negate(Box::new(other)),
            }
        }
        Calc::Invert(inner) => {
            let inner = simplify(*inner);
            match inner {
                Calc::Number(n) => Calc::Number(1.0 / n),
                Calc::Invert(inner) => *inner,
                other => Calc::Invert(Box::new(other)),
            }
        }
        Calc::Scale(factor, inner) => simplify(Calc::Product(vec![Calc::Number(factor), *inner])),
        Calc::Sum(list) => simplify_sum(list),
        Calc::Product(list) => simplify_product(list),
        Calc::Call(function, args) => simplify_call(function, args),
    }
}

fn sort_terms(terms: &mut [Calc]) {
    terms.sort_by(|a, b| {
        let order = |c: &Calc| c.leaf().map(|(unit, _)| unit.order());
        match (order(a), order(b)) {
            (Some(a), Some(b)) => a.cmp(&b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    });
}

fn simplify_sum(list: Vec<Calc>) -> Calc {
    let mut flat = Vec::new();
    for child in list {
        match simplify(child) {
            Calc::Sum(inner) => flat.extend(inner),
            other => flat.push(other),
        }
    }
    let mut leaves: Vec<(UnitKey, f32)> = Vec::new();
    let mut others = Vec::new();
    for term in flat {
        if let Some((unit, value)) = term.leaf() {
            match leaves.iter_mut().find(|(known, _)| *known == unit) {
                Some((_, sum)) => *sum += value,
                None => leaves.push((unit, value)),
            }
        } else {
            others.push(term);
        }
    }
    let mut terms: Vec<Calc> = leaves.into_iter().map(|(unit, value)| Calc::from_leaf(unit, value)).collect();
    terms.extend(others);
    sort_terms(&mut terms);
    if terms.len() == 1 { terms.pop().unwrap() } else { Calc::Sum(terms) }
}

fn simplify_product(list: Vec<Calc>) -> Calc {
    // Flatten products and turn negations into a factor of -1.
    let mut factors: Vec<Calc> = Vec::new();
    let mut pending: Vec<Calc> = list.into_iter().rev().collect();
    while let Some(child) = pending.pop() {
        match simplify(child) {
            Calc::Product(inner) => pending.extend(inner.into_iter().rev()),
            Calc::Scale(factor, inner) => {
                pending.extend([*inner, Calc::Number(factor)].into_iter().rev());
            }
            Calc::Negate(inner) => {
                pending.extend([*inner, Calc::Number(-1.0)].into_iter().rev());
            }
            other => factors.push(other),
        }
    }
    // Try to fold if every factor is a leaf or the inverse of a leaf.
    let mut unit_exponents: Vec<(UnitKey, i32)> = Vec::new();
    let mut value = 1.0f64;
    let mut numbers = 1.0f64;
    let mut all_leaves = true;
    for factor in &factors {
        let (unit, number, power) = match factor {
            Calc::Number(n) => {
                numbers *= f64::from(*n);
                continue;
            }
            Calc::Angle(a) => (UnitKey::Angle, f64::from(*a), 1),
            Calc::Time(t) => (UnitKey::Time, f64::from(*t), 1),
            Calc::Frequency(f) => (UnitKey::Frequency, f64::from(*f), 1),
            Calc::Resolution(r) => (UnitKey::Resolution, f64::from(*r), 1),
            Calc::Flex(f) => (UnitKey::Flex, f64::from(*f), 1),
            Calc::Length(Length::Percent(p)) => (UnitKey::Percent, f64::from(*p), 1),
            Calc::Length(length) => match length_key(length) {
                Some(key) => (UnitKey::Length(key), f64::from(leaf_number(length)), 1),
                None => {
                    all_leaves = false;
                    break;
                }
            },
            Calc::Invert(inner) => match inner.as_ref() {
                Calc::Number(n) => {
                    numbers /= f64::from(*n);
                    continue;
                }
                Calc::Angle(a) => (UnitKey::Angle, f64::from(*a), -1),
                Calc::Time(t) => (UnitKey::Time, f64::from(*t), -1),
                Calc::Frequency(f) => (UnitKey::Frequency, f64::from(*f), -1),
                Calc::Resolution(r) => (UnitKey::Resolution, f64::from(*r), -1),
                Calc::Flex(f) => (UnitKey::Flex, f64::from(*f), -1),
                Calc::Length(Length::Percent(p)) => (UnitKey::Percent, f64::from(*p), -1),
                Calc::Length(length) => match length_key(length) {
                    Some(key) => (UnitKey::Length(key), f64::from(leaf_number(length)), -1),
                    None => {
                        all_leaves = false;
                        break;
                    }
                },
                _ => {
                    all_leaves = false;
                    break;
                }
            },
            _ => {
                all_leaves = false;
                break;
            }
        };
        if power > 0 {
            value *= number;
        } else {
            value /= number;
        }
        match unit_exponents.iter_mut().find(|(known, _)| *known == unit) {
            Some((_, total)) => *total += power,
            None => unit_exponents.push((unit, power)),
        }
    }
    if all_leaves {
        value *= numbers;
        unit_exponents.retain(|(_, exponent)| *exponent != 0);
        if unit_exponents.is_empty() {
            return Calc::Number(value as f32);
        }
        if unit_exponents.len() == 1 && unit_exponents[0].1 == 1 {
            return Calc::from_leaf(unit_exponents[0].0, value as f32);
        }
    }
    // Not all one unit: combine plain numbers and keep the other factors.
    let mut combined = 1.0f32;
    let mut count = 0usize;
    let mut rest = Vec::new();
    for factor in factors {
        match factor {
            Calc::Number(n) => {
                combined *= n;
                count += 1;
            }
            other => rest.push(other),
        }
    }
    if count > 0 {
        rest.push(Calc::Number(combined));
    }
    if rest.len() == 1 {
        return rest.pop().unwrap();
    }
    sort_terms(&mut rest);
    Calc::Product(rest)
}

/// Spreads a number over a sum, as serialization does.
fn distribute(calc: Calc) -> Calc {
    match calc {
        Calc::Sum(list) => Calc::Sum(list.into_iter().map(distribute).collect()),
        Calc::Product(list) => {
            let mut list: Vec<Calc> = list.into_iter().map(distribute).collect();
            if list.len() == 2 {
                let pair = match (&list[0], &list[1]) {
                    (Calc::Number(n), Calc::Sum(parts)) => {
                        Some((*n, parts.iter().all(|part| part.leaf().is_some())))
                    }
                    (Calc::Sum(parts), Calc::Number(n)) => {
                        Some((*n, parts.iter().all(|part| part.leaf().is_some())))
                    }
                    _ => None,
                };
                if let Some((number, true)) = pair {
                    let sum = list.pop().unwrap();
                    let Calc::Sum(parts) = sum else { unreachable!() };
                    let scaled = parts.into_iter().map(|part| match part.leaf() {
                        Some((unit, value)) => Calc::from_leaf(unit, value * number),
                        None => part,
                    });
                    return Calc::Sum(scaled.collect());
                }
            }
            Calc::Product(list)
        }
        Calc::Negate(inner) => Calc::Negate(Box::new(distribute(*inner))),
        Calc::Invert(inner) => Calc::Invert(Box::new(distribute(*inner))),
        Calc::Scale(factor, inner) => Calc::Scale(factor, Box::new(distribute(*inner))),
        Calc::Call(function, args) => Calc::Call(function, args.into_iter().map(distribute).collect()),
        other => other,
    }
}

fn simplify_call(function: MathFn, args: Vec<Calc>) -> Calc {
    let args: Vec<Calc> = args.into_iter().map(simplify).collect();
    let leaves =
        |args: &[Calc]| -> Option<Vec<(UnitKey, f32)>> { args.iter().map(|arg| arg.leaf()).collect() };
    match function {
        MathFn::Min | MathFn::Max => {
            if args.len() == 1 {
                return args.into_iter().next().unwrap();
            }
            if let Some(values) = leaves(&args) {
                let unit = values[0].0;
                if values.iter().all(|(other, _)| *other == unit) && unit != UnitKey::Percent {
                    let any_nan = values.iter().any(|(_, n)| n.is_nan());
                    if any_nan {
                        return Calc::from_leaf(unit, f32::NAN);
                    }
                    let mut result = values[0].1;
                    for &(_, value) in &values[1..] {
                        result = if matches!(function, MathFn::Min) {
                            min_number(result, value)
                        } else {
                            max_number(result, value)
                        };
                    }
                    return Calc::from_leaf(unit, result);
                }
            }
            Calc::Call(function, args)
        }
        MathFn::Clamp => {
            if args.len() == 3
                && let Some(values) = leaves(&args)
            {
                let unit = values[0].0;
                if values.iter().all(|(other, _)| *other == unit) && unit != UnitKey::Percent {
                    let [a, b, c] = [values[0].1, values[1].1, values[2].1];
                    let result = if a.is_nan() || b.is_nan() || c.is_nan() {
                        f32::NAN
                    } else {
                        max_number(a, min_number(b, c))
                    };
                    return Calc::from_leaf(unit, result);
                }
            }
            Calc::Call(function, args)
        }
        MathFn::Abs => {
            if let Some((unit, value)) = args.first().and_then(|c| c.leaf())
                && unit != UnitKey::Percent
            {
                return Calc::from_leaf(unit, value.abs());
            }
            Calc::Call(function, args)
        }
        MathFn::Sign => {
            if let Some((unit, value)) = args.first().and_then(|c| c.leaf())
                && unit != UnitKey::Percent
            {
                return Calc::Number(sign_number(value));
            }
            Calc::Call(function, args)
        }
        MathFn::Round(strategy) => {
            if let Some(values) = leaves(&args) {
                let (unit, a) = values[0];
                let (other, b) = values[1];
                if unit == other && unit != UnitKey::Percent {
                    return Calc::from_leaf(unit, round_value(strategy, a, b));
                }
            }
            Calc::Call(function, args)
        }
        MathFn::Mod | MathFn::Rem => {
            if let Some(values) = leaves(&args) {
                let (unit, a) = values[0];
                let (other, b) = values[1];
                if unit == other && unit != UnitKey::Percent {
                    let how = if matches!(function, MathFn::Mod) { Rounding::Mod } else { Rounding::Rem };
                    return Calc::from_leaf(unit, round_value(how, a, b));
                }
            }
            Calc::Call(function, args)
        }
        MathFn::Hypot => {
            if let Some(values) = leaves(&args) {
                let unit = values[0].0;
                if values.iter().all(|(other, _)| *other == unit) && unit != UnitKey::Percent {
                    if values.iter().any(|(_, n)| n.is_nan()) {
                        return Calc::from_leaf(unit, f32::NAN);
                    }
                    if values.iter().any(|(_, n)| n.is_infinite()) {
                        return Calc::from_leaf(unit, f32::INFINITY);
                    }
                    let sum: f64 = values.iter().map(|(_, n)| f64::from(*n) * f64::from(*n)).sum();
                    return Calc::from_leaf(unit, sum.sqrt() as f32);
                }
            }
            Calc::Call(function, args)
        }
        MathFn::Sqrt | MathFn::Exp | MathFn::Log | MathFn::Pow => {
            if let Some(values) = leaves(&args)
                && values.iter().all(|(unit, _)| *unit == UnitKey::Number)
            {
                let numbers: Vec<f64> = values.iter().map(|(_, n)| f64::from(*n)).collect();
                let result = match function {
                    MathFn::Sqrt => sqrt_number(numbers[0]),
                    MathFn::Exp => exp_number(numbers[0]),
                    MathFn::Log => log_number(numbers[0], numbers.get(1).copied()),
                    _ => pow_number(numbers[0], numbers[1]),
                };
                return Calc::Number(result as f32);
            }
            Calc::Call(function, args)
        }
        MathFn::Sin | MathFn::Cos | MathFn::Tan => {
            if let Some((unit, value)) = args.first().and_then(|c| c.leaf()) {
                let radians = match unit {
                    UnitKey::Angle => f64::from(value).to_radians(),
                    UnitKey::Number => f64::from(value),
                    _ => return Calc::Call(function, args),
                };
                let result = match function {
                    MathFn::Sin => radians.sin(),
                    MathFn::Cos => radians.cos(),
                    _ => radians.tan(),
                };
                return Calc::Number(result as f32);
            }
            Calc::Call(function, args)
        }
        MathFn::Asin | MathFn::Acos | MathFn::Atan => {
            if let Some(values) = leaves(&args)
                && values[0].0 == UnitKey::Number
            {
                let n = f64::from(values[0].1);
                let radians = match function {
                    MathFn::Asin => n.asin(),
                    MathFn::Acos => n.acos(),
                    _ => n.atan(),
                };
                return Calc::Angle((radians.to_degrees()) as f32);
            }
            Calc::Call(function, args)
        }
        MathFn::Atan2 => {
            if let Some(values) = leaves(&args)
                && values[0].0 == values[1].0
            {
                let y = values[0].1;
                let x = values[1].1;
                if y.is_nan() || x.is_nan() {
                    return Calc::Angle(f32::NAN);
                }
                let angle = f64::from(y).atan2(f64::from(x)).to_degrees();
                return Calc::Angle(angle as f32);
            }
            Calc::Call(function, args)
        }
        MathFn::Progress { no_clamp } => {
            if let Some(values) = leaves(&args) {
                let unit = values[0].0;
                if values.iter().all(|(other, _)| *other == unit) {
                    let [value, start, end] = [values[0].1, values[1].1, values[2].1];
                    let result = progress_value(value, start, end, !no_clamp);
                    return Calc::Number(result);
                }
            }
            Calc::Call(function, args)
        }
    }
}

fn eval_call(function: MathFn, values: &[f64], args: &[Calc]) -> f64 {
    match function {
        MathFn::Min => {
            if values.iter().any(|n| n.is_nan()) {
                return f64::NAN;
            }
            values.iter().copied().reduce(min_f64).unwrap_or(f64::NAN)
        }
        MathFn::Max => {
            if values.iter().any(|n| n.is_nan()) {
                return f64::NAN;
            }
            values.iter().copied().reduce(max_f64).unwrap_or(f64::NAN)
        }
        MathFn::Clamp => {
            if values.iter().any(|n| n.is_nan()) {
                return f64::NAN;
            }
            let [least, value, most] = [values[0], values[1], values[2]];
            max_f64(least, min_f64(value, most))
        }
        MathFn::Abs => values[0].abs(),
        MathFn::Sign => sign_f64(values[0]),
        MathFn::Round(strategy) => round_f64(strategy, values[0], values[1]),
        MathFn::Mod => round_f64(Rounding::Mod, values[0], values[1]),
        MathFn::Rem => round_f64(Rounding::Rem, values[0], values[1]),
        MathFn::Hypot => {
            if values.iter().any(|n| n.is_nan()) {
                return f64::NAN;
            }
            if values.iter().any(|n| n.is_infinite()) {
                return f64::INFINITY;
            }
            values.iter().map(|n| n * n).sum::<f64>().sqrt()
        }
        MathFn::Sqrt => sqrt_number(values[0]),
        MathFn::Exp => exp_number(values[0]),
        MathFn::Log => log_number(values[0], values.get(1).copied()),
        MathFn::Pow => pow_number(values[0], values[1]),
        MathFn::Sin | MathFn::Cos | MathFn::Tan => {
            let is_angle = args.first().is_some_and(is_angle_tree);
            let radians = if is_angle { values[0].to_radians() } else { values[0] };
            match function {
                MathFn::Sin => radians.sin(),
                MathFn::Cos => radians.cos(),
                _ => radians.tan(),
            }
        }
        MathFn::Asin => values[0].asin().to_degrees(),
        MathFn::Acos => values[0].acos().to_degrees(),
        MathFn::Atan => values[0].atan().to_degrees(),
        MathFn::Atan2 => {
            if values[0].is_nan() || values[1].is_nan() {
                f64::NAN
            } else {
                values[0].atan2(values[1]).to_degrees()
            }
        }
        MathFn::Progress { no_clamp } => progress_f64(values[0], values[1], values[2], !no_clamp),
    }
}

/// Whether an expression is an angle rather than a plain number.
fn is_angle_tree(calc: &Calc) -> bool {
    fn ty(calc: &Calc) -> Option<Type> {
        Some(match calc {
            Calc::Number(_) => Type::empty(),
            Calc::Length(Length::Percent(_)) => Type::of(PERCENT),
            Calc::Length(_) => Type::of(LENGTH),
            Calc::Angle(_) => Type::of(ANGLE),
            Calc::Time(_) => Type::of(TIME),
            Calc::Frequency(_) => Type::of(FREQUENCY),
            Calc::Resolution(_) => Type::of(RESOLUTION),
            Calc::Flex(_) => Type::of(FLEX),
            Calc::Sum(list) | Calc::Product(list) => {
                if matches!(calc, Calc::Sum(_)) {
                    let mut total = ty(&list[0])?;
                    for item in &list[1..] {
                        total = total.add(ty(item)?)?;
                    }
                    total
                } else {
                    let mut total = ty(&list[0])?;
                    for item in &list[1..] {
                        total = total.multiply(ty(item)?)?;
                    }
                    total
                }
            }
            Calc::Negate(inner) | Calc::Scale(_, inner) => ty(inner)?,
            Calc::Invert(inner) => ty(inner)?.invert(),
            Calc::Call(
                MathFn::Sign
                | MathFn::Sin
                | MathFn::Cos
                | MathFn::Tan
                | MathFn::Sqrt
                | MathFn::Pow
                | MathFn::Exp
                | MathFn::Log
                | MathFn::Progress { .. },
                _,
            ) => Type::empty(),
            Calc::Call(MathFn::Asin | MathFn::Acos | MathFn::Atan | MathFn::Atan2, _) => Type::of(ANGLE),
            Calc::Call(_, args) => ty(&args[0])?,
        })
    }
    ty(calc).is_some_and(|ty| ty.is(ANGLE))
}

fn sign_number(n: f32) -> f32 {
    if n.is_nan() {
        f32::NAN
    } else if n == 0.0 {
        n
    } else {
        n.signum()
    }
}

fn sign_f64(n: f64) -> f64 {
    if n.is_nan() {
        f64::NAN
    } else if n == 0.0 {
        n
    } else {
        n.signum()
    }
}

fn min_number(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() || b.is_sign_negative() { -0.0 } else { 0.0 }
    } else if a < b {
        a
    } else {
        b
    }
}

fn max_number(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_positive() || b.is_sign_positive() { 0.0 } else { -0.0 }
    } else if a > b {
        a
    } else {
        b
    }
}

fn min_f64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() || b.is_sign_negative() { -0.0 } else { 0.0 }
    } else if a < b {
        a
    } else {
        b
    }
}

fn max_f64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_positive() || b.is_sign_positive() { 0.0 } else { -0.0 }
    } else if a > b {
        a
    } else {
        b
    }
}

/// Rounds a number with `round()`, `mod()` or `rem()`.
fn round_value(how: Rounding, a: f32, b: f32) -> f32 {
    round_f64(how, f64::from(a), f64::from(b)) as f32
}

fn round_f64(how: Rounding, a: f64, b: f64) -> f64 {
    match how {
        Rounding::Mod => {
            if b == 0.0 || a.is_nan() || b.is_nan() || a.is_infinite() {
                return f64::NAN;
            }
            if b.is_infinite() {
                if a.is_sign_negative() != b.is_sign_negative() {
                    return f64::NAN;
                }
                return a;
            }
            let result = a - (a / b).floor() * b;
            if result == 0.0 { if b.is_sign_negative() { -0.0 } else { 0.0 } } else { result }
        }
        Rounding::Rem => {
            if b == 0.0 || a.is_nan() || b.is_nan() || a.is_infinite() {
                return f64::NAN;
            }
            if b.is_infinite() {
                return a;
            }
            let result = a % b;
            if result == 0.0 { if a.is_sign_negative() { -0.0 } else { 0.0 } } else { result }
        }
        strategy => {
            if b == 0.0 || a.is_nan() || b.is_nan() {
                return f64::NAN;
            }
            if a.is_infinite() && b.is_infinite() {
                return f64::NAN;
            }
            if a.is_infinite() {
                return a;
            }
            if b.is_infinite() {
                return match strategy {
                    Rounding::Nearest | Rounding::ToZero => {
                        if a > 0.0 || (a == 0.0 && a.is_sign_positive()) {
                            0.0
                        } else {
                            -0.0
                        }
                    }
                    Rounding::Up => {
                        if a > 0.0 {
                            f64::INFINITY
                        } else if a == 0.0 && a.is_sign_positive() {
                            0.0
                        } else {
                            -0.0
                        }
                    }
                    Rounding::Down => {
                        if a < 0.0 {
                            f64::NEG_INFINITY
                        } else if a == 0.0 && a.is_sign_negative() {
                            -0.0
                        } else {
                            0.0
                        }
                    }
                    _ => f64::NAN,
                };
            }
            if a == 0.0 {
                return a;
            }
            let step = b.abs();
            let quotient = a / step;
            let rounded = match strategy {
                Rounding::Nearest => (quotient + 0.5).floor(),
                Rounding::Up => quotient.ceil(),
                Rounding::Down => quotient.floor(),
                Rounding::ToZero => quotient.trunc(),
                _ => f64::NAN,
            };
            rounded * step
        }
    }
}

fn sqrt_number(n: f64) -> f64 {
    if n.is_nan() {
        f64::NAN
    } else if n == 0.0 {
        n
    } else if n < 0.0 {
        f64::NAN
    } else {
        n.sqrt()
    }
}

fn exp_number(n: f64) -> f64 {
    if n.is_nan() { f64::NAN } else { n.exp() }
}

fn log_number(value: f64, base: Option<f64>) -> f64 {
    if value.is_nan() || base.is_some_and(|b| b.is_nan()) {
        return f64::NAN;
    }
    let base = base.unwrap_or(std::f64::consts::E);
    if value < 0.0 || base <= 0.0 || base == 1.0 {
        return f64::NAN;
    }
    if value == 0.0 {
        return f64::NEG_INFINITY;
    }
    if value == 1.0 {
        return 0.0;
    }
    if base == std::f64::consts::E { value.ln() } else { value.ln() / base.ln() }
}

fn pow_number(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if b == 0.0 {
        return 1.0;
    }
    if b.is_infinite() && (a == 1.0 || a == -1.0) {
        return f64::NAN;
    }
    // A negative base needs an integer exponent, or the result is NaN.
    if a < 0.0 && a.is_finite() && b.is_finite() && b.fract() != 0.0 {
        return f64::NAN;
    }
    a.powf(b)
}

fn progress_value(value: f32, start: f32, end: f32, clamp: bool) -> f32 {
    progress_f64(f64::from(value), f64::from(start), f64::from(end), clamp) as f32
}

fn progress_f64(value: f64, start: f64, end: f64, clamp: bool) -> f64 {
    if value.is_nan() || start.is_nan() || end.is_nan() {
        return f64::NAN;
    }
    let result = if start == end && value == start { 0.0 } else { (value - start) / (end - start) };
    if clamp { result.clamp(0.0, 1.0) } else { result }
}

/// Replaces every math function that results in a plain number, angle, time,
/// resolution or flex by its value. Lengths stay trees, which their properties
/// read themselves. `resolve` works out a length leaf in the units of the tree.
pub(crate) fn resolve_math_tokens(
    tokens: &[Token],
    hint: Hint,
    resolve: &dyn Fn(&Length) -> f32,
) -> Option<Vec<Token>> {
    resolve_tokens(tokens, hint, resolve, 0)
}

fn resolve_tokens(
    tokens: &[Token],
    hint: Hint,
    resolve: &dyn Fn(&Length) -> f32,
    depth: usize,
) -> Option<Vec<Token>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let leaf = |length: &Length| match *length {
        Length::Percent(p) if hint == Hint::Percent => p,
        _ => resolve(length),
    };
    let mut cursor = Cursor::new(tokens);
    let mut out = Vec::with_capacity(tokens.len());
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else {
            out.push(token.clone());
            continue;
        };
        let body = cursor.block(&Token::CloseParen);
        if !is_math_function(name) {
            out.push(token.clone());
            out.extend(resolve_tokens(body.tokens(), hint, resolve, depth + 1)?);
            out.push(Token::CloseParen);
            continue;
        }
        let mut trimmed = body;
        trimmed.trim();
        let (calc, ty) = function(name, trimmed, hint, depth + 1)?;
        if ty.is(LENGTH) {
            // A length calculation stays for layout or its property to read.
            out.push(token.clone());
            out.extend(body.tokens().iter().cloned());
            out.push(Token::CloseParen);
            continue;
        }
        let calc = simplify(calc);
        let value = calc.eval(&leaf) as f32;
        let replacement = if ty.is_number() {
            Some(Token::Number(finite(value)))
        } else if ty.is(ANGLE) {
            Some(Token::Dimension(finite(value), "deg".to_owned()))
        } else if ty.is(TIME) {
            Some(Token::Dimension(finite(value), "s".to_owned()))
        } else if ty.is(RESOLUTION) {
            Some(Token::Dimension(finite(value), "dppx".to_owned()))
        } else if ty.is(FLEX) {
            Some(Token::Dimension(finite(value), "fr".to_owned()))
        } else if ty_is_percent(&ty.e) {
            Some(Token::Percentage(finite(value)))
        } else {
            None
        };
        out.push(replacement?);
    }
    Some(out)
}

/// The tokens of one simplified math function, for specified values.
pub(crate) fn simplify_function(name: &str, body: &[Token]) -> Option<Vec<Token>> {
    let mut cursor = Cursor::new(body);
    cursor.trim();
    let (calc, _) = function(name, cursor, Hint::Length, 0)?;
    let calc = simplify(distribute(simplify(calc)));
    let text = serialize_math(&calc, false)?;
    Some(crate::syntax::tokenize(&text))
}

/// Serializes a math function at the root of a value.
pub(crate) fn serialize_math(calc: &Calc, computed: bool) -> Option<String> {
    if computed && let Some((unit, value)) = calc.leaf() {
        return Some(leaf_text(unit, value, false));
    }
    match calc {
        Calc::Call(function, args) => Some(call_text(*function, args)),
        Calc::Number(_)
        | Calc::Length(_)
        | Calc::Angle(_)
        | Calc::Time(_)
        | Calc::Frequency(_)
        | Calc::Resolution(_)
        | Calc::Flex(_) => {
            let (unit, value) = calc.leaf()?;
            Some(format!("calc({})", leaf_text(unit, value, false)))
        }
        Calc::Sum(_) | Calc::Product(_) | Calc::Negate(_) | Calc::Invert(_) | Calc::Scale(_, _) => {
            let inner = tree_text(calc)?;
            let inner = inner.strip_prefix('(').and_then(|s| s.strip_suffix(')')).unwrap_or(&inner);
            Some(format!("calc({inner})"))
        }
    }
}

/// Serializes a calculation tree as it appears inside another one.
fn tree_text(calc: &Calc) -> Option<String> {
    match calc {
        Calc::Number(_)
        | Calc::Length(_)
        | Calc::Angle(_)
        | Calc::Time(_)
        | Calc::Frequency(_)
        | Calc::Resolution(_)
        | Calc::Flex(_) => {
            let (unit, value) = calc.leaf()?;
            Some(leaf_text(unit, value, false))
        }
        Calc::Call(function, args) => Some(call_text(*function, args)),
        Calc::Negate(inner) => {
            let inner = tree_text(inner)?;
            Some(format!("(-1 * {inner})"))
        }
        Calc::Invert(inner) => {
            let inner = tree_text(inner)?;
            Some(format!("(1 / {inner})"))
        }
        Calc::Scale(factor, inner) => Some(format!("({} * {})", format_number(*factor), tree_text(inner)?)),
        Calc::Sum(list) => {
            let mut out = String::from("(");
            for (index, term) in list.iter().enumerate() {
                if index == 0 {
                    out.push_str(&tree_text(term)?);
                    continue;
                }
                match term {
                    Calc::Negate(inner) => {
                        out.push_str(" - ");
                        out.push_str(&tree_text(inner)?);
                    }
                    _ => {
                        if let Some((unit, value)) = term.leaf()
                            && (value < 0.0
                                || (value == 0.0 && value.is_sign_negative())
                                || value.is_infinite() && value.is_sign_negative())
                        {
                            out.push_str(" - ");
                            let positive = if value.is_infinite() { f32::INFINITY } else { -value };
                            out.push_str(&leaf_text(unit, positive, false));
                        } else {
                            out.push_str(" + ");
                            out.push_str(&tree_text(term)?);
                        }
                    }
                }
            }
            out.push(')');
            Some(out)
        }
        Calc::Product(list) => {
            let mut out = String::from("(");
            for (index, child) in list.iter().enumerate() {
                if index == 0 {
                    out.push_str(&tree_text(child)?);
                    continue;
                }
                match child {
                    Calc::Invert(inner) => {
                        out.push_str(" / ");
                        out.push_str(&tree_text(inner)?);
                    }
                    _ => {
                        out.push_str(" * ");
                        out.push_str(&tree_text(child)?);
                    }
                }
            }
            out.push(')');
            Some(out)
        }
    }
}

fn call_text(function: MathFn, args: &[Calc]) -> String {
    let mut inner = String::new();
    if let MathFn::Round(strategy) = function {
        let word = match strategy {
            Rounding::Nearest => Some("nearest"),
            Rounding::Up => Some("up"),
            Rounding::Down => Some("down"),
            Rounding::ToZero => Some("to-zero"),
            _ => None,
        };
        if let Some(word) = word {
            // Only print the default when it was not explicitly asked for; a
            // bare round() serializes as round(nearest, ...)?
            if strategy != Rounding::Nearest {
                inner.push_str(word);
                inner.push_str(", ");
            }
        }
    }
    if let MathFn::Progress { no_clamp: true } = function {
        inner.push_str("no-clamp ");
    }
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            inner.push_str(", ");
        }
        let text = tree_text(arg).unwrap_or_default();
        let trimmed = text.strip_prefix('(').and_then(|s| s.strip_suffix(')')).unwrap_or(&text);
        inner.push_str(trimmed);
    }
    format!("{}({inner})", function.name())
}

fn leaf_text(unit: UnitKey, value: f32, force_sign: bool) -> String {
    let font = if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value.is_sign_negative() {
            if force_sign { "-1 * -infinity".to_owned() } else { "-infinity".to_owned() }
        } else {
            "infinity".to_owned()
        }
    } else {
        format_number(value)
    };
    if value.is_nan() || value.is_infinite() {
        if unit == UnitKey::Number {
            return font;
        }
        let one = match unit {
            UnitKey::Percent => "1%".to_owned(),
            UnitKey::Length(_) => format!("1{}", unit.text()),
            UnitKey::Angle => "1deg".to_owned(),
            UnitKey::Time => "1s".to_owned(),
            UnitKey::Frequency => "1Hz".to_owned(),
            UnitKey::Resolution => "1dppx".to_owned(),
            UnitKey::Flex => "1fr".to_owned(),
            UnitKey::Number => unreachable!(),
        };
        return format!("{font} * {one}");
    }
    if unit == UnitKey::Number { font } else { format!("{font}{}", unit.text()) }
}

/// Writes a computed math tree for a length, where it may still have
/// percentages.
pub(crate) fn serialize_computed_length(calc: &Calc) -> Option<String> {
    serialize_math(calc, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize;

    fn length(text: &str, viewport: f32) -> f32 {
        let tokens = tokenize(text);
        let mut cursor = Cursor::new(&tokens);
        let length = parse_length(&mut cursor).expect("not a length");
        assert!(cursor.is_empty(), "{text} has more than a length");
        let abs = |l: &Length| match *l {
            Length::Px(n) => n,
            Length::Em(n) => n * 10.0,
            Length::Percent(p) => p / 100.0 * viewport,
            _ => 0.0,
        };
        match length {
            Length::Calc(calc) => calc.evaluate(&abs),
            other => match other {
                Length::Px(n) => n,
                Length::Em(n) => n * 10.0,
                Length::Percent(p) => p / 100.0 * viewport,
                _ => 0.0,
            },
        }
    }

    fn serialized(body: &str) -> String {
        let tokens = tokenize(&format!("calc({body})"));
        let mut cursor = Cursor::new(&tokens);
        let Token::Function(name) = cursor.next().unwrap().clone() else { panic!() };
        let body = cursor.block(&Token::CloseParen).tokens();
        let out = simplify_function(&name, body).unwrap();
        crate::cssom::write_tokens(&out)
    }

    #[test]
    fn arithmetic_is_typed() {
        assert_eq!(length("calc(1px + 2em)", 100.0), 21.0);
        assert_eq!(length("calc(50% - 10px)", 100.0), 40.0);
        for invalid in ["calc(1px+2px)", "calc(1px + 2)", "calc(1px * 1px)", "calc(1 / 1px)"] {
            let tokens = tokenize(invalid);
            let mut cursor = Cursor::new(&tokens);
            assert!(parse_length(&mut cursor).is_none(), "{invalid}");
        }
    }

    #[test]
    fn functions_fold() {
        assert_eq!(serialized("hypot(3px, 4px)"), "calc(5px)");
        assert_eq!(serialized("sqrt(1) - 1"), "calc(0)");
        assert_eq!(serialized("1px * infinity"), "calc(infinity * 1px)");
        assert_eq!(serialized("1in * NaN"), "calc(NaN * 1px)");
        assert_eq!(serialized("acos(0.5)"), "calc(60deg)");
        assert_eq!(serialized("round(up, 14px, 10px)"), "calc(20px)");
        assert_eq!(serialized("mod(-18px, 5px)"), "calc(2px)");
        assert_eq!(serialized("rem(-18px, 5px)"), "calc(-3px)");
        assert_eq!(serialized("progress(100px, 0px, 100px)"), "calc(1)");
        assert_eq!(serialized("min(1%)"), "calc(1%)");
        assert_eq!(serialized("min(1%, 2%)"), "min(1%, 2%)");
        assert_eq!(serialized("10% + min(1%, 2%)"), "calc(10% + min(1%, 2%))");
    }

    #[test]
    fn signs_keep_zero_signs() {
        assert!(sign_number(-0.0).is_sign_negative());
        assert!(!sign_number(0.0).is_sign_negative());
        assert_eq!(round_value(Rounding::Nearest, -15.0, 10.0), -10.0);
        assert!(round_value(Rounding::Mod, -1.0, -1.0).is_sign_negative());
        assert!(!round_value(Rounding::Mod, -1.0, 1.0).is_sign_negative());
    }
}
