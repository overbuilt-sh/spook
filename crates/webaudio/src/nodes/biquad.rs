//! <https://webaudio.github.io/web-audio-api/#BiquadFilterNode>

use super::{Activity, Io, flush};
use crate::param::Param;
use std::f64::consts::{FRAC_1_SQRT_2, PI};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Lowpass,
    Highpass,
    Bandpass,
    Lowshelf,
    Highshelf,
    Peaking,
    Notch,
    Allpass,
}

impl Kind {
    pub const ALL: [Self; 8] = [
        Self::Lowpass,
        Self::Highpass,
        Self::Bandpass,
        Self::Lowshelf,
        Self::Highshelf,
        Self::Peaking,
        Self::Notch,
        Self::Allpass,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Lowpass => "lowpass",
            Self::Highpass => "highpass",
            Self::Bandpass => "bandpass",
            Self::Lowshelf => "lowshelf",
            Self::Highshelf => "highshelf",
            Self::Peaking => "peaking",
            Self::Notch => "notch",
            Self::Allpass => "allpass",
        }
    }
}

/// `b0`, `b1`, `b2`, `a1` and `a2`, for an `a0` of 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefficients([f64; 5]);

impl Coefficients {
    fn scale(volume: f64) -> Self {
        Self([volume, 0.0, 0.0, 0.0, 0.0])
    }

    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self([b[0] / a[0], b[1] / a[0], b[2] / a[0], a[1] / a[0], a[2] / a[0]])
    }

    /// <https://webaudio.github.io/web-audio-api/#filters-characteristics>
    fn find(kind: Kind, frequency: f64, detune: f64, q: f64, gain: f64, rate: f64) -> Self {
        let highest = rate / 2.0;
        let frequency = frequency * (detune / 1200.0).exp2();
        // The product of no pitch and an endless one is not a number.
        let part = if frequency.is_nan() { 0.0 } else { frequency.clamp(0.0, highest) / highest };
        let a = 10.0f64.powf(gain / 40.0);
        // The formulas say nothing useful at the ends.
        if part <= 0.0 {
            return Self::scale(match kind {
                Kind::Lowpass | Kind::Bandpass => 0.0,
                Kind::Highshelf => a * a,
                _ => 1.0,
            });
        }
        if part >= 1.0 {
            return Self::scale(match kind {
                Kind::Highpass | Kind::Bandpass => 0.0,
                Kind::Lowshelf => a * a,
                _ => 1.0,
            });
        }
        if q <= 0.0 {
            match kind {
                Kind::Bandpass => return Self::scale(1.0),
                Kind::Notch => return Self::scale(0.0),
                Kind::Allpass => return Self::scale(-1.0),
                Kind::Peaking => return Self::scale(a * a),
                _ => {}
            }
        }
        let (sin, cos) = (PI * part).sin_cos();
        let width = match kind {
            Kind::Lowpass | Kind::Highpass => sin / (2.0 * 10.0f64.powf(q / 20.0)),
            Kind::Lowshelf | Kind::Highshelf => 2.0 * a.sqrt() * sin * FRAC_1_SQRT_2,
            _ => sin / (2.0 * q),
        };
        let poles = [1.0 + width, -2.0 * cos, 1.0 - width];
        let (more, less) = (a + 1.0, a - 1.0);
        match kind {
            Kind::Lowpass => {
                let b = (1.0 - cos) / 2.0;
                Self::new([b, 2.0 * b, b], poles)
            }
            Kind::Highpass => {
                let b = (1.0 + cos) / 2.0;
                Self::new([b, -2.0 * b, b], poles)
            }
            Kind::Bandpass => Self::new([width, 0.0, -width], poles),
            Kind::Notch => Self::new([1.0, -2.0 * cos, 1.0], poles),
            Kind::Allpass => Self::new([1.0 - width, -2.0 * cos, 1.0 + width], poles),
            Kind::Peaking => Self::new(
                [1.0 + width * a, -2.0 * cos, 1.0 - width * a],
                [1.0 + width / a, -2.0 * cos, 1.0 - width / a],
            ),
            Kind::Lowshelf => Self::new(
                [
                    a * (more - less * cos + width),
                    2.0 * a * (less - more * cos),
                    a * (more - less * cos - width),
                ],
                [more + less * cos + width, -2.0 * (less + more * cos), more + less * cos - width],
            ),
            Kind::Highshelf => Self::new(
                [
                    a * (more + less * cos + width),
                    -2.0 * a * (less + more * cos),
                    a * (more + less * cos - width),
                ],
                [more - less * cos + width, 2.0 * (less - more * cos), more - less * cos - width],
            ),
        }
    }

    /// The size and angle of the response at an angle between 0 and pi.
    fn response(&self, angle: f64) -> (f32, f32) {
        let [b0, b1, b2, a1, a2] = self.0;
        super::iir::response(&[b0, b1, b2], &[1.0, a1, a2], angle)
    }
}

pub struct Biquad {
    pub kind: Kind,
    /// The last two inputs and outputs of each channel.
    channels: Vec<[f64; 4]>,
}

impl Default for Biquad {
    fn default() -> Self {
        Self { kind: Kind::Lowpass, channels: Vec::new() }
    }
}

impl Biquad {
    /// The frequency response for the values that parameters have now.
    pub fn response(&self, params: &[Param], rate: f64, frequencies: &[f32]) -> Vec<(f32, f32)> {
        let [frequency, detune, q, gain] = [0, 1, 2, 3].map(|index: usize| f64::from(params[index].value()));
        let coefficients = Coefficients::find(self.kind, frequency, detune, q, gain, rate);
        super::iir::responses(frequencies, rate, |angle| coefficients.response(angle))
    }

    pub fn process(&mut self, io: &mut Io) -> Activity {
        let input = &io.inputs[0];
        if !input.is_active && self.channels.is_empty() {
            return Activity::IDLE;
        }
        // Without an input the layout stays until the filter is quiet.
        let count = if input.is_active { input.block.channels() } else { self.channels.len() };
        self.channels.resize(count, [0.0; 4]);
        let params = io.params;
        let (kind, rate) = (self.kind, io.rate);
        let find = |index: usize| {
            let [frequency, detune, q, gain] =
                [0, 1, 2, 3].map(|param: usize| f64::from(params[param].values()[index]));
            Coefficients::find(kind, frequency, detune, q, gain, rate)
        };
        let steady = params.iter().all(Param::is_constant).then(|| find(0));
        let changing: Vec<Coefficients> =
            if steady.is_some() { Vec::new() } else { (0..io.frames).map(find).collect() };
        let output = &mut io.outputs[0];
        output.silence(count);
        for (channel, state) in self.channels.iter_mut().enumerate() {
            let [mut x1, mut x2, mut y1, mut y2] = *state;
            let samples = input.is_active.then(|| input.block.channel(channel));
            for (index, out) in output.channel_mut(channel).iter_mut().enumerate() {
                let Coefficients([b0, b1, b2, a1, a2]) = steady.unwrap_or_else(|| changing[index]);
                let x = samples.map_or(0.0, |samples| f64::from(samples[index]));
                let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                (x2, x1, y2, y1) = (x1, x, y1, y);
                *out = y as f32;
            }
            *state = [x1, x2, y1, y2].map(flush);
        }
        let is_quiet = |value: &f64| value.abs() < 1e-15 || !value.is_finite();
        if !input.is_active && self.channels.iter().flatten().all(is_quiet) {
            self.channels.clear();
            return Activity::ACTIVE;
        }
        Activity::TAIL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_let_through_what_they_should() {
        let find = |kind| Coefficients::find(kind, 1000.0, 0.0, 1.0, 6.0, 48_000.0);
        let at = |kind, angle: f64| find(kind).response(angle).0;
        let double = 10.0f32.powf(6.0 / 20.0);
        for (kind, low, high) in [
            (Kind::Lowpass, 1.0, 0.0),
            (Kind::Highpass, 0.0, 1.0),
            (Kind::Bandpass, 0.0, 0.0),
            (Kind::Notch, 1.0, 1.0),
            (Kind::Allpass, 1.0, 1.0),
            (Kind::Peaking, 1.0, 1.0),
            (Kind::Lowshelf, double, 1.0),
            (Kind::Highshelf, 1.0, double),
        ] {
            assert!((at(kind, 0.0) - low).abs() < 1e-4 && (at(kind, PI) - high).abs() < 1e-4, "{kind:?}");
        }
        let middle = PI / 24.0;
        assert!((at(Kind::Peaking, middle) - double).abs() < 1e-4);
        assert!(at(Kind::Notch, middle) < 1e-4 && (at(Kind::Bandpass, middle) - 1.0).abs() < 1e-4);
        // The Q of these is in decibels.
        assert!((at(Kind::Lowpass, middle) - 10.0f32.powf(1.0 / 20.0)).abs() < 1e-4);
    }

    #[test]
    fn the_ends_do_not_blow_up() {
        for kind in Kind::ALL {
            for frequency in [0.0, 24_000.0, f64::NAN, f64::INFINITY] {
                let found = Coefficients::find(kind, frequency, 0.0, 1.0, 0.0, 48_000.0);
                assert!(found == Coefficients::scale(0.0) || found == Coefficients::scale(1.0), "{kind:?}");
            }
        }
    }
}
