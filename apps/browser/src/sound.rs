//! Plays the sound of pages on the sound card of the system.
//!
//! The card is only open while something is to be heard, as an open one keeps
//! computers and headphones awake.
//!
//! Pages are in processes of their own, which cannot reach the card. The browser
//! asks them for what comes next whenever the card needs more, and says when that
//! will be heard, as films go by it.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, I24, OutputCallbackInfo, SampleFormat, SizedSample, Stream, StreamConfig};
use spook_engine::media::{Mixer, Moment, Output, RATE, Source};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

/// How long the card stays open without any sound.
const REST: Duration = Duration::from_secs(5);
/// How long to go on without a card before looking for one again.
const RETRY: Duration = Duration::from_secs(3);

/// How much sound a process is asked for before it is needed, in moments. This
/// has to be enough for asking it and for whatever else the system does.
pub const AHEAD: usize = RATE as usize * 8 / 100;

/// What the pages of another process play.
pub struct Remote {
    inner: Mutex<Inner>,
    /// Asks for this many moments, the first of which will be heard then.
    ask: Box<dyn Fn(usize, Instant) + Send + Sync>,
}

#[derive(Default)]
struct Inner {
    waiting: VecDeque<Moment>,
    /// How many were asked for and did not come yet.
    asked: usize,
    is_over: bool,
}

impl Remote {
    pub fn new(ask: impl Fn(usize, Instant) + Send + Sync + 'static) -> Self {
        Self { inner: Mutex::default(), ask: Box::new(ask) }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Something plays from now on.
    pub fn begin(&self) {
        self.lock().is_over = false;
    }

    /// Takes in what was asked for, and whether it was the last. Returns whether
    /// it was asked for at all.
    pub fn take(&self, moments: Vec<Moment>, is_over: bool) -> bool {
        let mut inner = self.lock();
        let Some(asked) = inner.asked.checked_sub(moments.len()) else { return false };
        (inner.asked, inner.is_over) = (asked, is_over);
        let is_number = |side: f32| if side.is_finite() { side } else { 0.0 };
        inner.waiting.extend(moments.into_iter().map(|moment| moment.map(is_number)));
        true
    }
}

impl Source for Remote {
    fn mix_into(&self, out: &mut [Moment], heard: Instant) {
        let mut inner = self.lock();
        let count = out.len().min(inner.waiting.len());
        for (out, moment) in out.iter_mut().zip(inner.waiting.drain(..count)) {
            out[0] += moment[0];
            out[1] += moment[1];
        }
        let there = inner.waiting.len() + inner.asked;
        if !inner.is_over && there < AHEAD {
            inner.asked = AHEAD - inner.waiting.len();
            drop(inner);
            let until = (out.len() + there) as f64 / f64::from(RATE);
            (self.ask)(AHEAD - there, heard + Duration::from_secs_f64(until));
        }
    }

    fn is_over(&self) -> bool {
        let inner = self.lock();
        inner.is_over && inner.waiting.is_empty()
    }
}

/// What wakes the thread that has the card.
enum Call {
    /// There is something to hear.
    Start,
    /// The card is gone.
    Broken,
}

/// The mixer for all pages. Nothing is opened before one of them plays a sound.
pub fn speakers() -> Arc<Mixer> {
    let thread: OnceLock<Sender<Call>> = OnceLock::new();
    Arc::new_cyclic(|mixer: &Weak<Mixer>| {
        let mixer = mixer.clone();
        Mixer::new(move || {
            let sender = thread.get_or_init(|| {
                let (sender, calls) = channel();
                let (own, mixer) = (sender.clone(), mixer.clone());
                let run = move || serve(&mixer, &own, &calls);
                if let Err(error) = std::thread::Builder::new().name("sound".into()).spawn(run) {
                    eprintln!("there is no sound: {error}");
                }
                sender
            });
            // This only fails without the thread.
            let _ = sender.send(Call::Start);
        })
    })
}

fn serve(mixer: &Weak<Mixer>, own: &Sender<Call>, calls: &Receiver<Call>) {
    while calls.recv().is_ok() {
        while let Some(mixer) = mixer.upgrade().filter(|mixer| !mixer.is_silent()) {
            match open(&mixer, own) {
                // Dropping the stream closes the card.
                Ok(_stream) => attend(&mixer, calls),
                Err(error) => {
                    eprintln!("the sound card cannot be used: {error}");
                    pretend(&mixer);
                }
            }
        }
    }
}

/// Waits until nothing was heard for a while, or the card is gone.
fn attend(mixer: &Mixer, calls: &Receiver<Call>) {
    let mut last = Instant::now();
    while last.elapsed() < REST {
        match calls.recv_timeout(REST / 5) {
            Ok(Call::Broken) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Call::Start) | Err(RecvTimeoutError::Timeout) => {}
        }
        if !mixer.is_silent() {
            last = Instant::now();
        }
    }
}

/// Takes the sound as a card would, as films go by what is heard.
fn pretend(mixer: &Mixer) {
    const STEP: Duration = Duration::from_millis(20);
    let start = Instant::now();
    let mut at = start;
    while start.elapsed() < RETRY && !mixer.is_silent() {
        mixer.mix_into(&mut [[0.0; 2]; (RATE / 50) as usize], at + STEP);
        at += STEP;
        std::thread::sleep(at.saturating_duration_since(Instant::now()));
    }
}

fn open(mixer: &Arc<Mixer>, own: &Sender<Call>) -> Result<Stream, cpal::Error> {
    let device = cpal::default_host().default_output_device().ok_or(ErrorKind::DeviceNotAvailable)?;
    // Any other rate would change it for all programs on some systems.
    let supported = device.default_output_config()?;
    let config = supported.config();
    let output = Output::new(mixer.clone(), config.sample_rate);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, output, own),
        SampleFormat::I16 => build::<i16>(&device, config, output, own),
        SampleFormat::I24 => build::<I24>(&device, config, output, own),
        SampleFormat::I32 => build::<i32>(&device, config, output, own),
        SampleFormat::U8 => build::<u8>(&device, config, output, own),
        _ => Err(ErrorKind::UnsupportedConfig.into()),
    }?;
    stream.play()?;
    Ok(stream)
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    mut output: Output,
    own: &Sender<Call>,
) -> Result<Stream, cpal::Error> {
    let channels = usize::from(config.channels);
    let fill = move |out: &mut [T], info: &OutputCallbackInfo| {
        let times = info.timestamp();
        let heard = Instant::now() + times.playback.duration_since(times.callback);
        let moments = output.take(out.len() / channels, heard);
        for (speakers, moment) in out.chunks_exact_mut(channels).zip(moments) {
            match speakers {
                [one] => *one = T::from_sample((moment[0] + moment[1]) / 2.0),
                [left, right, others @ ..] => {
                    *left = T::from_sample(moment[0]);
                    *right = T::from_sample(moment[1]);
                    others.fill(T::EQUILIBRIUM);
                }
                [] => {}
            }
        }
    };
    let own = own.clone();
    let fail = move |error: cpal::Error| {
        // It goes on after these by itself.
        let is_harmless =
            matches!(error.kind(), ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied);
        if !is_harmless {
            // This only fails once nobody plays anything anymore.
            let _ = own.send(Call::Broken);
        }
    };
    device.build_output_stream(config, fill, fail, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_of_others_is_asked_for_in_time() {
        let (sender, asked) = channel();
        let remote = Remote::new(move |count, heard| sender.send((count, heard)).unwrap());
        let start = Instant::now();
        let mix = |at: usize| {
            let mut out = [[0.5; 2]; 480];
            remote.mix_into(&mut out, start + Duration::from_millis(at as u64));
            out[0][0]
        };
        // Nothing is there at first, and it is asked for once.
        assert_eq!((mix(0), mix(10)), (0.5, 0.5));
        assert_eq!(asked.try_iter().collect::<Vec<_>>(), [(AHEAD, start + Duration::from_millis(10))]);
        assert!(remote.take(vec![[0.25; 2]; AHEAD], false));
        assert_eq!(mix(20), 0.75);
        assert_eq!(asked.try_iter().collect::<Vec<_>>(), [(480, start + Duration::from_millis(100))]);
        // More than that is a lie, and so is what is no number.
        assert!(!remote.take(vec![[0.0; 2]; 481], false));
        assert!(remote.take(vec![[f32::NAN; 2]; 480], true));
        assert!(!remote.is_over());
        let heard: Vec<f32> = (3..12).map(|at| mix(at * 10)).collect();
        assert_eq!(heard, [0.75, 0.75, 0.75, 0.75, 0.75, 0.75, 0.75, 0.5, 0.5]);
        assert!(remote.is_over() && asked.try_recv().is_err());
        remote.begin();
        mix(120);
        assert!(!remote.is_over() && asked.try_recv().is_ok());
    }
}
