//! Plays what it is given. One thread reads files and decodes sound, and
//! another one decodes pictures. Whoever has the player only gives orders.

use crate::buffer::{Buffer, Range};
use crate::clock::{Clock, RATE};
use crate::codec::{Pictures, Sounds, pictures, sounds};
use crate::mixer::Sound;
use crate::reader::Reader;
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
    /// What a source was asked for is done.
    Done(Done),
    /// The pictures have another size from now on.
    Size([u32; 2]),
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
}

/// A track that plays.
struct Lane {
    source: usize,
    track: Arc<Track>,
    buffer: Buffer,
}

impl Lane {
    /// What plays from the start on, even if it begins later. What scripts add
    /// is not from the start if it begins much later.
    fn first(&self, is_file: bool) -> Option<Range> {
        self.buffer.ranges().first().copied().filter(|[start, _]| is_file || *start <= SECOND)
    }

    /// Until when it can play from some time on.
    fn until(&self, time: Nanos, is_complete: bool, is_file: bool) -> Option<Nanos> {
        let ranges = self.buffer.ranges();
        let end = self.buffer.end();
        if is_complete && time >= end && !ranges.is_empty() {
            return Some(Nanos::MAX);
        }
        let first = self.first(is_file).filter(|[start, _]| time < *start);
        let [_, until] = self.buffer.range_at(time).or(first)?;
        Some(if is_complete && until == end { Nanos::MAX } else { until })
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
    /// The size of the pictures, as it was told.
    size: Option<[u32; 2]>,
}

impl State {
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
                None => *lane = Some(Lane { source, track: track.clone(), buffer: Buffer::default() }),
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
            if let Some(lane) = self.lanes(source).find(|lane| lane.track.number == number) {
                lane.buffer.add(frame);
            }
            return;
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
    /// How large it is shown.
    size: Option<[u32; 2]>,
    later: VecDeque<(Nanos, [u32; 2], Arc<Picture>)>,
    total: u64,
    dropped: u64,
}

/// MEASURING: how early pictures were ready, and why others were lost.
#[derive(Default)]
struct Notes { ready: HashMap<Nanos, Nanos>, lost_late: u32, lost_ready: u32, lag: Vec<f64>, gaps: Vec<f64>, margins: Vec<f64>, decode: Vec<f64>, looked: Option<Instant>, told: Option<Instant> }
static NOTES: Mutex<Option<Notes>> = Mutex::new(None);
fn spread(name: &str, values: &mut Vec<f64>) -> String {
    values.sort_by(f64::total_cmp);
    let at = |share: f64| values.get(((values.len() as f64 - 1.0) * share).max(0.0) as usize).copied().unwrap_or(0.0);
    let text = format!("{name} {:.1}/{:.1}/{:.1}/{:.1}/{:.1}", at(0.0), at(0.1), at(0.5), at(0.95), at(1.0));
    values.clear();
    text
}
fn with_notes(what: impl FnOnce(&mut Notes)) {
    let mut notes = lock(&NOTES);
    let notes = notes.get_or_insert_default();
    what(notes);
    if notes.told.get_or_insert_with(Instant::now).elapsed().as_secs() >= 5 {
        notes.told = Some(Instant::now());
        eprintln!("FILM lost: decoded late {}, ready in time {} | ms, least/10%/median/95%/most: {} | {} | {} | {}", notes.lost_late, notes.lost_ready,
            spread("lost pictures were due since", &mut notes.lag), spread("between looks", &mut notes.gaps), spread("ready before due", &mut notes.margins), spread("decoding", &mut notes.decode));
        (notes.lost_late, notes.lost_ready) = (0, 0);
        notes.ready.clear();
    }
}

impl Shown {
    /// Shows what is due. Returns whether something was.
    fn advance(&mut self, time: Nanos) -> bool {
        let mut due = 0;
        let all: Vec<Nanos> = self.later.iter().map(|(at, ..)| *at).filter(|at| *at <= time).collect();
        if std::thread::current().name() == Some("painter") {
            with_notes(|notes| {
                let now = Instant::now();
                if let Some(last) = notes.looked.replace(now) { notes.gaps.push((now - last).as_secs_f64() * 1e3); }
            });
        }
        if all.len() > 1 {
            with_notes(|notes| for at in &all[..all.len() - 1] {
                if notes.ready.get(at).is_some_and(|margin| *margin >= 0) { notes.lost_ready += 1 } else { notes.lost_late += 1 }
                notes.lag.push((time - at) as f64 / 1e6);
            });
        }
        while self.later.front().is_some_and(|(at, ..)| *at <= time) {
            if let Some((_, size, picture)) = self.later.pop_front() {
                (self.now, self.size) = (Some(picture), Some(size));
            }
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
        let sources = is_file.then_some((0, false)).into_iter().collect();
        let state = State { is_file, sources, rate: 1.0, is_watched: true, ..State::default() };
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
            done: Vec::new(),
            decoder: None,
            told_time: Instant::now(),
        };
        Builder::new().name("media".to_owned()).spawn(move || main.run())?;
        Ok(Self { shared, limits: Limits::default() })
    }

    /// Adds bytes for a source. A file only has source 0.
    pub fn append(&self, source: usize, bytes: Vec<u8>, append: Append) {
        self.shared.change(|state| state.inbox.push_back(Input::Bytes(source, bytes, append)));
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

    /// When the last frame ends.
    pub fn end(&self) -> Nanos {
        let state = lock(&self.shared.state);
        [&state.pictures, &state.sound].into_iter().flatten().map(|lane| lane.buffer.end()).max().unwrap_or(0)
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

    pub fn sound(&self) -> Sound {
        Sound::new(self.shared.clock.clone())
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
        let is_file = lock(&self.shared.state).is_file;
        let new = || if is_file { Reader::default() } else { Reader::strict() };
        let reader = self.readers.entry(source).or_insert_with(new);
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
        news.into_iter().for_each(|news| (self.shared.tell)(news));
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
            self.done.drain(..).for_each(|(done, _)| (self.shared.tell)(News::Done(done)));
            return IDLE;
        }
        let at = clock.now(now);
        let lanes = || [&state.pictures, &state.sound].into_iter().flatten();
        let until = |lane: &Lane| lane.until(at, state.is_complete, state.is_file);
        let until = lanes().map(until).reduce(|a, b| a.zip(b).map(|(a, b)| a.min(b))).flatten();
        let end = lanes().map(|lane| lane.buffer.end()).max().unwrap_or(0);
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
        if ready >= Ready::Current && has_picture && state.seeking.take().is_some() {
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
            let first = lane.first(state.is_file).map(|[start, _]| start);
            let next = next.cloned();
            let end =
                [&state.pictures, &state.sound].into_iter().flatten().map(|lane| lane.buffer.end()).max();
            // Films can go on after their sound, and begin before it.
            let silence = match (first, end) {
                (Some(first), _) if hearing.until < first && next.is_none() => first,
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
    jumps: Option<u64>,
    target: Nanos,
    /// Until when there were pictures before others came in place of them.
    after: Nanos,
    shown_at: Nanos,
    waiting: Vec<Decoded>,
    /// The last picture, in case nothing comes after it.
    newest: Option<([u32; 2], Arc<Picture>)>,
}

impl Seeing {
    fn run(mut self) {
        let mut aim =
            Aim { jumps: None, target: 0, after: Nanos::MIN, shown_at: 0, waiting: Vec::new(), newest: None };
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
                aim.jumps = None;
                drop(state);
                self.shared.wait(version, IDLE);
                continue;
            };
            if aim.jumps != Some(state.jumps) {
                (last, noticed) = (None, None);
                aim = Aim {
                    jumps: Some(state.jumps),
                    target: time,
                    after: Nanos::MIN,
                    shown_at: time,
                    waiting: Vec::new(),
                    newest: None,
                };
                lock(&self.shared.shown).later.clear();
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
                    let end = lane.buffer.end();
                    let is_after = state.is_complete && aim.target >= end;
                    let first = lane.first(state.is_file).map_or(Nanos::MIN, |[start, _]| start);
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
                if let Some((size, picture)) = aim.newest.take().filter(|_| is_last) {
                    self.show(picture, size, aim.jumps);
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
            let begun = Instant::now();
            let pictures = self.decode(&frame);
            with_notes(|notes| notes.decode.push(begun.elapsed().as_secs_f64() * 1e3));
            let pictures = match pictures {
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
            if aim.jumps != Some(state.jumps) {
                break;
            }
            if !state.has_picture {
                drop(state);
                // The first one is there from the start, even if it begins later.
                if end > aim.target || is_file && aim.target <= 0 {
                    self.show(picture, size, aim.jumps);
                } else {
                    aim.newest = Some((size, picture));
                }
                continue;
            }
            let now = self.shared.clock.now(Instant::now());
            let mut shown = lock(&self.shared.shown);
            if end < now && now - aim.shown_at < PATIENCE {
                shown.dropped += 1;
                with_notes(|notes| notes.lost_late += 1);
                continue;
            }
            with_notes(|notes| { notes.ready.insert(time, time - now); notes.margins.push((time - now) as f64 / 1e6); });
            aim.shown_at = time.max(now);
            shown.later.push_back((time, size, picture));
        }
    }

    /// Shows the picture for where it is.
    fn show(&self, picture: Arc<Picture>, size: [u32; 2], jumps: Option<u64>) {
        let is_right = self.shared.change(|state| {
            let is_right = jumps == Some(state.jumps);
            if is_right {
                (state.has_picture, state.had_picture) = (true, true);
                state.is_reading = true;
                let mut shown = lock(&self.shared.shown);
                (shown.now, shown.size) = (Some(picture), Some(size));
            }
            is_right
        });
        if is_right {
            (self.shared.tell)(News::Picture);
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

    /// The same, for the decoders of macOS.
    const H264: &[u8] = include_bytes!("../tests/flash-h264-aac.mp4");

    fn films() -> impl Iterator<Item = &'static [u8]> {
        [VP9, VP8].into_iter().chain(cfg!(target_os = "macos").then_some(H264))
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
        let (tell, news) = channel();
        let player = Player::new(false, Arc::new(move |new| _ = tell.send(new))).unwrap();
        player.add_source(0);
        player.append(0, VP9.to_vec(), Append::default());
        player.play();
        while player.position() < SECOND / 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        player.append(0, VP9.to_vec(), Append::default());
        while player.position() < 1100 * SECOND / 1000 {
            player.screen().picture(Instant::now());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(is_white(&player, Instant::now()));
        player.set_complete(true);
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

    #[cfg(target_os = "macos")]
    fn frames(bytes: &[u8]) -> Vec<Coded> {
        let mut frames = Vec::new();
        crate::Reader::default().push(bytes, &mut |event| if let Event::Frame(frame) = event { frames.push(frame) }).unwrap();
        frames
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn measure() {
        for path in std::env::var("FILES").unwrap().split(' ') {
            let frames = frames(&std::fs::read(path).unwrap());
            for is_film in [true, false] {
                let of: Vec<_> = frames.iter().filter(|f| matches!(f.track.kind, Use::Pictures(_)) == is_film).collect();
                let Some(first) = of.first() else { continue };
                let start = Instant::now();
                if is_film {
                    let mut decoder = pictures(&first.track).unwrap();
                    let (mut times, mut count) = (Vec::new(), 0);
                    for frame in &of { let t = Instant::now(); count += decoder.decode(&frame.data).unwrap().len(); times.push(t.elapsed().as_secs_f64() * 1e3); }
                    println!("RESULT {path}: {:?} {count} of {} pictures, {}", first.track.codec, of.len(), spread("ms", &mut times));
                } else {
                    let (mut decoder, mut out) = (sounds(&first.track).unwrap(), Vec::new());
                    for frame in &of { decoder.decode(&frame.data, &mut out).unwrap(); }
                    let (rate, channels) = decoder.shape();
                    let one: Vec<f64> = out.iter().step_by(channels).skip(out.len() / channels / 4).take(rate as usize / 10).map(|v| f64::from(*v)).collect();
                    let (mut a, mut b) = (0.0, 0.0);
                    for (i, v) in one.iter().enumerate() { let (s, c) = (std::f64::consts::TAU * 440.0 * i as f64 / f64::from(rate)).sin_cos(); a += v * s; b += v * c; }
                    let power = one.iter().map(|v| v * v).sum::<f64>();
                    println!("RESULT {path}: {:?} {:02x?} {rate} Hz {channels} speakers, {} packets, {} moments, a tone of 440: {:.3}, {:?}", first.track.codec, first.track.private, of.len(), out.len() / channels, 2.0 * (a * a + b * b) / power / one.len() as f64, start.elapsed());
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn harm() {
        let mut seed = 1u64;
        let mut next = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed as usize };
        let (mut fine, mut failed) = ([0; 2], [0; 2]);
        for bytes in [H264, include_bytes!("../tests/brighter-h264.mp4"), include_bytes!("../tests/left-of-six-aac.mp4")] {
            let frames = frames(bytes);
            for _ in 0..200 {
                let (mut film, mut voice) = (None, None);
                for frame in &frames {
                    let mut data = frame.data.to_vec();
                    for _ in 0..next() % 4 { let at = next() % data.len(); data[at] = next() as u8; }
                    if next() % 16 == 0 { data.truncate(next() % data.len()); }
                    let is_film = matches!(frame.track.kind, Use::Pictures(_));
                    let result = if is_film { film.get_or_insert_with(|| pictures(&frame.track).unwrap()).decode(&data).map(|_| ()) }
                        else { voice.get_or_insert_with(|| sounds(&frame.track).unwrap()).decode(&data, &mut Vec::new()) };
                    if result.is_ok() { fine[usize::from(is_film)] += 1 } else { failed[usize::from(is_film)] += 1 }
                }
            }
        }
        println!("RESULT broken packets of sound and film: {fine:?} were decoded, {failed:?} refused");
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
    #[ignore]
    fn frozen() {
        let bytes = std::fs::read(std::env::var("FILE").unwrap()).unwrap();
        let (tell, news) = channel();
        let player = Player::new(false, Arc::new(move |new| _ = tell.send(new))).unwrap();
        player.add_source(1);
        for part in bytes.chunks(300_000) {
            player.append(1, part.to_vec(), Append::default());
            wait_for_done(&news);
        }
        player.set_complete(true);
        println!("RESULT buffered {:?}", player.buffered());
        std::thread::sleep(Duration::from_millis(1500));
        player.play();
        for _ in 0..8 {
            for _ in 0..40 { std::thread::sleep(Duration::from_millis(10)); player.screen().picture(Instant::now()); }
            println!("RESULT at {:.2}, {:?} next {:?}", player.position() as f64 / 1e9, player.screen().counts(), player.screen().next(Instant::now()).map(|n| n - Instant::now()));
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
