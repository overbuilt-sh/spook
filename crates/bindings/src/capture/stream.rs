//! Tracks that belong together: <https://w3c.github.io/mediacapture-main/#mediastream>

use super::recorder;
use super::track::{self, Track};
use crate::crypto::random_uuid;
use crate::dom::events;
use crate::html::media;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::RefCell;
use std::rc::Rc;

pub struct Stream {
    id: String,
    tracks: RefCell<Vec<ObjectId>>,
}

impl State for Stream {
    fn trace(&self, tracer: &mut Tracer) {
        self.tracks.borrow().iter().for_each(|track| tracer.object(*track));
    }
}

impl Stream {
    fn new(tracks: Vec<ObjectId>) -> Self {
        Self { id: random_uuid().unwrap_or_default(), tracks: RefCell::new(tracks) }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Its tracks, in the order in which they were added.
    pub fn tracks(&self, cx: &Cx) -> Vec<(ObjectId, Rc<Track>)> {
        let all = self.tracks.borrow();
        all.iter().filter_map(|track| Some((*track, cx.state_of::<Track>((*track).into())?))).collect()
    }

    pub fn has(&self, track: ObjectId) -> bool {
        self.tracks.borrow().contains(&track)
    }

    pub fn is_active(&self, cx: &Cx) -> bool {
        self.tracks(cx).iter().any(|(_, track)| track.is_live())
    }
}

pub fn make(cx: &mut Cx, tracks: Vec<ObjectId>) -> JsResult {
    cx.create("MediaStream", Stream::new(tracks))
}

/// An empty one for what another browser sends.
pub fn make_named(cx: &mut Cx, name: &str) -> JsResult {
    cx.create("MediaStream", Stream { id: name.to_owned(), tracks: RefCell::default() })
}

/// Puts a track in or takes it out because the other side of a call did, and tells
/// scripts: <https://w3c.github.io/webrtc-pc/#mediastreamtrack-network-use>
pub fn change_remotely(cx: &mut Cx, target: Value, value: Value, is_there: bool) {
    let (Some(stream), Value::Object(track)) = (cx.state_of::<Stream>(target), value) else { return };
    if !set(cx, &stream, track, is_there) {
        return;
    }
    let kind = if is_there { "addtrack" } else { "removetrack" };
    let event = events::create(cx, "MediaStreamTrackEvent", kind, [false; 3], &[("track", value)]);
    events::dispatch(cx, target, event);
}

/// Whoever plays or records a stream with this track may be done.
pub fn track_ended(cx: &mut Cx, track: ObjectId) {
    recorder::track_ended(cx);
    media::streams_changed(cx, |stream| stream.has(track));
}

fn track_argument(cx: &mut Cx, value: Value) -> JsResult<ObjectId> {
    match value {
        Value::Object(object) if cx.state_of::<Track>(value).is_some() => Ok(object),
        _ => cx.type_error("That is not a MediaStreamTrack"),
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let from = cx.arg(0);
    let mut tracks = Vec::new();
    if let Some(stream) = cx.state_of::<Stream>(from) {
        tracks.clone_from(&stream.tracks.borrow());
    } else if !from.is_undefined() {
        let values = cx.vm.values_of(from)?;
        cx.hold(&values);
        for value in values {
            let track = track_argument(cx, value)?;
            if !tracks.contains(&track) {
                tracks.push(track);
            }
        }
    }
    cx.construct(Stream::new(tracks))
}

fn list(cx: &mut Cx, is_wanted: fn(&Track) -> bool) -> JsResult {
    let stream = cx.state::<Stream>()?;
    let tracks = stream.tracks(cx);
    let tracks = tracks.iter().filter(|(_, track)| is_wanted(track)).map(|(object, _)| (*object).into());
    Ok(cx.vm.new_array(tracks.collect()).into())
}

/// Puts a track in or takes it out, and tells whoever plays the stream.
fn change(cx: &mut Cx, is_there: bool) -> JsResult {
    let track = track_argument(cx, cx.arg(0))?;
    let stream = cx.state::<Stream>()?;
    set(cx, &stream, track, is_there);
    Ok(Value::Undefined)
}

/// Returns whether that changed anything.
fn set(cx: &mut Cx, stream: &Stream, track: ObjectId, is_there: bool) -> bool {
    if stream.has(track) == is_there {
        return false;
    }
    if is_there {
        cx.world.hold_new(track.into());
        stream.tracks.borrow_mut().push(track);
    } else {
        stream.tracks.borrow_mut().retain(|known| *known != track);
    }
    media::streams_changed(cx, |changed| std::ptr::eq(changed, stream));
    recorder::stream_changed(cx, stream);
    true
}

pub const STREAM: Interface =
    interface("MediaStream").extends("EventTarget").constructor(0, construct).members(&[
        Get("id", |cx| {
            let stream = cx.state::<Stream>()?;
            cx.new_string(&stream.id)
        }),
        Method("getAudioTracks", 0, |cx| list(cx, |track| !track.is_video)),
        Method("getVideoTracks", 0, |cx| list(cx, |track| track.is_video)),
        Method("getTracks", 0, |cx| list(cx, |_| true)),
        Method("getTrackById", 1, |cx| {
            let (id, stream) = (cx.string(0)?, cx.state::<Stream>()?);
            let found = stream.tracks(cx).into_iter().find(|(_, track)| track.id() == id);
            Ok(found.map_or(Value::Null, |(object, _)| object.into()))
        }),
        Method("addTrack", 1, |cx| change(cx, true)),
        Method("removeTrack", 1, |cx| change(cx, false)),
        Method("clone", 0, |cx| {
            let stream = cx.state::<Stream>()?;
            let mut copies = Vec::new();
            for (_, own) in stream.tracks(cx) {
                let copy = track::copy(cx, &own)?;
                cx.hold(&[copy]);
                copies.extend(copy.as_object());
            }
            make(cx, copies)
        }),
        Get("active", |cx| {
            let stream = cx.state::<Stream>()?;
            Ok(stream.is_active(cx).into())
        }),
        Handler("onaddtrack"),
        Handler("onremovetrack"),
    ]);
