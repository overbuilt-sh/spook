//! What is between two values, and what they come to together:
//! <https://drafts.csswg.org/web-animations/#animating-properties>

use super::background::{BackgroundSize, Shadow};
use super::calc::Calc;
use super::filter::Filter;
use super::path;
use super::shape::{Argument, BasicShape, ClipPath, Radius};
use super::{Color, Length, LengthPercentage, Size};
use std::rc::Rc;

/// How two values are put together.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    /// How far it is from the first to the second one, which can be beyond them.
    Between(f32),
    /// The second one comes after the first in a list.
    Add,
    /// Items at the same place in a list are added up.
    Accumulate,
}

impl How {
    /// How much there is of each.
    pub fn shares(self) -> [f32; 2] {
        match self {
            Self::Between(at) => [1.0 - at, at],
            Self::Add | Self::Accumulate => [1.0, 1.0],
        }
    }

    /// Mixes numbers, given the one that changes nothing.
    pub fn numbers(self, a: f32, b: f32, neutral: f32) -> f32 {
        // The ends have to be exact.
        match self {
            Self::Between(0.0) => a,
            Self::Between(1.0) => b,
            _ => {
                let [from, to] = self.shares();
                neutral + (a - neutral) * from + (b - neutral) * to
            }
        }
    }

    pub fn number(self, a: f32, b: f32) -> f32 {
        self.numbers(a, b, 0.0)
    }

    pub fn pair(self, [a, b]: [f32; 2], [c, d]: [f32; 2]) -> [f32; 2] {
        [self.number(a, c), self.number(b, d)]
    }

    /// One of two values that have nothing between them.
    pub fn either<T>(self, a: T, b: T) -> T {
        match self {
            Self::Between(at) if at < 0.5 => a,
            _ => b,
        }
    }

    pub fn color(self, a: Color, b: Color) -> Color {
        if self == Self::Between(0.0) {
            return a;
        }
        let shares = self.shares();
        let [first, second] = [a, b].map(|color| f32::from(color.a) / 255.0);
        let alpha = (first * shares[0] + second * shares[1]).clamp(0.0, 1.0);
        if alpha == 0.0 {
            return Color::TRANSPARENT;
        }
        let channel = |own: u8, other: u8| {
            let sum = f32::from(own) * first * shares[0] + f32::from(other) * second * shares[1];
            (sum / alpha).round().clamp(0.0, 255.0) as u8
        };
        Color {
            r: channel(a.r, b.r),
            g: channel(a.g, b.g),
            b: channel(a.b, b.b),
            a: (alpha * 255.0).round() as u8,
        }
    }

    pub fn length(self, a: &LengthPercentage, b: &LengthPercentage) -> LengthPercentage {
        use LengthPercentage as L;
        match (a, b) {
            (L::Px(a), L::Px(b)) => return L::Px(self.number(*a, *b)),
            (L::Percent(a), L::Percent(b)) => return L::Percent(self.number(*a, *b)),
            _ => {}
        }
        let shares = self.shares();
        if let (Some(a), Some(b)) = (sum(a), sum(b)) {
            let [px, percent] = self.pair(a, b);
            let part = |length| Calc::Length(length);
            return L::Calc(Calc::Sum(vec![part(Length::Percent(percent)), part(Length::Px(px))]).into());
        }
        let part = |length: &L, share| {
            let calc = match length {
                L::Px(px) => Calc::Length(Length::Px(*px)),
                L::Percent(percent) => Calc::Length(Length::Percent(*percent)),
                L::Calc(calc) => Calc::clone(calc),
            };
            Calc::Scale(share, Box::new(calc))
        };
        L::Calc(Calc::Sum(vec![part(a, shares[0]), part(b, shares[1])]).into())
    }

    pub fn lengths<const N: usize>(
        self,
        a: &[LengthPercentage; N],
        b: &[LengthPercentage; N],
    ) -> [LengthPercentage; N] {
        std::array::from_fn(|at| self.length(&a[at], &b[at]))
    }

    pub fn size(self, a: &Size, b: &Size) -> Option<Size> {
        match (a, b) {
            (Size::Fixed(a), Size::Fixed(b)) => Some(Size::Fixed(self.length(a, b))),
            _ => None,
        }
    }

    /// Lists that repeat until both are as long.
    pub fn repeated<T>(self, a: &[T], b: &[T], mix: impl Fn(&T, &T) -> Option<T>) -> Option<Vec<T>> {
        const MOST: usize = 256;
        let (first, second) = (a.len(), b.len());
        if first == 0 || second == 0 {
            return None;
        }
        let count = (first.max(second)..=MOST).find(|n| n % first == 0 && n % second == 0)?;
        (0..count).map(|at| mix(&a[at % first], &b[at % second])).collect()
    }

    /// Lists that are filled up with items that do nothing.
    fn padded<T: Clone>(
        self,
        a: &[T],
        b: &[T],
        nothing: impl Fn(&T) -> T,
        mix: impl Fn(&T, &T) -> Option<T>,
    ) -> Option<Vec<T>> {
        if self == Self::Add {
            return Some(a.iter().chain(b).cloned().collect());
        }
        let item = |at: usize| match (a.get(at), b.get(at)) {
            (Some(a), Some(b)) => mix(a, b),
            (Some(a), None) => mix(a, &nothing(a)),
            (None, Some(b)) => mix(&nothing(b), b),
            (None, None) => None,
        };
        (0..a.len().max(b.len())).map(item).collect()
    }

    /// `currents` are the colors of the text.
    pub fn shadows(self, a: &[Shadow], b: &[Shadow], currents: [Color; 2]) -> Option<Vec<Shadow>> {
        let known = |list: &[Shadow], current: Color| -> Vec<Shadow> {
            let one = |shadow: &Shadow| Shadow { color: Some(shadow.color.unwrap_or(current)), ..*shadow };
            list.iter().map(one).collect()
        };
        let (a, b) = if a.iter().chain(b).all(|shadow| shadow.color.is_none()) {
            (a.to_vec(), b.to_vec())
        } else {
            (known(a, currents[0]), known(b, currents[1]))
        };
        let nothing = |other: &Shadow| Shadow {
            color: Some(Color::TRANSPARENT),
            offset: [0.0; 2],
            blur: 0.0,
            spread: 0.0,
            inset: other.inset,
        };
        self.padded(&a, &b, nothing, |a, b| {
            let color = match (a.color, b.color) {
                (None, None) => None,
                (a, b) => Some(self.color(a.unwrap_or(currents[0]), b.unwrap_or(currents[1]))),
            };
            (a.inset == b.inset).then(|| Shadow {
                color,
                offset: self.pair(a.offset, b.offset),
                blur: self.number(a.blur, b.blur).max(0.0),
                spread: self.number(a.spread, b.spread),
                inset: a.inset,
            })
        })
    }

    pub fn filters(self, a: &[Filter<f32>], b: &[Filter<f32>]) -> Option<Vec<Filter<f32>>> {
        let nothing = |filter: &Filter<f32>| match filter {
            Filter::Color(_, effect) => Filter::color(effect.name, Filter::<f32>::neutral(effect.name)),
            Filter::Blur(_) => Filter::Blur(0.0),
            Filter::Shadow { .. } => {
                Filter::Shadow { offset: [0.0; 2], deviation: 0.0, color: Some(Color::TRANSPARENT) }
            }
            Filter::Reference(address) => Filter::Reference(address.clone()),
        };
        if self != Self::Add && a.iter().chain(b).any(|filter| matches!(filter, Filter::Reference(_))) {
            return None;
        }
        self.padded(a, b, nothing, |a, b| match (a, b) {
            (Filter::Color(_, first), Filter::Color(_, second)) if first.name == second.name => {
                let neutral = Filter::<f32>::neutral(first.name);
                Some(Filter::color(first.name, self.numbers(first.amount, second.amount, neutral)))
            }
            (Filter::Blur(a), Filter::Blur(b)) => Some(Filter::Blur(self.number(*a, *b).max(0.0))),
            (
                Filter::Shadow { offset, deviation, color },
                Filter::Shadow { offset: other, deviation: wide, color: tint },
            ) => Some(Filter::Shadow {
                offset: self.pair(*offset, *other),
                deviation: self.number(*deviation, *wide).max(0.0),
                color: Some(self.color(color.unwrap_or(Color::BLACK), tint.unwrap_or(Color::BLACK))),
            }),
            _ => None,
        })
    }

    pub fn background_size(
        self,
        a: &BackgroundSize<LengthPercentage>,
        b: &BackgroundSize<LengthPercentage>,
    ) -> Option<BackgroundSize<LengthPercentage>> {
        let (BackgroundSize::Sizes(first), BackgroundSize::Sizes(second)) = (a, b) else {
            return (a == b).then(|| a.clone());
        };
        let side = |at: usize| match (&first[at], &second[at]) {
            (None, None) => Some(None),
            (Some(a), Some(b)) => Some(Some(positive(self.length(a, b)))),
            _ => None,
        };
        Some(BackgroundSize::Sizes([side(0)?, side(1)?]))
    }

    pub fn clip_path(
        self,
        a: &ClipPath<LengthPercentage>,
        b: &ClipPath<LengthPercentage>,
    ) -> Option<ClipPath<LengthPercentage>> {
        if a.area != b.area || a.url.is_some() || b.url.is_some() || self == Self::Add {
            return None;
        }
        let shape = self.shape(a.shape.as_ref()?, b.shape.as_ref()?)?;
        Some(ClipPath { shape: Some(shape), area: a.area, url: None })
    }

    fn shape(
        self,
        a: &BasicShape<LengthPercentage>,
        b: &BasicShape<LengthPercentage>,
    ) -> Option<BasicShape<LengthPercentage>> {
        use BasicShape as S;
        let point = |a: &[LengthPercentage; 2], b: &[LengthPercentage; 2]| self.lengths(a, b);
        Some(match (a, b) {
            (S::Inset { edges, radii }, S::Inset { edges: others, radii: rounds }) => S::Inset {
                edges: self.lengths(edges, others),
                radii: std::array::from_fn(|at| point(&radii[at], &rounds[at]).map(positive)),
            },
            (S::Ellipse { circle, radii, at }, S::Ellipse { circle: other, radii: wide, at: place })
                if circle == other =>
            {
                let radius = |at: usize| match (&radii[at], &wide[at]) {
                    (Radius::Length(a), Radius::Length(b)) => {
                        Some(Radius::Length(positive(self.length(a, b))))
                    }
                    (a, b) => (a == b).then(|| a.clone()),
                };
                let middle = [const { LengthPercentage::Percent(50.0) }; 2];
                let at = match (at, place) {
                    (None, None) => None,
                    (a, b) => Some(point(a.as_ref().unwrap_or(&middle), b.as_ref().unwrap_or(&middle))),
                };
                S::Ellipse { circle: *circle, radii: [radius(0)?, radius(1)?], at }
            }
            (
                S::Polygon { even_odd, round, points },
                S::Polygon { even_odd: other, round: wide, points: others },
            ) if even_odd == other && points.len() == others.len() => S::Polygon {
                even_odd: *even_odd,
                round: self.length(round, wide),
                points: points.iter().zip(others).map(|(a, b)| point(a, b)).collect(),
            },
            (S::Path { even_odd, data }, S::Path { even_odd: other, data: others }) if even_odd == other => {
                S::Path { even_odd: *even_odd, data: self.path(data, others)? }
            }
            (S::Shape { even_odd, commands }, S::Shape { even_odd: other, commands: others })
                if even_odd == other && commands.len() == others.len() =>
            {
                let argument = |a: &Argument<_>, b: &Argument<_>| {
                    Some(match (a, b) {
                        (Argument::Across(a), Argument::Across(b)) => Argument::Across(self.length(a, b)),
                        (Argument::Down(a), Argument::Down(b)) => Argument::Down(self.length(a, b)),
                        (Argument::Radius(a), Argument::Radius(b)) => Argument::Radius(self.length(a, b)),
                        (a, b) if a == b => a.clone(),
                        _ => return None,
                    })
                };
                let command = |(a, b): (&(char, Vec<_>), &(char, Vec<_>))| {
                    if a.0 != b.0 || a.1.len() != b.1.len() {
                        return None;
                    }
                    let all: Option<Vec<_>> = a.1.iter().zip(&b.1).map(|(a, b)| argument(a, b)).collect();
                    Some((a.0, all?))
                };
                let commands: Option<Vec<_>> = commands.iter().zip(others).map(command).collect();
                S::Shape { even_odd: *even_odd, commands: commands? }
            }
            _ => return None,
        })
    }

    /// Paths in the way of the `d` attribute, if they have the same commands.
    pub fn path(self, a: &str, b: &str) -> Option<Rc<str>> {
        let mut all = path::absolute(path::segments(a));
        let others = path::absolute(path::segments(b));
        if all.len() != others.len() || self == Self::Add {
            return None;
        }
        for (own, other) in all.iter_mut().zip(&others) {
            if own.command != other.command {
                return None;
            }
            // Those of arcs that say which way to go can only be on or off.
            let is_arc = own.command.eq_ignore_ascii_case(&b'A');
            for (at, (own, other)) in own.values_mut().iter_mut().zip(other.values()).enumerate() {
                *own = self.number(*own, *other);
                if is_arc && matches!(at, 3 | 4) {
                    *own = f32::from(u8::from(*own != 0.0));
                }
            }
        }
        Some(path::text(&all).into())
    }
}

/// The pixels and percents of a length that is just their sum.
fn sum(length: &LengthPercentage) -> Option<[f32; 2]> {
    fn of(calc: &Calc) -> Option<[f32; 2]> {
        Some(match calc {
            Calc::Length(Length::Px(px)) => [*px, 0.0],
            Calc::Length(Length::Percent(percent)) => [0.0, *percent],
            Calc::Sum(list) => {
                let mut all = [0.0; 2];
                for part in list {
                    let part = of(part)?;
                    all = [all[0] + part[0], all[1] + part[1]];
                }
                all
            }
            Calc::Scale(factor, inner) => of(inner)?.map(|n| n * factor),
            _ => return None,
        })
    }
    match length {
        LengthPercentage::Px(px) => Some([*px, 0.0]),
        LengthPercentage::Percent(percent) => Some([0.0, *percent]),
        LengthPercentage::Calc(calc) => of(calc),
    }
}

/// Easing can go further than a property allows.
pub fn positive(length: LengthPercentage) -> LengthPercentage {
    match length {
        LengthPercentage::Px(px) => LengthPercentage::Px(px.max(0.0)),
        LengthPercentage::Percent(percent) => LengthPercentage::Percent(percent.max(0.0)),
        calc => calc,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_mixed() {
        let half = How::Between(0.5);
        let (px, percent) = (LengthPercentage::Px(10.0), LengthPercentage::Percent(50.0));
        assert_eq!(half.length(&px, &percent).resolve(100.0), 30.0);
        // Mixing again does not make it more complicated.
        let once = half.length(&px, &percent);
        assert!(matches!(half.length(&once, &px), LengthPercentage::Calc(calc) if matches!(&*calc,
            Calc::Sum(list) if list.iter().all(|part| matches!(part, Calc::Length(_))))));
        let red = Color::rgb(255, 0, 0);
        assert_eq!(half.color(red, Color::TRANSPARENT), Color { a: 128, ..red });
        assert_eq!(How::Between(2.0).color(Color::BLACK, red), red);
        assert_eq!(half.path("M0 0h10", "M10 10H20").as_deref(), Some("M 5 5 H 15"));
        assert_eq!(half.path("M0 0h10", "M10 10V20"), None);
        let sizes = [&[1.0, 2.0][..], &[3.0, 4.0, 5.0]];
        let mixed = half.repeated(sizes[0], sizes[1], |a, b| Some(half.number(*a, *b)));
        assert_eq!(mixed.unwrap(), [2.0, 3.0, 3.0, 2.5, 2.5, 3.5]);
    }
}
