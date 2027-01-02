//! Encoders and decoders, which work on threads of their own.

use super::chunk::Chunk;
use super::color::Tint;
use super::config::{self, Config};
use super::frame::{Frame, turned, turns_of};
use super::sound::Sound;
use spook_calls::painter::{Film, Planes};
use spook_calls::sound::{Application, Manner, Signal, Writer};
use spook_media::{
    Codec, Moment, Pictures, Resampler, Sounds, Voice, h264_stream, opus_delay, picture_codec, pictures_of,
    plain_sounds, sound_codec, sounds_of,
};

/// What goes in.
pub enum Input {
    Chunk(Chunk),
    /// And whether decoding has to be able to start with it.
    Frame(Box<Frame>, bool),
    Sound(Sound),
    /// Nothing comes for now, so all that is still inside has to come out.
    End,
}

/// What comes out.
pub enum Output {
    Chunk(Chunk, Notes),
    Frame(Box<Frame>),
    Sound(Sound),
}

/// What is said about a chunk.
#[derive(Default)]
pub struct Notes {
    /// What decodes it and those that follow, if that is new.
    pub config: Option<Box<Config>>,
    /// Chunks that are above 0 can be left out.
    pub layer: Option<u8>,
}

/// Why something does not work.
#[derive(Debug)]
pub struct Broken;

pub trait Machine: Send {
    fn run(&mut self, input: Input) -> Result<Vec<Output>, Broken>;
}

/// Whether decoding can start with these bytes, if they tell.
pub fn is_start(codec: &str, bytes: &[u8]) -> Option<bool> {
    let first = *bytes.first()?;
    match picture_codec(codec)? {
        Codec::Vp8 => Some(first & 1 == 0),
        // See <https://www.webmproject.org/vp9/> ("uncompressed header").
        Codec::Vp9 if first >> 6 == 2 => {
            let bit = |at: u32| first >> (7 - at) & 1 == 1;
            let is_third = bit(2) && bit(3);
            let at = if is_third { 5 } else { 4 };
            (!bit(at)).then(|| !bit(at + 1))
        }
        _ => None,
    }
}

// Pictures in.

struct VideoDecoder {
    film: Box<dyn Pictures>,
    tint: Option<Tint>,
    aspect: Option<[u32; 2]>,
    turns: u8,
    is_flipped: bool,
}

pub fn video_decoder(config: &config::VideoDecoder) -> Option<Box<dyn Machine>> {
    let description = config.description.as_deref().unwrap_or_default();
    let film = match picture_codec(&config.codec)? {
        Codec::H264 if description.is_empty() => h264_stream(),
        codec @ Codec::H264 => pictures_of(codec, description).ok()?,
        codec => pictures_of(codec, &[]).ok()?,
    };
    Some(Box::new(VideoDecoder {
        film,
        tint: config.tint,
        aspect: config.aspect,
        turns: turns_of(config.rotation),
        is_flipped: config.is_flipped,
    }))
}

/// How large pixels are shown that have another shape than squares. Nothing gets
/// smaller.
fn stretched([width, height]: [u32; 2], aspect: [u32; 2]) -> [u32; 2] {
    let [wide, high] = aspect.map(f64::from);
    let (width, height) = (f64::from(width), f64::from(height));
    let stretch = wide * height / (high * width);
    let [width, height] = if stretch >= 1.0 { [width * stretch, height] } else { [width, height / stretch] };
    [width, height].map(|side| side.round().max(1.0) as u32)
}

impl Machine for VideoDecoder {
    fn run(&mut self, input: Input) -> Result<Vec<Output>, Broken> {
        let Input::Chunk(chunk) = input else { return Ok(Vec::new()) };
        if chunk.bytes.is_empty() {
            return Err(Broken);
        }
        let pictures = self.film.decode(&chunk.bytes).map_err(|_| Broken)?;
        let frame = |picture: &spook_media::Picture| {
            let mut frame = Frame::of_picture(picture, chunk.timestamp, chunk.duration);
            // Members that are missing are better known from the film.
            if let Some(tint) = self.tint {
                let known = frame.tint;
                frame.tint = Tint {
                    primaries: tint.primaries.or(known.primaries),
                    transfer: tint.transfer.or(known.transfer),
                    matrix: tint.matrix.or(known.matrix),
                    is_full: tint.is_full.or(known.is_full),
                };
            }
            let shown = self.aspect.map_or(frame.display, |aspect| stretched(frame.display, aspect));
            (frame.turns, frame.is_flipped) = (self.turns, self.is_flipped);
            frame.display = turned(shown, self.turns);
            Output::Frame(Box::new(frame))
        };
        Ok(pictures.iter().map(|picture| frame(picture)).collect())
    }
}

// Sound in.

struct AudioDecoder {
    config: config::AudioDecoder,
    sounds: Box<dyn Sounds>,
    /// How many moments at the start are only there for the decoder.
    delay: usize,
    has_begun: bool,
}

fn sounds(config: &config::AudioDecoder) -> Option<Box<dyn Sounds>> {
    let description = config.description.as_deref().unwrap_or_default();
    match sound_codec(&config.codec)? {
        // Where the speakers are is only known from a whole description.
        Voice::Coded(Codec::Opus) if config.channels > 2 && description.len() < 10 => None,
        Voice::Coded(codec) => sounds_of(codec, config.rate, config.channels, description).ok(),
        Voice::Plain(plain) => plain_sounds(plain, config.rate, config.channels).ok(),
    }
}

pub fn audio_decoder(config: &config::AudioDecoder) -> Option<Box<dyn Machine>> {
    let sounds = sounds(config)?;
    Some(Box::new(AudioDecoder { config: config.clone(), sounds, delay: 0, has_begun: false }))
}

impl Machine for AudioDecoder {
    fn run(&mut self, input: Input) -> Result<Vec<Output>, Broken> {
        let Input::Chunk(chunk) = input else {
            // What comes next has nothing to do with what was before.
            if self.has_begun {
                self.sounds = sounds(&self.config).ok_or(Broken)?;
                self.has_begun = false;
            }
            return Ok(Vec::new());
        };
        if !self.has_begun {
            self.has_begun = true;
            // Files put what nobody should hear before the time 0.
            let is_early = chunk.timestamp < 0 && self.config.codec == "opus";
            self.delay = match &self.config.description {
                Some(head) if is_early => opus_delay(head),
                _ => 0,
            };
        }
        if chunk.bytes.is_empty() {
            return Err(Broken);
        }
        let mut floats = Vec::new();
        self.sounds.decode(&chunk.bytes, &mut floats).map_err(|_| Broken)?;
        let (rate, channels) = self.sounds.shape();
        let left_out = self.delay.min(floats.len() / channels.max(1));
        self.delay -= left_out;
        floats.drain(..left_out * channels);
        if floats.is_empty() {
            return Ok(Vec::new());
        }
        let timestamp = chunk.timestamp + (left_out as i64 * 1_000_000) / i64::from(rate.max(1));
        Ok(vec![Output::Sound(Sound::of_floats(&floats, rate, channels, timestamp))])
    }
}

// Pictures out.

struct VideoEncoder {
    config: config::VideoEncoder,
    film: Film,
    /// What the last frame was like, which the decoder has to know.
    told: Option<(Tint, u8, bool)>,
}

/// How many bits a second pictures of a size take if nobody says.
fn usual_bits([width, height]: [u32; 2], frames: f64) -> u32 {
    (f64::from(width) * f64::from(height) * frames * 0.1).clamp(100_000.0, 20_000_000.0) as u32
}

pub fn video_encoder(config: &config::VideoEncoder) -> Option<Box<dyn Machine>> {
    let frames = config.frames.unwrap_or(30.0).clamp(1.0, 240.0);
    let usual = || usual_bits(config.size, frames);
    let bits = config.bits.map_or_else(usual, |bits| u32::try_from(bits).unwrap_or(u32::MAX / 2));
    let film = Film::new(config.size, bits, frames.round() as u32, config.layer_count()?)?;
    Some(Box::new(VideoEncoder { config: config.clone(), film, told: None }))
}

impl Machine for VideoEncoder {
    fn run(&mut self, input: Input) -> Result<Vec<Output>, Broken> {
        let Input::Frame(frame, is_key) = input else { return Ok(Vec::new()) };
        let size = self.config.size;
        let (picture, tint) = frame.for_encoder(size.map(|side| side as usize));
        let planes = Planes {
            size,
            planes: picture.planes.each_ref().map(|plane| &*plane.data),
            strides: [picture.planes[0].stride, picture.planes[1].stride],
        };
        let painted = self.film.paint(&planes, is_key).ok_or(Broken)?;
        let now = (tint, frame.turns, frame.is_flipped);
        let config = (self.told != Some(now)).then(|| {
            let shown = |axis: usize| self.config.display[axis].unwrap_or(size[axis]);
            Box::new(Config::VideoDecoder(config::VideoDecoder {
                codec: self.config.codec.clone(),
                coded: Some(size),
                aspect: Some([shown(0), shown(1)]),
                tint: Some(tint),
                rotation: f64::from(frame.turns) * 90.0,
                is_flipped: frame.is_flipped,
                ..config::VideoDecoder::default()
            }))
        });
        self.told = Some(now);
        let chunk = Chunk {
            is_video: true,
            is_key: painted.is_key,
            timestamp: frame.timestamp,
            duration: frame.duration,
            bytes: painted.bytes.into(),
        };
        let layer = self.config.layers.is_some().then_some(painted.layer);
        Ok(vec![Output::Chunk(chunk, Notes { config, layer })])
    }
}

// Sound out.

/// How many moments a second Opus has inside.
const OPUS_RATE: u32 = 48_000;

struct AudioEncoder {
    config: config::AudioEncoder,
    writer: Writer,
    resampler: Resampler,
    /// In millionths of a second.
    length: u32,
    /// When the sound began, and how many packets there were since.
    start: Option<i64>,
    packets: i64,
    is_told: bool,
}

pub fn audio_encoder(config: &config::AudioEncoder) -> Option<Box<dyn Machine>> {
    let opus = config.opus.as_ref();
    let length = opus.map_or(config::USUAL_LENGTH, |opus| opus.length);
    let writer = Writer::new(Manner {
        channels: config.channels as usize,
        rate: config.bits.and_then(|bits| u32::try_from(bits).ok()),
        is_constant: config.mode == "constant",
        length: (length / 2500 * 120) as usize,
        effort: opus.map_or(5, |opus| opus.effort as u8),
        loss: opus.map_or(0, |opus| opus.loss as u8),
        has_spare: opus.is_some_and(|opus| opus.has_spare),
        skips_silence: opus.is_some_and(|opus| opus.skips_silence),
        signal: match opus.map_or("auto", |opus| opus.signal) {
            "voice" => Some(Signal::Voice),
            "music" => Some(Signal::Music),
            _ => None,
        },
        application: match opus.map_or("audio", |opus| opus.application) {
            "voip" => Application::Voip,
            "lowdelay" => Application::RestrictedLowDelay,
            _ => Application::Audio,
        },
    })?;
    Some(Box::new(AudioEncoder {
        resampler: resampler(config.rate),
        config: config.clone(),
        writer,
        length,
        start: None,
        packets: 0,
        is_told: false,
    }))
}

fn resampler(rate: u32) -> Resampler {
    Resampler::new(f64::from(rate) / f64::from(OPUS_RATE))
}

impl AudioEncoder {
    /// What decodes this: <https://www.rfc-editor.org/rfc/rfc7845#section-5.1>
    fn decoder(&self) -> Config {
        let mut head = b"OpusHead\x01".to_vec();
        head.push(self.config.channels as u8);
        head.extend((self.writer.delay() as u16).to_le_bytes());
        head.extend(self.config.rate.to_le_bytes());
        head.extend([0; 3]);
        Config::AudioDecoder(config::AudioDecoder {
            codec: self.config.codec.clone(),
            rate: self.config.rate,
            channels: self.config.channels,
            description: Some(head.into()),
        })
    }

    fn wrap(&mut self, packets: Vec<Vec<u8>>) -> Vec<Output> {
        let mut out = Vec::with_capacity(packets.len());
        for packet in packets {
            let timestamp = self.start.unwrap_or(0) + self.packets * i64::from(self.length);
            self.packets += 1;
            if packet.is_empty() {
                continue;
            }
            let config = (!self.is_told).then(|| Box::new(self.decoder()));
            self.is_told = true;
            let duration = Some(self.length.into());
            let chunk = Chunk { is_video: false, is_key: true, timestamp, duration, bytes: packet.into() };
            out.push(Output::Chunk(chunk, Notes { config, layer: None }));
        }
        out
    }

    fn write(&mut self, moments: &[Moment]) -> Result<Vec<Output>, Broken> {
        let channels = self.config.channels as usize;
        let floats: Vec<f32> = moments.iter().flat_map(|moment| &moment[..channels]).copied().collect();
        let packets = self.writer.write(&floats).ok_or(Broken)?;
        Ok(self.wrap(packets))
    }
}

impl Machine for AudioEncoder {
    fn run(&mut self, input: Input) -> Result<Vec<Output>, Broken> {
        let mut moments = Vec::new();
        match input {
            Input::Sound(sound) => {
                if sound.channels != self.config.channels as usize || sound.rate != self.config.rate as f32 {
                    return Err(Broken);
                }
                self.start.get_or_insert(sound.timestamp);
                let floats = sound.floats();
                let own = floats.chunks_exact(sound.channels);
                let own: Vec<Moment> = own.map(|it| [it[0], *it.last().unwrap_or(&0.0)]).collect();
                self.resampler.push(&own, &mut moments);
                self.write(&moments)
            }
            Input::End if self.start.is_some() => {
                self.resampler.finish(&mut moments);
                self.resampler = resampler(self.config.rate);
                let mut out = self.write(&moments)?;
                let packets = self.writer.end().ok_or(Broken)?;
                out.extend(self.wrap(packets));
                (self.start, self.packets) = (None, 0);
                Ok(out)
            }
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_tell_where_they_start() {
        assert_eq!(is_start("vp8", &[0x10]), Some(true));
        assert_eq!(is_start("vp8", &[0x11]), Some(false));
        assert_eq!(is_start("vp09.00.10.08", &[0x82]), Some(true));
        assert_eq!(is_start("vp09.00.10.08", &[0x86]), Some(false));
        assert_eq!(is_start("vp09.00.10.08", &[0x88]), None);
        assert_eq!(is_start("vp8", &[]), None);
    }

    #[test]
    fn pixels_can_be_wider_than_high() {
        assert_eq!(stretched([640, 480], [800, 600]), [640, 480]);
        assert_eq!(stretched([1440, 1080], [16, 9]), [1920, 1080]);
        assert_eq!(stretched([100, 100], [1, 2]), [100, 200]);
    }
}
