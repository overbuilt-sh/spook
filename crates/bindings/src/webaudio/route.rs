//! The sound of an `<audio>` or `<video>` in a graph instead of the mixer:
//! <https://webaudio.github.io/web-audio-api/#MediaElementAudioSourceNode>
//!
//! The thread that renders takes it from the clock of the player, as the mixer
//! would, and says when it will be heard. So the pictures stay with the sound.

use super::Context;
use spook_js::Tracer;
use spook_media::{Moment, RATE, Resampler, Sound};
use spook_webaudio::{Feed, Handle};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What an element plays now, and whether that comes from another origin which
/// did not allow scripts to know it. The network tells before the first sample.
type Playing = Option<(Sound, Arc<AtomicBool>)>;

/// What the page and the thread that renders share.
#[derive(Default)]
pub struct Tap(Mutex<Playing>);

impl Tap {
    fn lock(&self) -> MutexGuard<'_, Playing> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The end of it that the graph has.
pub struct Stream {
    tap: Arc<Tap>,
    rate: f64,
    resampler: Resampler,
    mixed: Vec<Moment>,
    made: Vec<Moment>,
    waiting: VecDeque<Moment>,
}

impl Stream {
    pub fn new(tap: Arc<Tap>, rate: f64) -> Self {
        let resampler = Resampler::new(f64::from(RATE) / rate);
        Self { tap, rate, resampler, mixed: Vec::new(), made: Vec::new(), waiting: VecDeque::new() }
    }
}

impl Feed for Stream {
    fn is_on(&self) -> bool {
        self.tap.lock().is_some()
    }

    fn fill(&mut self, left: &mut [f32], right: &mut [f32], heard: Instant) -> usize {
        let playing = self.tap.lock().clone();
        let Some((sound, is_foreign)) = playing else {
            self.waiting.clear();
            return 0;
        };
        let frames = left.len();
        while self.waiting.len() < frames {
            let missing = (frames - self.waiting.len()) as f64;
            let count = (missing * f64::from(RATE) / self.rate).ceil().max(1.0) as usize;
            let later = Duration::from_secs_f64(self.waiting.len() as f64 / self.rate);
            self.mixed.clear();
            self.mixed.resize(count, [0.0; 2]);
            sound.mix_into(&mut self.mixed, heard + later);
            self.made.clear();
            self.resampler.push(&self.mixed, &mut self.made);
            self.waiting.extend(&self.made);
        }
        let sides = left.iter_mut().zip(right.iter_mut());
        for ((left, right), moment) in sides.zip(self.waiting.drain(..frames)) {
            [*left, *right] = moment;
        }
        // It plays, but scripts could read all of it from the graph.
        if is_foreign.load(Ordering::Acquire) {
            left.fill(0.0);
            right.fill(0.0);
            return 1;
        }
        if sound.is_mono() { 1 } else { 2 }
    }
}

/// The end that the element has. This is for as long as the element is there.
pub struct Route {
    context: Rc<Context>,
    /// The sound goes on without the object that scripts have for the node.
    _node: Rc<Handle>,
    tap: Arc<Tap>,
}

impl Route {
    pub fn new(context: &Rc<Context>, node: Rc<Handle>, tap: Arc<Tap>) -> Self {
        Self { context: context.clone(), _node: node, tap }
    }

    /// Whether the graph takes sound now. If not, the element goes on silently.
    pub fn is_running(&self) -> bool {
        self.context.live().is_some_and(super::live::Live::is_running)
    }

    /// Sets what the element plays, if it does.
    pub fn play(&self, playing: Playing) {
        let is_on = playing.is_some();
        *self.tap.lock() = playing;
        if is_on {
            self.context.wake();
        }
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.context.object.get());
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        self.tap.lock().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_media::Source;

    /// Both sides are the time at which it is heard, in seconds after a start.
    struct Watch(Instant, bool);

    impl Source for Watch {
        fn mix_into(&self, out: &mut [Moment], heard: Instant) {
            let start = heard.duration_since(self.0).as_secs_f64();
            for (index, out) in out.iter_mut().enumerate() {
                *out = [(start + index as f64 / f64::from(RATE)) as f32; 2];
            }
        }

        fn is_mono(&self) -> bool {
            self.1
        }
    }

    fn stream(rate: f64, is_mono: bool) -> (Stream, Instant, Arc<AtomicBool>) {
        let (tap, start, is_foreign) = (Arc::<Tap>::default(), Instant::now(), Arc::default());
        let sound = Sound::new(Arc::new(Watch(start, is_mono)));
        *tap.lock() = Some((sound, Arc::clone(&is_foreign)));
        (Stream::new(tap, rate), start, is_foreign)
    }

    #[test]
    fn sound_comes_for_the_time_at_which_it_is_heard() {
        for rate in [48_000.0, 44_100.0, 8_000.0, 192_000.0] {
            let (mut stream, start, _) = stream(rate, false);
            let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
            for quantum in 0..20 {
                let from = 1.0 + f64::from(quantum) * 128.0 / rate;
                let heard = start + Duration::from_secs_f64(from);
                assert_eq!(stream.fill(&mut left, &mut right, heard), 2);
                // Resampling takes a few samples at the start, and a few more later.
                let late = (from - f64::from(left[127]) + 127.0 / rate).abs();
                assert!(quantum < 4 || late < 0.005, "{late} at {rate}");
                assert_eq!(left, right);
            }
        }
    }

    #[test]
    fn sound_of_others_is_silent_but_goes_on() {
        let (mut stream, start, is_foreign) = stream(48_000.0, true);
        let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
        let later = start + Duration::from_secs(1);
        assert_eq!(stream.fill(&mut left, &mut right, later), 1);
        assert!(left[0] > 0.9);
        is_foreign.store(true, Ordering::Release);
        assert_eq!(stream.fill(&mut left, &mut right, later), 1);
        assert_eq!((left, right), ([0.0; 128], [0.0; 128]));
        assert!(stream.is_on());
        stream.tap.lock().take();
        assert!(!stream.is_on());
        assert_eq!(stream.fill(&mut left, &mut right, later), 0);
    }
}
