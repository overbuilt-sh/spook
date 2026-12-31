//! A track owns its cues. Both of its live `TextTrackCueList`s read from here.

use super::vtt::{Cue, Region};
use super::{Track, timeline};
use crate::cssom::sheets::Items;
use crate::webidl::Member::{ArrayLike, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_html::webvtt;
use spook_js::{JsResult, Tracer, Value};
use std::collections::BTreeSet;
use std::rc::Rc;

pub(super) type Key = (f64, f64, u64);

#[derive(Clone, Copy, PartialEq, PartialOrd)]
pub(super) enum Boundary {
    Enter,
    Exit,
}

#[derive(Clone)]
struct Entry {
    object: Value,
    cue: Rc<Cue>,
    /// When it was added to this track. Changing the times preserves this.
    order: u64,
    /// A script moving or re-adding a cue takes it out of the file.
    from_file: bool,
    /// The last timeline sample, independent of reads of `activeCues`.
    active: bool,
    /// Do not count an addition or timing edit as a playback crossing.
    edited: bool,
}

impl Entry {
    /// Earlier starts first, then later ends first, then insertion order:
    /// <https://html.spec.whatwg.org/multipage/media.html#text-track-cue-order>
    fn key(&self) -> Key {
        Self::key_for(&self.cue, self.order)
    }

    fn key_for(cue: &Cue, order: u64) -> Key {
        (cue.start.get(), -cue.end.get(), order)
    }
}

#[derive(Default)]
pub(super) struct Collection {
    styles: spook_css::CueClasses,
    ordered: Vec<Entry>,
    next: u64,
    active: Option<Active>,
    /// Timeline membership in cue order, independent of script reads at
    /// other times. Any index-changing edit forces a full sample.
    sampled: Option<BTreeSet<usize>>,
    /// Indices in end time order, rebuilt once after a group of edits.
    ends: Option<Vec<usize>>,
    last: Option<f64>,
    /// A point cue exactly at a seek destination waits for playback.
    include_start: bool,
    pub(super) generation: u64,
}

/// A snapshot valid until the next start, end, backwards seek or list change.
struct Active {
    from: f64,
    until: f64,
    entries: Vec<Entry>,
}

impl Collection {
    pub(super) fn sample_time(&self, seeking: bool) -> Option<f64> {
        // An edit invalidates the boundary index. Outside a seek, let
        // synchronous reads reflect the edit at the current playback time.
        if seeking || self.ends.is_some() { self.last } else { None }
    }

    pub(super) fn trace(&self, tracer: &mut Tracer) {
        // The active entries are always a subset of these.
        self.ordered.iter().for_each(|entry| tracer.value(entry.object));
        tracer.add_bytes(self.styles.rule_bytes());
        let active = self.active.as_ref().map_or(0, |set| set.entries.capacity());
        tracer.add_bytes((self.ordered.capacity() + active) * size_of::<Entry>());
        tracer.add_bytes(self.ends.as_ref().map_or(0, |ends| ends.capacity() * size_of::<usize>()));
        tracer.add_bytes(self.sampled.as_ref().map_or(0, |set| set.len() * size_of::<usize>()));
    }

    pub(super) fn reset(&mut self) {
        self.last = None;
        self.sampled = None;
        self.generation += 1;
    }

    fn changed(&mut self) {
        self.active = None;
        self.sampled = None;
        self.ends = None;
    }

    pub(super) fn append_captions(
        &self,
        out: &mut Vec<(webvtt::Caption, spook_css::CueClasses)>,
        remaining: &mut usize,
        auto_line: f64,
        time: f64,
        next: &mut Option<f64>,
        mut region: impl FnMut(&Cue) -> Option<webvtt::CaptionRegion>,
    ) {
        let Some(sampled) = &self.sampled else { return };
        for &index in sampled {
            if *remaining == 0 || out.len() >= webvtt::MAX_CAPTION_ROWS {
                break;
            }
            let entry = &self.ordered[index];
            let cue = &entry.cue;
            let text = cue.text.borrow();
            // A prefix could look like a complete cue that fits. Skip it and
            // charge one unit so even a list of rejected cues is bounded.
            let length = text.len();
            if length > *remaining {
                *remaining -= 1;
                continue;
            }
            *remaining -= length.max(1);
            let data = text.to_string();
            let mut settings = cue.settings();
            if settings.snap_to_lines && settings.line.is_none() {
                settings.line = Some(auto_line);
            }
            let interval = cue.start.get()..cue.end.get();
            let (mut caption, wake) = webvtt::Caption::for_display(&data, settings, interval, time);
            caption.identity = entry.object.as_object().map(|object| (object.to_bits(), entry.order));
            if caption.settings.size > 0.0 && !caption.text.trim_ascii().is_empty() {
                if caption.settings.vertical.is_empty() {
                    caption.region = region(cue);
                }
                if let Some(at) = wake {
                    *next = Some(next.map_or(at, |old| old.min(at)));
                }
                out.push((caption, self.styles.clone()));
            }
        }
    }

    pub(super) fn clear_file(&mut self) {
        self.styles = Default::default();
        self.changed();
        self.ordered.retain(|entry| {
            if entry.from_file {
                entry.cue.track.set(Value::Null);
            }
            !entry.from_file
        });
    }

    fn take(&mut self, object: Value) -> Option<Entry> {
        let index = self.ordered.iter().position(|entry| entry.object == object)?;
        self.changed();
        Some(self.ordered.remove(index))
    }

    fn insert(&mut self, entry: Entry) {
        let key = entry.key();
        let index = self.ordered.partition_point(|other| other.key() < key);
        self.changed();
        self.ordered.insert(index, entry);
    }

    /// The key includes an insertion number. A removed and re-added cue cannot
    /// inherit an old event, even if its times and object are identical.
    pub(super) fn target(&self, cue: &Cue, order: u64) -> Option<Value> {
        // Retiming moves this insertion in the sorted list, without changing
        // which cue the already prepared event belongs to.
        let key = Entry::key_for(cue, order);
        let i = self.ordered.binary_search_by(|entry| entry.key().partial_cmp(&key).unwrap()).ok()?;
        Some(self.ordered[i].object)
    }

    /// Visit only crossed boundaries during uninterrupted playback. A seek or
    /// an edit compares the old flags with the new membership instead.
    pub(super) fn advance(
        &mut self,
        cx: &mut Cx,
        time: f64,
        jump: bool,
        showing: bool,
        mut event: impl FnMut(Key, Boundary, &Rc<Cue>),
    ) -> JsResult<(f64, bool, bool)> {
        // Hidden tracks (including high-frequency metadata) only need events.
        // On first display, sample already-active cues even at a paused time.
        let rebuild = showing && self.sampled.is_none();
        if !showing {
            self.sampled = None;
        } else if rebuild {
            self.sampled = Some(BTreeSet::new());
        }
        let mut repaint = rebuild;
        let last = self.last;
        let from = last.filter(|&at| !jump && time > at);
        let include = self.include_start;
        let crossed = |start| from.is_some_and(|at| start > at || include && start == at);
        let mut pause = false;
        let mut steps = 0usize;
        let mut visit = |index: usize, entry: &mut Entry| -> JsResult<()> {
            if steps.is_multiple_of(128) {
                cx.vm.check_budget()?;
            }
            steps += 1;
            let (start, end) = (entry.cue.start.get(), entry.cue.end.get());
            let active = start <= time && time < end;
            if let Some(sampled) = &mut self.sampled {
                if active {
                    repaint |= sampled.insert(index);
                } else if entry.active {
                    repaint |= sampled.remove(&index);
                }
            }
            let was = last.is_some() && entry.active;
            let normal = from.is_some() && !entry.edited;
            let missed = normal && !was && !active && start <= time && crossed(start);
            if active && !was || missed {
                event(entry.key(), Boundary::Enter, &entry.cue);
            }
            if was && !active || missed {
                pause |= normal && entry.cue.pause.get();
                event(entry.key(), Boundary::Exit, &entry.cue);
            }
            entry.active = active;
            entry.edited = false;
            Ok(())
        };
        let entries = &mut self.ordered;
        if let (Some(at), Some(ends)) = (from.filter(|_| !rebuild), &self.ends) {
            let first = entries.partition_point(|entry| !crossed(entry.cue.start.get()));
            for (i, entry) in entries.iter_mut().enumerate().skip(first) {
                if entry.cue.start.get() > time {
                    break;
                }
                visit(i, entry)?;
            }
            let first = ends.partition_point(|&i| entries[i].cue.end.get() <= at);
            for &i in &ends[first..] {
                let entry = &mut entries[i];
                if entry.cue.end.get() > time {
                    break;
                }
                if !crossed(entry.cue.start.get()) {
                    visit(i, entry)?;
                }
            }
        } else if rebuild || self.ends.is_none() || last != Some(time) {
            for (i, entry) in entries.iter_mut().enumerate() {
                visit(i, entry)?;
            }
        }
        let ends = self.ends.get_or_insert_with(|| {
            let mut ends: Vec<_> = (0..entries.len())
                .filter(|&i| entries[i].cue.end.get() > entries[i].cue.start.get())
                .collect();
            let end = |i: usize| entries[i].cue.end.get();
            ends.sort_unstable_by(|&a, &b| end(a).partial_cmp(&end(b)).unwrap());
            ends
        });
        self.last = Some(time);
        self.include_start = jump || last.is_none() || from.is_none() && include;
        let start = entries.partition_point(|entry| {
            let (start, end) = (entry.cue.start.get(), entry.cue.end.get());
            start < time || start == time && (!self.include_start || end > time)
        });
        let end = ends.partition_point(|&i| entries[i].cue.end.get() <= time);
        let next_start = entries.get(start).map_or(f64::INFINITY, |entry| entry.cue.start.get());
        let next_end = ends.get(end).map_or(f64::INFINITY, |&i| entries[i].cue.end.get());
        Ok((next_start.min(next_end), pause, repaint))
    }

    fn active(&mut self, time: f64) -> &[Entry] {
        if self.active.as_ref().is_some_and(|set| time < set.from || time >= set.until) {
            self.active = None;
        }
        let set = self.active.get_or_insert_with(|| {
            let mut until = f64::INFINITY;
            let mut entries = Vec::new();
            for entry in &self.ordered {
                let (start, end) = (entry.cue.start.get(), entry.cue.end.get());
                if start > time {
                    until = until.min(start);
                    break;
                }
                if end > time {
                    until = until.min(end);
                    entries.push(entry.clone());
                }
            }
            Active { from: time, until, entries }
        });
        &set.entries
    }
}

/// Allocate in the document's realm. Keep the new objects rooted through
/// collection, and publish them together only once all allocations succeed.
pub(super) fn load(cx: &mut Cx, track: &Track, owner: Value, file: webvtt::File) -> JsResult<()> {
    let document = cx.wrap(cx.window().document.get())?;
    let mut regions = Vec::with_capacity(file.regions.len());
    for region in file.regions {
        cx.vm.add_external_bytes(region.id.len() * 2 + size_of::<Region>());
        let object = cx.create("VTTRegion", Region::from(region))?;
        regions.push(cx.vm.keep(object));
    }
    let interface = cx.world.interface_id("VTTCue");
    let mut entries = Vec::with_capacity(file.cues.len());
    let mut order = track.cues.borrow().next;
    for source in file.cues {
        if entries.len().is_multiple_of(128) {
            cx.vm.check_budget()?;
            cx.vm.give_way()?;
        }
        cx.vm.add_external_bytes((source.text.len() + source.id.len()) * 2 + size_of::<Cue>());
        let cue = Rc::new(Cue::from_file(document, source, &regions));
        let object = cx.world.create(cx.vm, interface, None, cue.clone(), None);
        let object = cx.vm.keep(object.into());
        cue.track.set(owner);
        entries.push(Entry { object, cue, order, from_file: true, active: false, edited: true });
        order += 1;
    }
    cx.vm.give_way()?;
    let styles = spook_css::CueClasses::from_webvtt(&file.styles);
    cx.vm.add_external_bytes(styles.rule_bytes());
    let mut cues = track.cues.borrow_mut();
    cues.changed();
    cues.styles = styles;
    cues.next = order;
    cues.ordered.extend(entries);
    // Files can be in reverse order. Inserting each entry separately could
    // move the entire list once per cue. Times may include +Infinity but never NaN.
    cues.ordered.sort_unstable_by(|a, b| a.key().partial_cmp(&b.key()).unwrap());
    drop(cues);
    timeline::changed(cx, track);
    Ok(())
}

/// A time setter has already converted its argument, which could itself have
/// moved this cue to another track.
pub(super) fn retime(cx: &Cx, cue: &Cue) {
    if let Some(track) = cx.state_of::<Track>(cue.track.get()) {
        let mut cues = track.cues.borrow_mut();
        if let Some(mut entry) = cues.take(cx.this) {
            entry.edited = true;
            cues.insert(entry);
        }
        drop(cues);
        timeline::changed(cx, &track);
    }
}

fn remove_entry(cx: &mut Cx, track: &Track, object: Value) {
    let removed = track.cues.borrow_mut().take(object);
    if track.mode.get() == "showing" && removed.is_some_and(|entry| entry.active) {
        timeline::redraw(cx, track);
    } else {
        timeline::changed(cx, track);
    }
}

pub(super) fn add(cx: &mut Cx) -> JsResult {
    let object = cx.arg(0);
    let Some(cue) = cx.state_of::<Cue>(object) else { return cx.type_error("Expected a TextTrackCue") };
    let track = cx.state::<Track>()?;
    if let Some(old) = cx.state_of::<Track>(cue.track.get()) {
        remove_entry(cx, &old, object);
    }
    cue.track.set(cx.this);
    let mut cues = track.cues.borrow_mut();
    let order = cues.next;
    cues.next += 1;
    cues.insert(Entry { object, cue, order, from_file: false, active: false, edited: true });
    drop(cues);
    timeline::changed(cx, &track);
    Ok(Value::Undefined)
}

pub(super) fn remove(cx: &mut Cx) -> JsResult {
    let object = cx.arg(0);
    let Some(cue) = cx.state_of::<Cue>(object) else { return cx.type_error("Expected a TextTrackCue") };
    let track = cx.state::<Track>()?;
    if cue.track.get() != cx.this {
        return cx.throw("NotFoundError", "The cue does not belong to this track");
    }
    remove_entry(cx, &track, object);
    cue.track.set(Value::Null);
    Ok(Value::Undefined)
}

struct List {
    track: Value,
    active: bool,
}

impl State for List {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.track);
    }
}

pub(super) fn list(cx: &mut Cx, active: bool) -> JsResult {
    if cx.state::<Track>()?.mode.get() == "disabled" {
        return Ok(Value::Null);
    }
    let name = if active { "activeCues" } else { "cues" };
    cx.cached(name, |cx| cx.create("TextTrackCueList", List { track: cx.this, active }))
}

fn read<T>(cx: &mut Cx, get: impl FnOnce(&[Entry]) -> T) -> JsResult<T> {
    let list = cx.state::<List>()?;
    let Some(track) = cx.state_of::<Track>(list.track) else { return cx.type_error("Missing text track") };
    if !list.active {
        return Ok(get(&track.cues.borrow().ordered));
    }
    match track.position(cx) {
        Some(time) => Ok(get(track.cues.borrow_mut().active(time))),
        None => Ok(get(&[])),
    }
}

fn count(cx: &mut Cx) -> JsResult<usize> {
    read(cx, |entries| entries.len())
}

fn item(cx: &mut Cx, index: usize) -> JsResult {
    read(cx, |entries| entries.get(index).map_or(Value::Null, |entry| entry.object))
}

pub const CUES: Interface =
    interface("TextTrackCueList").class(|| Rc::new(Items { count, item })).members(&[
        ArrayLike,
        Get("length", |cx| Ok(count(cx)?.into())),
        Method("getCueById", 1, |cx| {
            let id = cx.vm.to_js_string(cx.arg(0))?;
            read(cx, |entries| {
                // Cues without an id are not found by that.
                let found = entries.iter().find(|entry| !id.is_empty() && *entry.cue.id.borrow() == id);
                found.map_or(Value::Null, |entry| entry.object)
            })
        }),
    ]);
