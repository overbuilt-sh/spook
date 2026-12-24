//! Plays the sound of pages on the sound card of the system.
//!
//! The card is only open while something is to be heard, as an open one keeps
//! computers and headphones awake.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, I24, OutputCallbackInfo, SampleFormat, SizedSample, Stream, StreamConfig};
use spook_engine::media::{Mixer, Output, RATE};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

/// How long the card stays open without any sound.
const REST: Duration = Duration::from_secs(5);
/// How long to go on without a card before looking for one again.
const RETRY: Duration = Duration::from_secs(3);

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
