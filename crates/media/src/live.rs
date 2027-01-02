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

    /// Another one for the same source.
    fn again(&self) -> Self {
        Self { source: self.source.clone(), pause: Duration::ZERO, next: Mutex::default() }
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

/// A page that waits for the user to choose something of the screen for it.
pub struct Sharing {
    pub source: Arc<LiveSource>,
    /// Says what it became once that is open.
    pub answer: Box<dyn FnOnce(Result<Shared, Unshared>) + Send>,
}

/// What the user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shared {
    /// A single window, and not all of a screen.
    pub is_window: bool,
    /// That of its pictures, which stays.
    pub size: [u32; 2],
}

/// Why nothing is shared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unshared {
    /// The user does not want to, or was not asked.
    Refused,
    /// This system has nothing for it.
    Impossible,
    Failed(String),
}

/// Makes the pictures of a source smaller and fewer.
pub struct Squeezer {
    to: Arc<Mutex<Squeezed>>,
}

struct Squeezed {
    size: [u32; 2],
    feeder: Feeder,
    last: Option<Arc<Picture>>,
}

impl Squeezer {
    /// Also gives the source with what comes out, which keeps the other one.
    pub fn new(from: Arc<LiveSource>, size: [u32; 2], rate: f64) -> (Self, Arc<LiveSource>) {
        let source = LiveSource::new();
        let to = Squeezed { size, feeder: source.feeder().at_most(rate), last: None };
        let to = Arc::new(Mutex::new(to));
        let own = to.clone();
        let taker = from.take(move |live| match live {
            Live::Picture(picture) => {
                let mut to = lock(&own);
                to.last = Some(picture.clone());
                to.give();
            }
            other => {
                let feeder = lock(&own).feeder.again();
                feeder.give(other);
            }
        });
        source.keep((taker, from));
        (Self { to }, source)
    }

    pub fn set(&self, size: [u32; 2], rate: f64) {
        let mut to = lock(&self.to);
        to.size = size;
        to.feeder = to.feeder.again().at_most(rate);
        to.give();
    }
}

impl Squeezed {
    fn give(&mut self) {
        let Some(picture) = &self.last else { return };
        if self.feeder.is_early(Instant::now()) {
            return;
        }
        let size = self.size.map(|side| side as usize);
        let picture = match [picture.width, picture.height] == size {
            true => picture.clone(),
            false => Arc::new(picture.scaled(size)),
        };
        if let Some(source) = self.feeder.source.upgrade() {
            source.give(&Live::Picture(picture));
        }
    }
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

    #[test]
    fn pictures_get_as_small_as_wanted() {
        let source = LiveSource::new();
        let feeder = source.feeder();
        let (squeezer, out) = Squeezer::new(source, [40, 30], 1000.0);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let own = seen.clone();
        let _taker = out.take(move |live| match live {
            Live::Picture(picture) => lock(&own).push([picture.width, picture.height]),
            Live::End => lock(&own).push([0, 0]),
            _ => {}
        });
        let picture = Live::Picture(Arc::new(Picture::black(80, 60)));
        feeder.give(&picture);
        // What there is already comes again.
        squeezer.set([15, 11], 0.001);
        feeder.give(&picture);
        squeezer.set([80, 60], 30.0);
        feeder.give(&Live::End);
        assert_eq!(*lock(&seen), [[40, 30], [15, 11], [80, 60], [0, 0]]);
        assert!(!feeder.is_wanted() && out.has_ended());

        // Nobody wants the first if nobody wants the second.
        let source = LiveSource::new();
        let feeder = source.feeder();
        let (_squeezer, out) = Squeezer::new(source, [40, 30], 30.0);
        assert!(feeder.is_wanted());
        drop(out);
        assert!(!feeder.is_wanted());
    }
}
