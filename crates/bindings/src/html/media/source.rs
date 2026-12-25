//! `MediaSource` and `SourceBuffer`, with which scripts give a film piece by
//! piece: <https://w3c.github.io/media-source/>

use super::playing::{self, Media};
use super::{Ranges, tracks};
use crate::cssom::sheets::Items;
use crate::dom::events;
use crate::webidl::Member::{ArrayLike, Attr, Get, Handler, Method, Static, StaticGet};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use spook_media::{Answer, Append, Done, Nanos, Ready, can_append, has_no_times};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Closed,
    Open,
    Ended,
}

/// More than this at a time is a mistake.
const MAX_BUFFERS: usize = 16;

pub struct Source {
    phase: Cell<Phase>,
    duration: Cell<f64>,
    /// The element that plays it.
    element: Cell<Option<NodeId>>,
    buffers: RefCell<Vec<(Value, Rc<Feed>)>>,
    /// Where scripts let users go in something that has no end yet.
    live: Cell<Option<[f64; 2]>>,
    /// Counts buffers.
    count: Cell<usize>,
}

impl State for Source {
    fn trace(&self, tracer: &mut Tracer) {
        self.buffers.borrow().iter().for_each(|(buffer, _)| tracer.value(*buffer));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    Append,
    Remove,
}

struct Feed {
    id: usize,
    source: Value,
    /// Whether the source still has it.
    is_there: Cell<bool>,
    /// Whether it is known what is in it.
    is_active: Cell<bool>,
    work: Cell<Option<Work>>,
    /// Counts what is to be done. What is said about older things does not matter.
    ticket: Cell<u64>,
    is_sequence: Cell<bool>,
    /// Whether what is in it has no times, so that it can only be in sequence.
    has_no_times: Cell<bool>,
    offset: Cell<f64>,
    window: Cell<[f64; 2]>,
    /// Where the next frame goes, if they follow each other.
    start: Cell<Option<Nanos>>,
    /// Where the last of them ended.
    end: Cell<Nanos>,
    /// Whether the last piece ended in the middle of something.
    is_inside: Cell<bool>,
}

impl State for Feed {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.source);
    }
}

/// The buffers of a source, or those of them that are played.
struct List {
    source: Value,
    is_active: bool,
}

impl State for List {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.source);
    }
}

fn fire_soon(cx: &Cx, target: Value, name: &'static str) {
    cx.queue(vec![target], move |cx, values| _ = events::fire(cx, values[0], name, false, false));
}

fn invalid<T>(cx: &mut Cx, why: &str) -> JsResult<T> {
    cx.throw("InvalidStateError", why)
}

// What the element does.

impl Source {
    /// Whether an element can start to play it.
    pub fn is_closed(&self) -> bool {
        self.phase.get() == Phase::Closed
    }

    fn media(&self, cx: &Cx) -> Option<Rc<Media>> {
        cx.world.players.of(self.element.get()?)
    }

    pub fn live(&self) -> Option<[f64; 2]> {
        self.live.get()
    }

    /// Whether something is on its way.
    pub fn is_busy(&self) -> bool {
        self.buffers.borrow().iter().any(|(_, feed)| feed.work.get().is_some())
    }
}

/// An element plays it from now on.
pub fn opened(cx: &Cx, source: Value, node: NodeId) {
    if let Some(state) = cx.state_of::<Source>(source) {
        state.element.set(Some(node));
        state.phase.set(Phase::Open);
        fire_soon(cx, source, "sourceopen");
    }
}

/// The element does something else:
/// <https://w3c.github.io/media-source/#mediasource-detach>
pub fn closed(cx: &mut Cx, source: Value) {
    let Some(state) = cx.state_of::<Source>(source) else { return };
    state.phase.set(Phase::Closed);
    state.duration.set(f64::NAN);
    state.element.set(None);
    state.live.set(None);
    let feeds = state.buffers.take();
    for (_, feed) in &feeds {
        feed.is_there.set(false);
        feed.work.set(None);
        feed.ticket.set(feed.ticket.get() + 1);
    }
    if feeds.iter().any(|(_, feed)| feed.is_active.replace(false)) {
        list_changed(cx, source, true, "removesourcebuffer");
    }
    if !feeds.is_empty() {
        list_changed(cx, source, false, "removesourcebuffer");
    }
    fire_soon(cx, source, "sourceclose");
}

/// The file says how long it is, which counts unless the script said it before.
pub fn duration_found(cx: &mut Cx, media: &Rc<Media>, source: Value, duration: f64) {
    if let Some(state) = cx.state_of::<Source>(source).filter(|state| state.duration.get().is_nan()) {
        state.duration.set(duration);
        playing::duration_changed(cx, media, duration);
    }
}

/// Something that a buffer was asked for is done.
pub fn done(cx: &mut Cx, media: &Rc<Media>, source: Value, done: &Done) {
    let Some(state) = cx.state_of::<Source>(source) else { return };
    let is_it = |(_, feed): &&(Value, Rc<Feed>)| (feed.id, feed.ticket.get()) == (done.source, done.ticket);
    let Some((buffer, feed)) = state.buffers.borrow().iter().find(is_it).cloned() else { return };
    if feed.work.get() == Some(Work::Append) {
        if done.has_started && !feed.is_active.replace(true) {
            list_changed(cx, source, true, "addsourcebuffer");
        }
        if done.offset != playing::nanos(feed.offset.get()) {
            feed.offset.set(playing::seconds(done.offset));
        }
        feed.start.set(done.start);
        feed.end.set(done.end);
        feed.is_inside.set(done.is_inside);
        if done.result.is_err() {
            // <https://w3c.github.io/media-source/#sourcebuffer-append-error>
            media.with(|player| player.reset(feed.id, false));
            feed.is_inside.set(false);
            feed.work.set(None);
            fire_soon(cx, buffer, "error");
            fire_soon(cx, buffer, "updateend");
            return end(cx, source, &state, Some("decode"));
        }
        let end = playing::seconds(done.end);
        if end > state.duration.get() {
            state.duration.set(end);
            playing::duration_changed(cx, media, end);
        }
        playing::fire_soon(cx, media, "progress");
    }
    feed.work.set(None);
    fire_soon(cx, buffer, "update");
    fire_soon(cx, buffer, "updateend");
}

/// <https://w3c.github.io/media-source/#end-of-stream-algorithm>
fn end(cx: &mut Cx, source: Value, state: &Source, error: Option<&str>) {
    state.phase.set(Phase::Ended);
    fire_soon(cx, source, "sourceended");
    let Some(media) = state.media(cx) else { return };
    match error {
        None => {
            let end = media.with(|player| player.end()).map_or(0.0, playing::seconds);
            if state.duration.replace(end) != end {
                playing::duration_changed(cx, &media, end);
            }
            media.with(|player| player.set_complete(true));
        }
        Some("network") => playing::source_broke(cx, &media, false, "The script could not load more"),
        Some(_) => playing::source_broke(cx, &media, true, "The script gave something broken"),
    }
}

// Lists.

/// The list object of a source, which stays the same.
fn list(cx: &mut Cx, source: Value, is_active: bool) -> JsResult {
    let this = std::mem::replace(&mut cx.this, source);
    let name = if is_active { "activeSourceBuffers" } else { "sourceBuffers" };
    let list = cx.cached(name, |cx| cx.create("SourceBufferList", List { source, is_active }));
    cx.this = this;
    list
}

fn list_changed(cx: &mut Cx, source: Value, is_active: bool, event: &'static str) {
    if let Ok(list) = list(cx, source, is_active) {
        fire_soon(cx, list, event);
    }
}

fn listed(cx: &mut Cx) -> JsResult<Vec<Value>> {
    let list = cx.state::<List>()?;
    let Some(source) = cx.state_of::<Source>(list.source) else { return Ok(Vec::new()) };
    let feeds = source.buffers.borrow();
    let listed = feeds.iter().filter(|(_, feed)| !list.is_active || feed.is_active.get());
    Ok(listed.map(|(buffer, _)| *buffer).collect())
}

fn count(cx: &mut Cx) -> JsResult<usize> {
    Ok(listed(cx)?.len())
}

fn item(cx: &mut Cx, index: usize) -> JsResult {
    Ok(listed(cx)?.get(index).copied().unwrap_or(Value::Null))
}

pub const BUFFERS: Interface =
    interface("SourceBufferList").extends("EventTarget").class(|| Rc::new(Items { count, item })).members(&[
        ArrayLike,
        Get("length", |cx| Ok((count(cx)? as f64).into())),
        Handler("onaddsourcebuffer"),
        Handler("onremovesourcebuffer"),
    ]);

// Sources.

/// Returns the state of `this` if it is open, and nothing is on its way.
fn at_rest(cx: &mut Cx) -> JsResult<Rc<Source>> {
    let source = cx.state::<Source>()?;
    if source.phase.get() != Phase::Open {
        return invalid(cx, "The source is not open");
    }
    if source.is_busy() {
        return invalid(cx, "A buffer is still busy");
    }
    Ok(source)
}

fn set_duration(cx: &mut Cx) -> JsResult {
    let duration = cx.vm.to_number(cx.arg(0))?;
    if duration.is_nan() || duration < 0.0 {
        return cx.type_error("That is no duration");
    }
    let source = at_rest(cx)?;
    if source.duration.get() == duration {
        return Ok(Value::Undefined);
    }
    let Some(media) = source.media(cx) else { return Ok(Value::Undefined) };
    let (last, end) = media.with(|player| (player.last(), player.end())).unwrap_or_default();
    if duration < playing::seconds(last) {
        return invalid(cx, "There are pictures or sounds after that, which have to be removed first");
    }
    let duration = duration.max(playing::seconds(end));
    source.duration.set(duration);
    playing::duration_changed(cx, &media, duration);
    Ok(Value::Undefined)
}

fn add_buffer(cx: &mut Cx) -> JsResult {
    let (kind, source) = (cx.string(0)?, cx.state::<Source>()?);
    if kind.is_empty() {
        return cx.type_error("The type is empty");
    }
    if can_append(&kind) == Answer::No {
        return cx.throw("NotSupportedError", "That cannot be played");
    }
    if source.phase.get() != Phase::Open {
        return invalid(cx, "The source is not open");
    }
    let media = source.media(cx);
    let has_started = media.as_ref().is_some_and(|media| media.ready.get() > Ready::Nothing);
    if has_started || source.buffers.borrow().len() >= MAX_BUFFERS {
        return cx.throw("QuotaExceededError", "There can be no more buffers");
    }
    let (this, id) = (cx.this, source.count.get());
    source.count.set(id + 1);
    let feed = Feed {
        id,
        source: this,
        is_there: Cell::new(true),
        is_active: Cell::new(false),
        work: Cell::new(None),
        ticket: Cell::new(0),
        is_sequence: Cell::new(has_no_times(&kind)),
        has_no_times: Cell::new(has_no_times(&kind)),
        offset: Cell::new(0.0),
        window: Cell::new([0.0, f64::INFINITY]),
        start: Cell::new(None),
        end: Cell::new(0),
        is_inside: Cell::new(false),
    };
    let buffer = cx.create("SourceBuffer", feed)?;
    if let Some(feed) = cx.state_of::<Feed>(buffer) {
        source.buffers.borrow_mut().push((buffer, feed));
    }
    if let Some(media) = media {
        media.with(|player| player.add_source(id));
    }
    list_changed(cx, this, false, "addsourcebuffer");
    Ok(buffer)
}

fn remove_buffer(cx: &mut Cx) -> JsResult {
    let (buffer, this) = (cx.arg(0), cx.this);
    let Some(feed) = cx.state_of::<Feed>(buffer) else {
        return cx.type_error("The argument is not a SourceBuffer");
    };
    let source = cx.state::<Source>()?;
    let place = source.buffers.borrow().iter().position(|(known, _)| *known == buffer);
    let Some(place) = place else { return cx.throw("NotFoundError", "That is not a buffer of this source") };
    if feed.work.take().is_some() {
        feed.ticket.set(feed.ticket.get() + 1);
        fire_soon(cx, buffer, "abort");
        fire_soon(cx, buffer, "updateend");
    }
    source.buffers.borrow_mut().remove(place);
    feed.is_there.set(false);
    if feed.is_active.replace(false) {
        list_changed(cx, this, true, "removesourcebuffer");
    }
    list_changed(cx, this, false, "removesourcebuffer");
    if let Some(media) = source.media(cx) {
        media.with(|player| player.remove_source(feed.id));
    }
    Ok(Value::Undefined)
}

pub const SOURCE: Interface = interface("MediaSource")
    .extends("EventTarget")
    .constructor(0, |cx| {
        cx.construct(Source {
            phase: Cell::new(Phase::Closed),
            duration: Cell::new(f64::NAN),
            element: Cell::new(None),
            buffers: RefCell::default(),
            live: Cell::new(None),
            count: Cell::new(0),
        })
    })
    .members(&[
        Get("sourceBuffers", |cx| {
            cx.state::<Source>()?;
            list(cx, cx.this, false)
        }),
        Get("activeSourceBuffers", |cx| {
            cx.state::<Source>()?;
            list(cx, cx.this, true)
        }),
        Get("readyState", |cx| {
            let name = match cx.state::<Source>()?.phase.get() {
                Phase::Closed => "closed",
                Phase::Open => "open",
                Phase::Ended => "ended",
            };
            cx.new_string(name)
        }),
        Attr("duration", |cx| Ok(cx.state::<Source>()?.duration.get().into()), set_duration),
        Method("addSourceBuffer", 1, add_buffer),
        Method("removeSourceBuffer", 1, remove_buffer),
        Method("endOfStream", 0, |cx| {
            let error = if cx.has(0) { Some(cx.string(0)?) } else { None };
            if error.as_deref().is_some_and(|error| !matches!(error, "network" | "decode")) {
                return cx.type_error("There is no such error");
            }
            let source = at_rest(cx)?;
            end(cx, cx.this, &source, error.as_deref());
            Ok(Value::Undefined)
        }),
        Method("setLiveSeekableRange", 2, |cx| {
            let [start, end] = [cx.double(0)?, cx.double(1)?];
            let source = cx.state::<Source>()?;
            if source.phase.get() != Phase::Open {
                return invalid(cx, "The source is not open");
            }
            if start < 0.0 || start > end {
                return cx.type_error("That is no range");
            }
            source.live.set(Some([start, end]));
            Ok(Value::Undefined)
        }),
        Method("clearLiveSeekableRange", 0, |cx| {
            let source = cx.state::<Source>()?;
            if source.phase.get() != Phase::Open {
                return invalid(cx, "The source is not open");
            }
            source.live.set(None);
            Ok(Value::Undefined)
        }),
        Static("isTypeSupported", 1, |cx| {
            let kind = cx.string(0)?;
            Ok((can_append(&kind) == Answer::Probably).into())
        }),
        StaticGet("canConstructInDedicatedWorker", |_| Ok(Value::FALSE)),
        Handler("onsourceopen"),
        Handler("onsourceended"),
        Handler("onsourceclose"),
    ]);

// Buffers.

/// What `this` is, if it can be changed now.
fn feed(cx: &mut Cx) -> JsResult<(Rc<Feed>, Rc<Source>)> {
    let feed = cx.state::<Feed>()?;
    let source = cx.state_of::<Source>(feed.source).filter(|_| feed.is_there.get());
    let Some(source) = source else { return invalid(cx, "The source does not have this buffer anymore") };
    if feed.work.get().is_some() {
        return invalid(cx, "The buffer is still busy");
    }
    Ok((feed, source))
}

/// More comes after the end.
fn reopen(cx: &Cx, feed: &Feed, source: &Source) {
    if source.phase.get() == Phase::Ended {
        source.phase.set(Phase::Open);
        fire_soon(cx, feed.source, "sourceopen");
        if let Some(media) = source.media(cx) {
            media.with(|player| player.set_complete(false));
        }
    }
}

/// Starts something, and returns its number.
fn begin(cx: &Cx, feed: &Feed, work: Work) -> u64 {
    feed.work.set(Some(work));
    feed.ticket.set(feed.ticket.get() + 1);
    fire_soon(cx, cx.this, "updatestart");
    feed.ticket.get()
}

/// <https://w3c.github.io/media-source/#dom-sourcebuffer-appendbuffer>
fn append(cx: &mut Cx) -> JsResult {
    let bytes = cx.arg(0);
    let bytes = crate::crypto::bytes(cx, bytes)?;
    let (feed, source) = feed(cx)?;
    let Some(media) = source.media(cx) else { return invalid(cx, "Nothing plays this") };
    if playing::has_failed(cx, &media) {
        return invalid(cx, "It cannot be played anymore");
    }
    reopen(cx, &feed, &source);
    if media.with(|player| player.make_room(feed.id, bytes.len())) == Some(false) {
        return cx.throw("QuotaExceededError", "The buffer is full");
    }
    let ticket = begin(cx, &feed, Work::Append);
    let append = Append {
        ticket,
        offset: playing::nanos(feed.offset.get()),
        window: feed.window.get().map(playing::nanos),
        is_sequence: feed.is_sequence.get(),
        start: feed.start.get(),
        end: feed.end.get(),
    };
    media.with(|player| player.append(feed.id, bytes, append));
    Ok(Value::Undefined)
}

/// <https://w3c.github.io/media-source/#dom-sourcebuffer-abort>
fn abort(cx: &mut Cx) -> JsResult {
    let feed = cx.state::<Feed>()?;
    let source = cx.state_of::<Source>(feed.source).filter(|_| feed.is_there.get());
    let Some(source) = source.filter(|source| source.phase.get() == Phase::Open) else {
        return invalid(cx, "The source is not open, or does not have this buffer");
    };
    match feed.work.get() {
        Some(Work::Remove) => return invalid(cx, "Something is being removed"),
        Some(Work::Append) => {
            feed.work.set(None);
            fire_soon(cx, cx.this, "abort");
            fire_soon(cx, cx.this, "updateend");
        }
        None => {}
    }
    feed.ticket.set(feed.ticket.get() + 1);
    feed.is_inside.set(false);
    feed.window.set([0.0, f64::INFINITY]);
    if feed.is_sequence.get() {
        feed.start.set(Some(feed.end.get()));
    }
    if let Some(media) = source.media(cx) {
        media.with(|player| player.reset(feed.id, false));
    }
    Ok(Value::Undefined)
}

/// <https://w3c.github.io/media-source/#dom-sourcebuffer-remove>
fn remove(cx: &mut Cx) -> JsResult {
    let (start, end) = (cx.double(0)?, cx.vm.to_number(cx.arg(1))?);
    let (feed, source) = feed(cx)?;
    let duration = source.duration.get();
    if duration.is_nan() || start < 0.0 || start > duration || end.is_nan() || end <= start {
        return cx.type_error("That is no range of what is there");
    }
    reopen(cx, &feed, &source);
    let ticket = begin(cx, &feed, Work::Remove);
    if let Some(media) = source.media(cx) {
        media.with(|player| player.remove(feed.id, ticket, [start, end].map(playing::nanos)));
    }
    Ok(Value::Undefined)
}

fn change_type(cx: &mut Cx) -> JsResult {
    let kind = cx.string(0)?;
    if kind.is_empty() {
        return cx.type_error("The type is empty");
    }
    let (feed, source) = feed(cx)?;
    if can_append(&kind) == Answer::No {
        return cx.throw("NotSupportedError", "That cannot be played");
    }
    reopen(cx, &feed, &source);
    feed.is_inside.set(false);
    if let Some(media) = source.media(cx) {
        media.with(|player| player.reset(feed.id, true));
    }
    feed.has_no_times.set(has_no_times(&kind));
    if feed.has_no_times.get() {
        feed.start.set(Some(feed.end.get()));
        feed.is_sequence.set(true);
    }
    Ok(Value::Undefined)
}

/// Whether the place of what comes next can be changed.
fn check_outside(cx: &mut Cx, feed: &Feed) -> JsResult<()> {
    if feed.is_inside.get() {
        return invalid(cx, "The last piece did not end where a segment does");
    }
    Ok(())
}

pub const BUFFER: Interface = interface("SourceBuffer").extends("EventTarget").members(&[
    Attr(
        "mode",
        |cx| {
            let is_sequence = cx.state::<Feed>()?.is_sequence.get();
            cx.new_string(if is_sequence { "sequence" } else { "segments" })
        },
        |cx| {
            let is_sequence = match &*cx.string(0)? {
                "segments" => false,
                "sequence" => true,
                _ => return Ok(Value::Undefined),
            };
            let (feed, source) = feed(cx)?;
            if feed.has_no_times.get() && !is_sequence {
                return cx.type_error("What is in it has no times");
            }
            reopen(cx, &feed, &source);
            check_outside(cx, &feed)?;
            if is_sequence {
                feed.start.set(Some(feed.end.get()));
            }
            feed.is_sequence.set(is_sequence);
            Ok(Value::Undefined)
        },
    ),
    Get("updating", |cx| Ok(cx.state::<Feed>()?.work.get().is_some().into())),
    Get("buffered", |cx| {
        let feed = cx.state::<Feed>()?;
        let source = cx.state_of::<Source>(feed.source).filter(|_| feed.is_there.get());
        let Some(source) = source else { return invalid(cx, "The source does not have this buffer anymore") };
        let media = source.media(cx);
        let ranges = media.and_then(|media| media.with(|player| player.buffered_in(feed.id)));
        let ranges = ranges.unwrap_or_default().into_iter().map(|range| range.map(playing::seconds));
        let ranges: Vec<_> = ranges.collect();
        // The same object as before, if nothing changed.
        let old = cx.cached("buffered", |_| Ok(Value::Undefined))?;
        if cx.state_of::<Ranges>(old).is_some_and(|old| old.0 == ranges) {
            return Ok(old);
        }
        let new = cx.create("TimeRanges", Ranges(ranges))?;
        cx.set_cached("buffered", new);
        Ok(new)
    }),
    Attr(
        "timestampOffset",
        |cx| Ok(cx.state::<Feed>()?.offset.get().into()),
        |cx| {
            let offset = cx.double(0)?;
            let (feed, source) = feed(cx)?;
            reopen(cx, &feed, &source);
            check_outside(cx, &feed)?;
            if feed.is_sequence.get() {
                feed.start.set(Some(playing::nanos(offset)));
            }
            feed.offset.set(offset);
            Ok(Value::Undefined)
        },
    ),
    Get("textTracks", tracks::tracks),
    Attr(
        "appendWindowStart",
        |cx| Ok(cx.state::<Feed>()?.window.get()[0].into()),
        |cx| {
            let start = cx.double(0)?;
            let (feed, _) = feed(cx)?;
            let [_, end] = feed.window.get();
            if start < 0.0 || start >= end {
                return cx.type_error("That is not before the end");
            }
            feed.window.set([start, end]);
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "appendWindowEnd",
        |cx| Ok(cx.state::<Feed>()?.window.get()[1].into()),
        |cx| {
            let end = cx.vm.to_number(cx.arg(0))?;
            let (feed, _) = feed(cx)?;
            let [start, _] = feed.window.get();
            if end.is_nan() || end <= start {
                return cx.type_error("That is not after the start");
            }
            feed.window.set([start, end]);
            Ok(Value::Undefined)
        },
    ),
    Method("appendBuffer", 1, append),
    Method("abort", 0, abort),
    Method("changeType", 1, change_type),
    Method("remove", 2, remove),
    Handler("onupdatestart"),
    Handler("onupdate"),
    Handler("onupdateend"),
    Handler("onerror"),
    Handler("onabort"),
]);
