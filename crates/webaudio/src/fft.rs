//! Fourier transforms of a power of two samples.

use std::f64::consts::TAU;

pub type Complex = [f64; 2];

pub fn multiply(a: Complex, b: Complex) -> Complex {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}

/// Transforms real samples, of which there are `size`, to the first half of
/// their spectrum and back.
#[derive(Debug)]
pub struct Fft {
    size: usize,
    /// `exp(-2πik / size)` for the first half of the circle.
    turns: Vec<Complex>,
    work: Vec<Complex>,
}

impl Fft {
    /// The size has to be a power of two of at least 4.
    pub fn new(size: usize) -> Self {
        assert!(size.is_power_of_two() && size >= 4);
        let turn = |index: usize| {
            let (sin, cos) = (-TAU * index as f64 / size as f64).sin_cos();
            [cos, sin]
        };
        Self { size, turns: (0..size / 2).map(turn).collect(), work: vec![[0.0; 2]; size / 2] }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// The size of a spectrum, which has the highest frequency too.
    pub fn bins(&self) -> usize {
        self.size / 2 + 1
    }

    /// Transforms `work`, which has half the size, in place. The result is not
    /// scaled.
    fn transform(&mut self, is_inverse: bool) {
        let count = self.work.len();
        let shift = usize::BITS - count.trailing_zeros();
        for index in 0..count {
            let other = if count > 1 { index.reverse_bits() >> shift } else { 0 };
            if index < other {
                self.work.swap(index, other);
            }
        }
        let mut span = 1;
        while span < count {
            let step = self.size / (2 * span);
            for block in self.work.chunks_mut(2 * span) {
                let (low, high) = block.split_at_mut(span);
                for (index, (low, high)) in low.iter_mut().zip(high).enumerate() {
                    let [cos, sin] = self.turns[index * step];
                    let turned = multiply(*high, [cos, if is_inverse { -sin } else { sin }]);
                    *high = [low[0] - turned[0], low[1] - turned[1]];
                    *low = [low[0] + turned[0], low[1] + turned[1]];
                }
            }
            span *= 2;
        }
    }

    /// The spectrum of samples. Missing ones are zero.
    pub fn forward(&mut self, samples: &[f64], spectrum: &mut [Complex]) {
        let half = self.size / 2;
        let sample = |index: usize| samples.get(index).copied().unwrap_or(0.0);
        for (index, pair) in self.work.iter_mut().enumerate() {
            *pair = [sample(2 * index), sample(2 * index + 1)];
        }
        self.transform(false);
        for (index, bin) in spectrum.iter_mut().enumerate().take(half + 1) {
            let this = self.work[index % half];
            let other = self.work[(half - index) % half];
            let even = [(this[0] + other[0]) / 2.0, (this[1] - other[1]) / 2.0];
            let odd = [(this[1] + other[1]) / 2.0, (other[0] - this[0]) / 2.0];
            let turn = if index == half { [-1.0, 0.0] } else { self.turns[index] };
            let turned = multiply(odd, turn);
            *bin = [even[0] + turned[0], even[1] + turned[1]];
        }
    }

    /// The samples of a spectrum.
    pub fn inverse(&mut self, spectrum: &[Complex], samples: &mut [f64]) {
        let half = self.size / 2;
        for index in 0..half {
            let (this, other) = (spectrum[index], spectrum[half - index]);
            let even = [(this[0] + other[0]) / 2.0, (this[1] - other[1]) / 2.0];
            let odd = [(this[0] - other[0]) / 2.0, (this[1] + other[1]) / 2.0];
            let [cos, sin] = self.turns[index];
            let turned = multiply(odd, [cos, -sin]);
            self.work[index] = [even[0] - turned[1], even[1] + turned[0]];
        }
        self.transform(true);
        let scale = 1.0 / half as f64;
        for (pair, value) in samples.as_chunks_mut::<2>().0.iter_mut().zip(&self.work) {
            *pair = [value[0] * scale, value[1] * scale];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectra_are_those_of_the_sum() {
        for size in [4, 8, 32] {
            let samples: Vec<f64> = (0..size).map(|n| ((n * n) as f64 * 0.37).sin() + 0.2).collect();
            let mut fft = Fft::new(size);
            let mut spectrum = vec![[0.0; 2]; fft.bins()];
            fft.forward(&samples, &mut spectrum);
            for (k, bin) in spectrum.iter().enumerate() {
                let angle = |n: usize| -TAU * (k * n) as f64 / size as f64;
                let real: f64 = samples.iter().enumerate().map(|(n, x)| x * angle(n).cos()).sum();
                let imaginary: f64 = samples.iter().enumerate().map(|(n, x)| x * angle(n).sin()).sum();
                assert!((bin[0] - real).abs() < 1e-12 && (bin[1] - imaginary).abs() < 1e-12, "{size} {k}");
            }
            let mut back = vec![0.0; size];
            fft.inverse(&spectrum, &mut back);
            assert!(back.iter().zip(&samples).all(|(a, b)| (a - b).abs() < 1e-12), "{size}");
        }
    }
}
