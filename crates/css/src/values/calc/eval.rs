//! Working out a calculation tree once the units are known.

use super::{ANGLE, Calc, Hint, MathFn, Rounding, Type};
use crate::values::Length;

pub(super) fn eval_tree(calc: &Calc, leaf: &impl Fn(&Length) -> f32) -> f64 {
    match calc {
        Calc::Number(n) => f64::from(*n),
        Calc::Length(length) => f64::from(leaf(length)),
        Calc::Angle(a) | Calc::Time(a) | Calc::Frequency(a) | Calc::Resolution(a) | Calc::Flex(a) => {
            f64::from(*a)
        }
        Calc::Sum(list) => list.iter().map(|c| eval_tree(c, leaf)).sum(),
        Calc::Product(list) => list.iter().map(|c| eval_tree(c, leaf)).product(),
        Calc::Negate(inner) => -eval_tree(inner, leaf),
        Calc::Invert(inner) => 1.0 / eval_tree(inner, leaf),
        Calc::Scale(factor, inner) => f64::from(*factor) * eval_tree(inner, leaf),
        Calc::Call(function, args) => eval_call(*function, args, leaf),
    }
}

fn eval_call(function: MathFn, args: &[Calc], leaf: &impl Fn(&Length) -> f32) -> f64 {
    let value = |arg: &Calc| eval_tree(arg, leaf);
    match function {
        MathFn::Min | MathFn::Max => {
            let mut iter = args.iter().map(value);
            let Some(first) = iter.next() else { return f64::NAN };
            iter.fold(first, |total, next| {
                if matches!(function, MathFn::Min) { min(total, next) } else { max(total, next) }
            })
        }
        MathFn::Hypot => {
            let mut total = 0.0;
            let mut infinite = false;
            for arg in args {
                let n = value(arg);
                if n.is_nan() {
                    return f64::NAN;
                }
                if n.is_infinite() {
                    infinite = true;
                }
                total += n * n;
            }
            if infinite { f64::INFINITY } else { total.sqrt() }
        }
        MathFn::Clamp => match args {
            [least, middle, most] => apply(function, &[value(least), value(middle), value(most)], false),
            _ => f64::NAN,
        },
        MathFn::Round(_) | MathFn::Mod | MathFn::Rem | MathFn::Pow | MathFn::Atan2 => match args {
            [first, second] => apply(function, &[value(first), value(second)], false),
            _ => f64::NAN,
        },
        MathFn::Log => match args {
            [first] => apply(function, &[value(first)], false),
            [first, second] => apply(function, &[value(first), value(second)], false),
            _ => f64::NAN,
        },
        MathFn::Progress { .. } => match args {
            [value_arg, start, end] => apply(function, &[value(value_arg), value(start), value(end)], false),
            _ => f64::NAN,
        },
        MathFn::Sin | MathFn::Cos | MathFn::Tan => match args {
            [arg] => apply(function, &[value(arg)], is_angle_tree(arg)),
            _ => f64::NAN,
        },
        MathFn::Abs
        | MathFn::Sign
        | MathFn::Sqrt
        | MathFn::Exp
        | MathFn::Asin
        | MathFn::Acos
        | MathFn::Atan => match args {
            [arg] => apply(function, &[value(arg)], false),
            _ => f64::NAN,
        },
        MathFn::SiblingIndex | MathFn::SiblingCount => f64::NAN,
    }
}

/// Applies a math function to values that are already worked out.
pub(super) fn apply(function: MathFn, values: &[f64], angle_input: bool) -> f64 {
    match function {
        MathFn::Min => match values {
            [first, rest @ ..] => rest.iter().fold(*first, |total, next| min(total, *next)),
            [] => f64::NAN,
        },
        MathFn::Max => match values {
            [first, rest @ ..] => rest.iter().fold(*first, |total, next| max(total, *next)),
            [] => f64::NAN,
        },
        MathFn::Clamp => match values {
            [least, middle, most] => max(*least, min(*middle, *most)),
            _ => f64::NAN,
        },
        MathFn::Abs => match values {
            [value] => value.abs(),
            _ => f64::NAN,
        },
        MathFn::Sign => match values {
            [value] => sign(*value),
            _ => f64::NAN,
        },
        MathFn::Round(strategy) => match values {
            [value, step] => round(strategy, *value, *step),
            _ => f64::NAN,
        },
        MathFn::Mod => match values {
            [value, step] => round(Rounding::Mod, *value, *step),
            _ => f64::NAN,
        },
        MathFn::Rem => match values {
            [value, step] => round(Rounding::Rem, *value, *step),
            _ => f64::NAN,
        },
        MathFn::Hypot => {
            if values.iter().any(|n| n.is_nan()) {
                return f64::NAN;
            }
            if values.iter().any(|n| n.is_infinite()) {
                return f64::INFINITY;
            }
            values.iter().map(|n| n * n).sum::<f64>().sqrt()
        }
        MathFn::Sqrt => match values {
            [value] => sqrt(*value),
            _ => f64::NAN,
        },
        MathFn::Exp => match values {
            [value] => exp(*value),
            _ => f64::NAN,
        },
        MathFn::Pow => match values {
            [base, power] => pow(*base, *power),
            _ => f64::NAN,
        },
        MathFn::Log => match values {
            [value] => logarithm(*value, None),
            [value, base] => logarithm(*value, Some(*base)),
            _ => f64::NAN,
        },
        MathFn::Sin | MathFn::Cos | MathFn::Tan => match values {
            [value] => {
                let radians = if angle_input { value.to_radians() } else { *value };
                match function {
                    MathFn::Sin => radians.sin(),
                    MathFn::Cos => radians.cos(),
                    _ => radians.tan(),
                }
            }
            _ => f64::NAN,
        },
        MathFn::Asin => match values {
            [value] => value.asin().to_degrees(),
            _ => f64::NAN,
        },
        MathFn::Acos => match values {
            [value] => value.acos().to_degrees(),
            _ => f64::NAN,
        },
        MathFn::Atan => match values {
            [value] => value.atan().to_degrees(),
            _ => f64::NAN,
        },
        MathFn::Atan2 => match values {
            [y, x] => {
                if y.is_nan() || x.is_nan() {
                    f64::NAN
                } else {
                    y.atan2(*x).to_degrees()
                }
            }
            _ => f64::NAN,
        },
        MathFn::Progress { no_clamp } => match values {
            [value, start, end] => progress(*value, *start, *end, !no_clamp),
            _ => f64::NAN,
        },
        MathFn::SiblingIndex | MathFn::SiblingCount => f64::NAN,
    }
}

/// Whether a calculation is an angle rather than a plain number.
fn is_angle_tree(calc: &Calc) -> bool {
    super::read::tree_type(calc, Hint::None).is_some_and(|ty: Type| ty.is(ANGLE))
}

pub(super) fn sign(n: f64) -> f64 {
    if n.is_nan() {
        f64::NAN
    } else if n == 0.0 {
        n
    } else {
        n.signum()
    }
}

pub(super) fn min(a: f64, b: f64) -> f64 {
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

pub(super) fn max(a: f64, b: f64) -> f64 {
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
pub(super) fn round(how: Rounding, a: f64, b: f64) -> f64 {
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
            if b == 0.0 || a.is_nan() || b.is_nan() || (a.is_infinite() && b.is_infinite()) {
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

fn sqrt(n: f64) -> f64 {
    if n.is_nan() || n < 0.0 {
        f64::NAN
    } else if n == 0.0 {
        n
    } else {
        n.sqrt()
    }
}

fn exp(n: f64) -> f64 {
    if n.is_nan() { f64::NAN } else { n.exp() }
}

fn logarithm(value: f64, base: Option<f64>) -> f64 {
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

fn pow(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if b == 0.0 {
        return 1.0;
    }
    if b.is_infinite() && (a == 1.0 || a == -1.0) {
        return f64::NAN;
    }
    if a < 0.0 && a.is_finite() && b.is_finite() && b.fract() != 0.0 {
        return f64::NAN;
    }
    a.powf(b)
}

fn progress(value: f64, start: f64, end: f64, clamp: bool) -> f64 {
    if value.is_nan() || start.is_nan() || end.is_nan() {
        return f64::NAN;
    }
    let result = if start == end && value == start { 0.0 } else { (value - start) / (end - start) };
    if clamp { result.clamp(0.0, 1.0) } else { result }
}
