//! Plays what it is given. One thread reads files and decodes sound, and
//! another one decodes pictures. Whoever has the player only gives orders.

mod live;

use crate::buffer::{Buffer, Range};
use crate::clock::{Clock, RATE};
use crate::codec::{Pictures, Sounds, pictures, sounds};
use crate::mixer::Sound;
use crate::reader::{Go, Kind, Reader};
use crate::resample::{Moment, Resampler, to_two};
use crate::webm::{Event, Start};
use crate::{Broken, Coded, Look, Nanos, Picture, SECOND, Track, Use, lock};
use std::collections::{BTreeMap, HashMap, VecDeque};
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
/// The same for what scripts add piece by piece, which often is not more.
const ENOUGH_PIECES: Nanos = SECOND;
/// How many bytes of pictures and of sound scripts can add before the first of
/// them go. Players are made for these numbers of Chromium.
const MAX_PICTURES: usize = 150 << 20;
const MAX_SOUND: usize = 12 << 20;
/// How long to wait for the first picture before it is told that data is there.
const FIRST: Duration = Duration::from_millis(500);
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
/// The same for a film of which any part can be loaded again: if someone can see
/// it, and if not.
const SEEN: usize = 64 << 20;
const UNSEEN: usize = 16 << 20;
/// How much of that has to be free before it loads on.
const FREE: usize = 4;
/// Some files have all pictures before all sound, so that nothing plays until
/// much more is there. It takes no more than this.
const APART: usize = 150 << 20;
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
    /// The rest of it cannot be had.
    Lost(Broken),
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
    /// What a source was asked for is done.
    Done(Done),
    /// The pictures have another size from now on.
    Size([u32; 2]),
    /// There is something else to show, or it began or stopped to play.
    Picture,
    Seeked,
    /// It plays, and some time passed.
    Time,
    /// It reached the next requested text track boundary.
    Cue,
    Ended,
    Failed(Failure),
    /// Bytes from this place of the file on are needed now, and nothing of what
    /// loads already. They belong to a run, see [`Player::append_part`]. `None` if
    /// it has enough.
    Load(Option<(u64, u64)>),
}

/// Told on any thread. It must not call the player.
pub type Tell = Arc<dyn Fn(News) + Send + Sync>;

/// How to add frames:
/// <https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Append {
    /// Told once it is done.
    pub ticket: u64,
    /// What is added to all times.
    pub offset: Nanos,
    /// Frames that are not completely in here are left out.
    pub window: Range,
    /// Whether frames follow each other whatever their times are.
    pub is_sequence: bool,
    /// Where the next frame goes then, if not where the last one ended.
    pub start: Option<Nanos>,
    /// Where the last one ended.
    pub end: Nanos,
}

impl Default for Append {
    fn default() -> Self {
        let window = [Nanos::MIN, Nanos::MAX];
        Self { ticket: 0, offset: 0, window, is_sequence: false, start: None, end: 0 }
    }
}

/// How something ended that a source was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Done {
    pub source: usize,
    pub ticket: u64,
    pub result: Result<(), Broken>,
    /// What these are for the next time.
    pub offset: Nanos,
    pub start: Option<Nanos>,
    pub end: Nanos,
    /// Whether it is in the middle of something.
    pub is_inside: bool,
    /// Whether it is known what the source has.
    pub has_started: bool,
}

enum Input {
    Bytes(usize, Vec<u8>, Append),
    /// Forgets what was not complete, and the tracks, too, if something else
    /// comes.
    Reset(usize, bool),
    Remove(usize, u64, Range),
    /// There is no such source anymore.
    Gone(usize),
    /// Nothing more comes.
    End,
    /// No more of this part comes.
    PartEnd,
}

/// A track that plays.
struct Lane {
    source: usize,
    track: Arc<Track>,
    buffer: Buffer,
    /// What is before the first frame is not missing if that is no later.
    begins: Nanos,
    /// When the track ends, once the file told that. It stays known if what is
    /// there at the end is thrown away.
    over: Option<Nanos>,
}

/// How a film loads of which any part can be had.
struct Parts {
    /// How long the file is.
    length: u64,
    /// What comes now, if anything does. Everything else is thrown away.
    run: Option<u64>,
    /// Whether some of it was thrown away, as too much came at once.
    is_cut: bool,
    /// How many runs there were.
    runs: u64,
    /// Whether the page wants that it loads.
    is_wanted: bool,
    /// How much it may keep, and how much that is now, see [`APART`].
    limit: usize,
    most: usize,
}

impl Lane {
    /// What plays from the start on, even if it begins later. What scripts add
    /// is not from the start if it begins much later.
    fn first(&self) -> Option<Range> {
        self.buffer.ranges().first().copied().filter(|[start, _]| *start <= self.begins)
    }

    /// What it can play from some time on.
    fn range(&self, time: Nanos) -> Option<Range> {
        self.buffer.range_at(time).or(self.first().filter(|[start, _]| time < *start))
    }

    /// Until when it can play from some time on.
    fn until(&self, time: Nanos, is_complete: bool) -> Option<Nanos> {
        let end = self.end();
        if is_complete && time >= end && !self.buffer.is_empty() || self.is_over_at(time) {
            return Some(Nanos::MAX);
        }
        let [_, until] = self.range(time)?;
        let is_last = (is_complete || self.over.is_some()) && until >= end;
        Some(if is_last { Nanos::MAX } else { until })
    }

    /// When it ends, as far as is known.
    fn end(&self) -> Nanos {
        self.buffer.end().max(self.over.unwrap_or(0))
    }

    /// Throws away what is not needed from some time on. The last frame is, even at
    /// the end.
    fn forget_before(&mut self, time: Nanos) {
        let end = self.end();
        self.buffer.forget_before(time.min(end - 1));
    }

    fn is_over_at(&self, time: Nanos) -> bool {
        self.over.is_some() && time >= self.end()
    }

    /// From when on something is needed to play from some time on. After the end,
    /// the last picture stays.
    fn needed(&self, time: Nanos) -> Nanos {
        let is_last = self.over.is_some() && matches!(self.track.kind, Use::Pictures(_));
        if is_last { time.min(self.end() - 1) } else { time }
    }

    /// Where something is missing next, from some time on.
    fn missing(&self, time: Nanos) -> Option<Nanos> {
        let time = self.needed(time);
        match self.range(time) {
            _ if self.is_over_at(time) => None,
            Some([_, until]) => (self.over.is_none() || until < self.end()).then_some(until),
            None => Some(time),
        }
    }

    /// Whether what it needs from some time on is there or comes next.
    fn goes_on(&self, time: Nanos) -> bool {
        self.missing(time).is_none_or(|until| {
            self.range(self.needed(time)).is_some_and(|[_, end]| end == until) && self.buffer.grows_at(until)
        })
    }
}

#[derive(Default)]
struct State {
    is_gone: bool,
    /// Counts what threads have to look at.
    version: u64,
    inbox: VecDeque<Input>,
    /// Whether something that came is looked at.
    is_reading: bool,
    /// Whether there is what the picture for where it is can be made of.
    awaits_picture: bool,
    /// The sources, and whether it is known what they have.
    sources: BTreeMap<usize, bool>,
    pictures: Option<Lane>,
    sound: Option<Lane>,
    has_started: bool,
    /// Whether everything is from one file, and not from scripts.
    is_file: bool,
    is_complete: bool,
    /// How long the file is, if that is known.
    length: Option<u64>,
    /// `None` if it comes from its start to its end.
    parts: Option<Parts>,
    /// Whether what comes is from the start of the file on.
    is_from_start: bool,
    /// Whether anyone can see it, or hopes to.
    is_unseen: bool,
    duration: Option<Nanos>,
    is_playing: bool,
    rate: f64,
    is_audible: bool,
    is_watched: bool,
    /// Counts jumps to other places.
    jumps: u64,
    /// Invalidate video work on a seek or hide, without resetting audio.
    video_generation: u64,
    seeking: Option<Nanos>,
    cue: Option<Nanos>,
    /// Whether there is a picture for where it is since the last jump.
    has_picture: bool,
    /// Whether there ever was one.
    had_picture: bool,
    ready: Ready,
    is_running: bool,
    has_ended: bool,
    has_failed: bool,
    /// The size of the pictures, as it was told.
    size: Option<[u32; 2]>,
}

impl State {
    /// One for what comes.
    fn reader(&self) -> Reader {
        match &self.parts {
            Some(parts) => Reader::new(Kind::Parts, Some(parts.length)),
            None if self.is_file => Reader::new(Kind::File, self.length),
            None => Reader::strict(),
        }
    }

    /// The tracks of a source that play.
    fn lanes(&mut self, source: usize) -> impl Iterator<Item = &mut Lane> {
        let lanes = [&mut self.pictures, &mut self.sound].into_iter().flatten();
        lanes.filter(move |lane| lane.source == source)
    }

    /// What comes next for a source is not related to what came before.
    fn restart(&mut self, source: usize) {
        self.lanes(source).for_each(|lane| lane.buffer.start_group());
    }

    /// It is known what a source has, for the first time or again:
    /// <https://w3c.github.io/media-source/#sourcebuffer-init-segment-received>
    fn start(&mut self, source: usize, start: &Start) -> Result<(), Broken> {
        let had: Vec<bool> = [&self.pictures, &self.sound]
            .map(|lane| lane.as_ref().is_some_and(|l| l.source == source))
            .into();
        let mut found = [false; 2];
        let mut unknown = None;
        for track in &start.tracks {
            let (kind, lane, is_known) = match track.kind {
                Use::Pictures(_) => (0, &mut self.pictures, guard(|| pictures(track)).map(|_| ())),
                Use::Sound { .. } => (1, &mut self.sound, guard(|| sounds(track)).map(|_| ())),
                Use::Other => continue,
            };
            if let Err(why) = is_known {
                unknown = Some(why);
                continue;
            }
            // Only the first of each kind plays.
            if std::mem::replace(&mut found[kind], true) {
                continue;
            }
            match lane {
                Some(lane) if lane.source == source => lane.track = track.clone(),
                Some(_) => {}
                None => {
                    let begins = match () {
                        () if !self.is_file => SECOND,
                        () if self.parts.is_some() => Nanos::MIN,
                        () => Nanos::MAX,
                    };
                    *lane = Some(Lane {
                        source,
                        track: track.clone(),
                        buffer: Buffer::default(),
                        begins,
                        over: None,
                    });
                }
            }
        }
        if found == [false; 2] {
            return Err(unknown.unwrap_or(Broken("nothing in it can be played")));
        }
        if !self.is_file {
            if let Some(why) = unknown {
                return Err(why);
            }
            if self.sources.get(&source) == Some(&true) && had != found {
                return Err(Broken("it has other kinds of tracks than before"));
            }
            self.lanes(source).for_each(|lane| lane.buffer.need_key());
        }
        self.sources.insert(source, true);
        Ok(())
    }

    /// Adds a frame where the script wants it:
    /// <https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing>
    fn place(&mut self, source: usize, mut frame: Coded, append: &mut Append) {
        let number = frame.track.number;
        if self.is_file {
            let (has_parts, is_from_start) = (self.parts.is_some(), self.is_from_start);
            let Some(lane) = self.lanes(source).find(|lane| lane.track.number == number) else { return };
            if !has_parts {
                return lane.buffer.add(frame);
            }
            if is_from_start && lane.begins == Nanos::MIN {
                lane.begins = frame.time;
            }
            return lane.buffer.add_part(frame);
        }
        loop {
            if append.is_sequence
                && let Some(start) = append.start.take()
            {
                append.offset = start.saturating_sub(frame.time);
                append.end = start;
                self.restart(source);
            }
            let order = frame.order.saturating_add(append.offset);
            let Some(lane) = self.lanes(source).find(|lane| lane.track.number == number) else { return };
            if !lane.buffer.is_apart(order) {
                break;
            }
            self.restart(source);
            if append.is_sequence {
                append.start = Some(append.end);
            } else {
                append.end = frame.time.saturating_add(append.offset);
            }
        }
        frame.time = frame.time.saturating_add(append.offset);
        frame.order = frame.order.saturating_add(append.offset);
        let end = frame.time.saturating_add(frame.duration);
        let Some(lane) = self.lanes(source).find(|lane| lane.track.number == number) else { return };
        if frame.time < append.window[0] || end > append.window[1] {
            return lane.buffer.start_group();
        }
        lane.buffer.add(frame);
        append.end = append.end.max(end);
    }

    fn both(&mut self) -> impl Iterator<Item = &mut Lane> {
        [&mut self.pictures, &mut self.sound].into_iter().flatten()
    }

    fn kept(&self) -> usize {
        [&self.pictures, &self.sound].into_iter().flatten().map(|lane| lane.buffer.bytes()).sum()
    }

    /// Where something is missing next, from some time on.
    fn missing(&self, time: Nanos) -> Option<Nanos> {
        [&self.pictures, &self.sound].into_iter().flatten().filter_map(|lane| lane.missing(time)).min()
    }

    /// Throws away what is not in one piece with what plays at some time.
    fn keep_only(&mut self, time: Nanos) {
        for lane in self.both() {
            let until = lane.range(time).map_or(time, |[_, until]| until);
            lane.buffer.remove(until, Nanos::MAX);
        }
    }

    /// Makes room for what comes, but keeps what plays soon. Returns whether
    /// there is enough for now.
    fn make_room(&mut self, time: Nanos, limit: usize, was_full: bool) -> bool {
        let low = limit - limit / FREE;
        let most = if was_full { low } else { limit };
        if self.kept() > most {
            // Users go back by some seconds. While it plays, it has to go on, so that
            // counts for more if little is left.
            let has_little = self.missing(time).is_some_and(|missing| missing < time + 10 * SECOND);
            let backs = if self.is_playing && has_little { &[10, 3, 0][..] } else { &[10] };
            for back in backs {
                if self.kept() > low {
                    self.both().for_each(|lane| lane.forget_before(time - back * SECOND));
                }
            }
        }
        // It may keep less than before.
        if self.kept() > limit + limit / FREE {
            self.both().for_each(|lane| lane.forget_before(time));
            let kept = self.kept();
            if kept > limit {
                for lane in self.both() {
                    let own = lane.buffer.bytes() as u128 * low as u128 / kept as u128;
                    lane.buffer.cut(own as usize, time);
                }
            }
        }
        self.kept() > most
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    clock: Arc<Clock>,
    shown: Mutex<Shown>,
    tell: Arc<dyn Fn(News, Option<u64>) + Send + Sync>,
}

/// What there is to see.
#[derive(Default)]
struct Shown {
    now: Option<Arc<Picture>>,
    media_time: Nanos,
    presented: u64,
    /// A seek retains the old pixels for drawing, but not their callback sample.
    presented_at: Option<Instant>,
    /// How large it is shown.
    size: Option<[u32; 2]>,
    later: VecDeque<(Nanos, [u32; 2], Arc<Picture>)>,
    total: u64,
    dropped: u64,
}

impl Shown {
    /// Shows what is due. Returns whether something was.
    fn advance(&mut self, time: Nanos) -> bool {
        let mut due = 0;
        while self.later.front().is_some_and(|(at, ..)| *at <= time) {
            if let Some((at, size, picture)) = self.later.pop_front() {
                self.media_time = at;
                (self.now, self.size) = (Some(picture), Some(size));
            }
            due += 1;
        }
        self.dropped += u64::saturating_sub(due, 1);
        if due > 0 {
            self.record_presentation();
        }
        due > 0
    }

    fn record_presentation(&mut self) {
        self.presented += 1;
        // A caller may select content for a predicted display time. Record
        // the actual promotion under the same lock as the sequence number.
        self.presented_at = Some(Instant::now());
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
            (self.tell)(News::Failed(failure), None);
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
    /// Only for what is live.
    stage: Option<live::Stage>,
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
        Self::with_seek_id(is_file, move |news, _| tell(news))
    }

    /// Like `new`, but tag clock notifications with the seek that produced
    /// them. A consumer queuing tasks can compare the tag with `seek_id`
    /// at dispatch. Resource and decoder notifications survive seeks.
    pub fn with_seek_id(
        is_file: bool,
        tell: impl Fn(News, Option<u64>) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let sources = is_file.then_some((0, false)).into_iter().collect();
        let state =
            State { is_file, sources, rate: 1.0, is_watched: true, is_from_start: true, ..State::default() };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            changed: Condvar::new(),
            clock: Arc::default(),
            shown: Mutex::default(),
            tell: Arc::new(tell),
        });
        let main = Main {
            shared: shared.clone(),
            readers: HashMap::new(),
            done: Vec::new(),
            decoder: None,
            told_time: Instant::now(),
            // The start comes without asking for it.
            aimed: Some((0, 0)),
            is_full: false,
            is_apart: false,
            is_at_index: false,
            come: 0,
            from: 0,
        };
        Builder::new().name("media".to_owned()).spawn(move || main.run())?;
        Ok(Self { shared, limits: Limits::default(), stage: None })
    }

    /// Adds bytes for a source. A file only has source 0.
    pub fn append(&self, source: usize, bytes: Vec<u8>, append: Append) {
        self.shared.change(|state| state.inbox.push_back(Input::Bytes(source, bytes, append)));
    }

    /// Tells how long the file is, before anything of it comes.
    pub fn set_length(&self, length: u64) {
        self.shared.change(|state| state.length = Some(length));
    }

    /// Any part of the file can be had, which is so long. Has to be called before
    /// anything comes. Then [`News::Load`] says what to load after the start of
    /// it, which is run 0.
    pub fn set_parts(&self, length: u64) {
        self.shared.change(|state| {
            let limit = if state.is_unseen { UNSEEN } else { SEEN };
            state.parts = Some(Parts {
                length,
                run: Some(0),
                is_cut: false,
                runs: 0,
                is_wanted: true,
                limit,
                most: limit,
            });
        });
    }

    /// Adds bytes of a part. Returns `false` if nobody needs them, or if there
    /// are too many: only what comes at once can wait here above the limit, however
    /// fast they come.
    pub fn append_part(&self, run: u64, bytes: Vec<u8>) -> bool {
        self.shared.change(|state| {
            let kept = state.kept();
            let Some(parts) = state.parts.as_mut().filter(|parts| parts.run == Some(run) && !parts.is_cut)
            else {
                return false;
            };
            let waiting = state.inbox.iter().map(|input| match input {
                Input::Bytes(_, bytes, _) => bytes.len(),
                _ => 0,
            });
            let waiting: usize = waiting.sum();
            // The first bytes always fit. It would ask for them again otherwise.
            if waiting > 0 && kept + waiting + bytes.len() > parts.most + parts.most / 8 {
                parts.is_cut = true;
                return false;
            }
            state.inbox.push_back(Input::Bytes(0, bytes, Append::default()));
            true
        })
    }

    /// No more of a part comes.
    pub fn end_part(&self, run: u64) {
        self.shared.change(|state| {
            if state.parts.as_ref().is_some_and(|parts| parts.run == Some(run)) {
                state.inbox.push_back(Input::PartEnd);
            }
        });
    }

    /// Whether it should load. If not, what still comes is thrown away.
    pub fn set_loading(&self, is_wanted: bool) {
        self.shared.change(|state| {
            if let Some(parts) = &mut state.parts {
                parts.is_wanted = is_wanted;
                parts.run = parts.run.filter(|_| is_wanted);
            }
        });
    }

    /// Whether the page is one that nobody sees now. It keeps less then, if it
    /// can load that again.
    pub fn set_unseen(&self, is_unseen: bool) {
        self.shared.change(|state| {
            state.is_unseen = is_unseen;
            if let Some(parts) = &mut state.parts {
                parts.limit = if is_unseen { UNSEEN } else { SEEN };
                parts.most = parts.limit;
            }
        });
    }

    #[cfg(test)]
    fn set_limit(&self, bytes: usize) {
        self.shared.change(|state| {
            let parts = state.parts.as_mut().unwrap();
            (parts.limit, parts.most) = (bytes, bytes);
        });
    }

    /// What comes next for a source starts anew, with other tracks if
    /// `forgets`.
    pub fn reset(&self, source: usize, forgets: bool) {
        self.shared.change(|state| state.inbox.push_back(Input::Reset(source, forgets)));
    }

    /// Adds a source. Nothing plays before it is known what all of them have.
    pub fn add_source(&self, source: usize) {
        self.shared.change(|state| state.sources.insert(source, false));
    }

    pub fn remove_source(&self, source: usize) {
        self.shared.change(|state| {
            state.sources.remove(&source);
            for lane in [&mut state.pictures, &mut state.sound] {
                lane.take_if(|lane| lane.source == source);
            }
            state.inbox.push_back(Input::Gone(source));
        });
    }

    /// Removes what is in a range, and what needs it.
    pub fn remove(&self, source: usize, ticket: u64, range: Range) {
        self.shared.change(|state| state.inbox.push_back(Input::Remove(source, ticket, range)));
    }

    /// Whether there is room for more bytes, for which old ones go.
    pub fn make_room(&self, source: usize, more: usize) -> bool {
        let time = self.position();
        self.shared.change(|state| {
            let lanes = [(&mut state.pictures, MAX_PICTURES), (&mut state.sound, MAX_SOUND)];
            let lanes = lanes.into_iter().filter_map(|(lane, limit)| Some((lane.as_mut()?, limit)));
            let mut lanes: Vec<_> = lanes.filter(|(lane, _)| lane.source == source).collect();
            let limit = lanes.iter().map(|(_, limit)| limit).sum::<usize>().max(MAX_SOUND);
            let Some(wanted) = limit.checked_sub(more) else { return false };
            let used = |lanes: &[(&mut Lane, usize)]| {
                lanes.iter().map(|(lane, _)| lane.buffer.bytes()).sum::<usize>()
            };
            let too_many = used(&lanes).saturating_sub(wanted);
            if too_many > 0 {
                let all = used(&lanes);
                for (lane, _) in &mut lanes {
                    // Each gives as much as it has.
                    let own = lane.buffer.bytes();
                    lane.buffer.shrink(own - (too_many * own).div_ceil(all).min(own), time);
                }
            }
            used(&lanes) <= wanted
        })
    }

    /// Whether nothing more comes, for what scripts add.
    pub fn set_complete(&self, is_complete: bool) {
        self.shared.change(|state| state.is_complete = is_complete);
    }

    /// Nothing more comes.
    pub fn finish(&self) {
        self.shared.change(|state| state.inbox.push_back(Input::End));
    }

    pub fn play(&self) {
        self.shared.change(|state| state.is_playing = true);
        self.run_live();
    }

    pub fn pause(&self) {
        self.shared.clock.run(false, Instant::now());
        self.shared.change(|state| state.is_playing = false);
        self.run_live();
    }

    /// Goes to another time. [`News::Seeked`] tells when that is there.
    pub fn seek(&self, to: Nanos) {
        self.shared.change(|state| {
            state.jumps += 1;
            state.video_generation += 1;
            state.cue = None;
            (state.seeking, state.has_picture, state.has_ended) = (Some(to), false, false);
            self.shared.clock.run(false, Instant::now());
            self.shared.clock.jump(to);
            // Nothing from elsewhere shows until there is a picture for here.
            let mut shown = lock(&self.shared.shown);
            shown.later.clear();
            shown.presented_at = None;
        });
    }

    /// Ask for one notification on the playback clock. Paused and stalled
    /// players consider it when playback resumes. `Ended` covers the final
    /// position, and a seek cancels the request.
    pub fn set_cue_time(&self, time: Option<Nanos>) {
        let mut state = lock(&self.shared.state);
        if std::mem::replace(&mut state.cue, time) != time && state.is_running {
            state.version += 1;
            self.shared.changed.notify_all();
        }
    }

    pub fn set_rate(&self, rate: f64) {
        // Zero holds the presentation without changing the element's paused
        // state. Keep the decoder and clock on a positive time scale.
        self.shared.change(|state| {
            let now = Instant::now();
            if rate == 0.0 {
                self.shared.clock.run(false, now);
                state.rate = 0.0;
            } else {
                state.rate = rate.clamp(self.limits.rates[0], self.limits.rates[1]);
                self.shared.clock.set_rate(state.rate, now);
            }
        });
    }

    /// From 0 to 1.
    pub fn set_volume(&self, volume: f32) {
        self.shared.clock.set_volume(volume);
        self.set_live_volume(volume);
    }

    /// Whether anyone takes its sound. Otherwise none is decoded.
    pub fn set_audible(&self, is_audible: bool) {
        self.shared.change(|state| state.is_audible = is_audible);
    }

    /// Whether anyone can see it. Otherwise no pictures are decoded.
    pub fn set_watched(&self, is_watched: bool) {
        self.shared.change(|state| {
            if state.is_watched && !is_watched {
                state.video_generation += 1;
                lock(&self.shared.shown).later.clear();
            }
            state.is_watched = is_watched;
        });
    }

    pub fn position(&self) -> Nanos {
        self.shared.clock.now(Instant::now()).max(0)
    }

    /// Changes synchronously on every seek, including repeated destinations.
    pub fn seek_id(&self) -> u64 {
        lock(&self.shared.state).jumps
    }

    /// An earlier `Seeked` may still be on its way to the page.
    pub fn is_seeking(&self) -> bool {
        lock(&self.shared.state).seeking.is_some()
    }

    /// When the last frame ends.
    pub fn end(&self) -> Nanos {
        let state = lock(&self.shared.state);
        [&state.pictures, &state.sound].into_iter().flatten().map(Lane::end).max().unwrap_or(0)
    }

    /// When the last frame begins.
    pub fn last(&self) -> Nanos {
        let state = lock(&self.shared.state);
        [&state.pictures, &state.sound]
            .into_iter()
            .flatten()
            .map(|lane| lane.buffer.last())
            .max()
            .unwrap_or(0)
    }

    /// What can play.
    pub fn buffered(&self) -> Vec<Range> {
        self.buffered_for(|_| true)
    }

    /// What is there of a source.
    pub fn buffered_in(&self, source: usize) -> Vec<Range> {
        self.buffered_for(|lane| lane.source == source)
    }

    fn buffered_for(&self, is_wanted: impl Fn(&Lane) -> bool) -> Vec<Range> {
        let state = lock(&self.shared.state);
        let lanes = [&state.pictures, &state.sound].into_iter().flatten().filter(|lane| is_wanted(lane));
        let ends = lanes.clone().map(Lane::end).max().unwrap_or(0);
        let ranges = lanes.map(|lane| {
            let mut ranges = lane.buffer.ranges().to_vec();
            let is_last = |last: &&mut Range| state.is_complete && last[1] >= lane.end();
            if let Some(last) = ranges.last_mut().filter(is_last) {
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

    /// Whether it will have something to tell soon, even if it does not play.
    pub fn is_busy(&self) -> bool {
        let state = lock(&self.shared.state);
        !state.has_failed && (!state.inbox.is_empty() || state.is_reading || state.awaits_picture)
    }

    /// How many bytes it keeps.
    pub fn bytes(&self) -> usize {
        let state = lock(&self.shared.state);
        let waiting = state.inbox.iter().map(|input| match input {
            Input::Bytes(_, bytes, _) => bytes.len(),
            _ => 0,
        });
        let lanes = [&state.pictures, &state.sound].into_iter().flatten();
        lanes.map(|lane| lane.buffer.bytes()).chain(waiting).sum()
    }

    pub fn screen(&self) -> Screen {
        Screen(self.shared.clone())
    }

    /// What is to be heard, or the first voice of something live.
    pub fn sound(&self) -> Sound {
        self.voice().unwrap_or_else(|| Sound::new(self.shared.clock.clone()))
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
    /// Sequence number, presentation timestamp and decoded pixel dimensions.
    /// Queued and dropped pictures do not count as presentations.
    pub fn presentation(&self) -> Option<(u64, i64, [usize; 2])> {
        self.timed_presentation().map(|(number, time, size, _)| (number, time, size))
    }

    /// Read the media timestamp and the monotonic presentation instant
    /// together. A later playback-rate change cannot reconstruct this instant.
    pub fn timed_presentation(&self) -> Option<(u64, i64, [usize; 2], Instant)> {
        let shown = lock(&self.0.shown);
        let picture = shown.now.as_ref()?;
        Some((shown.presented, shown.media_time, [picture.width, picture.height], shown.presented_at?))
    }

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
        let next = lock(&self.0.shown).later.front().map(|(time, ..)| *time);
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
    /// What to tell once it can be seen, and since when that waits.
    done: Vec<(Done, Instant)>,
    decoder: Option<Hearing>,
    told_time: Instant,
    /// What it loads for: after how many jumps, and where something was missing.
    aimed: Option<(u64, Nanos)>,
    /// Whether it stopped to load as it has enough.
    is_full: bool,
    /// Whether what belongs together is far apart in the file.
    is_apart: bool,
    /// Whether what comes is only there to say where the rest is.
    is_at_index: bool,
    /// Until where bytes came, and from where on.
    come: u64,
    from: u64,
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
                let input = state.inbox.pop_front();
                state.is_reading |= input.is_some();
                (state.version, input)
            };
            let is_busy = input.is_some();
            if let Some(input) = input {
                self.take(input);
            }
            if let Err(error) = self.hear() {
                self.shared.fail(Failure::Decode(error));
            }
            let longest = self.look();
            self.steer();
            // What it led to is told by now, unless there is more since then.
            let mut state = lock(&self.shared.state);
            state.is_reading &= state.version != version;
            drop(state);
            if !is_busy {
                self.shared.wait(version, longest);
            }
        }
    }

    fn take(&mut self, input: Input) {
        let (source, bytes, mut append) = match input {
            Input::Bytes(source, bytes, append) => (source, bytes, append),
            Input::Reset(source, forgets) => {
                let mut events = Vec::new();
                let reader = self.readers.entry(source).or_insert_with(Reader::strict);
                reader.finish(&mut |event| events.push(event));
                if forgets {
                    *reader = Reader::strict();
                }
                self.shared.change(|state| state.restart(source));
                return;
            }
            Input::Gone(source) => {
                self.readers.remove(&source);
                return;
            }
            Input::Remove(source, ticket, [from, until]) => {
                self.shared
                    .change(|state| state.lanes(source).for_each(|lane| lane.buffer.remove(from, until)));
                let (result, has_started) = (Ok(()), true);
                let done = Done {
                    source,
                    ticket,
                    result,
                    offset: 0,
                    start: None,
                    end: 0,
                    is_inside: false,
                    has_started,
                };
                return self.done.push((done, Instant::now()));
            }
            Input::PartEnd => return self.end_part(),
            Input::End => {
                let sources: Vec<_> = self.readers.keys().copied().collect();
                for source in sources {
                    let mut events = Vec::new();
                    self.readers.entry(source).or_default().finish(&mut |event| events.push(event));
                    _ = self.apply(source, events, &mut Append::default());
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
        let (is_file, new) = {
            let state = lock(&self.shared.state);
            (state.is_file, state.reader())
        };
        self.come = self.come.saturating_add(bytes.len() as u64);
        let reader = self.readers.entry(source).or_insert(new);
        let mut events = Vec::new();
        let result = guard(|| reader.push(&bytes, &mut |event| events.push(event)));
        let is_inside = reader.is_inside();
        let had_started = lock(&self.shared.state).has_started;
        let result = self.apply(source, events, &mut append).and(result);
        let has_started = lock(&self.shared.state).sources.get(&source).copied().unwrap_or(false);
        let Append { ticket, offset, start, end, .. } = append;
        let done = Done { source, ticket, result, offset, start, end, is_inside, has_started };
        self.done.push((done, Instant::now()));
        // Scripts hear of it, and the film ends if it is theirs.
        if let Err(error) = result
            && is_file
        {
            self.shared.fail(if had_started { Failure::Decode(error) } else { Failure::Unsupported(error) });
        }
    }

    fn end_part(&mut self) {
        let mut state = lock(&self.shared.state);
        let Some(parts) = &mut state.parts else { return };
        let length = parts.length;
        parts.run = None;
        drop(state);
        if self.come < length {
            // It may only be a piece of what was asked for. The rest comes next.
            if self.come == self.from {
                self.shared.fail(Failure::Lost(Broken("the server sent nothing")));
            }
            return;
        }
        if std::mem::take(&mut self.is_at_index) {
            return;
        }
        let has_passed = self.readers.get(&0).is_some_and(Reader::has_passed);
        let was_aimed = self.aimed.is_some() && !has_passed;
        let mut events = Vec::new();
        self.readers.entry(0).or_default().finish(&mut |event| events.push(event));
        _ = self.apply(0, events, &mut Append::default());
        let aimed = self.aimed.filter(|_| was_aimed).map(|(_, aimed)| aimed);
        let has_frames = self.shared.change(|state| {
            // If it did not come here for frames, there was just a list at the end.
            let has_frames = state.both().any(|lane| lane.buffer.came_until().is_some());
            for lane in state.both().filter(|lane| lane.over.is_none()) {
                // Without any since it went there, it ended before that. If some were
                // thrown away again, nobody knows.
                lane.over = lane.buffer.came_until().or(aimed);
            }
            let is_over = state.both().all(|lane| lane.over.is_some());
            state.is_complete |= is_over;
            has_frames
        });
        if was_aimed && let Some(reader) = self.readers.get_mut(&0).filter(|reader| reader.has_index()) {
            // It read to the end, and still misses what it came for.
            reader.forget_index();
            self.aimed = None;
        }
        if has_frames || was_aimed {
            (self.shared.tell)(News::Load(None), None);
        }
    }

    /// Goes on to load what is needed next, if any part of the file can be had.
    fn steer(&mut self) {
        match self.plan() {
            Some(Ok(from)) => (self.shared.tell)(News::Load(from), None),
            Some(Err(failure)) => self.shared.fail(failure),
            None => {}
        }
    }

    fn plan(&mut self) -> Option<Result<Option<(u64, u64)>, Failure>> {
        let now = self.shared.clock.now(Instant::now());
        let mut state = lock(&self.shared.state);
        let state = &mut *state;
        let parts = state.parts.as_ref()?;
        let (length, limit) = (parts.length, parts.limit);
        let (is_wanted, is_going, is_cut) = (parts.is_wanted, parts.run.is_some(), parts.is_cut);
        if state.has_failed || !state.inbox.is_empty() {
            return None;
        }
        let reader = self.readers.entry(0).or_insert_with(|| state.reader());
        // Where to go, if not on.
        let mut place = None;
        let mut needs_more = true;
        if state.has_started {
            for lane in state.both() {
                if lane.begins == Nanos::MIN {
                    lane.begins = reader.begins(lane.track.number).unwrap_or(Nanos::MIN);
                }
                if reader.is_over(lane.track.number) && lane.buffer.grows_at(lane.buffer.end()) {
                    lane.over = lane.over.or(Some(lane.buffer.end()));
                }
            }
            // What is behind the last frames does not matter.
            if !state.is_complete && state.both().all(|lane| lane.over.is_some()) {
                state.is_complete = true;
                state.version += 1;
                self.shared.changed.notify_all();
            }
            if reader.has_index() || state.both().any(|lane| lane.buffer.came_until().is_some()) {
                self.is_at_index = false;
            }
            let at = state.seeking.unwrap_or(now).max(0);
            // Pictures may be there for long, but none of the sound for them, or
            // the other way around.
            let is_needed = state.is_playing || state.seeking.is_some();
            let soon = at.saturating_add(SECOND / 2);
            let is_stuck = |state: &State| state.missing(at).is_some_and(|missing| missing < soon);
            let limit = if self.is_apart && is_needed { APART } else { limit };
            let mut ends = state.both().map(|lane| lane.buffer.end()).collect::<Vec<_>>().into_iter();
            self.is_full = state.make_room(at, limit, self.is_full);
            if self.is_full && is_needed && is_stuck(state) {
                // What is elsewhere can be loaded again.
                state.keep_only(at);
                self.is_full = state.make_room(at, limit, true);
                if self.is_full && self.is_apart {
                    return Some(Err(Failure::Decode(Broken("it takes too much memory"))));
                }
                self.is_apart |= std::mem::take(&mut self.is_full);
            }
            // What it loaded for may be gone. What was before it is not needed.
            if state.both().any(|lane| ends.next().is_some_and(|end| end > at && lane.buffer.end() < end)) {
                self.aimed = None;
            }
            if let Some(parts) = &mut state.parts {
                parts.most = if self.is_apart && is_needed { APART } else { parts.limit };
            }
            if reader.has_passed() {
                self.aimed = None;
            }
            let missing = state.missing(at);
            let goes_on = state.both().all(|lane| lane.goes_on(at));
            if goes_on {
                self.aimed = None;
            }
            needs_more = missing.is_some() && !self.is_full;
            if let Some(missing) =
                missing.filter(|_| needs_more && is_wanted && !goes_on && !self.is_at_index)
            {
                let near = |(jumps, aimed): (u64, Nanos)| {
                    jumps == state.jumps && (aimed..=aimed.saturating_add(2 * SECOND)).contains(&missing)
                };
                if !self.aimed.is_some_and(near) {
                    let came = state.both().filter_map(|lane| lane.buffer.came_until()).max();
                    self.aimed = Some((state.jumps, missing));
                    place = match reader.find(missing) {
                        Some(Go::Place(place)) => Some(place),
                        Some(Go::Index(place)) => {
                            (self.is_at_index, self.aimed) = (true, None);
                            Some(place)
                        }
                        // It can only go on from here, or from the start.
                        None if came.is_none_or(|came| came > missing) => Some(reader.restart()),
                        None => None,
                    };
                    if place.is_some() {
                        state.is_from_start = missing <= 0;
                        state.restart(0);
                    }
                }
            }
        }
        let from = place.unwrap_or_else(|| reader.next_place());
        if needs_more && is_wanted && from >= length {
            // There is nothing more, whatever the file says.
            if place.is_some() {
                return Some(Err(Failure::Decode(Broken("a frame is not where it can be"))));
            }
            if is_going && from <= self.come {
                // The last of it is on its way.
                return None;
            }
            if !state.has_started {
                return Some(Err(Failure::Unsupported(Broken("nothing in it can be played"))));
            }
            let at = state.seeking.unwrap_or(now).max(0);
            for lane in state.both() {
                let end = lane.range(at).map_or(at, |[_, until]| until);
                lane.over = lane.over.or(Some(lane.buffer.came_until().unwrap_or(end)));
            }
            if !state.is_complete {
                state.is_complete = true;
                state.version += 1;
                self.shared.changed.notify_all();
            }
            needs_more = false;
        }
        let parts = state.parts.as_mut()?;
        if needs_more && is_wanted && (!is_going || is_cut || place.is_some() || reader.is_far(self.come)) {
            if !state.has_started {
                // What it is comes later, and what it has after that.
                self.aimed = None;
            }
            parts.runs += 1;
            (parts.run, parts.is_cut) = (Some(parts.runs), false);
            reader.pass();
            (self.come, self.from) = (from, from);
            Some(Ok(Some((parts.runs, from))))
        } else if !needs_more && is_going {
            (parts.run, parts.is_cut) = (None, false);
            Some(Ok(None))
        } else {
            None
        }
    }

    /// Takes in what was read. Fails if none of it can be played, or if it is
    /// not what the source had before.
    fn apply(&self, source: usize, events: Vec<Event>, append: &mut Append) -> Result<(), Broken> {
        if events.is_empty() {
            return Ok(());
        }
        let mut news = Vec::new();
        let mut needs_pictures = false;
        let mut bytes = 0;
        let result = self.shared.change(|state| {
            let mut result = Ok(());
            for event in events {
                match event {
                    Event::Start(start) => {
                        result = state.start(source, &start);
                        if result.is_err() {
                            break;
                        }
                        if !state.is_file {
                            news.push(News::Duration(start.duration));
                        }
                        if state.has_started && state.is_file && start.duration != state.duration {
                            // It is known better now.
                            state.duration = start.duration;
                            news.push(News::Duration(state.duration));
                        }
                        if state.has_started || !state.sources.values().all(|is_known| *is_known) {
                            continue;
                        }
                        state.has_started = true;
                        if state.is_file {
                            state.duration = start.duration;
                            news.push(News::Duration(state.duration));
                        }
                        let size = state.pictures.as_ref().map(|lane| match lane.track.kind {
                            Use::Pictures(Look { shown, .. }) => shown,
                            _ => [0; 2],
                        });
                        state.size = size;
                        needs_pictures = size.is_some();
                        news.push(News::Started { size, has_sound: state.sound.is_some() });
                    }
                    Event::Frame(frame) => state.place(source, frame, append),
                    // Only one count can be there at a time.
                    Event::Anew => {
                        for lane in state.lanes(source) {
                            lane.buffer.remove(Nanos::MIN, Nanos::MAX);
                            lane.over = None;
                        }
                        state.is_complete = false;
                        state.restart(source);
                    }
                    Event::Cluster | Event::Index(_) => {}
                }
            }
            let lanes = [&mut state.pictures, &mut state.sound].into_iter().flatten();
            for lane in lanes {
                lane.buffer.settle();
                bytes += lane.buffer.bytes();
            }
            result
        });
        if bytes > MOST {
            self.shared.fail(Failure::Decode(Broken("it takes too much memory")));
        }
        news.into_iter().for_each(|news| (self.shared.tell)(news, None));
        if needs_pictures {
            let seeing = Seeing { shared: self.shared.clone(), decoder: None };
            if Builder::new().name("pictures".to_owned()).spawn(move || seeing.run()).is_err() {
                self.shared.fail(Failure::Decode(Broken("there are too many threads")));
            }
        }
        result
    }

    /// Finds out what can be done, and does it. Returns how long nothing else
    /// will happen by itself.
    fn look(&mut self) -> Duration {
        let now = Instant::now();
        let mut news = Vec::new();
        let mut state = lock(&self.shared.state);
        let clock = &self.shared.clock;
        if state.has_failed || !state.has_started {
            drop(state);
            self.done.drain(..).for_each(|(done, _)| (self.shared.tell)(News::Done(done), None));
            return IDLE;
        }
        let at = clock.now(now);
        let lanes = || [&state.pictures, &state.sound].into_iter().flatten();
        let until = |lane: &Lane| lane.until(at, state.is_complete);
        let until = lanes().map(until).reduce(|a, b| a.zip(b).map(|(a, b)| a.min(b))).flatten();
        let end = lanes().map(Lane::end).max().unwrap_or(0);
        let has_picture = state.pictures.is_none() || !state.is_watched || state.has_picture;
        if state.is_file && state.is_complete && state.duration != Some(end) {
            // The file may have promised something else.
            state.duration = Some(end);
            news.push(News::Duration(Some(end)));
        }
        let is_over = state.is_complete && at >= end - ROUNDING;
        let enough = if state.is_file { ENOUGH } else { ENOUGH_PIECES };
        let ready = match until {
            // After a jump, the old one shows until the new one is there.
            _ if !has_picture && !state.had_picture => Ready::Metadata,
            Some(_) if is_over => Ready::Current,
            Some(until) if until >= at.saturating_add(enough) => Ready::Enough,
            Some(until) if until > at + SECOND / 50 => Ready::Future,
            Some(_) => Ready::Current,
            // It ran out of something.
            None if state.ready >= Ready::Current && state.seeking.is_none() => Ready::Current,
            None => Ready::Metadata,
        };
        let seeked = ready >= Ready::Current && has_picture && state.seeking.take().is_some();
        if seeked {
            // It is there before it goes on to play.
            if state.ready < Ready::Current {
                state.ready = Ready::Current;
                news.push(News::Ready(Ready::Current));
            }
            news.push(News::Seeked);
        }
        if state.ready != ready {
            state.ready = ready;
            news.push(News::Ready(ready));
        }
        let size = lock(&self.shared.shown).size;
        if let Some(size) = size.filter(|_| size != state.size) {
            state.size = Some(size);
            news.push(News::Size(size));
        }
        // Scripts find the first picture there once what they added is done. That
        // takes a moment, but never long.
        let awaits_picture = until.is_some() && !has_picture;
        state.is_reading |= std::mem::replace(&mut state.awaits_picture, awaits_picture);
        let is_first = awaits_picture && !state.had_picture;
        let is_waiting = |since: Instant| is_first && now.saturating_duration_since(since) < FIRST;
        news.extend(
            self.done.extract_if(.., |(_, since)| !is_waiting(*since)).map(|(done, _)| News::Done(done)),
        );
        // A paused seek can reach the resource end too. Leave loop policy
        // to the element, which can change it while processing the seek.
        if is_over && (state.is_playing || seeked) && state.seeking.is_none() && !state.has_ended {
            state.has_ended = true;
            state.cue = None;
            news.push(News::Ended);
        }
        let limit = until.unwrap_or(at).min(if state.is_complete { end } else { Nanos::MAX });
        clock.set_limit(limit);
        // With little left, it waits until there is more.
        let is_going = state.is_playing && !is_over && state.seeking.is_none();
        let is_running = is_going && state.rate != 0.0 && ready >= Ready::Future;
        clock.run(is_running, now);
        if is_going && state.cue.is_some_and(|time| time <= at) {
            state.cue = None;
            news.push(News::Cue);
        }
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
        let longest = if !self.done.is_empty() {
            FIRST
        } else if !is_running {
            IDLE
        } else if state.is_audible && state.sound.is_some() {
            REFILL
        } else {
            let left = Duration::from_nanos((limit - at).max(0) as u64).div_f64(state.rate);
            left.clamp(Duration::from_millis(1), TIME)
        };
        let cue = state.cue.and_then(|time| clock.until_cue(time, now));
        let jumps = state.jumps;
        drop(state);
        for event in news {
            let timed = matches!(event, News::Time | News::Cue | News::Seeked | News::Ended);
            (self.shared.tell)(event, timed.then_some(jumps));
        }
        cue.map_or(longest, |wait| longest.min(wait))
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
            if !state.is_playing || state.rate == 0.0 || state.seeking.is_some() {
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
                    let start = lane.buffer.range_at(hearing.from.max(0)).map_or(0, |[start, _]| start);
                    // Some of what is only there for the decoder may be before the start.
                    let early = lane.buffer.key_before(from.max(start.min(0)));
                    early.filter(|early| early.time >= start).or(first)
                }
            };
            let first = lane.first().map(|[start, _]| start);
            let next = next.cloned();
            // At 8 kHz the resampler holds back 2 ms, more than ROUNDING.
            // Only flush after the last packet, never at a gap between ranges, and not
            // if pictures go on after it.
            let is_flushed = next.is_none()
                && matches!(hearing.track.codec, crate::Codec::Wav | crate::Codec::Vorbis)
                && state.pictures.is_none()
                && state.is_complete
                && lane.buffer.end() == lane.end()
                && hearing.last.is_some_and(|(_, time)| time == lane.buffer.last());
            let end = [&state.pictures, &state.sound].into_iter().flatten().map(Lane::end).max();
            // Films can go on after their sound, and begin before it.
            let silence = match (first, end) {
                (Some(first), _) if hearing.until < first && next.is_none() => first,
                (_, Some(end))
                    if (state.is_complete || lane.over.is_some())
                        && hearing.until >= lane.end() - TOLERANCE =>
                {
                    end
                }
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
                None if is_flushed => {
                    hearing.resampler.finish(&mut out);
                    clock.add_sound(&out);
                    return Ok(());
                }
                None => return Ok(()),
            }
            clock.set_mono(hearing.decoder.shape().1 == 1);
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

/// A picture that is decoded, but may have to wait for others that are shown
/// before it.
struct Decoded {
    time: Nanos,
    end: Nanos,
    size: [u32; 2],
    picture: Arc<Picture>,
}

/// Where pictures are to be shown from.
struct Aim {
    generation: Option<u64>,
    target: Nanos,
    /// Until when there were pictures before others came in place of them.
    after: Nanos,
    shown_at: Nanos,
    waiting: Vec<Decoded>,
    /// The last picture, in case nothing comes after it.
    newest: Option<(Nanos, [u32; 2], Arc<Picture>)>,
}

impl Seeing {
    fn run(mut self) {
        let mut aim = Aim {
            generation: None,
            target: 0,
            after: Nanos::MIN,
            shown_at: 0,
            waiting: Vec::new(),
            newest: None,
        };
        // What was decoded last: its place in the order, and its time.
        let mut last: Option<(Nanos, Nanos)> = None;
        let mut run = 0;
        // The frame at which others were noticed that came in place of them.
        let mut noticed = None;
        // When the frame is that decoding started with.
        let mut start = Nanos::MIN;
        loop {
            let mut state = lock(&self.shared.state);
            if state.is_gone || state.has_failed {
                return;
            }
            // Jumps change the time together with the rest, so it has to be asked
            // while nobody else can jump.
            let now = Instant::now();
            let time = self.shared.clock.now(now);
            let size = {
                let mut shown = lock(&self.shared.shown);
                shown.advance(time);
                shown.size
            };
            if size.is_some() && size != state.size && state.has_picture {
                // The other thread tells that.
                state.version += 1;
                self.shared.changed.notify_all();
            }
            let version = state.version;
            let Some(lane) = state.pictures.as_ref().filter(|_| state.is_watched) else {
                // Where it goes on is not known yet.
                aim.generation = None;
                drop(state);
                self.shared.wait(version, IDLE);
                continue;
            };
            if aim.generation != Some(state.video_generation) {
                (last, noticed) = (None, None);
                let mut shown = lock(&self.shared.shown);
                aim = Aim {
                    generation: Some(state.video_generation),
                    target: time,
                    // Re-decoding from a keyframe after visibility returns
                    // must not present a paused picture a second time.
                    after: if state.has_picture { shown.media_time } else { Nanos::MIN },
                    shown_at: time,
                    waiting: Vec::new(),
                    newest: None,
                };
                shown.later.clear();
            }
            let shown = lock(&self.shared.shown);
            let is_full = shown.later.len() >= PICTURES;
            let due = shown.later.front().map(|(time, ..)| *time);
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
                    let end = lane.end();
                    let is_after = state.is_complete && aim.target >= end;
                    let first = lane.first().map_or(Nanos::MIN, |[start, _]| start);
                    let at = if is_after { end - 1 } else { aim.target };
                    lane.buffer.key_before(at.max(first))
                }
            };
            let Some(frame) = next.cloned() else {
                let is_last = state.is_complete && !state.has_picture;
                let is_file = state.is_file;
                drop(state);
                if !aim.waiting.is_empty() {
                    self.release(&mut aim, Nanos::MAX, is_file);
                    continue;
                }
                if let Some((time, size, picture)) = aim.newest.take().filter(|_| is_last) {
                    self.show(picture, size, time, aim.generation);
                    continue;
                }
                self.shared.wait(version, IDLE);
                continue;
            };
            if let Some((_, time)) = last
                && frame.run != run
                && !frame.is_key
                && noticed.replace(frame.order) != Some(frame.order)
            {
                // Decoding has to start with the new ones.
                (last, aim.after, aim.target) = (None, aim.after.max(time), frame.time);
                continue;
            }
            let goes_on = last.is_some_and(|(order, at)| {
                frame.run == run && lane.buffer.after(order, at).is_some_and(|next| next.order == frame.order)
            });
            if !goes_on {
                start = frame.time;
            }
            run = frame.run;
            let is_file = state.is_file;
            drop(state);
            last = Some((frame.order, frame.time));
            if frame.time < start {
                // It needs frames from before the one that decoding started with.
                continue;
            }
            let pictures = match self.decode(&frame) {
                Ok(pictures) => pictures,
                Err(error) => return self.shared.fail(Failure::Decode(error)),
            };
            let size = match frame.track.kind {
                Use::Pictures(look) => look.shown,
                _ => [0; 2],
            };
            let (time, end) = (frame.time, frame.time.saturating_add(frame.duration.max(1)));
            aim.waiting.extend(pictures.into_iter().map(|picture| Decoded { time, end, size, picture }));
            aim.waiting.sort_by_key(|decoded| decoded.time);
            let state = lock(&self.shared.state);
            let next = state.pictures.as_ref().and_then(|lane| lane.buffer.earliest_after(frame.order));
            drop(state);
            self.release(&mut aim, next.unwrap_or(Nanos::MAX), is_file);
        }
    }

    /// Hands on the pictures from before some time, as no other comes before them.
    fn release(&self, aim: &mut Aim, until: Nanos, is_file: bool) {
        let count = aim.waiting.partition_point(|decoded| decoded.time < until || until == Nanos::MAX);
        for Decoded { time, end, size, picture } in aim.waiting.drain(..count) {
            if time <= aim.after {
                continue;
            }
            lock(&self.shared.shown).total += 1;
            let state = lock(&self.shared.state);
            if aim.generation != Some(state.video_generation) {
                break;
            }
            // Playback may have advanced and then paused while hidden.
            // Publish the picture covering the restored position directly:
            // a stopped clock won't schedule another presentation.
            if !state.has_picture || time <= aim.target && aim.target < end && aim.after != Nanos::MIN {
                drop(state);
                // The first one is there from the start, even if it begins later.
                if end > aim.target || is_file && aim.target <= 0 {
                    self.show(picture, size, time, aim.generation);
                } else {
                    aim.newest = Some((time, size, picture));
                }
                continue;
            }
            let now = self.shared.clock.now(Instant::now());
            let mut shown = lock(&self.shared.shown);
            if end < now && now - aim.shown_at < PATIENCE {
                shown.dropped += 1;
                continue;
            }
            aim.shown_at = time.max(now);
            shown.later.push_back((time, size, picture));
        }
    }

    /// Shows the picture for where it is.
    fn show(&self, picture: Arc<Picture>, size: [u32; 2], time: Nanos, generation: Option<u64>) {
        let is_right = self.shared.change(|state| {
            let is_right = generation == Some(state.video_generation);
            if is_right {
                (state.has_picture, state.had_picture) = (true, true);
                state.is_reading = true;
                let mut shown = lock(&self.shared.shown);
                shown.media_time = time;
                shown.record_presentation();
                (shown.now, shown.size) = (Some(picture), Some(size));
            }
            is_right
        });
        if is_right {
            (self.shared.tell)(News::Picture, None);
        }
    }

    fn decode(&mut self, frame: &Coded) -> Result<Vec<Arc<Picture>>, Broken> {
        let is_same = |old: &Track| {
            (old.codec, &old.kind, &old.private)
                == (frame.track.codec, &frame.track.kind, &frame.track.private)
        };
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

    const AV1: &[u8] = include_bytes!("../tests/flash-av1-opus.mp4");
    /// The same, for the decoders of macOS.
    const H264: &[u8] = include_bytes!("../tests/flash-h264-aac.mp4");

    fn films() -> impl Iterator<Item = &'static [u8]> {
        [VP9, VP8, AV1].into_iter().chain(cfg!(target_os = "macos").then_some(H264))
    }

    fn player(bytes: &[u8]) -> (Player, Receiver<News>) {
        let (tell, news) = channel();
        let player = Player::new(true, Arc::new(move |new| _ = tell.send(new))).unwrap();
        bytes.chunks(1000).for_each(|part| player.append(0, part.to_vec(), Append::default()));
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
        for bytes in films() {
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

    /// Two seconds that beep from the first one on, for 200 ms, and nothing else.
    const SOUNDS: &[(&str, &[u8])] = &[
        ("steady.mp3", include_bytes!("../tests/beep-steady.mp3")),
        ("uneven.mp3", include_bytes!("../tests/beep-uneven.mp3")),
        ("in.mp4", include_bytes!("../tests/beep-mp3.mp4")),
        ("vorbis.ogg", crate::ogg::tests::VORBIS),
        ("opus.ogg", crate::ogg::tests::OPUS),
    ];

    /// Plays from some time on, and tells when something is heard, and when it is
    /// over.
    fn beeps(player: &Player, from: Nanos) -> (Option<Nanos>, Nanos) {
        player.set_audible(true);
        player.play();
        let (mut at, mut heard) = (Instant::now(), None);
        let start = at;
        let mut last = from;
        // As fast as it can decode, in the time of a sound card.
        while !lock(&player.shared.state).has_ended && start.elapsed() < Duration::from_secs(20) {
            let mut out = [[0.0; 2]; 480];
            player.sound().mix_into(&mut out, at);
            if let Some(first) = out.iter().position(|moment| moment[0].abs() > 0.05) {
                let moment = at + Duration::from_secs_f64(first as f64 / f64::from(RATE));
                heard = heard.or(Some(player.shared.clock.now(moment)));
            }
            last = player.shared.clock.now(at).max(last);
            at += Duration::from_millis(10);
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
        }
        (heard, last)
    }

    #[test]
    fn sounds_are_heard_when_they_should_be() {
        for (name, bytes) in SOUNDS {
            let (player, news) = player(bytes);
            let all = wait_for(&news, &News::Ready(Ready::Enough));
            assert!(all.contains(&News::Started { size: None, has_sound: true }), "{name}: {all:?}");
            // Without a word about them, gaps that encoders add stay.
            let end = player.end() - 2 * SECOND;
            assert!((-SECOND / 1000..SECOND / 10).contains(&end), "{name}: {end}");
            let late = if name.starts_with("steady") { SECOND / 40 } else { 0 };
            for from in [0, 700 * SECOND / 1000] {
                player.seek(from);
                let (heard, _) = beeps(&player, from);
                let off = heard.unwrap_or_else(|| panic!("{name}: silence")) - SECOND - late;
                assert!(off.abs() < SECOND / 50, "{name} from {from}: off by {off}");
                player.pause();
            }
        }
    }

    #[test]
    fn sounds_play_in_parts() {
        for (name, bytes) in SOUNDS {
            for (limit, piece) in [(SEEN, usize::MAX), (SEEN, 1500)] {
                let Loader { player, news, .. } = loader(bytes.to_vec(), limit, piece, false);
                wait_for(&news, &News::Ready(Ready::Enough));
                for to in [1700, 300, 1900, 900] {
                    player.seek(to * SECOND / 1000);
                    wait_for(&news, &News::Seeked);
                }
                let (heard, _) = beeps(&player, 0);
                let off = heard.unwrap_or_else(|| panic!("{name}: silence")) - SECOND;
                // Without a list of all frames, jumps are only about right.
                assert!(off.abs() < SECOND / 4, "{name}: off by {off}");
            }
        }
    }

    #[test]
    fn ogg_plays_to_the_end_each_time() {
        for bytes in [crate::ogg::tests::VORBIS, crate::ogg::tests::OPUS] {
            for in_parts in [false, true] {
                // What keeps the player, and loads for it.
                let (whole, parts);
                let (player, news) = if in_parts {
                    parts = loader(bytes.to_vec(), SEEN, usize::MAX, false);
                    (&*parts.player, &parts.news)
                } else {
                    whole = player(bytes);
                    (&whole.0, &whole.1)
                };
                wait_for(news, &News::Ready(Ready::Enough));
                // From the end back to the start, as `loop` does.
                for (rate, from) in [(1.0, 0), (2.0, 0), (1.0, 7 * SECOND / 10)] {
                    player.set_rate(rate);
                    player.seek(from);
                    wait_for(news, &News::Seeked);
                    let (heard, _) = beeps(player, from);
                    assert!((heard.expect("silence") - SECOND).abs() < SECOND / 50);
                    assert!(lock(&player.shared.state).has_ended, "stopped at {}", player.position());
                    assert!((player.position() - player.end()).abs() < ROUNDING);
                    assert!((player.end() - 2 * SECOND).abs() < SECOND / 100);
                    player.pause();
                }
            }
        }
    }

    #[test]
    fn wav_plays_to_the_end_at_different_rates() {
        let (player, news) = player(&crate::wav::tests::beep());
        let all = wait_for(&news, &News::Ready(Ready::Enough));
        assert!(all.contains(&News::Started { size: None, has_sound: true }));
        assert_eq!(player.buffered(), [[0, 2 * SECOND]]);
        for (rate, from) in [(2.0, 0), (1.0, 7 * SECOND / 10)] {
            player.set_rate(rate);
            player.seek(from);
            wait_for(&news, &News::Seeked);
            let (heard, _) = beeps(&player, from);
            assert!((heard.unwrap() - SECOND).abs() < SECOND / 50);
            assert!(lock(&player.shared.state).has_ended, "stopped at {}", player.position());
            assert!((player.position() - 2 * SECOND).abs() < ROUNDING);
            player.pause();
        }
    }

    #[test]
    fn wav_seeks_to_an_unloaded_range() {
        let bytes = crate::wav::tests::beep();
        let (tell, news) = channel();
        let player = Player::new(true, Arc::new(move |new| _ = tell.send(new))).unwrap();
        player.set_parts(bytes.len() as u64);
        assert!(player.append_part(0, bytes[..1000].to_vec()));
        wait_for(&news, &News::Ready(Ready::Future));
        let to = 9 * SECOND / 10;
        player.seek(to);
        let (run, offset) = loop {
            match news.recv_timeout(Duration::from_secs(20)).unwrap() {
                News::Load(Some(part)) => break part,
                News::Failed(why) => panic!("{why:?}"),
                _ => {}
            }
        };
        // One packet of preroll, 800 bytes per packet at 8 kHz, mono, 16 bits.
        assert_eq!(offset, crate::wav::tests::DATA as u64 + 17 * 800);
        assert!(player.append_part(run, bytes[offset as usize..].to_vec()));
        player.end_part(run);
        wait_for(&news, &News::Seeked);
        assert_eq!(player.position(), to);
        let (heard, _) = beeps(&player, to);
        assert!((heard.unwrap() - SECOND).abs() < SECOND / 50);
        assert!(lock(&player.shared.state).has_ended);
        assert!((player.position() - 2 * SECOND).abs() < ROUNDING);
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
    fn paused_seek_reports_resource_end_after_seek_completion() {
        let (player, news) = player(VP9);
        wait_for(&news, &News::Ready(Ready::Enough));
        let end = player.end();
        player.seek(end);
        let events = wait_for(&news, &News::Ended);
        assert!(events.contains(&News::Seeked));
        assert_eq!(player.position(), end);
    }

    #[test]
    fn queued_completions_distinguish_seeks_to_the_same_time() {
        let (send, news) = channel();
        let player = Player::with_seek_id(true, move |event, id| {
            let _ = send.send((event, id));
        })
        .unwrap();
        player.append(0, VP9.to_vec(), Append::default());
        player.finish();
        let receive = |wanted| loop {
            let (event, id) = news.recv_timeout(Duration::from_secs(20)).unwrap();
            if event == wanted {
                break id;
            }
        };
        assert_eq!(receive(News::Ready(Ready::Enough)), None);
        player.seek(SECOND / 2);
        let first = receive(News::Seeked);
        assert_eq!(first, Some(player.seek_id()));
        player.seek(SECOND / 2);
        let second = receive(News::Seeked);
        assert_ne!(first, second);
        assert_eq!(second, Some(player.seek_id()));
    }

    #[test]
    fn cue_deadlines_are_one_shot_and_cancelled_by_seeks() {
        let (player, news) = player(VP9);
        wait_for(&news, &News::Ready(Ready::Enough));
        player.set_cue_time(Some(SECOND / 10));
        player.seek(SECOND / 2);
        let all = wait_for(&news, &News::Seeked);
        assert!(!all.contains(&News::Cue));
        assert_eq!(lock(&player.shared.state).cue, None);
        player.set_cue_time(Some(SECOND));
        player.set_cue_time(Some(3 * SECOND / 4));
        player.set_rate(4.0);
        player.play();
        wait_for(&news, &News::Cue);
        assert!(player.position() >= 3 * SECOND / 4);
        let all = wait_for(&news, &News::Ended);
        assert!(!all.contains(&News::Cue));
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
    fn skipped_pictures_count_once_and_repeated_reads_keep_the_presentation_time() {
        let mut shown = Shown::default();
        let picture = Arc::new(Picture::default());
        for time in [10, 20, 30, 40] {
            shown.later.push_back((time, [64, 48], picture.clone()));
        }
        assert!(shown.advance(35));
        let first = shown.presented_at.unwrap();
        assert_eq!((shown.media_time, shown.presented, shown.dropped), (30, 1, 2));
        assert!(!shown.advance(35));
        assert_eq!(shown.presented_at, Some(first));
        assert!(shown.advance(40));
        assert_eq!((shown.media_time, shown.presented, shown.dropped), (40, 2, 2));
        assert!(shown.presented_at.unwrap() >= first);
    }

    #[test]
    fn seeking_keeps_pixels_but_retires_the_callback_sample_until_a_new_picture() {
        let (player, news) = player(VP9);
        wait_for(&news, &News::Ready(Ready::Enough));
        let screen = player.screen();
        player.set_watched(false);
        let old = screen.picture(Instant::now()).unwrap();
        let first = screen.timed_presentation().unwrap();
        player.set_rate(0.0);
        assert_eq!(screen.timed_presentation(), Some(first));
        player.seek(SECOND);
        wait_for(&news, &News::Seeked);
        assert!(Arc::ptr_eq(&old, &screen.picture(Instant::now()).unwrap()));
        assert_eq!(screen.timed_presentation(), None);
        player.set_watched(true);
        while screen.timed_presentation().is_none() {
            wait_for(&news, &News::Picture);
        }
        let second = screen.timed_presentation().unwrap();
        assert_eq!(second.0, first.0 + 1);
        assert!(second.1 > first.1 && second.3 >= first.3);
        player.set_rate(4.0);
        assert_eq!(screen.timed_presentation(), Some(second));
    }

    #[test]
    fn hiding_discards_future_pictures_without_seeking_or_silencing_audio() {
        let (player, news) = player(VP9);
        wait_for(&news, &News::Ready(Ready::Enough));
        let deadline = Instant::now() + Duration::from_secs(20);
        while lock(&player.shared.shown).later.is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let screen = player.screen();
        let before = screen.presentation();
        let seek = player.seek_id();
        player.set_volume(1.0);
        player.set_audible(true);
        player.set_watched(false);
        player.set_unseen(true);
        assert!(lock(&player.shared.shown).later.is_empty());
        player.play();
        let mut heard = false;
        let mut at = Instant::now();
        while player.position() < 3 * SECOND / 2 {
            assert!(Instant::now() < deadline);
            let mut out = [[0.0; 2]; RATE as usize / 100];
            player.sound().mix_into(&mut out, at);
            heard |= out.iter().any(|sample| sample[0].abs() > 0.05);
            at += Duration::from_millis(10);
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
        }
        player.pause();
        assert!(heard);
        assert_eq!(player.seek_id(), seek);
        assert_eq!(screen.presentation(), before);
        assert!(lock(&player.shared.shown).later.is_empty());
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
        player.add_source(0);
        player.append(0, VP9[..half].to_vec(), Append::default());
        wait_for(&news, &News::Ready(Ready::Current));
        let there = player.buffered()[0][1];
        assert!((player.position() - there).abs() < SECOND / 10);
        player.append(0, VP9[half..].to_vec(), Append::default());
        player.finish();
        wait_for(&news, &News::Ended);
    }

    fn wait_for_done(news: &Receiver<News>) -> Done {
        loop {
            if let News::Done(done) = news.recv_timeout(Duration::from_secs(20)).unwrap() {
                return done;
            }
        }
    }

    #[test]
    fn scripts_say_where_frames_go() {
        let (tell, news) = channel();
        let player = Player::new(false, Arc::new(move |new| _ = tell.send(new))).unwrap();
        player.add_source(3);
        let end = |time: Nanos| (time + SECOND / 20) / (SECOND / 10);
        let ranges = || -> Vec<_> { player.buffered_in(3).into_iter().map(|range| range.map(end)).collect() };
        let add = |append: Append| {
            player.append(3, VP9.to_vec(), append);
            wait_for_done(&news)
        };
        let done = add(Append { ticket: 7, offset: 5 * SECOND, ..Append::default() });
        assert_eq!((done.ticket, done.result, done.has_started, done.is_inside), (7, Ok(()), true, false));
        assert_eq!(ranges(), [[50, 70]]);
        // One after the other, whatever their times are.
        let done =
            add(Append { is_sequence: true, end: done.end, start: Some(done.end), ..Append::default() });
        assert_eq!(ranges(), [[50, 90]]);
        assert_eq!(end(done.offset), 70);
        // Even if the script leaves out that it goes on.
        let next = Append { is_sequence: true, offset: done.offset, end: done.end, ..Append::default() };
        assert_eq!(end(add(next).offset), 90);
        assert_eq!(ranges(), [[50, 110]]);
        player.remove(3, 8, [9 * SECOND, 11 * SECOND]);
        wait_for_done(&news);
        add(Append { window: [0, SECOND], ..Append::default() });
        assert_eq!(ranges(), [[0, 10], [50, 90]]);
        player.remove(3, 8, [6 * SECOND, 8 * SECOND]);
        assert_eq!(wait_for_done(&news).ticket, 8);
        assert_eq!(ranges()[..2], [[0, 10], [50, 60]]);
        player.append(3, b"something else".to_vec(), Append::default());
        assert!(wait_for_done(&news).result.is_err());
    }

    #[test]
    fn pictures_can_be_replaced_while_they_play() {
        // A machine that stands still for long can miss the end of the film.
        let is_replaced = (0..20).any(|_| {
            let (tell, news) = channel();
            let player = Player::new(false, Arc::new(move |new| _ = tell.send(new))).unwrap();
            player.add_source(0);
            player.append(0, VP9.to_vec(), Append::default());
            player.play();
            while player.position() < SECOND / 2 {
                std::thread::sleep(Duration::from_millis(5));
            }
            player.append(0, VP9.to_vec(), Append::default());
            let mut is_white_in_time = false;
            while player.position() < 1900 * SECOND / 1000 && !is_white_in_time {
                let is_late = player.position() >= 1100 * SECOND / 1000;
                is_white_in_time = is_white(&player, Instant::now()) && is_late;
                std::thread::sleep(Duration::from_millis(5));
            }
            player.set_complete(true);
            wait_for(&news, &News::Ended);
            is_white_in_time
        });
        assert!(is_replaced);
    }

    #[test]
    fn pictures_go_on_if_nobody_looks() {
        // A machine that never comes to rest tells nothing.
        let mut rounds = 0;
        for _ in 0..60 {
            let (player, news) = player(VP9);
            wait_for(&news, &News::Ready(Ready::Enough));
            while lock(&player.shared.shown).later.len() < PICTURES {
                std::thread::sleep(Duration::from_millis(1));
            }
            player.set_rate(4.0);
            player.play();
            let start = Instant::now();
            let (mut last, mut longest) = (start, Duration::ZERO);
            while !news.try_iter().any(|new| new == News::Ended) {
                assert!(start.elapsed() < Duration::from_secs(20), "it does not end");
                std::thread::sleep(Duration::from_millis(1));
                longest = longest.max(last.elapsed());
                last = Instant::now();
            }
            // Pictures are left out if the machine itself stood still.
            if longest > Duration::from_millis(40) {
                continue;
            }
            assert!(lock(&player.shared.shown).total >= 18);
            rounds += 1;
            if rounds == 10 {
                return;
            }
        }
    }

    /// The brightness of each picture tells which one it is. Many are decoded
    /// after others that are shown later.
    #[cfg(target_os = "macos")]
    #[test]
    fn pictures_come_in_the_order_of_time() {
        let (player, news) = player(include_bytes!("../tests/brighter-h264.mp4"));
        wait_for(&news, &News::Ready(Ready::Enough));
        let number = || {
            let light = player.screen().picture(Instant::now()).unwrap().rgba()[0];
            (f64::from(light) * 219.0 / 255.0 / 8.0).round() as i64
        };
        for at in (0..25).map(|at| at * 7 % 25) {
            player.seek((at * 40 + 20) * SECOND / 1000);
            wait_for(&news, &News::Seeked);
            assert_eq!(number(), at);
        }
        player.seek(0);
        wait_for(&news, &News::Seeked);
        player.play();
        let (mut seen, start) = (vec![0], Instant::now());
        while start.elapsed() < Duration::from_millis(900) {
            let now = number();
            if seen.last() != Some(&now) {
                seen.push(now);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(seen.is_sorted() && seen.len() > 12, "{seen:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn speakers_are_not_mixed_up() {
        let mut out = Vec::new();
        let mut decoder = None;
        crate::Reader::default()
            .push(include_bytes!("../tests/left-of-six-aac.mp4"), &mut |event| {
                if let Event::Frame(frame) = event {
                    let decoder = decoder.get_or_insert_with(|| sounds(&frame.track).unwrap());
                    decoder.decode(&frame.data, &mut out).unwrap();
                    assert_eq!(decoder.shape(), (48_000, 6));
                }
            })
            .unwrap();
        // Half a second, and what the encoder adds.
        assert!((24_000..28_000).contains(&(out.len() / 6)), "{}", out.len());
        let power = |at: usize| out.iter().skip(at).step_by(6).map(|value| value * value).sum::<f32>();
        assert!((1..6).all(|at| power(0) > 100.0 * power(at)), "{:?}", [0, 1, 2, 3, 4, 5].map(power));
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

    /// What a page does with a film of which any part can be had.
    struct Loader {
        player: Arc<Player>,
        news: Receiver<News>,
        /// Where each part began that it asked for.
        asked: Arc<Mutex<Vec<u64>>>,
        /// The most bytes that were there at once.
        most: Arc<Mutex<usize>>,
    }

    /// Loads a film in small pieces. The server sends no more than `piece` bytes
    /// for each request.
    fn loader(bytes: Vec<u8>, limit: usize, piece: usize, is_seen: bool) -> Loader {
        let (tell, all) = channel();
        let player = Arc::new(Player::new(true, Arc::new(move |news| _ = tell.send(news))).unwrap());
        player.set_watched(is_seen);
        player.set_parts(bytes.len() as u64);
        player.set_limit(limit);
        let (pass, news) = channel();
        let (asked, most) = (Arc::new(Mutex::new(vec![0])), Arc::new(Mutex::new(0)));
        let (weak, own_asked, own_most) = (Arc::downgrade(&player), asked.clone(), most.clone());
        std::thread::spawn(move || {
            let mut part = Some((0, 0, piece));
            while let Some(player) = weak.upgrade() {
                match all.recv_timeout(Duration::from_millis(u64::from(part.is_none()))) {
                    Ok(News::Load(next)) => {
                        part = next.map(|(run, from)| (run, from as usize, piece));
                        lock(&own_asked).extend(next.map(|(_, from)| from));
                    }
                    Ok(news) => _ = pass.send(news),
                    Err(_) => {}
                }
                if let Some((run, from, left)) = &mut part {
                    let end = bytes.len().min(*from + 500.min(*left));
                    if *from < end {
                        player.append_part(*run, bytes[*from..end].to_vec());
                        (*left, *from) = (*left - (end - *from), end);
                    } else {
                        player.end_part(*run);
                        part = None;
                    }
                }
                let kept = player.bytes();
                let mut most = lock(&own_most);
                *most = kept.max(*most);
            }
        });
        Loader { player, news, asked, most }
    }

    #[test]
    fn films_play_in_parts() {
        for (index, film) in films().enumerate() {
            for (limit, piece) in [(SEEN, usize::MAX), (SEEN, 3000), (film.len() / 2, usize::MAX)] {
                let Loader { player, news, asked, .. } = loader(film.to_vec(), limit, piece, true);
                wait_for(&news, &News::Picture);
                assert!(!is_white(&player, Instant::now()), "{index}");
                for (to, white) in [(1100, true), (300, false), (1900, false), (1050, true), (9000, false)] {
                    player.seek(to * SECOND / 1000);
                    wait_for(&news, &News::Seeked);
                    assert_eq!(is_white(&player, Instant::now()), white, "film {index}, {limit}, at {to}");
                }
                player.seek(0);
                wait_for(&news, &News::Seeked);
                player.set_rate(4.0);
                player.play();
                wait_for(&news, &News::Ended);
                let asked = lock(&asked);
                assert!(asked.len() < 200, "{index}: {asked:?}");
                assert!(piece > film.len() || asked.len() > film.len() / piece, "{asked:?}");
            }
        }
    }

    #[test]
    fn first_bytes_of_parts_always_fit() {
        let (tell, news) = channel();
        let player = Player::new(true, Arc::new(move |new| _ = tell.send(new))).unwrap();
        player.set_watched(true);
        player.set_parts(VP9.len() as u64);
        player.set_limit(10);
        assert!(player.append_part(0, VP9.to_vec()));
        player.end_part(0);
        wait_for(&news, &News::Picture);
    }

    #[test]
    fn lists_at_the_end_come_first() {
        let start = AV1.windows(4).position(|kind| kind == b"moov").unwrap() - 4;
        assert!(start > AV1.len() / 2);
        let Loader { player, news, asked, .. } = loader(AV1.to_vec(), SEEN, usize::MAX, true);
        wait_for(&news, &News::Ready(Ready::Enough));
        let asked = lock(&asked).clone();
        // The list may have come before anyone could say that it is needed first.
        assert!(asked.len() == 2 || asked.len() == 3 && asked[1] == start as u64, "{asked:?}");
        assert!(asked[asked.len() - 1] < 100, "{asked:?}");
        drop(player);
    }

    #[test]
    fn films_do_not_take_more_than_they_may() {
        const LIMIT: usize = 200_000;
        let mut parts = vec![webm::tests::start(&[webm::tests::film(1, "V_VP9", [64, 48])])];
        // A minute, with a part of a second in each cluster.
        parts.extend((0..240).map(|at| {
            let blocks = (0..4).map(|part| webm::tests::block(1, part * 62, 0x80, &[0; 2000]));
            webm::tests::cluster(at * 250, &blocks.collect::<Vec<_>>())
        }));
        let film = webm::tests::file(&parts);
        let Loader { player, news, asked, most } = loader(film.clone(), LIMIT, usize::MAX, false);
        // Nobody looks, so that it does not matter that nothing can be decoded.
        wait_for(&news, &News::Ready(Ready::Enough));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(lock(&asked).len(), 1);
        let kept = player.buffered();
        assert!(kept.len() == 1 && kept[0][1] < 10 * SECOND, "{kept:?}");
        player.set_rate(16.0);
        player.play();
        wait_for(&news, &News::Ended);
        assert!(lock(&asked).len() > 3);
        // Back to where nothing is anymore.
        player.pause();
        player.seek(SECOND);
        wait_for(&news, &News::Seeked);
        assert!(*lock(&most) < LIMIT * 3 / 2, "{}", lock(&most));
        // Those in pages that nobody sees give some back.
        player.set_limit(LIMIT / 4);
        std::thread::sleep(Duration::from_millis(300));
        assert!(player.bytes() < LIMIT / 2, "{}", player.bytes());
    }

    #[test]
    fn what_was_thrown_away_is_missing_again() {
        let mut state = State { is_file: true, is_complete: true, is_playing: true, ..State::default() };
        let mut buffer = Buffer::default();
        for part in 0..20 {
            let time = SECOND + part * SECOND / 10;
            let duration = SECOND / 10;
            buffer.add_part(Coded {
                track: Arc::default(),
                time,
                order: time,
                duration,
                is_key: true,
                discard: 0,
                run: 0,
                data: [0; 100].into(),
            });
        }
        buffer.settle();
        let over = Some(3 * SECOND);
        state.sound = Some(Lane { source: 0, track: Arc::default(), buffer, begins: 0, over });
        assert_eq!(state.missing(2 * SECOND), None);
        // Back to what is not there anymore, with no room for both.
        state.make_room(SECOND / 2, 1000, false);
        assert!(state.sound.as_ref().is_some_and(|lane| lane.buffer.end() < 2 * SECOND));
        assert_eq!(state.missing(SECOND / 2), Some(SECOND / 2));
        assert_eq!((state.missing(2 * SECOND), state.missing(3 * SECOND)), (Some(2 * SECOND), None));
        // Pictures have to be there up to the last one.
        std::mem::swap(&mut state.pictures, &mut state.sound);
        let track = Track { kind: Use::Pictures(Look::default()), ..Track::default() };
        state.pictures.as_mut().unwrap().track = track.into();
        assert_eq!(state.missing(9 * SECOND), Some(3 * SECOND - 1));
    }

    #[test]
    fn servers_that_send_nothing_end_it() {
        let Loader { news, player, .. } = loader(VP9.to_vec(), SEEN, 0, true);
        assert!(matches!(wait_for_failure(&news), Failure::Lost(_)));
        drop(player);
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
