//! What plays, for the system to show, and what its keys do:
//! <https://w3c.github.io/mediasession/>
//!
//! Known gaps: there are no chapters, and nothing is told of pictures but their
//! addresses. Sound that only Web Audio makes counts for nothing.

use super::playing::{self, Media};
use crate::webidl::Member::{self, Async, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

/// What can be asked of whatever plays, as scripts call it.
const ACTIONS: [&str; 17] = [
    "play",
    "pause",
    "previoustrack",
    "nexttrack",
    "seekbackward",
    "seekforward",
    "skipad",
    "stop",
    "seekto",
    "togglemicrophone",
    "togglecamera",
    "togglescreenshare",
    "hangup",
    "previousslide",
    "nextslide",
    "enterpictureinpicture",
    "voiceactivity",
];

/// Shorter sounds are only signals, which nobody wants to pause.
const SHORTEST: f64 = 5.0;
/// How far to go without being told.
const STEP: f64 = 10.0;

/// What plays on a page, or is paused there.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NowPlaying {
    /// These are empty if the page does not say.
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The addresses of pictures, with their sizes and types as the page has them.
    pub artwork: Vec<[String; 3]>,
    pub is_playing: bool,
    /// How long it is in seconds, if it ends.
    pub duration: Option<f64>,
    /// Where it was at `since`, in seconds.
    pub position: f64,
    #[serde(with = "spook_net::wire::moment")]
    pub since: Instant,
    /// How fast it goes on from there, unless it is paused.
    pub rate: f64,
    pub can: Can,
}

/// Which keys do something. Playing and pausing always work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Can {
    pub go_back: bool,
    pub go_on: bool,
    pub seek_backward: bool,
    pub seek_forward: bool,
    pub seek_to: bool,
}

impl NowPlaying {
    pub fn position_at(&self, now: Instant) -> f64 {
        let gone =
            if self.is_playing { now.saturating_duration_since(self.since).as_secs_f64() } else { 0.0 };
        let at = (self.position + gone * self.rate).max(0.0);
        self.duration.map_or(at, |end| at.min(end))
    }

    /// Whether nobody would see a difference to another one now.
    fn is_like(&self, other: &Self) -> bool {
        let now = Instant::now();
        let same = Self { position: self.position, since: self.since, ..other.clone() };
        *self == same && (self.position_at(now) - other.position_at(now)).abs() < 0.5
    }
}

/// What the user wants from whatever plays.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Stop,
    Previous,
    Next,
    /// By so many seconds, if that is known.
    Backward(Option<f64>),
    Forward(Option<f64>),
    To(f64),
}

/// What the scripts of a window say about what plays there.
#[derive(Default)]
struct Session {
    metadata: Cell<Option<Value>>,
    /// `None` if the element knows better.
    is_playing: Cell<Option<bool>>,
    handlers: RefCell<BTreeMap<&'static str, Value>>,
    /// The duration, position, speed and when that was so.
    position: Cell<Option<([f64; 3], Instant)>>,
}

/// Those of the windows of a page, by realm.
#[derive(Default)]
pub struct Sessions {
    all: RefCell<BTreeMap<u32, Rc<Session>>>,
    /// The element that was played last, for which the keys are.
    last: Cell<Option<spook_dom::NodeId>>,
    told: RefCell<Option<NowPlaying>>,
}

impl Sessions {
    pub fn trace(&self, tracer: &mut Tracer) {
        for session in self.all.borrow().values() {
            session.metadata.get().into_iter().for_each(|value| tracer.value(value));
            session.handlers.borrow().values().for_each(|value| tracer.value(*value));
        }
    }

    /// Forgets what a window says.
    pub fn close(&self, realm: u32) {
        self.all.borrow_mut().remove(&realm);
    }

    /// What the keys are for now, if there is anything like that.
    pub fn now_playing(&self) -> Option<NowPlaying> {
        self.told.borrow().clone()
    }

    fn of(&self, realm: u32) -> Rc<Session> {
        self.all.borrow_mut().entry(realm).or_default().clone()
    }
}

struct Metadata {
    /// Title, artist and album.
    words: RefCell<[String; 3]>,
    artwork: RefCell<Vec<[String; 3]>>,
    chapters: Vec<Rc<Chapter>>,
}

impl State for Metadata {}

/// A part of what plays. Only the page reads these so far.
struct Chapter {
    title: String,
    start: f64,
    artwork: Vec<[String; 3]>,
}

struct ChapterHandle(Rc<Chapter>);

impl State for ChapterHandle {}

/// What the keys are for, if there is anything like that.
fn chosen(world: &World) -> Option<Rc<Media>> {
    let counts = |media: &Rc<Media>| {
        let look = media.look();
        look.has_sound && look.volume > 0.0 && media.duration.get() >= SHORTEST
    };
    let last = world.sessions.last.get().and_then(|node| world.players.of(node)).filter(counts);
    if last.as_ref().is_some_and(|media| !media.is_paused.get()) {
        return last;
    }
    let playing = world.players.all().into_iter().map(|(_, media)| media);
    let playing =
        playing.filter(counts).filter(|media| !media.is_paused.get()).min_by_key(|media| media.node);
    if let Some(media) = &playing {
        world.sessions.last.set(Some(media.node));
    }
    playing.or(last)
}

/// An element starts to play, which makes it the one that the keys are for.
pub fn started(cx: &Cx, media: &Media) {
    let look = media.look();
    if look.has_sound && look.volume > 0.0 {
        cx.world.sessions.last.set(Some(media.node));
    }
    changed(cx);
}

/// Notes what plays now, for the host to see.
pub fn changed(cx: &Cx) {
    let now = chosen(&cx.world).map(|media| describe(cx, &media));
    let mut told = cx.world.sessions.told.borrow_mut();
    let is_same = match (&*told, &now) {
        (Some(old), Some(new)) => old.is_like(new),
        (old, new) => old.is_none() && new.is_none(),
    };
    if !is_same {
        *told = now;
    }
}

fn describe(cx: &Cx, media: &Media) -> NowPlaying {
    let session = cx.world.sessions.of(media.realm.get());
    let metadata = session.metadata.get().and_then(|value| cx.state_of::<Metadata>(value));
    let [title, artist, album] =
        metadata.as_ref().map(|metadata| metadata.words.borrow().clone()).unwrap_or_default();
    let look = media.look();
    let is_playing = session.is_playing.get().unwrap_or(look.is_playing);
    let usual = [media.duration.get(), look.position, media.rate.get()];
    let ([duration, position, rate], since) = session.position.get().unwrap_or((usual, Instant::now()));
    let handlers = session.handlers.borrow();
    let has = |name: &str| handlers.contains_key(name);
    // Pages that do nothing about it leave it to the element.
    let is_simple = handlers.is_empty() && media.duration.get().is_finite();
    NowPlaying {
        title,
        artist,
        album,
        artwork: metadata.map(|metadata| metadata.artwork.borrow().clone()).unwrap_or_default(),
        is_playing,
        duration: Some(duration).filter(|duration| duration.is_finite()),
        position,
        since,
        rate,
        can: Can {
            go_back: has("previoustrack"),
            go_on: has("nexttrack"),
            seek_backward: has("seekbackward") || is_simple,
            seek_forward: has("seekforward") || is_simple,
            seek_to: has("seekto") || is_simple,
        },
    }
}

/// Does what the user wants, or has the page do it:
/// <https://w3c.github.io/mediasession/#handle-media-session-action>
pub fn command(vm: &mut Vm, world: &Rc<World>, command: MediaCommand) {
    world.task(vm, |cx| {
        let Some(media) = chosen(&cx.world) else { return };
        let session = cx.world.sessions.of(media.realm.get());
        let is_playing = session.is_playing.get().unwrap_or(media.look().is_playing);
        let command = match command {
            MediaCommand::Toggle if is_playing => MediaCommand::Pause,
            MediaCommand::Toggle => MediaCommand::Play,
            command => command,
        };
        let (action, detail) = match command {
            MediaCommand::Play | MediaCommand::Toggle => ("play", None),
            MediaCommand::Pause => ("pause", None),
            MediaCommand::Stop => ("stop", None),
            MediaCommand::Previous => ("previoustrack", None),
            MediaCommand::Next => ("nexttrack", None),
            MediaCommand::Backward(by) => ("seekbackward", by.map(|by| ("seekOffset", by))),
            MediaCommand::Forward(by) => ("seekforward", by.map(|by| ("seekOffset", by))),
            MediaCommand::To(time) => ("seekto", Some(("seekTime", time))),
        };
        let handler = session.handlers.borrow().get(action).copied();
        cx.in_realm(media.realm.get(), |cx| {
            let window = cx.world.window_of(media.realm.get());
            crate::html::user_activation::notify(cx, &window);
            let Some(handler) = handler else { return without_script(cx, &media, command) };
            let details = cx.vm.new_object();
            cx.hold(&[details.into(), handler]);
            let Ok(name) = cx.new_string(action) else { return };
            cx.put(details, "action", name);
            if let Some((name, value)) = detail {
                cx.put(details, name, value.into());
            }
            cx.call_back(handler, Value::Undefined, &[details.into()]);
        });
        changed(cx);
    });
}

fn without_script(cx: &mut Cx, media: &Rc<Media>, command: MediaCommand) {
    let position = media.position();
    match command {
        MediaCommand::Play if media.is_paused.get() => playing::toggle(cx, media),
        MediaCommand::Pause | MediaCommand::Stop => playing::pause(cx, media),
        MediaCommand::Backward(by) => {
            playing::set_position(cx, media, (position - by.unwrap_or(STEP)).max(0.0))
        }
        MediaCommand::Forward(by) => playing::set_position(cx, media, position + by.unwrap_or(STEP)),
        MediaCommand::To(time) => playing::set_position(cx, media, time),
        MediaCommand::Play | MediaCommand::Toggle | MediaCommand::Previous | MediaCommand::Next => {}
    }
}

/// Reads pictures as scripts give them, with whole addresses.
fn read_artwork(cx: &mut Cx, given: Value) -> JsResult<Vec<[String; 3]>> {
    let document = cx.window().document.get();
    let mut artwork = Vec::new();
    for image in cx.vm.values_of(given)? {
        let image = cx.to_dict(image)?;
        let sizes = cx.member_string(image, "sizes")?.unwrap_or_default();
        let Some(src) = cx.member_string(image, "src")? else {
            return cx.type_error("A picture needs an address");
        };
        let kind = cx.member_string(image, "type")?.unwrap_or_default();
        let Some(src) = cx.world.resolve_utf8(document, &src) else {
            return cx.type_error("The address of a picture is not valid");
        };
        artwork.push([src.into(), sizes, kind]);
    }
    Ok(artwork)
}

fn artwork(cx: &mut Cx) -> JsResult {
    cx.cached("artwork", show_artwork)
}

fn show_artwork(cx: &mut Cx) -> JsResult {
    let artwork = cx.state::<Metadata>()?.artwork.borrow().clone();
    frozen_images(cx, &artwork)
}

fn frozen_images(cx: &mut Cx, artwork: &[[String; 3]]) -> JsResult {
    let mut images = Vec::new();
    for image in artwork {
        let object: ObjectId = cx.vm.new_object();
        cx.hold(&[object.into()]);
        for (name, text) in ["src", "sizes", "type"].into_iter().zip(image) {
            let text = cx.new_string(text)?;
            cx.put(object, name, text);
        }
        cx.freeze(object)?;
        images.push(object.into());
    }
    let list = cx.vm.new_array(images);
    cx.freeze(list)?;
    Ok(list.into())
}

fn read_chapters(cx: &mut Cx, given: Value) -> JsResult<Vec<Rc<Chapter>>> {
    let mut chapters = Vec::new();
    for chapter in cx.vm.values_of(given)? {
        let chapter = cx.to_dict(chapter)?;
        let artwork = match cx.member(chapter, "artwork")? {
            Some(given) => read_artwork(cx, given)?,
            None => Vec::new(),
        };
        let start = match cx.member(chapter, "startTime")? {
            Some(start) => cx.finite(start)?,
            None => 0.0,
        };
        let title = cx.member_string(chapter, "title")?.unwrap_or_default();
        chapters.push(Rc::new(Chapter { title, start, artwork }));
    }
    Ok(chapters)
}

fn chapters(cx: &mut Cx) -> JsResult {
    let own = cx.state::<Metadata>()?;
    cx.cached("chapterInfo", |cx| {
        let mut chapters = Vec::new();
        for chapter in &own.chapters {
            let object = cx.create("ChapterInformation", ChapterHandle(chapter.clone()))?;
            cx.hold(&[object]);
            chapters.push(object);
        }
        let list = cx.vm.new_array(chapters);
        cx.freeze(list)?;
        Ok(list.into())
    })
}

/// <https://w3c.github.io/mediasession/#the-chapterinformation-interface>
pub const CHAPTER: Interface = interface("ChapterInformation").members(&[
    Get("title", |cx| {
        let chapter = cx.state::<ChapterHandle>()?;
        cx.new_string(&chapter.0.title)
    }),
    Get("startTime", |cx| Ok(Value::Number(cx.state::<ChapterHandle>()?.0.start))),
    Get("artwork", |cx| {
        let chapter = cx.state::<ChapterHandle>()?;
        cx.cached("artwork", |cx| frozen_images(cx, &chapter.0.artwork))
    }),
]);

fn word(cx: &mut Cx, index: usize) -> JsResult {
    let own = cx.state::<Metadata>()?;
    let word = own.words.borrow()[index].clone();
    cx.new_string(&word)
}

fn set_word(cx: &mut Cx, index: usize) -> JsResult {
    let (own, word) = (cx.state::<Metadata>()?, cx.string(0)?);
    own.words.borrow_mut()[index] = word;
    changed(cx);
    Ok(Value::Undefined)
}

pub const METADATA: Interface = interface("MediaMetadata")
    .constructor(0, |cx| {
        let init = cx.dict(0)?;
        let album = cx.member_string(init, "album")?.unwrap_or_default();
        let artist = cx.member_string(init, "artist")?.unwrap_or_default();
        let artwork = match cx.member(init, "artwork")? {
            Some(given) => read_artwork(cx, given)?,
            None => Vec::new(),
        };
        let chapters = match cx.member(init, "chapterInfo")? {
            Some(given) => read_chapters(cx, given)?,
            None => Vec::new(),
        };
        let title = cx.member_string(init, "title")?.unwrap_or_default();
        cx.construct(Metadata { words: [title, artist, album].into(), artwork: artwork.into(), chapters })
    })
    .members(&[
        Attr("title", |cx| word(cx, 0), |cx| set_word(cx, 0)),
        Attr("artist", |cx| word(cx, 1), |cx| set_word(cx, 1)),
        Attr("album", |cx| word(cx, 2), |cx| set_word(cx, 2)),
        Attr("artwork", artwork, |cx| {
            let own = cx.state::<Metadata>()?;
            let given = read_artwork(cx, cx.arg(0))?;
            own.artwork.replace(given);
            let shown = show_artwork(cx)?;
            cx.set_cached("artwork", shown);
            changed(cx);
            Ok(Value::Undefined)
        }),
        Get("chapterInfo", chapters),
    ]);

/// The object that scripts have. What it says is kept by the page.
struct Handle(Rc<Session>);

impl State for Handle {}

fn session(cx: &mut Cx) -> JsResult<Rc<Session>> {
    Ok(cx.state::<Handle>()?.0.clone())
}

fn set_action_handler(cx: &mut Cx) -> JsResult {
    let session = session(cx)?;
    let name = cx.string(0)?;
    let Some(action) = ACTIONS.into_iter().find(|action| *action == name) else {
        return cx.type_error("There is no such action");
    };
    if cx.arg(1).is_nullish() {
        session.handlers.borrow_mut().remove(action);
    } else {
        let handler = cx.function(1)?;
        session.handlers.borrow_mut().insert(action, handler);
    }
    changed(cx);
    Ok(Value::Undefined)
}

/// <https://w3c.github.io/mediasession/#dom-mediasession-setpositionstate>
fn set_position_state(cx: &mut Cx) -> JsResult {
    let session = session(cx)?;
    let state = cx.dict(0)?;
    let duration = match cx.member(state, "duration")? {
        Some(duration) => Some(cx.vm.to_number(duration)?),
        None => None,
    };
    let rate = match cx.member(state, "playbackRate")? {
        Some(rate) => Some(cx.finite(rate)?),
        None => None,
    };
    let position = match cx.member(state, "position")? {
        Some(position) => Some(cx.finite(position)?),
        None => None,
    };
    let known = match (duration, rate, position) {
        (None, None, None) => None,
        (None, ..) => return cx.type_error("It is not said how long it is"),
        (Some(duration), rate, position) => {
            let (rate, position) = (rate.unwrap_or(1.0), position.unwrap_or(0.0));
            if duration.is_nan() || duration < 0.0 {
                return cx.type_error("Nothing is that long");
            }
            if position < 0.0 || position > duration {
                return cx.type_error("The position is not in what plays");
            }
            if rate == 0.0 {
                return cx.type_error("What plays has to go on");
            }
            Some(([duration, position, rate], Instant::now()))
        }
    };
    session.position.set(known);
    changed(cx);
    Ok(Value::Undefined)
}

pub const SESSION: Interface = interface("MediaSession").members(&[
    Attr(
        "metadata",
        |cx| Ok(session(cx)?.metadata.get().unwrap_or(Value::Null)),
        |cx| {
            let (session, given) = (session(cx)?, cx.arg(0));
            if !given.is_nullish() && cx.state_of::<Metadata>(given).is_none() {
                return cx.type_error("That does not describe what plays");
            }
            session.metadata.set(Some(given).filter(|given| !given.is_nullish()));
            changed(cx);
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "playbackState",
        |cx| {
            let word = match session(cx)?.is_playing.get() {
                None => "none",
                Some(true) => "playing",
                Some(false) => "paused",
            };
            cx.new_string(word)
        },
        |cx| {
            let session = session(cx)?;
            let state = match cx.string(0)?.as_str() {
                "none" => None,
                "playing" => Some(true),
                "paused" => Some(false),
                // Other words change nothing.
                _ => return Ok(Value::Undefined),
            };
            session.is_playing.set(state);
            changed(cx);
            Ok(Value::Undefined)
        },
    ),
    Method("setActionHandler", 2, set_action_handler),
    Method("setPositionState", 0, set_position_state),
    // Nothing shows these yet.
    Async("setMicrophoneActive", 1, |_| Ok(Value::Undefined)),
    Async("setCameraActive", 1, |_| Ok(Value::Undefined)),
    Async("setScreenshareActive", 1, |_| Ok(Value::Undefined)),
]);

pub const OF_NAVIGATOR: Member = Get("mediaSession", |cx| {
    cx.cached("mediaSession", |cx| {
        let session = cx.world.sessions.of(cx.window().realm);
        cx.create("MediaSession", Handle(session))
    })
});
