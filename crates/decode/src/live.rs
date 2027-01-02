//! Pictures and sound of cameras and microphones, which one process opens and
//! another one shows. Each device has a channel of its own, and is open for as long
//! as both sides have that.

use crate::Picture;
use serde::{Deserialize, Serialize};
use spook_ipc::{Channel, Error, Handle, Sender};
use spook_media::{Live, LiveSource, Moment};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;

/// How many pictures, and how many pieces of sound, can wait for a side that does
/// not read. Others are left out.
const PICTURES: usize = 2;
const SOUNDS: usize = 200;

#[derive(Serialize, Deserialize)]
enum Message {
    Picture(Picture),
    Sound(Vec<Moment>),
    Quiet(bool),
    End,
}

/// Passes on what a source gives, and returns the end for the other process. The
/// source is let go once nobody there wants it any more. Each time that this or the
/// source is over, `is_over` is called, on any thread.
pub fn send_live(
    source: Arc<LiveSource>,
    is_over: impl Fn() + Send + Sync + 'static,
) -> Result<Handle, Error> {
    let (Channel { mut sender, mut receiver }, other) = Channel::wide_pair()?;
    let (give, given) = channel::<Live>();
    let waiting = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let (count, is_over) = (waiting.clone(), Arc::new(is_over));
    let ended = is_over.clone();
    let taker = source.take(move |live| {
        let room = match live {
            Live::Picture(_) => Some((&count[0], PICTURES)),
            Live::Sound(_) => Some((&count[1], SOUNDS)),
            Live::Quiet(_) | Live::End => None,
        };
        // Only this adds to them, and a little too much does no harm.
        if let Some((count, most)) = room
            && count.fetch_add(1, Ordering::Relaxed) >= most
        {
            count.fetch_sub(1, Ordering::Relaxed);
            return;
        }
        // It fails once the other side is gone.
        let _ = give.send(live.clone());
        if matches!(live, Live::End) {
            ended();
        }
    });
    let send = move || {
        for live in given {
            let message = match live {
                Live::Picture(picture) => {
                    waiting[0].fetch_sub(1, Ordering::Relaxed);
                    Message::Picture(Picture::from(&*picture))
                }
                Live::Sound(sound) => {
                    waiting[1].fetch_sub(1, Ordering::Relaxed);
                    Message::Sound(sound.to_vec())
                }
                Live::Quiet(is_quiet) => Message::Quiet(is_quiet),
                Live::End => Message::End,
            };
            if sender.send(&message, &[]).is_err() {
                return;
            }
        }
    };
    std::thread::Builder::new().name("to a page".into()).spawn(send)?;
    let wait = move || {
        // Nothing comes from there but the end.
        receiver.allow(0);
        let _ = receiver.receive::<()>();
        drop((taker, source));
        is_over();
    };
    std::thread::Builder::new().name("device closes".into()).spawn(wait)?;
    Ok(other)
}

/// What a source keeps of a device that is elsewhere, which hears when this goes.
struct Kept {
    _sender: Sender,
    is_gone: Arc<AtomicBool>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.is_gone.store(true, Ordering::Relaxed);
    }
}

/// Fills a source with what comes from there. Another device can take its place
/// later.
pub fn receive_live(handle: Handle, source: &Arc<LiveSource>) -> Result<(), Error> {
    let Channel { sender, mut receiver } = Channel::from_handle(handle)?;
    let (feeder, is_gone) = (source.feeder(), Arc::<AtomicBool>::default());
    let is_replaced = is_gone.clone();
    let receive = move || {
        loop {
            let live = match receiver.receive::<Message>() {
                Ok((Message::Picture(picture), _)) => match picture.check() {
                    Some(picture) => Live::Picture(Arc::new(picture)),
                    None => Live::End,
                },
                Ok((Message::Sound(sound), _)) => Live::Sound(sound.into()),
                Ok((Message::Quiet(is_quiet), _)) => Live::Quiet(is_quiet),
                Ok((Message::End, _)) | Err(_) => Live::End,
            };
            if is_replaced.load(Ordering::Relaxed) || !feeder.give(&live) {
                return;
            }
        }
    };
    std::thread::Builder::new().name("from a device".into()).spawn(receive)?;
    source.keep(Kept { _sender: sender, is_gone });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    const LIMIT: Duration = Duration::from_secs(10);

    /// A device here and the source that shows it there, and who hears that it is
    /// over.
    fn open(there: &Arc<LiveSource>) -> (Arc<LiveSource>, Receiver<()>) {
        let (here, (tell, told)) = (LiveSource::new(), channel());
        let handle = send_live(here.clone(), move || _ = tell.send(())).unwrap();
        receive_live(handle, there).unwrap();
        (here, told)
    }

    #[test]
    fn what_a_device_gives_arrives() {
        let (there, (tell, told)) = (LiveSource::new(), channel());
        let _taker = there.take(move |live| _ = tell.send(live.clone()));
        let (here, _) = open(&there);
        let feeder = here.feeder();
        drop(here);
        feeder.give(&Live::Picture(Arc::new(spook_media::Picture::black(6, 5))));
        let Live::Picture(picture) = told.recv_timeout(LIMIT).unwrap() else { panic!() };
        assert_eq!(*picture, spook_media::Picture::black(6, 5));
        feeder.give(&Live::Sound([[0.5, -0.5]; 3].into()));
        let Live::Sound(sound) = told.recv_timeout(LIMIT).unwrap() else { panic!() };
        assert_eq!(*sound, [[0.5, -0.5]; 3]);
        feeder.give(&Live::End);
        assert!(matches!(told.recv_timeout(LIMIT), Ok(Live::End)));
        assert!(there.has_ended());
    }

    #[test]
    fn devices_close_once_nobody_there_has_them() {
        let there = LiveSource::new();
        let (here, is_over) = open(&there);
        let feeder = here.feeder();
        drop(here);
        assert!(feeder.is_wanted() && is_over.try_recv().is_err());
        // No picture has to come for that.
        drop(there);
        is_over.recv_timeout(LIMIT).unwrap();
        assert!(!feeder.is_wanted());
    }

    #[test]
    fn another_device_can_take_the_place() {
        let (there, (tell, told)) = (LiveSource::new(), channel());
        let _taker = there.take(move |live| _ = tell.send(live.clone()));
        let (first, is_over) = open(&there);
        let (second, _) = open(&there);
        is_over.recv_timeout(LIMIT).unwrap();
        drop(first);
        second.feeder().give(&Live::Quiet(true));
        assert!(matches!(told.recv_timeout(LIMIT), Ok(Live::Quiet(true))));
        assert!(!there.has_ended());
    }

    #[test]
    fn who_does_not_read_only_misses_pictures() {
        let source = LiveSource::new();
        let _other = send_live(source.clone(), || ()).unwrap();
        let (feeder, picture) = (source.feeder(), Arc::new(spook_media::Picture::black(1920, 1080)));
        // This would take 3 GB, or wait forever.
        (0..1000).for_each(|_| assert!(feeder.give(&Live::Picture(picture.clone()))));
        assert!(Arc::strong_count(&picture) < 10);
    }
}
