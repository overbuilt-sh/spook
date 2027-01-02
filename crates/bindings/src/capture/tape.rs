//! One recording: a thread that encodes what tracks give, and writes it as WebM.

use super::track::Track;
use spook_calls::painter::{self, Brush, Planes};
use spook_calls::sound::Speaker;
use spook_media::{Live, Moment, Picture, Taker, Writer};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How many pixels pictures have at most. This computer could not keep up with more.
const AREA: f64 = 1280.0 * 720.0;
/// The size of pictures if none came by the time that one is needed.
const NO_PICTURE: [u32; 2] = [640, 360];
/// How long everything waits for the first picture, which says how large they are.
const BEFORE_PICTURE: Duration = Duration::from_secs(1);
/// The least time between two pictures, of which there are 30 in a second.
const PAUSE: Duration = Duration::from_millis(29);
/// When the last picture comes again if there is no other.
const REPEAT: Duration = Duration::from_secs(1);
/// How often it looks by itself whether something is due.
const TICK: Duration = Duration::from_millis(100);
/// How long sound of one track waits for that of others, in moments.
const PATIENCE: u64 = 48 * 200;
/// What comes this much sooner than it should is left out.
const TOO_SOON: u64 = 48_000;
const PACKET: u64 = 960;
/// How many bytes may wait for the page. That is half an hour with what is usual.
const MOST: usize = 512 << 20;

/// What a page wants of it.
#[derive(Clone, Copy, Debug)]
pub struct Order {
    /// How many bits a second, of sound and of pictures.
    pub rates: [u32; 2],
    pub is_constant: bool,
    /// How often it passes on what there is, without being asked.
    pub slice: Option<Duration>,
    /// How long it is until there is a picture that needs no other, and how many
    /// others come before it.
    pub between_keys: (Duration, u32),
}

pub enum Told {
    /// The first of it is there.
    Started,
    Paused(bool),
    /// It ends because the stream has other tracks.
    Changed,
    /// What came since the last time, and when that began, in milliseconds.
    Data(Vec<u8>, f64),
    /// Nothing more comes, and maybe not because somebody wanted that.
    Over {
        has_failed: bool,
    },
}

type Tell = dyn Fn(Told) + Send;

enum Step {
    /// There is one to take.
    Picture,
    Sound(usize, Arc<[Moment]>),
    Pause(bool),
    Cut,
    /// Also says whether it ends because of other tracks.
    Stop(bool),
}

type Seen = Arc<Mutex<Option<Arc<Picture>>>>;

/// The page's side. The thread ends with it.
pub struct Tape {
    steps: Sender<(Instant, Step)>,
    _takers: Vec<Taker>,
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Tape {
    /// Records tracks from now on, of which one at most has pictures.
    pub fn start(tracks: &[Rc<Track>], order: Order, tell: Box<Tell>) -> Self {
        let (steps, coming) = channel();
        let seen = Seen::default();
        let (mut takers, mut voices, mut is_shown) = (Vec::new(), 0, None);
        let mut sources = Vec::new();
        for track in tracks {
            let Some(source) = track.source() else { continue };
            sources.push((source, track.has_ended.clone(), track.is_enabled.clone(), track.is_video, voices));
            if track.is_video {
                is_shown = Some(track.is_enabled.clone());
            } else {
                voices += 1;
            }
        }
        let (own, now) = (seen.clone(), Instant::now());
        let run = move || {
            let teller = Teller { tell, is_done: false };
            Head::new(now, order, is_shown, voices, own, teller).run(&coming);
        };
        // Without a thread, the page hears that it is over.
        drop(std::thread::Builder::new().name("recorder".to_owned()).spawn(run));
        for (source, has_ended, is_enabled, is_video, voice) in sources {
            let (steps, seen) = (steps.clone(), seen.clone());
            takers.push(source.take(move |live| {
                if has_ended.load(Ordering::Relaxed) {
                    return;
                }
                let step = match live {
                    // One that was not encoded yet makes place.
                    Live::Picture(picture) if is_video => match lock(&seen).replace(picture.clone()) {
                        None => Step::Picture,
                        Some(_) => return,
                    },
                    Live::Sound(sound) if !is_video => Step::Sound(
                        voice,
                        match is_enabled.load(Ordering::Relaxed) {
                            true => sound.clone(),
                            false => vec![[0.0; 2]; sound.len()].into(),
                        },
                    ),
                    _ => return,
                };
                _ = steps.send((Instant::now(), step));
            }));
        }
        Self { steps, _takers: takers }
    }

    fn step(&self, step: Step) {
        _ = self.steps.send((Instant::now(), step));
    }

    pub fn pause(&self, is_paused: bool) {
        self.step(Step::Pause(is_paused));
    }

    /// Passes on what there is.
    pub fn cut(&self) {
        self.step(Step::Cut);
    }

    /// Passes on the rest, and ends.
    pub fn stop(self, has_changed: bool) {
        self.step(Step::Stop(has_changed));
    }
}

/// Says that it is over in any case, even if the thread panics.
struct Teller {
    tell: Box<Tell>,
    is_done: bool,
}

impl Drop for Teller {
    fn drop(&mut self) {
        (self.tell)(Told::Over { has_failed: !self.is_done });
    }
}

/// The time of the recording, which stands still during pauses.
struct Clock {
    start: Instant,
    paused: Duration,
    since: Option<Instant>,
}

impl Clock {
    fn at(&self, now: Instant) -> Duration {
        let now = self.since.map_or(now, |since| since.min(now));
        now.saturating_duration_since(self.start).saturating_sub(self.paused)
    }

    fn pause(&mut self, now: Instant, is_paused: bool) {
        if is_paused {
            self.since.get_or_insert(now);
        } else if let Some(since) = self.since.take() {
            self.paused += now.saturating_duration_since(since);
        }
    }
}

/// Sound of all tracks together, as packets.
struct Mix {
    speaker: Speaker,
    /// What is not in packets yet, and how much was before.
    waiting: Vec<Moment>,
    done: u64,
    /// How far each track is.
    at: Vec<u64>,
    packets: u64,
}

impl Mix {
    fn new(speaker: Speaker, voices: usize) -> Self {
        Self { speaker, waiting: Vec::new(), done: 0, at: vec![0; voices], packets: 0 }
    }

    /// Takes sound that came at `now`, in moments.
    fn add(&mut self, voice: usize, sound: &[Moment], now: u64) {
        let length = sound.len() as u64;
        let at = &mut self.at[voice];
        if *at + length + PATIENCE < now {
            // Nothing came for a while.
            *at = now - length;
        }
        *at = (*at).max(self.done);
        if *at > now + TOO_SOON {
            return;
        }
        let from = (*at - self.done) as usize;
        *at += length;
        if self.waiting.len() < from + sound.len() {
            self.waiting.resize(from + sound.len(), [0.0; 2]);
        }
        for (sum, moment) in self.waiting[from..].iter_mut().zip(sound) {
            (sum[0], sum[1]) = (sum[0] + moment[0], sum[1] + moment[1]);
        }
    }

    /// The packets that are due, with their times in milliseconds.
    fn packets(&mut self, now: u64, is_last: bool) -> Vec<(u64, Vec<u8>)> {
        let all = self.at.iter().copied().min().unwrap_or(0);
        let due = match is_last {
            true => now.max(1).next_multiple_of(PACKET),
            false => all.max(now.saturating_sub(PATIENCE)),
        };
        let count = due.saturating_sub(self.done) as usize;
        if self.waiting.len() < count {
            self.waiting.resize(count, [0.0; 2]);
        }
        let ready: Vec<Moment> =
            self.waiting.drain(..count).map(|it| it.map(|it| it.clamp(-1.0, 1.0))).collect();
        self.done += count as u64;
        let packets = self.speaker.say(&ready).into_iter().map(|spoken| {
            self.packets += 1;
            ((self.packets - 1) * PACKET / 48, spoken.bytes)
        });
        packets.collect()
    }
}

/// Encodes pictures, one after the other.
struct Film {
    seen: Seen,
    is_enabled: Arc<AtomicBool>,
    brush: Option<([u32; 2], Box<dyn Brush>)>,
    /// The last one, and whether it is in the recording.
    last: Option<(Arc<Picture>, bool)>,
    /// When one was encoded.
    painted: Option<Duration>,
    each: Duration,
    /// The last one that needed no other, and how many came since.
    key: (Duration, u32),
    rate: u32,
    between_keys: (Duration, u32),
}

impl Film {
    /// Encodes the last picture if that is due, and says whether it needs no other.
    fn paint(&mut self, now: Duration, is_last: bool) -> Option<(bool, Vec<u8>)> {
        let (picture, is_known) = self.last.as_mut()?;
        let since = self.painted.map(|painted| now.saturating_sub(painted));
        let pause = if *is_known { REPEAT } else { PAUSE };
        if since.is_some_and(|since| since < pause && !(is_last && since > Duration::from_millis(1))) {
            return None;
        }
        *is_known = true;
        let size = [picture.width, picture.height].map(|side| side as u32);
        let to = painter::fit(size, 1.0, AREA);
        let picture = if !self.is_enabled.load(Ordering::Relaxed) {
            Arc::new(Picture::black(to[0] as usize, to[1] as usize))
        } else if size == to {
            picture.clone()
        } else {
            Arc::new(picture.scaled(to.map(|side| side as usize)))
        };
        let [y, u, v] = &picture.planes;
        // Everything that films gives this.
        if picture.halved != [true; 2] || u.stride != v.stride {
            return None;
        }
        if self.brush.as_ref().is_none_or(|it| it.0 != to) {
            self.brush = painter::vp8(to).map(|it| (to, it));
        }
        self.painted = Some(now);
        if let Some(since) = since {
            self.each = (self.each * 7 + since.clamp(PAUSE, REPEAT)) / 8;
        }
        let planes = Planes { size: to, planes: [&y.data, &u.data, &v.data], strides: [y.stride, u.stride] };
        let (time, count) = self.between_keys;
        let is_key = now.saturating_sub(self.key.0) >= time || self.key.1 >= count;
        let frames = (1.0 / self.each.as_secs_f64()).round().max(1.0) as u32;
        let (_, brush) = self.brush.as_mut()?;
        let painted = brush.paint(&planes, is_key, self.rate.max(30_000), frames)?;
        self.key = if painted.0 { (now, 1) } else { (self.key.0, self.key.1 + 1) };
        Some(painted)
    }
}

/// What does the work.
struct Head {
    clock: Clock,
    slice: Option<Duration>,
    film: Option<Film>,
    mix: Option<Mix>,
    /// `None` until it is known how large pictures are.
    writer: Option<Writer>,
    /// What is encoded and not written yet: the time in milliseconds, and the bytes.
    pictures: VecDeque<(u64, bool, Vec<u8>)>,
    packets: VecDeque<(u64, Vec<u8>)>,
    /// When what is not passed on yet began.
    began: Duration,
    has_started: bool,
    teller: Teller,
}

impl Head {
    fn new(
        start: Instant,
        order: Order,
        is_shown: Option<Arc<AtomicBool>>,
        voices: usize,
        seen: Seen,
        teller: Teller,
    ) -> Self {
        let film = is_shown.map(|is_enabled| Film {
            seen,
            is_enabled,
            brush: None,
            last: None,
            painted: None,
            each: Duration::from_millis(33),
            key: (Duration::ZERO, 0),
            rate: order.rates[1],
            between_keys: order.between_keys,
        });
        let speaker = (voices > 0).then(|| Speaker::for_files(order.rates[0], order.is_constant)).flatten();
        Self {
            clock: Clock { start, paused: Duration::ZERO, since: None },
            slice: order.slice,
            film,
            mix: speaker.map(|speaker| Mix::new(speaker, voices)),
            writer: None,
            pictures: VecDeque::new(),
            packets: VecDeque::new(),
            began: Duration::ZERO,
            has_started: false,
            teller,
        }
    }

    fn run(mut self, coming: &Receiver<(Instant, Step)>) {
        loop {
            let wait = self.slice.map_or(TICK, |slice| {
                let next = (self.began + slice).saturating_sub(self.clock.at(Instant::now()));
                next.clamp(Duration::from_millis(1), TICK)
            });
            let (now, step) = match coming.recv_timeout(wait) {
                Ok((now, step)) => (now, Some(step)),
                Err(RecvTimeoutError::Timeout) => (Instant::now(), None),
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let (is_last, is_cut) = (matches!(step, Some(Step::Stop(_))), matches!(step, Some(Step::Cut)));
            let changes = match step {
                Some(Step::Pause(is_paused)) => Some(Told::Paused(is_paused)),
                Some(Step::Stop(true)) => Some(Told::Changed),
                _ => None,
            };
            match step {
                Some(Step::Picture) => {
                    if let Some(film) = &mut self.film {
                        film.last = lock(&film.seen).take().map(|it| (it, false));
                    }
                }
                Some(Step::Sound(voice, sound)) => {
                    let at = moments(self.clock.at(now));
                    if let Some(mix) = self.mix.as_mut().filter(|_| self.clock.since.is_none()) {
                        mix.add(voice, &sound, at);
                    }
                }
                Some(Step::Pause(is_paused)) => self.clock.pause(now, is_paused),
                Some(Step::Cut | Step::Stop(_)) | None => {}
            }
            let at = self.clock.at(now);
            self.go_on(at, is_last);
            let is_late =
                self.writer.is_some() || now.saturating_duration_since(self.clock.start) > BEFORE_PICTURE;
            if !self.has_started && (is_late || is_last || changes.is_some()) {
                self.has_started = true;
                (self.teller.tell)(Told::Started);
            }
            if let Some(told) = changes {
                (self.teller.tell)(told);
            }
            let length = self.writer.as_ref().map_or(0, Writer::len);
            let is_due = self.slice.is_some_and(|slice| length > 0 && at >= self.began + slice);
            let is_full = length > MOST;
            if is_last || is_cut || is_due || is_full {
                self.pass_on(at);
            }
            if is_last || is_full {
                self.teller.is_done = is_last;
                return;
            }
        }
    }

    /// Encodes and writes what is due.
    fn go_on(&mut self, at: Duration, is_last: bool) {
        let is_running = self.clock.since.is_none() || is_last;
        if let Some((is_key, bytes)) =
            self.film.as_mut().filter(|_| is_running).and_then(|it| it.paint(at, is_last))
        {
            self.pictures.push_back((at.as_millis() as u64, is_key, bytes));
        }
        if let Some(mix) = &mut self.mix {
            self.packets.extend(mix.packets(moments(at), is_last));
        }
        let size = self.film.as_ref().map(|film| film.brush.as_ref().map(|it| it.0));
        let (waits, has_none) = (size == Some(None), self.pictures.is_empty() && self.packets.is_empty());
        if self.writer.is_none() && (waits || has_none) && at < BEFORE_PICTURE && !is_last {
            return;
        }
        let delay = self.mix.as_ref().map(|mix| mix.speaker.delay());
        let writer =
            self.writer.get_or_insert_with(|| Writer::new(size.map(|it| it.unwrap_or(NO_PICTURE)), delay));
        // Pictures wait until all sound before them is there.
        let heard = self.mix.as_ref().map_or(u64::MAX, |mix| mix.done / 48);
        loop {
            let sound = self.packets.front().map(|it| it.0);
            let is_next = |picture: u64| sound.map_or(is_last || heard >= picture, |sound| picture <= sound);
            if let Some((time, is_key, bytes)) = self.pictures.pop_front_if(|it| is_next(it.0)) {
                writer.add(true, time, is_key, &bytes);
            } else if let Some((time, bytes)) = self.packets.pop_front() {
                writer.add(false, time, true, &bytes);
            } else {
                return;
            }
        }
    }

    fn pass_on(&mut self, at: Duration) {
        let bytes = self.writer.as_mut().map(Writer::take).unwrap_or_default();
        let began = std::mem::replace(&mut self.began, at);
        (self.teller.tell)(Told::Data(bytes, began.as_secs_f64() * 1000.0));
    }
}

fn moments(time: Duration) -> u64 {
    time.as_micros() as u64 * 48 / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_of_several_tracks_stays_in_step() {
        let mut mix = Mix::new(Speaker::for_files(64_000, false).unwrap(), 2);
        mix.add(0, &[[0.5; 2]; 960], 960);
        mix.add(1, &[[0.25; 2]; 480], 960);
        // The second one is not that far, and gets some time.
        assert!(mix.packets(960, false).is_empty());
        assert_eq!((mix.done, mix.waiting.len(), mix.waiting[0]), (480, 480, [0.5; 2]));
        mix.add(1, &[[0.25; 2]; 480], 1000);
        assert_eq!(mix.waiting[0], [0.75; 2]);
        let packets = mix.packets(1000, false);
        assert_eq!((packets.len(), packets[0].0, mix.done), (1, 0, 960));
        // It went silent, and nobody waits for it forever.
        mix.add(0, &[[0.5; 2]; 9600], 10_560);
        assert_eq!(mix.packets(10_560, false).len(), 0);
        assert_eq!(mix.done, 960);
        assert_eq!(mix.packets(960 + PATIENCE + 1920, false).len(), 2);
        // What comes later belongs to when it came.
        mix.add(1, &[[0.25; 2]; 480], 48_000);
        assert_eq!(mix.at[1], 48_000);
        let rest = mix.packets(48_001, true);
        assert_eq!((rest.last().unwrap().0, mix.done), (1000, 48_960));
    }

    #[test]
    fn time_stands_still_during_pauses() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut clock = Clock { start, paused: Duration::ZERO, since: None };
        clock.pause(after(2), true);
        clock.pause(after(3), true);
        assert_eq!(clock.at(after(9)), Duration::from_secs(2));
        clock.pause(after(10), false);
        assert_eq!(clock.at(after(11)), Duration::from_secs(3));
    }
}
