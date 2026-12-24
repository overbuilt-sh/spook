//! Looks that are known ahead, so that whoever draws a page can go on while the
//! page sleeps or is busy.

use crate::Look;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How the look of a group goes on. This can be sent to another program as it
/// is, apart from the times.
#[derive(Clone, Debug)]
pub struct Track {
    /// The [`crate::Live`] look that it is for.
    pub id: u64,
    /// When the first of the looks counts.
    pub start: Instant,
    /// From one look to the next.
    pub step: Duration,
    /// At least one.
    pub looks: Arc<[Look]>,
    /// Whether the first one follows the last, or else the last one stays.
    pub repeats: bool,
}

impl Track {
    /// The number of a look, which may be further on than there are any, and
    /// how much of the way to the next one is over.
    fn place(&self, now: Instant) -> (u64, f32) {
        let steps =
            now.saturating_duration_since(self.start).as_secs_f64() / self.step.as_secs_f64().max(1e-4);
        (steps as u64, steps.fract() as f32)
    }

    fn look(&self, number: i64) -> &Look {
        let count = self.looks.len() as i64;
        let index = if self.repeats { number.rem_euclid(count) } else { number.clamp(0, count - 1) };
        &self.looks[index as usize]
    }

    /// How it looks at some time.
    pub fn at(&self, now: Instant) -> Look {
        let (number, part) = self.place(now);
        let number = number as i64;
        let near = [-1, 0, 1, 2].map(|by| self.look(number + by));
        let mut look = near[1].clone();
        let numbers = |look: &Look| look.transform;
        if is_smooth(near.map(numbers)) {
            for (own, next) in look.transform.iter_mut().zip(near[2].transform) {
                *own += (next - *own) * part;
            }
        }
        if is_smooth(near.map(|look| [look.opacity])) {
            look.opacity += (near[2].opacity - look.opacity) * part;
        }
        look
    }

    /// When it looks different from how it does at some time, if ever.
    pub fn next(&self, now: Instant) -> Option<Instant> {
        let (number, _) = self.place(now);
        let own = self.look(number as i64);
        let last = self.looks.len() as u64;
        let ahead = if self.repeats { last } else { last.saturating_sub(number) };
        let other = (1..=ahead).find(|by| self.look((number + by) as i64) != own)?;
        // On the way to the next one it looks different all the time.
        if other == 1 {
            return Some(now);
        }
        let steps = u32::try_from(number + other - 1).ok()?;
        Some(self.start + self.step.checked_mul(steps)?)
    }
}

/// Whether the way from the second to the third is no jump, as at the end of a
/// round or between steps. Nothing is ever halfway through those.
fn is_smooth<const N: usize>(near: [[f32; N]; 4]) -> bool {
    let way = |from: [f32; N], to: [f32; N]| -> f32 {
        from.iter().zip(to).map(|(from, to)| (to - from).abs()).sum()
    };
    let [before, own, after] = [way(near[0], near[1]), way(near[1], near[2]), way(near[2], near[3])];
    own <= 2.0 * before.max(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(values: &[f32], repeats: bool) -> Track {
        let look = |x: &f32| Look { transform: [1.0, 0.0, 0.0, 1.0, *x, 0.0], ..Look::default() };
        let looks = values.iter().map(look).collect();
        Track { id: 1, start: Instant::now(), step: Duration::from_millis(10), looks, repeats }
    }

    #[test]
    fn looks_change_smoothly_but_for_jumps() {
        let at = |track: &Track, millis: u64| {
            track.at(track.start + Duration::from_millis(millis)).transform[4].round()
        };
        let slide = track(&[0.0, 10.0, 20.0, 30.0], true);
        assert_eq!(
            [5, 10, 25, 30, 35, 40, 45].map(|time| at(&slide, time)),
            [5.0, 10.0, 25.0, 30.0, 30.0, 0.0, 5.0]
        );
        let once = track(&[0.0, 10.0, 20.0, 30.0], false);
        assert_eq!([25, 30, 4000].map(|time| at(&once, time)), [25.0, 30.0, 30.0]);
        let steps = track(&[0.0, 0.0, 0.0, 50.0, 50.0, 50.0], true);
        assert_eq!([25, 30, 55, 65].map(|time| at(&steps, time)), [0.0, 50.0, 50.0, 0.0]);
    }

    #[test]
    fn nothing_happens_while_looks_stay() {
        let next = |track: &Track, millis: u64| {
            let next = track.next(track.start + Duration::from_millis(millis))?;
            Some((next - track.start).as_millis())
        };
        let pulse = track(&[0.0, 0.0, 0.0, 5.0, 9.0], true);
        assert_eq!([0, 5, 25, 40].map(|time| next(&pulse, time)), [Some(20), Some(20), Some(25), Some(40)]);
        let once = track(&[0.0, 5.0, 9.0, 9.0], false);
        assert_eq!([5, 20, 25, 99].map(|time| next(&once, time)), [Some(5), None, None, None]);
        assert_eq!(next(&track(&[3.0], true), 5), None);
    }
}
