//! Nodes that only move, scale or pan samples.

use super::{Activity, Io};
use crate::block::Block;
use std::f64::consts::FRAC_PI_2;

/// <https://webaudio.github.io/web-audio-api/#GainNode>
pub fn gain(io: &mut Io) -> Activity {
    let (input, gain, output) = (&io.inputs[0], &io.params[0], &mut io.outputs[0]);
    if !input.is_active {
        return Activity::IDLE;
    }
    if gain.is_constant() && gain.first() == 1.0 {
        output.copy_from(&input.block);
        return Activity::ACTIVE;
    }
    output.silence(input.block.channels());
    if input.block.is_silent() {
        return Activity::ACTIVE;
    }
    for channel in 0..input.block.channels() {
        let samples = output.channel_mut(channel).iter_mut().zip(input.block.channel(channel));
        samples.zip(gain.values()).for_each(|((out, sample), gain)| *out = sample * gain);
    }
    Activity::ACTIVE
}

/// <https://webaudio.github.io/web-audio-api/#ChannelSplitterNode>
pub fn split(io: &mut Io) -> Activity {
    let input = &io.inputs[0];
    if !input.is_active {
        return Activity::IDLE;
    }
    for (channel, output) in io.outputs.iter_mut().enumerate() {
        output.silence(1);
        if channel < input.block.channels() && !input.block.is_silent() {
            output.channel_mut(0).copy_from_slice(input.block.channel(channel));
        }
    }
    Activity::ACTIVE
}

/// <https://webaudio.github.io/web-audio-api/#ChannelMergerNode>
pub fn merge(io: &mut Io) -> Activity {
    if !io.inputs.iter().any(|input| input.is_active) {
        return Activity::IDLE;
    }
    let output = &mut io.outputs[0];
    output.silence(io.inputs.len());
    for (channel, input) in io.inputs.iter().enumerate().filter(|(_, input)| !input.block.is_silent()) {
        output.channel_mut(channel).copy_from_slice(input.block.channel(0));
    }
    Activity::ACTIVE
}

/// The volumes of both sides for something that is `place` of the way to the
/// right.
pub fn equal_power(place: f64) -> (f64, f64) {
    let (right, left) = (place * FRAC_PI_2).sin_cos();
    (left, right)
}

/// Moves a sound between two speakers. A mono sound uses all the way, while the
/// sides of a stereo sound meet at one of them. `gains` gives the volumes of
/// each sample and whether the sound is on the left.
pub fn pan(input: &Block, output: &mut Block, mut gains: impl FnMut(usize) -> (f32, f32, bool)) {
    output.silence(2);
    let (left, right) = output.pair_mut();
    let sides = left.iter_mut().zip(right).enumerate();
    if input.channels() == 1 {
        for ((index, (left, right)), sample) in sides.zip(input.channel(0)) {
            let (to_left, to_right, _) = gains(index);
            (*left, *right) = (sample * to_left, sample * to_right);
        }
        return;
    }
    let samples = input.channel(0).iter().zip(input.channel(1));
    for ((index, (left, right)), (from_left, from_right)) in sides.zip(samples) {
        let (to_left, to_right, is_left) = gains(index);
        (*left, *right) = if is_left {
            (from_left + from_right * to_left, from_right * to_right)
        } else {
            (from_left * to_left, from_right + from_left * to_right)
        };
    }
}

/// <https://webaudio.github.io/web-audio-api/#stereopanner-algorithm>
pub fn stereo_pan(io: &mut Io) -> Activity {
    let (input, pan_by, output) = (&io.inputs[0], &io.params[0], &mut io.outputs[0]);
    if !input.is_active {
        return Activity::IDLE;
    }
    if input.block.is_silent() {
        output.silence(2);
        return Activity::ACTIVE;
    }
    let is_mono = input.block.channels() == 1;
    let gains = |value: f32| {
        let value = f64::from(value);
        let place = match value {
            value if is_mono => (value + 1.0) / 2.0,
            value if value <= 0.0 => value + 1.0,
            value => value,
        };
        let (left, right) = equal_power(place);
        (left as f32, right as f32, value <= 0.0)
    };
    if pan_by.is_constant() {
        let all = gains(pan_by.first());
        pan(&input.block, output, |_| all);
    } else {
        pan(&input.block, output, |index| gains(pan_by.values()[index]));
    }
    Activity::ACTIVE
}
