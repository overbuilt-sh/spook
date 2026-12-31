//! The time in a film. The sound card tells it if there is one that plays the
//! sound, as people notice at once if sound waits for something else.

use crate::mixer::Source;
use crate::resample::Moment;
use crate::{Nanos, SECOND, lock};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How many moments a second of sound has.
pub const RATE: u32 = 48_000;

/// What the clock may be wrong by without jumping.
const DRIFT: Nanos = SECOND / 40;

/// How long to wait for something that nobody tells.
const SOON: Duration = Duration::from_millis(2);

#[derive(Default)]
pub struct Clock(Mutex<Inner>);

struct Inner {
    /// The time in the film at some moment.
    at: Nanos,
    /// That moment. `None` while it stands still.
    since: Option<Instant>,
    /// How much faster the film is than the world.
    rate: f64,
    /// It does not go beyond this, as nothing is there.
    limit: Nanos,
    /// Nor before this.
    floor: Nanos,
    is_running: bool,
    sound: Option<Queue>,
    volume: f32,
    is_mono: bool,
}

/// Sound that waits to be heard.
#[derive(Default)]
struct Queue {
    moments: VecDeque<Moment>,
    /// When the first of them is in the film.
    first: Nanos,
    /// Whether some of it was given to the sound card since it runs.
    is_heard: bool,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            at: 0,
            since: None,
            rate: 1.0,
            limit: 0,
            floor: Nanos::MIN,
            is_running: false,
            sound: None,
            volume: 1.0,
            is_mono: false,
        }
    }
}

fn between(from: Instant, to: Instant) -> Nanos {
    let nanos = |length: Duration| length.as_nanos() as Nanos;
    if to >= from { nanos(to - from) } else { -nanos(from - to) }
}

impl Inner {
    fn is_led_by_sound(&self) -> bool {
        self.sound.as_ref().is_some_and(|sound| sound.is_heard)
    }

    fn now(&self, when: Instant) -> Nanos {
        let Some(since) = self.since.filter(|_| self.is_running) else { return self.at };
        let passed = (between(since, when) as f64 * self.rate) as Nanos;
        self.at.saturating_add(passed).min(self.limit).max(self.floor)
    }

    /// How long a moment of the sound is in the film.
    fn step(&self) -> f64 {
        SECOND as f64 / f64::from(RATE) * self.rate
    }

    fn settle(&mut self, now: Instant) {
        self.at = self.now(now);
        self.since = self.is_running.then_some(now);
        self.floor = self.at;
    }
}

impl Clock {
    pub fn now(&self, when: Instant) -> Nanos {
        lock(&self.0).now(when)
    }

    /// When it will be some time, if it goes on like that, or when to ask again.
    /// Nobody is told when sound is heard, neither for the first time nor later.
    pub fn when(&self, time: Nanos, now: Instant) -> Option<Instant> {
        let inner = lock(&self.0);
        let is_led = inner.is_led_by_sound();
        if !inner.is_running || time > inner.limit && !is_led && inner.since.is_some() {
            return None;
        }
        if inner.since.is_none() {
            return now.checked_add(SOON);
        }
        let left = Duration::from_nanos(((time - inner.now(now)).max(0) as f64 / inner.rate) as u64);
        // The sound card only has the next few milliseconds, but gets more in time.
        now.checked_add(if time > inner.limit { left.max(SOON) } else { left })
    }

    /// A cue can shorten the player's usual wait, but only while the clock
    /// can reach it. In particular, do not poll for the sound card to start.
    pub fn until_cue(&self, time: Nanos, now: Instant) -> Option<Duration> {
        let inner = lock(&self.0);
        let since = inner.since.filter(|_| inner.is_running)?;
        if time > inner.limit && (!inner.is_led_by_sound() || inner.now(now) >= inner.limit) {
            return None;
        }
        // The card can have queued sound for a future instant. Count from
        // when it will be heard, even if the next block has yet to arrive.
        let left = time.saturating_sub(inner.at).max(0);
        let due = since.checked_add(Duration::from_nanos((left as f64 / inner.rate) as u64))?;
        Some(due.saturating_duration_since(now).max(SOON))
    }

    pub fn jump(&self, to: Nanos) {
        let mut inner = lock(&self.0);
        inner.at = to;
        inner.floor = to;
        inner.since = inner.is_running.then(Instant::now);
        if let Some(sound) = &mut inner.sound {
            *sound = Queue { first: to, ..Queue::default() };
        }
    }

    pub fn run(&self, is_running: bool, now: Instant) {
        let mut inner = lock(&self.0);
        if inner.is_running == is_running {
            return;
        }
        inner.settle(now);
        inner.is_running = is_running;
        // With sound, it starts when that is heard.
        inner.since = (is_running && inner.sound.is_none()).then_some(now);
        if let Some(sound) = &mut inner.sound {
            sound.is_heard = false;
        }
    }

    pub fn set_rate(&self, rate: f64, now: Instant) {
        let mut inner = lock(&self.0);
        inner.settle(now);
        inner.rate = rate;
    }

    pub fn set_limit(&self, limit: Nanos) {
        let mut inner = lock(&self.0);
        if !inner.is_led_by_sound() {
            inner.limit = limit;
        }
    }

    pub fn set_volume(&self, volume: f32) {
        lock(&self.0).volume = volume;
    }

    pub fn set_mono(&self, is_mono: bool) {
        lock(&self.0).is_mono = is_mono;
    }

    /// Starts to wait for sound from some time on. Until some is heard, a clock
    /// that runs goes on by itself.
    pub fn use_sound(&self, from: Nanos) {
        lock(&self.0).sound = Some(Queue { first: from, ..Queue::default() });
    }

    pub fn use_no_sound(&self, now: Instant) {
        let mut inner = lock(&self.0);
        if inner.sound.is_some() {
            inner.settle(now);
            inner.sound = None;
        }
    }

    pub fn add_sound(&self, moments: &[Moment]) {
        if let Some(sound) = &mut lock(&self.0).sound {
            sound.moments.extend(moments);
        }
    }

    /// How long the sound that waits will play.
    pub fn waiting(&self) -> Duration {
        let count = lock(&self.0).sound.as_ref().map_or(0, |sound| sound.moments.len());
        Duration::from_secs_f64(count as f64 / f64::from(RATE))
    }
}

impl Source for Clock {
    fn mix_into(&self, out: &mut [Moment], heard: Instant) {
        let mut inner = lock(&self.0);
        if !inner.is_running {
            return;
        }
        let (step, volume) = (inner.step(), inner.volume);
        let is_led = inner.is_led_by_sound();
        let guess = inner.since.map(|_| inner.now(heard));
        let Some(sound) = &mut inner.sound else { return };
        if let Some(now) = guess.filter(|_| !is_led) {
            // The pictures did not wait for this.
            let late = ((now - sound.first) as f64 / step).max(0.0) as usize;
            let late = late.min(sound.moments.len());
            sound.moments.drain(..late);
            sound.first += (late as f64 * step) as Nanos;
        }
        let count = out.len().min(sound.moments.len());
        if count == 0 {
            return;
        }
        for (out, moment) in out.iter_mut().zip(sound.moments.drain(..count)) {
            out[0] += moment[0] * volume;
            out[1] += moment[1] * volume;
        }
        let first = sound.first;
        sound.first += (count as f64 * step) as Nanos;
        sound.is_heard = true;
        let end = sound.first;
        // Sound cards are not exact about when something is heard.
        let at = match guess.filter(|guess| is_led && (guess - first).abs() < DRIFT) {
            Some(guess) => guess + (first - guess) / 16,
            None => first,
        };
        if is_led {
            inner.floor = inner.floor.max(inner.now(Instant::now()));
        }
        (inner.at, inner.since, inner.limit) = (at, Some(heard), end);
    }

    fn is_mono(&self) -> bool {
        lock(&self.0).is_mono
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Nanos = SECOND / 1000;

    fn ms(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    #[test]
    fn cue_deadlines_sleep_until_the_clock_can_advance() {
        let (clock, start) = (Clock::default(), Instant::now());
        clock.set_limit(SECOND);
        assert_eq!(clock.until_cue(100 * MS, start), None);
        clock.run(true, start);
        clock.set_rate(2.0, start);
        assert_eq!(clock.until_cue(100 * MS, start), Some(ms(50)));
        assert_eq!(clock.until_cue(2 * SECOND, start), None);
        clock.run(false, start + ms(10));
        assert_eq!(clock.until_cue(100 * MS, start + ms(20)), None);
        clock.use_sound(20 * MS);
        clock.run(true, start + ms(20));
        assert_eq!(clock.until_cue(100 * MS, start + ms(30)), None);
        clock.add_sound(&[[0.5; 2]; 480]);
        clock.mix_into(&mut [[0.0; 2]; 480], start + ms(50));
        assert_eq!(clock.until_cue(100 * MS, start + ms(30)), Some(ms(60)));
        assert_eq!(clock.until_cue(100 * MS, start + ms(80)), None);
    }

    #[test]
    fn without_sound_it_is_that_of_the_world() {
        let (clock, start) = (Clock::default(), Instant::now());
        clock.set_limit(SECOND);
        assert_eq!(clock.now(start + ms(50)), 0);
        clock.run(true, start);
        assert_eq!(clock.now(start + ms(50)), 50 * MS);
        assert_eq!(clock.when(100 * MS, start), Some(start + ms(100)));
        clock.set_rate(2.0, start + ms(100));
        assert_eq!(clock.now(start + ms(200)), 300 * MS);
        assert_eq!(clock.now(start + ms(5000)), SECOND);
        clock.run(false, start + ms(200));
        assert_eq!(clock.now(start + ms(400)), 300 * MS);
        assert_eq!(clock.when(SECOND, start), None);
    }

    #[test]
    fn sound_leads() {
        let (clock, start) = (Clock::default(), Instant::now());
        clock.use_sound(0);
        clock.add_sound(&[[0.5; 2]; 4800]);
        clock.run(true, start);
        // Nothing is heard yet.
        assert_eq!(clock.now(start + ms(70)), 0);
        let mut out = [[0.25; 2]; 2400];
        clock.set_volume(0.5);
        clock.mix_into(&mut out, start + ms(100));
        assert_eq!(out[2399], [0.5; 2]);
        assert_eq!(clock.now(start + ms(80)), 0);
        assert_eq!(clock.now(start + ms(120)), 20 * MS);
        // It does not go on without sound.
        assert_eq!(clock.now(start + ms(190)), 50 * MS);
        clock.mix_into(&mut out, start + ms(300));
        assert_eq!(clock.now(start + ms(310)), 60 * MS);
        assert_eq!(clock.waiting(), Duration::ZERO);
    }

    /// Whoever draws would sleep otherwise, as it has no other way to know.
    #[test]
    fn times_are_known_before_their_sound_is_heard() {
        let (clock, start) = (Clock::default(), Instant::now());
        clock.use_sound(0);
        clock.add_sound(&[[0.5; 2]; 4800]);
        assert_eq!(clock.when(40 * MS, start), None);
        clock.run(true, start);
        assert_eq!(clock.when(40 * MS, start), Some(start + SOON));
        // 10 ms of it.
        clock.mix_into(&mut [[0.0; 2]; 480], start);
        assert_eq!(clock.when(5 * MS, start), Some(start + ms(5)));
        assert_eq!(clock.when(40 * MS, start), Some(start + ms(40)));
        // The card is late, so the time stands still.
        assert_eq!(clock.when(11 * MS, start + ms(30)), Some(start + ms(30) + SOON));
        clock.run(false, start + ms(30));
        assert_eq!(clock.when(40 * MS, start), None);
    }

    #[test]
    fn sound_can_come_later() {
        let (clock, start) = (Clock::default(), Instant::now());
        clock.set_limit(SECOND);
        clock.run(true, start);
        clock.use_sound(100 * MS);
        clock.add_sound(&[[1.0; 2]; 9600]);
        assert_eq!(clock.now(start + ms(120)), 120 * MS);
        clock.mix_into(&mut [[0.0; 2]; 480], start + ms(150));
        // What was already over is left out.
        assert_eq!(clock.now(start + ms(155)), 155 * MS);
        assert_eq!(clock.waiting(), ms(140));
    }
}
