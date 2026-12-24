//! Values and arithmetic of CSS Typed OM:
//! <https://drafts.css-houdini.org/css-typed-om-1/>
//!
//! Numbers, units and their types, and how a CSS math expression is read
//! into a tree.

use crate::syntax::{Cursor, Token, tokenize};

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
            result.powers[base.index()] += power;
        }
        Some(result)
    }

    /// Apply a percent hint to a type that has none.
    fn apply_hint(&mut self, hint: Base) {
        self.percent_hint = Some(hint);
        if hint != Base::Percent {
            let percent = self.exponent(Base::Percent);
            let grown = self.exponent(hint) + percent;
            self.set(hint, grown);
            self.set(Base::Percent, 0);
        }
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
            other.apply_hint(hint);
        }
        if let Some(hint) = other.percent_hint
            && self.percent_hint.is_none()
        {
            self.apply_hint(hint);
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
                    a.apply_hint(hint);
                }
                if b.percent_hint.is_none() {
                    b.apply_hint(hint);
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
            other.apply_hint(hint);
        }
        if let Some(hint) = other.percent_hint
            && self.percent_hint.is_none()
        {
            self.apply_hint(hint);
        }
        let mut result = self;
        for base in Base::ALL {
            let power = other.exponent(base);
            if power != 0 {
                result.set(base, result.exponent(base) + power);
            }
        }
        Some(result)
    }

    pub fn invert(mut self) -> Self {
        for base in Base::ALL {
            self.set(base, -self.exponent(base));
        }
        self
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
        self.has_no_entries()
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
            Self::Invert(inner) => inner.numeric_type()?.invert(),
        })
    }
}

fn number_token(token: &Token) -> Option<(f64, String)> {
    match token {
        Token::Number(n) => Some((f64::from(*n), "number".to_owned())),
        Token::Percentage(n) => Some((f64::from(*n), "percent".to_owned())),
        Token::Dimension(n, unit) => {
            let unit = unit.to_ascii_lowercase();
            valid_unit(&unit).then_some((f64::from(*n), unit))
        }
        _ => None,
    }
}

/// Parses a numeric value or math function from a string.
pub fn parse_numeric_text(text: &str) -> Option<MathExpr> {
    let tokens = tokenize(text);
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    let result = value(&mut cursor, 0)?;
    cursor.trim();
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
        Token::Ident(name) => {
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
        Token::OpenParen => {
            cursor.next();
            let body = cursor.block(&Token::CloseParen);
            let mut inner = body;
            inner.trim();
            expr(&mut inner, depth + 1)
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
        ahead.skip_whitespace();
        let subtract = match ahead.peek() {
            Some(Token::Delim('+')) => false,
            Some(Token::Delim('-')) => true,
            _ => break,
        };
        ahead.next();
        ahead.skip_whitespace();
        let Some(rhs) = product(&mut ahead, depth) else { break };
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
            [(unit, -1)] => return MathExpr::Invert(Box::new(MathExpr::unit(coefficient, unit))),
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

/// Parses a numeric value from tokens already checked by the property parser.
pub fn numeric_from_tokens(tokens: &[Token]) -> Option<MathExpr> {
    let mut cursor = Cursor::new(tokens);
    cursor.trim();
    let result = value(&mut cursor, 0)?;
    cursor.trim();
    cursor.is_empty().then_some(result)
}

/// The identifier of a value that is just one identifier.
pub fn single_ident(text: &str) -> Option<String> {
    let tokens = tokenize(text);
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

fn transform_args(mut body: Cursor, depth: usize) -> Option<Vec<MathExpr>> {
    body.trim();
    if body.is_empty() {
        return None;
    }
    let mut args = Vec::new();
    for mut part in body.split_commas() {
        part.trim();
        let parsed = value(&mut part, depth)?;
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

/// Parses a transform list from its normalized CSS text.
pub fn parse_transform_list(text: &str) -> Option<Vec<TransformExpr>> {
    let tokens = tokenize(text);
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
        let args = transform_args(body, 1);
        let parsed = match name.as_str() {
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
            "translatex" => {
                TransformExpr::Translate { x: args?.first()?.clone(), y: MathExpr::unit(0.0, "px"), z: None }
            }
            "translatey" => {
                TransformExpr::Translate { x: MathExpr::unit(0.0, "px"), y: args?.first()?.clone(), z: None }
            }
            "translatez" => TransformExpr::Translate {
                x: MathExpr::unit(0.0, "px"),
                y: MathExpr::unit(0.0, "px"),
                z: Some(args?.first()?.clone()),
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
            "scalex" => {
                TransformExpr::Scale { x: args?.first()?.clone(), y: MathExpr::unit(1.0, "number"), z: None }
            }
            "scaley" => {
                TransformExpr::Scale { x: MathExpr::unit(1.0, "number"), y: args?.first()?.clone(), z: None }
            }
            "scalez" => TransformExpr::Scale {
                x: MathExpr::unit(1.0, "number"),
                y: MathExpr::unit(1.0, "number"),
                z: Some(args?.first()?.clone()),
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
                angle: args?.first()?.clone(),
                is_2d: true,
            },
            "rotatex" => TransformExpr::Rotate {
                x: MathExpr::unit(1.0, "number"),
                y: MathExpr::unit(0.0, "number"),
                z: MathExpr::unit(0.0, "number"),
                angle: args?.first()?.clone(),
                is_2d: false,
            },
            "rotatey" => TransformExpr::Rotate {
                x: MathExpr::unit(0.0, "number"),
                y: MathExpr::unit(1.0, "number"),
                z: MathExpr::unit(0.0, "number"),
                angle: args?.first()?.clone(),
                is_2d: false,
            },
            "rotatez" => TransformExpr::Rotate {
                x: MathExpr::unit(0.0, "number"),
                y: MathExpr::unit(0.0, "number"),
                z: MathExpr::unit(1.0, "number"),
                angle: args?.first()?.clone(),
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
            "skewx" => TransformExpr::SkewX { ax: args?.first()?.clone() },
            "skewy" => TransformExpr::SkewY { ay: args?.first()?.clone() },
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
        list.push(parsed);
    }
    Some(list)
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

fn color_alpha(part: ColorChannel) -> ColorChannel {
    match part {
        ColorChannel::Number(n) => ColorChannel::Percent(n * 100.0),
        ColorChannel::Percent(p) => ColorChannel::Percent(p),
        ColorChannel::None => ColorChannel::None,
        ColorChannel::Angle(_, _) => ColorChannel::Angle(0.0, "deg".to_owned()),
    }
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
    let tokens = tokenize(text.trim());
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    let token = cursor.peek()?.clone();
    match token {
        Token::Ident(name) => {
            if is_system_color(&name) {
                cursor.next();
                cursor.trim();
                return cursor.is_empty().then(|| ColorExpr::Keyword(name.to_ascii_lowercase()));
            }
            let color = Color::from_css(text)?;
            cursor.next();
            cursor.trim();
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
        Token::Hash(_) => {
            let color = Color::from_css(text)?;
            cursor.next();
            cursor.trim();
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
            cursor.next();
            let body = cursor.block(&Token::CloseParen);
            cursor.trim();
            if !cursor.is_empty() {
                return None;
            }
            let parts = color_parts(body)?;
            let alpha = match parts.get(3).cloned() {
                Some(part) => color_alpha(part),
                None => ColorChannel::Percent(100.0),
            };
            let channel = |index: usize| parts.get(index).cloned();
            match name.to_ascii_lowercase().as_str() {
                "rgb" | "rgba" => {
                    Some(ColorExpr::Rgb { r: channel(0)?, g: channel(1)?, b: channel(2)?, alpha })
                }
                "hsl" | "hsla" => {
                    Some(ColorExpr::Hsl { h: hue(channel(0)?), s: channel(1)?, l: channel(2)?, alpha })
                }
                "hwb" => Some(ColorExpr::Hwb { h: hue(channel(0)?), w: channel(1)?, b: channel(2)?, alpha }),
                "lab" => Some(ColorExpr::Lab { l: channel(0)?, a: channel(1)?, b: channel(2)?, alpha }),
                "lch" => Some(ColorExpr::Lch { l: channel(0)?, c: channel(1)?, h: channel(2)?, alpha }),
                "oklab" => Some(ColorExpr::OkLab { l: channel(0)?, a: channel(1)?, b: channel(2)?, alpha }),
                "oklch" => Some(ColorExpr::OkLch { l: channel(0)?, c: channel(1)?, h: channel(2)?, alpha }),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Splits a property value at top-level commas, trimmed.
pub fn split_value_list(text: &str) -> Vec<String> {
    let tokens = tokenize(text);
    let mut cursor = Cursor::new(&tokens);
    let mut parts = Vec::new();
    loop {
        let part = cursor.take_until(|t| *t == Token::Comma);
        let mut part = part;
        part.trim();
        parts.push(crate::cssom::write_tokens(part.tokens()));
        if cursor.next().is_none() {
            break;
        }
    }
    parts
}

/// Reads CSS component values into the pieces of a CSSUnparsedValue.
pub fn parse_unparsed(text: &str) -> Option<Vec<UnparsedPart>> {
    let tokens = tokenize(text);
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
}
