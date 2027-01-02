//! Decodes H.264 and AAC in a process of its own, for processes that cannot reach
//! the decoders of the system.
//!
//! The process with the decoders calls [`serve`], and that of the pages has
//! [`Decoders`]. The browser starts the first and gives each an end of a channel,
//! and never sees what is decoded. Each track gets a channel of its own, so that no
//! film waits for another one.
//!
//! Neither side trusts the other. Files are taken apart again where they are
//! decoded, and pictures have to have the size that they say.
//!
//! What cameras and microphones give goes from the browser to the pages in the same
//! form, see [`send_live`].
//!
//! See `docs/decisions/0015-process-isolation.md`.

#![cfg(unix)]

mod client;
mod live;
mod server;

pub use client::{Connect, Decoders};
pub use live::{receive_live, send_live};
pub use server::{Maker, System, serve};

use serde::de::{Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use spook_media::{Colors, MAX_PIXELS, Plane};
use std::fmt;

/// The first message of each track, along with the end of its channel.
#[derive(Serialize, Deserialize)]
struct Open {
    kind: Kind,
    /// What the file says about the track.
    config: Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    Pictures {
        /// Whether another decoder had the start of the film.
        goes_on: bool,
    },
    Sound,
}

/// The answer to it: how many numbers a second has and for how many speakers, if
/// it is sound. Nothing means that there is no decoder.
type Opened = Option<(u32, usize)>;

#[derive(Serialize, Deserialize)]
struct Picture {
    size: [usize; 2],
    halved: [bool; 2],
    colors: u8,
    is_full: bool,
    planes: [(Bytes, usize); 3],
}

impl From<&spook_media::Picture> for Picture {
    fn from(picture: &spook_media::Picture) -> Self {
        let plane = |plane: &Plane| (Bytes(plane.data.clone()), plane.stride);
        let [first, second, third] = &picture.planes;
        Self {
            size: [picture.width, picture.height],
            halved: picture.halved,
            colors: match picture.colors {
                Colors::Bt601 => 0,
                Colors::Bt709 => 1,
                Colors::Bt2020 => 2,
                Colors::Rgb => 3,
            },
            is_full: picture.is_full,
            planes: [plane(first), plane(second), plane(third)],
        }
    }
}

impl Picture {
    /// Nothing if the parts do not have the size that it says.
    fn check(self) -> Option<spook_media::Picture> {
        let Picture { size: [width, height], halved, colors, is_full, planes } = self;
        if width.checked_mul(height).is_none_or(|size| size == 0 || size > MAX_PIXELS) {
            return None;
        }
        let half = |length: usize, halved: bool| if halved { length.div_ceil(2) } else { length };
        let sizes =
            [[width, height]; 1].into_iter().chain([[half(width, halved[0]), half(height, halved[1])]; 2]);
        let is_right = planes.iter().zip(sizes).all(|((data, stride), [width, height])| {
            *stride >= width && stride.checked_mul(height).is_some_and(|size| size <= data.0.len())
        });
        let colors = match colors {
            0 => Colors::Bt601,
            1 => Colors::Bt709,
            2 => Colors::Bt2020,
            3 => Colors::Rgb,
            _ => return None,
        };
        let planes = planes.map(|(data, stride)| Plane { data: data.0, stride });
        is_right.then_some(spook_media::Picture { width, height, planes, halved, colors, is_full })
    }
}

/// Bytes that are written and read at once.
#[derive(Default)]
struct Bytes(Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Whole;

        impl Visitor<'_> for Whole {
            type Value = Bytes;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("bytes")
            }

            fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Bytes, E> {
                Ok(Bytes(bytes.to_vec()))
            }
        }

        deserializer.deserialize_bytes(Whole)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_ipc::Channel;
    use spook_media::{Broken, Elsewhere, Pictures, Sounds};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Gives pictures as wide as the first byte says, and breaks at others.
    struct Made;

    struct Film {
        waits: bool,
    }

    impl Pictures for Film {
        fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<spook_media::Picture>>, Broken> {
            match data {
                [0, ..] => Err(Broken("made up")),
                // The thread ends, and the channel with it.
                [255, ..] => panic!("made up"),
                [1, ..] if self.waits => Ok(Vec::new()),
                [width, ..] => {
                    self.waits = false;
                    let mut picture = spook_media::Picture::black(*width as usize, 5);
                    if let [_, cut] = data {
                        picture.planes[1].data.truncate(*cut as usize);
                    }
                    Ok(vec![picture.into()])
                }
                [] => Ok(Vec::new()),
            }
        }
    }

    struct Voice;

    impl Sounds for Voice {
        fn shape(&self) -> (u32, usize) {
            (48_000, 2)
        }

        fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
            out.extend(data.iter().map(|value| f32::from(*value)));
            if data == [9] { Err(Broken("made up")) } else { Ok(()) }
        }
    }

    impl Maker for Made {
        fn pictures(&self, config: &[u8], goes_on: bool) -> Result<Box<dyn Pictures>, Broken> {
            if config == b"no" { Err(Broken("made up")) } else { Ok(Box::new(Film { waits: goes_on })) }
        }

        fn sounds(&self, config: &[u8]) -> Result<Box<dyn Sounds>, Broken> {
            if config == b"no" { Err(Broken("made up")) } else { Ok(Box::new(Voice)) }
        }
    }

    fn decoders() -> (Decoders, Arc<AtomicUsize>) {
        let starts = Arc::<AtomicUsize>::default();
        let count = starts.clone();
        let connect = move || {
            count.fetch_add(1, Ordering::Relaxed);
            let (own, other) = Channel::pair().ok()?;
            std::thread::spawn(move || serve(Channel::from_handle(other).unwrap(), Made));
            Some(own)
        };
        (Decoders::new(Box::new(connect)), starts)
    }

    #[test]
    fn films_and_sound_come_from_elsewhere() {
        let (decoders, starts) = decoders();
        let mut film = decoders.pictures(b"yes").unwrap();
        let mut voice = decoders.sounds(b"yes").unwrap();
        assert_eq!(*film.decode(&[7]).unwrap()[0], spook_media::Picture::black(7, 5));
        assert!(film.decode(&[]).unwrap().is_empty());
        let mut sound = vec![0.5];
        assert_eq!(voice.shape(), (48_000, 2));
        voice.decode(&[1, 2], &mut sound).unwrap();
        assert_eq!(sound, [0.5, 1.0, 2.0]);
        // What is broken is so here too, and the next one can be fine.
        assert!(film.decode(&[0]).is_err() && voice.decode(&[9], &mut sound).is_err());
        assert!(film.decode(&[3]).is_ok() && voice.decode(&[3, 4], &mut sound).is_ok());
        assert!(decoders.pictures(b"no").is_err() && decoders.sounds(b"no").is_err());
        assert_eq!(starts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn what_does_not_fit_is_not_taken() {
        let decoders = decoders().0;
        // A plane is shorter than it says, and a moment has only one side.
        assert!(decoders.pictures(b"").unwrap().decode(&[7, 11]).is_err());
        assert!(decoders.pictures(b"").unwrap().decode(&[7, 12]).is_ok());
        assert!(decoders.sounds(b"").unwrap().decode(&[1, 2, 3], &mut Vec::new()).is_err());
        let none = Decoders::new(Box::new(|| None));
        assert!(none.pictures(b"").is_err() && none.sounds(b"").is_err());
    }

    #[test]
    fn films_go_on_after_a_decoder_broke() {
        let decoders = decoders().0;
        let mut film = decoders.pictures(b"").unwrap();
        assert_eq!(film.decode(&[7]).unwrap().len(), 1);
        assert!(film.decode(&[255]).unwrap().is_empty());
        // Only where decoding can start.
        assert!(film.decode(&[1]).unwrap().is_empty());
        assert_eq!(film.decode(&[8]).unwrap()[0].width, 8);
        // Who breaks each of them gets no more.
        let broken = (0..9).position(|_| film.decode(&[255]).is_err());
        assert!(broken.is_some());
    }
}
