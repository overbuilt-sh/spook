//! `<audio>` and `<video>`: <https://html.spec.whatwg.org/multipage/media.html>

pub mod controls;
mod parts;
mod playing;
pub mod session;
pub mod source;
mod streaming;
pub mod tracks;

use super::custom_elements;
use super::elements::CROSS_ORIGIN;
use super::{factories, reflect};
use crate::webidl::Member::{Async, Attr, Const, Get, Handler, Method, Reflect};
use crate::webidl::Reflect::{Bool, Enum, ULong, Url};
use crate::webidl::{Cx, Interface, State, interface};
pub use playing::media as player_of;
pub use playing::{
    Media, Players, adopted, attribute_changed, children_changed, connected, disconnected, find_new, frame,
    is_in_hidden_frame, look, may_play_hidden, moving, pause_hidden, place, removing, run_video_frames,
    set_route, visibility_changed,
};
use spook_js::{JsResult, Value};
use spook_media::Answer;
use std::rc::Rc;
pub use streaming::streams_changed;

/// Something about the player of an element, if it ever had one.
fn known<T>(cx: &mut Cx, without: T, get: impl FnOnce(&Media) -> T) -> JsResult<T> {
    let node = cx.this_node()?;
    Ok(cx.world.players.of(node).map_or(without, |media| get(&media)))
}

fn number(cx: &mut Cx, without: f64, get: impl FnOnce(&Media) -> f64) -> JsResult {
    known(cx, without, get).map(Value::from)
}

fn flag(cx: &mut Cx, without: bool, get: impl FnOnce(&Media) -> bool) -> JsResult {
    known(cx, without, get).map(Value::from)
}

fn media(cx: &mut Cx) -> JsResult<Rc<Media>> {
    let node = cx.this_node()?;
    playing::media(cx, node)
}

/// How much is loaded before it plays: <https://html.spec.whatwg.org/multipage/media.html#attr-media-preload>
const PRELOAD: crate::webidl::Reflect = Enum(&["none", "metadata", "auto"], "metadata", "metadata");

fn is_streaming(cx: &mut Cx) -> JsResult<bool> {
    known(cx, false, Media::is_streaming)
}

fn ranges(cx: &mut Cx, get: impl FnOnce(&Media) -> Vec<[f64; 2]>) -> JsResult {
    let ranges = known(cx, Vec::new(), get)?;
    cx.create("TimeRanges", Ranges(ranges))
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
    Get("error", |cx| cx.cached("error", |_| Ok(Value::Null))),
    Reflect("src", "src", Url),
    Attr("srcObject", streaming::get, streaming::set),
    CROSS_ORIGIN,
    Get("currentSrc", |cx| {
        let address = known(cx, String::new(), |media| media.address.borrow().clone())?;
        cx.new_string(&address)
    }),
    Get("networkState", |cx| number(cx, 0.0, |media| f64::from(media.network.get()))),
    Get("readyState", |cx| number(cx, 0.0, |media| f64::from(media.ready.get() as u8))),
    Attr(
        "preload",
        |cx| match is_streaming(cx)? {
            true => cx.new_string("none"),
            false => reflect::get(cx, "preload", PRELOAD),
        },
        |cx| match is_streaming(cx)? {
            true => Ok(Value::Undefined),
            false => reflect::set(cx, "preload", PRELOAD),
        },
    ),
    Get("buffered", |cx| ranges(cx, Media::buffered)),
    Get("played", |cx| {
        let task = cx.world.tasks_begun.get();
        ranges(cx, |media| media.played(task))
    }),
    Get("seekable", |cx| ranges(cx, Media::seekable)),
    Get("seeking", |cx| flag(cx, false, |media| media.is_seeking.get())),
    Attr(
        "currentTime",
        |cx| {
            let task = cx.world.tasks_begun.get();
            number(cx, 0.0, |media| media.official_position(task))
        },
        |cx| {
            let to = cx.finite(cx.arg(0))?;
            let media = media(cx)?;
            playing::set_position(cx, &media, to);
            Ok(Value::Undefined)
        },
    ),
    Method("fastSeek", 1, |cx| {
        let to = cx.finite(cx.arg(0))?;
        let media = media(cx)?;
        playing::seek(cx, &media, to);
        Ok(Value::Undefined)
    }),
    Get("duration", |cx| number(cx, f64::NAN, |media| media.duration.get())),
    Get("paused", |cx| flag(cx, true, |media| media.is_paused.get())),
    Get("ended", |cx| {
        let node = cx.this_node()?;
        Ok(cx.world.players.of(node).is_some_and(|media| media.ended_playback(cx)).into())
    }),
    Method("canPlayType", 1, |cx| {
        let kind = cx.string(0)?;
        cx.new_string(match spook_media::can_play(&kind) {
            Answer::No => "",
            Answer::Maybe => "maybe",
            Answer::Probably => "probably",
        })
    }),
    Method("load", 0, |cx| {
        let media = media(cx)?;
        playing::load(cx, &media);
        Ok(Value::Undefined)
    }),
    Async("play", 0, |cx| {
        let media = media(cx)?;
        playing::play(cx, &media)
    }),
    Method("pause", 0, |cx| {
        let media = media(cx)?;
        playing::pause(cx, &media);
        Ok(Value::Undefined)
    }),
    Reflect("loading", "loading", Enum(&["lazy", "eager"], "eager", "eager")),
    Reflect("autoplay", "autoplay", Bool),
    Reflect("loop", "loop", Bool),
    Reflect("controls", "controls", Bool),
    Reflect("defaultMuted", "muted", Bool),
    Attr(
        "volume",
        |cx| number(cx, 1.0, |media| media.volume.get()),
        |cx| {
            let volume = cx.finite(cx.arg(0))?;
            if !(0.0..=1.0).contains(&volume) {
                return cx.throw("IndexSizeError", "The volume goes from 0 to 1");
            }
            let media = media(cx)?;
            if media.volume.replace(volume) != volume {
                playing::volume_changed(cx, &media);
            }
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "muted",
        |cx| Ok(media(cx)?.is_muted().into()),
        |cx| {
            let (is_muted, media) = (cx.bool(0), media(cx)?);
            playing::set_muted(cx, &media, is_muted);
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "playbackRate",
        |cx| number(cx, 1.0, |media| if media.is_streaming() { 1.0 } else { media.rate.get() }),
        |cx| {
            let rate = cx.finite(cx.arg(0))?;
            if rate < 0.0 {
                return cx.throw("NotSupportedError", "Films only play forwards");
            }
            let media = media(cx)?;
            if media.is_streaming() {
                return Ok(Value::Undefined);
            }
            if media.rate.replace(rate) != rate {
                playing::rate_changed(cx, &media);
            }
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "defaultPlaybackRate",
        |cx| number(cx, 1.0, |media| if media.is_streaming() { 1.0 } else { media.usual_rate.get() }),
        |cx| {
            let rate = cx.finite(cx.arg(0))?;
            let media = media(cx)?;
            if media.is_streaming() {
                return Ok(Value::Undefined);
            }
            if media.usual_rate.replace(rate) != rate {
                playing::fire_soon(cx, &media, "ratechange");
            }
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "preservesPitch",
        |cx| cx.cached("preservesPitch", |_| Ok(Value::TRUE)),
        |cx| {
            cx.set_cached("preservesPitch", cx.bool(0).into());
            Ok(Value::Undefined)
        },
    ),
    Get("textTracks", tracks::tracks),
    Method("addTextTrack", 1, tracks::add),
    Handler("onencrypted"),
    Handler("onwaitingforkey"),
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
        Method("requestVideoFrameCallback", 1, playing::request_video_frame),
        Method("cancelVideoFrameCallback", 1, playing::cancel_video_frame),
        Get("videoWidth", |cx| number(cx, 0.0, |media| media.shown_size()[0])),
        Get("videoHeight", |cx| number(cx, 0.0, |media| media.shown_size()[1])),
        Reflect("poster", "poster", Url),
        Reflect("playsInline", "playsinline", Bool),
        Method("getVideoPlaybackQuality", 0, |cx| {
            let counts = known(cx, [0; 2], Media::counts)?;
            let created = cx.window().now();
            cx.create("VideoPlaybackQuality", Quality { counts, created })
        }),
    ]);

/// The error of a player: its code, and what it says.
struct Failure(u8, &'static str);

impl State for Failure {}

pub const ERROR: Interface = interface("MediaError").members(&[
    Const("MEDIA_ERR_ABORTED", 1.0),
    Const("MEDIA_ERR_NETWORK", 2.0),
    Const("MEDIA_ERR_DECODE", 3.0),
    Const("MEDIA_ERR_SRC_NOT_SUPPORTED", 4.0),
    Get("code", |cx| Ok(f64::from(cx.state::<Failure>()?.0).into())),
    Get("message", |cx| {
        let message = cx.state::<Failure>()?.1;
        cx.new_string(message)
    }),
]);

struct Quality {
    counts: [u64; 2],
    created: f64,
}

impl State for Quality {}

/// <https://w3c.github.io/media-playback-quality/>
pub const QUALITY: Interface = interface("VideoPlaybackQuality").members(&[
    Get("creationTime", |cx| Ok(cx.state::<Quality>()?.created.into())),
    Get("totalVideoFrames", |cx| Ok((cx.state::<Quality>()?.counts[0] as f64).into())),
    Get("droppedVideoFrames", |cx| Ok((cx.state::<Quality>()?.counts[1] as f64).into())),
    Get("corruptedVideoFrames", |_| Ok(0.0.into())),
]);

/// Times from when until when, in seconds.
struct Ranges(Vec<[f64; 2]>);

impl State for Ranges {}

fn range(cx: &mut Cx, side: usize) -> JsResult {
    let index = cx.ulong(0)? as usize;
    match cx.state::<Ranges>()?.0.get(index) {
        Some(range) => Ok(range[side].into()),
        None => cx.throw("IndexSizeError", "There is no such range"),
    }
}

pub const TIME_RANGES: Interface = interface("TimeRanges").members(&[
    Get("length", |cx| Ok((cx.state::<Ranges>()?.0.len() as f64).into())),
    Method("start", 1, |cx| range(cx, 0)),
    Method("end", 1, |cx| range(cx, 1)),
]);
