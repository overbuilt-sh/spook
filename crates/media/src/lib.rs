//! Plays films and sound. It gets bytes and orders, and gives pictures, sound
//! and news.
//!
//! It knows no documents, scripts, sockets or sound cards, so that all of it can
//! move to a process of its own. See `docs/decisions/0017-video-and-audio.md`.

mod buffer;
mod clock;
mod codec;
mod kinds;
mod live;
mod mixer;
mod mp3;
mod mp4;
mod mpeg;
mod ogg;
mod picture;
mod pieces;
mod player;
mod reader;
mod resample;
#[cfg(target_os = "macos")]
mod system;
mod wav;
mod webm;
mod whole;
mod writer;

pub use buffer::Buffer;
pub use clock::RATE;
pub use codec::{
    Elsewhere, LivePictures, MAX_CHANNELS, MAX_PIXELS, Pictures, Sounds, decode_elsewhere, has_live_h264,
    system_pictures, system_sounds,
};
pub use kinds::{Answer, Voice, can_append, can_play, has_no_times, picture_codec, sound_codec};
pub use live::{
    Device, DeviceKind, Facing, Feeder, Live, LiveSource, Mode, Opening, Shared, Sharing, Squeezer, Taker,
    Unshared,
};
pub use mixer::{Mixer, Output, Sound, Source};
pub use picture::{Colors, Picture, Plane};
pub use pieces::{Plain, h264_stream, opus_delay, pictures_of, plain_sounds, sounds_of};
pub use player::{Append, Done, Failure, Limits, News, Player, Ready, Screen, Tell};
pub use reader::Reader;
pub use resample::{Moment, Resampler};
/// What cameras and microphones of macOS give.
#[cfg(target_os = "macos")]
pub use system::{picture_in, press::Press, sound_in};
pub use webm::{Event, Start};
pub use whole::decode_whole;
pub use writer::Writer;

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// A time in a film, or how long something takes, in billionths of a second.
pub type Nanos = i64;

pub const SECOND: Nanos = 1_000_000_000;

/// Why something cannot be read or decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken(pub &'static str);

impl fmt::Display for Broken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Broken {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Codec {
    Vp8,
    Vp9,
    Av1,
    H264,
    Opus,
    Vorbis,
    Aac,
    Mp3,
    Wav,
    /// Nothing that we decode.
    #[default]
    Unknown,
}

/// What a track is for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Use {
    Pictures(Look),
    Sound {
        rate: u32,
        channels: u32,
    },
    #[default]
    Other,
}

/// How the pictures of a track are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// The part to show, in pixels.
    pub size: [u32; 2],
    /// Where that starts.
    pub crop: [u32; 2],
    /// How large that is shown.
    pub shown: [u32; 2],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub number: u64,
    pub codec: Codec,
    pub kind: Use,
    /// What the decoder needs to know first.
    pub private: Arc<[u8]>,
    /// How much sound at the start is only there for the decoder.
    pub delay: Nanos,
    /// How long a decoder has to run before what it says is right.
    pub preroll: Nanos,
    pub name: String,
    pub language: String,
}

/// A frame of pictures or sound as it is in a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Coded {
    pub track: Arc<Track>,
    pub time: Nanos,
    /// Frames are decoded in the order of this.
    pub order: Nanos,
    pub duration: Nanos,
    /// Whether decoding can start here.
    pub is_key: bool,
    /// How much at the end is not to be heard.
    pub discard: Nanos,
    /// Tells apart what was added at different times. A frame only follows one
    /// with the same number, unless decoding can start with it.
    pub run: u64,
    pub data: Arc<[u8]>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
