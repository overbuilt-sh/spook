//! The pictures of one transceiver. Encoding and decoding take long, so each has a
//! thread of its own, and only packets are on that of the connections.

use super::line::Mouth;
use super::voice::{Tally, Wanted, lock};
use spook_calls::link::{Flow, Link};
use spook_calls::painter::{self, Make, Painter, Planes, Wishes};
use spook_calls::picture::{Frame, Joiner, Kind};
use spook_media::{Codec, Feeder, Live, LivePictures, Picture};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How many pictures may wait to be decoded.
const MAX_WAITING: usize = 30;
/// How long to wait for a new picture if the other side wants one that needs no
/// other. After that, the last one is sent again.
const GRACE: Duration = Duration::from_millis(100);

/// What went through a transceiver, for pictures.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub sent: Count,
    pub came: Count,
    /// How many were given up before they were whole.
    pub dropped: u64,
    /// How often a picture that needs no other was asked for, by the other side and
    /// by this one.
    pub asked: [u64; 2],
    /// How many pictures the camera gave, and how large.
    pub source: Count,
    /// How many bits a second may be used.
    pub target: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Count {
    pub all: u64,
    pub keys: u64,
    pub size: [u32; 2],
    /// How long it took, in seconds.
    pub time: f64,
    /// Those of the last second.
    recent: std::collections::VecDeque<Instant>,
}

impl Count {
    fn add(&mut self, size: [u32; 2], is_key: bool, took: Duration) {
        self.all += 1;
        self.keys += u64::from(is_key);
        self.size = size;
        self.time += took.as_secs_f64();
        let now = Instant::now();
        self.recent.push_back(now);
        while self.recent.front().is_some_and(|it| is_old(*it, now)) {
            self.recent.pop_front();
        }
    }

    /// How many there were in the last second.
    pub fn rate(&self) -> usize {
        let now = Instant::now();
        self.recent.iter().filter(|it| !is_old(**it, now)).count()
    }
}

fn is_old(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) > Duration::from_secs(1)
}

#[derive(Default)]
struct State {
    picture: Option<Arc<Picture>>,
    /// Since when a picture that needs no other is wanted.
    wants_key: Option<Instant>,
    wishes: Wishes,
    room: u64,
    /// Whether anybody can get pictures already.
    is_open: bool,
    is_over: bool,
    /// How many bits a second would be of use.
    wish: u64,
}

#[derive(Default)]
struct Desk {
    state: Mutex<State>,
    bell: Condvar,
}

impl Desk {
    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.state));
        self.bell.notify_one();
    }
}

/// Encodes what a track shows. Its thread ends with this.
pub struct Easel {
    desk: Arc<Desk>,
    pub kind: Kind,
}

impl Easel {
    pub fn new(key: u32, kind: Kind, mouth: Mouth, tally: Arc<Mutex<Tally>>) -> Self {
        let desk = Arc::new(Desk::default());
        let own = desk.clone();
        let run = move || paint(&own, key, kind, &mouth, &tally);
        // Without a thread, nothing is sent.
        drop(std::thread::Builder::new().name("picture".to_owned()).spawn(run));
        Self { desk, kind }
    }

    /// One that was not encoded yet makes place.
    pub fn show(&self, picture: Arc<Picture>) {
        self.desk.change(|state| state.picture = Some(picture));
    }

    pub fn set_wishes(&self, wishes: Wishes) {
        self.desk.change(|state| state.wishes = wishes);
    }

    fn set_room(&self, room: u64) {
        self.desk.change(|state| state.room = room);
    }

    fn open(&self) {
        self.desk.change(|state| state.is_open = true);
    }

    fn ask_for_key(&self) {
        self.desk.change(|state| _ = state.wants_key.get_or_insert_with(Instant::now));
    }
}

impl Drop for Easel {
    fn drop(&mut self) {
        self.desk.change(|state| state.is_over = true);
    }
}

/// Whether the system encodes H.264 for this process. Not every Mac does, and nobody
/// may be promised pictures that then never come.
#[cfg(target_os = "macos")]
pub fn has_h264() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // The sandbox of pages has neither what encodes it nor what decodes it live.
    *HAS.get_or_init(|| spook_media::has_live_h264() && spook_media::Press::new([320, 180]).is_some())
}

#[cfg(not(target_os = "macos"))]
pub fn has_h264() -> bool {
    false
}

/// What can be sent.
pub fn writes() -> &'static [Kind] {
    if has_h264() { &[Kind::Vp8, Kind::H264] } else { &[Kind::Vp8] }
}

fn brush(kind: Kind) -> Make {
    match kind {
        Kind::Vp8 => painter::vp8,
        #[cfg(target_os = "macos")]
        Kind::H264 => |size| Some(Box::new(Hardware(spook_media::Press::new(size)?))),
        #[cfg(not(target_os = "macos"))]
        Kind::H264 => |_| None,
    }
}

/// What the computer has for H.264.
#[cfg(target_os = "macos")]
struct Hardware(spook_media::Press);

#[cfg(target_os = "macos")]
impl painter::Brush for Hardware {
    fn paint(
        &mut self,
        picture: &Planes<'_>,
        is_key: bool,
        rate: u32,
        frames: u32,
    ) -> Option<(bool, Vec<u8>)> {
        self.0.press(picture.planes, picture.strides, is_key, [rate, frames])
    }
}

fn paint(desk: &Desk, key: u32, kind: Kind, mouth: &Mouth, tally: &Mutex<Tally>) {
    let mut painter = Painter::new(kind, brush(kind), Instant::now());
    let mut last: Option<Arc<Picture>> = None;
    loop {
        let (picture, is_key) = {
            let mut state = lock(&desk.state);
            loop {
                if state.is_over {
                    return;
                }
                painter.set(state.wishes, state.room);
                let late = state.wants_key.filter(|_| state.is_open && last.is_some()).map(|it| it + GRACE);
                let picture = if let Some(picture) = state.picture.take().filter(|_| state.is_open) {
                    let now = Instant::now();
                    if painter.is_early(now) {
                        last = Some(picture);
                        continue;
                    }
                    picture
                } else if let (Some(late), Some(last)) = (late, &last)
                    && late <= Instant::now()
                {
                    last.clone()
                } else {
                    state = match late {
                        None => desk.bell.wait(state).unwrap_or_else(PoisonError::into_inner),
                        Some(late) => {
                            let wait = late.saturating_duration_since(Instant::now());
                            desk.bell.wait_timeout(state, wait).unwrap_or_else(PoisonError::into_inner).0
                        }
                    };
                    continue;
                };
                break (picture, state.wants_key.take().is_some());
            }
        };
        let [y, u, v] = &picture.planes;
        // Everything that films gives this.
        if picture.halved == [true; 2] && u.stride == v.stride {
            let size = [picture.width, picture.height].map(|it| it as u32);
            let planes = Planes { size, planes: [&y.data, &u.data, &v.data], strides: [y.stride, u.stride] };
            let begins = Instant::now();
            let frame = painter.paint(&planes, is_key, begins);
            let mut tally = lock(tally);
            tally.seen.source.add(size, false, Duration::ZERO);
            if let Some(frame) = frame {
                tally.seen.sent.add(painter.size(), frame.is_key, begins.elapsed());
                drop(tally);
                mouth.show(key, frame);
            } else if is_key {
                lock(&desk.state).wants_key.get_or_insert(begins);
            }
            lock(&desk.state).wish = painter.wish();
        }
        last = Some(picture);
    }
}

/// Decodes what comes. Its thread ends with this.
struct Viewer(SyncSender<Frame>);

impl Viewer {
    fn new(key: u32, mouth: Mouth, ear: Arc<Mutex<Option<Feeder>>>, tally: Arc<Mutex<Tally>>) -> Self {
        let (frames, coming) = sync_channel(MAX_WAITING);
        let run = move || view(&coming, key, &mouth, &ear, &tally);
        // Without a thread, nothing is seen.
        drop(std::thread::Builder::new().name("picture".to_owned()).spawn(run));
        Self(frames)
    }
}

fn view(
    coming: &Receiver<Frame>,
    key: u32,
    mouth: &Mouth,
    ear: &Mutex<Option<Feeder>>,
    tally: &Mutex<Tally>,
) {
    let mut decoder: Option<(Kind, LivePictures)> = None;
    let mut waits_for_key = true;
    while let Ok(frame) = coming.recv() {
        if waits_for_key && !frame.is_key {
            continue;
        }
        // Nobody looks anymore, so the next one may be far away.
        if lock(ear).as_ref().is_none_or(|it| !it.is_wanted()) {
            waits_for_key = true;
            continue;
        }
        if decoder.as_ref().is_none_or(|it| it.0 != frame.kind) {
            let codec = match frame.kind {
                Kind::Vp8 => Codec::Vp8,
                Kind::H264 => Codec::H264,
            };
            decoder = LivePictures::new(codec).ok().map(|it| (frame.kind, it));
        }
        let Some((_, pictures)) = &mut decoder else { continue };
        let begins = Instant::now();
        match pictures.decode(&frame.bytes) {
            Ok(pictures) => {
                waits_for_key = false;
                for picture in pictures {
                    let size = [picture.width, picture.height].map(|it| it as u32);
                    lock(tally).seen.came.add(size, frame.is_key, begins.elapsed());
                    if let Some(ear) = &*lock(ear) {
                        ear.give(&Live::Picture(picture));
                    }
                }
            }
            Err(_) => {
                (decoder, waits_for_key) = (None, true);
                mouth.tear(key);
            }
        }
    }
}

/// The part that is on the thread of the connections.
pub struct Sight {
    wanted: Wanted,
    ear: Arc<Mutex<Option<Feeder>>>,
    /// What comes, and the source that it comes from.
    joiner: Option<(u32, Joiner)>,
    viewer: Option<Viewer>,
}

impl Sight {
    /// Goes on with what was there before.
    pub fn new(mut wanted: Wanted, before: Option<Self>, is_open: bool) -> Self {
        let ear = wanted.ear.take();
        if let Some(easel) = wanted.easel.as_ref().filter(|_| is_open) {
            easel.open();
        }
        let Some(before) = before.filter(|_| wanted.flow.receives) else {
            return Self { wanted, ear: Arc::new(Mutex::new(ear)), joiner: None, viewer: None };
        };
        *lock(&before.ear) = ear;
        Self { wanted, ..before }
    }

    pub const fn key(&self) -> u32 {
        self.wanted.key
    }

    pub const fn flow(&self) -> &Flow {
        &self.wanted.flow
    }

    /// Both sides can be trusted now.
    pub fn open(&self) {
        if let Some(easel) = &self.wanted.easel {
            easel.open();
        }
    }

    pub const fn is_sending(&self) -> bool {
        self.wanted.easel.is_some() && self.wanted.flow.sends.is_some()
    }

    /// How many bits a second would be of use.
    pub fn wish(&self) -> u64 {
        self.wanted.easel.as_ref().filter(|_| self.is_sending()).map_or(0, |it| lock(&it.desk.state).wish)
    }

    pub fn set_room(&self, room: u64) {
        if let Some(easel) = &self.wanted.easel {
            easel.set_room(room);
            lock(&self.wanted.tally).seen.target = room;
        }
    }

    /// The other side wants a picture that needs no other.
    pub fn is_asked(&self) {
        lock(&self.wanted.tally).seen.asked[0] += 1;
        if let Some(easel) = &self.wanted.easel {
            easel.ask_for_key();
        }
    }

    pub fn show(&self, link: &mut Link, frame: &Frame, now: Instant) {
        let count = link.show(&self.wanted.flow.mid, frame, now);
        if count > 0 {
            let mut tally = lock(&self.wanted.tally);
            tally.sent += count as u64;
            tally.bytes_sent += frame.bytes.len() as u64;
        }
    }

    /// Takes a packet, and returns whether it is the first one.
    pub fn came(
        &mut self,
        now: Instant,
        [source, number, time]: [u64; 3],
        kind: Kind,
        is_last: bool,
        bytes: Vec<u8>,
    ) -> bool {
        let source = source as u32;
        lock(&self.wanted.tally).count(now, [source.into(), number, time], None, bytes.len(), 90_000.0);
        let is_first = self.joiner.is_none();
        if self.joiner.as_ref().is_none_or(|it| it.0 != source) {
            self.joiner = Some((source, Joiner::default()));
        }
        if let Some((_, joiner)) = &mut self.joiner {
            joiner.came(kind, number, time, is_last, bytes);
        }
        is_first
    }

    /// Something could not be decoded.
    pub fn tear(&mut self) {
        if let Some((_, joiner)) = &mut self.joiner {
            joiner.start_again();
        }
    }

    /// Passes on what is whole by now. Returns when to do this again, and whether the
    /// connection has something to send.
    pub fn play(&mut self, link: &mut Link, now: Instant) -> (Option<Instant>, bool) {
        let Some((_, joiner)) = &mut self.joiner else { return (None, false) };
        for frame in joiner.take(now) {
            let viewer = self.viewer.get_or_insert_with(|| {
                let Wanted { key, mouth, tally, .. } = &self.wanted;
                Viewer::new(*key, mouth.clone(), self.ear.clone(), tally.clone())
            });
            if let Err(TrySendError::Full(_)) = viewer.0.try_send(frame) {
                // This computer is too slow, so some have to be left out.
                joiner.start_again();
            }
        }
        let asks = joiner.has_to_ask(now);
        let mut tally = lock(&self.wanted.tally);
        tally.seen.dropped = joiner.dropped;
        if asks {
            tally.seen.asked[1] += 1;
            link.ask_for_key(&self.wanted.flow.mid);
        }
        (joiner.due(), asks)
    }
}
