//! Writing calculation trees as CSS.

use super::read::parse_function;
use super::simplification::{distribute, simplify};
use super::{Calc, Hint, MathFn, Rounding, Unit};
use crate::syntax::Token;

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

/// The tokens of one simplified math function, for specified values.
pub(crate) fn simplify_function(name: &str, body: &[Token], hint: Hint) -> Option<Vec<Token>> {
    let calc = parse_function(name, body, hint)?;
    let calc = simplify(distribute(simplify(calc, hint)), hint);
    let keep_calc = name.eq_ignore_ascii_case("calc")
        && matches!(
            &calc,
            Calc::Call(
                MathFn::Pow
                    | MathFn::Sqrt
                    | MathFn::Exp
                    | MathFn::Log
                    | MathFn::Sin
                    | MathFn::Cos
                    | MathFn::Tan
                    | MathFn::Asin
                    | MathFn::Acos
                    | MathFn::Atan
                    | MathFn::Atan2
                    | MathFn::Hypot
                    | MathFn::Abs
                    | MathFn::Sign
                    | MathFn::Round(_)
                    | MathFn::Mod
                    | MathFn::Rem
                    | MathFn::Progress { .. },
                _
            )
        );
    let text = if keep_calc {
        match &calc {
            Calc::Call(function, args) => format!("calc({})", call_text(*function, args)),
            _ => serialize_math(&calc, false)?,
        }
    } else {
        serialize_math(&calc, false)?
    };
    Some(crate::syntax::tokenize(&text))
}

/// Serializes a math function at the root of a value.
pub(crate) fn serialize_math(calc: &Calc, computed: bool) -> Option<String> {
    if computed && let Some((unit, value)) = calc.leaf() {
        return Some(leaf_text(unit, value));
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
            Some(format!("calc({})", leaf_text(unit, value)))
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
            Some(leaf_text(unit, value))
        }
        Calc::Call(function, args) => Some(call_text(*function, args)),
        Calc::Negate(inner) => Some(format!("(-1 * {})", tree_text(inner)?)),
        Calc::Invert(inner) => Some(format!("(1 / {})", tree_text(inner)?)),
        Calc::Scale(factor, inner) => Some(format!("({} * {})", format_number(*factor), tree_text(inner)?)),
        Calc::Sum(list) => {
            let (first, rest) = list.split_first()?;
            let mut out = String::from("(");
            out.push_str(&tree_text(first)?);
            for term in rest {
                match term {
                    Calc::Negate(inner) => {
                        out.push_str(" - ");
                        out.push_str(&tree_text(inner)?);
                    }
                    _ => {
                        if let Some((unit, value)) = term.leaf()
                            && (value < 0.0 || (value == 0.0 && value.is_sign_negative()))
                        {
                            out.push_str(" - ");
                            let positive = if value.is_infinite() { f32::INFINITY } else { -value };
                            out.push_str(&leaf_text(unit, positive));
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
            let (first, rest) = list.split_first()?;
            let mut out = String::from("(");
            out.push_str(&tree_text(first)?);
            for child in rest {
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
    if let MathFn::Round(strategy) = function
        && strategy != Rounding::Nearest
        && let Some(word) = super::simplification::rounding_name(strategy)
    {
        inner.push_str(word);
        inner.push_str(", ");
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

fn leaf_text(unit: Unit, value: f32) -> String {
    let number = if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value.is_sign_negative() { "-infinity".to_owned() } else { "infinity".to_owned() }
    } else {
        format_number(value)
    };
    if value.is_nan() || value.is_infinite() {
        if unit == Unit::Number {
            return number;
        }
        let one = if unit == Unit::Percent { "1%".to_owned() } else { format!("1{}", unit.text()) };
        return format!("{number} * {one}");
    }
    if unit == Unit::Number { number } else { format!("{number}{}", unit.text()) }
}

/// Writes a computed math tree for a length, where it may still have
/// percentages.
pub(crate) fn serialize_computed_length(calc: &Calc) -> Option<String> {
    serialize_math(calc, true)
}
