//! Values and arithmetic of CSS Typed OM:
//! <https://drafts.css-houdini.org/css-typed-om-1/>
//!
//! Numbers, units and their types, and how a CSS math expression is read
//! into a tree.

pub use crate::cssom::is_position_property;
use crate::syntax::{Cursor, Token, tokenize_bounded};
use crate::values::transform::Transform;
use crate::{ComputedStyle, LengthPercentage, LineHeight};

// Match the cascade's bound on expanded CSS values.
pub const MAX_COMPONENTS: usize = crate::cascade::MAX_TOKENS;
pub const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn tokens_for_value(text: &str) -> Option<Vec<Token>> {
    if text.len() > MAX_TEXT_BYTES {
        return None;
    }
    tokenize_bounded(text, MAX_COMPONENTS)
}

/// Validate Typed OM inputs with the same grammar as style declarations.
pub fn specified_value(property: &str, text: &str) -> Option<String> {
    let mut tokens = tokens_for_value(text)?;
    if property.starts_with("--") {
        // The end of this value closes any open blocks. Keep a subsequent
        // declaration outside them when writing an inline style attribute.
        crate::cssom::close(&mut tokens);
        if tokens.len() > MAX_COMPONENTS {
            return None;
        }
    }
    crate::cssom::value_from_tokens(property, &tokens)
}

impl ComputedStyle {
    /// Keep individual functions (including unresolved percentages). A used
    /// `matrix()` would require a box and discard the component types.
    pub fn typed_transform(&self) -> Option<String> {
        let list = &self.transform.as_ref()?.list;
        if list.is_empty() {
            return None;
        }
        let names = list
            .iter()
            .map(|item| match item {
                Transform::Rotate([0.0, 0.0, 1.0], _) => "rotate".to_owned(),
                _ => String::new(),
            })
            .collect::<Vec<_>>();
        crate::cssom::transform_functions(list, &names)
    }

    /// `line-height` as a number stays one, though its used value is a length.
    pub fn typed_line_height(&self) -> Option<String> {
        match self.line_height {
            LineHeight::Number(n) => Some(crate::cssom::number(n)),
            _ => None,
        }
    }

    pub fn typed_transform_origin(&self, svg_shape: bool) -> String {
        let Some([x, y, z]) = self.transform.as_ref().and_then(|style| style.origin.as_ref()) else {
            return if svg_shape { "0px 0px" } else { "50% 50%" }.to_owned();
        };
        let text = crate::cssom::length_text;
        if *z == LengthPercentage::ZERO {
            format!("{} {}", text(x), text(y))
        } else {
            format!("{} {} {}", text(x), text(y), text(z))
        }
    }
}

/// The base types of numeric values, in the order the specification gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Length = 0,
    Angle = 1,
    Time = 2,
    Frequency = 3,
    Resolution = 4,
    Flex = 5,
    Percent = 6,
}

pub const BASE_COUNT: usize = 7;

impl Base {
    pub const ALL: [Self; BASE_COUNT] =
        [Self::Length, Self::Angle, Self::Time, Self::Frequency, Self::Resolution, Self::Flex, Self::Percent];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Length => "length",
            Self::Angle => "angle",
            Self::Time => "time",
            Self::Frequency => "frequency",
            Self::Resolution => "resolution",
            Self::Flex => "flex",
            Self::Percent => "percent",
        }
    }
}

/// The type of a CSSNumericValue: exponents of base types and a percent hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct NumericType {
    powers: [i32; BASE_COUNT],
    pub percent_hint: Option<Base>,
}

impl NumericType {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn exponent(&self, base: Base) -> i32 {
        self.powers[base.index()]
    }

    fn set(&mut self, base: Base, power: i32) {
        self.powers[base.index()] = power;
    }

    /// Create a type from a string unit. `unit` is lowercased already.
    pub fn from_unit(unit: &str) -> Option<Self> {
        let mut result = Self::new();
        match unit {
            "number" => {}
            "percent" => result.set(Base::Percent, 1),
            _ => {
                let base = unit_base(unit)?;
                result.set(base, 1);
            }
        }
        Some(result)
    }

    /// A type whose exponents come from a map of units to powers.
    pub fn from_units(units: &[(String, i32)]) -> Option<Self> {
        let mut result = Self::new();
        for (unit, power) in units {
            if unit == "number" {
                continue;
            }
            let base = if unit == "percent" { Base::Percent } else { unit_base(unit)? };
            result.set(base, result.exponent(base).checked_add(*power)?);
        }
        Some(result)
    }

    /// Apply a percent hint to a type that has none.
    fn apply_hint(&mut self, hint: Base) -> Option<()> {
        self.percent_hint = Some(hint);
        if hint != Base::Percent {
            let percent = self.exponent(Base::Percent);
            let grown = self.exponent(hint).checked_add(percent)?;
            self.set(hint, grown);
            self.set(Base::Percent, 0);
        }
        Some(())
    }

    fn same_entries(&self, other: &Self) -> bool {
        Base::ALL.iter().all(|base| self.exponent(*base) == other.exponent(*base))
    }

    /// <https://drafts.css-houdini.org/css-typed-om-1/#add-two-types>
    pub fn add_type(mut self, mut other: Self) -> Option<Self> {
        if let (Some(a), Some(b)) = (self.percent_hint, other.percent_hint)
            && a != b
        {
            return None;
        }
        if let Some(hint) = self.percent_hint
            && other.percent_hint.is_none()
        {
            other.apply_hint(hint)?;
        }
        if let Some(hint) = other.percent_hint
            && self.percent_hint.is_none()
        {
            self.apply_hint(hint)?;
        }
        if self.same_entries(&other) {
            return Some(self);
        }
        let percent_nonzero = self.exponent(Base::Percent) != 0 || other.exponent(Base::Percent) != 0;
        let other_nonzero =
            [Base::Length, Base::Angle, Base::Time, Base::Frequency, Base::Resolution, Base::Flex]
                .iter()
                .any(|base| self.exponent(*base) != 0 || other.exponent(*base) != 0);
        if percent_nonzero && other_nonzero {
            for hint in [Base::Length, Base::Angle, Base::Time, Base::Frequency, Base::Resolution, Base::Flex]
            {
                if self.percent_hint.is_some_and(|h| h != hint)
                    || other.percent_hint.is_some_and(|h| h != hint)
                {
                    continue;
                }
                let (mut a, mut b) = (self, other);
                if a.percent_hint.is_none() {
                    a.apply_hint(hint)?;
                }
                if b.percent_hint.is_none() {
                    b.apply_hint(hint)?;
                }
                if a.percent_hint == Some(hint) && b.percent_hint == Some(hint) && a.same_entries(&b) {
                    return Some(a);
                }
            }
        }
        None
    }

    /// <https://drafts.css-houdini.org/css-typed-om-1/#cssnumericvalue-multiply-two-types>
    pub fn multiply(mut self, mut other: Self) -> Option<Self> {
        if let (Some(a), Some(b)) = (self.percent_hint, other.percent_hint)
            && a != b
        {
            return None;
        }
        if let Some(hint) = self.percent_hint
            && other.percent_hint.is_none()
        {
            other.apply_hint(hint)?;
        }
        if let Some(hint) = other.percent_hint
            && self.percent_hint.is_none()
        {
            self.apply_hint(hint)?;
        }
        let mut result = self;
        for base in Base::ALL {
            let power = other.exponent(base);
            if power != 0 {
                result.set(base, result.exponent(base).checked_add(power)?);
            }
        }
        Some(result)
    }

    pub fn invert(mut self) -> Option<Self> {
        for base in Base::ALL {
            self.set(base, self.exponent(base).checked_neg()?);
        }
        Some(self)
    }

    pub fn has_no_entries(&self) -> bool {
        Base::ALL.iter().all(|base| self.exponent(*base) == 0)
    }

    fn is_single(&self, base: Base) -> bool {
        self.exponent(base) == 1 && Base::ALL.iter().all(|other| *other == base || self.exponent(*other) == 0)
    }

    /// Matches `<length>` where percentages are not allowed.
    pub fn matches_length(&self) -> bool {
        self.is_single(Base::Length) && self.percent_hint.is_none()
    }

    /// Matches `<length-percentage>`.
    pub fn matches_length_percentage(&self) -> bool {
        self.matches_percentage()
            || (self.is_single(Base::Length) && matches!(self.percent_hint, None | Some(Base::Length)))
    }

    pub fn matches_angle(&self) -> bool {
        self.is_single(Base::Angle) && self.percent_hint.is_none()
    }

    pub fn matches_number(&self) -> bool {
        self.has_no_entries() && self.percent_hint.is_none()
    }

    pub fn matches_percentage(&self) -> bool {
        self.is_single(Base::Percent) && matches!(self.percent_hint, None | Some(Base::Percent))
    }
}

/// The base type of a unit, or None if the unit is unknown.
/// `unit` is lowercased.
pub fn unit_base(unit: &str) -> Option<Base> {
    const LENGTHS: &[&str] = &[
        "cap", "ch", "em", "ex", "ic", "lh", "rcap", "rch", "rem", "rex", "ric", "rlh", "vw", "vh", "vi",
        "vb", "vmin", "vmax", "svw", "svh", "svi", "svb", "svmin", "svmax", "lvw", "lvh", "lvi", "lvb",
        "lvmin", "lvmax", "dvw", "dvh", "dvi", "dvb", "dvmin", "dvmax", "cqw", "cqh", "cqi", "cqb", "cqmin",
        "cqmax", "cm", "mm", "q", "in", "pt", "pc", "px",
    ];
    if unit == "number" || unit == "percent" {
        return None;
    }
    if unit == "fr" {
        return Some(Base::Flex);
    }
    if matches!(unit, "deg" | "grad" | "rad" | "turn") {
        return Some(Base::Angle);
    }
    if matches!(unit, "s" | "ms") {
        return Some(Base::Time);
    }
    if matches!(unit, "hz" | "khz") {
        return Some(Base::Frequency);
    }
    if matches!(unit, "dpi" | "dpcm" | "dppx") {
        return Some(Base::Resolution);
    }
    if LENGTHS.contains(&unit) {
        return Some(Base::Length);
    }
    None
}

/// Whether this is a unit the Typed OM API knows about.
pub fn valid_unit(unit: &str) -> bool {
    matches!(unit, "number" | "percent") || unit_base(unit).is_some()
}

/// The canonical unit of a unit with a fixed conversion ratio, and the factor
/// to reach it. Relative units convert only to themselves.
pub fn canonical(unit: &str) -> (String, f64) {
    let (name, factor) = match unit {
        "in" => ("px", 96.0),
        "cm" => ("px", 96.0 / 2.54),
        "mm" => ("px", 96.0 / 25.4),
        "q" => ("px", 96.0 / 101.6),
        "pt" => ("px", 96.0 / 72.0),
        "pc" => ("px", 16.0),
        "grad" => ("deg", 0.9),
        "rad" => ("deg", 180.0 / std::f64::consts::PI),
        "turn" => ("deg", 360.0),
        "ms" => ("s", 0.001),
        "khz" => ("hz", 1000.0),
        "dpi" => ("dppx", 1.0 / 96.0),
        "dpcm" => ("dppx", 2.54 / 96.0),
        _ => return (unit.to_owned(), 1.0),
    };
    (name.to_owned(), factor)
}

/// Whether two units have a fixed conversion ratio.
pub fn convertible(from: &str, to: &str) -> bool {
    if from == to {
        return true;
    }
    let (canonical_from, _) = canonical(from);
    let (canonical_to, _) = canonical(to);
    canonical_from == canonical_to && !matches!(canonical_from.as_str(), "em" | "rem")
}

/// A value in `from` as the same in `to`.
pub fn convert(value: f64, from: &str, to: &str) -> Option<f64> {
    if from == to {
        return Some(value);
    }
    let (canonical_from, factor_from) = canonical(from);
    let (canonical_to, factor_to) = canonical(to);
    if canonical_from != canonical_to {
        return None;
    }
    Some(value * factor_from / factor_to)
}

/// A numeric expression as written in CSS.
#[derive(Clone, Debug, PartialEq)]
pub enum MathExpr {
    Unit { value: f64, unit: String },
    Sum(Vec<MathExpr>),
    Product(Vec<MathExpr>),
    Negate(Box<MathExpr>),
    Invert(Box<MathExpr>),
    Min(Vec<MathExpr>),
    Max(Vec<MathExpr>),
    Clamp(Box<MathExpr>, Box<MathExpr>, Box<MathExpr>),
}

impl MathExpr {
    pub fn unit(value: f64, unit: &str) -> Self {
        Self::Unit { value, unit: unit.to_owned() }
    }

    pub fn numeric_type(&self) -> Option<NumericType> {
        Some(match self {
            Self::Unit { unit, .. } => NumericType::from_unit(unit)?,
            Self::Sum(values) | Self::Min(values) | Self::Max(values) => {
                let mut iter = values.iter();
                let mut result = iter.next()?.numeric_type()?;
                for value in iter {
                    result = result.add_type(value.numeric_type()?)?;
                }
                result
            }
            Self::Product(values) => {
                let mut iter = values.iter();
                let mut result = iter.next()?.numeric_type()?;
                for value in iter {
                    result = result.multiply(value.numeric_type()?)?;
                }
                result
            }
            Self::Clamp(lower, value, upper) => {
                lower.numeric_type()?.add_type(value.numeric_type()?)?.add_type(upper.numeric_type()?)?
            }
            Self::Negate(inner) => inner.numeric_type()?,
            Self::Invert(inner) => inner.numeric_type()?.invert()?,
        })
    }
}

fn number_token(token: &Token) -> Option<(f64, String)> {
    match token {
        Token::Number(n) => Some((f64::from(*n), "number".to_owned())),
        Token::Percentage(n) => Some((f64::from(*n), "percent".to_owned())),
        Token::Dimension(n, unit) => {
            let unit = unit.to_ascii_lowercase();
            unit_base(&unit)?;
            Some((f64::from(*n), unit))
        }
        _ => None,
    }
}

/// Parses a numeric value or math function from a string.
pub fn parse_numeric_text(text: &str) -> Option<MathExpr> {
    let tokens = tokens_for_value(text)?;
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    // Parentheses and math constants are only terms inside a calculation.
    if matches!(cursor.peek(), Some(Token::Ident(_) | Token::OpenParen)) {
        return None;
    }
    let result = value(&mut cursor, 0)?;
    cursor.trim();
    result.numeric_type()?;
    cursor.is_empty().then_some(result)
}

fn value(cursor: &mut Cursor, depth: usize) -> Option<MathExpr> {
    if depth > 32 {
        return None;
    }
    cursor.skip_whitespace();
    let token = cursor.peek()?.clone();
    match token {
        Token::Number(_) | Token::Percentage(_) | Token::Dimension(_, _) => {
            let (n, unit) = number_token(&token)?;
            cursor.next();
            Some(MathExpr::Unit { value: n, unit })
        }
        Token::Ident(name) if depth > 0 => {
            let lower = name.to_ascii_lowercase();
            let n = match lower.as_str() {
                "pi" => std::f64::consts::PI,
                "e" => std::f64::consts::E,
                "infinity" => f64::INFINITY,
                "-infinity" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                _ => return None,
            };
            cursor.next();
            Some(MathExpr::Unit { value: n, unit: "number".to_owned() })
        }
        Token::Function(name) => {
            let lower = name.to_ascii_lowercase();
            cursor.next();
            let body = cursor.block(&Token::CloseParen);
            math_function(&lower, body, depth + 1)
        }
        Token::OpenParen if depth > 0 => {
            cursor.next();
            let body = cursor.block(&Token::CloseParen);
            let mut inner = body;
            inner.trim();
            let result = expr(&mut inner, depth + 1)?;
            inner.trim();
            inner.is_empty().then_some(result)
        }
        _ => None,
    }
}

fn math_function(name: &str, mut body: Cursor, depth: usize) -> Option<MathExpr> {
    match name {
        "calc" => {
            body.trim();
            let inside = expr(&mut body, depth)?;
            body.trim();
            if !body.is_empty() {
                return None;
            }
            Some(match inside {
                MathExpr::Sum(_) => inside,
                other => MathExpr::Sum(vec![other]),
            })
        }
        "min" | "max" => {
            let args = arguments(body, depth)?;
            if args.is_empty() {
                return None;
            }
            Some(if name == "min" { MathExpr::Min(args) } else { MathExpr::Max(args) })
        }
        "clamp" => {
            let args = arguments(body, depth)?;
            if args.len() != 3 {
                return None;
            }
            let mut args = args.into_iter();
            Some(MathExpr::Clamp(Box::new(args.next()?), Box::new(args.next()?), Box::new(args.next()?)))
        }
        _ => None,
    }
}

fn arguments(mut body: Cursor, depth: usize) -> Option<Vec<MathExpr>> {
    body.trim();
    if body.is_empty() {
        return Some(Vec::new());
    }
    let mut result = Vec::new();
    loop {
        let mut part = body;
        part.trim();
        let expression = expr(&mut part, depth)?;
        part.trim();
        match part.peek() {
            None => {
                result.push(expression);
                return Some(result);
            }
            Some(Token::Comma) => {
                part.next();
                result.push(expression);
                part.trim();
                if part.is_empty() {
                    return None;
                }
                body = part;
            }
            _ => return None,
        }
    }
}

/// Reads `a + b - c`, leaving a plain value alone.
fn expr(cursor: &mut Cursor, depth: usize) -> Option<MathExpr> {
    cursor.trim();
    let first = product(cursor, depth)?;
    let mut terms = vec![first];
    let mut saw_operator = false;
    loop {
        let mut ahead = *cursor;
        if !ahead.skip_whitespace() {
            break;
        }
        let subtract = match ahead.peek() {
            Some(Token::Delim('+')) => false,
            Some(Token::Delim('-')) => true,
            _ => break,
        };
        ahead.next();
        if !ahead.skip_whitespace() {
            return None;
        }
        let rhs = product(&mut ahead, depth)?;
        *cursor = ahead;
        saw_operator = true;
        terms.push(wrap_negate(rhs, subtract));
    }
    if !saw_operator {
        return terms.into_iter().next();
    }
    Some(make_sum(terms))
}

fn wrap_negate(value: MathExpr, negate: bool) -> MathExpr {
    if negate { MathExpr::Negate(Box::new(value)) } else { value }
}

/// Flattens nested sums and adds together terms of compatible units.
fn make_sum(terms: Vec<MathExpr>) -> MathExpr {
    let mut flat: Vec<MathExpr> = Vec::new();
    for term in terms {
        match term {
            MathExpr::Sum(items) => flat.extend(items),
            other => flat.push(other),
        }
    }
    let mut result: Vec<MathExpr> = Vec::new();
    for term in flat {
        if let MathExpr::Unit { value, unit } = term {
            if let Some(MathExpr::Unit { value: old, unit: old_unit }) = result.last_mut()
                && convertible(&unit, old_unit)
                && let Some(converted) = convert(value, &unit, old_unit)
            {
                *old += converted;
                continue;
            }
            result.push(MathExpr::Unit { value, unit });
        } else {
            result.push(term);
        }
    }
    MathExpr::Sum(result)
}

fn product(cursor: &mut Cursor, depth: usize) -> Option<MathExpr> {
    cursor.trim();
    let first = value(cursor, depth)?;
    let mut operands = vec![first];
    let mut saw_operator = false;
    loop {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        let divides = match ahead.peek() {
            Some(Token::Delim('*')) => false,
            Some(Token::Delim('/')) => true,
            _ => break,
        };
        ahead.next();
        ahead.skip_whitespace();
        let rhs = value(&mut ahead, depth)?;
        *cursor = ahead;
        saw_operator = true;
        let rhs = simplify_value(rhs);
        if divides {
            operands.push(MathExpr::Invert(Box::new(rhs)));
        } else {
            operands.push(rhs);
        }
    }
    if !saw_operator {
        return operands.into_iter().next();
    }
    Some(make_product(operands))
}

fn simplify_value(value: MathExpr) -> MathExpr {
    match value {
        MathExpr::Sum(mut items) if items.len() == 1 => items.remove(0),
        other => other,
    }
}

fn make_product(operands: Vec<MathExpr>) -> MathExpr {
    let mut flat = Vec::new();
    for item in operands {
        match item {
            MathExpr::Product(items) => flat.extend(items),
            other => flat.push(other),
        }
    }
    // Fold products of unit values: a single remaining unit is a unit value.
    let mut coefficient = 1.0;
    let mut powers: Vec<(String, i32)> = Vec::new();
    let mut all_units = true;
    for item in &flat {
        match item {
            MathExpr::Unit { value, unit } if unit == "number" => coefficient *= value,
            MathExpr::Unit { value, unit } => {
                coefficient *= value;
                add_power(&mut powers, unit, 1);
            }
            MathExpr::Invert(inner) => match &**inner {
                MathExpr::Unit { value, unit } if unit == "number" => {
                    if *value == 0.0 {
                        all_units = false;
                        break;
                    }
                    coefficient /= value;
                }
                MathExpr::Unit { value, unit } => {
                    coefficient /= value;
                    add_power(&mut powers, unit, -1);
                }
                _ => {
                    all_units = false;
                    break;
                }
            },
            _ => {
                all_units = false;
                break;
            }
        }
    }
    if all_units {
        powers.retain(|(_, power)| *power != 0);
        match powers.as_slice() {
            [] => return MathExpr::unit(coefficient, "number"),
            [(unit, 1)] => return MathExpr::unit(coefficient, unit),
            _ => {}
        }
    }
    // Put a pure number factor first so that serialization is stable.
    flat.sort_by_key(|item| !matches!(item, MathExpr::Unit { unit, .. } if unit == "number"));
    MathExpr::Product(flat)
}

fn add_power(powers: &mut Vec<(String, i32)>, unit: &str, delta: i32) {
    if let Some((_, power)) = powers.iter_mut().find(|(known, _)| known == unit) {
        *power += delta;
    } else {
        powers.push((unit.to_owned(), delta));
    }
}

/// The identifier of a value that is just one identifier.
pub fn single_ident(text: &str) -> Option<String> {
    let tokens = tokens_for_value(text)?;
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    let Token::Ident(name) = cursor.next()?.clone() else { return None };
    cursor.trim();
    cursor.is_empty().then_some(name)
}

/// A piece of a CSSUnparsedValue.
#[derive(Clone, Debug, PartialEq)]
pub enum UnparsedPart {
    Text(String),
    Variable { name: String, fallback: Option<Vec<UnparsedPart>> },
}

/// Serializes tokens preserving white space at the ends.
fn tokens_text(tokens: &[Token]) -> String {
    let start = tokens.iter().take_while(|t| **t == Token::Whitespace).count();
    let end = tokens.iter().rev().take_while(|t| **t == Token::Whitespace).count();
    if start == tokens.len() {
        return " ".to_owned();
    }
    let middle = &tokens[start..tokens.len() - end];
    let mut out = String::new();
    if start > 0 {
        out.push(' ');
    }
    out.push_str(&crate::cssom::write_tokens(middle));
    if end > 0 {
        out.push(' ');
    }
    out
}

/// Reads a CSS component values list into transform functions.
#[derive(Clone, Debug, PartialEq)]
pub enum TransformExpr {
    Matrix { cells: [f64; 16], is_2d: bool },
    Translate { x: MathExpr, y: MathExpr, z: Option<MathExpr> },
    Rotate { x: MathExpr, y: MathExpr, z: MathExpr, angle: MathExpr, is_2d: bool },
    Scale { x: MathExpr, y: MathExpr, z: Option<MathExpr> },
    Skew { ax: MathExpr, ay: MathExpr },
    SkewX { ax: MathExpr },
    SkewY { ay: MathExpr },
    Perspective { length: Option<MathExpr> },
}

fn transform_args(mut body: Cursor) -> Option<Vec<MathExpr>> {
    body.trim();
    if body.is_empty() {
        return None;
    }
    let mut args = Vec::new();
    for mut part in body.split_commas() {
        part.trim();
        let parsed = value(&mut part, 0)?;
        part.trim();
        if !part.is_empty() {
            return None;
        }
        args.push(parsed);
    }
    Some(args)
}

fn as_number(expr: &MathExpr) -> Option<f64> {
    match expr {
        MathExpr::Unit { value, unit } if unit == "number" => Some(*value),
        _ => None,
    }
}

// CSS permits bare zero in length and angle slots. Typed OM requires the
// corresponding dimension, including when the value was read from a rule.
fn dimension(expr: &mut MathExpr, unit: &str, matches: fn(&NumericType) -> bool) -> Option<()> {
    if as_number(expr) == Some(0.0) {
        *expr = MathExpr::unit(0.0, unit);
    }
    matches(&expr.numeric_type()?).then_some(())
}

fn check_transform(expr: &mut TransformExpr) -> Option<()> {
    let angle = |value: &mut MathExpr| dimension(value, "deg", NumericType::matches_angle);
    let length = |value: &mut MathExpr| dimension(value, "px", NumericType::matches_length);
    match expr {
        TransformExpr::Translate { x, y, z } => {
            dimension(x, "px", NumericType::matches_length_percentage)?;
            dimension(y, "px", NumericType::matches_length_percentage)?;
            if let Some(z) = z {
                length(z)?;
            }
        }
        TransformExpr::Rotate { x, y, z, angle: a, .. } => {
            for axis in [x, y, z] {
                axis.numeric_type()?.matches_number().then_some(())?;
            }
            angle(a)?;
        }
        TransformExpr::Scale { x, y, z } => {
            for scale in [x, y].into_iter().chain(z.iter_mut()) {
                if let MathExpr::Unit { value, unit } = scale
                    && unit == "percent"
                {
                    *scale = MathExpr::unit(*value / 100.0, "number");
                }
                scale.numeric_type()?.matches_number().then_some(())?;
            }
        }
        TransformExpr::Skew { ax, ay } => {
            angle(ax)?;
            angle(ay)?;
        }
        TransformExpr::SkewX { ax } => angle(ax)?,
        TransformExpr::SkewY { ay } => angle(ay)?,
        TransformExpr::Perspective { length: Some(value) } => length(value)?,
        TransformExpr::Perspective { length: None } | TransformExpr::Matrix { .. } => {}
    }
    Some(())
}

/// Parses a transform list from its normalized CSS text.
pub fn parse_transform_list(text: &str) -> Option<Vec<TransformExpr>> {
    let tokens = tokens_for_value(text)?;
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    let mut list = Vec::new();
    loop {
        cursor.skip_whitespace();
        if cursor.is_empty() {
            break;
        }
        let Token::Function(name) = cursor.next()?.clone() else { return None };
        let body = cursor.block(&Token::CloseParen);
        let name = name.to_ascii_lowercase();
        let args = transform_args(body);
        let one = || match args.as_deref()? {
            [arg] => Some(arg.clone()),
            _ => None,
        };
        let mut parsed = match name.as_str() {
            "matrix" => {
                let numbers = args?.iter().map(as_number).collect::<Option<Vec<_>>>()?;
                if numbers.len() != 6 {
                    return None;
                }
                let mut cells = [0.0; 16];
                cells[0] = 1.0;
                cells[5] = 1.0;
                cells[10] = 1.0;
                cells[15] = 1.0;
                for (place, number) in [0usize, 1, 4, 5, 12, 13].into_iter().zip(numbers) {
                    cells[place] = number;
                }
                TransformExpr::Matrix { cells, is_2d: true }
            }
            "matrix3d" => {
                let numbers = args?.iter().map(as_number).collect::<Option<Vec<_>>>()?;
                if numbers.len() != 16 {
                    return None;
                }
                let cells: [f64; 16] = numbers.try_into().ok()?;
                TransformExpr::Matrix { cells, is_2d: false }
            }
            "translate" => {
                let args = args?;
                match args.len() {
                    1 => {
                        TransformExpr::Translate { x: args[0].clone(), y: MathExpr::unit(0.0, "px"), z: None }
                    }
                    2 => TransformExpr::Translate { x: args[0].clone(), y: args[1].clone(), z: None },
                    _ => return None,
                }
            }
            "translatex" => TransformExpr::Translate { x: one()?, y: MathExpr::unit(0.0, "px"), z: None },
            "translatey" => TransformExpr::Translate { x: MathExpr::unit(0.0, "px"), y: one()?, z: None },
            "translatez" => TransformExpr::Translate {
                x: MathExpr::unit(0.0, "px"),
                y: MathExpr::unit(0.0, "px"),
                z: Some(one()?),
            },
            "translate3d" => {
                let args = args?;
                if args.len() != 3 {
                    return None;
                }
                TransformExpr::Translate { x: args[0].clone(), y: args[1].clone(), z: Some(args[2].clone()) }
            }
            "scale" => {
                let args = args?;
                match args.len() {
                    1 => TransformExpr::Scale { x: args[0].clone(), y: args[0].clone(), z: None },
                    2 => TransformExpr::Scale { x: args[0].clone(), y: args[1].clone(), z: None },
                    _ => return None,
                }
            }
            "scalex" => TransformExpr::Scale { x: one()?, y: MathExpr::unit(1.0, "number"), z: None },
            "scaley" => TransformExpr::Scale { x: MathExpr::unit(1.0, "number"), y: one()?, z: None },
            "scalez" => TransformExpr::Scale {
                x: MathExpr::unit(1.0, "number"),
                y: MathExpr::unit(1.0, "number"),
                z: Some(one()?),
            },
            "scale3d" => {
                let args = args?;
                if args.len() != 3 {
                    return None;
                }
                TransformExpr::Scale { x: args[0].clone(), y: args[1].clone(), z: Some(args[2].clone()) }
            }
            "rotate" => TransformExpr::Rotate {
                x: MathExpr::unit(0.0, "number"),
                y: MathExpr::unit(0.0, "number"),
                z: MathExpr::unit(1.0, "number"),
                angle: one()?,
                is_2d: true,
            },
            "rotatex" => TransformExpr::Rotate {
                x: MathExpr::unit(1.0, "number"),
                y: MathExpr::unit(0.0, "number"),
                z: MathExpr::unit(0.0, "number"),
                angle: one()?,
                is_2d: false,
            },
            "rotatey" => TransformExpr::Rotate {
                x: MathExpr::unit(0.0, "number"),
                y: MathExpr::unit(1.0, "number"),
                z: MathExpr::unit(0.0, "number"),
                angle: one()?,
                is_2d: false,
            },
            "rotatez" => TransformExpr::Rotate {
                x: MathExpr::unit(0.0, "number"),
                y: MathExpr::unit(0.0, "number"),
                z: MathExpr::unit(1.0, "number"),
                angle: one()?,
                is_2d: false,
            },
            "rotate3d" => {
                let args = args?;
                if args.len() != 4 {
                    return None;
                }
                TransformExpr::Rotate {
                    x: args[0].clone(),
                    y: args[1].clone(),
                    z: args[2].clone(),
                    angle: args[3].clone(),
                    is_2d: false,
                }
            }
            "skew" => {
                let args = args?;
                match args.len() {
                    1 => TransformExpr::Skew { ax: args[0].clone(), ay: MathExpr::unit(0.0, "deg") },
                    2 => TransformExpr::Skew { ax: args[0].clone(), ay: args[1].clone() },
                    _ => return None,
                }
            }
            "skewx" => TransformExpr::SkewX { ax: one()? },
            "skewy" => TransformExpr::SkewY { ay: one()? },
            "perspective" => {
                let mut raw = body;
                raw.trim();
                if let Some(Token::Ident(word)) = raw.peek()
                    && word.eq_ignore_ascii_case("none")
                {
                    raw.next();
                    raw.trim();
                    if !raw.is_empty() {
                        return None;
                    }
                    TransformExpr::Perspective { length: None }
                } else {
                    match args {
                        Some(args) if args.len() == 1 => {
                            TransformExpr::Perspective { length: Some(args[0].clone()) }
                        }
                        _ => return None,
                    }
                }
            }
            _ => return None,
        };
        check_transform(&mut parsed)?;
        list.push(parsed);
    }
    (!list.is_empty()).then_some(list)
}

/// One channel as written in a color function.
#[derive(Clone, Debug, PartialEq)]
pub enum ColorChannel {
    Number(f64),
    Percent(f64),
    Angle(f64, String),
    None,
}

/// A color function as CSSColorValue.parse reads it.
#[derive(Clone, Debug, PartialEq)]
pub enum ColorExpr {
    Rgb { r: ColorChannel, g: ColorChannel, b: ColorChannel, alpha: ColorChannel },
    Hsl { h: ColorChannel, s: ColorChannel, l: ColorChannel, alpha: ColorChannel },
    Hwb { h: ColorChannel, w: ColorChannel, b: ColorChannel, alpha: ColorChannel },
    Lab { l: ColorChannel, a: ColorChannel, b: ColorChannel, alpha: ColorChannel },
    Lch { l: ColorChannel, c: ColorChannel, h: ColorChannel, alpha: ColorChannel },
    OkLab { l: ColorChannel, a: ColorChannel, b: ColorChannel, alpha: ColorChannel },
    OkLch { l: ColorChannel, c: ColorChannel, h: ColorChannel, alpha: ColorChannel },
    Color { space: String, channels: [ColorChannel; 3], alpha: ColorChannel },
    Keyword(String),
}

fn color_part(cursor: &mut Cursor) -> Option<ColorChannel> {
    cursor.skip_whitespace();
    let token = cursor.peek()?.clone();
    let part = match token {
        Token::Ident(word) if word.eq_ignore_ascii_case("none") => {
            cursor.next();
            ColorChannel::None
        }
        Token::Number(n) => {
            cursor.next();
            ColorChannel::Number(f64::from(n))
        }
        Token::Percentage(n) => {
            cursor.next();
            ColorChannel::Percent(f64::from(n))
        }
        Token::Dimension(n, unit) => {
            let unit = unit.to_ascii_lowercase();
            if !matches!(unit.as_str(), "deg" | "grad" | "rad" | "turn") {
                return None;
            }
            cursor.next();
            ColorChannel::Angle(f64::from(n), unit)
        }
        _ => return None,
    };
    Some(part)
}

fn color_parts(mut body: Cursor) -> Option<Vec<ColorChannel>> {
    body.trim();
    if body.is_empty() {
        return None;
    }
    let comma_parts = body.split_commas();
    if comma_parts.len() > 1 {
        let mut parts = Vec::new();
        for mut part in comma_parts {
            part.trim();
            parts.push(color_part(&mut part)?);
            part.trim();
            if !part.is_empty() {
                return None;
            }
        }
        return (parts.len() == 3 || parts.len() == 4).then_some(parts);
    }
    let mut parts = Vec::new();
    let mut cursor = body;
    loop {
        cursor.skip_whitespace();
        if cursor.is_empty() {
            break;
        }
        if parts.len() == 3 {
            if cursor.peek() != Some(&Token::Delim('/')) {
                return None;
            }
            cursor.next();
            parts.push(color_part(&mut cursor)?);
            cursor.skip_whitespace();
            if !cursor.is_empty() {
                return None;
            }
            break;
        }
        parts.push(color_part(&mut cursor)?);
        if parts.len() > 4 {
            return None;
        }
    }
    (parts.len() == 3 || parts.len() == 4).then_some(parts)
}

fn hue(part: ColorChannel) -> ColorChannel {
    match part {
        ColorChannel::Number(n) => ColorChannel::Angle(n, "deg".to_owned()),
        other => other,
    }
}

/// Reads text as a single CSS color for CSSColorValue.parse.
pub fn parse_color(text: &str) -> Option<ColorExpr> {
    use crate::values::{Color, is_system_color};
    let tokens = tokens_for_value(text)?;
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    match cursor.peek()? {
        Token::Ident(name) if is_system_color(name) || name.eq_ignore_ascii_case("currentcolor") => {
            (cursor.tokens().len() == 1).then(|| ColorExpr::Keyword(name.to_ascii_lowercase()))
        }
        Token::Ident(_) | Token::Hash(..) => {
            let color = Color::parse(&mut cursor)?;
            if !cursor.is_empty() {
                return None;
            }
            Some(ColorExpr::Rgb {
                r: ColorChannel::Number(f64::from(color.r)),
                g: ColorChannel::Number(f64::from(color.g)),
                b: ColorChannel::Number(f64::from(color.b)),
                alpha: ColorChannel::Percent(f64::from(color.a) / 255.0 * 100.0),
            })
        }
        Token::Function(name) => {
            // Validate the syntax and the allowed dimensions with the same
            // parser that consumes declarations. Preserve the original units.
            let mut check = cursor;
            Color::parse(&mut check)?;
            if !check.is_empty() {
                return None;
            }
            cursor.next();
            let mut body = cursor.block(&Token::CloseParen);
            cursor.trim();
            if !cursor.is_empty() {
                return None;
            }
            let space = if name == "color" {
                body.skip_whitespace();
                let Token::Ident(space) = body.next()? else { return None };
                Some(space.to_ascii_lowercase())
            } else {
                None
            };
            let parts = color_parts(body)?;
            let alpha = match parts.get(3).cloned() {
                Some(ColorChannel::Number(n)) => ColorChannel::Percent(n.clamp(0.0, 1.0) * 100.0),
                Some(ColorChannel::Percent(n)) => ColorChannel::Percent(n.clamp(0.0, 100.0)),
                Some(ColorChannel::None) => ColorChannel::None,
                Some(ColorChannel::Angle(..)) => return None,
                None => ColorChannel::Percent(100.0),
            };
            let channel = |index: usize| parts.get(index).cloned();
            match name.as_str() {
                "color" => Some(ColorExpr::Color {
                    space: space?,
                    channels: [channel(0)?, channel(1)?, channel(2)?],
                    alpha,
                }),
                "rgb" | "rgba" => {
                    Some(ColorExpr::Rgb { r: channel(0)?, g: channel(1)?, b: channel(2)?, alpha })
                }
                "hsl" | "hsla" => {
                    Some(ColorExpr::Hsl { h: hue(channel(0)?), s: channel(1)?, l: channel(2)?, alpha })
                }
                "hwb" => Some(ColorExpr::Hwb { h: hue(channel(0)?), w: channel(1)?, b: channel(2)?, alpha }),
                "lab" => Some(ColorExpr::Lab { l: channel(0)?, a: channel(1)?, b: channel(2)?, alpha }),
                "lch" => Some(ColorExpr::Lch { l: channel(0)?, c: channel(1)?, h: hue(channel(2)?), alpha }),
                "oklab" => Some(ColorExpr::OkLab { l: channel(0)?, a: channel(1)?, b: channel(2)?, alpha }),
                "oklch" => {
                    Some(ColorExpr::OkLch { l: channel(0)?, c: channel(1)?, h: hue(channel(2)?), alpha })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Splits a property value at top-level commas, or spaces for filter lists.
pub fn split_value_list(text: &str, spaces: bool) -> Option<Vec<String>> {
    let tokens = tokens_for_value(text)?;
    let mut cursor = Cursor::new(&tokens);
    let mut parts = Vec::new();
    let separator = if spaces { Token::Whitespace } else { Token::Comma };
    loop {
        let mut part = cursor.take_until(|t| *t == separator);
        part.trim();
        if !part.is_empty() {
            parts.push(crate::cssom::write_tokens(part.tokens()));
        }
        if cursor.next().is_none() {
            break;
        }
    }
    Some(parts)
}

/// Reads CSS component values into the pieces of a CSSUnparsedValue.
pub fn parse_unparsed(text: &str) -> Option<Vec<UnparsedPart>> {
    let tokens = tokens_for_value(text)?;
    parse_unparsed_tokens(&tokens, 0)
}

fn parse_unparsed_tokens(tokens: &[Token], depth: usize) -> Option<Vec<UnparsedPart>> {
    if depth > 32 {
        return None;
    }
    let mut parts: Vec<UnparsedPart> = Vec::new();
    let mut text: Vec<Token> = Vec::new();
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.peek() {
        match token {
            Token::Function(name) if name.eq_ignore_ascii_case("var") => {
                flush_unparsed(&mut text, &mut parts);
                cursor.next();
                let body = cursor.block(&Token::CloseParen);
                let mut inside = body;
                inside.skip_whitespace();
                let Some(Token::Ident(name)) = inside.next() else { return None };
                if !name.starts_with("--") || name.len() <= 2 {
                    return None;
                }
                let name = name.clone();
                inside.skip_whitespace();
                let fallback = if inside.peek() == Some(&Token::Comma) {
                    inside.next();
                    let rest = inside.tokens();
                    Some(parse_unparsed_tokens(rest, depth + 1)?)
                } else if inside.is_empty() {
                    None
                } else {
                    return None;
                };
                parts.push(UnparsedPart::Variable { name, fallback });
            }
            _ => {
                text.push(token.clone());
                cursor.next();
            }
        }
    }
    flush_unparsed(&mut text, &mut parts);
    Some(parts)
}

fn flush_unparsed(text: &mut Vec<Token>, parts: &mut Vec<UnparsedPart>) {
    if text.is_empty() {
        return;
    }
    let rendered = tokens_text(text);
    text.clear();
    if rendered.is_empty() {
        return;
    }
    if let Some(UnparsedPart::Text(previous)) = parts.last_mut() {
        previous.push_str(&rendered);
    } else {
        parts.push(UnparsedPart::Text(rendered));
    }
}

/// Formats a number the way CSSOM does, at most six digits after the point.
pub fn number_text(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.is_infinite() {
        return if n < 0.0 { "-Infinity".to_owned() } else { "Infinity".to_owned() };
    }
    let text = format!("{n:.6}");
    let short = if n == 0.0 { "0".to_owned() } else { format!("{n}") };
    let text = if short.len() < text.len() && !short.contains('e') { short } else { text };
    if !text.contains('.') {
        return text;
    }
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if matches!(trimmed, "-0" | "") { "0".to_owned() } else { trimmed.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_keep_their_axes_and_property_grammar() {
        for name in ["object-position", "offset-anchor", "offset-position", "perspective-origin"] {
            for (value, text) in [
                ("TOP", "center top"),
                ("bottom left", "left bottom"),
                ("0 25%", "0px 25%"),
                ("bottom 0 right 2em", "right 2em bottom 0px"),
                ("initial", "initial"),
                ("var(--Point)", "var(--Point)"),
            ] {
                assert_eq!(specified_value(name, value).as_deref(), Some(text), "{name}: {value}");
            }
            for value in ["none", "left right", "top 1px", "right 2px top", "30deg", "10%, 20%"] {
                assert_eq!(specified_value(name, value), None, "{name}: {value}");
            }
        }
        assert_eq!(specified_value("perspective-origin", "auto"), None);
        assert_eq!(specified_value("offset-anchor", "normal"), None);
        assert_eq!(specified_value("offset-position", "normal").as_deref(), Some("normal"));
        assert_eq!(specified_value("offset-anchor", "auto").as_deref(), Some("auto"));
        assert_eq!(specified_value("offset-distance", "-21%").as_deref(), Some("-21%"));
        assert_eq!(specified_value("offset-distance", "1px 2px"), None);
    }

    #[test]
    fn position_lists_keep_component_boundaries_and_limits() {
        let name = "background-position";
        let text = specified_value(name, "top right 0, min(1em,20%)50%, 10%20%").unwrap();
        assert_eq!(text, "right 0px top, min(1em, 20%) 50%, 10% 20%");
        assert_eq!(specified_value(name, &text).as_ref(), Some(&text));
        assert_eq!(split_value_list(&text, false).unwrap().len(), 3);
        let many = "top,".repeat(MAX_COMPONENTS / 2) + "left";
        assert!(specified_value(name, &many).is_none());
        let deep = format!("{}1%{} 0", "calc(".repeat(100), ")".repeat(100));
        assert!(specified_value(name, &deep).is_none());
    }

    #[test]
    fn units_have_types() {
        assert_eq!(NumericType::from_unit("number"), Some(NumericType::default()));
        assert_eq!(NumericType::from_unit("px").unwrap().exponent(Base::Length), 1);
        assert_eq!(NumericType::from_unit("percent").unwrap().exponent(Base::Percent), 1);
        assert_eq!(NumericType::from_unit("lemon"), None);
    }

    #[test]
    fn types_add_and_multiply() {
        let length = NumericType::from_unit("px").unwrap();
        let percent = NumericType::from_unit("percent").unwrap();
        let sum = length.add_type(percent).unwrap();
        assert_eq!(sum.exponent(Base::Length), 1);
        assert_eq!(sum.exponent(Base::Percent), 0);
        assert_eq!(sum.percent_hint, Some(Base::Length));
        let product = length.multiply(length).unwrap();
        assert_eq!(product.exponent(Base::Length), 2);
        assert!(length.add_type(NumericType::from_unit("s").unwrap()).is_none());
    }

    #[test]
    fn units_convert() {
        assert_eq!(convert(1.0, "in", "px"), Some(96.0));
        assert_eq!(convert(96.0, "px", "in"), Some(1.0));
        assert_eq!(convert(1.0, "turn", "deg"), Some(360.0));
        assert_eq!(convert(1.0, "em", "px"), None);
        assert_eq!(convert(1.0, "em", "em"), Some(1.0));
    }

    #[test]
    fn parses_colors() {
        assert!(matches!(parse_color("rgb(255, 0, 0)"), Some(ColorExpr::Rgb { .. })));
        assert!(matches!(parse_color("hsl(195, 100%, 50%)"), Some(ColorExpr::Hsl { .. })));
        assert!(matches!(parse_color("hwb(200 31% 38% / 0.5)"), Some(ColorExpr::Hwb { .. })));
        assert_eq!(parse_color("GrayText"), Some(ColorExpr::Keyword("graytext".to_owned())));
        assert_eq!(parse_color("initial"), None);
    }

    #[test]
    fn parses_a_calc() {
        let parsed = parse_numeric_text("calc(1px + 2em)").unwrap();
        assert!(matches!(parsed, MathExpr::Sum(items) if items.len() == 2));
        let parsed = parse_numeric_text("calc(1px + 1in)").unwrap();
        assert_eq!(parsed, MathExpr::Sum(vec![MathExpr::unit(97.0, "px")]));
    }

    #[test]
    fn calculations_check_types_and_consume_the_entire_expression() {
        let expr = parse_numeric_text("clamp(0px, 20% - 1em, 50px)").unwrap();
        assert!(expr.numeric_type().unwrap().matches_length_percentage());
        for text in [
            "pi",
            "(1px)",
            "1number",
            "1percent",
            "calc(1px + 2s)",
            "calc(1px+ 2px)",
            "calc((1px 2px) + 1px)",
            "max(1px, 2px,)",
        ] {
            assert_eq!(parse_numeric_text(text), None, "{text}");
        }
        let angle = parse_numeric_text("calc(pi * 1rad)").unwrap();
        assert!(angle.numeric_type().unwrap().matches_angle());
    }

    #[test]
    fn powers_do_not_wrap_or_panic() {
        let max = NumericType::from_units(&[("px".into(), i32::MAX)]).unwrap();
        let min = NumericType::from_units(&[("s".into(), i32::MIN)]).unwrap();
        assert_eq!(max.multiply(NumericType::from_unit("em").unwrap()), None);
        assert_eq!(min.invert(), None);
        assert!(NumericType::from_units(&[("in".into(), i32::MAX), ("cm".into(), 1)]).is_none());
    }

    #[test]
    fn nested_calculations_and_fallbacks_are_bounded() {
        let nested = |start: &str| format!("{}1px{}", start.repeat(1000), ")".repeat(1000));
        assert!(parse_numeric_text(&nested("calc(")).is_none());
        assert!(parse_unparsed(&nested("var(--size, ")).is_none());
        let parts = parse_unparsed("var(--Size, var(--Fallback, 4px))").unwrap();
        let [UnparsedPart::Variable { name, fallback: Some(fallback) }] = parts.as_slice() else {
            panic!("expected the outer var()")
        };
        assert_eq!(name, "--Size");
        let inner = fallback.last();
        assert!(matches!(inner, Some(UnparsedPart::Variable { name, .. }) if name == "--Fallback"));
    }

    #[test]
    fn typed_inputs_stop_at_the_component_limit() {
        let at_limit = ",".repeat(MAX_COMPONENTS);
        assert!(specified_value("--steps", &at_limit).is_some());
        let too_long = format!("{at_limit},");
        assert!(specified_value("--steps", &too_long).is_none());
        assert!(parse_unparsed(&too_long).is_none());
        assert!(split_value_list(&too_long, false).is_none());
        assert_eq!(specified_value("--tag", "item([1").as_deref(), Some("item([1])"));
        assert_eq!(specified_value("--tag", "1; color: blue"), None);
    }

    #[test]
    fn list_separators_only_split_at_the_top_level() {
        let values = split_value_list("one, fn(2, 3), \"four, five\"", false).unwrap();
        assert_eq!(values, ["one", "fn(2, 3)", "\"four, five\""]);
        let values = split_value_list("blur(1px) drop-shadow(1px 2px black)", true).unwrap();
        assert_eq!(values, ["blur(1px)", "drop-shadow(1px 2px black)"]);
    }

    #[test]
    fn transforms_require_the_correct_arity_and_dimensions() {
        let transforms = parse_transform_list("translate(0, 25%) rotate(0) scale(50%)").unwrap();
        assert_eq!(
            transforms[0],
            TransformExpr::Translate {
                x: MathExpr::unit(0.0, "px"),
                y: MathExpr::unit(25.0, "percent"),
                z: None
            }
        );
        let TransformExpr::Rotate { angle, .. } = &transforms[1] else { panic!("expected rotate") };
        let TransformExpr::Scale { x, .. } = &transforms[2] else { panic!("expected scale") };
        assert_eq!(angle, &MathExpr::unit(0.0, "deg"));
        assert_eq!(x, &MathExpr::unit(0.5, "number"));
        let invalid =
            ["rotate(1px)", "rotate(1deg, 2deg)", "translateX(5s)", "translateZ(50%)", "scaleX(1, 2)"];
        for text in invalid {
            assert!(parse_transform_list(text).is_none(), "{text}");
        }
    }

    #[test]
    fn color_channels_and_alpha_use_css_grammar() {
        for text in ["rgb(1deg 2 3)", "hsl(25% 50% 50%)", "hwb(20, 0%, 0%)", "rgb(1 2 3 / 90deg)"] {
            assert_eq!(parse_color(text), None, "{text}");
        }
        let color = parse_color("color(display-p3 1 0 0 / 50%)").unwrap();
        let ColorExpr::Color { space, alpha, .. } = color else { panic!("expected color()") };
        assert_eq!(space, "display-p3");
        assert_eq!(alpha, ColorChannel::Percent(50.0));
    }
}
