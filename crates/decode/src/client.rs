//! The side of the pages.

use crate::{Bytes, Kind, Open, Opened, Picture};
use serde::de::DeserializeOwned;
use spook_ipc::{Channel, Error, Sender};
use spook_media::{Broken, Colors, Elsewhere, MAX_CHANNELS, MAX_PIXELS, Pictures, Plane, Sounds};
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex, PoisonError};

/// Asks for a process with decoders. Nothing means that there is none.
pub type Connect = Box<dyn Fn() -> Option<Channel> + Send + Sync>;

const NO_PICTURES: Broken = Broken("no decoder knows these pictures");
const NO_SOUND: Broken = Broken("no decoder knows this sound");
const WRONG: Broken = Broken("a frame is broken");
/// How often in a row the process can end over a track.
const MAX_LOST: usize = 3;
/// How many numbers a packet of sound can have.
const MAX_SOUND: usize = 1 << 17;

/// Decoders in another process, which starts with the first track, and again if it
/// ended.
#[derive(Clone)]
pub struct Decoders(Arc<Shared>);

struct Shared {
    connect: Connect,
    process: Mutex<Option<Sender>>,
}

/// The other end of a track.
struct Track {
    decoders: Decoders,
    config: Vec<u8>,
    channel: Channel,
    shape: (u32, usize),
    lost: usize,
}

impl Decoders {
    pub fn new(connect: Connect) -> Self {
        Self(Arc::new(Shared { connect, process: Mutex::new(None) }))
    }

    /// Nothing means that no decoder knows it, or that there is no process.
    fn open(&self, kind: Kind, config: &[u8]) -> Option<(Channel, (u32, usize))> {
        let open = Open { kind, config: Bytes(config.to_vec()) };
        // The process may have ended since the last time.
        for _ in 0..2 {
            let (mut channel, other) = Channel::wide_pair().ok()?;
            {
                let mut process = self.0.process.lock().unwrap_or_else(PoisonError::into_inner);
                if process.is_none() {
                    *process = Some((self.0.connect)()?.sender);
                }
                let sent = process.as_mut()?.send(&open, &[other.as_fd()]);
                if sent.is_err() {
                    *process = None;
                    continue;
                }
            }
            // Otherwise nobody would notice that the other side is gone.
            drop(other);
            match channel.receiver.receive::<Opened>() {
                Ok((opened, _)) => return Some((channel, opened?)),
                Err(Error::Closed) => {}
                Err(_) => return None,
            }
        }
        None
    }

    fn track(&self, kind: Kind, config: &[u8]) -> Option<Track> {
        let (channel, shape) = self.open(kind, config)?;
        Some(Track { decoders: self.clone(), config: config.to_vec(), channel, shape, lost: 0 })
    }
}

impl Track {
    /// Nothing means that the decoder is gone.
    fn ask<T: DeserializeOwned>(&mut self, data: &[u8]) -> Option<T> {
        self.channel.sender.send(&Bytes(data.to_vec()), &[]).ok()?;
        self.channel.receiver.receive().ok().map(|(answer, _)| answer)
    }

    /// Has another decoder go on.
    fn reopen(&mut self, kind: Kind) -> Result<(), Broken> {
        self.lost += 1;
        if self.lost > MAX_LOST {
            return Err(WRONG);
        }
        let (channel, shape) = self.decoders.open(kind, &self.config).ok_or(WRONG)?;
        if shape != self.shape {
            return Err(WRONG);
        }
        self.channel = channel;
        Ok(())
    }
}

impl Elsewhere for Decoders {
    fn pictures(&self, config: &[u8]) -> Result<Box<dyn Pictures>, Broken> {
        let track = self.track(Kind::Pictures { goes_on: false }, config).ok_or(NO_PICTURES)?;
        Ok(Box::new(Film(track)))
    }

    fn sounds(&self, config: &[u8]) -> Result<Box<dyn Sounds>, Broken> {
        let track = self.track(Kind::Sound, config).ok_or(NO_SOUND)?;
        let (rate, channels) = track.shape;
        if !(3000..=768_000).contains(&rate) || !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(NO_SOUND);
        }
        Ok(Box::new(Voice(track)))
    }
}

struct Film(Track);

impl Pictures for Film {
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<spook_media::Picture>>, Broken> {
        let Some(answer) = self.0.ask::<Option<Vec<Picture>>>(data) else {
            self.0.reopen(Kind::Pictures { goes_on: true })?;
            // This may be a frame that it can start with. If not, it gives none.
            let Some(answer) = self.0.ask::<Option<Vec<Picture>>>(data) else { return Ok(Vec::new()) };
            return unpack_all(answer);
        };
        let pictures = unpack_all(answer)?;
        if !pictures.is_empty() {
            self.0.lost = 0;
        }
        Ok(pictures)
    }
}

struct Voice(Track);

impl Sounds for Voice {
    fn shape(&self) -> (u32, usize) {
        self.0.shape
    }

    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
        let answer = match self.0.ask::<Option<Vec<f32>>>(data) {
            Some(answer) => {
                self.0.lost = 0;
                answer
            }
            None => {
                self.0.reopen(Kind::Sound)?;
                self.0.ask(data).ok_or(WRONG)?
            }
        };
        let sound = answer.ok_or(WRONG)?;
        if sound.len() > MAX_SOUND || sound.len() % self.0.shape.1 != 0 {
            return Err(WRONG);
        }
        out.extend(sound.into_iter().map(|value| if value.is_finite() { value } else { 0.0 }));
        Ok(())
    }
}

fn unpack_all(answer: Option<Vec<Picture>>) -> Result<Vec<Arc<spook_media::Picture>>, Broken> {
    answer.ok_or(WRONG)?.into_iter().map(|picture| unpack(picture).map(Arc::new).ok_or(WRONG)).collect()
}

/// Nothing if the parts do not have the size that it says.
fn unpack(picture: Picture) -> Option<spook_media::Picture> {
    let Picture { size: [width, height], halved, colors, is_full, planes } = picture;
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
