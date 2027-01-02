//! What an `<audio>` or `<video>` does, going by
//! <https://html.spec.whatwg.org/multipage/media.html>. A [`Player`] on other
//! threads reads and decodes. This asks for files, and tells scripts.

use super::Failure as Error;
use super::controls::Look;
use super::parts::{self, Known};
use super::session;
use super::source::{self, Source};
use super::streaming;
use super::tracks::timeline;
use crate::cssom::observers;
use crate::dom::{events, mutation};
use crate::embedder::{Destination, Mode, Request, credentials};
use crate::html::{loads, policy};
use crate::post::{Rest, lock};
use crate::streams::{new_promise, queue_microtask, reject, resolve};
use crate::webaudio::Route;
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_dom::{MediaState, NodeId};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_media::{Answer, Append, Failure, News, Picture, Player, Ready, SECOND, Taker};
use spook_net::policies::Feature;
use spook_net::{Event, Loading, Response, ResponseKind};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

pub const EMPTY: u8 = 0;
const IDLE: u8 = 1;
const LOADING: u8 = 2;
const NO_SOURCE: u8 = 3;

const NETWORK: u8 = 2;
const DECODE: u8 = 3;
const NOT_SUPPORTED: u8 = 4;

/// How often scripts hear that more has come.
const PROGRESS: Duration = Duration::from_millis(350);
/// How long nothing may come before scripts hear of it.
const STALL: Duration = Duration::from_secs(3);
/// How many bytes a file can have in memory.
const MAX_FILE: u64 = 150 << 20;

enum PlaySettlement {
    Playing(Vec<Value>),
    Paused(Vec<Value>),
}

impl PlaySettlement {
    fn promises(&self) -> &[Value] {
        match self {
            Self::Playing(values) | Self::Paused(values) => values,
        }
    }

    fn settle(&self, cx: &mut Cx) {
        match self {
            Self::Playing(values) => {
                values.iter().for_each(|promise| resolve(cx, *promise, Value::Undefined));
            }
            Self::Paused(values) => reject_all(cx, values, "AbortError", "It was paused"),
        }
    }
}

/// An element with something to play, or that was asked about that.
pub struct Media {
    pub(super) node: NodeId,
    pub(super) object: ObjectId,
    pub(super) realm: Cell<u32>,
    pub(super) cues: timeline::Timeline,
    pub network: Cell<u8>,
    pub ready: Cell<Ready>,
    initial_tracks: RefCell<Vec<(NodeId, u64)>>,
    deferred_ready: Cell<Option<Ready>>,
    pub address: RefCell<String>,
    pub duration: Cell<f64>,
    size: Cell<Option<[u32; 2]>>,
    has_sound: Cell<Option<bool>>,
    pub is_paused: Cell<bool>,
    pub is_seeking: Cell<bool>,
    /// Whether nothing has come for a while.
    is_stalled: Cell<bool>,
    /// Whether scripts turned the sound off or on.
    muted: Cell<Option<bool>>,
    /// What the attribute says otherwise.
    starts_muted: Cell<bool>,
    pub volume: Cell<f64>,
    pub rate: Cell<f64>,
    pub usual_rate: Cell<f64>,
    /// Whether it starts by itself once enough is there.
    can_start: Cell<bool>,
    /// Whether the poster shows, if there is one.
    shows_poster: Cell<bool>,
    delays_load: Cell<bool>,
    /// Whether it told that the first picture is there.
    has_data: Cell<bool>,
    /// Where to begin.
    start: Cell<f64>,
    /// What was played, and since where it plays now.
    played: RefCell<Vec<[f64; 2]>>,
    played_from: Cell<Option<f64>>,
    /// The position that scripts were told, and in which task.
    told_position: Cell<Option<(u64, f64)>>,
    promises: RefCell<Vec<Value>>,
    settlements: RefCell<VecDeque<Rc<PlaySettlement>>>,
    next_callback: Cell<u32>,
    callbacks: RefCell<VecDeque<(u32, Value)>>,
    last_frame: Cell<u64>,
    /// The node before the resource selection pointer. While fetching this
    /// is the candidate, unless removed; while waiting it can be any child.
    candidate: Cell<Option<NodeId>>,
    /// Whether `candidate` only says where to go on, as the `<source>` was taken
    /// out or none is left to try.
    is_candidate_gone: Cell<bool>,
    /// Whether it waits for another `<source>`.
    wants_source: Cell<bool>,
    /// Whether it waits until it is near to what the user sees.
    is_lazy: Cell<bool>,
    is_near: Cell<bool>,
    /// The layouts and scroll positions that it was looked at in.
    seen: Cell<Option<[[u64; 2]; 2]>>,
    /// Counts what was loaded. News about what came before does not matter.
    run: Cell<u64>,
    player: RefCell<Option<Arc<Player>>>,
    file: RefCell<Option<File>>,
    /// The `MediaSource` that gives it what it plays, instead of a file.
    source: RefCell<Option<(Value, Rc<Source>)>>,
    /// What the address in `src` stood for when that was set. It may be gone
    /// before it is time to load.
    found: Cell<Option<Value>>,
    /// What `srcObject` is.
    pub given: Cell<Option<Value>>,
    is_clean: Cell<bool>,
    /// The opposite of that, which the network tells other threads at once.
    is_foreign: RefCell<Arc<AtomicBool>>,
    /// Where the sound goes instead of the mixer.
    route: RefCell<Option<Route>>,
    /// Whether it shows pictures at all.
    pub is_seen: Cell<bool>,
    /// What it plays instead of a file. The object of the element keeps it.
    pub stream: Cell<Option<ObjectId>>,
    /// Who takes the tracks of that to the player, by their numbers.
    pub takers: RefCell<Vec<(u64, Taker)>>,
}

/// What it loads.
struct File {
    url: Url,
    /// The initial preload suspension must finish before the first request.
    suspending: bool,
    /// What the answers said, for parts that come later.
    known: Arc<Mutex<Option<Known>>>,
    /// Whether the player says which parts it needs. That is known before the
    /// first of the bytes.
    has_parts: Arc<AtomicBool>,
    /// Counts requests. News about old ones does not matter.
    count: u64,
    /// Dropping it stops that.
    loading: Option<Loading>,
    /// Per request, updated on the network thread even between progress events.
    /// None after a stall notification, until more bytes arrive.
    last_data: Arc<Mutex<Option<Instant>>>,
    /// How many bytes came.
    size: Arc<AtomicU64>,
    is_complete: bool,
}

/// The players of a page, and the addresses of `MediaSource`s, with the windows
/// that made them.
#[derive(Default)]
pub struct Players(RefCell<HashMap<NodeId, Rc<Media>>>, RefCell<HashMap<String, (Value, u32)>>);

impl Players {
    pub fn all(&self) -> Vec<(NodeId, Rc<Media>)> {
        self.0.borrow().iter().map(|(node, media)| (*node, media.clone())).collect()
    }

    pub fn of(&self, node: NodeId) -> Option<Rc<Media>> {
        self.0.borrow().get(&node).cloned()
    }

    /// Makes a `MediaSource` known by an address.
    pub fn name(&self, address: String, source: Value, realm: u32) {
        self.1.borrow_mut().insert(address, (source, realm));
    }

    pub fn forget(&self, address: &str) {
        self.1.borrow_mut().remove(address);
    }

    fn named(&self, address: &Url) -> Option<Value> {
        let mut address = address.clone();
        address.set_fragment(None);
        self.1.borrow().get(address.as_str()).map(|(source, _)| *source)
    }

    /// Those that play stay, even if nothing refers to them:
    /// <https://html.spec.whatwg.org/multipage/media.html#best-practices-for-implementors-of-media-elements>
    pub fn trace(&self, tracer: &mut Tracer) {
        for media in self.0.borrow().values() {
            if !media.is_paused.get() || media.delays_load.get() || media.network.get() == LOADING {
                tracer.object(media.object);
            }
            media.promises.borrow().iter().for_each(|promise| tracer.value(*promise));
            for batch in media.settlements.borrow().iter() {
                batch.promises().iter().for_each(|promise| tracer.value(*promise));
            }
            // Partial collections skip DOM traversal, including old wrappers
            // that acquired a new callback since the last full collection.
            if tracer.is_partial() {
                media.trace_callbacks(tracer);
                media.trace_route(tracer);
            }
        }
        self.1.borrow().values().for_each(|(source, _)| tracer.value(*source));
    }

    /// A queued function can close over the video itself. Trace that edge
    /// from the wrapper, so paused, detached cycles can be collected.
    pub fn trace_node(&self, node: NodeId, tracer: &mut Tracer) {
        if let Some(media) = self.0.borrow().get(&node) {
            media.trace_callbacks(tracer);
            media.trace_route(tracer);
        }
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.0.borrow_mut().retain(|_, media| is_live(media.object));
    }

    /// A child window can register a function on another document's video.
    pub(crate) fn discard_callbacks(&self, discarded: impl Fn(Value) -> bool) {
        for media in self.0.borrow().values() {
            media.callbacks.borrow_mut().retain(|&(_, callback)| !discarded(callback));
        }
    }

    /// Ends those in windows that `is_over` finds.
    pub fn close(&self, is_over: impl Fn(u32) -> bool) {
        self.0.borrow_mut().retain(|_, media| !is_over(media.realm.get()));
        self.1.borrow_mut().retain(|_, (_, realm)| !is_over(*realm));
    }

    /// Whether the load event of a window waits for one.
    pub fn delay_load(&self, realm: u32) -> bool {
        self.0.borrow().values().any(|media| media.realm.get() == realm && media.delays_load.get())
    }

    /// Those that play a stream.
    pub fn streaming(&self) -> Vec<Rc<Media>> {
        self.0.borrow().values().filter(|media| media.is_streaming()).cloned().collect()
    }

    /// Whether some wait until the user is near.
    pub fn has_lazy(&self) -> bool {
        self.0.borrow().values().any(|media| media.is_lazy.get())
    }

    /// Whether any play that must not go on once their frame is hidden.
    pub fn may_have_to_pause(&self, world: &World) -> bool {
        self.0.borrow().values().any(|media| !media.is_paused.get() && !plays_hidden(world, media))
    }

    /// Whether anyone can see the page.
    pub fn watch(&self, is_watched: bool) {
        for media in self.0.borrow().values() {
            media.with(|player| {
                player.set_watched(is_watched && media.is_seen.get());
                player.set_unseen(!is_watched);
                if !is_watched && !media.callbacks.borrow().is_empty() {
                    // A picture may have arrived before the last render turn.
                    // Don't deliver it as a new presentation on return.
                    media.last_frame.set(player.screen().presentation().map_or(0, |(n, ..)| n));
                }
            });
        }
    }

    pub(crate) fn wants_video_frame(&self, world: &World) -> bool {
        self.0.borrow().values().any(|media| {
            !media.callbacks.borrow().is_empty()
                && media.has_frame_owner(world)
                && media.with(|player| {
                    let screen = player.screen();
                    screen.presentation().is_some_and(|(n, ..)| n != media.last_frame.get())
                        || (!media.is_paused.get() && screen.next(Instant::now()).is_some())
                }) == Some(true)
        })
    }

    /// Tells those whose file stopped coming. Returns when to look again, if one
    /// still loads: <https://html.spec.whatwg.org/multipage/media.html#media-element-stall-timeout>
    pub(crate) fn check_stalls(&self, world: &World) -> Option<Duration> {
        let now = Instant::now();
        let mut next = None;
        for media in self.0.borrow().values() {
            if media.network.get() != LOADING {
                continue;
            }
            let file = media.file.borrow();
            let Some(file) = file.as_ref().filter(|file| file.loading.is_some()) else { continue };
            let mut last = lock(&file.last_data);
            let Some(at) = *last else { continue };
            let wait = STALL.saturating_sub(now.saturating_duration_since(at));
            next = Some(wait.min(next.unwrap_or(STALL)));
            if wait.is_zero() {
                *last = None;
                let (run, turn) = (media.run.get(), file.count);
                later_in(world, media, move |cx, media| {
                    let active = media.file.borrow().as_ref().is_some_and(|file| {
                        file.count == turn && file.loading.is_some() && lock(&file.last_data).is_none()
                    });
                    if media.run.get() == run && media.network.get() == LOADING && active {
                        media.is_stalled.set(true);
                        show_state(cx, media);
                        fire(cx, media, "stalled");
                    }
                });
            }
        }
        next
    }

    pub fn rest(&self) -> Rest {
        let rest = |media: &Rc<Media>| {
            let is_loading = match &*media.source.borrow() {
                Some((_, source)) => source.is_busy(),
                None => media.network.get() == LOADING && media.ready.get() < Ready::Current,
            };
            if is_loading || media.is_seeking.get() || media.with(Player::is_busy) == Some(true) {
                Rest::Never
            } else if media.is_paused.get() {
                Rest::Forever
            } else {
                Rest::Until(Instant::now() + Duration::from_secs(1))
            }
        };
        self.0.borrow().values().map(rest).min().unwrap_or(Rest::Forever)
    }
}

pub fn request_video_frame(cx: &mut Cx) -> JsResult {
    let callback = cx.function(0)?;
    let media = super::media(cx)?;
    let id = media.next_callback.get().wrapping_add(1);
    media.next_callback.set(id);
    let mut callbacks = media.callbacks.borrow_mut();
    let first = callbacks.is_empty();
    if first {
        let shown = media.with(|p| p.screen().presentation()).flatten();
        media.last_frame.set(shown.map_or(0, |(number, ..)| number));
    }
    callbacks.push_back((id, callback));
    drop(callbacks);
    if first && !cx.world.embedder.is_hidden() && media.has_frame_owner(&cx.world) {
        cx.world.embedder.wake_for_frame();
    }
    Ok(f64::from(id).into())
}

pub fn cancel_video_frame(cx: &mut Cx) -> JsResult {
    let id = cx.ulong(0)?;
    let node = cx.this_node()?;
    if let Some(media) = cx.world.players.of(node) {
        media.callbacks.borrow_mut().retain(|(key, _)| *key != id);
    }
    Ok(Value::Undefined)
}

/// Snapshot every ready element before invoking script. A callback can cancel
/// another entry, request a later frame or even replace the player's source.
pub fn run_video_frames(cx: &mut Cx) {
    let now = cx.world.frame_time();
    let mut ready = Vec::new();
    for (_, media) in cx.world.players.all() {
        if media.callbacks.borrow().is_empty() || !media.has_frame_owner(&cx.world) {
            continue;
        }
        let Some(window) = cx.world.window_in(media.realm.get()) else { continue };
        if window.is_closed.get()
            || window.is_stopped()
            || window.view.is_hidden()
            || !window.rendering.has_frames()
        {
            continue;
        }
        let Some(screen) = media.with(Player::screen) else { continue };
        screen.picture(now);
        let Some((number, time, size, presented)) = screen.timed_presentation() else { continue };
        if media.last_frame.get() == number {
            continue;
        }
        let last = media.next_callback.get();
        let stamp = window.timeline.time_of(now);
        // A decoder update can race the start of this rendering turn.
        // Keep the document's time precision and never report a future sample.
        let presentation = window.timeline.time_of(presented.min(now));
        cx.hold(&[Value::Object(media.object)]);
        ready.push((media, window, last, stamp, presentation, number, time, size));
    }
    for (media, window, last, stamp, presentation, number, time, [width, height]) in ready {
        loop {
            // A previous callback can remove this frame or adopt its video.
            // Never dispatch a snapshot against a different document clock.
            if window.is_closed.get()
                || media.realm.get() != window.realm
                || !media.has_frame_owner(&cx.world)
            {
                break;
            }
            let callback = {
                let mut callbacks = media.callbacks.borrow_mut();
                let Some(&(id, callback)) = callbacks.front() else { break };
                if last.wrapping_sub(id) > i32::MAX as u32 {
                    break;
                }
                media.last_frame.set(number);
                callbacks.pop_front();
                callback
            };
            cx.hold(&[callback]);
            let metadata = cx.vm.new_object();
            cx.put(metadata, "presentationTime", presentation.into());
            cx.put(metadata, "expectedDisplayTime", stamp.into());
            cx.put(metadata, "width", (width as f64).into());
            cx.put(metadata, "height", (height as f64).into());
            cx.put(metadata, "mediaTime", seconds(time).into());
            cx.put(metadata, "presentedFrames", (number as f64).into());
            cx.call_back(callback, Value::Undefined, &[stamp.into(), metadata.into()]);
        }
    }
}

pub fn seconds(time: i64) -> f64 {
    time as f64 / SECOND as f64
}

pub fn nanos(time: f64) -> i64 {
    (time * SECOND as f64).round() as i64
}

impl Media {
    fn has_frame_owner(&self, world: &World) -> bool {
        // A document created without a browsing context has no render turns.
        world.info(self.node).realm.get() == Some(self.realm.get())
    }

    fn trace_callbacks(&self, tracer: &mut Tracer) {
        for &(_, callback) in self.callbacks.borrow().iter() {
            tracer.value(callback);
        }
    }

    /// The graph that the sound goes to stays with the element.
    fn trace_route(&self, tracer: &mut Tracer) {
        if let Some(route) = &*self.route.borrow() {
            route.trace(tracer);
        }
    }

    pub fn with<T>(&self, use_it: impl FnOnce(&Player) -> T) -> Option<T> {
        self.player.borrow().as_deref().map(use_it)
    }

    pub fn player(&self) -> Option<Arc<Player>> {
        self.player.borrow().clone()
    }

    pub fn is_streaming(&self) -> bool {
        self.stream.get().is_some()
    }

    pub fn position(&self) -> f64 {
        match self.ready.get() {
            Ready::Nothing => self.start.get(),
            _ => self.with(|player| seconds(player.position())).unwrap_or(0.0),
        }
    }

    /// The position as scripts see it, which does not change while one runs:
    /// <https://html.spec.whatwg.org/multipage/media.html#official-playback-position>
    pub fn official_position(&self, task: u64) -> f64 {
        match self.told_position.get() {
            Some((known, position)) if known == task => position,
            _ => {
                let position = self.position();
                self.told_position.set(Some((task, position)));
                position
            }
        }
    }

    fn at_resource_end(&self) -> bool {
        self.ready.get() >= Ready::Metadata && self.position() >= self.duration.get()
    }

    pub(super) fn ended_playback(&self, cx: &Cx) -> bool {
        // The clock reaches the resource boundary even when looping. Cue
        // callbacks can observe that position before the loop seek starts.
        self.at_resource_end() && !loops(cx, self)
    }

    pub fn buffered(&self) -> Vec<[f64; 2]> {
        let ranges = self.with(Player::buffered).unwrap_or_default();
        ranges.into_iter().map(|range| range.map(seconds)).collect()
    }

    pub fn seekable(&self) -> Vec<[f64; 2]> {
        let duration = self.duration.get();
        let has_live = self.source.borrow().as_ref().is_some_and(|(_, source)| source.live().is_some());
        match self.ready.get() {
            Ready::Nothing if !(has_live && duration == f64::INFINITY) => Vec::new(),
            // It is only there once.
            _ if self.is_streaming() => Vec::new(),
            _ if duration.is_finite() => vec![[0.0, duration]],
            _ => {
                let there = self.buffered();
                let [start, end] = [there.first().map(|range| range[0]), there.last().map(|range| range[1])];
                match &*self.source.borrow() {
                    // <https://w3c.github.io/media-source/#htmlmediaelement-extensions-seekable>
                    Some((_, source)) => match source.live() {
                        Some(live) => {
                            vec![[
                                start.map_or(live[0], |at| at.min(live[0])),
                                end.map_or(live[1], |at| at.max(live[1])),
                            ]]
                        }
                        None => end.map(|end| [0.0, end]).into_iter().collect(),
                    },
                    None => there,
                }
            }
        }
    }

    pub fn played(&self, task: u64) -> Vec<[f64; 2]> {
        let mut ranges = self.played.borrow().clone();
        if let Some(from) = self.played_from.get() {
            add_range(&mut ranges, [from, self.official_position(task).max(from)]);
        }
        ranges
    }

    /// It stops here, or goes on elsewhere.
    fn note_played(&self, is_playing: bool) {
        if is_playing {
            // Repeated play() calls and delayed readiness notifications do
            // not split one continuous interval into two clock samples.
            if self.played_from.get().is_none() {
                self.played_from.set(Some(self.position()));
            }
        } else if let Some(from) = self.played_from.take() {
            add_range(&mut self.played.borrow_mut(), [from, self.position()]);
        }
    }

    pub fn shown_size(&self) -> [f64; 2] {
        self.size.get().unwrap_or_default().map(f64::from)
    }

    pub fn counts(&self) -> [u64; 2] {
        self.with(|player| player.screen().counts()).unwrap_or_default()
    }

    pub fn is_muted(&self) -> bool {
        self.muted.get().unwrap_or(self.starts_muted.get())
    }

    /// What its controls show.
    pub fn look(&self) -> Look {
        let position = self.position();
        let known = self.buffered().into_iter().find(|range| range[0] <= position && position <= range[1]);
        Look {
            is_film: self.is_seen.get(),
            is_playing: !self.is_paused.get() && !self.at_resource_end(),
            has_sound: self.has_sound.get() != Some(false),
            position,
            range: self.seekable().last().copied().unwrap_or_default(),
            buffered: known.map_or(position, |range| range[1]),
            volume: if self.is_muted() { 0.0 } else { self.volume.get() },
        }
    }

    pub fn has_route(&self) -> bool {
        self.route.borrow().is_some()
    }

    /// Gives a graph the sound, if it plays. While the graph does not go on,
    /// this plays without any sound.
    pub fn follow_route(&self) {
        let route = self.route.borrow();
        let Some(route) = &*route else { return };
        let wants_sound = !self.is_paused.get() && !self.is_silent() && route.is_running();
        let sound = self.with(Player::sound).filter(|_| wants_sound);
        let is_heard = sound.is_some();
        route.play(sound.map(|sound| (sound, self.is_foreign.borrow().clone())));
        self.with(|player| player.set_audible(is_heard));
    }

    /// There is no player any more.
    fn rest_route(&self) {
        if let Some(route) = &*self.route.borrow() {
            route.play(None);
        }
    }

    fn is_silent(&self) -> bool {
        self.is_muted() || self.volume.get() == 0.0 || self.has_sound.get() == Some(false)
    }
}

fn add_range(ranges: &mut Vec<[f64; 2]>, [mut start, mut end]: [f64; 2]) {
    if start >= end {
        return;
    }
    ranges.retain(|range| {
        let is_apart = range[1] < start || range[0] > end;
        if !is_apart {
            (start, end) = (start.min(range[0]), end.max(range[1]));
        }
        is_apart
    });
    let place = ranges.partition_point(|range| range[0] < start);
    ranges.insert(place, [start, end]);
}

/// The player of an element, which starts to be there with this.
pub fn media(cx: &mut Cx, node: NodeId) -> JsResult<Rc<Media>> {
    if let Some(media) = cx.world.players.of(node) {
        return Ok(media);
    }
    let Value::Object(object) = cx.wrap(node)? else { return cx.type_error("That is no element") };
    let media = Rc::new(Media {
        node,
        object,
        realm: Cell::new(cx.world.window_for(node).unwrap_or_else(|| cx.window()).realm),
        cues: timeline::Timeline::default(),
        network: Cell::new(EMPTY),
        ready: Cell::new(Ready::Nothing),
        initial_tracks: RefCell::default(),
        deferred_ready: Cell::new(None),
        address: RefCell::default(),
        duration: Cell::new(f64::NAN),
        size: Cell::new(None),
        has_sound: Cell::new(None),
        is_paused: Cell::new(true),
        is_seeking: Cell::new(false),
        is_stalled: Cell::new(false),
        muted: Cell::new(None),
        starts_muted: Cell::new(has_attribute(cx, node, "muted")),
        volume: Cell::new(1.0),
        rate: Cell::new(1.0),
        usual_rate: Cell::new(1.0),
        can_start: Cell::new(true),
        shows_poster: Cell::new(true),
        delays_load: Cell::new(false),
        has_data: Cell::new(false),
        start: Cell::new(0.0),
        played: RefCell::default(),
        played_from: Cell::new(None),
        told_position: Cell::new(None),
        promises: RefCell::default(),
        settlements: RefCell::default(),
        next_callback: Cell::new(0),
        callbacks: RefCell::default(),
        last_frame: Cell::new(0),
        candidate: Cell::new(None),
        is_candidate_gone: Cell::new(false),
        wants_source: Cell::new(false),
        is_lazy: Cell::new(false),
        is_near: Cell::new(false),
        seen: Cell::new(None),
        run: Cell::new(0),
        player: RefCell::default(),
        file: RefCell::default(),
        source: RefCell::default(),
        found: Cell::new(None),
        given: Cell::new(None),
        is_clean: Cell::new(true),
        is_foreign: RefCell::default(),
        route: RefCell::default(),
        is_seen: Cell::new(false),
        stream: Cell::new(None),
        takers: RefCell::default(),
    });
    cx.world.players.0.borrow_mut().insert(node, media.clone());
    Ok(media)
}

// What selectors know of it.

/// Tells style sheets how it is now.
fn show_state(cx: &Cx, media: &Media) {
    let plays = !media.is_paused.get();
    let is_buffering = plays && media.network.get() == LOADING && media.ready.get() <= Ready::Current;
    let state = MediaState {
        plays,
        is_seeking: media.is_seeking.get(),
        is_muted: media.is_muted(),
        is_buffering,
        is_stalled: is_buffering && media.is_stalled.get(),
    };
    let mut document = cx.world.document.borrow_mut();
    // Only what is new may have other styles.
    if document.element(media.node).is_some_and(|element| element.media_state() != state)
        && let Some(element) = document.element_mut(media.node)
    {
        element.extra_mut().media = Some(state);
    }
    drop(document);
    session::changed(cx);
}

fn set_network(cx: &Cx, media: &Media, network: u8) {
    media.network.set(network);
    show_state(cx, media);
}

// What the document does.

fn attribute(cx: &Cx, node: NodeId, name: &str) -> Option<String> {
    let document = cx.world.document.borrow();
    let mut all = document.element(node)?.attributes.iter();
    all.find(|own| own.namespace.is_none() && own.name == name).map(|own| own.value.clone())
}

pub(super) fn has_attribute(cx: &Cx, node: NodeId, name: &str) -> bool {
    attribute(cx, node, name).is_some()
}

/// The player and callback handles belong to the element. Its rendering
/// timeline and window lifetime follow the destination document.
pub fn adopted(cx: &Cx, node: NodeId) {
    super::tracks::media_adopted(cx, node);
    let Some(media) = cx.world.players.of(node) else { return };
    let Some(window) = cx.world.window_for(node) else { return };
    media.realm.set(window.realm);
    if !media.callbacks.borrow().is_empty() && !window.view.is_hidden() {
        window.view.wake_for_frame();
    }
}

/// An element with something to play came into a document.
pub fn connected(cx: &mut Cx, node: NodeId) {
    if let Some(media) = cx.world.players.of(node) {
        timeline::schedule(cx, &media);
    }
    let is_new = cx.world.players.of(node).is_none_or(|media| media.network.get() == EMPTY);
    if is_new
        && (has_attribute(cx, node, "src") || first_source(cx, node, None).is_some())
        && let Ok(media) = media(cx, node)
        && media.network.get() == EMPTY
    {
        select(cx, &media);
    }
}

/// Finds what the parser added. A `<source>` can come later than what it is in.
pub fn find_new(cx: &mut Cx, new: &[NodeId]) {
    let mut found: Vec<NodeId> = {
        let tree = cx.world.document.borrow();
        let is_media = |node: &NodeId| {
            tree.element(*node).is_some_and(|element| element.is_html("video") || element.is_html("audio"))
        };
        let is_source = |node: NodeId| tree.element(node).is_some_and(|element| element.is_html("source"));
        let of = |node: &NodeId| if is_source(*node) { tree.parent(*node) } else { Some(*node) };
        new.iter().filter_map(of).filter(is_media).collect()
    };
    found.dedup();
    for node in found {
        connected(cx, node);
        if cx.world.players.of(node).is_some_and(|media| media.wants_source.get()) {
            children_changed(cx, node);
        }
    }
}

/// It was taken out, and may be put in elsewhere.
pub fn disconnected(cx: &mut Cx, node: NodeId) {
    let Some(media) = cx.world.players.of(node) else { return };
    timeline::reset(cx, &media);
    if media.is_paused.get() {
        return;
    }
    queue_microtask(cx, vec![media.object.into()], |cx, values| {
        let Some(node) = cx.node_of(values[0]) else { return };
        if !cx.world.document.borrow().is_connected(node)
            && let Some(media) = cx.world.players.of(node)
        {
            pause(cx, &media);
        }
    });
}

pub fn attribute_changed(cx: &mut Cx, node: NodeId, name: &str, new: Option<&str>) {
    match name {
        "src" if new.is_some() => {
            if let Ok(media) = media(cx, node) {
                load(cx, &media);
            }
        }
        "autoplay" if new.is_some() => {
            if let Some(media) = cx.world.players.of(node) {
                start_if_wanted(cx, &media);
            }
        }
        "muted" => {
            if let Some(media) = cx.world.players.of(node) {
                let was_muted = media.is_muted();
                media.starts_muted.set(new.is_some());
                // The content attribute is only the default. An explicit
                // muted property (including false) takes precedence. No event
                // tells of the default.
                if was_muted != media.is_muted() {
                    follow_volume(cx, &media);
                }
                show_state(cx, &media);
            }
        }
        "loading" if !new.is_some_and(is_lazy) => {
            if let Some(media) = cx.world.players.of(node) {
                wake(cx, &media);
            }
        }
        "preload" => {
            if let Some(media) = cx.world.players.of(node) {
                fetch_on(cx, &media);
            }
        }
        _ => {}
    }
}

/// A `<source>` may have come.
pub fn children_changed(cx: &mut Cx, node: NodeId) {
    if has_attribute(cx, node, "src") {
        return;
    }
    if let Some(media) = cx.world.players.of(node)
        && media.wants_source.get()
    {
        // Even trailing text moves the pointer. Insertions before that
        // position must not be tried when another source arrives later.
        if media.candidate.get() == cx.world.document.borrow().last_child(node) {
            return;
        }
        media.wants_source.set(false);
        // The load event must not come first. The state changes only once the
        // script is done.
        media.delays_load.set(!may_wait(cx, &media));
        let run = media.run.get();
        queue_microtask(cx, vec![media.object.into()], move |cx, values| {
            let media = cx.node_of(values[0]).and_then(|node| cx.world.players.of(node));
            if let Some(media) = media.filter(|media| media.run.get() == run) {
                set_network(cx, &media, LOADING);
                let realm = media.realm.get();
                cx.in_realm(realm, |cx| next_source(cx, &media));
            }
        });
        cx.world.embedder.wake_after(Duration::ZERO);
        return;
    }
    if first_source(cx, node, None).is_none() {
        return;
    }
    let Ok(media) = media(cx, node) else { return };
    if media.network.get() == EMPTY {
        select(cx, &media);
    }
}

/// A node leaves its parent. If that is the `<source>` that is tried, the next
/// one is that after it.
pub fn removing(cx: &Cx, node: NodeId) {
    let document = cx.world.document.borrow();
    let Some(media) = document.parent(node).and_then(|parent| cx.world.players.of(parent)) else { return };
    if media.candidate.get() == Some(node) {
        media.candidate.set(document.previous_sibling(node));
        media.is_candidate_gone.set(true);
    }
}

/// The same for `moveBefore()`. A `<source>` that is tried stays that if it only
/// changes places with its siblings.
pub fn moving(cx: &Cx, node: NodeId, parent: NodeId) {
    let old = cx.world.document.borrow().parent(node);
    let media = old.and_then(|old| cx.world.players.of(old));
    if media.is_some_and(|media| old != Some(parent) || media.is_candidate_gone.get()) {
        removing(cx, node);
    }
}

/// The first `<source>` in an element, or the first after another one.
fn first_source(cx: &Cx, node: NodeId, after: Option<NodeId>) -> Option<NodeId> {
    let document = cx.world.document.borrow();
    let mut children = document.children(node);
    if let Some(after) = after {
        children.find(|child| *child == after)?;
    }
    children.find(|child| document.element(*child).is_some_and(|child| child.is_html("source")))
}

// Events.

/// Runs something as a task, if the element still belongs to an open window.
pub(super) fn later(cx: &Cx, media: &Rc<Media>, run: impl FnOnce(&mut Cx, &Rc<Media>) + 'static) {
    later_in(&cx.world, media, run);
}

fn later_in(world: &World, media: &Rc<Media>, run: impl FnOnce(&mut Cx, &Rc<Media>) + 'static) {
    let (window, media) = (world.window_of(media.realm.get()), media.clone());
    world.queue_for(Some(&window), vec![media.object.into()], move |cx, _| run(cx, &media));
}

fn fire(cx: &mut Cx, media: &Media, name: &str) {
    events::fire(cx, media.object.into(), name, false, false);
}

/// Sends an event soon, unless something else is loaded until then.
pub fn fire_soon(cx: &Cx, media: &Rc<Media>, name: &'static str) {
    let run = media.run.get();
    later(cx, media, move |cx, media| {
        if media.run.get() == run {
            fire(cx, media, name);
        }
    });
}

// Loading.

/// <https://html.spec.whatwg.org/multipage/media.html#media-element-load-algorithm>
pub fn load(cx: &mut Cx, media: &Rc<Media>) {
    media.told_position.take();
    // Finish outcomes already decided by play/pause in task order before
    // aborting requests that are still waiting for data. Keep later batches
    // traced while allocating exceptions for the current one.
    loop {
        let Some(batch) = media.settlements.borrow_mut().pop_front() else { break };
        cx.hold(batch.promises());
        batch.settle(cx);
    }
    let network = media.network.get();
    timeline::reset(cx, media);
    media.initial_tracks.borrow_mut().clear();
    media.deferred_ready.set(None);
    // What is still on its way about the old one does not count anymore, except
    // for those that wait for it.
    media.run.set(media.run.get() + 1);
    media.wants_source.set(false);
    media.is_lazy.set(false);
    media.is_stalled.set(false);
    media.file.take();
    media.takers.take();
    let source = media.source.take();
    if let Some((source, _)) = source {
        source::closed(cx, source);
    }
    let had_player = media.player.take().is_some();
    media.rest_route();
    if had_player {
        cx.view_of(media.node).show_film(media.node, None);
    }
    if matches!(network, LOADING | IDLE) {
        fire_soon(cx, media, "abort");
    }
    if network != EMPTY {
        fire_soon(cx, media, "emptied");
        media.ready.set(Ready::Nothing);
        if !media.is_paused.replace(true) {
            reject_plays(cx, media, "AbortError", "Something else is loaded");
        }
        media.is_seeking.set(false);
        let had_time = media.duration.replace(f64::NAN);
        media.start.set(0.0);
        if had_time > 0.0 {
            fire_soon(cx, media, "timeupdate");
        }
    }
    media.size.take();
    media.has_sound.take();
    media.played_from.take();
    media.played.take();
    media.has_data.set(false);
    if !media.is_streaming() && media.rate.replace(media.usual_rate.get()) != media.usual_rate.get() {
        fire_soon(cx, media, "ratechange");
    }
    cx.set_cached_in(media.object.into(), "error", Value::Null);
    media.can_start.set(true);
    select(cx, media);
}

/// <https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm>
fn select(cx: &mut Cx, media: &Rc<Media>) {
    set_network(cx, media, NO_SOURCE);
    media.shows_poster.set(true);
    media.is_near.set(false);
    media.delays_load.set(!may_wait(cx, media));
    let address = attribute(cx, media.node, "src").and_then(|address| cx.world.resolve(media.node, &address));
    let found = address.and_then(|address| cx.world.players.named(&address));
    if let Some(source) = found {
        cx.set_cached_in(media.object.into(), "mediaSource", source);
    }
    media.found.set(found);
    let run = media.run.get();
    queue_microtask(cx, vec![media.object.into()], move |cx, values| {
        let media = cx.node_of(values[0]).and_then(|node| cx.world.players.of(node));
        if let Some(media) = media.filter(|media| media.run.get() == run) {
            let realm = media.realm.get();
            cx.in_realm(realm, |cx| select_now(cx, &media));
        }
    });
    cx.world.embedder.wake_after(Duration::ZERO);
}

/// Whether a `loading` attribute says to wait.
fn is_lazy(value: &str) -> bool {
    value.eq_ignore_ascii_case("lazy")
}

/// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#will-lazy-load-element-steps>
fn may_wait(cx: &Cx, media: &Media) -> bool {
    // play() can precede the selection microtask, before wake() sees is_lazy.
    media.is_paused.get()
        && !media.is_near.get()
        && attribute(cx, media.node, "loading").is_some_and(|value| is_lazy(&value))
}

/// Goes on with one that waited until the user is near.
fn wake(cx: &mut Cx, media: &Rc<Media>) {
    if media.is_lazy.replace(false) {
        media.is_near.set(true);
        select_now(cx, media);
    }
}

/// Wakes those that are near to what the user sees, once layout is up to date.
pub fn look(cx: &mut Cx) {
    let all: Vec<_> =
        cx.world.players.0.borrow().values().filter(|media| media.is_lazy.get()).cloned().collect();
    for media in all {
        let around =
            cx.world.window_for(media.node).and_then(|window| window.navigable.around().last()?.window());
        // A frame may move together with what is around it.
        let around = around.map_or([0; 2], |top| top.view.layout_number());
        let seen = Some([cx.view_of(media.node).layout_number(), around]);
        if media.seen.replace(seen) != seen && observers::is_near(cx, media.node, loads::NEAR) {
            let realm = media.realm.get();
            cx.in_realm(realm, |cx| wake(cx, &media));
        }
    }
}

fn select_now(cx: &mut Cx, media: &Rc<Media>) {
    if may_wait(cx, media) {
        media.is_lazy.set(true);
        media.seen.set(None);
        media.delays_load.set(false);
        return;
    }
    if media.is_streaming() {
        set_network(cx, media, LOADING);
        fire_soon(cx, media, "loadstart");
        return streaming::open(cx, media);
    }
    let given = media.given.get();
    let address = attribute(cx, media.node, "src");
    if given.is_none() && address.is_none() && first_source(cx, media.node, None).is_none() {
        set_network(cx, media, EMPTY);
        media.delays_load.set(false);
        return;
    }
    set_network(cx, media, LOADING);
    fire_soon(cx, media, "loadstart");
    media.candidate.set(None);
    media.is_candidate_gone.set(false);
    if let Some(source) = given {
        media.address.borrow_mut().clear();
        return attach(cx, media, source);
    }
    let Some(address) = address else { return next_source(cx, media) };
    let url = cx.world.resolve(media.node, &address).filter(|_| !address.is_empty());
    match url {
        Some(url) => open(cx, media, url),
        None => fail_soon(cx, media, NOT_SUPPORTED, "There is no address"),
    }
}

/// Tries the `<source>` after the last one, or waits for another.
fn next_source(cx: &mut Cx, media: &Rc<Media>) {
    loop {
        let source = first_source(cx, media.node, media.candidate.get());
        let Some(source) = source else {
            media.candidate.set(cx.world.document.borrow().last_child(media.node));
            media.is_candidate_gone.set(true);
            media.wants_source.set(true);
            set_network(cx, media, NO_SOURCE);
            // One that plays has no poster, also if a later source is found.
            if media.is_paused.get() {
                media.shows_poster.set(true);
            }
            let run = media.run.get();
            // Scripts hear of what failed before.
            later(cx, media, move |_, media| {
                if media.run.get() == run && media.wants_source.get() {
                    media.delays_load.set(false);
                }
            });
            return;
        };
        media.candidate.set(Some(source));
        media.is_candidate_gone.set(false);
        let is_kind = |kind: String| spook_media::can_play(&kind) != Answer::No;
        let is_right = mutation::attr(cx, source, "type").filter(|kind| !kind.is_empty()).is_none_or(is_kind)
            && mutation::attr(cx, source, "media")
                .is_none_or(|query| cx.view_of(source).matches_media(&spook_css::media_text(&query)));
        let address = mutation::attr(cx, source, "src").filter(|address| !address.is_empty() && is_right);
        match address.and_then(|address| cx.world.resolve(source, &address)) {
            Some(url) => return open(cx, media, url),
            None => source_failed(cx, media, source),
        }
    }
}

fn source_failed(cx: &mut Cx, media: &Rc<Media>, source: NodeId) {
    let Ok(source) = cx.wrap(source) else { return };
    let (window, media, run) = (cx.world.window_of(media.realm.get()), media.clone(), media.run.get());
    cx.world.queue_for(Some(&window), vec![source], move |cx, values| {
        if media.run.get() == run {
            events::fire(cx, values[0], "error", false, false);
        }
    });
}

/// Starts to play the file at an address.
fn open(cx: &mut Cx, media: &Rc<Media>, url: Url) {
    url.as_str().clone_into(&mut media.address.borrow_mut());
    if let Some(source) = media.found.take().or_else(|| cx.world.players.named(&url)) {
        return attach(cx, media, source);
    }
    if !start_player(cx, media, true) {
        return;
    }
    let file = File {
        url,
        suspending: false,
        known: Arc::default(),
        has_parts: Arc::default(),
        count: 0,
        loading: None,
        last_data: Arc::default(),
        size: Arc::default(),
        is_complete: false,
    };
    media.file.replace(Some(file));
    fetch_on(cx, media);
}

/// Starts to play what a script gives:
/// <https://w3c.github.io/media-source/#mediasource-attach>
fn attach(cx: &mut Cx, media: &Rc<Media>, source: Value) {
    let state = cx.state_of::<Source>(source).filter(|state| state.is_closed());
    let Some(state) = state else {
        return fail_soon(cx, media, NOT_SUPPORTED, "Something else plays that already");
    };
    if start_player(cx, media, false) {
        media.delays_load.set(false);
        // It stays for as long as the element does.
        cx.set_cached_in(media.object.into(), "mediaSource", source);
        media.source.replace(Some((source, state)));
        source::opened(cx, source, media.node);
    }
}

/// Starts the player. Returns whether that worked.
fn start_player(cx: &mut Cx, media: &Rc<Media>, is_file: bool) -> bool {
    // Threads can run out.
    let Ok(player) = Player::with_seek_id(is_file, teller(cx, media)) else {
        fail_soon(cx, media, DECODE, "There are too many players");
        return false;
    };
    player.set_rate(media.rate.get());
    begin(cx, media, player.into());
    true
}

/// Takes what a player says to the thread of the page, as long as nothing else
/// is loaded.
pub fn teller(cx: &Cx, media: &Media) -> impl Fn(News, Option<u64>) + Send + Sync + 'static {
    let (post, run, node) = (cx.world.post.clone(), media.run.get(), media.node);
    move |news, seek_id| {
        post.send(move |world, _| {
            let known = world.players.of(node).filter(|media| media.run.get() == run);
            if let Some(media) = known {
                later_in(world, &media, move |cx, media| {
                    // Both seeks may have decoded by the time the first
                    // message runs. Checking is_seeking alone cannot tell
                    // which seek completed, even at different destinations.
                    if media.run.get() == run
                        && seek_id.is_none_or(|id| media.with(Player::seek_id) == Some(id))
                    {
                        hear(cx, media, news);
                    }
                });
            }
        });
    }
}

/// Has the element play with a player that has nothing yet.
pub fn begin(cx: &Cx, media: &Media, player: Arc<Player>) {
    player.set_volume(media.volume.get() as f32);
    let is_seen = crate::html::html_name(cx, media.node) == "video";
    media.is_seen.set(is_seen);
    player.set_watched(is_seen && !cx.world.embedder.is_hidden());
    player.set_unseen(cx.world.embedder.is_hidden());
    if !media.is_paused.get() {
        media.played_from.set(Some(media.start.get()));
        player.play();
    }
    media.last_frame.set(0);
    media.player.replace(Some(player));
    media.is_clean.set(true);
    media.is_foreign.take();
}

/// A stream never is there as a whole, so it stays loading, but the page does not
/// wait for it.
pub fn stream_opened(media: &Media) {
    media.delays_load.set(false);
}

/// The stream of an element has nothing more to give.
pub fn end_soon(cx: &Cx, media: &Rc<Media>) {
    let run = media.run.get();
    later(cx, media, move |cx, media| {
        if media.run.get() != run || media.at_resource_end() || media.ready.get() == Ready::Nothing {
            return;
        }
        media.with(Player::pause);
        media.takers.take();
        media.duration.set(media.position());
        fire(cx, media, "durationchange");
        if media.run.get() == run {
            hear(cx, media, News::Ended);
        }
    });
}

/// How much to load: <https://html.spec.whatwg.org/multipage/media.html#attr-media-preload>
fn wants_more(cx: &Cx, media: &Media) -> bool {
    if !media.is_paused.get() || has_attribute(cx, media.node, "autoplay") {
        return true;
    }
    // Those are here already, or nowhere.
    if media.file.borrow().as_ref().is_some_and(|file| file.url.scheme() == "blob") {
        return true;
    }
    match mutation::attr(cx, media.node, "preload").unwrap_or_default().to_ascii_lowercase().as_str() {
        "none" => media.ready.get() > Ready::Nothing && media.is_seeking.get(),
        "" | "auto" => true,
        _ => media.ready.get() < Ready::Current || media.is_seeking.get(),
    }
}

/// Goes on to load, or stops that.
fn fetch_on(cx: &mut Cx, media: &Rc<Media>) {
    let wants_more = wants_more(cx, media);
    let mut file = media.file.borrow_mut();
    let Some(file) = file.as_mut().filter(|file| !file.is_complete) else { return };
    if file.suspending {
        return;
    }
    if !wants_more && file.count == 0 && media.network.get() == LOADING {
        // HTML's optional preload=none steps queue suspend, then a separate
        // task to release the load delay. A loadstart or suspend listener
        // may request playback, change preload, or replace the resource.
        file.suspending = true;
        set_network(cx, media, IDLE);
        fire_soon(cx, media, "suspend");
        let run = media.run.get();
        later(cx, media, move |cx, media| {
            if media.run.get() != run {
                return;
            }
            media.delays_load.set(false);
            if let Some(file) = media.file.borrow_mut().as_mut() {
                file.suspending = false;
            }
            fetch_on(cx, media);
        });
        return;
    }
    let size = file.size.load(Ordering::Relaxed);
    let has_parts = file.has_parts.load(Ordering::Acquire);
    if has_parts {
        media.with(|player| player.set_loading(wants_more));
    }
    if !wants_more || !has_parts && size > MAX_FILE {
        if file.loading.take().is_some() || media.network.get() == LOADING {
            set_network(cx, media, IDLE);
            media.delays_load.set(false);
            fire_soon(cx, media, "suspend");
        }
        return;
    }
    if file.loading.is_none() && !has_parts {
        if file.count == 0 && media.network.get() == IDLE {
            media.delays_load.set(true);
        }
        request(cx, media, file, 0, size);
    }
}

/// The player needs another part, or none.
fn load_part(cx: &mut Cx, media: &Rc<Media>, part: Option<(u64, u64)>) {
    let wants_more = wants_more(cx, media);
    let mut file = media.file.borrow_mut();
    let Some(file) = file.as_mut() else { return };
    file.loading = None;
    match part {
        Some((run, from)) if wants_more => request(cx, media, file, run, from),
        Some(_) => _ = media.with(|player| player.set_loading(false)),
        None if media.network.get() == LOADING => {
            set_network(cx, media, IDLE);
            media.delays_load.set(false);
            fire_soon(cx, media, "progress");
            fire_soon(cx, media, "suspend");
        }
        None => {}
    }
}

/// Asks for a file from some place on.
fn request(cx: &mut Cx, media: &Rc<Media>, file: &mut File, part: u64, size: u64) {
    set_network(cx, media, LOADING);
    let Some(player) = media.player.borrow().clone() else { return };
    let node = media.node;
    let window = cx.world.window_for(node).unwrap_or_else(|| cx.window());
    let mut request = Request::get(file.url.clone(), cx.world.info(window.document.get()).client());
    let cors = mutation::attr(cx, node, "crossorigin");
    request.mode = if cors.is_some() { Mode::Cors } else { Mode::NoCors };
    request.credentials = cors.as_deref().map(credentials).unwrap_or_default();
    let is_film = crate::html::html_name(cx, node) == "video";
    request.destination = if is_film { Destination::Video } else { Destination::Audio };
    request.initiator = if is_film { "video" } else { "audio" };
    request.cause = policy::cause(cx, Some(node));
    request.policies = Some(cx.world.info(window.document.get()).policies());
    request.headers.push(("Range".to_owned(), format!("bytes={size}-")));
    let version = |known: &Known| known.version.clone();
    request.version = lock(&file.known).as_ref().and_then(version).filter(|_| size > 0);
    window.sign(&mut request);
    file.count += 1;
    file.last_data = Arc::new(Mutex::new(Some(Instant::now())));
    let last_data = file.last_data.clone();
    let is_foreign = media.is_foreign.borrow().clone();
    let turn = file.count;
    let (post, run, count) = (cx.world.post.clone(), media.run.get(), file.size.clone());
    let told = move |news: Progress| {
        post.send(move |world, _| {
            let known = world.players.of(node).filter(|media| media.run.get() == run);
            if let Some(media) = known {
                later_in(world, &media, move |cx, media| {
                    let is_last = media.file.borrow().as_ref().is_some_and(|file| file.count == turn);
                    if media.run.get() == run && is_last {
                        progress(cx, media, news);
                    }
                });
            }
        });
    };
    if file.url.scheme() == "blob" {
        let values = vec![media.object.into()];
        file.loading = Some(Loading::new(|| ()));
        cx.world.request_for(Some(&window), request, values, false, move |_, _, result| {
            let Ok(mut response) = result else { return told(Progress::End(Err("it is not there"))) };
            let body = std::mem::take(&mut response.body);
            count.store(body.len() as u64, Ordering::Relaxed);
            player.set_length(body.len() as u64);
            told(Progress::Start(response.into()));
            player.append(0, body, Append::default());
            player.finish();
            told(Progress::End(Ok(())));
        });
        return;
    }
    let mut last = Instant::now();
    // What came already, if the server starts anew.
    let mut skip = 0;
    // How many bytes may come after that.
    let mut left = 0;
    let mut is_right = false;
    let (known, has_parts) = (file.known.clone(), file.has_parts.clone());
    let tell = move |event| match event {
        Event::Start(response) if response.status >= 400 => told(Progress::Start(response)),
        Event::Start(response) => match parts::check(&mut lock(&known), &response, size) {
            Ok(answer) => {
                if response.kind == ResponseKind::Opaque {
                    is_foreign.store(true, Ordering::Release);
                }
                is_right = true;
                (skip, left) = (answer.skip, answer.count);
                if let Some(length) = answer.length {
                    player.set_length(length);
                }
                if let Some(length) = answer.parts {
                    player.set_parts(length);
                    has_parts.store(true, Ordering::Release);
                }
                told(Progress::Start(response));
            }
            Err(why) => told(Progress::End(Err(why))),
        },
        // The page does not have to have time for this.
        Event::Data(bytes) if is_right => {
            if !bytes.is_empty() {
                *lock(&last_data) = Some(Instant::now());
            }
            let passed = skip.min(bytes.len() as u64);
            skip -= passed;
            let new = &bytes[passed as usize..];
            let new = &new[..left.min(new.len() as u64) as usize];
            left -= new.len() as u64;
            if has_parts.load(Ordering::Relaxed) {
                if player.append_part(part, new.to_vec()) && last.elapsed() > PROGRESS {
                    last = Instant::now();
                    told(Progress::More);
                }
                return;
            }
            let before = count.fetch_add(new.len() as u64, Ordering::Relaxed);
            player.append(0, new.to_vec(), Append::default());
            if last.elapsed() > PROGRESS || before <= MAX_FILE && before + new.len() as u64 > MAX_FILE {
                last = Instant::now();
                told(Progress::More);
            }
        }
        Event::Sent(_) | Event::Data(_) => {}
        Event::End(Ok(())) if is_right && has_parts.load(Ordering::Relaxed) => player.end_part(part),
        Event::End(Ok(())) if is_right => {
            player.finish();
            told(Progress::End(Ok(())));
        }
        Event::End(Ok(())) => {}
        Event::End(Err(_)) => told(Progress::End(Err("it could not be loaded"))),
    };
    // It is only there to know that something loads if it cannot be stopped.
    let loading = window.view.loader().stream(request, Box::new(tell));
    file.loading = Some(loading.unwrap_or_else(|| Loading::new(|| ())));
}

/// How loading goes.
enum Progress {
    Start(Box<Response>),
    More,
    End(Result<(), &'static str>),
}

fn progress(cx: &mut Cx, media: &Rc<Media>, news: Progress) {
    if media.is_stalled.replace(false) {
        show_state(cx, media);
    }
    match news {
        Progress::Start(response) => {
            if response.kind == ResponseKind::Opaque {
                media.is_clean.set(false);
            }
            if response.status >= 400 {
                media.file.take();
                if media.ready.get() > Ready::Nothing {
                    return fail(cx, media, NETWORK, "The rest is not there");
                }
                unplayable(cx, media, "It is not there");
            }
        }
        Progress::More => {
            fire(cx, media, "progress");
            fetch_on(cx, media);
        }
        Progress::End(Ok(())) => {
            if let Some(file) = media.file.borrow_mut().as_mut() {
                (file.loading, file.is_complete) = (None, true);
            }
            fire(cx, media, "progress");
            if media.network.get() == LOADING {
                set_network(cx, media, IDLE);
                fire(cx, media, "suspend");
            }
        }
        Progress::End(Err(why)) => {
            media.file.take();
            if media.ready.get() == Ready::Nothing {
                return unplayable(cx, media, why);
            }
            fail(cx, media, NETWORK, why);
        }
    }
}

/// Nothing at that address can be played. There may be another one.
fn unplayable(cx: &mut Cx, media: &Rc<Media>, why: &'static str) {
    if media.ready.get() > Ready::Nothing {
        return;
    }
    media.player.take();
    media.rest_route();
    media.file.take();
    // Nothing that it still has to say matters.
    media.run.set(media.run.get() + 1);
    match media.candidate.get() {
        source if source.is_some() || media.is_candidate_gone.get() => {
            if let Some(source) = source.filter(|_| !media.is_candidate_gone.get()) {
                source_failed(cx, media, source);
            }
            next_source(cx, media);
        }
        _ => fail_now(cx, media, NOT_SUPPORTED, why),
    }
}

fn fail_soon(cx: &Cx, media: &Rc<Media>, code: u8, why: &'static str) {
    let run = media.run.get();
    later(cx, media, move |cx, media| {
        if media.run.get() == run {
            fail_now(cx, media, code, why);
        }
    });
}

/// <https://html.spec.whatwg.org/multipage/media.html#dedicated-media-source-failure-steps>
fn fail_now(cx: &mut Cx, media: &Rc<Media>, code: u8, why: &'static str) {
    set_network(cx, media, NO_SOURCE);
    media.shows_poster.set(true);
    set_error(cx, media, code, why);
    // A listener can load and play a replacement. Only reject the batch
    // belonging to this failure, after dispatching its error event.
    let promises = media.promises.take();
    cx.hold(&promises);
    let run = media.run.get();
    fire(cx, media, "error");
    reject_all(cx, &promises, "NotSupportedError", why);
    if media.run.get() == run {
        media.delays_load.set(false);
    }
}

/// It started, but cannot go on.
fn fail(cx: &mut Cx, media: &Rc<Media>, code: u8, why: &'static str) {
    set_error(cx, media, code, why);
    set_network(cx, media, IDLE);
    media.delays_load.set(false);
    fire(cx, media, "error");
}

/// A script gave something broken, or could not load more:
/// <https://w3c.github.io/media-source/#end-of-stream-algorithm>
pub fn source_broke(cx: &mut Cx, media: &Rc<Media>, is_broken: bool, why: &'static str) {
    if media.ready.get() == Ready::Nothing {
        media.player.take();
        media.rest_route();
        media.run.set(media.run.get() + 1);
        if let Some((source, _)) = media.source.take() {
            source::closed(cx, source);
        }
        fail_now(cx, media, NOT_SUPPORTED, why);
    } else {
        fail(cx, media, if is_broken { DECODE } else { NETWORK }, why);
    }
}

pub fn has_failed(cx: &mut Cx, media: &Media) -> bool {
    let this = std::mem::replace(&mut cx.this, media.object.into());
    let error = cx.cached("error", |_| Ok(Value::Null));
    cx.this = this;
    error.is_ok_and(|error| error != Value::Null)
}

/// <https://html.spec.whatwg.org/multipage/media.html#durationChange>
pub fn duration_changed(cx: &mut Cx, media: &Rc<Media>, duration: f64) {
    media.duration.set(duration);
    if media.ready.get() > Ready::Nothing {
        session::changed(cx);
        fire_soon(cx, media, "durationchange");
        if media.position() > duration {
            seek(cx, media, duration);
        }
    }
}

fn set_error(cx: &mut Cx, media: &Media, code: u8, why: &'static str) {
    if let Ok(error) = cx.create("MediaError", Error(code, why)) {
        cx.set_cached_in(media.object.into(), "error", error);
    }
}

// What the player tells.

fn hear(cx: &mut Cx, media: &Rc<Media>, news: News) {
    media.told_position.take();
    let source = media.source.borrow().as_ref().map(|(source, _)| *source);
    match (news, source) {
        (News::Duration(duration), Some(source)) => {
            source::duration_found(cx, media, source, duration.map_or(f64::INFINITY, seconds));
        }
        (News::Done(done), Some(source)) => source::done(cx, media, source, &done),
        (news, _) => hear_player(cx, media, news),
    }
}

fn hear_player(cx: &mut Cx, media: &Rc<Media>, news: News) {
    match news {
        News::Duration(duration) => {
            let duration = duration.map_or(f64::INFINITY, seconds);
            media.duration.set(duration);
            if media.ready.get() > Ready::Nothing {
                session::changed(cx);
                fire(cx, media, "durationchange");
            }
        }
        News::Started { size, has_sound } => {
            let run = media.run.get();
            media.has_sound.set(Some(has_sound));
            media.size.set(size);
            media.ready.set(Ready::Metadata);
            media.initial_tracks.replace(super::tracks::initial_tracks(cx, media.node));
            fire(cx, media, "durationchange");
            if run != media.run.get() {
                return;
            }
            if size.is_some() {
                show(cx, media);
                fire(cx, media, "resize");
                if run != media.run.get() {
                    return;
                }
            }
            fire(cx, media, "loadedmetadata");
            if run != media.run.get() {
                return;
            }
            let start = media.start.take();
            if start > 0.0 && !media.is_seeking.get() {
                seek(cx, media, start);
            } else {
                timeline::update(cx, media, true);
            }
            hear_it(cx, media);
        }
        News::Size(size) => {
            media.size.set(Some(size));
            show(cx, media);
            fire(cx, media, "resize");
        }
        News::Ready(ready) => set_ready(cx, media, ready),
        News::Picture => {
            cx.view_of(media.node).surface_changed();
            if !cx.world.embedder.is_hidden()
                && !media.callbacks.borrow().is_empty()
                && media.has_frame_owner(&cx.world)
            {
                cx.world.embedder.wake_for_frame();
            }
        }
        News::Time => fire(cx, media, "timeupdate"),
        News::Cue => {
            timeline::update(cx, media, false);
        }
        News::Done(..) => {}
        News::Seeked => {
            if media.with(Player::is_seeking) == Some(true) || !media.is_seeking.replace(false) {
                return;
            }
            show_state(cx, media);
            fetch_on(cx, media);
            timeline::seeked(cx, media);
            timeline::after(cx, media, |cx, media| {
                let run = media.run.get();
                fire(cx, media, "timeupdate");
                if media.run.get() == run && !media.is_seeking.get() {
                    fire(cx, media, "seeked");
                }
            });
        }
        News::Ended => {
            if media.is_seeking.get() || !media.at_resource_end() {
                return;
            }
            let paused = timeline::update(cx, media, false);
            timeline::after(cx, media, move |cx, media| ended(cx, media, paused));
        }
        News::Failed(Failure::Unsupported(why)) => unplayable(cx, media, why.0),
        News::Load(part) => load_part(cx, media, part),
        News::Failed(Failure::Lost(why)) => fail(cx, media, NETWORK, why.0),
        News::Failed(Failure::Decode(why)) => fail(cx, media, DECODE, why.0),
    }
}

/// Whether it starts again at its end. What happens now has no start.
fn loops(cx: &Cx, media: &Media) -> bool {
    has_attribute(cx, media.node, "loop") && !media.is_streaming()
}

fn ended(cx: &mut Cx, media: &Rc<Media>, paused_by_cue: bool) {
    let run = media.run.get();
    let still_ended = || media.run.get() == run && !media.is_seeking.get() && media.at_resource_end();
    if !still_ended() {
        return;
    }
    // Reaching the end with loop set requires a seek even when a terminal
    // cue paused playback. seek() preserves that pause and samples the
    // destination as a jump, without replaying crossed cue boundaries.
    if loops(cx, media) {
        return seek(cx, media, 0.0);
    }
    media.note_played(false);
    if !paused_by_cue {
        fire(cx, media, "timeupdate");
        if !still_ended() {
            return;
        }
        if loops(cx, media) {
            return seek(cx, media, 0.0);
        }
    }
    if !media.is_paused.replace(true) {
        show_state(cx, media);
        media.with(Player::pause);
        hear_it(cx, media);
        fire(cx, media, "pause");
        if !still_ended() {
            return;
        }
        reject_plays(cx, media, "AbortError", "It ended");
        if loops(cx, media) {
            return seek(cx, media, 0.0);
        }
    }
    fire(cx, media, "ended");
}

/// <https://html.spec.whatwg.org/multipage/media.html#ready-states>
pub(super) fn track_settled(cx: &Cx, node: NodeId) {
    let Some(media) = cx.world.players.of(node) else { return };
    if media.deferred_ready.get().is_none() {
        return;
    }
    let run = media.run.get();
    later(cx, &media, move |cx, media| {
        if media.run.get() == run
            && let Some(ready) = media.deferred_ready.take()
        {
            set_ready(cx, media, ready);
        }
    });
}

fn set_ready(cx: &mut Cx, media: &Rc<Media>, ready: Ready) {
    // Later additions cannot hold up playback. Discard settled entries once,
    // including removed tracks and requests replaced with a new generation.
    let mut pending = media.initial_tracks.borrow_mut();
    while pending.last().is_some_and(|&id| !super::tracks::still_loading(cx, media.node, id)) {
        pending.pop();
    }
    let blocked = !pending.is_empty() && ready >= Ready::Future;
    drop(pending);
    media.deferred_ready.set(blocked.then_some(ready));
    let ready = if blocked { Ready::Current } else { ready };
    let run = media.run.get();
    let old = media.ready.replace(ready);
    show_state(cx, media);
    let is_same = |media: &Media| media.run.get() == run && media.ready.get() == ready;
    if ready >= Ready::Current && !media.has_data.replace(true) {
        media.delays_load.set(false);
        fetch_on(cx, media);
        fire(cx, media, "loadeddata");
    }
    let could_play = old >= Ready::Future;
    if could_play && ready < Ready::Future && !media.is_paused.get() && !media.at_resource_end() {
        // Waiting freezes the player clock. Keep the interval open: the
        // decoder can resume before the next readiness task, including
        // immediately after a loop seek opened a range at zero.
        fire(cx, media, "timeupdate");
        fire(cx, media, "waiting");
    }
    if !could_play && ready >= Ready::Future && is_same(media) {
        fire(cx, media, "canplay");
        if !media.is_paused.get() && is_same(media) {
            tell_playing(cx, media);
        }
    }
    if ready == Ready::Enough && old < Ready::Enough && is_same(media) {
        start_if_wanted(cx, media);
        fire(cx, media, "canplaythrough");
    }
}

/// It plays from now on.
fn tell_playing(cx: &mut Cx, media: &Rc<Media>) {
    media.note_played(true);
    let promises = media.promises.take();
    cx.hold(&promises);
    promises.iter().for_each(|promise| resolve(cx, *promise, Value::Undefined));
    fire(cx, media, "playing");
}

/// Has the element show the film, unless there is a poster that nobody asked to
/// go away.
fn show(cx: &Cx, media: &Media) {
    let has_poster = attribute(cx, media.node, "poster").is_some_and(|poster| !poster.is_empty());
    if let Some(size) = media.size.get().filter(|_| !(has_poster && media.shows_poster.get())) {
        let screen = media.with(Player::screen);
        cx.view_of(media.node).show_film(media.node, screen.map(|screen| (screen, size)));
    }
}

fn hide_poster(cx: &Cx, media: &Media) {
    if media.shows_poster.replace(false) {
        show(cx, media);
    }
}

// What scripts and users do.

/// Whether its document lets it play while the frame around that is hidden:
/// <https://wicg.github.io/iframe-media-pausing/>
fn plays_hidden(world: &World, media: &Media) -> bool {
    may_play_hidden(world, media.node)
}

/// The same for whatever belongs to a document.
pub fn may_play_hidden(world: &World, node: NodeId) -> bool {
    world.info(node).policies().permits(Feature::HIDDEN_MEDIA, None)
}

/// Whether a frame that it is in shows nothing, at any depth. Being scrolled
/// away does not count.
fn is_frame_hidden(cx: &Cx, media: &Media) -> bool {
    cx.world.window_for(media.node).is_some_and(|window| is_in_hidden_frame(&cx.world, &window))
}

pub fn is_in_hidden_frame(world: &World, window: &Window) -> bool {
    let view_of = |node| world.window_for(node).map(|window| window.view.clone());
    let frames = std::iter::once(window.navigable.clone()).chain(window.navigable.around());
    frames.filter_map(|frame| Some((frame.container?, frame.window()?))).any(|(container, window)| {
        // Without a box, there is no room inside either.
        window.view.viewport().iter().any(|side| *side <= 0.0)
            || view_of(container).is_some_and(|view| view.hidden_ancestor(container).is_some())
    })
}

/// Why it cannot start, if so. Sound has to wait until the user does something.
fn refusal(cx: &Cx, media: &Media) -> Option<&'static str> {
    if !plays_hidden(&cx.world, media) && is_frame_hidden(cx, media) {
        return Some("The frame of this document is hidden");
    }
    let may_sound = media.is_silent()
        || cx.world.embedder.may_start_sound()
        // Whoever lets a page hear them wants to talk.
        || cx.world.tracks.is_recording()
        || cx.world.window_of(media.realm.get()).user.has_been_active();
    (!may_sound).then_some("Sound needs a click or a key first")
}

/// Pauses those that must not go on in frames that are hidden now. They stay
/// paused when those are shown again.
pub fn pause_hidden(cx: &mut Cx) {
    let playing = cx.world.players.all().into_iter().map(|(_, media)| media);
    let playing: Vec<_> =
        playing.filter(|media| !media.is_paused.get() && !plays_hidden(&cx.world, media)).collect();
    for media in playing {
        if is_frame_hidden(cx, &media) {
            let realm = media.realm.get();
            cx.in_realm(realm, |cx| pause(cx, &media));
        }
    }
}

/// Recheck only ready media in the document whose visibility changed.
/// Do not wake lazy loads or treat becoming visible as user activation.
pub fn visibility_changed(cx: &mut Cx, document: NodeId) {
    let window = cx.window();
    if window.document.get() != document || window.view.is_hidden() || window.is_stopped() {
        return;
    }
    let candidates: Vec<_> = cx
        .world
        .players
        .0
        .borrow()
        .values()
        .filter(|media| media.realm.get() == window.realm && media.can_start.get() && media.is_paused.get())
        .cloned()
        .collect();
    for media in candidates {
        let attached = {
            let tree = cx.world.document.borrow();
            tree.owner(media.node) == document && tree.is_connected(media.node)
        };
        if attached {
            start_if_wanted(cx, &media);
        }
    }
}

fn start_if_wanted(cx: &mut Cx, media: &Rc<Media>) {
    let is_wanted = media.ready.get() == Ready::Enough
        && media.can_start.get()
        && media.is_paused.get()
        && has_attribute(cx, media.node, "autoplay");
    if is_wanted
        && !cx.world.embedder.is_hidden()
        && cx.world.window_of(media.realm.get()).pending_visibility.get() == 0
        && refusal(cx, media).is_none()
    {
        start(cx, media);
    }
}

/// `play()`
pub fn play(cx: &mut Cx, media: &Rc<Media>) -> JsResult {
    let promise = new_promise(cx);
    // This counts even if there is nothing that can be played.
    if let Some(why) = refusal(cx, media) {
        let error = cx.new_exception("NotAllowedError", why);
        reject(cx, promise, error);
        return Ok(promise);
    }
    let error = cx.cached("error", |_| Ok(Value::Null))?;
    if cx.state_of::<Error>(error).is_some_and(|error| error.0 == NOT_SUPPORTED) {
        let error = cx.new_exception("NotSupportedError", "There is nothing that can be played");
        reject(cx, promise, error);
        return Ok(promise);
    }
    wake(cx, media);
    media.promises.borrow_mut().push(promise);
    start(cx, media);
    Ok(promise)
}

/// Plays it, or pauses it if it plays.
pub fn toggle(cx: &mut Cx, media: &Rc<Media>) {
    if media.is_paused.get() || media.ended_playback(cx) {
        wake(cx, media);
        start(cx, media);
    } else {
        pause(cx, media);
    }
}

/// <https://html.spec.whatwg.org/multipage/media.html#internal-play-steps>
fn start(cx: &mut Cx, media: &Rc<Media>) {
    if media.network.get() == EMPTY {
        select(cx, media);
    }
    if media.at_resource_end() {
        seek(cx, media, 0.0);
    }
    let is_ready = media.ready.get() >= Ready::Future;
    if media.is_paused.get() {
        timeline::starting(cx, media);
        media.is_paused.set(false);
        session::started(cx, media);
        show_state(cx, media);
        hide_poster(cx, media);
        fire_soon(cx, media, "play");
        if is_ready {
            tell_soon(cx, media);
        } else {
            fire_soon(cx, media, "waiting");
        }
    } else if is_ready {
        tell_soon(cx, media);
    }
    media.can_start.set(false);
    if media.ready.get() != Ready::Nothing {
        media.note_played(true);
    }
    media.with(Player::play);
    hear_it(cx, media);
    fetch_on(cx, media);
}

fn queue_settlement(cx: &Cx, media: &Rc<Media>, outcome: PlaySettlement, notify: bool) {
    let batch = Rc::new(outcome);
    let queued = Rc::downgrade(&batch);
    media.settlements.borrow_mut().push_back(batch);
    let run = media.run.get();
    later(cx, media, move |cx, media| {
        // A load may already have settled this task and queued a replay.
        // Never consume the replacement's promises from an obsolete task.
        let Some(batch) = queued.upgrade() else { return };
        let mut queue = media.settlements.borrow_mut();
        let Some(index) = queue.iter().position(|item| Rc::ptr_eq(item, &batch)) else { return };
        queue.remove(index);
        drop(queue);
        cx.hold(batch.promises());
        if notify && media.run.get() == run {
            match batch.as_ref() {
                PlaySettlement::Playing(_) => fire(cx, media, "playing"),
                PlaySettlement::Paused(_) => {
                    fire(cx, media, "timeupdate");
                    if media.run.get() == run {
                        fire(cx, media, "pause");
                    }
                }
            }
        }
        batch.settle(cx);
    });
}

/// Tells soon that it plays. Those who asked until now are answered with that,
/// even if it is paused again before.
fn tell_soon(cx: &Cx, media: &Rc<Media>) {
    let promises = media.promises.take();
    let is_new = media.played_from.get().is_none();
    media.note_played(true);
    queue_settlement(cx, media, PlaySettlement::Playing(promises), is_new);
}

/// <https://html.spec.whatwg.org/multipage/media.html#internal-pause-steps>
pub fn pause(cx: &mut Cx, media: &Rc<Media>) {
    if media.network.get() == EMPTY {
        select(cx, media);
    }
    media.can_start.set(false);
    if media.is_paused.replace(true) {
        return;
    }
    show_state(cx, media);
    media.with(Player::pause);
    // Sample the frozen clock so played.end() agrees with currentTime.
    media.note_played(false);
    timeline::schedule(cx, media);
    queue_settlement(cx, media, PlaySettlement::Paused(media.promises.take()), true);
    hear_it(cx, media);
}

fn reject_plays(cx: &mut Cx, media: &Media, name: &str, why: &str) {
    let promises = media.promises.take();
    cx.hold(&promises);
    reject_all(cx, &promises, name, why);
}

fn reject_all(cx: &mut Cx, promises: &[Value], name: &str, why: &str) {
    for promise in promises {
        let error = cx.new_exception(name, why);
        reject(cx, *promise, error);
    }
}

pub fn set_position(cx: &mut Cx, media: &Rc<Media>, to: f64) {
    if media.is_streaming() {
        // Nothing else is there.
    } else if media.ready.get() == Ready::Nothing {
        media.told_position.take();
        media.start.set(to);
    } else {
        seek(cx, media, to);
    }
}

/// <https://html.spec.whatwg.org/multipage/media.html#dom-media-seek>
pub fn seek(cx: &mut Cx, media: &Rc<Media>, to: f64) {
    if media.ready.get() == Ready::Nothing || media.is_streaming() {
        return;
    }
    media.told_position.take();
    hide_poster(cx, media);
    media.note_played(false);
    media.is_seeking.set(true);
    show_state(cx, media);
    let end = media.seekable().last().map_or(0.0, |range| range[1]);
    let to = to.clamp(0.0, end);
    fire_soon(cx, media, "seeking");
    // Reaching the resource end by seeking also triggers the loop seek,
    // even while paused (when the player won't send News::Ended).
    let to = if seconds(nanos(to)) >= media.duration.get() && has_attribute(cx, media.node, "loop") {
        0
    } else {
        nanos(to)
    };
    timeline::seeking(media, seconds(to));
    media.with(|player| player.seek(to));
    if !media.is_paused.get() {
        media.played_from.set(Some(seconds(to)));
    }
    fetch_on(cx, media);
}

pub fn set_muted(cx: &mut Cx, media: &Rc<Media>, is_muted: bool) {
    let was_muted = media.is_muted();
    media.muted.set(Some(is_muted));
    show_state(cx, media);
    if was_muted != is_muted {
        volume_changed(cx, media);
    }
}

pub fn volume_changed(cx: &mut Cx, media: &Rc<Media>) {
    session::changed(cx);
    fire_soon(cx, media, "volumechange");
    follow_volume(cx, media);
}

fn follow_volume(cx: &mut Cx, media: &Rc<Media>) {
    media.with(|player| player.set_volume(media.volume.get() as f32));
    // Whoever starts without sound cannot turn it on later.
    if !media.is_paused.get() && refusal(cx, media).is_some() {
        pause(cx, media);
    } else if media.is_paused.get() && media.is_silent() {
        start_if_wanted(cx, media);
    }
    hear_it(cx, media);
}

pub fn rate_changed(cx: &mut Cx, media: &Rc<Media>) {
    fire_soon(cx, media, "ratechange");
    media.with(|player| player.set_rate(media.rate.get()));
}

/// Has the sound go to a graph from now on.
pub fn set_route(cx: &Cx, media: &Media, route: Route) {
    for sound in media.with(Player::sounds).unwrap_or_default() {
        cx.view_of(media.node).play_sound(&sound, false);
    }
    media.route.replace(Some(route));
    media.follow_route();
}

/// Has the sound heard, or not.
pub fn hear_it(cx: &Cx, media: &Media) {
    if media.has_route() {
        return media.follow_route();
    }
    let wants_sound = !media.is_paused.get() && !media.is_silent();
    let view = cx.view_of(media.node);
    for sound in media.with(Player::sounds).unwrap_or_default() {
        let is_heard = view.play_sound(&sound, wants_sound);
        media.with(|player| player.set_audible(is_heard));
    }
}

/// When in its film a `<video>` is.
pub fn place(cx: &Cx, node: NodeId) -> f64 {
    cx.world.players.of(node).map_or(0.0, |media| media.position())
}

/// The picture of a `<video>` for a canvas, and whether scripts may know what is
/// on it.
pub fn frame(cx: &Cx, node: NodeId) -> Option<(Arc<Picture>, bool)> {
    let media = cx.world.players.of(node).filter(|media| media.ready.get() >= Ready::Current)?;
    let picture = media.with(|player| player.screen().picture(Instant::now())).flatten()?;
    Some((picture, media.is_clean.get()))
}
