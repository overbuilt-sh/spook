//! <https://webaudio.github.io/web-audio-api/#DelayNode>

use super::{Activity, Io};
use crate::block::{Block, Interpretation};
use crate::error::{Fault, Result};
use crate::ledger::{Ledger, Reserved};

/// The longest delay, in seconds.
const MOST_SECONDS: f64 = 180.0;

/// What went in during a quantum. Without channels nothing did.
#[derive(Default)]
struct Slot {
    channels: usize,
    samples: Vec<f32>,
}

pub struct Delay {
    most: f64,
    slots: Vec<Slot>,
    reserved: Reserved,
    /// How many samples the slots have room for.
    room: usize,
    /// Whether the output of this comes back to its input, so that what goes in
    /// is only known after what comes out.
    pub is_in_cycle: bool,
    /// The frame after the last one with an input.
    last: Option<u64>,
}

/// Mixes one sample to a layout with more channels.
fn mix_one(slot: &Slot, frames: usize, at: usize, out: &mut Block, scratch: &mut Block) {
    // Few samples are next to a change of layouts, so this can be slow.
    scratch.silence(slot.channels);
    for channel in 0..slot.channels {
        scratch.channel_mut(channel)[0] = slot.samples[channel * frames + at];
    }
    let channels = out.channels();
    out.silence(channels);
    out.mix(scratch, Interpretation::Speakers);
}

impl Delay {
    pub fn new(seconds: f64, rate: f64, frames: usize, ledger: &Ledger) -> Result<Self> {
        if !(seconds > 0.0 && seconds < MOST_SECONDS) {
            return Err(Fault::not_supported("The longest delay has to be between 0 and 180 seconds"));
        }
        let most = (seconds * rate).max(frames as f64);
        let count = (most / frames as f64).ceil() as usize + 2;
        let reserved = ledger.take(count * size_of::<Slot>())?;
        let slots = (0..count).map(|_| Slot::default()).collect();
        Ok(Self { most, slots, reserved, room: 0, is_in_cycle: false, last: None })
    }

    fn slot(&self, frame: u64, frames: usize) -> &Slot {
        &self.slots[(frame / frames as u64) as usize % self.slots.len()]
    }

    /// Takes what goes in during a quantum.
    pub fn write(&mut self, io: &Io) {
        let (input, frames) = (&io.inputs[0], io.frames);
        let at = (io.frame / frames as u64) as usize % self.slots.len();
        let slot = &mut self.slots[at];
        slot.channels = 0;
        slot.samples.clear();
        if !input.is_active {
            return;
        }
        let needed = input.block.channels() * frames;
        if slot.samples.capacity() < needed {
            self.room -= slot.samples.capacity();
            slot.samples = Vec::new();
            let bytes = (self.room + needed) * size_of::<f32>() + self.slots.len() * size_of::<Slot>();
            if self.reserved.set(bytes).is_err() {
                // There is no room, so this sound is lost.
                return;
            }
            let slot = &mut self.slots[at];
            slot.samples.reserve_exact(needed);
            self.room += slot.samples.capacity();
        }
        let slot = &mut self.slots[at];
        (0..input.block.channels()).for_each(|channel| {
            slot.samples.extend_from_slice(input.block.channel(channel));
        });
        slot.channels = input.block.channels();
        self.last = Some(io.frame + frames as u64);
    }

    /// Makes what comes out in a quantum.
    pub fn read(&mut self, io: &mut Io) -> Activity {
        let Some(last) = self.last else { return Activity::IDLE };
        if io.frame as f64 > last as f64 + self.most + io.frames as f64 {
            // All has been heard.
            self.last = None;
            self.slots.iter_mut().for_each(|slot| *slot = Slot::default());
            self.room = 0;
            _ = self.reserved.set(self.slots.len() * size_of::<Slot>());
            return Activity::IDLE;
        }
        let (frames, delay) = (io.frames, &io.params[0]);
        let least = if self.is_in_cycle { frames as f64 } else { 0.0 };
        let delayed = |index: usize| {
            let delay = (f64::from(delay.values()[index]) * io.rate).clamp(least, self.most.max(least));
            (io.frame + index as u64) as f64 - super::schedule::snap(delay)
        };
        // The layouts of everything that is heard in this quantum.
        let channels_at = |place: f64| {
            let of = |frame: f64| {
                if frame < 0.0 { 0 } else { self.slot(frame as u64, frames).channels }
            };
            of(place.floor()).max(if place.fract() == 0.0 { 0 } else { of(place.floor() + 1.0) })
        };
        let most = if delay.is_constant() {
            channels_at(delayed(0)).max(channels_at(delayed(frames - 1)))
        } else {
            (0..frames).map(|index| channels_at(delayed(index))).max().unwrap_or(0)
        };
        if most == 0 {
            return Activity { is_active: false, has_tail: true };
        }
        let output = &mut io.outputs[0];
        output.silence(most);
        let mut layouts: Option<(Block, Block)> = None;
        for index in 0..frames {
            let place = delayed(index);
            let part = (place - place.floor()) as f32;
            for (frame, volume) in [(place.floor(), 1.0 - part), (place.floor() + 1.0, part)] {
                if frame < 0.0 || volume == 0.0 {
                    continue;
                }
                let (frame, slot) = (frame as u64, self.slot(frame as u64, frames));
                let at = (frame % frames as u64) as usize;
                if slot.channels == most {
                    for channel in 0..most {
                        let sample = slot.samples[channel * frames + at];
                        output.channel_mut(channel)[index] += sample * volume;
                    }
                } else if slot.channels > 0 {
                    let (one, scratch) =
                        layouts.get_or_insert_with(|| (Block::new(most, 1), Block::new(1, 1)));
                    mix_one(slot, frames, at, one, scratch);
                    for channel in 0..most {
                        output.channel_mut(channel)[index] += one.channel(channel)[0] * volume;
                    }
                }
            }
        }
        Activity::TAIL
    }
}
