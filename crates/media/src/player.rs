//! Plays what it is given. One thread reads files and decodes sound, and
//! another one decodes pictures. Whoever has the player only gives orders.

use crate::buffer::{Buffer, Range};
use crate::clock::{Clock, RATE, Sound};
use crate::codec::{Pictures, Sounds, pictures, sounds};
use crate::resample::{Moment, Resampler, to_two};
use crate::webm::{Event, Reader};
use crate::{Broken, Coded, Look, Nanos, Picture, SECOND, Track, Use, lock};
use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::Builder;
use std::time::{Duration, Instant};

/// How many pictures wait to be shown.
const PICTURES: usize = 4;
/// How much sound waits to be heard. The sound card must never run out.
const SOUND: Duration = Duration::from_millis(200);
/// How often more sound is made.
const REFILL: Duration = Duration::from_millis(50);
/// How much has to be there to say that it will play to the end.
const ENOUGH: Nanos = 3 * SECOND;
/// Sound that is off by less stays where it is.
const TOLERANCE: Nanos = SECOND / 20;
/// Sound is counted in whole moments, so it may end this much before the film.
const ROUNDING: Nanos = SECOND / 1000;
/// How long pictures that come too late are left out before one is shown.
const PATIENCE: Nanos = SECOND / 2;
/// How often it tells that it still plays.
const TIME: Duration = Duration::from_millis(250);
/// How long a single step of a decoder may take.
const LONGEST: Duration = Duration::from_secs(5);
/// How many bytes the frames of a film may take. Files are far smaller, unless
/// they were made to have as many frames as possible.
const MOST: usize = 600 << 20;
/// Threads with nothing to do look around after this.
const IDLE: Duration = Duration::from_secs(60);

/// How much a player may be asked to do.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The slowest and the fastest that films can play.
    pub rates: [f64; 2],
}

impl Default for Limits {
    fn default() -> Self {
        Self { rates: [1.0 / 16.0, 16.0] }
    }
}

/// How much is there: <https://html.spec.whatwg.org/multipage/media.html#ready-states>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ready {
    #[default]
    Nothing,
    Metadata,
    Current,
    Future,
    Enough,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// It is something else, or nothing in it can be played.
    Unsupported(Broken),
    /// It started well.
    Decode(Broken),
}

/// What happens to a player.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// It is known what there is.
    Started {
        /// The size of the pictures, if there are any.
        size: Option<[u32; 2]>,
        has_sound: bool,
    },
    /// How long it is, or `None` if nobody knows.
    Duration(Option<Nanos>),
    Ready(Ready),
    /// All of what was given for a source is read.
    Read(usize, Result<(), Broken>),
    /// There is something else to show, or it began or stopped to play.
    Picture,
    Seeked,
    /// It plays, and some time passed.
    Time,
    Ended,
    Failed(Failure),
}

/// Told on any thread. It must not call the player.
pub type Tell = Arc<dyn Fn(News) + Send + Sync>;

enum Input {
    Bytes(usize, Vec<u8>),
    /// Forgets what was not complete.
    Reset(usize),
    /// Nothing more comes.
    End,
}

/// A track that plays.
struct Lane {
    source: usize,
    track: Arc<Track>,
    buffer: Buffer,
}

impl Lane {
    /// Until when it can play from some time on.
    fn until(&self, time: Nanos, is_complete: bool, is_file: bool) -> Option<Nanos> {
        let ranges = self.buffer.ranges();
        let end = self.buffer.end();
        if is_complete && time >= end && !ranges.is_empty() {
            return Some(Nanos::MAX);
        }
        let first = ranges.first().filter(|[start, _]| is_file && time < *start);
        let [_, until] = self.buffer.range_at(time).or(first.copied())?;
        Some(if is_complete && until == end { Nanos::MAX } else { until })
    }
}

#[derive(Default)]
struct State {
    is_gone: bool,
    /// Counts what threads have to look at.
    version: u64,
    inbox: VecDeque<Input>,
    pictures: Option<Lane>,
    sound: Option<Lane>,
    has_started: bool,
    /// Whether everything is from one file, and not from scripts.
    is_file: bool,
    is_complete: bool,
    duration: Option<Nanos>,
    is_playing: bool,
    rate: f64,
    is_audible: bool,
    is_watched: bool,
    /// Counts jumps to other places.
    jumps: u64,
    seeking: Option<Nanos>,
    /// Whether there is a picture for where it is since the last jump.
    has_picture: bool,
    /// Whether there ever was one.
    had_picture: bool,
    ready: Ready,
    is_running: bool,
    has_ended: bool,
    has_failed: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    clock: Arc<Clock>,
    shown: Mutex<Shown>,
    tell: Tell,
}

/// What there is to see.
#[derive(Default)]
struct Shown {
    now: Option<Arc<Picture>>,
    later: VecDeque<(Nanos, Arc<Picture>)>,
    total: u64,
    dropped: u64,
}

impl Shown {
    /// Shows what is due. Returns whether something was.
    fn advance(&mut self, time: Nanos) -> bool {
        let mut due = 0;
        while self.later.front().is_some_and(|(at, _)| *at <= time) {
            self.now = self.later.pop_front().map(|(_, picture)| picture);
            due += 1;
        }
        self.dropped += u64::saturating_sub(due, 1);
        due > 0
    }
}

impl Shared {
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = lock(&self.state);
        let result = change(&mut state);
        state.version += 1;
        self.changed.notify_all();
        result
    }

    /// Waits until something changed since `version`.
    fn wait(&self, version: u64, longest: Duration) {
        let state = lock(&self.state);
        let same = |state: &mut State| state.version == version && !state.is_gone;
        drop(self.changed.wait_timeout_while(state, longest, same).unwrap_or_else(PoisonError::into_inner));
    }

    fn fail(&self, failure: Failure) {
        let is_new = self.change(|state| !std::mem::replace(&mut state.has_failed, true));
        self.clock.run(false, Instant::now());
        if is_new {
            (self.tell)(News::Failed(failure));
        }
    }
}

/// Runs something that strangers have an influence on. Whatever takes this long
/// would only get slower.
fn guard<T>(run: impl FnOnce() -> Result<T, Broken>) -> Result<T, Broken> {
    let start = Instant::now();
    let result = catch_unwind(AssertUnwindSafe(run)).unwrap_or(Err(Broken("the decoder gave up")));
    if start.elapsed() > LONGEST { Err(Broken("it takes too long to decode")) } else { result }
}

/// Plays one film or sound. Dropping it ends its threads.
pub struct Player {
    shared: Arc<Shared>,
    limits: Limits,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.change(|state| state.is_gone = true);
        self.shared.clock.run(false, Instant::now());
    }
}

impl Player {
    /// `is_file` tells whether all of it comes from one file, from the start.
    pub fn new(is_file: bool, tell: Tell) -> std::io::Result<Self> {
        let state = State { is_file, rate: 1.0, is_watched: true, ..State::default() };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            changed: Condvar::new(),
            clock: Arc::default(),
            shown: Mutex::default(),
            tell,
        });
        let main = Main {
            shared: shared.clone(),
            readers: HashMap::new(),
            decoder: None,
            told_time: Instant::now(),
        };
        Builder::new().name("media".to_owned()).spawn(move || main.run())?;
        Ok(Self { shared, limits: Limits::default() })
    }

    /// Adds bytes for a source. A file only has source 0.
    pub fn append(&self, source: usize, bytes: Vec<u8>) {
        self.shared.change(|state| state.inbox.push_back(Input::Bytes(source, bytes)));
    }

    /// What comes next for a source starts anew.
    pub fn reset(&self, source: usize) {
        self.shared.change(|state| state.inbox.push_back(Input::Reset(source)));
    }

    /// Nothing more comes.
    pub fn finish(&self) {
        self.shared.change(|state| state.inbox.push_back(Input::End));
    }

    pub fn play(&self) {
        self.shared.change(|state| state.is_playing = true);
    }

    pub fn pause(&self) {
        self.shared.clock.run(false, Instant::now());
        self.shared.change(|state| state.is_playing = false);
    }

    /// Goes to another time. [`News::Seeked`] tells when that is there.
    pub fn seek(&self, to: Nanos) {
        self.shared.change(|state| {
            state.jumps += 1;
            (state.seeking, state.has_picture, state.has_ended) = (Some(to), false, false);
            self.shared.clock.run(false, Instant::now());
            self.shared.clock.jump(to);
            // Nothing from elsewhere shows until there is a picture for here.
            lock(&self.shared.shown).later.clear();
        });
    }

    pub fn set_rate(&self, rate: f64) {
        let rate = rate.clamp(self.limits.rates[0], self.limits.rates[1]);
        self.shared.change(|state| state.rate = rate);
        self.shared.clock.set_rate(rate, Instant::now());
    }

    /// From 0 to 1.
    pub fn set_volume(&self, volume: f32) {
        self.shared.clock.set_volume(volume);
    }

    /// Whether anyone takes its sound. Otherwise none is decoded.
    pub fn set_audible(&self, is_audible: bool) {
        self.shared.change(|state| state.is_audible = is_audible);
    }

    /// Whether anyone can see it. Otherwise no pictures are decoded.
    pub fn set_watched(&self, is_watched: bool) {
        self.shared.change(|state| state.is_watched = is_watched);
    }

    pub fn position(&self) -> Nanos {
        self.shared.clock.now(Instant::now()).max(0)
    }

    /// What can play.
    pub fn buffered(&self) -> Vec<Range> {
        let state = lock(&self.shared.state);
        let lanes = [&state.pictures, &state.sound].into_iter().flatten();
        let ends = lanes.clone().map(|lane| lane.buffer.end()).max().unwrap_or(0);
        let ranges = lanes.map(|lane| {
            let mut ranges = lane.buffer.ranges().to_vec();
            if let Some(last) = ranges.last_mut().filter(|_| state.is_complete) {
                // What ends early does not keep the rest from playing.
                last[1] = ends;
            }
            if let Some(first) = ranges.first_mut().filter(|first| state.is_file && first[0] < SECOND) {
                first[0] = 0;
            }
            ranges
        });
        ranges.reduce(|a, b| both(&a, &b)).unwrap_or_default()
    }

    /// How many bytes it keeps.
    pub fn bytes(&self) -> usize {
        let state = lock(&self.shared.state);
        let waiting = state.inbox.iter().map(|input| match input {
            Input::Bytes(_, bytes) => bytes.len(),
            _ => 0,
        });
        let lanes = [&state.pictures, &state.sound].into_iter().flatten();
        lanes.map(|lane| lane.buffer.bytes()).chain(waiting).sum()
    }

    pub fn screen(&self) -> Screen {
        Screen(self.shared.clone())
    }

    pub fn sound(&self) -> Sound {
        Sound(self.shared.clock.clone())
    }
}

/// The times that are in both.
fn both(a: &[Range], b: &[Range]) -> Vec<Range> {
    let (mut a, mut b) = (a.iter().peekable(), b.iter().peekable());
    let mut out = Vec::new();
    while let (Some(first), Some(second)) = (a.peek(), b.peek()) {
        let range = [first[0].max(second[0]), first[1].min(second[1])];
        if range[0] < range[1] {
            out.push(range);
        }
        if first[1] < second[1] {
            a.next()
        } else {
            b.next()
        };
    }
    out
}

/// The pictures of a player, for whoever draws them on any thread.
#[derive(Clone)]
pub struct Screen(Arc<Shared>);

impl Screen {
    /// What is to be seen at some moment, which must not be long ago or far away.
    pub fn picture(&self, when: Instant) -> Option<Arc<Picture>> {
        let time = self.0.clock.now(when);
        let mut shown = lock(&self.0.shown);
        let (has_changed, picture) = (shown.advance(time), shown.now.clone());
        drop(shown);
        if has_changed {
            // There is room for more.
            self.0.change(|_| ());
        }
        picture
    }

    /// When there will be another picture, if it plays.
    pub fn next(&self, now: Instant) -> Option<Instant> {
        let next = lock(&self.0.shown).later.front().map(|(time, _)| *time);
        match next {
            Some(time) => self.0.clock.when(time, now),
            None => self.0.clock.when(self.0.clock.now(now), now).map(|now| now + Duration::from_millis(10)),
        }
    }

    /// How many pictures there were, and how many of them were not shown as they
    /// came too late.
    pub fn counts(&self) -> [u64; 2] {
        let shown = lock(&self.0.shown);
        [shown.total, shown.dropped]
    }

    /// Tells players apart.
    pub fn id(&self) -> usize {
        Arc::as_ptr(&self.0).addr()
    }

    /// Whether the player is gone.
    pub fn is_over(&self) -> bool {
        lock(&self.0.state).is_gone
    }
}

impl PartialEq for Screen {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

/// The thread that reads and decodes sound, and that knows how it goes.
struct Main {
    shared: Arc<Shared>,
    readers: HashMap<usize, Reader>,
    decoder: Option<Hearing>,
    told_time: Instant,
}

/// Sound that is decoded from some place on.
struct Hearing {
    jumps: u64,
    rate: f64,
    track: Arc<Track>,
    decoder: Box<dyn Sounds>,
    resampler: Resampler,
    /// What was decoded last: its place in the order, and its time.
    last: Option<(Nanos, Nanos)>,
    /// From where on it is to be heard.
    from: Nanos,
    /// Until where there is sound.
    until: Nanos,
}

impl Main {
    fn run(mut self) {
        loop {
            let (version, input) = {
                let mut state = lock(&self.shared.state);
                if state.is_gone {
                    return;
                }
                (state.version, state.inbox.pop_front())
            };
            let is_busy = input.is_some();
            if let Some(input) = input {
                self.take(input);
            }
            if let Err(error) = self.hear() {
                self.shared.fail(Failure::Decode(error));
            }
            let longest = self.look();
            if !is_busy {
                self.shared.wait(version, longest);
            }
        }
    }

    fn take(&mut self, input: Input) {
        let source = match &input {
            Input::Bytes(source, _) | Input::Reset(source) => *source,
            Input::End => {
                let sources: Vec<_> = self.readers.keys().copied().collect();
                for source in sources {
                    let mut events = Vec::new();
                    self.readers.entry(source).or_default().finish(&mut |event| events.push(event));
                    self.apply(source, events);
                }
                let has_started = self.shared.change(|state| {
                    state.is_complete = true;
                    state.has_started
                });
                if !has_started {
                    self.shared.fail(Failure::Unsupported(Broken("nothing in it can be played")));
                }
                return;
            }
        };
        let reader = self.readers.entry(source).or_default();
        let mut events = Vec::new();
        let result = guard(|| match &input {
            Input::Bytes(_, bytes) => reader.push(bytes, &mut |event| events.push(event)),
            _ => {
                reader.finish(&mut |event| events.push(event));
                Ok(())
            }
        });
        let had_started = lock(&self.shared.state).has_started;
        self.apply(source, events);
        if matches!(input, Input::Reset(_)) {
            return;
        }
        (self.shared.tell)(News::Read(source, result));
        if let Err(error) = result {
            self.shared.fail(if had_started { Failure::Decode(error) } else { Failure::Unsupported(error) });
        }
    }

    fn apply(&self, source: usize, events: Vec<Event>) {
        if events.is_empty() {
            return;
        }
        let mut news = Vec::new();
        let mut needs_pictures = false;
        let (mut unknown, mut bytes) = (None, 0);
        self.shared.change(|state| {
            for event in events {
                match event {
                    Event::Start(start) => {
                        for track in &start.tracks {
                            let (lane, is_known) = match track.kind {
                                Use::Pictures(_) => (&mut state.pictures, pictures(track).map(|_| ())),
                                Use::Sound { .. } => (&mut state.sound, guard(|| sounds(track)).map(|_| ())),
                                Use::Other => continue,
                            };
                            match (lane, is_known) {
                                (_, Err(why)) => unknown = Some(why),
                                (lane @ None, _) => {
                                    let buffer = Buffer::default();
                                    *lane = Some(Lane { source, track: track.clone(), buffer });
                                }
                                (Some(lane), _)
                                    if lane.source == source && !start.tracks.contains(&lane.track) =>
                                {
                                    lane.track = track.clone();
                                }
                                _ => {}
                            }
                        }
                        if state.has_started || state.pictures.is_none() && state.sound.is_none() {
                            continue;
                        }
                        state.has_started = true;
                        state.duration = start.duration;
                        let look = state.pictures.as_ref().map(|lane| match lane.track.kind {
                            Use::Pictures(Look { shown, .. }) => shown,
                            _ => [0; 2],
                        });
                        needs_pictures = look.is_some();
                        news.push(News::Duration(state.duration));
                        news.push(News::Started { size: look, has_sound: state.sound.is_some() });
                    }
                    Event::Frame(frame) => {
                        let lanes = [&mut state.pictures, &mut state.sound].into_iter().flatten();
                        let mut lanes = lanes.filter(|lane| lane.source == source);
                        if let Some(lane) = lanes.find(|lane| lane.track.number == frame.track.number) {
                            lane.buffer.add(frame);
                        }
                    }
                    Event::Cluster | Event::Index(_) => {}
                }
            }
            let lanes = [&mut state.pictures, &mut state.sound].into_iter().flatten();
            for lane in lanes {
                lane.buffer.settle();
                bytes += lane.buffer.bytes();
            }
        });
        if bytes > MOST {
            self.shared.fail(Failure::Decode(Broken("it takes too much memory")));
        }
        let has_started = lock(&self.shared.state).has_started;
        if let Some(why) = unknown.filter(|_| !has_started) {
            self.shared.fail(Failure::Unsupported(why));
        }
        news.into_iter().for_each(|news| (self.shared.tell)(news));
        if needs_pictures {
            let seeing = Seeing { shared: self.shared.clone(), decoder: None };
            if Builder::new().name("pictures".to_owned()).spawn(move || seeing.run()).is_err() {
                self.shared.fail(Failure::Decode(Broken("there are too many threads")));
            }
        }
    }

    /// Finds out what can be done, and does it. Returns how long nothing else
    /// will happen by itself.
    fn look(&mut self) -> Duration {
        let now = Instant::now();
        let mut news = Vec::new();
        let mut state = lock(&self.shared.state);
        let clock = &self.shared.clock;
        if state.has_failed || !state.has_started {
            return IDLE;
        }
        let at = clock.now(now);
        let lanes = || [&state.pictures, &state.sound].into_iter().flatten();
        let until = |lane: &Lane| lane.until(at, state.is_complete, state.is_file);
        let until = lanes().map(until).reduce(|a, b| a.zip(b).map(|(a, b)| a.min(b))).flatten();
        let end = lanes().map(|lane| lane.buffer.end()).max().unwrap_or(0);
        let has_picture = state.pictures.is_none() || !state.is_watched || state.has_picture;
        if state.is_complete && state.duration != Some(end) {
            // The file may have promised something else.
            state.duration = Some(end);
            news.push(News::Duration(Some(end)));
        }
        let is_over = state.is_complete && at >= end - ROUNDING;
        let ready = match until {
            // After a jump, the old one shows until the new one is there.
            _ if !has_picture && !state.had_picture => Ready::Metadata,
            Some(_) if is_over => Ready::Current,
            Some(until) if until >= at.saturating_add(ENOUGH) => Ready::Enough,
            Some(until) if until > at + SECOND / 50 => Ready::Future,
            Some(_) => Ready::Current,
            // It ran out of something.
            None if state.ready >= Ready::Current && state.seeking.is_none() => Ready::Current,
            None => Ready::Metadata,
        };
        if state.ready != ready {
            state.ready = ready;
            news.push(News::Ready(ready));
        }
        if ready >= Ready::Current && has_picture && state.seeking.take().is_some() {
            news.push(News::Seeked);
        }
        if is_over && state.is_playing && state.seeking.is_none() && !state.has_ended {
            state.has_ended = true;
            news.push(News::Ended);
        }
        let limit = until.unwrap_or(at).min(if state.is_complete { end } else { Nanos::MAX });
        clock.set_limit(limit);
        // With little left, it waits until there is more.
        let is_going = state.is_playing && !is_over && state.seeking.is_none();
        let is_running = is_going && ready >= Ready::Future;
        clock.run(is_running, now);
        if is_over && at < end && state.seeking.is_none() {
            clock.jump(end);
        }
        if is_running != state.is_running {
            state.is_running = is_running;
            // The other thread may wait for a time that comes only now, and whoever
            // draws has to know that there will be more.
            state.version += 1;
            self.shared.changed.notify_all();
            news.push(News::Picture);
        }
        if !is_running {
            self.told_time = now;
        } else if now - self.told_time >= TIME {
            self.told_time = now;
            news.push(News::Time);
        }
        let longest = if !is_running {
            IDLE
        } else if state.is_audible && state.sound.is_some() {
            REFILL
        } else {
            let left = Duration::from_nanos((limit - at).max(0) as u64).div_f64(state.rate);
            left.clamp(Duration::from_millis(1), TIME)
        };
        drop(state);
        news.into_iter().for_each(|news| (self.shared.tell)(news));
        longest
    }

    /// Decodes sound until enough of it waits.
    fn hear(&mut self) -> Result<(), Broken> {
        let clock = self.shared.clock.clone();
        loop {
            let state = lock(&self.shared.state);
            let lane = state.sound.as_ref().filter(|_| state.is_audible && !state.has_failed);
            let Some(lane) = lane else {
                drop(state);
                self.decoder = None;
                clock.use_no_sound(Instant::now());
                return Ok(());
            };
            if !state.is_playing || state.seeking.is_some() {
                return Ok(());
            }
            let is_right =
                |hearing: &&mut Hearing| (hearing.jumps, hearing.rate) == (state.jumps, state.rate);
            let Some(hearing) = self.decoder.as_mut().filter(is_right) else {
                let (track, jumps, rate) = (lane.track.clone(), state.jumps, state.rate);
                drop(state);
                let from = clock.now(Instant::now());
                clock.use_sound(from);
                self.decoder = Some(Hearing::new(track, jumps, rate, from)?);
                continue;
            };
            if clock.waiting() >= SOUND {
                return Ok(());
            }
            let next = match hearing.last {
                Some((order, time)) => lane.buffer.after(order, time),
                None => {
                    let preroll = hearing.track.preroll.max(SECOND / 12);
                    let from = hearing.from + hearing.track.delay - preroll;
                    let first = lane.buffer.key_before(hearing.from.max(0));
                    let early = lane.buffer.key_before(from.max(0));
                    let start = lane.buffer.range_at(hearing.from.max(0)).map_or(0, |[start, _]| start);
                    early.filter(|early| early.time >= start).or(first)
                }
            };
            let first = lane.buffer.ranges().first().map(|[start, _]| *start);
            let next = next.cloned();
            let end =
                [&state.pictures, &state.sound].into_iter().flatten().map(|lane| lane.buffer.end()).max();
            // Films can go on after their sound, and begin before it.
            let silence = match (first, end) {
                (Some(first), _) if state.is_file && hearing.until < first && next.is_none() => first,
                (_, Some(end)) if state.is_complete && hearing.until >= lane.buffer.end() - TOLERANCE => end,
                _ => 0,
            };
            drop(state);
            let mut out = Vec::new();
            // Files can claim any silence between two frames, so it comes in pieces.
            let pause = next.as_ref().map_or(0, |frame| frame.time - hearing.track.delay);
            match next {
                Some(_) if pause > hearing.until + SECOND => {
                    hearing.be_silent(hearing.until + SECOND / 10, &mut out);
                }
                Some(frame) => hearing.decode(&frame, &mut out)?,
                None if silence > hearing.until => {
                    hearing.be_silent(silence.min(hearing.until + SECOND / 10), &mut out);
                    if hearing.until >= silence && silence == first.unwrap_or(0) {
                        hearing.last = None;
                        hearing.from = silence;
                    }
                }
                None => return Ok(()),
            }
            clock.add_sound(&out);
        }
    }
}

impl Hearing {
    fn new(track: Arc<Track>, jumps: u64, rate: f64, from: Nanos) -> Result<Self, Broken> {
        let decoder = guard(|| sounds(&track))?;
        let resampler = Resampler::new(f64::from(decoder.shape().0) * rate / f64::from(RATE));
        Ok(Self { jumps, rate, track, decoder, resampler, last: None, from, until: from })
    }

    fn be_silent(&mut self, until: Nanos, out: &mut Vec<Moment>) {
        let rate = f64::from(self.decoder.shape().0);
        let count = ((until - self.until) as f64 / SECOND as f64 * rate).round() as usize;
        self.resampler.push(&vec![[0.0; 2]; count], out);
        self.until = until;
    }

    fn decode(&mut self, frame: &Coded, out: &mut Vec<Moment>) -> Result<(), Broken> {
        if !Arc::ptr_eq(&self.track, &frame.track) {
            if (self.track.codec, &self.track.private) != (frame.track.codec, &frame.track.private) {
                self.decoder = guard(|| sounds(&frame.track))?;
                let step = f64::from(self.decoder.shape().0) * self.rate / f64::from(RATE);
                self.resampler = Resampler::new(step);
            }
            self.track = frame.track.clone();
        }
        self.last = Some((frame.order, frame.time));
        let (rate, channels) = self.decoder.shape();
        let mut sound = Vec::new();
        guard(|| self.decoder.decode(&frame.data, &mut sound))?;
        let mut moments = Vec::with_capacity(sound.len() / channels.max(1));
        to_two(&sound, channels, &mut moments);
        let length = |count: usize| (count as f64 * SECOND as f64 / f64::from(rate)) as Nanos;
        let count = |length: Nanos| (length.max(0) as f64 * f64::from(rate) / SECOND as f64).round() as usize;
        moments.truncate(moments.len().saturating_sub(count(frame.discard)));
        // Files round times, so sound just goes on if it is about right.
        let start = frame.time - self.track.delay;
        let difference = start - self.until;
        if difference > TOLERANCE {
            self.be_silent(start, out);
        }
        let is_first = self.until == self.from;
        if difference < -TOLERANCE || is_first && difference < 0 {
            let late = count(self.until - start).min(moments.len());
            moments.drain(..late);
        }
        self.until += length(moments.len());
        self.resampler.push(&moments, out);
        Ok(())
    }
}

/// The thread that decodes pictures.
struct Seeing {
    shared: Arc<Shared>,
    decoder: Option<(Arc<Track>, Box<dyn Pictures>)>,
}

impl Seeing {
    fn run(mut self) {
        let mut jumps = None;
        // What was decoded last: its place in the order, and its time.
        let mut last: Option<(Nanos, Nanos)> = None;
        let mut target = 0;
        // The last picture, in case nothing comes after it.
        let mut newest: Option<Arc<Picture>> = None;
        let mut shown_at = 0;
        loop {
            let state = lock(&self.shared.state);
            if state.is_gone || state.has_failed {
                return;
            }
            // Jumps change the time together with the rest, so it has to be asked
            // while nobody else can jump.
            let now = Instant::now();
            let time = self.shared.clock.now(now);
            let version = state.version;
            let Some(lane) = state.pictures.as_ref().filter(|_| state.is_watched) else {
                // Where it goes on is not known yet.
                jumps = None;
                drop(state);
                self.shared.wait(version, IDLE);
                continue;
            };
            if jumps != Some(state.jumps) {
                jumps = Some(state.jumps);
                (last, newest) = (None, None);
                target = time;
                shown_at = time;
                lock(&self.shared.shown).later.clear();
            }
            let mut shown = lock(&self.shared.shown);
            shown.advance(time);
            let is_full = shown.later.len() >= PICTURES;
            let due = shown.later.front().map(|(time, _)| *time);
            drop(shown);
            if is_full {
                drop(state);
                let due = due.and_then(|due| self.shared.clock.when(due, now));
                let longest = due.map_or(IDLE, |due| due.saturating_duration_since(now));
                self.shared.wait(version, longest.max(Duration::from_millis(1)));
                continue;
            }
            let next = match last {
                Some((order, at)) => {
                    // If it is too slow, it goes on where it can start again.
                    let skipped = lane.buffer.last_key(order, time).filter(|key| key.time > at);
                    skipped.or_else(|| lane.buffer.after(order, at))
                }
                None => {
                    let end = lane.buffer.end();
                    let is_after = state.is_complete && target >= end;
                    let first = lane.buffer.ranges().first().map_or(0, |[start, _]| *start);
                    let at = if is_after { end - 1 } else { target };
                    lane.buffer.key_before(if state.is_file { at.max(first) } else { at })
                }
            };
            let Some(frame) = next.cloned() else {
                let is_last = state.is_complete && !state.has_picture;
                drop(state);
                if let Some(picture) = newest.take().filter(|_| is_last) {
                    self.show(picture, jumps);
                    continue;
                }
                self.shared.wait(version, IDLE);
                continue;
            };
            let (has_picture, is_file) = (state.has_picture, state.is_file);
            drop(state);
            last = Some((frame.order, frame.time));
            let pictures = match self.decode(&frame) {
                Ok(pictures) => pictures,
                Err(error) => return self.shared.fail(Failure::Decode(error)),
            };
            let end = frame.time.saturating_add(frame.duration.max(1));
            for picture in pictures {
                lock(&self.shared.shown).total += 1;
                if !has_picture {
                    // The first one is there from the start, even if it begins later.
                    if end > target || is_file && target <= 0 {
                        self.show(picture, jumps);
                    } else {
                        newest = Some(picture);
                    }
                    continue;
                }
                let state = lock(&self.shared.state);
                if jumps != Some(state.jumps) {
                    break;
                }
                let now = self.shared.clock.now(Instant::now());
                let mut shown = lock(&self.shared.shown);
                if end < now && now - shown_at < PATIENCE {
                    shown.dropped += 1;
                    continue;
                }
                shown_at = frame.time.max(now);
                shown.later.push_back((frame.time, picture));
            }
        }
    }

    /// Shows the picture for where it is.
    fn show(&self, picture: Arc<Picture>, jumps: Option<u64>) {
        let is_right = self.shared.change(|state| {
            let is_right = jumps == Some(state.jumps);
            if is_right {
                (state.has_picture, state.had_picture) = (true, true);
                lock(&self.shared.shown).now = Some(picture);
            }
            is_right
        });
        if is_right {
            (self.shared.tell)(News::Picture);
        }
    }

    fn decode(&mut self, frame: &Coded) -> Result<Vec<Arc<Picture>>, Broken> {
        let is_same = |old: &Track| old.codec == frame.track.codec && old.kind == frame.track.kind;
        let decoder = match self.decoder.take() {
            Some((track, decoder)) if Arc::ptr_eq(&track, &frame.track) || is_same(&track) => decoder,
            _ => guard(|| pictures(&frame.track))?,
        };
        let (_, decoder) = self.decoder.insert((frame.track.clone(), decoder));
        guard(|| decoder.decode(&frame.data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webm;
    use std::sync::mpsc::{Receiver, channel};

    /// Two seconds. After the first of them, it is white and beeps for 200 ms.
    /// See `tests/README.md`.
    const VP9: &[u8] = include_bytes!("../tests/flash-vp9-opus.webm");
    const VP8: &[u8] = include_bytes!("../tests/flash-vp8-vorbis.webm");

    fn player(bytes: &[u8]) -> (Player, Receiver<News>) {
        let (tell, news) = channel();
        let player = Player::new(true, Arc::new(move |new| _ = tell.send(new))).unwrap();
        bytes.chunks(1000).for_each(|part| player.append(0, part.to_vec()));
        player.finish();
        (player, news)
    }

    fn wait_for(news: &Receiver<News>, wanted: &News) -> Vec<News> {
        let mut all = Vec::new();
        while all.last() != Some(wanted) {
            all.push(news.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("only {all:?}")));
        }
        all
    }

    fn is_white(player: &Player, when: Instant) -> bool {
        player.screen().picture(when).unwrap().rgba()[0] > 128
    }

    #[test]
    fn sound_and_pictures_are_there_at_the_same_time() {
        for bytes in [VP9, VP8] {
            let (player, news) = player(bytes);
            let all = wait_for(&news, &News::Ready(Ready::Enough));
            assert!(all.contains(&News::Started { size: Some([64, 48]), has_sound: true }), "{all:?}");
            player.set_audible(true);
            player.play();
            let (mut heard, mut seen) = (None, None);
            let start = Instant::now();
            // A sound card that takes 10 ms each time, and needs 30 ms to be heard.
            let mut at = start + Duration::from_millis(30);
            while player.position() < 1500 * SECOND / 1000 {
                assert!(start.elapsed() < Duration::from_secs(20), "it stands still");
                let mut out = [[0.0; 2]; 480];
                player.sound().mix_into(&mut out, at);
                let first = out.iter().position(|moment| moment[0].abs() > 0.05);
                if let Some(first) = first.filter(|_| heard.is_none()) {
                    let moment = at + Duration::from_secs_f64(first as f64 / f64::from(RATE));
                    heard = Some(player.shared.clock.now(moment));
                }
                let now = Instant::now();
                let time = player.shared.clock.now(now);
                if is_white(&player, now) && seen.is_none() {
                    seen = Some(time);
                }
                at += Duration::from_millis(10);
                std::thread::sleep(at.saturating_duration_since(now + Duration::from_millis(30)));
            }
            let (heard, seen) = (heard.expect("nothing was heard"), seen.expect("nothing was seen"));
            assert!((heard - SECOND).abs() < SECOND / 50, "the sound came at {heard}");
            // Threads can be late on busy computers, but it is never early.
            assert!((SECOND..SECOND + SECOND / 5).contains(&seen), "the picture came at {seen}");
        }
    }

    #[test]
    fn long_silence_takes_no_memory() {
        use webm::id;
        use webm::tests::{element, file, start};
        let (mut frames, mut reader) = (Vec::new(), webm::Reader::default());
        let mut keep = |event| {
            if let webm::Event::Frame(frame) = event {
                frames.push(frame);
            }
        };
        reader.push(VP8, &mut keep).unwrap();
        reader.finish(&mut keep);
        let is_sound = |frame: &&Coded| matches!(frame.track.kind, Use::Sound { .. });
        let sound: Vec<_> = frames.iter().filter(is_sound).collect();
        let audio = [element(id::RATE, &48000f32.to_be_bytes()), element(id::CHANNELS, &[2])].concat();
        let track = [
            element(id::NUMBER, &[1]),
            element(id::TYPE, &[2]),
            element(id::CODEC, b"A_VORBIS"),
            element(id::PRIVATE, &sound[0].track.private),
            element(id::AUDIO, &audio),
        ];
        // The first one says that it plays for 40 years, and the other comes
        // shortly before the end of that.
        let years = |count: u64| count * 365 * 24 * 3600 * 1000;
        let group = |frame: &Coded| {
            let block = element(id::BLOCK, &[&[0x81, 0, 0, 0], &*frame.data].concat());
            element(id::GROUP, &[block, element(id::BLOCK_LENGTH, &years(40).to_be_bytes())].concat())
        };
        let cluster = |time: u64, frame: &Coded| {
            element(id::CLUSTER, &[element(id::TIME, &time.to_be_bytes()), group(frame)].concat())
        };
        let track = element(id::TRACK, &track.concat());
        let bytes = file(&[start(&[track]), cluster(0, sound[0]), cluster(years(39), sound[1])]);
        let (player, _news) = player(&bytes);
        player.set_audible(true);
        player.play();
        let begin = Instant::now();
        while player.position() < SECOND / 2 {
            assert!(begin.elapsed() < Duration::from_secs(20), "it stands still");
            player.sound().mix_into(&mut [[0.0; 2]; 480], Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn films_play_without_anyone_who_listens() {
        let (player, news) = player(VP9);
        player.set_rate(4.0);
        let start = Instant::now();
        player.play();
        wait_for(&news, &News::Ended);
        assert!(start.elapsed() > Duration::from_millis(400));
        let end = player.position();
        assert!((end - 2 * SECOND).abs() < SECOND / 20, "it ended at {end}");
        assert_eq!(player.buffered(), [[0, end]]);
    }

    #[test]
    fn films_that_are_heard_end() {
        // Sound cards take as much at once as they like.
        for count in [441, 479, 480, 512, 1023] {
            let (player, news) = player(VP9);
            player.set_audible(true);
            player.set_rate(4.0);
            player.play();
            let step = Duration::from_secs_f64(count as f64 / f64::from(RATE));
            let (start, mut at) = (Instant::now(), Instant::now());
            while !news.try_iter().any(|news| news == News::Ended) {
                assert!(start.elapsed() < Duration::from_secs(20), "{count}: {}", player.position());
                player.sound().mix_into(&mut vec![[0.0; 2]; count], at);
                at += step;
                std::thread::sleep(at.saturating_duration_since(Instant::now()));
            }
            assert_eq!(Some(player.position()), player.buffered().last().map(|[_, end]| *end));
        }
    }

    #[test]
    fn pictures_are_right_after_jumps() {
        let (player, news) = player(VP9);
        wait_for(&news, &News::Ready(Ready::Enough));
        assert!(!is_white(&player, Instant::now()));
        let places = [(1100, true), (500, false), (1180, true), (1300, false), (9000, false), (1000, true)];
        // Threads meet at another moment each time.
        for (time, white) in places.into_iter().cycle().take(120) {
            player.seek(time * SECOND / 1000);
            wait_for(&news, &News::Seeked);
            assert_eq!(player.position(), time * SECOND / 1000);
            assert_eq!(is_white(&player, Instant::now()), white, "at {time}");
        }
    }

    #[test]
    fn jumps_do_not_show_what_was_to_come() {
        let (player, news) = player(VP9);
        wait_for(&news, &News::Ready(Ready::Enough));
        for _ in 0..50 {
            // It turns white soon after that, but not on the way to elsewhere.
            player.seek(950 * SECOND / 1000);
            wait_for(&news, &News::Seeked);
            while lock(&player.shared.shown).later.len() < PICTURES {
                std::thread::sleep(Duration::from_millis(1));
            }
            player.seek(1500 * SECOND / 1000);
            while news.try_recv() != Ok(News::Seeked) {
                assert!(!is_white(&player, Instant::now()));
            }
        }
    }

    #[test]
    fn playing_waits_for_what_is_missing() {
        let (tell, news) = channel();
        let player = Player::new(false, Arc::new(move |new| _ = tell.send(new))).unwrap();
        player.play();
        let half = VP9.len() / 2;
        player.append(0, VP9[..half].to_vec());
        wait_for(&news, &News::Ready(Ready::Current));
        let there = player.buffered()[0][1];
        assert!((player.position() - there).abs() < SECOND / 10);
        player.append(0, VP9[half..].to_vec());
        player.finish();
        wait_for(&news, &News::Ended);
    }

    #[test]
    fn pictures_go_on_if_nobody_looks() {
        for _ in 0..10 {
            let (player, news) = player(VP9);
            wait_for(&news, &News::Ready(Ready::Enough));
            while lock(&player.shared.shown).later.len() < PICTURES {
                std::thread::sleep(Duration::from_millis(1));
            }
            player.set_rate(4.0);
            player.play();
            wait_for(&news, &News::Ended);
            assert!(lock(&player.shared.shown).total >= 18);
        }
    }

    #[test]
    fn broken_files_fail() {
        let (_player, news) = player(b"<!DOCTYPE html>");
        assert!(matches!(wait_for_failure(&news), Failure::Unsupported(_)));
        let start = webm::tests::start(&[webm::tests::film(1, "V_VP9", [64, 48])]);
        let blocks = webm::tests::cluster(0, &[webm::tests::block(1, 0, 0x80, b"nothing")]);
        let (_player, news) = player(&webm::tests::file(&[start, blocks]));
        assert!(matches!(wait_for_failure(&news), Failure::Decode(_)));
    }

    fn wait_for_failure(news: &Receiver<News>) -> Failure {
        loop {
            if let News::Failed(failure) = news.recv_timeout(Duration::from_secs(20)).unwrap() {
                return failure;
            }
        }
    }

    #[test]
    fn ranges_have_what_both_have() {
        assert_eq!(both(&[[0, 5], [7, 9]], &[[1, 8]]), [[1, 5], [7, 8]]);
        assert!(both(&[[0, 5]], &[]).is_empty());
    }
}
