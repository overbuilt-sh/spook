//! Puts all that is heard at the same time together, for one sound card.

use crate::clock::RATE;
use crate::lock;
use crate::resample::{Moment, Resampler};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// Something that makes sound.
pub trait Source: Send + Sync {
    /// Adds what comes next to `out`, which has [`RATE`] moments a second, with
    /// the left side first. The first of them is heard at `heard`, which is some
    /// time from now and tells how long the sound card takes.
    ///
    /// The thread of the sound card calls this and must never wait: do not
    /// allocate, make the sound elsewhere, and hold locks only for a moment.
    fn mix_into(&self, out: &mut [Moment], heard: Instant);

    /// Whether both sides are the same because there is only one channel.
    fn is_mono(&self) -> bool {
        false
    }

    /// Whether nothing comes any more.
    fn is_over(&self) -> bool {
        false
    }
}

/// A sound for whoever has a sound card, such as that of a player.
#[derive(Clone)]
pub struct Sound(Arc<dyn Source>);

impl Sound {
    pub fn new(source: Arc<dyn Source>) -> Self {
        Self(source)
    }

    /// See [`Source::mix_into`].
    pub fn mix_into(&self, out: &mut [Moment], heard: Instant) {
        self.0.mix_into(out, heard);
    }

    /// See [`Source::is_mono`].
    pub fn is_mono(&self) -> bool {
        self.0.is_mono()
    }
}

/// The sounds of all pages.
pub struct Mixer {
    /// Players that are gone take theirs with them.
    sounds: Mutex<Vec<Weak<dyn Source>>>,
    tell: Box<dyn Fn() + Send + Sync>,
}

impl Mixer {
    /// `tell` is called on any thread when there is a sound where there was none.
    pub fn new(tell: impl Fn() + Send + Sync + 'static) -> Self {
        Self { sounds: Mutex::default(), tell: Box::new(tell) }
    }

    pub fn start(&self, sound: &Sound) {
        let sound = Arc::downgrade(&sound.0);
        let mut sounds = lock(&self.sounds);
        if sounds.iter().any(|known| std::ptr::addr_eq(known.as_ptr(), sound.as_ptr())) {
            return;
        }
        sounds.push(sound);
        let is_first = sounds.len() == 1;
        drop(sounds);
        if is_first {
            (self.tell)();
        }
    }

    pub fn stop(&self, sound: &Sound) {
        lock(&self.sounds).retain(|known| !std::ptr::addr_eq(known.as_ptr(), Arc::as_ptr(&sound.0)));
    }

    /// Whether nothing plays.
    pub fn is_silent(&self) -> bool {
        let mut sounds = lock(&self.sounds);
        sounds.retain(|sound| sound.upgrade().is_some_and(|sound| !sound.is_over()));
        sounds.is_empty()
    }

    /// Adds what comes next to `out`, which has [`RATE`] moments a second. The
    /// first of them is heard at `heard`.
    pub fn mix_into(&self, out: &mut [Moment], heard: Instant) {
        let sounds: Vec<_> = lock(&self.sounds).iter().filter_map(Weak::upgrade).collect();
        for sound in sounds {
            sound.mix_into(out, heard);
        }
    }
}

/// What a sound card with a rate of its own plays.
pub struct Output {
    mixer: Arc<Mixer>,
    rate: u32,
    resampler: Resampler,
    mixed: Vec<Moment>,
    made: Vec<Moment>,
    waiting: VecDeque<Moment>,
}

impl Output {
    pub fn new(mixer: Arc<Mixer>, rate: u32) -> Self {
        let resampler = Resampler::new(f64::from(RATE) / f64::from(rate));
        let (mixed, made, waiting) = (Vec::new(), Vec::new(), VecDeque::new());
        Self { mixer, rate, resampler, mixed, made, waiting }
    }

    /// The next `count` moments. The first of them is heard at `heard`.
    pub fn take(&mut self, count: usize, heard: Instant) -> impl Iterator<Item = Moment> {
        while self.waiting.len() < count {
            let left = count - self.waiting.len();
            let needed = (left as u64 * u64::from(RATE)).div_ceil(u64::from(self.rate)) as usize;
            let later = self.waiting.len() as f64 / f64::from(self.rate);
            self.mixed.clear();
            self.mixed.resize(needed, [0.0; 2]);
            self.mixer.mix_into(&mut self.mixed, heard + Duration::from_secs_f64(later));
            self.made.clear();
            self.resampler.push(&self.mixed, &mut self.made);
            self.waiting.extend(&self.made);
        }
        self.waiting.drain(..count).map(|moment| moment.map(|side| side.clamp(-1.0, 1.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Clock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn sounds_are_heard_together() {
        let told = Arc::new(AtomicUsize::new(0));
        let count = told.clone();
        let mixer = Arc::new(Mixer::new(move || _ = count.fetch_add(1, Ordering::Relaxed)));
        let sound = |volume: f32| {
            let clock = Clock::default();
            clock.use_sound(0);
            clock.add_sound(&[[volume; 2]; 9600]);
            clock.run(true, Instant::now());
            Sound::new(Arc::new(clock))
        };
        let (low, high) = (sound(0.25), sound(0.5));
        assert!(mixer.is_silent());
        [&low, &high, &low].iter().for_each(|sound| mixer.start(sound));
        assert_eq!(told.load(Ordering::Relaxed), 1);
        let mut output = Output::new(mixer.clone(), 44_100);
        let mut last = |count| output.take(count, Instant::now()).last().unwrap()[1];
        assert!((last(441) - 0.75).abs() < 0.01);
        drop(high);
        assert!((last(441) - 0.25).abs() < 0.01);
        mixer.stop(&low);
        assert!(last(441).abs() < 0.01 && mixer.is_silent());
    }
}
