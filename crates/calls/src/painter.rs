//! Encodes pictures for others, as large and as good as the connection and this
//! computer can take.

use crate::picture::{CLOCK, Frame, Kind};
use std::time::{Duration, Instant};
use vp8_encoder::{Encoder, EncoderConfig, TemporalLayers, scale_i420};

/// How many pixels pictures have at most, and how many bits a second that needs.
const LEVELS: [(f64, u64); 4] =
    [(320.0 * 180.0, 0), (640.0 * 360.0, 300_000), (960.0 * 540.0, 900_000), (1280.0 * 720.0, 1_600_000)];
/// Where this begins, which every computer can do.
const FIRST: usize = 1;
/// More bits than this are of no use for the largest ones.
const ENOUGH: u64 = 2_500_000;
const LEAST: u64 = 30_000;
/// How long a size stays at least, before smaller and before larger ones.
const BEFORE_LESS: Duration = Duration::from_secs(2);
const BEFORE_MORE: Duration = Duration::from_secs(6);
/// How long a size that was too much is not tried again.
const REGRET: Duration = Duration::from_mins(1);
/// The most pictures in a second.
const MAX_FRAMES: f64 = 30.0;

/// A picture as cameras give it: brightness, and two colors at half the size.
#[derive(Clone, Copy)]
pub struct Planes<'a> {
    pub size: [u32; 2],
    pub planes: [&'a [u8]; 3],
    /// How many bytes a row has, of brightness and of colors.
    pub strides: [usize; 2],
}

impl Planes<'_> {
    /// Whether there are as many bytes as the size says.
    fn is_whole(&self) -> bool {
        let [width, height] = self.size.map(|it| it as usize);
        let fits = |plane: &[u8], stride: usize, width: usize, height: usize| {
            stride >= width && height > 0 && plane.len() >= stride * (height - 1) + width
        };
        let (across, down) = (width.div_ceil(2), height.div_ceil(2));
        (1..=16_383).contains(&width)
            && (1..=16_383).contains(&height)
            && fits(self.planes[0], self.strides[0], width, height)
            && self.planes[1..].iter().all(|it| fits(it, self.strides[1], across, down))
    }
}

/// Encodes pictures of one size, which those of the system do, too.
pub trait Brush {
    /// There may be at most `rate` bits and `frames` pictures in a second. Returns
    /// whether the picture needs no other, and its bytes, as in [`Frame`].
    fn paint(
        &mut self,
        picture: &Planes<'_>,
        is_key: bool,
        rate: u32,
        frames: u32,
    ) -> Option<(bool, Vec<u8>)>;
}

/// Makes one for a size, if that is possible.
pub type Make = fn([u32; 2]) -> Option<Box<dyn Brush>>;

struct Vp8 {
    encoder: Encoder,
    size: [u32; 2],
}

/// The encoder for VP8.
pub fn vp8(size: [u32; 2]) -> Option<Box<dyn Brush>> {
    let config = EncoderConfig::new(size[0], size[1], MAX_FRAMES as u32, LEVELS[FIRST].1 as u32);
    Some(Box::new(Vp8 { encoder: Encoder::new(config).ok()?, size }))
}

impl Brush for Vp8 {
    fn paint(
        &mut self,
        picture: &Planes<'_>,
        is_key: bool,
        rate: u32,
        frames: u32,
    ) -> Option<(bool, Vec<u8>)> {
        if picture.size != self.size {
            return None;
        }
        self.encoder.set_rates(rate, frames);
        let encoded = self.encoder.encode(&raw(picture), is_key).ok()??;
        Some((encoded.keyframe, encoded.data))
    }
}

fn raw<'a>(picture: &Planes<'a>) -> vp8_encoder::Picture<'a> {
    let ([width, height], [y, u, v]) = (picture.size, picture.planes);
    let [y_stride, uv_stride] = picture.strides;
    vp8_encoder::Picture { width, height, y, u, v, y_stride, uv_stride }
}

/// A picture that a script has encoded.
pub struct Painted {
    pub is_key: bool,
    pub bytes: Vec<u8>,
    /// Those above 0 can be left out.
    pub layer: u8,
}

/// Encodes VP8 for scripts, which say themselves how large and how good it is. No
/// picture is left out.
pub struct Film(Encoder);

impl Film {
    /// The largest side that there can be.
    pub const MAX_SIDE: u32 = 16_383;

    /// `layers` is how many parts there are of which the later ones can be left out,
    /// up to 3.
    pub fn new([width, height]: [u32; 2], rate: u32, frames: u32, layers: u8) -> Option<Self> {
        let layers = match layers {
            1 => TemporalLayers::L1T1,
            2 => TemporalLayers::L1T2,
            3 => TemporalLayers::L1T3,
            _ => return None,
        };
        let mut config = EncoderConfig::new(width, height, frames.max(1), rate).with_temporal_layers(layers);
        config.max_bitrate_bps = u32::MAX;
        Encoder::new(config).ok().map(Self)
    }

    pub fn paint(&mut self, picture: &Planes<'_>, is_key: bool) -> Option<Painted> {
        if !picture.is_whole() {
            return None;
        }
        let encoded = self.0.encode(&raw(picture), is_key).ok()??;
        Some(Painted { is_key: encoded.keyframe, bytes: encoded.data, layer: encoded.temporal_id })
    }
}

/// What a page wants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wishes {
    /// How many pictures a second at most.
    pub frames: Option<f64>,
    /// How much smaller each side should be.
    pub scale: f64,
    /// How many bits a second at most.
    pub rate: Option<u32>,
}

impl Default for Wishes {
    fn default() -> Self {
        Self { frames: None, scale: 1.0, rate: None }
    }
}

/// Which of the sizes fits.
#[derive(Debug)]
struct Level {
    at: usize,
    since: Option<Instant>,
    /// How much of the time this computer needs, from 0 to 1.
    load: f64,
    /// One that was too much, and when.
    regret: Option<(usize, Instant)>,
}

impl Level {
    /// Takes in how long the last picture took, out of the time that there is.
    fn judge(&mut self, now: Instant, rate: u64, took: Duration, each: Duration) {
        let load = took.as_secs_f64() / each.as_secs_f64().max(0.001);
        self.load += (load - self.load) / 15.0;
        let age = now.saturating_duration_since(*self.since.get_or_insert(now));
        let (area, needed) = LEVELS[self.at];
        let is_late = self.load > 0.75;
        if self.at > 0 && age >= BEFORE_LESS && (is_late || rate < needed * 7 / 10) {
            if is_late {
                self.regret = Some((self.at, now));
            }
            self.go(self.at - 1, now);
        } else if let Some((larger, needed)) = LEVELS.get(self.at + 1)
            && age >= BEFORE_MORE
            && rate >= *needed
            && self.load * larger / area < 0.5
            && self.regret.is_none_or(|it| it.0 > self.at + 1 || now.saturating_duration_since(it.1) > REGRET)
        {
            self.go(self.at + 1, now);
        }
    }

    fn go(&mut self, to: usize, now: Instant) {
        self.load *= LEVELS[to].0 / LEVELS[self.at].0;
        (self.at, self.since) = (to, Some(now));
    }
}

/// The size that a picture is sent in.
pub fn fit(size: [u32; 2], scale: f64, area: f64) -> [u32; 2] {
    let [width, height] = size.map(|it| f64::from(it) / scale.max(1.0));
    let by = (area / (width * height)).sqrt().min(1.0);
    // Encoders are at their best with even sides.
    [width, height].map(|it| (((it * by) / 2.0).round() as u32 * 2).max(2))
}

pub struct Painter {
    kind: Kind,
    make: Make,
    brush: Option<([u32; 2], Box<dyn Brush>)>,
    level: Level,
    wishes: Wishes,
    /// How many bits a second there is room for.
    room: u64,
    start: Instant,
    last: Option<Instant>,
    /// The usual time between two pictures.
    each: Duration,
    /// The size of what came last.
    came: [u32; 2],
    scaled: Vec<u8>,
}

impl Painter {
    pub fn new(kind: Kind, make: Make, now: Instant) -> Self {
        Self {
            kind,
            make,
            brush: None,
            level: Level { at: FIRST, since: None, load: 0.0, regret: None },
            wishes: Wishes::default(),
            room: LEVELS[FIRST].1,
            start: now,
            last: None,
            each: Duration::from_secs_f64(1.0 / MAX_FRAMES),
            came: [0; 2],
            scaled: Vec::new(),
        }
    }

    pub fn set(&mut self, wishes: Wishes, room: u64) {
        (self.wishes, self.room) = (wishes, room);
    }

    /// The size of the pictures that are sent.
    pub fn size(&self) -> [u32; 2] {
        self.brush.as_ref().map_or([0; 2], |it| it.0)
    }

    fn rate(&self) -> u64 {
        // More than this does not make them any better.
        let most = LEVELS.get(self.level.at + 1).map_or(ENOUGH, |it| it.1 * 5 / 4);
        self.room.min(self.most()).clamp(LEAST, most)
    }

    fn most(&self) -> u64 {
        self.wishes.rate.map_or(u64::MAX, u64::from).max(1)
    }

    /// How many bits a second would be of use, which is enough for the next size if
    /// there are pictures for it.
    pub fn wish(&self) -> u64 {
        let size = self.came.map(|it| f64::from(it) / self.wishes.scale.max(1.0));
        let is_larger = size[0] * size[1] > LEVELS[self.level.at].0;
        let next = if is_larger { self.level.at + 2 } else { self.level.at + 1 };
        LEVELS.get(next).map_or(ENOUGH, |it| it.1 * 5 / 4).min(self.most())
    }

    /// Whether a picture that comes now is one too many.
    pub fn is_early(&self, now: Instant) -> bool {
        let most = self.wishes.frames.unwrap_or(MAX_FRAMES).min(MAX_FRAMES);
        let Ok(pause) = Duration::try_from_secs_f64(1.0 / most) else { return true };
        // Cameras are not exact.
        self.last.is_some_and(|last| now.saturating_duration_since(last) < pause * 7 / 8)
    }

    /// Encodes a picture, unless that would be too many bits.
    pub fn paint(&mut self, picture: &Planes<'_>, is_key: bool, now: Instant) -> Option<Frame> {
        if !picture.is_whole() {
            return None;
        }
        self.came = picture.size;
        if let Some(last) = self.last.replace(now) {
            let pause =
                now.saturating_duration_since(last).clamp(Duration::from_millis(10), Duration::from_secs(1));
            self.each = (self.each * 7 + pause) / 8;
        }
        let begins = Instant::now();
        let size = fit(picture.size, self.wishes.scale, LEVELS[self.level.at].0);
        let (rate, frames) = (self.rate() as u32, (1.0 / self.each.as_secs_f64()).round().max(1.0) as u32);
        if self.brush.as_ref().is_none_or(|it| it.0 != size) {
            self.brush = (self.make)(size).map(|it| (size, it));
        }
        let (_, brush) = self.brush.as_mut()?;
        let painted = if size == picture.size {
            brush.paint(picture, is_key, rate, frames)
        } else {
            self.scaled.clear();
            scale_i420(&raw(picture), size[0], size[1], &mut self.scaled);
            let [light, color] = [size[0] * size[1], size[0] * size[1] / 4].map(|it| it as usize);
            let (y, colors) = self.scaled.split_at_checked(light)?;
            let (u, v) = colors.split_at_checked(color)?;
            let strides = [size[0], size[0] / 2].map(|it| it as usize);
            brush.paint(&Planes { size, planes: [y, u, v], strides }, is_key, rate, frames)
        };
        let room = self.room.min(self.most());
        self.level.judge(now, room, begins.elapsed(), self.each);
        let (is_key, bytes) = painted?;
        let since = now.saturating_duration_since(self.start);
        Some(Frame { kind: self.kind, is_key, time: (since.as_micros() as u64) * CLOCK / 1_000_000, bytes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn films_of_scripts_keep_every_picture() {
        let size = [64, 48];
        let mut noise = 1u32;
        let mut film = Film::new(size, 1000, 30, 2).unwrap();
        for at in 0..8 {
            let mut plane = |length: usize| -> Vec<u8> {
                let next = |_| {
                    noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (noise >> 16) as u8
                };
                (0..length).map(next).collect()
            };
            let (y, u, v) = (plane(64 * 48), plane(32 * 24), plane(32 * 24));
            let picture = Planes { size, planes: [&y, &u, &v], strides: [64, 32] };
            let painted = film.paint(&picture, at == 4).unwrap();
            assert_eq!(painted.is_key, at % 4 == 0);
            assert_eq!(painted.layer, at % 2);
        }
        assert!(Film::new([0, 1], 1000, 30, 1).is_none() && Film::new(size, 1000, 30, 4).is_none());
    }

    #[test]
    fn sizes_keep_their_shape() {
        let area = LEVELS[FIRST].0;
        assert_eq!(fit([1280, 720], 1.0, area), [640, 360]);
        assert_eq!(fit([1280, 720], 4.0, area), [320, 180]);
        assert_eq!(fit([640, 480], 1.0, area), [554, 416]);
        assert_eq!(fit([320, 240], 1.0, area), [320, 240]);
        assert_eq!(fit([1, 1], 1.0, area), [2, 2]);
    }

    #[test]
    fn pictures_grow_if_there_is_time_and_room() {
        let start = Instant::now();
        let each = Duration::from_millis(33);
        let mut level = Level { at: FIRST, since: None, load: 0.0, regret: None };
        let mut at = 0;
        let mut run = |level: &mut Level, seconds: u32, rate: u64, took: u64| {
            for _ in 0..seconds * 30 {
                at += 1;
                level.judge(start + each * at, rate, Duration::from_millis(took), each);
            }
            level.at
        };
        assert_eq!(run(&mut level, 20, 500_000, 4), 1);
        assert_eq!(run(&mut level, 20, 2_000_000, 4), 3);
        // Too little room, and then too little time.
        assert_eq!(run(&mut level, 3, 1_000_000, 4), 2);
        assert_eq!(run(&mut level, 2, 2_000_000, 30), 1);
        // It is not tried again at once.
        assert_eq!(run(&mut level, 20, 2_000_000, 4), 1);
        assert_eq!(run(&mut level, 60, 2_000_000, 4), 3);
        assert_eq!(run(&mut level, 20, 50_000, 4), 0);
    }

    #[test]
    fn pictures_are_encoded_and_scaled() {
        let start = Instant::now();
        let mut painter = Painter::new(Kind::Vp8, vp8, start);
        let (y, color) = (vec![90; 1300 * 720], vec![128; 660 * 360]);
        let picture = Planes { size: [1280, 720], planes: [&y, &color, &color], strides: [1300, 660] };
        let first = painter.paint(&picture, false, start).unwrap();
        assert!(first.is_key && first.time == 0);
        assert_eq!(painter.size(), [640, 360]);
        // The size is in each picture that needs no other.
        assert_eq!(first.bytes[6..10], [0x80, 2, 0x68, 1]);
        assert!(painter.is_early(start + Duration::from_millis(5)));
        let later = start + Duration::from_millis(40);
        assert!(!painter.is_early(later));
        let second = painter.paint(&picture, false, later).unwrap();
        assert!(!second.is_key && second.time == 3600);
        assert!(painter.paint(&picture, true, later + Duration::from_millis(40)).unwrap().is_key);
        painter.set(Wishes { frames: Some(0.0), scale: 4.0, rate: Some(100_000) }, 9_000_000);
        assert!(painter.is_early(later + Duration::from_secs(9)));
        assert_eq!((painter.rate(), painter.wish()), (100_000, 100_000));
        assert!(painter.paint(&picture, false, later + Duration::from_millis(80)).unwrap().is_key);
        assert_eq!(painter.size(), [320, 180]);
        // One with too few bytes is left out.
        let broken = Planes { planes: [&y[..1000], &color, &color], ..picture };
        assert!(painter.paint(&broken, false, later).is_none());
    }
}
