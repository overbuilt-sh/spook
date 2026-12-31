//! Easing functions: <https://drafts.csswg.org/css-easing/>

use super::calc;
use super::property::number;
use crate::syntax::{Cursor, Token, tokenize};
use std::rc::Rc;

/// How progress over time becomes the progress of a value.
#[derive(Clone, Debug, PartialEq)]
pub enum Easing {
    Linear,
    /// Through points, each with where it is on the way. They are in order.
    Points(Rc<[[f64; 2]]>),
    /// `x1`, `y1`, `x2` and `y2`.
    Cubic([f64; 4]),
    Steps(u32, Jump),
}

/// Where the steps of a staircase are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jump {
    Start,
    End,
    None,
    Both,
}

const WORDS: [(&str, Easing); 7] = [
    ("linear", Easing::Linear),
    ("ease", Easing::EASE),
    ("ease-in", Easing::Cubic([0.42, 0.0, 1.0, 1.0])),
    ("ease-out", Easing::Cubic([0.0, 0.0, 0.58, 1.0])),
    ("ease-in-out", Easing::Cubic([0.42, 0.0, 0.58, 1.0])),
    ("step-start", Easing::Steps(1, Jump::Start)),
    ("step-end", Easing::Steps(1, Jump::End)),
];

impl Easing {
    pub const EASE: Self = Self::Cubic([0.25, 0.1, 0.25, 1.0]);

    /// Reads text that is an easing function and nothing else.
    pub fn from_css(text: &str) -> Option<Self> {
        let tokens = tokenize(text);
        let mut cursor = Cursor::new(&tokens);
        cursor.trim();
        Self::parse(&mut cursor).filter(|_| cursor.is_empty())
    }

    pub fn parse(cursor: &mut Cursor) -> Option<Self> {
        let mut ahead = *cursor;
        let easing = match ahead.next()? {
            Token::Ident(word) => {
                let word = word.to_ascii_lowercase();
                WORDS.iter().find(|(name, _)| *name == word)?.1.clone()
            }
            Token::Function(name) => {
                let mut parts = ahead.block(&Token::CloseParen).split_commas();
                parts.iter_mut().for_each(Cursor::trim);
                match name.to_ascii_lowercase().as_str() {
                    "cubic-bezier" => cubic(&mut parts)?,
                    "steps" => steps(&mut parts)?,
                    "linear" => points(&mut parts)?,
                    _ => return None,
                }
            }
            _ => return None,
        };
        *cursor = ahead;
        Some(easing)
    }

    /// The name that this has, if it has one.
    pub fn word(&self) -> Option<&'static str> {
        WORDS[..5].iter().find(|(_, easing)| easing == self).map(|(name, _)| *name)
    }

    /// `is_before` is for a time before that of the effect, where a step that
    /// is only just reached does not count yet.
    pub fn ease(&self, x: f64, is_before: bool) -> f64 {
        match self {
            Self::Linear => x,
            Self::Points(points) => along(points, x),
            Self::Cubic(curve) => bezier(*curve, x),
            Self::Steps(count, jump) => {
                let count = f64::from(*count);
                let scaled = x * count;
                let mut step = scaled.floor();
                if matches!(jump, Jump::Start | Jump::Both) {
                    step += 1.0;
                }
                if is_before && scaled.fract() == 0.0 {
                    step -= 1.0;
                }
                if x >= 0.0 {
                    step = step.max(0.0);
                }
                let jumps = match jump {
                    Jump::Start | Jump::End => count,
                    Jump::None => count - 1.0,
                    Jump::Both => count + 1.0,
                };
                if x <= 1.0 {
                    step = step.min(jumps);
                }
                step / jumps
            }
        }
    }
}

fn whole<T>(part: &mut Cursor, read: impl Fn(&mut Cursor) -> Option<T>) -> Option<T> {
    let value = read(part)?;
    part.skip_whitespace();
    part.is_empty().then_some(value)
}

/// Whether a number is worked out, so that what is out of range is moved into it.
fn is_math(part: &Cursor) -> bool {
    matches!(part.peek(), Some(Token::Function(_)))
}

fn cubic(parts: &mut [Cursor]) -> Option<Easing> {
    let [x1, y1, x2, y2] = parts else { return None };
    let share = |part: &mut Cursor| {
        let is_math = is_math(part);
        let x = f64::from(whole(part, number)?);
        if is_math { Some(x.clamp(0.0, 1.0)) } else { Some(x).filter(|x| (0.0..=1.0).contains(x)) }
    };
    let height = |part: &mut Cursor| whole(part, number).map(f64::from);
    Some(Easing::Cubic([share(x1)?, height(y1)?, share(x2)?, height(y2)?]))
}

fn steps(parts: &mut [Cursor]) -> Option<Easing> {
    let (count, jump) = match parts {
        [count] => (count, Jump::End),
        [count, jump] => {
            let Some(Token::Ident(word)) = jump.next() else { return None };
            let jump = jump.is_empty().then_some(match word.to_ascii_lowercase().as_str() {
                "start" | "jump-start" => Jump::Start,
                "end" | "jump-end" => Jump::End,
                "jump-none" => Jump::None,
                "jump-both" => Jump::Both,
                _ => return None,
            })?;
            (count, jump)
        }
        _ => return None,
    };
    let is_math = is_math(count);
    let mut count = whole(count, number).filter(|n| *n < 1e9)?;
    let least = if jump == Jump::None { 2.0 } else { 1.0 };
    if is_math {
        count = (count + 0.5).floor().max(least);
    }
    (count.fract() == 0.0 && count >= least).then_some(Easing::Steps(count as u32, jump))
}

/// <https://drafts.csswg.org/css-easing/#create-a-linear-easing-function>
fn points(parts: &mut [Cursor]) -> Option<Easing> {
    let mut all: Vec<(f64, Option<f64>)> = Vec::new();
    for part in parts {
        let (mut value, mut places) = (None, Vec::new());
        while !part.is_empty() {
            if let Some(Token::Percentage(_)) = part.peek() {
                places.push(f64::from(calc::share(part)?));
            } else if value.is_none() {
                value = Some(f64::from(number(part)?));
            } else {
                return None;
            }
            part.skip_whitespace();
        }
        let value = value?;
        match places[..] {
            [] => all.push((value, None)),
            [at] => all.push((value, Some(at))),
            [from, to] => all.extend([(value, Some(from)), (value, Some(to))]),
            _ => return None,
        }
    }
    if all.len() < 2 {
        return None;
    }
    all[0].1.get_or_insert(0.0);
    let last = all.len() - 1;
    all[last].1.get_or_insert(1.0);
    let mut highest = f64::NEG_INFINITY;
    for (_, at) in &mut all {
        if let Some(at) = at {
            *at = at.max(highest);
            highest = *at;
        }
    }
    // Those without a place are evenly between those that have one.
    let known: Vec<(usize, f64)> =
        all.iter().enumerate().filter_map(|(index, (_, at))| Some((index, (*at)?))).collect();
    for pair in known.windows(2) {
        let [(from, start), (to, end)] = [pair[0], pair[1]];
        for (index, point) in all.iter_mut().enumerate().take(to).skip(from) {
            point.1 = Some(start + (end - start) * (index - from) as f64 / (to - from) as f64);
        }
    }
    Some(Easing::Points(all.into_iter().map(|(value, at)| [at.unwrap_or(0.0), value]).collect()))
}

fn along(points: &[[f64; 2]], x: f64) -> f64 {
    let after = points.partition_point(|[at, _]| *at <= x).clamp(1, points.len() - 1);
    let ([from, start], [to, end]) = (points[after - 1], points[after]);
    if from == to {
        return if x < from { start } else { end };
    }
    start + (end - start) * (x - from) / (to - from)
}

/// <https://drafts.csswg.org/css-easing/#cubic-bezier-algo>
fn bezier([x1, y1, x2, y2]: [f64; 4], x: f64) -> f64 {
    let at = |t: f64, a: f64, b: f64| {
        let rest = 1.0 - t;
        3.0 * rest * rest * t * a + 3.0 * rest * t * t * b + t * t * t
    };
    // Beyond its ends the curve goes on as a line.
    if x <= 0.0 {
        let slope = match () {
            () if x1 > 0.0 => y1 / x1,
            () if y1 == 0.0 && x2 > 0.0 => y2 / x2,
            () if x1 == 0.0 && y1 == 0.0 && x2 == 0.0 && y2 == 0.0 => 1.0,
            () => 0.0,
        };
        return x * slope;
    }
    if x >= 1.0 {
        let slope = match () {
            () if x2 < 1.0 => (y2 - 1.0) / (x2 - 1.0),
            () if y2 == 1.0 && x1 < 1.0 => (y1 - 1.0) / (x1 - 1.0),
            () if x2 == 1.0 && y2 == 1.0 && x1 == 1.0 && y1 == 1.0 => 1.0,
            () => 0.0,
        };
        return 1.0 + (x - 1.0) * slope;
    }
    // It never goes back, so halving finds the place.
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..40 {
        let middle = (low + high) / 2.0;
        if at(middle, x1, x2) < x { low = middle } else { high = middle }
    }
    // Halving comes close to round numbers, but not to all of them. Styles that
    // scripts set keep six digits of the curve, so more would only be noise,
    // which decides about what is right between two colors or whole numbers.
    (at((low + high) / 2.0, y1, y2) * 1e6).round() / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_eased() {
        let at =
            |text: &str, x: f64| (Easing::from_css(text).unwrap().ease(x, false) * 1000.0).round() / 1000.0;
        assert_eq!([0.0, 0.25, 0.5, 1.0].map(|x| at("ease", x)), [0.0, 0.409, 0.802, 1.0]);
        assert_eq!([0.0, 0.5, 0.99, 1.0].map(|x| at("steps(2)", x)), [0.0, 0.5, 0.5, 1.0]);
        assert_eq!([0.0, 0.5, 1.0].map(|x| at("steps(3, jump-none)", x)), [0.0, 0.5, 1.0]);
        assert_eq!([0.0, 0.5, 1.0].map(|x| at("steps(1, start)", x)), [1.0; 3]);
        assert_eq!([0.0, 0.1, 0.4, 1.4].map(|x| at("linear(0, 1 20%, 0.5)", x)), [0.0, 0.5, 0.875, 0.25]);
        assert_eq!(at("cubic-bezier(0, 1, 1, 0)", 0.5), 0.5);
        assert_eq!(at("cubic-bezier(0.5, 1, 0.5, 1)", -1.0), -2.0);
        assert_eq!(Easing::from_css("step-end").unwrap().ease(1.0, true), 0.0);
        for wrong in ["cubic-bezier(2, 0, 0, 0)", "steps(0)", "steps(1, jump-none)", "linear(0)", "ease x"] {
            assert_eq!(Easing::from_css(wrong), None, "{wrong}");
        }
    }
}
