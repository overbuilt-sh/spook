//! `<audio>` and `<video>`: <https://html.spec.whatwg.org/multipage/media.html>
//!
//! None of it plays yet, and `canPlayType` says so. What pages set is kept,
//! and lists of tracks and times are there, but empty.

use super::custom_elements;
use super::factories;
use crate::cssom::sheets::Items;
use crate::dom::{element, events, mutation};
use crate::webidl::Member::{self, ArrayLike, Attr, Const, Get, Handler, Method, Reflect};
use crate::webidl::Reflect::{Bool, Enum, ULong, Url};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A number that a script may change. An event tells of that.
fn set(cx: &mut Cx, name: &'static str, value: Value, event: &'static str) -> JsResult {
    if cx.cached(name, |_| Ok(Value::Undefined))? != value {
        cx.set_cached(name, value);
        cx.queue(vec![cx.this], move |cx, values| _ = events::fire(cx, values[0], event, false, false));
    }
    Ok(Value::Undefined)
}

fn one(cx: &mut Cx, name: &'static str) -> JsResult {
    cx.cached(name, |_| Ok(1.0.into()))
}

fn rate(cx: &mut Cx, name: &'static str) -> JsResult {
    let rate = cx.finite(cx.arg(0))?;
    set(cx, name, rate.into(), "ratechange")
}

fn no_times(cx: &mut Cx) -> JsResult {
    cx.create("TimeRanges", ())
}

pub const AUDIO_VIDEO: Interface = interface("HTMLMediaElement").extends("HTMLElement").members(&[
    Const("NETWORK_EMPTY", 0.0),
    Const("NETWORK_IDLE", 1.0),
    Const("NETWORK_LOADING", 2.0),
    Const("NETWORK_NO_SOURCE", 3.0),
    Const("HAVE_NOTHING", 0.0),
    Const("HAVE_METADATA", 1.0),
    Const("HAVE_CURRENT_DATA", 2.0),
    Const("HAVE_FUTURE_DATA", 3.0),
    Const("HAVE_ENOUGH_DATA", 4.0),
    Get("error", |_| Ok(Value::Null)),
    Reflect("src", "src", Url),
    Attr(
        "srcObject",
        |_| Ok(Value::Null),
        |cx| match cx.arg(0).is_nullish() {
            true => Ok(Value::Undefined),
            false => cx.type_error("That is not something to play"),
        },
    ),
    super::elements::CROSS_ORIGIN,
    Get("currentSrc", |cx| cx.new_string("")),
    Get("networkState", |_| Ok(0.0.into())),
    Get("readyState", |_| Ok(0.0.into())),
    Reflect("preload", "preload", Enum(&["none", "metadata", "auto"], "metadata", "metadata")),
    Get("buffered", no_times),
    Get("played", no_times),
    Get("seekable", no_times),
    Get("seeking", |_| Ok(Value::FALSE)),
    Attr("currentTime", |_| Ok(0.0.into()), |cx| cx.finite(cx.arg(0)).map(|_| Value::Undefined)),
    Get("duration", |_| Ok(f64::NAN.into())),
    Get("paused", |_| Ok(Value::TRUE)),
    Get("ended", |_| Ok(Value::FALSE)),
    Method("canPlayType", 1, |cx| cx.new_string("")),
    Method("load", 0, |_| Ok(Value::Undefined)),
    Member::Async("play", 0, |cx| cx.throw("NotSupportedError", "Media cannot be played")),
    Method("pause", 0, |_| Ok(Value::Undefined)),
    Reflect("autoplay", "autoplay", Bool),
    Reflect("loop", "loop", Bool),
    Reflect("controls", "controls", Bool),
    Reflect("defaultMuted", "muted", Bool),
    Reflect("loading", "loading", Enum(&["lazy", "eager"], "eager", "eager")),
    Attr(
        "volume",
        |cx| one(cx, "volume"),
        |cx| {
            let volume = cx.finite(cx.arg(0))?;
            if !(0.0..=1.0).contains(&volume) {
                return cx.throw("IndexSizeError", "The volume goes from 0 to 1");
            }
            one(cx, "volume")?;
            set(cx, "volume", volume.into(), "volumechange")
        },
    ),
    Attr(
        "muted",
        |cx| cx.cached("muted", |cx| Ok(element::with(cx, |e| e.attr("muted").is_some())?.into())),
        |cx| set(cx, "muted", cx.bool(0).into(), "volumechange"),
    ),
    Attr("playbackRate", |cx| one(cx, "playbackRate"), |cx| rate(cx, "playbackRate")),
    Attr("defaultPlaybackRate", |cx| one(cx, "defaultPlaybackRate"), |cx| rate(cx, "defaultPlaybackRate")),
    Attr(
        "preservesPitch",
        |cx| cx.cached("preservesPitch", |_| Ok(Value::TRUE)),
        |cx| {
            cx.set_cached("preservesPitch", cx.bool(0).into());
            Ok(Value::Undefined)
        },
    ),
    Get("textTracks", tracks),
    Method("addTextTrack", 1, |cx| {
        let kind = cx.string(0)?;
        if !KINDS.contains(&kind.as_str()) {
            return cx.type_error("There is no such kind of track");
        }
        let (label, language) = (cx.string_or(1, "")?, cx.string_or(2, "")?);
        let list = tracks(cx)?;
        let track = Track { from: From::Script { kind, label, language }, mode: Cell::new("hidden") };
        let track = cx.create("TextTrack", track)?;
        if let Some(tracks) = cx.state_of::<Tracks>(list) {
            tracks.added.borrow_mut().push(track);
        }
        cx.queue(vec![list, track], |cx, values| {
            let event = events::create(cx, "TrackEvent", "addtrack", [false; 3], &[("track", values[1])]);
            events::dispatch(cx, values[0], event);
        });
        Ok(track)
    }),
]);

pub const AUDIO: Interface = interface("HTMLAudioElement")
    .extends("HTMLMediaElement")
    .constructor(0, custom_elements::construct)
    .factory("Audio", factories::audio);

pub const VIDEO: Interface = interface("HTMLVideoElement")
    .extends("HTMLMediaElement")
    .constructor(0, custom_elements::construct)
    .members(&[
        Reflect("width", "width", ULong(0)),
        Reflect("height", "height", ULong(0)),
        Get("videoWidth", |_| Ok(0.0.into())),
        Get("videoHeight", |_| Ok(0.0.into())),
        Reflect("poster", "poster", Url),
        Reflect("playsInline", "playsinline", Bool),
    ]);

pub const TIME_RANGES: Interface = interface("TimeRanges").members(&[
    Get("length", |_| Ok(0.0.into())),
    Method("start", 1, no_range),
    Method("end", 1, no_range),
]);

fn no_range(cx: &mut Cx) -> JsResult {
    cx.ulong(0)?;
    cx.throw("IndexSizeError", "There is no such range")
}

// Tracks of text.

const KINDS: [&str; 5] = ["subtitles", "captions", "descriptions", "chapters", "metadata"];

struct Track {
    from: From,
    mode: Cell<&'static str>,
}

/// Where a track comes from.
enum From {
    /// A `<track>`, whose attributes describe it.
    Element(Value),
    Script {
        kind: String,
        label: String,
        language: String,
    },
}

impl State for Track {
    fn trace(&self, tracer: &mut Tracer) {
        if let From::Element(element) = self.from {
            tracer.value(element);
        }
    }
}

/// The text tracks of a media element.
struct Tracks {
    element: Value,
    /// Those that `addTextTrack` added.
    added: RefCell<Vec<Value>>,
}

impl State for Tracks {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.element);
        self.added.borrow().iter().for_each(|track| tracer.value(*track));
    }
}

fn tracks(cx: &mut Cx) -> JsResult {
    let element = cx.this;
    cx.cached("textTracks", |cx| cx.create("TextTrackList", Tracks { element, added: RefCell::default() }))
}

/// The track of the `<track>` that `this` is.
pub fn track_of(cx: &mut Cx) -> JsResult {
    let (element, node) = (cx.this, cx.this_node()?);
    cx.cached("track", |cx| {
        let is_default = mutation::attr(cx, node, "default").is_some();
        let mode = Cell::new(if is_default { "showing" } else { "disabled" });
        cx.create("TextTrack", Track { from: From::Element(element), mode })
    })
}

/// The `<track>`s in a media element.
fn track_elements(cx: &mut Cx, list: &Tracks) -> Vec<NodeId> {
    let Some(node) = cx.node_of(list.element) else { return Vec::new() };
    let document = cx.world.document.borrow();
    document.children(node).filter(|n| document.element(*n).is_some_and(|e| e.is_html("track"))).collect()
}

fn count(cx: &mut Cx) -> JsResult<usize> {
    let list = cx.state::<Tracks>()?;
    Ok(track_elements(cx, &list).len() + list.added.borrow().len())
}

/// <https://html.spec.whatwg.org/multipage/media.html#list-of-text-tracks>
fn item(cx: &mut Cx, index: usize) -> JsResult {
    let list = cx.state::<Tracks>()?;
    let elements = track_elements(cx, &list);
    let Some(node) = elements.get(index) else {
        let added = list.added.borrow().get(index - elements.len()).copied();
        return Ok(added.unwrap_or(Value::Null));
    };
    let element = cx.wrap(*node)?;
    let this = std::mem::replace(&mut cx.this, element);
    let track = track_of(cx);
    cx.this = this;
    track
}

/// What an attribute of the `<track>` says, or what the script said.
fn described(cx: &mut Cx, name: &str, said: fn(&From) -> &str) -> JsResult {
    let track = cx.state::<Track>()?;
    let From::Element(element) = track.from else { return cx.new_string(said(&track.from)) };
    let value = cx.node_of(element).and_then(|node| mutation::attr(cx, node, name));
    let value = match (name, value) {
        ("kind", None) => "subtitles".to_owned(),
        ("kind", Some(kind)) => {
            let known = KINDS.iter().find(|known| kind.eq_ignore_ascii_case(known));
            (*known.unwrap_or(&"metadata")).to_owned()
        }
        (_, value) => value.unwrap_or_default(),
    };
    cx.new_string(&value)
}

pub const TRACKS: Interface =
    interface("TextTrackList").extends("EventTarget").class(|| Rc::new(Items { count, item })).members(&[
        ArrayLike,
        Get("length", |cx| Ok(count(cx)?.into())),
        Method("getTrackById", 1, |cx| cx.string(0).map(|_| Value::Null)),
        Handler("onchange"),
        Handler("onaddtrack"),
        Handler("onremovetrack"),
    ]);

pub const TRACK: Interface = interface("TextTrack").extends("EventTarget").members(&[
    Get("kind", |cx| {
        described(cx, "kind", |from| match from {
            From::Script { kind, .. } => kind,
            From::Element(_) => "",
        })
    }),
    Get("label", |cx| {
        described(cx, "label", |from| match from {
            From::Script { label, .. } => label,
            From::Element(_) => "",
        })
    }),
    Get("language", |cx| {
        described(cx, "srclang", |from| match from {
            From::Script { language, .. } => language,
            From::Element(_) => "",
        })
    }),
    Get("id", |cx| cx.new_string("")),
    Attr(
        "mode",
        |cx| {
            let mode = cx.state::<Track>()?.mode.get();
            cx.new_string(mode)
        },
        |cx| {
            let mode = cx.string(0)?;
            let known = ["disabled", "hidden", "showing"].into_iter().find(|known| *known == mode);
            if let Some(mode) = known {
                cx.state::<Track>()?.mode.set(mode);
            }
            Ok(Value::Undefined)
        },
    ),
    Get("cues", |cx| match cx.state::<Track>()?.mode.get() {
        "disabled" => Ok(Value::Null),
        _ => cx.cached("cues", |cx| cx.create("TextTrackCueList", ())),
    }),
    Handler("oncuechange"),
]);

/// Always empty, as the files of tracks are not loaded yet.
pub const CUES: Interface = interface("TextTrackCueList").members(&[
    ArrayLike,
    Get("length", |_| Ok(0.0.into())),
    Method("getCueById", 1, |cx| cx.string(0).map(|_| Value::Null)),
]);
