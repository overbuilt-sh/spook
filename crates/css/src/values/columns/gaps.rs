//! Rule lists: <https://drafts.csswg.org/css-gaps-1/>
use super::{BorderStyle, Color, Longhand, Rule, Value};
use crate::syntax::{Cursor, Token};
use crate::values::color_space::AnyColor;
use crate::values::mix::How;
use crate::values::property::{border, integer, single};
use crate::values::{LengthPercentage, property};
use std::rc::Rc;

/// Keep functional colors at their computed precision until painting.
pub(crate) fn color(cursor: &mut Cursor) -> Option<Value> {
    let tokens = cursor.tokens();
    let value = property::color(cursor)?;
    if matches!(tokens.first(), Some(Token::Function(_))) {
        Some(Value::MixedColor(tokens[..tokens.len() - cursor.tokens().len()].into()))
    } else {
        Some(value)
    }
}

pub(crate) fn computed_color(value: &Value, current: Color) -> Option<AnyColor> {
    match value {
        Value::Color(c) => Some((*c).into()),
        Value::MixedColor(tokens) => {
            let mut c = crate::values::color::parse_any(&mut Cursor::new(tokens), Some(current), 0)?;
            if matches!(tokens.first(),Some(Token::Function(name)) if name=="color-mix") {
                c.legacy = false;
            }
            Some(c)
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct List<T>(Rc<[Run<T>]>);

#[derive(Clone, Debug, PartialEq)]
struct Run<T> {
    // None for an ordinary item, zero for repeat(auto, ...).
    count: Option<usize>,
    items: Vec<T>,
}

impl<T> List<T> {
    /// Integer repeaters expand before repeatable-list interpolation. Keep
    /// the same expansion bound as How::repeated for untrusted CSS.
    fn expanded(&self) -> Option<[Vec<T>; 3]>
    where
        T: Copy,
    {
        let mut groups: [Vec<T>; 3] = Default::default();
        let mut at = 0;
        for run in &*self.0 {
            let n = run.count.unwrap_or(1);
            if n == 0 {
                groups[1] = run.items.clone();
                at = 2;
            } else {
                if run.items.len().saturating_mul(n) > 256 - groups[at].len() {
                    return None;
                }
                for _ in 0..n {
                    groups[at].extend_from_slice(&run.items);
                }
            }
        }
        Some(groups)
    }

    pub(crate) fn interpolate(&self, other: &Self, how: How, f: impl Fn(&T, &T) -> T) -> Option<Self>
    where
        T: Copy,
    {
        let a = self.expanded()?;
        let b = other.expanded()?;
        let auto = !a[1].is_empty();
        if a[1].is_empty() != b[1].is_empty()
            || auto && (a[0].len() != b[0].len() || a[2].len() != b[2].len())
        {
            return None;
        }
        let mut runs = Vec::new();
        for i in 0..3 {
            if a[i].is_empty() {
                continue;
            }
            let items = how.repeated(&a[i], &b[i], |x, y| Some(f(x, y)))?;
            if i == 1 {
                runs.push(Run { count: Some(0), items });
            } else {
                runs.extend(items.into_iter().map(|v| Run { count: None, items: vec![v] }));
            }
        }
        Some(List(runs.into()))
    }
    pub(crate) fn one(value: T) -> Self {
        Self(Rc::new([Run { count: None, items: vec![value] }]))
    }

    pub(crate) fn map<U>(&self, f: impl Fn(&T) -> U) -> List<U> {
        List(self.0.iter().map(|r| Run { count: r.count, items: r.items.iter().map(&f).collect() }).collect())
    }

    pub(crate) fn zip<U, V>(&self, other: &List<U>, f: impl Fn(&T, &U) -> V) -> Option<List<V>> {
        if self.0.len() != other.0.len() {
            return None;
        }
        let runs = self.0.iter().zip(&*other.0).map(|(a, b)| {
            if a.count != b.count || a.items.len() != b.items.len() {
                return None;
            }
            let items = a.items.iter().zip(&b.items).map(|(x, y)| f(x, y)).collect();
            Some(Run { count: a.count, items })
        });
        Some(List(runs.collect::<Option<_>>()?))
    }

    pub(crate) fn text(&self, f: impl Fn(&T) -> String) -> String {
        self.0
            .iter()
            .map(|r| {
                let items = r.items.iter().map(&f).collect::<Vec<_>>().join(", ");
                match r.count {
                    None => items,
                    Some(0) => format!("repeat(auto, {items})"),
                    Some(n) => format!("repeat({n}, {items})"),
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    // Count fixed repetitions without expanding author-specified integers.
    fn at(&self, index: usize, gaps: usize) -> &T {
        if let [run] = &*self.0 {
            return &run.items[index % run.items.len()];
        }
        let fixed = |run: &Run<T>| run.count.unwrap_or(1).saturating_mul(run.items.len());
        let total = self.0.iter().map(fixed).fold(0usize, usize::saturating_add);
        let auto = self.0.iter().any(|r| r.count == Some(0));
        let mut at = if auto { index } else { index % total.max(1) };
        for run in &*self.0 {
            let n = if run.count == Some(0) { gaps.saturating_sub(total) } else { fixed(run) };
            if at < n {
                return &run.items[at % run.items.len()];
            }
            at -= n;
        }
        &self.0[0].items[0]
    }
}

pub(crate) fn snapped(width: f32) -> f32 {
    if width > 0. { width.floor().max(1.) } else { 0. }
}

/// Resolve to layout precision before snapping the border. Small errors
/// in an easing curve must not turn an integral width into one pixel less.
pub(crate) fn animated_width(width: f32) -> f32 {
    snapped((width * 64.).round() / 64.)
}

pub(crate) fn list<T>(cursor: Cursor, parse: impl Fn(Cursor) -> Option<T>) -> Option<List<T>> {
    let mut auto = false;
    let mut runs = Vec::new();
    for mut part in cursor.split_commas() {
        part.trim();
        let mut inner = part;
        if matches!(inner.next(),Some(Token::Function(name)) if name.eq_ignore_ascii_case("repeat")) {
            let body = inner.block(&Token::CloseParen);
            if !inner.is_empty() {
                return None;
            }
            let mut parts = body.split_commas().into_iter();
            let mut n = parts.next()?;
            n.trim();
            let count = if matches!(n.tokens(),[Token::Ident(s)] if s.eq_ignore_ascii_case("auto")) && !auto {
                auto = true;
                0
            } else {
                let Value::Number(value) = integer(&mut n)? else {
                    return None;
                };
                if value < 1.0 || !n.is_empty() {
                    return None;
                }
                value as usize
            };
            let items = parts
                .map(|mut p| {
                    p.trim();
                    parse(p)
                })
                .collect::<Option<Vec<_>>>()?;
            if items.is_empty() {
                return None;
            }
            runs.push(Run { count: Some(count), items });
        } else {
            runs.push(Run { count: None, items: vec![parse(part)?] });
        }
    }
    Some(List(runs.into()))
}

pub(crate) fn rules(cursor: Cursor, targets: &[Longhand]) -> Option<Vec<(Longhand, Value)>> {
    let parts = if targets.len() >= 3 { 3 } else { 1 };
    let values = list(cursor, |part| {
        if parts == 3 {
            border(part, &targets[..3])
        } else {
            Some(vec![(targets[0], single(part, targets[0])?)])
        }
    })?;
    let values: Vec<_> = (0..parts).map(|i| Value::RuleList(values.map(|v| v[i].1.clone()))).collect();
    Some(targets.iter().enumerate().map(|(i, &t)| (t, values[i % parts].clone())).collect())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    pub width: List<f32>,
    pub style: List<BorderStyle>,
    pub color: List<Option<AnyColor>>,
    pub visibility: &'static str,
    pub breaks: &'static str,
    /// Cap start/end, then junction start/end. None denotes overlap-join.
    pub insets: [Option<LengthPercentage>; 4],
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            width: List::one(3.),
            style: List::one(BorderStyle::None),
            color: List::one(None),
            visibility: "normal",
            breaks: "normal",
            insets: std::array::from_fn(|_| Some(LengthPercentage::ZERO)),
        }
    }
}

pub(crate) const INSETS: [&str; 8] = [
    "column-rule-inset-cap-start",
    "column-rule-inset-cap-end",
    "column-rule-inset-junction-start",
    "column-rule-inset-junction-end",
    "row-rule-inset-cap-start",
    "row-rule-inset-cap-end",
    "row-rule-inset-junction-start",
    "row-rule-inset-junction-end",
];

pub(crate) fn indices(name: &str) -> Option<Vec<u8>> {
    let (axes, prop) = if let Some(prop) = name.strip_prefix("column-") {
        (0..1, prop)
    } else if let Some(prop) = name.strip_prefix("row-") {
        (1..2, prop)
    } else {
        (0..2, name)
    };
    let parts: &[u8] = match prop.strip_prefix("rule-inset")? {
        "" => &[0, 1, 2, 3],
        "-cap" => &[0, 1],
        "-junction" => &[2, 3],
        "-start" => &[0, 2],
        "-end" => &[1, 3],
        "-cap-start" => &[0],
        "-cap-end" => &[1],
        "-junction-start" => &[2],
        "-junction-end" => &[3],
        _ => return None,
    };
    Some(axes.flat_map(|i| parts.iter().map(move |p| i * 4 + p)).collect())
}

pub(crate) fn inset_values<T: Clone>(
    name: &str,
    mut cursor: Cursor,
    parse: impl Fn(&mut Cursor) -> Option<T>,
) -> Option<Vec<T>> {
    let indices = indices(name)?;
    let pair = |cursor: &mut Cursor| {
        let first = parse(cursor)?;
        cursor.skip_whitespace();
        let second = if cursor.is_empty() || cursor.peek() == Some(&Token::Delim('/')) {
            first.clone()
        } else {
            parse(cursor)?
        };
        cursor.skip_whitespace();
        Some([first, second])
    };
    let all = if name.ends_with("-inset") {
        let [a, b] = pair(&mut cursor)?;
        let [c, d] = if cursor.eat(&Token::Delim('/')) {
            cursor.skip_whitespace();
            pair(&mut cursor)?
        } else {
            [a.clone(), b.clone()]
        };
        [a, b, c, d]
    } else if name.ends_with("-cap") || name.ends_with("-junction") {
        let [a, b] = pair(&mut cursor)?;
        [a.clone(), b.clone(), a, b]
    } else {
        let value = parse(&mut cursor)?;
        std::array::from_fn(|_| value.clone())
    };
    if !cursor.is_empty() {
        return None;
    }
    Some(indices.iter().map(|&i| all[usize::from(i % 4)].clone()).collect())
}

pub(crate) fn inset(cursor: &mut Cursor) -> Option<Value> {
    property::keyword(cursor, &[("overlap-join", Value::RuleKeyword("overlap-join"))])
        .or_else(|| property::length(cursor).map(Value::Length))
}

impl Rules {
    pub fn at(&self, index: usize, gaps: usize) -> Rule {
        Rule {
            width: *self.width.at(index, gaps),
            style: *self.style.at(index, gaps),
            color: self.color.at(index, gaps).map(AnyColor::to_srgb),
        }
    }
    pub fn visible(&self) -> bool {
        self.style
            .0
            .iter()
            .flat_map(|r| &r.items)
            .any(|s| !matches!(s, BorderStyle::None | BorderStyle::Hidden))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize;

    #[test]
    fn gap_widths_snap_after_interpolation() {
        assert_eq!(animated_width(6.999999), 7.);
        assert_eq!(animated_width(7.5), 7.);
        assert_eq!(animated_width(0.4), 1.);
        assert_eq!(animated_width(-0.4), 0.);
    }

    fn widths(text: &str) -> List<f32> {
        list(Cursor::new(&tokenize(text)), |mut c| property::number(&mut c)).unwrap()
    }

    #[test]
    fn gap_assignment_reserves_the_tail_without_expanding_large_repeats() {
        let values = widths("1, repeat(auto, 2, 3), 4");
        assert_eq!((0..5).map(|i| *values.at(i, 5)).collect::<Vec<_>>(), [1., 2., 3., 2., 4.]);
        let huge = widths("repeat(1000000000, 1, 2), 3");
        assert_eq!(*huge.at(7, 8), 2.);
        assert!(huge.interpolate(&values, How::Between(0.5), |a, b| a + b).is_none());
    }

    #[test]
    fn gap_interpolation_expands_integers_and_matches_auto_groups() {
        let a = widths("repeat(2, 2), repeat(auto, 4), 10");
        let b = widths("4, 2, repeat(auto, 6, 8), 8");
        let how = How::Between(0.5);
        let mixed = a.interpolate(&b, how, |x, y| how.number(*x, *y)).unwrap();
        assert_eq!(mixed.text(ToString::to_string), "3, 2, repeat(auto, 5, 6), 9");
        assert!(a.interpolate(&widths("2, repeat(auto, 4), 10"), how, |x, y| x + y).is_none());
    }
}
