//! What comes from one camera or microphone:
//! <https://w3c.github.io/mediacapture-main/#mediastreamtrack>

use super::constraints::{Constraints, Settings, Word};
use super::devices::Input;
use super::screen::Display;
use super::stream;
use crate::crypto::random_uuid;
use crate::dom::events::{self, event};
use crate::dom::exception::DomException;
use crate::html::permission_status::{Permission, Permit, permit};
use crate::streams::{new_promise, resolve};
use crate::webidl::Field::RequiredOf;
use crate::webidl::Member::{Async, Attr, Field, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Value};
use spook_media::{Live, LiveSource, Taker};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Track {
    /// Tells it apart from others of the page. Zero for one that never lived.
    number: Cell<u64>,
    pub is_video: bool,
    id: String,
    label: String,
    /// Read by whoever shows it, on other threads. Without it, all is black and
    /// silent.
    pub is_enabled: Arc<AtomicBool>,
    is_muted: Cell<bool>,
    /// `None` once it has ended. The device closes with the last track of it.
    source: RefCell<Option<Arc<LiveSource>>>,
    /// Read on other threads, as the source goes on for copies of this.
    pub has_ended: Arc<AtomicBool>,
    /// Hears of its end.
    taker: RefCell<Option<Taker>>,
    pub constraints: RefCell<Constraints>,
    input: Option<Rc<Input>>,
    /// What of the screen it shows.
    display: Option<Rc<Display>>,
    /// Set to ask a canvas for a picture.
    pub asks: Option<Arc<AtomicBool>>,
}

impl State for Track {}

impl Track {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn number(&self) -> u64 {
        self.number.get()
    }

    pub fn source(&self) -> Option<Arc<LiveSource>> {
        self.source.borrow().clone()
    }

    pub fn is_live(&self) -> bool {
        self.source.borrow().is_some()
    }

    /// Ends it without telling.
    pub fn end(&self) {
        self.has_ended.store(true, Ordering::Relaxed);
        self.taker.take();
        self.source.take();
    }
}

struct Known {
    number: u64,
    object: ObjectId,
    realm: u32,
    track: Weak<Track>,
}

/// The tracks of a page that have not ended. This does not keep them.
#[derive(Default)]
pub struct Tracks {
    all: RefCell<Vec<Known>>,
    last: Cell<u64>,
    /// Whether the page ever opened a device. It is not kept for going back then,
    /// as it could go on recording where nobody sees it.
    pub has_recorded: Cell<bool>,
}

impl Tracks {
    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.all.borrow_mut().retain(|known| is_live(known.object));
    }

    /// Ends those of windows that `is_over` finds, which closes their devices even
    /// if scripts of other windows still have them.
    pub fn close(&self, is_over: impl Fn(u32) -> bool) {
        let over: Vec<_> = self.all.borrow_mut().extract_if(.., |known| is_over(known.realm)).collect();
        over.iter().filter_map(|known| known.track.upgrade()).for_each(|track| track.end());
    }

    /// Those that have not ended, with their windows.
    fn live(&self) -> Vec<(u32, Rc<Track>)> {
        let all = self.all.borrow();
        let tracks = all.iter().filter_map(|known| Some((known.realm, known.track.upgrade()?)));
        tracks.filter(|(_, track)| track.is_live()).collect()
    }

    /// Those of cameras and microphones.
    fn inputs(&self) -> Vec<(u32, Rc<Track>)> {
        self.live().into_iter().filter(|(_, track)| track.input.is_some()).collect()
    }

    /// Whether a camera is in use, a microphone, and the screen. One that is turned off
    /// for a while still is.
    pub fn recording(&self) -> [bool; 3] {
        let (inputs, all) = (self.inputs(), self.live());
        let has = |is_video: bool| inputs.iter().any(|(_, track)| track.is_video == is_video);
        [has(true), has(false), all.iter().any(|(_, track)| track.display.is_some())]
    }

    pub fn is_recording(&self) -> bool {
        self.recording() != [false; 3]
    }
}

/// Closes what a page may not use anymore. Its tracks hear that they ended.
pub fn permits_changed(cx: &mut Cx) {
    for (realm, track) in cx.world.tracks.inputs() {
        let permission = if track.is_video { Permission::Camera } else { Permission::Microphone };
        if cx.in_realm(realm, |cx| permit(cx, permission)) != Permit::Granted
            && let Some(source) = track.source()
        {
            source.feeder().give(&Live::End);
        }
    }
}

/// A new track for a source that has not ended yet.
pub fn make(
    cx: &mut Cx,
    is_video: bool,
    source: Arc<LiveSource>,
    input: Option<Rc<Input>>,
    constraints: Constraints,
) -> JsResult {
    let label = input.as_ref().map(|input| input.name.clone()).unwrap_or_default();
    make_with(
        cx,
        Track {
            number: Cell::default(),
            is_video,
            id: random_uuid().unwrap_or_default(),
            label,
            is_enabled: Arc::new(AtomicBool::new(true)),
            is_muted: Cell::new(false),
            source: RefCell::new(Some(source)),
            has_ended: Arc::default(),
            taker: RefCell::default(),
            constraints: RefCell::new(constraints),
            input,
            display: None,
            asks: None,
        },
    )
}

/// One that comes from another browser. Nothing comes yet.
pub fn make_remote(cx: &mut Cx, is_video: bool, source: Arc<LiveSource>, id: Option<String>) -> JsResult {
    make_with(
        cx,
        Track {
            number: Cell::default(),
            is_video,
            id: id.or_else(random_uuid).unwrap_or_default(),
            label: format!("remote {}", if is_video { "video" } else { "audio" }),
            is_enabled: Arc::new(AtomicBool::new(true)),
            is_muted: Cell::new(true),
            source: RefCell::new(Some(source)),
            has_ended: Arc::default(),
            taker: RefCell::default(),
            constraints: RefCell::default(),
            input: None,
            display: None,
            asks: None,
        },
    )
}

/// One with what the user shares.
pub fn make_of_display(
    cx: &mut Cx,
    source: Arc<LiveSource>,
    display: Rc<Display>,
    constraints: Constraints,
) -> JsResult {
    let track = Track {
        number: Cell::default(),
        is_video: true,
        id: random_uuid().unwrap_or_default(),
        label: display.label().to_owned(),
        is_enabled: Arc::new(AtomicBool::new(true)),
        is_muted: Cell::new(false),
        source: RefCell::new(Some(source)),
        has_ended: Arc::default(),
        taker: RefCell::default(),
        constraints: RefCell::new(constraints),
        input: None,
        display: Some(display),
        asks: None,
    };
    make_with(cx, track)
}

/// One with pictures of a canvas. Setting `asks` asks for one.
pub fn make_of_canvas(cx: &mut Cx, source: Arc<LiveSource>, asks: Arc<AtomicBool>) -> JsResult {
    let track = Track {
        number: Cell::default(),
        is_video: true,
        id: random_uuid().unwrap_or_default(),
        label: String::new(),
        is_enabled: Arc::new(AtomicBool::new(true)),
        is_muted: Cell::new(false),
        source: RefCell::new(Some(source)),
        has_ended: Arc::default(),
        taker: RefCell::default(),
        constraints: RefCell::default(),
        input: None,
        display: None,
        asks: Some(asks),
    };
    make_as(cx, "CanvasCaptureMediaStreamTrack", track)
}

/// Says at once whether something comes from another browser.
pub fn mute(cx: &mut Cx, object: Value, is_quiet: bool) {
    let Some(track) = cx.state_of::<Track>(object).filter(|track| track.is_live()) else { return };
    if track.is_muted.replace(is_quiet) != is_quiet {
        events::fire(cx, object, if is_quiet { "mute" } else { "unmute" }, false, false);
    }
}

fn make_with(cx: &mut Cx, track: Track) -> JsResult {
    make_as(cx, "MediaStreamTrack", track)
}

fn make_as(cx: &mut Cx, interface: &str, track: Track) -> JsResult {
    let source = track.source();
    let value = cx.create(interface, track)?;
    let (Value::Object(object), Some(source), Some(track)) = (value, source, cx.state_of::<Track>(value))
    else {
        return Ok(value);
    };
    let world = cx.world.clone();
    let number = world.tracks.last.get() + 1;
    world.tracks.last.set(number);
    track.number.set(number);
    let known = Known { number, object, realm: cx.window().realm, track: Rc::downgrade(&track) };
    world.tracks.all.borrow_mut().push(known);
    let post = world.post.clone();
    let taker = source.take(move |live| {
        let news = match live {
            Live::End => None,
            Live::Quiet(is_quiet) => Some(*is_quiet),
            Live::Picture(_) | Live::Sound(_) => return,
        };
        post.send(move |world, _| tell(world, number, news));
    });
    track.taker.replace(Some(taker));
    Ok(value)
}

/// Passes on that a source ended, or whether it is quiet.
fn tell(world: &Rc<World>, number: u64, is_quiet: Option<bool>) {
    let known =
        world.tracks.all.borrow().iter().find(|known| known.number == number).map(|it| (it.object, it.realm));
    let Some((object, realm)) = known else { return };
    let window = world.window_of(realm);
    world.queue_for(Some(&window), vec![object.into()], move |cx, values| {
        let Some(track) = cx.state_of::<Track>(values[0]).filter(|track| track.is_live()) else { return };
        let kind = match is_quiet {
            None => {
                forget(cx, object);
                track.end();
                stream::track_ended(cx, object);
                "ended"
            }
            Some(is_quiet) if track.is_muted.replace(is_quiet) == is_quiet => return,
            Some(true) => "mute",
            Some(false) => "unmute",
        };
        events::fire(cx, values[0], kind, false, false);
    });
}

fn forget(cx: &Cx, object: ObjectId) {
    cx.world.tracks.all.borrow_mut().retain(|known| known.object != object);
}

pub fn copy(cx: &mut Cx, track: &Track) -> JsResult {
    make_with(
        cx,
        Track {
            number: Cell::default(),
            is_video: track.is_video,
            id: random_uuid().unwrap_or_default(),
            label: track.label.clone(),
            is_enabled: Arc::new(AtomicBool::new(track.is_enabled.load(Ordering::Relaxed))),
            is_muted: track.is_muted.clone(),
            source: track.source.clone(),
            has_ended: Arc::new(AtomicBool::new(!track.is_live())),
            taker: RefCell::default(),
            constraints: track.constraints.clone(),
            input: track.input.clone(),
            display: track.display.clone(),
            asks: None,
        },
    )
}

/// A dictionary with settings, or with what they can be.
pub fn write(cx: &mut Cx, settings: &Settings) -> Value {
    let object = cx.vm.new_object();
    cx.hold(&[object.into()]);
    for (name, word) in settings {
        let value = word.value(cx);
        cx.put(object, name, value);
    }
    object.into()
}

fn apply(cx: &mut Cx) -> JsResult {
    let constraints = Constraints::read(cx, cx.arg(0))?;
    let track = cx.state::<Track>()?;
    let promise = new_promise(cx);
    match (track.source(), &track.input) {
        (Some(source), Some(input)) => input.apply(cx, promise, cx.this, source, constraints),
        (Some(_), None) if let Some(display) = &track.display => {
            display.apply(cx, promise, &track, constraints);
        }
        _ => resolve(cx, promise, Value::Undefined),
    }
    Ok(promise)
}

pub const TRACK: Interface = interface("MediaStreamTrack").extends("EventTarget").members(&[
    Get("kind", |cx| {
        let is_video = cx.state::<Track>()?.is_video;
        cx.new_string(if is_video { "video" } else { "audio" })
    }),
    Get("id", |cx| {
        let track = cx.state::<Track>()?;
        cx.new_string(&track.id)
    }),
    Get("label", |cx| {
        let track = cx.state::<Track>()?;
        cx.new_string(&track.label)
    }),
    Attr(
        "enabled",
        |cx| Ok(cx.state::<Track>()?.is_enabled.load(Ordering::Relaxed).into()),
        |cx| {
            let is_enabled = cx.bool(0);
            cx.state::<Track>()?.is_enabled.store(is_enabled, Ordering::Relaxed);
            Ok(Value::Undefined)
        },
    ),
    Get("muted", |cx| Ok(cx.state::<Track>()?.is_muted.get().into())),
    Handler("onmute"),
    Handler("onunmute"),
    Get("readyState", |cx| {
        let is_live = cx.state::<Track>()?.is_live();
        cx.new_string(if is_live { "live" } else { "ended" })
    }),
    Handler("onended"),
    Method("clone", 0, |cx| {
        let track = cx.state::<Track>()?;
        copy(cx, &track)
    }),
    Method("stop", 0, |cx| {
        let track = cx.state::<Track>()?;
        if let (true, Value::Object(object)) = (track.is_live(), cx.this) {
            forget(cx, object);
            track.end();
            stream::track_ended(cx, object);
        }
        Ok(Value::Undefined)
    }),
    Method("getCapabilities", 0, |cx| {
        let track = cx.state::<Track>()?;
        Ok(match (&track.input, &track.display) {
            (Some(input), _) => input.capabilities(cx),
            (None, Some(display)) => display.capabilities(cx),
            (None, None) => cx.vm.new_object().into(),
        })
    }),
    Method("getConstraints", 0, |cx| {
        let constraints = cx.state::<Track>()?.constraints.borrow().clone();
        Ok(constraints.write(cx))
    }),
    Method("getSettings", 0, |cx| {
        let track = cx.state::<Track>()?;
        let mut settings = match (&track.input, &track.display) {
            (Some(input), _) => input.settings.borrow().clone(),
            (None, Some(display)) => display.settings.borrow().clone(),
            (None, None) => Settings::default(),
        };
        if !track.is_live() {
            // Only what the device is stays.
            settings.retain(|(name, _)| matches!(*name, "deviceId" | "facingMode" | "groupId"));
        }
        Ok(write(cx, &settings))
    }),
    Async("applyConstraints", 0, apply),
]);

pub const TRACK_EVENT: Interface =
    event("MediaStreamTrackEvent", &[Field("track", RequiredOf("MediaStreamTrack"))]);

pub const OVERCONSTRAINED: Interface = interface("OverconstrainedError")
    .extends("DOMException")
    .constructor(1, |cx| {
        let (constraint, message) = (cx.string(0)?, cx.string_or(1, "")?);
        cx.construct(DomException { constraint, ..DomException::new("OverconstrainedError", &message) })
    })
    .members(&[Get("constraint", |cx| {
        let error = cx.state::<DomException>()?;
        cx.new_string(&error.constraint)
    })]);

/// The error for a constraint that nothing fits.
pub fn overconstrained(cx: &mut Cx, constraint: &str) -> Value {
    let message = match constraint {
        "" => "Nothing here is like that".to_owned(),
        _ => format!("Nothing here has such a {constraint}"),
    };
    let error = DomException::new("OverconstrainedError", &message);
    DomException { constraint: constraint.to_owned(), ..error }.make(cx).unwrap_or_default()
}

/// A text as a setting.
pub fn text(text: &str) -> Word {
    Word::Text(text.to_owned())
}
