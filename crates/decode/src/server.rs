//! The side with the decoders.

use crate::{Bytes, Kind, Open, Opened, Picture};
use spook_ipc::{Channel, Error};
use spook_media::{Broken, Colors, Pictures, Sounds, system_pictures, system_sounds};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Makes the decoders of tracks.
pub trait Maker: Send + Sync + 'static {
    fn pictures(&self, config: &[u8], goes_on: bool) -> Result<Box<dyn Pictures>, Broken>;
    fn sounds(&self, config: &[u8]) -> Result<Box<dyn Sounds>, Broken>;
}

/// The decoders of the system.
pub struct System;

impl Maker for System {
    fn pictures(&self, config: &[u8], goes_on: bool) -> Result<Box<dyn Pictures>, Broken> {
        system_pictures(config, goes_on)
    }

    fn sounds(&self, config: &[u8]) -> Result<Box<dyn Sounds>, Broken> {
        system_sounds(config)
    }
}

/// How many tracks can be decoded at once.
const MAX_TRACKS: usize = 200;

/// Counts a track for as long as it is there.
struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Decodes until nobody wants any more, and says how that ended.
pub fn serve(mut channel: Channel, maker: impl Maker) -> Error {
    let (maker, count) = (Arc::new(maker), Arc::<AtomicUsize>::default());
    loop {
        let (open, handles) = match channel.receiver.receive::<Open>() {
            Ok(received) => received,
            Err(error) => return error,
        };
        let Ok([handle]) = <[_; 1]>::try_from(handles) else {
            return Error::Broken("a track needs one channel");
        };
        let counted = Counted(count.clone());
        // Dropping the channel says no.
        if count.fetch_add(1, Ordering::Relaxed) >= MAX_TRACKS {
            continue;
        }
        let maker = maker.clone();
        let run = move || {
            let _counted = counted;
            // Whoever is there hears that it is over.
            let _ = Channel::from_handle(handle).and_then(|channel| decode(channel, &open, &*maker));
        };
        if std::thread::Builder::new().name("decodes".into()).spawn(run).is_err() {
            return Error::Broken("there are too many tracks");
        }
    }
}

fn decode(channel: Channel, open: &Open, maker: &impl Maker) -> Result<(), Error> {
    let Channel { mut sender, mut receiver } = channel;
    match open.kind {
        Kind::Pictures { goes_on } => {
            let Ok(mut decoder) = maker.pictures(&open.config.0, goes_on) else {
                return sender.send(&Opened::None, &[]);
            };
            sender.send(&Opened::Some((0, 0)), &[])?;
            loop {
                let frame: Bytes = receiver.receive()?.0;
                let decoded = decoder.decode(&frame.0).ok();
                let pictures = decoded.map(|all| all.into_iter().map(pack).collect::<Vec<_>>());
                sender.send(&pictures, &[])?;
            }
        }
        Kind::Sound => {
            let Ok(mut decoder) = maker.sounds(&open.config.0) else {
                return sender.send(&Opened::None, &[]);
            };
            sender.send(&Opened::Some(decoder.shape()), &[])?;
            loop {
                let packet: Bytes = receiver.receive()?.0;
                let mut sound = Vec::new();
                let decoded = decoder.decode(&packet.0, &mut sound).ok();
                sender.send(&decoded.map(|()| sound), &[])?;
            }
        }
    }
}

fn pack(picture: Arc<spook_media::Picture>) -> Picture {
    let picture = Arc::unwrap_or_clone(picture);
    Picture {
        size: [picture.width, picture.height],
        halved: picture.halved,
        colors: match picture.colors {
            Colors::Bt601 => 0,
            Colors::Bt709 => 1,
            Colors::Bt2020 => 2,
            Colors::Rgb => 3,
        },
        is_full: picture.is_full,
        planes: picture.planes.map(|plane| (Bytes(plane.data), plane.stride)),
    }
}
