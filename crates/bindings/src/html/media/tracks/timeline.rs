//! <https://html.spec.whatwg.org/multipage/media.html#time-marches-on>

use super::super::playing::{self, Media};
use super::cues::{Boundary, Key};
use super::vtt::Cue;
use super::{From, Track, Tracks, loading};
use crate::dom::events;
use crate::streams::queue_microtask;
use crate::webidl::Cx;
use spook_dom::NodeId;
use spook_js::Value;
use spook_media::{Ready, SECOND};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Enough for both boundaries of every cue of a maximum-sized file in a
/// single sample. Script-created lists and the number of tracks are unbounded.
const MAX_EVENTS: usize = 32_768;
const BATCH: usize = 64;

#[derive(Default)]
pub struct Timeline {
    generation: Cell<u64>,
    scheduled: Cell<bool>,
    redraw_queued: Cell<bool>,
    batches: Cell<usize>,
    destination: Cell<Option<f64>>,
    repaint: Cell<bool>,
    has_captions: Cell<bool>,
    timestamp: Cell<Option<f64>>,
    region_viewer: RefCell<Option<Rc<NodeId>>>,
}

pub(super) fn attached(cx: &Cx, media: &Media) -> bool {
    let Some(window) = cx.world.window_in(media.realm.get()) else { return false };
    let tree = cx.world.document.borrow();
    !window.is_closed.get()
        && tree.is_connected(media.node)
        && tree.owner(media.node) == window.document.get()
}

/// Only look at wrappers already in use. A media element without a track
/// list needs no allocation or walk of its children.
fn tracks(cx: &Cx, media: &Media) -> Vec<Value> {
    let list = loading::cached(cx, media.node, "textTracks").and_then(|v| cx.state_of::<Tracks>(v));
    let Some(list) = list else { return Vec::new() };
    let tree = cx.world.document.borrow();
    let mut tracks: Vec<_> = tree
        .children(media.node)
        .filter(|&node| tree.element(node).is_some_and(|e| e.is_html("track")))
        .filter_map(|node| loading::cached(cx, node, "track"))
        .collect();
    tracks.extend_from_slice(&list.added.borrow());
    tracks
}

impl Timeline {
    fn cancel(&self) {
        self.generation.set(self.generation.get() + 1);
        self.scheduled.set(false);
        self.redraw_queued.set(false);
        self.batches.set(0);
        self.destination.set(None);
        self.timestamp.set(None);
    }
}

pub fn seeking(media: &Media, to: f64) {
    media.cues.cancel();
    media.cues.destination.set(Some(to));
}

/// Forget active flags synchronously and invalidate already queued events.
pub fn reset(cx: &Cx, media: &Media) {
    media.cues.cancel();
    if media.cues.has_captions.take() {
        media.cues.region_viewer.take();
        cx.view_of(media.node).show_captions(media.node, Vec::new());
    }
    media.with(|player| player.set_cue_time(None));
    for object in tracks(cx, media) {
        if let Some(track) = cx.state_of::<Track>(object) {
            track.cues.borrow_mut().reset();
        }
    }
}

pub(super) fn changed(cx: &Cx, track: &Track) {
    if let Some(node) = track.owner(cx) {
        children_changed(cx, node);
    }
}

/// A paused picture can be painted immediately after script, before the
/// next media task. Publish the final overlay at the microtask checkpoint
/// without seeking or asking the player to present another picture.
pub(super) fn redraw(cx: &mut Cx, track: &Track) {
    let Some(node) = track.owner(cx) else { return };
    if !visual(cx, track) {
        return children_changed(cx, node);
    }
    redraw_video(cx, node);
}

pub(super) fn redraw_video(cx: &mut Cx, node: NodeId) {
    let Some(media) = cx.world.players.of(node) else { return };
    if !media.is_paused.get() {
        return children_changed(cx, node);
    }
    media.cues.repaint.set(true);
    if media.ready.get() == Ready::Nothing
        || media.is_seeking.get()
        || !attached(cx, &media)
        || media.cues.redraw_queued.replace(true)
    {
        return;
    }
    // Share the pending sample with play() and any earlier scheduled edit.
    media.cues.scheduled.set(true);
    let generation = media.cues.generation.get();
    let pending = Rc::downgrade(&media);
    queue_microtask(cx, vec![media.object.into()], move |cx, _| {
        let Some(media) = pending.upgrade() else { return };
        if media.cues.generation.get() != generation {
            return;
        }
        media.cues.redraw_queued.set(false);
        if media.cues.scheduled.take() && attached(cx, &media) {
            cx.in_realm(media.realm.get(), |cx| update(cx, &media, false));
        }
    });
}

pub(super) fn children_changed(cx: &Cx, node: NodeId) {
    if let Some(media) = cx.world.players.of(node) {
        media.cues.repaint.set(true);
        schedule(cx, &media);
    }
}

/// Coalesce script edits. The live list still reflects each change immediately.
pub fn schedule(cx: &Cx, media: &Rc<Media>) {
    if media.ready.get() == Ready::Nothing
        || media.is_seeking.get()
        || media.cues.scheduled.get()
        || !attached(cx, media)
        || loading::cached(cx, media.node, "textTracks").is_none()
    {
        return;
    }
    media.cues.scheduled.set(true);
    let generation = media.cues.generation.get();
    playing::later(cx, media, move |cx, media| {
        if media.cues.generation.get() == generation && media.cues.scheduled.take() {
            update(cx, media, false);
        }
    });
}

/// Publish pending edits at the paused position before starting the clock.
pub fn starting(cx: &mut Cx, media: &Rc<Media>) {
    if media.cues.scheduled.take() {
        update(cx, media, false);
    }
}

/// A seek must sample the destination, even if playback has already continued
/// by the time the player's message reaches the page.
pub fn seeked(cx: &mut Cx, media: &Rc<Media>) {
    let to = media.cues.destination.take();
    let at = to.filter(|_| !media.is_paused.get()).unwrap_or_else(|| media.position());
    sample(cx, media, at, true);
}

/// Returns whether a cue paused playback.
pub fn update(cx: &mut Cx, media: &Rc<Media>, initial: bool) -> bool {
    let time = if initial { 0.0 } else { media.position() };
    sample(cx, media, time, initial)
}

fn visual(cx: &Cx, track: &Track) -> bool {
    let kind = match &track.from {
        From::Script { kind, .. } => kind.as_str(),
        From::Element(element) => {
            let Some(node) = cx.node_of(*element) else { return false };
            let tree = cx.world.document.borrow();
            super::kind(tree.element(node).and_then(|e| e.attr("kind")))
        }
    };
    matches!(kind, "captions" | "subtitles")
}

fn sample(cx: &mut Cx, media: &Rc<Media>, time: f64, jump: bool) -> bool {
    if media.ready.get() == Ready::Nothing || media.is_seeking.get() || !attached(cx, media) {
        return false;
    }
    media.cues.scheduled.set(false);
    let mut next = f64::INFINITY;
    let mut events = Vec::new();
    let mut affected = Vec::new();
    let mut showing = Vec::new();
    let mut auto_line = 0.0;
    let due = media.cues.timestamp.get().is_some_and(|t| t <= time);
    let mut repaint = jump || media.cues.repaint.get() || due;
    let mut pause = false;
    let playing = !media.is_paused.get();
    for (index, object) in tracks(cx, media).into_iter().enumerate() {
        if index.is_multiple_of(128) && cx.vm.check_budget().is_err() {
            return false;
        }
        let Some(track) = cx.state_of::<Track>(object) else { continue };
        if track.mode.get() == "disabled" {
            continue;
        }
        let mut cues = track.cues.borrow_mut();
        let before = events.len();
        let add = |key: Key, boundary: Boundary, cue: &Rc<Cue>| {
            if events.len() < MAX_EVENTS {
                let at = match boundary {
                    Boundary::Enter => key.0,
                    Boundary::Exit => key.0.max(-key.1),
                };
                events.push(((at, affected.len(), key, boundary), Rc::downgrade(cue)));
            }
        };
        let enabled = track.mode.get() == "showing";
        if enabled {
            // Auto lines count earlier showing tracks even if they have no active cue.
            auto_line -= 1.0;
        }
        let visible = enabled && visual(cx, &track);
        let Ok((boundary, pauses, changed)) = cues.advance(cx, time, jump, visible, add) else {
            return false;
        };
        if visible {
            repaint |= changed;
            showing.push((track.clone(), auto_line));
        }
        next = next.min(boundary);
        pause |= pauses;
        if events.len() != before {
            affected.push(Rc::new(Target { object, generation: cues.generation }));
        }
    }
    media.cues.repaint.set(false);
    if repaint && (!showing.is_empty() || media.cues.has_captions.get()) {
        let mut captions = Vec::new();
        let mut timestamp = None;
        media.cues.region_viewer.take();
        let mut viewer = None;
        let mut subscribe = || Rc::downgrade(viewer.get_or_insert_with(|| Rc::new(media.node)));
        // Bound work across all tracks, not just per script-created cue.
        let mut remaining = 4096;
        if cx.world.document.borrow().element(media.node).is_some_and(|e| e.is_html("video")) {
            for (track, line) in showing {
                let first = captions.len();
                track.cues.borrow().append_captions(
                    &mut captions,
                    &mut remaining,
                    line,
                    time,
                    &mut timestamp,
                    |cue| cue.caption_region(cx, &mut subscribe),
                );
                if first == captions.len() {
                    continue;
                }
                let document = cx.world.document.borrow();
                let language = match &track.from {
                    From::Script { language, .. } => language.as_str(),
                    From::Element(element) => cx
                        .node_of(*element)
                        .and_then(|node| document.element(node))
                        .and_then(|e| e.attr("srclang"))
                        .unwrap_or_default(),
                };
                for (caption, _) in &mut captions[first..] {
                    caption.language = spook_html::webvtt::caption_language(language);
                }
            }
        }
        media.cues.timestamp.set(timestamp);
        media.cues.region_viewer.replace(viewer);
        let had_captions = media.cues.has_captions.replace(!captions.is_empty());
        if had_captions || !captions.is_empty() {
            cx.view_of(media.node).show_captions(media.node, captions);
        }
    }
    // Preserve the pending visual wake across unrelated track samples.
    if let Some(timestamp) = media.cues.timestamp.get() {
        next = next.min(timestamp);
    }
    // A point cue at the initial or sought position waits for actual progress.
    // Round up so a fractional nanosecond cannot re-arm the very same wake.
    let deadline = (next.max(time.next_up()) * SECOND as f64).ceil();
    let deadline =
        if playing::seconds(deadline as i64) <= time { deadline.next_up().ceil() } else { deadline };
    let deadline = (deadline < i64::MAX as f64).then_some(deadline as i64);
    media.with(|player| player.set_cue_time(deadline));
    if pause && playing {
        playing::pause(cx, media);
    }
    // Time, track order, cue order, then enter before exit for the same cue.
    events.sort_unstable_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let cues = events
        .into_iter()
        .map(|((_, index, key, boundary), cue)| (affected[index].clone(), Some((cue, key.2, boundary))));
    let changes = affected.iter().map(|target| (target.clone(), None));
    let mut pending = cues.chain(changes).peekable();
    while pending.peek().is_some() {
        let batch: Vec<_> = pending.by_ref().take(BATCH).collect();
        queue(cx, media, batch);
    }
    pause && playing
}

/// Track objects are rooted by the task. Cue targets are looked up again by
/// insertion key so callbacks may freely remove, move or retime later cues.
struct Target {
    object: Value,
    generation: u64,
}

impl Target {
    fn track(&self, cx: &Cx, media: &Media) -> Option<Rc<Track>> {
        let track = cx.state_of::<Track>(self.object)?;
        let valid = track.mode.get() != "disabled"
            && track.owner(cx) == Some(media.node)
            && track.cues.borrow().generation == self.generation;
        valid.then_some(track)
    }
}

// The track roots its current members. A queued event must not keep a
// removed cue alive or follow it into a different insertion.
type Event = (Rc<Target>, Option<(Weak<Cue>, u64, Boundary)>);

fn queue(cx: &Cx, media: &Rc<Media>, batch: Vec<Event>) {
    let window = cx.world.window_of(media.realm.get());
    let media = media.clone();
    let generation = media.cues.generation.get();
    media.cues.batches.set(media.cues.batches.get() + 1);
    let mut roots = vec![media.object.into()];
    roots.extend(batch.iter().map(|(target, _)| target.object));
    roots.dedup();
    cx.world.queue_for(Some(&window), roots, move |cx, _| {
        let current = |cx: &Cx| media.cues.generation.get() == generation && attached(cx, &media);
        if !current(cx) {
            return;
        }
        media.cues.batches.set(media.cues.batches.get() - 1);
        for (target, cue) in batch {
            if !current(cx) || cx.vm.check_budget().is_err() {
                return;
            }
            let Some(track) = target.track(cx, &media) else { continue };
            if let Some((cue, order, boundary)) = cue {
                let Some(cue) = cue.upgrade() else { continue };
                let object = track.cues.borrow().target(&cue, order);
                if let Some(object) = object {
                    let name = match boundary {
                        Boundary::Enter => "enter",
                        Boundary::Exit => "exit",
                    };
                    events::fire(cx, object, name, false, false);
                }
            } else {
                // HTML records affected tracks when preparing events. An
                // earlier listener can remove this track's last pending cue
                // without undoing its already queued track notification.
                events::fire(cx, target.object, "cuechange", false, false);
                if let From::Element(element) = track.from
                    && current(cx)
                    && target.track(cx, &media).is_some()
                {
                    events::fire(cx, element, "cuechange", false, false);
                }
            }
        }
    });
}

/// Seek completion and end-of-playback notifications follow the corresponding
/// cue events. A callback may already have started another seek or load.
pub fn after(cx: &mut Cx, media: &Rc<Media>, run: impl FnOnce(&mut Cx, &Rc<Media>) + 'static) {
    if media.cues.batches.get() == 0 {
        return run(cx, media);
    }
    let generation = media.cues.generation.get();
    playing::later(cx, media, move |cx, media| {
        if media.cues.generation.get() == generation {
            run(cx, media);
        }
    });
}
