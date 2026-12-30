//! Sounds with a place around the listener:
//! <https://webaudio.github.io/web-audio-api/#PannerNode>

use super::routing::{equal_power, pan};
use super::{Activity, Io};
use crate::error::{Fault, Result};
use crate::param::{Param, Rate};
use std::f64::consts::{FRAC_PI_2, PI};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    EqualPower,
    Hrtf,
}

impl Model {
    pub const ALL: [Self; 2] = [Self::EqualPower, Self::Hrtf];

    pub fn name(self) -> &'static str {
        match self {
            Self::EqualPower => "equalpower",
            Self::Hrtf => "HRTF",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distance {
    Linear,
    Inverse,
    Exponential,
}

impl Distance {
    pub const ALL: [Self; 3] = [Self::Linear, Self::Inverse, Self::Exponential];

    pub fn name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Inverse => "inverse",
            Self::Exponential => "exponential",
        }
    }
}

/// What a panner has besides its parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub model: Model,
    pub distance: Distance,
    pub nearest: f64,
    pub farthest: f64,
    pub rolloff: f64,
    /// The angles in degrees.
    pub inner_angle: f64,
    pub outer_angle: f64,
    pub outer_volume: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: Model::EqualPower,
            distance: Distance::Inverse,
            nearest: 1.0,
            farthest: 10_000.0,
            rolloff: 1.0,
            inner_angle: 360.0,
            outer_angle: 360.0,
            outer_volume: 0.0,
        }
    }
}

impl Settings {
    pub fn check(&self) -> Result<()> {
        if self.nearest < 0.0 || self.farthest <= 0.0 || self.rolloff < 0.0 {
            return Err(Fault::range("The distances and the rolloff cannot be negative"));
        }
        if !(0.0..=1.0).contains(&self.outer_volume) {
            return Err(Fault::invalid_state("The outer gain has to be from 0 to 1"));
        }
        Ok(())
    }

    /// <https://webaudio.github.io/web-audio-api/#enumdef-distancemodeltype>
    fn volume_at(&self, distance: f64) -> f64 {
        let (nearest, rolloff) = (self.nearest, self.rolloff);
        match self.distance {
            Distance::Linear => {
                let rolloff = rolloff.min(1.0);
                let (near, far) = (nearest.min(self.farthest), nearest.max(self.farthest));
                if near == far {
                    return 1.0 - rolloff;
                }
                1.0 - rolloff * (distance.clamp(near, far) - near) / (far - near)
            }
            _ if nearest == 0.0 => 0.0,
            Distance::Inverse => nearest / (nearest + rolloff * (distance.max(nearest) - nearest)),
            Distance::Exponential => (distance.max(nearest) / nearest).powf(-rolloff),
        }
    }

    /// How loud the sound is in a direction, by the cosine of the angle to where
    /// it points: <https://webaudio.github.io/web-audio-api/#Spatialization-sound-cones>
    fn cone(&self, cosine: f64) -> f64 {
        let angle = cosine.clamp(-1.0, 1.0).acos().to_degrees();
        let (inner, outer) = (self.inner_angle.abs() / 2.0, self.outer_angle.abs() / 2.0);
        if angle <= inner {
            1.0
        } else if angle >= outer {
            self.outer_volume
        } else {
            let part = (angle - inner) / (outer - inner);
            1.0 - part + self.outer_volume * part
        }
    }
}

type Vector = [f64; 3];

fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vector, b: Vector) -> Vector {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn less(a: Vector, b: Vector) -> Vector {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn times(a: Vector, by: f64) -> Vector {
    a.map(|part| part * by)
}

/// The length of a vector and one with the same direction, unless there is none.
fn direction(a: Vector) -> (f64, Option<Vector>) {
    let length = dot(a, a).sqrt();
    (length, (length > 0.0 && length.is_finite()).then(|| times(a, 1.0 / length)))
}

/// Where the sound is for the listener.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    /// Both in degrees, from the front to the right and up.
    azimuth: f64,
    elevation: f64,
    volume: f64,
}

/// The position and orientation of the panner.
type Source = [Vector; 2];
/// The position, front and top of the listener.
type Listener = [Vector; 3];

/// <https://webaudio.github.io/web-audio-api/#azimuth-elevation>
fn angles(offset: Option<Vector>, [_, front, top]: Listener) -> (f64, f64) {
    let (Some(to_source), Some(right), Some(front)) =
        (offset, direction(cross(front, top)).1, direction(front).1)
    else {
        return (0.0, 0.0);
    };
    let up = cross(right, front);
    let height = dot(to_source, up);
    let elevation = 90.0 - height.clamp(-1.0, 1.0).acos().to_degrees();
    // Right above there is no direction to the side.
    let Some(flat) = direction(less(to_source, times(up, height))).1 else { return (0.0, elevation) };
    let azimuth = dot(flat, right).clamp(-1.0, 1.0).acos().to_degrees();
    let azimuth = if dot(flat, front) < 0.0 { 360.0 - azimuth } else { azimuth };
    (if azimuth <= 270.0 { 90.0 - azimuth } else { 450.0 - azimuth }, elevation)
}

fn place(settings: &Settings, [position, orientation]: Source, listener: Listener) -> Place {
    let (distance, offset) = direction(less(position, listener[0]));
    let (azimuth, elevation) = angles(offset, listener);
    let has_cone = settings.inner_angle != 360.0 || settings.outer_angle != 360.0;
    let cone = match direction(orientation).1 {
        Some(points_to) if has_cone => {
            settings.cone(offset.map_or(0.0, |offset| dot(times(offset, -1.0), points_to)))
        }
        _ => 1.0,
    };
    Place { azimuth, elevation, volume: cone * settings.volume_at(distance) }
}

#[derive(Default)]
pub struct Panner {
    pub settings: Settings,
    head: Option<Box<Head>>,
}

fn vectors<const COUNT: usize>(params: &[Param], index: usize) -> [Vector; COUNT] {
    let value = |at: usize| params.get(at).map_or(0.0, |param| f64::from(param.values()[index]));
    std::array::from_fn(|vector| std::array::from_fn(|axis| value(3 * vector + axis)))
}

impl Panner {
    pub fn process(&mut self, io: &mut Io) -> Activity {
        let input = &io.inputs[0];
        let (settings, params, listener) = (self.settings, io.params, io.listener);
        let place_at = |index: usize| place(&settings, vectors(params, index), vectors(listener, index));
        if settings.model == Model::Hrtf {
            if !input.is_active && self.head.is_none() {
                return Activity::IDLE;
            }
            // This only looks at the start of a quantum.
            let head = self.head.get_or_insert_with(|| Box::new(Head::new(io.rate)));
            let activity = head.process(io, place_at(0));
            if activity == Activity::IDLE {
                self.head = None;
            }
            return activity;
        }
        self.head = None;
        let output = &mut io.outputs[0];
        if !input.is_active {
            return Activity::IDLE;
        }
        if input.block.is_silent() {
            output.silence(2);
            return Activity::ACTIVE;
        }
        let is_mono = input.block.channels() == 1;
        let gains = |place: Place| {
            // Behind is the same as in front.
            let azimuth = match place.azimuth.clamp(-180.0, 180.0) {
                azimuth if azimuth < -90.0 => -180.0 - azimuth,
                azimuth if azimuth > 90.0 => 180.0 - azimuth,
                azimuth => azimuth,
            };
            let (left, right) = equal_power(match azimuth {
                azimuth if is_mono => (azimuth + 90.0) / 180.0,
                azimuth if azimuth <= 0.0 => (azimuth + 90.0) / 90.0,
                azimuth => azimuth / 90.0,
            });
            (left as f32, right as f32, azimuth <= 0.0, place.volume as f32)
        };
        let mut all = params.iter().chain(listener);
        if all.all(|param| param.is_constant() || param.rate() == Rate::Control) {
            let (left, right, is_left, volume) = gains(place_at(0));
            pan(&input.block, output, |_| (left, right, is_left));
            for channel in 0..2 {
                output.channel_mut(channel).iter_mut().for_each(|sample| *sample *= volume);
            }
            return Activity::ACTIVE;
        }
        let gains: Vec<_> = (0..io.frames).map(|index| gains(place_at(index))).collect();
        pan(&input.block, output, |index| (gains[index].0, gains[index].1, gains[index].2));
        for channel in 0..2 {
            let samples = output.channel_mut(channel).iter_mut().zip(&gains);
            samples.for_each(|(sample, (.., volume))| *sample *= volume);
        }
        Activity::ACTIVE
    }
}

/// How sound gets to both ears around a head with a certain size, instead of the
/// measurements of someone's. The delays and shadow of the head and the echoes
/// of the outer ear are those of C. P. Brown and R. O. Duda, "A structural model
/// for binaural sound synthesis", 1998.
struct Head {
    rate: f64,
    ears: [Ear; 2],
    /// The last samples for each ear, going around.
    past: [Vec<f32>; 2],
    at: usize,
    /// How long the past is still heard, in samples.
    left: usize,
}

#[derive(Clone, Copy, Default)]
struct Ear {
    /// What this did in the last quantum, to change without a click.
    ways: Option<Ways>,
    /// The last input and output of the shadow.
    shadow: [f64; 2],
}

/// The delays in samples and volumes of the direct sound and its echoes, and
/// how much of the high tones comes around the head.
#[derive(Clone, Copy, PartialEq)]
struct Ways {
    echoes: [(f64, f64); 6],
    treble: f64,
}

/// In metres, and metres a second.
const HEAD_RADIUS: f64 = 0.0875;
const SPEED_OF_SOUND: f64 = 343.0;
/// The longest delay, in seconds.
const LONGEST: f64 = 0.0015;

impl Ways {
    /// `side` is -1 for the left ear and 1 for the right one.
    fn find(place: Place, side: f64, rate: f64) -> Self {
        let (azimuth, elevation) = (place.azimuth.to_radians(), place.elevation.to_radians());
        // The angle between the sound and the ear.
        let to_side = (azimuth.sin() * elevation.cos() * side).clamp(-1.0, 1.0);
        let angle = to_side.acos();
        let around = if angle < FRAC_PI_2 { 1.0 - angle.cos() } else { 1.0 + angle - FRAC_PI_2 };
        let direct = around * HEAD_RADIUS / SPEED_OF_SOUND * rate;
        // The volume, and three numbers for the delay in samples at 44100 Hz.
        let echoes = [
            (0.5, 1.0, 2.0, 1.0),
            (-1.0, 5.0, 4.0, 0.5),
            (0.5, 5.0, 7.0, 0.5),
            (-0.25, 5.0, 11.0, 0.5),
            (0.25, 5.0, 13.0, 0.5),
        ];
        let mut all = [(direct, 0.6 * place.volume); 6];
        for (way, (volume, change, delay, stretch)) in all[1..].iter_mut().zip(echoes) {
            let bend = (stretch * (FRAC_PI_2 - elevation)).sin();
            let later = change * (azimuth / 2.0).cos() * bend + delay;
            *way = (direct + later * rate / 44_100.0, 0.6 * volume * place.volume);
        }
        // The shadow is deepest a little before the opposite side.
        let treble = 1.05 + 0.95 * (angle.to_degrees() / 150.0 * PI).cos();
        Self { echoes: all, treble }
    }

    /// The sum of what gets here at a time.
    fn hear(&self, past: &[f32], at: usize) -> f64 {
        let sample = |delay: usize| f64::from(past[(at + past.len() - delay) % past.len()]);
        let hear = |(delay, volume): &(f64, f64)| {
            let (whole, part) = (*delay as usize, delay.fract());
            volume * (sample(whole) * (1.0 - part) + sample(whole + 1) * part)
        };
        self.echoes.iter().map(hear).sum()
    }
}

impl Head {
    fn new(rate: f64) -> Self {
        let length = (LONGEST * rate) as usize + 3;
        Self { rate, ears: Default::default(), past: [vec![0.0; length], vec![0.0; length]], at: 0, left: 0 }
    }

    fn process(&mut self, io: &mut Io, place: Place) -> Activity {
        let input = &io.inputs[0];
        let length = self.past[0].len();
        if input.is_active {
            // The shadow takes a moment to fade.
            self.left = 4 * length;
        } else if self.left == 0 {
            return Activity::IDLE;
        } else {
            self.left = self.left.saturating_sub(io.frames);
        }
        let output = &mut io.outputs[0];
        output.silence(2);
        for (side, ear) in self.ears.iter_mut().enumerate() {
            let next = Ways::find(place, side as f64 * 2.0 - 1.0, self.rate);
            let last = ear.ways.replace(next).unwrap_or(next);
            let past = &mut self.past[side];
            let samples = input.block.channel(side.min(input.block.channels() - 1));
            // A filter with one pole and one zero.
            let turn = 2.0 * SPEED_OF_SOUND / HEAD_RADIUS / (2.0 * self.rate);
            let mut at = self.at;
            for (index, out) in output.channel_mut(side).iter_mut().enumerate() {
                past[at] = samples[index];
                let mut heard = next.hear(past, at);
                let mut treble = next.treble;
                if last != next {
                    let part = (index + 1) as f64 / io.frames as f64;
                    heard = last.hear(past, at) * (1.0 - part) + heard * part;
                    treble = last.treble * (1.0 - part) + treble * part;
                }
                let [x, y] = ear.shadow;
                let made = ((turn + treble) * heard + (turn - treble) * x + (1.0 - turn) * y) / (1.0 + turn);
                ear.shadow = [heard, super::flush(made)];
                *out = made as f32;
                at = (at + 1) % length;
            }
        }
        self.at = (self.at + io.frames) % length;
        Activity::TAIL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AHEAD: Listener = [[0.0; 3], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];

    #[test]
    fn angles_are_those_of_the_listener() {
        let at = |x: f64, y: f64, z: f64| {
            let (azimuth, elevation) = angles(direction([x, y, z]).1, AHEAD);
            (azimuth.round(), elevation.round())
        };
        assert_eq!(at(0.0, 0.0, -1.0), (0.0, 0.0));
        assert_eq!(at(2.0, 0.0, 0.0), (90.0, 0.0));
        assert_eq!(at(-1.0, 0.0, -1.0), (-45.0, 0.0));
        assert_eq!(at(1.0, 0.0, 1.0), (135.0, 0.0));
        assert_eq!(at(-1.0, 0.0, 1.0), (-135.0, 0.0));
        assert_eq!(at(0.0, 1.0, -1.0), (0.0, 45.0));
        assert_eq!(at(0.0, -5.0, 0.0), (0.0, -90.0));
        assert_eq!(at(0.0, 0.0, 0.0), (0.0, 0.0));
    }

    #[test]
    fn distances_and_cones_make_it_quieter() {
        let mut settings = Settings { nearest: 2.0, farthest: 10.0, ..Settings::default() };
        assert_eq!([1.0, 2.0, 4.0].map(|at| settings.volume_at(at)), [1.0, 1.0, 0.5]);
        settings.distance = Distance::Exponential;
        assert_eq!(settings.volume_at(4.0), 0.5);
        settings.distance = Distance::Linear;
        assert_eq!([2.0, 6.0, 20.0].map(|at| settings.volume_at(at)), [1.0, 0.5, 0.0]);
        (settings.inner_angle, settings.outer_angle, settings.outer_volume) = (60.0, 120.0, 0.25);
        assert_eq!((settings.cone(1.0), settings.cone(0.0)), (1.0, 0.25));
        assert!((settings.cone(45.0f64.to_radians().cos()) - 0.625).abs() < 1e-9);
        settings.outer_volume = 2.0;
        assert!(settings.check().is_err());
    }

    #[test]
    fn the_nearer_ear_hears_first() {
        let place = Place { azimuth: 90.0, elevation: 0.0, volume: 1.0 };
        let [left, right] = [-1.0, 1.0].map(|side| Ways::find(place, side, 48_000.0));
        assert!(left.echoes[0].0 > right.echoes[0].0 + 20.0);
        // 1.05 + 0.95 * cos(216 degrees), as the deepest shadow is at 150 degrees.
        assert!((left.treble - 0.2814).abs() < 1e-3 && (right.treble - 2.0).abs() < 1e-9);
        // All delays fit in what is kept.
        for step in 0..=360 {
            for elevation in [-90.0, -45.0, 0.0, 90.0] {
                let place = Place { azimuth: f64::from(step) - 180.0, elevation, volume: 1.0 };
                let ways = Ways::find(place, 1.0, 48_000.0);
                assert!(ways.echoes.iter().all(|(delay, _)| (0.0..LONGEST * 48_000.0).contains(delay)));
            }
        }
    }
}
