use super::picture::{Pixel, unmultiplied};
use spook_css::filter::ColorMatrix;

/// <https://drafts.fxtf.org/filter-effects/#feComponentTransferElement>
#[derive(Clone, Debug, PartialEq)]
pub enum Transfer {
    Identity,
    Table(Vec<f32>),
    Discrete(Vec<f32>),
    /// The slope and the intercept.
    Linear(f32, f32),
    /// The amplitude, the exponent and the offset.
    Gamma(f32, f32, f32),
}

impl Transfer {
    fn apply(&self, value: f32) -> f32 {
        match self {
            Self::Table(values) if !values.is_empty() => {
                let last = values.len() - 1;
                let at = value * last as f32;
                let index = (at as usize).min(last);
                let next = values[(index + 1).min(last)];
                values[index] + (at - index as f32) * (next - values[index])
            }
            Self::Discrete(values) if !values.is_empty() => {
                values[((value * values.len() as f32) as usize).min(values.len() - 1)]
            }
            Self::Linear(slope, intercept) => slope * value + intercept,
            Self::Gamma(amplitude, exponent, offset) => amplitude * value.powf(*exponent) + offset,
            _ => value,
        }
    }
}

pub fn transfer(pixel: Pixel, functions: &[Transfer; 4]) -> Pixel {
    unmultiplied(pixel, |channels| std::array::from_fn(|index| functions[index].apply(channels[index])))
}

pub fn convert(pixel: Pixel, matrix: &ColorMatrix) -> Pixel {
    unmultiplied(pixel, |channels| {
        matrix.map(|row| {
            let sum: f32 = row.iter().zip(channels).map(|(share, channel)| share * channel).sum();
            sum + row[4]
        })
    })
}
