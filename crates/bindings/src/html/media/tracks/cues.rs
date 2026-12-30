//! A track owns its cues. Both of its live `TextTrackCueList`s read from here.

use super::Track;
use super::vtt::{Cue, Region};
use crate::cssom::sheets::Items;
use crate::webidl::Member::{ArrayLike, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_html::webvtt;
use spook_js::{JsResult, Tracer, Value};
use std::rc::Rc;

#[derive(Clone)]
struct Entry {
    object: Value,
    cue: Rc<Cue>,
    /// When it was added to this track. Changing the times preserves this.
    order: u64,
    /// A script moving or re-adding a cue takes it out of the file.
    from_file: bool,
}

impl Entry {
    /// Earlier starts first, then later ends first, then insertion order:
    /// <https://html.spec.whatwg.org/multipage/media.html#text-track-cue-order>
    fn key(&self) -> (f64, f64, u64) {
        (self.cue.start.get(), -self.cue.end.get(), self.order)
    }
}

#[derive(Default)]
pub(super) struct Collection {
    ordered: Vec<Entry>,
    next: u64,
    active: Option<Active>,
}

/// A snapshot valid until the next start, end, backwards seek or list change.
struct Active {
    from: f64,
    until: f64,
    entries: Vec<Entry>,
}

impl Collection {
    pub(super) fn trace(&self, tracer: &mut Tracer) {
        // The active entries are always a subset of these.
        self.ordered.iter().for_each(|entry| tracer.value(entry.object));
        let active = self.active.as_ref().map_or(0, |set| set.entries.capacity());
        tracer.add_bytes((self.ordered.capacity() + active) * size_of::<Entry>());
    }

    pub(super) fn clear_file(&mut self) {
        self.active = None;
        self.ordered.retain(|entry| {
            if entry.from_file {
                entry.cue.track.set(Value::Null);
            }
            !entry.from_file
        });
    }

    fn take(&mut self, object: Value) -> Option<Entry> {
        let index = self.ordered.iter().position(|entry| entry.object == object)?;
        self.active = None;
        Some(self.ordered.remove(index))
    }

    fn insert(&mut self, entry: Entry) {
        let key = entry.key();
        let index = self.ordered.partition_point(|other| other.key() < key);
        self.active = None;
        self.ordered.insert(index, entry);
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
        entries.push(Entry { object, cue, order, from_file: true });
        order += 1;
    }
    cx.vm.give_way()?;
    let mut cues = track.cues.borrow_mut();
    cues.active = None;
    cues.next = order;
    cues.ordered.extend(entries);
    // Files can be in reverse order. Inserting each entry separately could
    // move the entire list once per cue. Times may include +Infinity but never NaN.
    cues.ordered.sort_unstable_by(|a, b| a.key().partial_cmp(&b.key()).unwrap());
    Ok(())
}

/// A time setter has already converted its argument, which could itself have
/// moved this cue to another track.
pub(super) fn retime(cx: &Cx, cue: &Cue) {
    if let Some(track) = cx.state_of::<Track>(cue.track.get()) {
        let mut cues = track.cues.borrow_mut();
        if let Some(entry) = cues.take(cx.this) {
            cues.insert(entry);
        }
    }
}

pub(super) fn add(cx: &mut Cx) -> JsResult {
    let object = cx.arg(0);
    let Some(cue) = cx.state_of::<Cue>(object) else { return cx.type_error("Expected a TextTrackCue") };
    let track = cx.state::<Track>()?;
    if let Some(old) = cx.state_of::<Track>(cue.track.get()) {
        old.cues.borrow_mut().take(object);
    }
    cue.track.set(cx.this);
    let mut cues = track.cues.borrow_mut();
    let order = cues.next;
    cues.next += 1;
    cues.insert(Entry { object, cue, order, from_file: false });
    Ok(Value::Undefined)
}

pub(super) fn remove(cx: &mut Cx) -> JsResult {
    let object = cx.arg(0);
    let Some(cue) = cx.state_of::<Cue>(object) else { return cx.type_error("Expected a TextTrackCue") };
    let track = cx.state::<Track>()?;
    if cue.track.get() != cx.this {
        return cx.throw("NotFoundError", "The cue does not belong to this track");
    }
    track.cues.borrow_mut().take(object);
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
                let found = entries.iter().find(|entry| *entry.cue.id.borrow() == id);
                found.map_or(Value::Null, |entry| entry.object)
            })
        }),
    ]);
