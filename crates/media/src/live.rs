//! Pictures and sound that come as they happen, from cameras, microphones and
//! other people, and the devices that they come from.

use crate::resample::Moment;
use crate::{Picture, lock};
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// What a source gives.
#[derive(Clone, Debug)]
pub enum Live {
    Picture(Arc<Picture>),
    /// [`RATE`](crate::RATE) moments a second.
    Sound(Arc<[Moment]>),
    /// Nothing comes for now, or something does again.
    Quiet(bool),
    /// Nothing will come anymore.
    End,
}

type Take = dyn Fn(&Live) + Send + Sync;

/// Where live pictures or sound come from. The device behind it is open for as
/// long as somebody has this.
#[derive(Default)]
pub struct LiveSource(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    takers: Vec<Weak<Take>>,
    /// Whoever comes later sees something at once.
    picture: Option<Arc<Picture>>,
    has_ended: bool,
    device: Option<Box<dyn Any + Send>>,
}

/// Somebody who takes what a source gives, until this is dropped.
pub struct Taker {
    _take: Arc<Take>,
}

impl LiveSource {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Calls `take` with all that comes from now on, on any thread. It must not
    /// keep that thread for long.
    pub fn take(&self, take: impl Fn(&Live) + Send + Sync + 'static) -> Taker {
        let take: Arc<Take> = Arc::new(take);
        let mut inner = lock(&self.0);
        inner.takers.push(Arc::downgrade(&take));
        let picture = inner.picture.clone();
        let has_ended = inner.has_ended;
        drop(inner);
        if let Some(picture) = picture {
            take(&Live::Picture(picture));
        }
        if has_ended {
            take(&Live::End);
        }
        Taker { _take: take }
    }

    /// The end for whoever fills it.
    pub fn feeder(self: &Arc<Self>) -> Feeder {
        Feeder { source: Arc::downgrade(self), pause: Duration::ZERO, next: Mutex::default() }
    }

    /// Drops `device` with the source, or once another one takes its place.
    pub fn keep(&self, device: impl Any + Send) {
        let before = {
            let mut inner = lock(&self.0);
            // It may have ended while the device was opened.
            if inner.has_ended {
                Some(Box::new(device) as Box<_>)
            } else {
                inner.device.replace(Box::new(device))
            }
        };
        drop(before);
    }

    pub fn has_ended(&self) -> bool {
        lock(&self.0).has_ended
    }

    fn give(&self, live: &Live) {
        let mut inner = lock(&self.0);
        if inner.has_ended {
            return;
        }
        let mut device = None;
        match live {
            Live::Picture(picture) => inner.picture = Some(picture.clone()),
            Live::End => {
                (inner.has_ended, inner.picture) = (true, None);
                device = inner.device.take();
            }
            Live::Sound(_) | Live::Quiet(_) => {}
        }
        inner.takers.retain(|taker| taker.strong_count() > 0);
        let takers: Vec<_> = inner.takers.iter().filter_map(Weak::upgrade).collect();
        // They may do something with the source, such as dropping it.
        drop(inner);
        takers.iter().for_each(|take| take(live));
        drop(device);
    }
}

/// Fills a source, as long as anybody wants that.
pub struct Feeder {
    source: Weak<LiveSource>,
    /// The least time between two pictures.
    pause: Duration,
    next: Mutex<Option<Instant>>,
}

impl Feeder {
    /// Leaves pictures out so that there are at most this many in a second.
    pub fn at_most(self, rate: f64) -> Self {
        let pause = Duration::try_from_secs_f64(1.0 / rate).unwrap_or_default();
        Self { pause, ..self }
    }

    pub fn is_wanted(&self) -> bool {
        self.source.upgrade().is_some_and(|source| !source.has_ended())
    }

    /// Returns whether anybody still wants more.
    pub fn give(&self, live: &Live) -> bool {
        let Some(source) = self.source.upgrade() else { return false };
        if !(matches!(live, Live::Picture(_)) && self.is_early(Instant::now())) {
            source.give(live);
        }
        !source.has_ended()
    }

    fn is_early(&self, now: Instant) -> bool {
        let mut next = lock(&self.next);
        // Cameras are not exact.
        let is_early = next.is_some_and(|next| now + self.pause / 8 < next);
        if !is_early {
            let due = next.filter(|next| now < *next + self.pause).unwrap_or(now);
            *next = Some(due + self.pause);
        }
        is_early
    }
}

/// A camera or microphone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    /// What the system calls it. Pages must not know this.
    pub id: String,
    /// Those that are built into the same thing have the same, if that is known.
    pub group: String,
    pub name: String,
    pub is_default: bool,
    pub kind: DeviceKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DeviceKind {
    Camera {
        modes: Vec<Mode>,
        /// Which way it looks.
        facing: Option<Facing>,
    },
    Microphone {
        rate: u32,
        channels: u32,
        /// Whether it can be opened without echo and noise.
        can_clean: bool,
    },
    Speaker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Facing {
    User,
    Environment,
}

/// A size of the pictures of a camera, and how many come in a second at most.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mode {
    pub size: [u32; 2],
    pub rate: f64,
}

/// A page that waits for a camera or microphone that it may use.
pub struct Opening {
    /// As the system calls it.
    pub device: String,
    /// `None` for microphones. The rate may be lower than that of the camera.
    pub mode: Option<Mode>,
    /// Without what the loudspeakers play, and without noise.
    pub is_clean: bool,
    pub source: Arc<LiveSource>,
    /// Says how the system calls it for the user once it is open, or why it is not.
    pub answer: Box<dyn FnOnce(Result<String, String>) + Send>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Card(Arc<AtomicUsize>);

    impl Drop for Card {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn devices_close_with_the_last_who_has_the_source() {
        let (closed, heard) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let source = LiveSource::new();
        let feeder = source.feeder();
        source.keep(Card(closed.clone()));
        let count = heard.clone();
        let taker = source.take(move |_| _ = count.fetch_add(1, Ordering::Relaxed));
        assert!(feeder.give(&Live::Picture(Arc::default())));
        drop(taker);
        assert!(feeder.give(&Live::Picture(Arc::default())));
        assert_eq!(heard.load(Ordering::Relaxed), 1);
        // Another one sees the last picture at once.
        let count = heard.clone();
        let taker = source.take(move |_| _ = count.fetch_add(1, Ordering::Relaxed));
        assert_eq!(heard.load(Ordering::Relaxed), 2);
        let other = source.clone();
        drop(source);
        assert!(feeder.is_wanted() && closed.load(Ordering::Relaxed) == 0);
        drop(other);
        assert!(!feeder.give(&Live::End) && closed.load(Ordering::Relaxed) == 1);
        drop(taker);
    }

    #[test]
    fn the_end_closes_them_too() {
        let closed = Arc::new(AtomicUsize::new(0));
        let source = LiveSource::new();
        source.keep(Card(closed.clone()));
        assert!(!source.feeder().give(&Live::End));
        assert_eq!(closed.load(Ordering::Relaxed), 1);
        source.keep(Card(closed.clone()));
        assert_eq!(closed.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn pictures_are_left_out_to_keep_to_a_rate() {
        let source = LiveSource::new();
        let feeder = source.feeder().at_most(15.0);
        let start = Instant::now();
        let shown = (0..60).filter(|at| !feeder.is_early(start + Duration::from_millis(at * 1000 / 30)));
        assert_eq!(shown.count(), 30);
    }
}
