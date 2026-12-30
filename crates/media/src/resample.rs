//! Brings sound to two speakers, and to the rate of the sound card.

/// How far from a moment the numbers count that it is made of.
const REACH: usize = 16;
const TAPS: usize = 2 * REACH;
/// How finely moments between two numbers are told apart.
const PHASES: usize = 256;

/// What each of two speakers plays at one moment.
pub type Moment = [f32; 2];

/// How much of each speaker goes to the left and to the right. They come in the
/// order of <https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-810004.3.9>.
fn shares(channels: usize) -> &'static [Moment] {
    const LEFT: Moment = [1.0, 0.0];
    const RIGHT: Moment = [0.0, 1.0];
    /// Half the power for each.
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const BOTH: Moment = [H, H];
    const BACK_LEFT: Moment = [H, 0.0];
    const BACK_RIGHT: Moment = [0.0, H];
    const LOW: Moment = [0.0, 0.0];
    match channels {
        1 => &[[1.0, 1.0]],
        2 => &[LEFT, RIGHT],
        3 => &[LEFT, BOTH, RIGHT],
        4 => &[LEFT, RIGHT, BACK_LEFT, BACK_RIGHT],
        5 => &[LEFT, BOTH, RIGHT, BACK_LEFT, BACK_RIGHT],
        6 => &[LEFT, BOTH, RIGHT, BACK_LEFT, BACK_RIGHT, LOW],
        7 => &[LEFT, BOTH, RIGHT, BACK_LEFT, BACK_RIGHT, [0.5, 0.5], LOW],
        _ => &[LEFT, BOTH, RIGHT, BACK_LEFT, BACK_RIGHT, BACK_LEFT, BACK_RIGHT, LOW],
    }
}

/// Mixes sound for any number of speakers into two.
pub fn to_two(sound: &[f32], channels: usize, out: &mut Vec<Moment>) {
    match channels {
        0 => {}
        1 => out.extend(sound.iter().map(|value| [*value; 2])),
        2 => out.extend(sound.as_chunks::<2>().0),
        _ => {
            let shares = shares(channels);
            let total: f32 = shares.iter().map(|share| share[0]).sum();
            out.extend(sound.chunks_exact(channels).map(|values| {
                let side = |at: usize| values.iter().zip(shares).map(|(v, share)| v * share[at]).sum::<f32>();
                [side(0) / total, side(1) / total]
            }));
        }
    }
}

/// Makes sound of one rate from that of another.
pub struct Resampler {
    /// How many moments of the old sound one of the new takes.
    step: f64,
    /// Where the next moment is made from.
    place: f64,
    waiting: Vec<Moment>,
    table: Vec<[f32; TAPS]>,
}

impl Resampler {
    pub fn new(step: f64) -> Self {
        // Tones that are too high for the new rate would come back as others.
        let cut = (1.0 / step).min(1.0) * 0.95;
        let weight = |phase: usize, tap: usize| {
            let at = tap as f64 - (REACH - 1) as f64 - phase as f64 / PHASES as f64;
            let x = std::f64::consts::PI * at * cut;
            let wave = if x == 0.0 { 1.0 } else { x.sin() / x };
            let edge = (std::f64::consts::PI * at / TAPS as f64).cos().max(0.0);
            wave * edge * edge
        };
        let row = |phase| {
            let all: [f64; TAPS] = std::array::from_fn(|tap| weight(phase, tap));
            let total: f64 = all.iter().sum();
            all.map(|weight| (weight / total) as f32)
        };
        let is_same = step == 1.0;
        Self {
            step,
            place: 0.0,
            waiting: vec![[0.0; 2]; REACH - 1],
            table: if is_same { Vec::new() } else { (0..PHASES).map(row).collect() },
        }
    }

    pub fn push(&mut self, sound: &[Moment], out: &mut Vec<Moment>) {
        if self.table.is_empty() {
            return out.extend_from_slice(sound);
        }
        self.waiting.extend_from_slice(sound);
        while let Some(near) = self.waiting.get(self.place as usize..self.place as usize + TAPS) {
            let row = &self.table[(self.place.fract() * PHASES as f64) as usize];
            let mut sum = [0.0; 2];
            for (moment, weight) in near.iter().zip(row) {
                sum[0] += moment[0] * weight;
                sum[1] += moment[1] * weight;
            }
            out.push(sum);
            self.place += self.step;
        }
        let used = (self.place as usize).min(self.waiting.len());
        self.waiting.drain(..used);
        self.place -= used as f64;
    }

    /// Supply the right half of the filter for the last samples of a file.
    /// The padding is outside the timeline, including for fractional steps.
    pub fn finish(&mut self, out: &mut Vec<Moment>) {
        if self.table.is_empty() || self.waiting.is_empty() {
            return;
        }
        let left = self.waiting.len().saturating_sub(REACH - 1) as f64 - self.place;
        let end = out.len() + (left / self.step) as usize;
        self.push(&[[0.0; 2]; REACH], out);
        out.truncate(end);
        self.waiting.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_tail_plays_once_without_the_filter_padding() {
        for (step, count) in [(1.0 / 6.0, 72), (1.0, 12), (1.5, 8)] {
            let mut resampler = Resampler::new(step);
            let mut out = Vec::new();
            resampler.push(&[[0.5, -0.5]; 12], &mut out);
            resampler.finish(&mut out);
            resampler.finish(&mut out);
            assert_eq!(out.len(), count);
            assert!(out[count / 2][0] > 0.4 && out[count / 2][1] < -0.4);
        }
    }

    #[test]
    fn tones_stay_the_same() {
        let tone = |rate: f64, at: usize| (at as f64 / rate * 440.0 * std::f64::consts::TAU).sin() as f32;
        for (from, to) in
            [(44_100.0, 48_000.0), (48_000.0, 44_100.0), (8_000.0, 48_000.0), (48_000.0, 48_000.0)]
        {
            let sound: Vec<Moment> = (0..from as usize / 2).map(|at| [tone(from, at), 0.0]).collect();
            let (mut resampler, mut out) = (Resampler::new(from / to), Vec::new());
            sound.chunks(333).for_each(|part| resampler.push(part, &mut out));
            assert!(out.len().abs_diff(to as usize / 2) < 200, "{} of {to}", out.len());
            for (at, moment) in out.iter().enumerate().skip(200) {
                assert!((moment[0] - tone(to, at)).abs() < 0.02, "{from} to {to} at {at}");
                assert_eq!(moment[1], 0.0);
            }
        }
    }

    #[test]
    fn many_speakers_become_two() {
        let mut out = Vec::new();
        to_two(&[1.0; 6], 6, &mut out);
        assert_eq!(out.len(), 1);
        assert!((out[0][0] - 1.0).abs() < 1e-6 && (out[0][1] - 1.0).abs() < 1e-6);
        to_two(&[0.5, 0.25], 1, &mut out);
        assert_eq!(out[1..], [[0.5; 2], [0.25; 2]]);
    }
}
