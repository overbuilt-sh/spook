//! Simplifying calculation trees as far as their units allow.

use super::{Calc, Hint, MathFn, Rounding, Unit, eval};

/// Simplifies a tree to the extent its units allow.
pub(crate) fn simplify(calc: Calc, hint: Hint) -> Calc {
    match calc {
        Calc::Number(_)
        | Calc::Length(_)
        | Calc::Angle(_)
        | Calc::Time(_)
        | Calc::Frequency(_)
        | Calc::Resolution(_)
        | Calc::Flex(_) => calc,
        Calc::Negate(inner) => {
            let inner = simplify(*inner, hint);
            if let Some((unit, value)) = inner.leaf() {
                return Calc::from_leaf(unit, -value);
            }
            match inner {
                Calc::Negate(inner) => *inner,
                Calc::Sum(list) => {
                    let terms = list.into_iter().map(|term| Calc::Negate(Box::new(term))).collect();
                    simplify(Calc::Sum(terms), hint)
                }
                other => Calc::Negate(Box::new(other)),
            }
        }
        Calc::Invert(inner) => {
            let inner = simplify(*inner, hint);
            match inner {
                Calc::Number(n) => Calc::Number(1.0 / n),
                Calc::Invert(inner) => *inner,
                other => Calc::Invert(Box::new(other)),
            }
        }
        Calc::Scale(factor, inner) => simplify(Calc::Product(vec![Calc::Number(factor), *inner]), hint),
        Calc::Sum(list) => simplify_sum(list, hint),
        Calc::Product(list) => simplify_product(list, hint),
        Calc::Call(function, args) => simplify_call(function, args, hint),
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

fn simplify_sum(list: Vec<Calc>, hint: Hint) -> Calc {
    let mut flat = Vec::new();
    for child in list {
        match simplify(child, hint) {
            Calc::Sum(inner) => flat.extend(inner),
            other => flat.push(other),
        }
    }
    let mut leaves: Vec<(Unit, f32)> = Vec::new();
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
    if terms.len() == 1 { terms.pop().unwrap_or(Calc::Number(0.0)) } else { Calc::Sum(terms) }
}

fn simplify_product(list: Vec<Calc>, hint: Hint) -> Calc {
    // Flatten products and turn negations into a factor of -1.
    let mut factors: Vec<Calc> = Vec::new();
    let mut pending: Vec<Calc> = list.into_iter().rev().collect();
    while let Some(child) = pending.pop() {
        match simplify(child, hint) {
            Calc::Product(inner) => pending.extend(inner.into_iter().rev()),
            Calc::Scale(factor, inner) => pending.extend([*inner, Calc::Number(factor)].into_iter().rev()),
            Calc::Negate(inner) => pending.extend([*inner, Calc::Number(-1.0)].into_iter().rev()),
            other => factors.push(other),
        }
    }
    let mut unit_exponents: Vec<(Unit, i32)> = Vec::new();
    let mut unknown_counts: Vec<(Unit, i32)> = Vec::new();
    let mut value = 1.0f64;
    let mut numbers = 1.0f64;
    let mut all_leaves = true;
    for factor in &factors {
        let (unit, number, power) = match factor {
            Calc::Number(n) => {
                numbers *= f64::from(*n);
                continue;
            }
            Calc::Angle(a) => (Unit::Angle, f64::from(*a), 1),
            Calc::Time(t) => (Unit::Time, f64::from(*t), 1),
            Calc::Frequency(f) => (Unit::Frequency, f64::from(*f), 1),
            Calc::Resolution(r) => (Unit::Resolution, f64::from(*r), 1),
            Calc::Flex(f) => (Unit::Flex, f64::from(*f), 1),
            Calc::Length(_) => match factor.leaf() {
                Some((unit, number)) => (unit, f64::from(number), 1),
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
                Calc::Length(_)
                | Calc::Angle(_)
                | Calc::Time(_)
                | Calc::Frequency(_)
                | Calc::Resolution(_)
                | Calc::Flex(_) => match inner.leaf() {
                    Some((unit, number)) => (unit, f64::from(number), -1),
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
        if !unit.is_known(hint) {
            match unknown_counts.iter_mut().find(|(known, _)| *known == unit) {
                Some((_, count)) => *count += power,
                None => unknown_counts.push((unit, power)),
            }
        }
    }
    if all_leaves {
        value *= numbers;
        unit_exponents.retain(|(_, power)| *power != 0);
        let foldable = match unit_exponents.as_slice() {
            [] => {
                unknown_counts.iter().all(|(_, count)| *count == 0) && {
                    // Equal relative units used to be cancelled here; they might be
                    // zero, so only do it when every unit was known.
                    !factors.iter().any(|factor| factor.leaf().is_some_and(|(unit, _)| !unit.is_known(hint)))
                }
            }
            [(unit, 1)] => {
                unit.is_known(hint)
                    || unknown_counts.iter().all(|(known, count)| known == unit && *count == 1)
            }
            _ => false,
        };
        if foldable {
            if let Some((unit, _)) = unit_exponents.first() {
                return Calc::from_leaf(*unit, value as f32);
            }
            if unit_exponents.is_empty() {
                return Calc::Number(value as f32);
            }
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
        return rest.pop().unwrap_or(Calc::Number(0.0));
    }
    sort_terms(&mut rest);
    Calc::Product(rest)
}

/// Spreads a number over a sum, as serialization does.
pub(super) fn distribute(calc: Calc) -> Calc {
    match calc {
        Calc::Sum(list) => Calc::Sum(list.into_iter().map(distribute).collect()),
        Calc::Product(list) => {
            let list: Vec<Calc> = list.into_iter().map(distribute).collect();
            let scaled = match <[Calc; 2]>::try_from(list) {
                Ok([first, second]) => match (first, second) {
                    (Calc::Number(number), Calc::Sum(parts)) if all_leaves(&parts) => Some((number, parts)),
                    (Calc::Sum(parts), Calc::Number(number)) if all_leaves(&parts) => Some((number, parts)),
                    (first, second) => return Calc::Product(vec![first, second]),
                },
                Err(list) => return Calc::Product(list),
            };
            if let Some((number, parts)) = scaled {
                let scaled = parts.into_iter().map(|part| match part.leaf() {
                    Some((unit, value)) => Calc::from_leaf(unit, value * number),
                    None => part,
                });
                return Calc::Sum(scaled.collect());
            }
            Calc::Product(Vec::new())
        }
        Calc::Negate(inner) => Calc::Negate(Box::new(distribute(*inner))),
        Calc::Invert(inner) => Calc::Invert(Box::new(distribute(*inner))),
        Calc::Scale(factor, inner) => Calc::Scale(factor, Box::new(distribute(*inner))),
        Calc::Call(function, args) => Calc::Call(function, args.into_iter().map(distribute).collect()),
        other => other,
    }
}

fn all_leaves(parts: &[Calc]) -> bool {
    parts.iter().all(|part| part.leaf().is_some())
}

fn leaf_values(args: &[Calc]) -> Option<(Unit, Vec<f64>)> {
    let (first, rest) = args.split_first()?;
    let (unit, value) = first.leaf()?;
    let mut values = vec![f64::from(value)];
    for arg in rest {
        let (other, value) = arg.leaf()?;
        if other != unit {
            return None;
        }
        values.push(f64::from(value));
    }
    Some((unit, values))
}

fn simplify_call(function: MathFn, args: Vec<Calc>, hint: Hint) -> Calc {
    let args: Vec<Calc> = args.into_iter().map(|arg| simplify(arg, hint)).collect();
    let evaluated = match function {
        MathFn::Min | MathFn::Max => {
            if let [only] = args.as_slice() {
                return only.clone();
            }
            leaf_values(&args).and_then(|(unit, values)| {
                (unit != Unit::Percent).then(|| (unit, eval::apply(function, &values, false) as f32))
            })
        }
        MathFn::Clamp => leaf_values(&args).and_then(|(unit, values)| {
            (unit != Unit::Percent).then(|| (unit, eval::apply(function, &values, false) as f32))
        }),
        MathFn::Abs => leaf_values(&args).and_then(|(unit, values)| {
            (unit != Unit::Percent).then(|| (unit, eval::apply(function, &values, false) as f32))
        }),
        MathFn::Sign => match args.as_slice() {
            [arg] => arg.leaf().filter(|(unit, _)| unit.is_known(hint)).map(|_| {
                let value =
                    eval::apply(function, &[arg.leaf().map_or(f64::NAN, |(_, n)| f64::from(n))], false);
                (Unit::Number, value as f32)
            }),
            _ => None,
        },
        MathFn::Round(_) | MathFn::Mod | MathFn::Rem | MathFn::Pow | MathFn::Atan2 => leaf_values(&args)
            .and_then(|(unit, values)| {
                if unit != Unit::Number && !unit.is_known(hint) {
                    return None;
                }
                let result = eval::apply(function, &values, false);
                let result_unit = match function {
                    MathFn::Atan2 => Unit::Angle,
                    _ => unit,
                };
                Some((result_unit, result as f32))
            }),
        MathFn::Hypot => leaf_values(&args).and_then(|(unit, values)| {
            unit.is_known(hint).then(|| (unit, eval::apply(function, &values, false) as f32))
        }),
        MathFn::Sqrt | MathFn::Exp | MathFn::Log => leaf_values(&args).and_then(|(unit, values)| {
            (unit == Unit::Number).then(|| (Unit::Number, eval::apply(function, &values, false) as f32))
        }),
        MathFn::Sin | MathFn::Cos | MathFn::Tan => match args.as_slice() {
            [arg] => arg.leaf().filter(|(unit, _)| *unit == Unit::Number || *unit == Unit::Angle).map(
                |(unit, value)| {
                    let result = eval::apply(function, &[f64::from(value)], unit == Unit::Angle);
                    (Unit::Number, result as f32)
                },
            ),
            _ => None,
        },
        MathFn::Asin | MathFn::Acos | MathFn::Atan => match args.as_slice() {
            [arg] => arg
                .leaf()
                .filter(|(unit, _)| *unit == Unit::Number)
                .map(|(_, value)| (Unit::Angle, eval::apply(function, &[f64::from(value)], false) as f32)),
            _ => None,
        },
        MathFn::Progress { .. } => leaf_values(&args).and_then(|(unit, values)| {
            unit.is_known(hint).then(|| (Unit::Number, eval::apply(function, &values, false) as f32))
        }),
    };
    match evaluated {
        Some((unit, value)) => Calc::from_leaf(unit, value),
        None => Calc::Call(function, args),
    }
}

/// A rounding strategy that has no function of its own.
pub(super) fn rounding_name(strategy: Rounding) -> Option<&'static str> {
    match strategy {
        Rounding::Nearest => Some("nearest"),
        Rounding::Up => Some("up"),
        Rounding::Down => Some("down"),
        Rounding::ToZero => Some("to-zero"),
        _ => None,
    }
}
