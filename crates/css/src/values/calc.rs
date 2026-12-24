//! Math functions: <https://drafts.csswg.org/css-values/#math>
//!
//! A math function becomes a calculation tree whose leaves keep their units.
//! Reading checks the types of every operation; simplifying works out as much
//! as the units allow; evaluation happens when a property needs a number or
//! when an element lets the units resolve.

mod eval;
mod read;
mod simplification;
mod write;

use super::{FontUnit, Length, ViewportUnit};
use crate::syntax::Token;

pub use read::{
    angle, parse_angle, parse_length, parse_length_strict, parse_number, parse_resolution, parse_time, share,
};
pub(crate) use read::{math_hint, property_hint, resolve_math_tokens};
pub(crate) use simplification::simplify;
pub(crate) use write::{serialize_computed_length, simplify_function};

/// How deeply math functions and parentheses may nest.
pub(super) const MAX_DEPTH: usize = 32;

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
    SiblingIndex,
    SiblingCount,
}

impl MathFn {
    pub(super) fn name(self) -> &'static str {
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
            Self::SiblingIndex => "sibling-index",
            Self::SiblingCount => "sibling-count",
        }
    }
}

/// A calculation tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    Number(f32),
    /// A length, or a percentage.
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

/// The exponents of the base types of a calculation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Type {
    e: [i8; 7],
}

pub(super) const LENGTH: usize = 0;
pub(super) const ANGLE: usize = 1;
pub(super) const TIME: usize = 2;
pub(super) const FREQUENCY: usize = 3;
pub(super) const RESOLUTION: usize = 4;
pub(super) const FLEX: usize = 5;
pub(super) const PERCENT: usize = 6;

impl Type {
    pub(super) fn empty() -> Self {
        Self { e: [0; 7] }
    }

    pub(super) fn of(index: usize) -> Self {
        let mut e = [0; 7];
        e[index] = 1;
        Self { e }
    }

    pub(super) fn is_number(self) -> bool {
        self.e.iter().all(|&n| n == 0)
    }

    pub(super) fn is(self, index: usize) -> bool {
        self.e[index] == 1 && self.e.iter().enumerate().all(|(i, &n)| i == index || n == 0)
    }

    /// Whether this matches one of the types a value may have.
    pub(super) fn is_supported(self) -> bool {
        self.is_number() || (0..7).any(|index| self.is(index))
    }

    /// The common type of two values that are added or compared.
    pub(super) fn add(self, other: Self) -> Option<Self> {
        (self.e == other.e).then_some(self)
    }

    pub(super) fn multiply(self, other: Self) -> Option<Self> {
        let mut e = [0; 7];
        for (slot, (a, b)) in e.iter_mut().zip(self.e.iter().zip(other.e.iter())) {
            let n = i16::from(*a) + i16::from(*b);
            *slot = i8::try_from(n).ok()?;
        }
        Some(Self { e })
    }

    pub(super) fn invert(self) -> Self {
        Self { e: self.e.map(|n| -n) }
    }

    pub(super) fn is_percent(self) -> bool {
        self.is(PERCENT)
    }
}

/// The unit of a leaf, to check arithmetic and combine like with like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unit {
    Number,
    Percent,
    Angle,
    Time,
    Frequency,
    Resolution,
    Flex,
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

impl Unit {
    fn from_length(length: &Length) -> Option<Self> {
        Some(match length {
            Length::Px(_) => Self::Px,
            Length::Em(_) => Self::Em,
            Length::Rem(_) => Self::Rem,
            Length::Font(_, unit) => Self::Font(*unit),
            Length::RootFont(_, unit) => Self::RootFont(*unit),
            Length::Vw(_) => Self::Vw,
            Length::Vh(_) => Self::Vh,
            Length::Vmin(_) => Self::Vmin,
            Length::Vmax(_) => Self::Vmax,
            Length::Vi(_) => Self::Vi,
            Length::Vb(_) => Self::Vb,
            Length::Viewport(_, unit) => Self::Viewport(*unit),
            Length::Percent(_) | Length::Calc(_) => return None,
        })
    }

    fn value(self, leaf: &Calc) -> f32 {
        let _ = self;
        match leaf {
            Calc::Number(n)
            | Calc::Angle(n)
            | Calc::Time(n)
            | Calc::Frequency(n)
            | Calc::Resolution(n)
            | Calc::Flex(n) => *n,
            Calc::Length(length) => plain_length(length),
            _ => 0.0,
        }
    }

    fn into_calc(self, value: f32) -> Calc {
        match self {
            Self::Number => Calc::Number(value),
            Self::Percent => Calc::Length(Length::Percent(value)),
            Self::Angle => Calc::Angle(value),
            Self::Time => Calc::Time(value),
            Self::Frequency => Calc::Frequency(value),
            Self::Resolution => Calc::Resolution(value),
            Self::Flex => Calc::Flex(value),
            Self::Px => Calc::Length(Length::Px(value)),
            Self::Em => Calc::Length(Length::Em(value)),
            Self::Rem => Calc::Length(Length::Rem(value)),
            Self::Font(unit) => Calc::Length(Length::Font(value, unit)),
            Self::RootFont(unit) => Calc::Length(Length::RootFont(value, unit)),
            Self::Vw => Calc::Length(Length::Vw(value)),
            Self::Vh => Calc::Length(Length::Vh(value)),
            Self::Vmin => Calc::Length(Length::Vmin(value)),
            Self::Vmax => Calc::Length(Length::Vmax(value)),
            Self::Vi => Calc::Length(Length::Vi(value)),
            Self::Vb => Calc::Length(Length::Vb(value)),
            Self::Viewport(unit) => Calc::Length(Length::Viewport(value, unit)),
        }
    }

    pub(super) fn text(self) -> &'static str {
        match self {
            Self::Number => "",
            Self::Percent => "%",
            Self::Angle => "deg",
            Self::Time => "s",
            Self::Frequency => "Hz",
            Self::Resolution => "dppx",
            Self::Flex => "fr",
            Self::Px => "px",
            Self::Em => "em",
            Self::Rem => "rem",
            Self::Font(FontUnit::X) => "ex",
            Self::Font(FontUnit::Zero) => "ch",
            Self::Font(FontUnit::Capital) => "cap",
            Self::Font(FontUnit::Ideograph) => "ic",
            Self::Font(FontUnit::Line) => "lh",
            Self::Font(FontUnit::Script) => "em",
            Self::Font(FontUnit::InnerScript) => "em",
            Self::RootFont(FontUnit::X) => "rex",
            Self::RootFont(FontUnit::Zero) => "rch",
            Self::RootFont(FontUnit::Capital) => "rcap",
            Self::RootFont(FontUnit::Ideograph) => "ric",
            Self::RootFont(FontUnit::Line) => "rlh",
            Self::RootFont(FontUnit::Script) => "rem",
            Self::RootFont(FontUnit::InnerScript) => "rem",
            Self::Vw => "vw",
            Self::Vh => "vh",
            Self::Vmin => "vmin",
            Self::Vmax => "vmax",
            Self::Vi => "vi",
            Self::Vb => "vb",
            Self::Viewport(unit) => unit.name(),
        }
    }

    /// Where a term belongs in the order that serialization sorts by.
    pub(super) fn order(self) -> (u8, &'static str) {
        match self {
            Self::Number => (0, ""),
            Self::Percent => (1, ""),
            other => (2, other.text()),
        }
    }

    /// Whether a value in this unit is the same in every element.
    pub(super) fn is_known(self, hint: Hint) -> bool {
        match self {
            Self::Percent => hint == Hint::Percent,
            Self::Em
            | Self::Rem
            | Self::Font(_)
            | Self::RootFont(_)
            | Self::Vw
            | Self::Vh
            | Self::Vmin
            | Self::Vmax
            | Self::Vi
            | Self::Vb
            | Self::Viewport(_) => false,
            _ => true,
        }
    }
}

/// The number of a plain length leaf.
pub(super) fn plain_length(length: &Length) -> f32 {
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
        | Length::Viewport(n, _)
        | Length::Percent(n) => n,
        Length::Calc(_) => 0.0,
    }
}

impl Calc {
    /// The unit and number of a plain leaf.
    pub(super) fn leaf(&self) -> Option<(Unit, f32)> {
        let unit = match self {
            Self::Number(_) => Unit::Number,
            Self::Length(Length::Percent(_)) => Unit::Percent,
            Self::Length(length) => Unit::from_length(length)?,
            Self::Angle(_) => Unit::Angle,
            Self::Time(_) => Unit::Time,
            Self::Frequency(_) => Unit::Frequency,
            Self::Resolution(_) => Unit::Resolution,
            Self::Flex(_) => Unit::Flex,
            _ => return None,
        };
        Some((unit, unit.value(self)))
    }

    pub(super) fn from_leaf(unit: Unit, value: f32) -> Self {
        unit.into_calc(value)
    }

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

    /// Replaces `sibling-index()` and `sibling-count()` by the values of an
    /// element, and works out what that makes of the tree.
    pub(crate) fn substitute_siblings(&self, index: u32, count: u32) -> Self {
        fn go(calc: &Calc, index: f32, count: f32) -> Calc {
            let all = |list: &[Calc]| list.iter().map(|c| go(c, index, count)).collect();
            match calc {
                Calc::Call(MathFn::SiblingIndex, _) => Calc::Number(index),
                Calc::Call(MathFn::SiblingCount, _) => Calc::Number(count),
                Calc::Number(n) => Calc::Number(*n),
                Calc::Length(length) => Calc::Length(length.clone()),
                Calc::Angle(a) => Calc::Angle(*a),
                Calc::Time(t) => Calc::Time(*t),
                Calc::Frequency(f) => Calc::Frequency(*f),
                Calc::Resolution(r) => Calc::Resolution(*r),
                Calc::Flex(f) => Calc::Flex(*f),
                Calc::Sum(list) => Calc::Sum(all(list)),
                Calc::Product(list) => Calc::Product(all(list)),
                Calc::Negate(inner) => Calc::Negate(Box::new(go(inner, index, count))),
                Calc::Invert(inner) => Calc::Invert(Box::new(go(inner, index, count))),
                Calc::Scale(factor, inner) => Calc::Scale(*factor, Box::new(go(inner, index, count))),
                Calc::Call(function, args) => Calc::Call(*function, all(args)),
            }
        }
        simplify(go(self, index as f32, count as f32), Hint::Length)
    }

    /// Whether some part is not a number, which makes all of it zero. Only ask
    /// when every length is a pixel length or a percentage.
    pub fn is_nan(&self) -> bool {
        if !self.has_only_known_lengths() {
            return false;
        }
        let leaf = |length: &Length| match *length {
            Length::Px(n) | Length::Percent(n) => n,
            _ => 0.0,
        };
        eval::eval_tree(self, &leaf).is_nan()
    }

    fn has_only_known_lengths(&self) -> bool {
        match self {
            Self::Length(Length::Px(_) | Length::Percent(_)) => true,
            Self::Length(_) => false,
            Self::Sum(list) | Self::Product(list) => list.iter().all(Self::has_only_known_lengths),
            Self::Negate(inner) | Self::Invert(inner) | Self::Scale(_, inner) => {
                inner.has_only_known_lengths()
            }
            Self::Call(_, args) => args.iter().all(Self::has_only_known_lengths),
            _ => true,
        }
    }

    /// The result in pixels, given what each leaf comes to.
    pub fn evaluate(&self, leaf: &impl Fn(&Length) -> f32) -> f32 {
        finite(self.compute(leaf))
    }

    /// The same, but it may not be finite.
    pub fn compute(&self, leaf: &impl Fn(&Length) -> f32) -> f32 {
        eval::eval_tree(self, leaf) as f32
    }
}

/// Overflow and division by zero must not spread through layout.
pub fn finite(value: f32) -> f32 {
    if value.is_nan() { 0.0 } else { value.clamp(-1e9, 1e9) }
}

/// Whether these tokens mention `sibling-index()` or `sibling-count()`.
pub(crate) fn mentions_siblings(tokens: &[Token]) -> bool {
    tokens.iter().any(|token| {
        matches!(
            token,
            Token::Function(name)
                if name.eq_ignore_ascii_case("sibling-index") || name.eq_ignore_ascii_case("sibling-count")
        )
    })
}

/// Whether what is in a function is worked out, or replaced by something else.
pub fn is_calculated(name: &str) -> bool {
    is_math_function(name) || matches!(name.to_ascii_lowercase().as_str(), "var" | "env" | "attr")
}

/// Whether a function is one of the math functions.
pub(crate) fn is_math_function(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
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
            | "sibling-index"
            | "sibling-count"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{Cursor, Token, tokenize};

    fn length(text: &str, viewport: f32) -> Option<f32> {
        let tokens = tokenize(text);
        let mut cursor = Cursor::new(&tokens);
        let length = parse_length(&mut cursor)?;
        assert!(cursor.is_empty(), "{text} has more than a length");
        let abs = |l: &Length| match *l {
            Length::Px(n) => n,
            Length::Em(n) => n * 10.0,
            Length::Percent(p) => p / 100.0 * viewport,
            _ => 0.0,
        };
        Some(match length {
            Length::Calc(calc) => calc.evaluate(&abs),
            Length::Px(n) => n,
            Length::Em(n) => n * 10.0,
            Length::Percent(p) => p / 100.0 * viewport,
            _ => 0.0,
        })
    }

    fn serialized(body: &str) -> String {
        let tokens = tokenize(&format!("calc({body})"));
        let mut cursor = Cursor::new(&tokens);
        let Token::Function(name) = cursor.next().expect("a function").clone() else { panic!() };
        let body = cursor.block(&Token::CloseParen).tokens();
        let out = simplify_function(&name, body, Hint::Length).expect("a math function");
        crate::cssom::write_tokens(&out)
    }

    #[test]
    fn arithmetic_is_typed() {
        assert_eq!(length("calc(1px + 2em)", 100.0), Some(21.0));
        assert_eq!(length("calc(50% - 10px)", 100.0), Some(40.0));
        for invalid in ["calc(1px+2px)", "calc(1px + 2)", "calc(1px * 1px)", "calc(1 / 1px)"] {
            assert_eq!(length(invalid, 100.0), None, "{invalid}");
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
        // A relative unit might be zero on an element, so it cannot decide a sign.
        assert_eq!(serialized("1px * sign(1em)"), "calc(1px * sign(1em))");
        assert_eq!(serialized("1em / 1em"), "calc(1em / 1em)");
        assert_eq!(serialized("10px - 10%"), "calc(-10% + 10px)");
        assert_eq!(length("calc(1px * -infinity)", 100.0), Some(-1e9));
        assert_eq!(serialized("sibling-index()"), "sibling-index()");
        assert_eq!(serialized("1px * sibling-count( )"), "calc(1px * sibling-count())");
        assert_eq!(serialized("sibling-index() * 2rad * pi"), "calc(360deg * sibling-index())");
    }

    #[test]
    fn signs_keep_zero_signs() {
        assert!(eval::sign(-0.0).is_sign_negative());
        assert!(!eval::sign(0.0).is_sign_negative());
        assert_eq!(eval::round(Rounding::Nearest, -15.0, 10.0), -10.0);
        assert!(eval::round(Rounding::Mod, -1.0, -1.0).is_sign_negative());
        assert!(!eval::round(Rounding::Mod, -1.0, 1.0).is_sign_negative());
    }
}
