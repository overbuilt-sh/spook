//! Tracks that go over a connection: <https://w3c.github.io/webrtc-pc/#rtp-media-api>
//!
//! Known gaps: each track is sent in one quality only, scripts cannot choose a codec
//! for one sender, and there are no tones.

use super::connection::{Peer, chain_on};
use super::line::Order;
use super::sight::Easel;
use super::stats;
use super::voice::{Tally, Wanted, lock};
use super::{frozen, word};
use crate::capture::{Stream, Track, stream, track};
use crate::crypto::random_uuid;
use crate::dom::events::{self, Event, event};
use crate::performance::origin;
use crate::webidl::Field::{Any, RequiredOf};
use crate::webidl::Member::{Async, Attr, Field, Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_calls::codecs::{self, Abilities};
use spook_calls::painter::Wishes;
use spook_calls::picture;
use spook_calls::sdp::{Codec, Direction, Extension, Media};
use spook_calls::session::{Change, Fault, Transceiver};
use spook_js::{Error, JsResult, ObjectId, Tracer, Value};
use spook_media::{Live, LiveSource, Moment, Picture, Taker};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Which pictures can be sent.
const WRITES: &[picture::Kind] = &[picture::Kind::Vp8];
const DIRECTIONS: [&str; 5] = ["sendrecv", "sendonly", "recvonly", "inactive", "stopped"];
/// How many a connection may have, which is also how many sections can be read.
const MAX_PAIRS: usize = 500;
/// How long the source of a packet is told.
const RECENT: Duration = Duration::from_secs(10);

/// How a track is sent.
#[derive(Clone, Debug, PartialEq)]
struct Encoding {
    name: Option<String>,
    is_active: bool,
    rate: Option<u32>,
    frames: Option<f64>,
    scale: Option<f64>,
}

/// What `getParameters()` told last.
struct Parameters {
    transaction: String,
    encodings: Vec<Encoding>,
    facts: Facts,
}

/// The parts of parameters that scripts must not change, as texts.
type Facts = [Vec<Vec<Option<String>>>; 3];

/// A sender and a receiver, and what holds them together.
pub struct Pair {
    pub connection: Value,
    pub peer: Rc<Peer>,
    pub key: u32,
    pub media: Media,
    /// The transceiver, its sender and its receiver.
    objects: Cell<[Value; 3]>,
    /// What is sent, or null.
    pub track: Cell<Value>,
    taker: RefCell<Option<Taker>>,
    /// What encodes the pictures of the track while it is sent.
    easel: RefCell<Option<Arc<Easel>>>,
    encodings: RefCell<Vec<Encoding>>,
    last: RefCell<Option<Parameters>>,
    has_sent: Cell<bool>,
    /// What comes from the other side.
    pub remote: Value,
    /// The streams that the other side puts it into.
    streams: RefCell<Vec<Value>>,
    delay: Cell<Option<f64>>,
    pub tally: Arc<Mutex<Tally>>,
}

/// One of the three objects.
struct Face(Rc<Pair>);

impl State for Face {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.trace(tracer);
    }
}

impl Pair {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.objects.get().into_iter().for_each(|it| tracer.value(it));
        [self.connection, self.track.get(), self.remote].into_iter().for_each(|it| tracer.value(it));
        self.streams.borrow().iter().for_each(|it| tracer.value(*it));
    }

    /// What was agreed on, unless it is over.
    fn read<R>(&self, read: impl FnOnce(&Transceiver) -> R) -> Option<R> {
        self.peer.session.borrow().transceiver(self.key).map(read)
    }

    fn is_stopping(&self) -> bool {
        self.read(|it| it.is_stopping).unwrap_or(true)
    }

    fn is_stopped(&self) -> bool {
        self.read(|it| it.is_stopped).unwrap_or(true)
    }

    fn is_receiving(&self) -> bool {
        self.read(|it| it.current.is_some_and(Direction::receives)).unwrap_or(false)
    }

    pub fn is_active(&self) -> bool {
        self.encodings.borrow().first().is_some_and(|it| it.is_active)
    }

    fn set_track(&self, cx: &Cx, track: Value) {
        cx.world.hold_new(track);
        self.track.set(track);
    }

    /// Sends nothing anymore.
    pub fn fall_silent(&self) {
        self.taker.take();
        self.easel.take();
    }

    /// Ends what comes from the other side. Scripts hear of it.
    fn end(&self, cx: &Cx) {
        self.fall_silent();
        if let Some(source) = cx.state_of::<Track>(self.remote).and_then(|it| it.source()) {
            source.feeder().give(&Live::End);
        }
    }

    /// The same without telling.
    pub fn end_quietly(&self, cx: &Cx) {
        self.fall_silent();
        if let Some(track) = cx.state_of::<Track>(self.remote) {
            track.end();
        }
    }

    /// Something came from the other side.
    pub fn heard(&self, cx: &mut Cx) {
        if self.is_receiving() {
            track::mute(cx, self.remote, false);
        }
    }
}

fn make(
    cx: &mut Cx,
    connection: Value,
    peer: &Rc<Peer>,
    key: u32,
    media: Media,
    track: Value,
    remote: Option<String>,
) -> JsResult<Rc<Pair>> {
    let source = LiveSource::new();
    let remote = track::make_remote(cx, media == Media::Video, source, remote)?;
    cx.hold(&[remote]);
    let pair = Rc::new(Pair {
        connection,
        peer: peer.clone(),
        key,
        media,
        objects: Cell::default(),
        track: Cell::new(track),
        taker: RefCell::default(),
        easel: RefCell::default(),
        encodings: RefCell::new(vec![Encoding {
            name: None,
            is_active: true,
            rate: None,
            frames: None,
            scale: (media == Media::Video).then_some(1.0),
        }]),
        last: RefCell::default(),
        has_sent: Cell::new(false),
        remote,
        streams: RefCell::default(),
        delay: Cell::new(None),
        tally: Arc::default(),
    });
    let mut objects = [Value::Undefined; 3];
    for (object, name) in objects.iter_mut().zip(["RTCRtpTransceiver", "RTCRtpSender", "RTCRtpReceiver"]) {
        *object = cx.create(name, Face(pair.clone()))?;
        cx.world.hold_new(*object);
    }
    [connection, track, remote].into_iter().for_each(|it| cx.world.hold_new(it));
    pair.objects.set(objects);
    peer.pairs.borrow_mut().push(pair.clone());
    Ok(pair)
}

// What the connection does with them.

/// What scripts hear after a description of one side.
#[derive(Default)]
pub struct News {
    mutes: Vec<Value>,
    /// Streams, and the tracks that left or joined them.
    removed: Vec<(Value, Value)>,
    added: Vec<(Value, Value)>,
    tracks: Vec<(Rc<Pair>, Vec<Value>)>,
}

impl Peer {
    pub fn pair(&self, key: u32) -> Option<Rc<Pair>> {
        self.pairs.borrow().iter().find(|it| it.key == key).cloned()
    }

    /// The stream of the other side with this name.
    fn stream(&self, cx: &mut Cx, name: &str) -> JsResult {
        let known = self.streams.borrow().iter().find(|it| it.0 == name).map(|it| it.1);
        if let Some(known) = known {
            return Ok(known);
        }
        let stream = stream::make_named(cx, name)?;
        cx.world.hold_new(stream);
        self.streams.borrow_mut().push((name.to_owned(), stream));
        Ok(stream)
    }

    /// Follows what changed with a description, before scripts hear of it.
    pub fn take_changes(
        self: &Rc<Self>,
        cx: &mut Cx,
        connection: Value,
        changes: Vec<Change>,
    ) -> JsResult<News> {
        let mut news = News::default();
        for change in changes {
            if let Change::Added(key) = change {
                let found = {
                    let session = self.session.borrow();
                    session.transceiver(key).map(|it| {
                        let name = it.mid.as_ref().and_then(|mid| session.track_of_other(mid));
                        (it.media, name)
                    })
                };
                if let Some((media, name)) = found {
                    make(cx, connection, self, key, media, Value::Null, name)?;
                }
                continue;
            }
            let (Change::Added(key)
            | Change::Removed(key)
            | Change::Stopped(key)
            | Change::Receives(key)
            | Change::Ends(key)) = change;
            let Some(pair) = self.pair(key) else { continue };
            match change {
                Change::Receives(_) => {
                    let names = pair.read(|it| it.remote_streams.clone()).unwrap_or_default();
                    let mut streams = Vec::new();
                    for name in names {
                        let stream = self.stream(cx, &name)?;
                        if !streams.contains(&stream) {
                            streams.push(stream);
                        }
                    }
                    let before = pair.streams.replace(streams.clone());
                    cx.hold(&before);
                    let of_pair = |all: &[Value], others: &[Value]| -> Vec<_> {
                        let new = all.iter().filter(|it| !others.contains(it));
                        new.map(|it| (*it, pair.remote)).collect()
                    };
                    news.removed.extend(of_pair(&before, &streams));
                    news.added.extend(of_pair(&streams, &before));
                    news.tracks.push((pair.clone(), streams));
                }
                Change::Ends(_) => {
                    let before = pair.streams.take();
                    cx.hold(&before);
                    news.removed.extend(before.into_iter().map(|it| (it, pair.remote)));
                    news.mutes.push(pair.remote);
                }
                Change::Stopped(_) => pair.end(cx),
                Change::Removed(_) => pair.end_quietly(cx),
                Change::Added(_) => {}
            }
        }
        for pair in &*self.pairs.borrow() {
            let sends = pair.read(|it| it.current.is_some_and(Direction::sends)).unwrap_or(false);
            pair.has_sent.set(pair.has_sent.get() || sends);
        }
        {
            let session = self.session.borrow();
            self.pairs.borrow_mut().retain(|it| session.transceiver(it.key).is_some());
            let pairs = self.pairs.borrow();
            self.streams
                .borrow_mut()
                .retain(|it| pairs.iter().any(|pair| pair.streams.borrow().contains(&it.1)));
        }
        Ok(news)
    }

    /// Says what goes through each of them from now on.
    pub fn update_voices(&self, cx: &Cx) {
        let line = self.line.borrow();
        let Some(line) = &*line else { return };
        let mut all = Vec::new();
        for (key, mut flow) in self.session.borrow().flows(WRITES) {
            let Some(pair) = self.pair(key) else { continue };
            let track = cx.state_of::<Track>(pair.track.get());
            let source = track.as_ref().and_then(|it| it.source());
            let encoding = pair.encodings.borrow().first().cloned();
            if source.is_none() || !encoding.as_ref().is_some_and(|it| it.is_active) {
                flow.sends = None;
            }
            let easel = (pair.media == Media::Video && flow.sends.is_some()).then(|| {
                let known = pair.easel.borrow().clone();
                let easel =
                    known.unwrap_or_else(|| Arc::new(Easel::new(key, line.mouth(), pair.tally.clone())));
                easel.set_wishes(Wishes {
                    frames: encoding.as_ref().and_then(|it| it.frames),
                    scale: encoding.as_ref().and_then(|it| it.scale).unwrap_or(1.0),
                    rate: encoding.as_ref().and_then(|it| it.rate),
                });
                easel
            });
            pair.easel.replace(easel.clone());
            let own = easel.clone();
            let taker = source.filter(|_| flow.sends.is_some()).zip(track).map(|(source, track)| {
                let (mouth, is_enabled) = (line.mouth(), track.is_enabled.clone());
                source.take(move |live| {
                    let sound = match (live, &own) {
                        (Live::Sound(sound), None) => sound,
                        (Live::Picture(picture), Some(easel)) => {
                            // The same as silence for sound.
                            let black = || Arc::new(Picture::black(picture.width, picture.height));
                            let is_shown = is_enabled.load(Ordering::Relaxed);
                            return easel.show(if is_shown { picture.clone() } else { black() });
                        }
                        _ => return,
                    };
                    // The other side hears silence then, and not nothing.
                    let silence = || vec![Moment::default(); sound.len()].into();
                    let is_heard = is_enabled.load(Ordering::Relaxed);
                    mouth.speak(key, if is_heard { sound.clone() } else { silence() });
                })
            });
            pair.taker.replace(taker);
            let ear = cx.state_of::<Track>(pair.remote).and_then(|it| it.source()).map(|it| it.feeder());
            all.push(Wanted {
                key,
                flow,
                ear,
                rate: encoding.and_then(|it| it.rate),
                delay: Duration::from_secs_f64(pair.delay.get().unwrap_or_default() / 1000.0),
                tally: pair.tally.clone(),
                easel,
                mouth: line.mouth(),
            });
        }
        for pair in &*self.pairs.borrow() {
            if all.iter().all(|it| it.key != pair.key) {
                pair.fall_silent();
            }
        }
        line.follow(Order::Voices(all));
    }
}

/// Tells scripts what changed: <https://w3c.github.io/webrtc-pc/#set-description>
pub fn tell(cx: &mut Cx, connection: Value, peer: &Peer, news: News) {
    for track in news.mutes {
        track::mute(cx, track, true);
    }
    for (is_there, all) in [(false, news.removed), (true, news.added)] {
        for (stream, track) in all {
            stream::change_remotely(cx, stream, track, is_there);
        }
    }
    for (pair, streams) in news.tracks {
        if peer.is_closed() {
            return;
        }
        let [transceiver, _, receiver] = pair.objects.get();
        let Ok(streams) = frozen(cx, streams) else { return };
        let fields = [
            ("receiver", receiver),
            ("track", pair.remote),
            ("streams", streams),
            ("transceiver", transceiver),
        ];
        let event = events::create(cx, "RTCTrackEvent", "track", [false; 3], &fields);
        events::dispatch(cx, connection, event);
    }
}

// What scripts do with a connection.

fn closed<T>(cx: &mut Cx) -> JsResult<T> {
    cx.throw("InvalidStateError", "The connection is closed")
}

fn media_of(track: &Track) -> Media {
    if track.is_video { Media::Video } else { Media::Audio }
}

/// The names of streams, each once.
fn stream_names(cx: &mut Cx, values: &[Value]) -> JsResult<Vec<String>> {
    let mut names = Vec::new();
    for value in values {
        let Some(stream) = cx.state_of::<Stream>(*value) else {
            return cx.type_error("That is not a MediaStream");
        };
        if !names.iter().any(|it| it == stream.id()) {
            names.push(stream.id().to_owned());
        }
    }
    Ok(names)
}

fn check_room(cx: &mut Cx, peer: &Peer) -> JsResult<()> {
    if peer.pairs.borrow().len() < MAX_PAIRS {
        return Ok(());
    }
    cx.throw("OperationError", "The connection has too many transceivers")
}

/// <https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-addtrack>
pub fn add_track(cx: &mut Cx) -> JsResult {
    let given = cx.arg(0);
    let Some(track) = cx.state_of::<Track>(given) else {
        return cx.type_error("That is not a MediaStreamTrack");
    };
    let others = cx.args();
    let streams = stream_names(cx, &others[1..])?;
    let peer = cx.state::<Peer>()?;
    if peer.is_closed() {
        return closed(cx);
    }
    let all = peer.pairs.borrow().clone();
    if all.iter().any(|it| it.track.get() == given && !it.is_stopped()) {
        return cx.throw("InvalidAccessError", "The track is sent already");
    }
    let media = media_of(&track);
    let is_free = |it: &&Rc<Pair>| {
        it.media == media && it.track.get() == Value::Null && !it.is_stopping() && !it.has_sent.get()
    };
    let pair = if let Some(pair) = all.iter().find(is_free) {
        if let Some(it) = peer.session.borrow_mut().transceiver_mut(pair.key) {
            it.direction = Direction::new(true, it.direction.receives());
            (it.streams, it.track, it.has_track) = (streams, track.id().to_owned(), true);
        }
        pair.set_track(cx, given);
        pair.clone()
    } else {
        check_room(cx, &peer)?;
        let key = {
            let mut session = peer.session.borrow_mut();
            let key = session.add(media, Direction::Both, streams, track.id().to_owned());
            if let Some(it) = session.transceiver_mut(key) {
                it.is_from_track = true;
            }
            key
        };
        make(cx, cx.this, &peer, key, media, given, None)?
    };
    peer.update_voices(cx);
    peer.check_negotiation(cx, cx.this);
    Ok(pair.objects.get()[1])
}

/// <https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-removetrack>
pub fn remove_track(cx: &mut Cx) -> JsResult {
    let given = cx.arg(0);
    let Some(face) = cx.state_of::<Face>(given).filter(|it| it.0.objects.get()[1] == given) else {
        return cx.type_error("That is not an RTCRtpSender");
    };
    let (peer, pair) = (cx.state::<Peer>()?, &face.0);
    if peer.is_closed() {
        return closed(cx);
    }
    if !Rc::ptr_eq(&pair.peer, &peer) {
        return cx.throw("InvalidAccessError", "The sender is of another connection");
    }
    if pair.is_stopping() || pair.track.get() == Value::Null {
        return Ok(Value::Undefined);
    }
    pair.set_track(cx, Value::Null);
    if let Some(it) = peer.session.borrow_mut().transceiver_mut(pair.key) {
        it.direction = Direction::new(false, it.direction.receives());
    }
    peer.update_voices(cx);
    peer.check_negotiation(cx, cx.this);
    Ok(Value::Undefined)
}

/// Makes a transceiver that only receives, for the older options of offers.
pub fn add_receiving(cx: &mut Cx, connection: Value, peer: &Rc<Peer>, media: Media) -> JsResult<()> {
    check_room(cx, peer)?;
    let name = random_uuid().unwrap_or_default();
    let key = peer.session.borrow_mut().add(media, Direction::Receive, Vec::new(), name);
    make(cx, connection, peer, key, media, Value::Null, None).map(drop)
}

/// <https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-addtransceiver>
pub fn add_transceiver(cx: &mut Cx) -> JsResult {
    let given = cx.arg(0);
    let track = cx.state_of::<Track>(given);
    let media = match &track {
        Some(track) => media_of(track),
        None => match cx.string(0)?.as_str() {
            "audio" => Media::Audio,
            "video" => Media::Video,
            _ => return cx.type_error("The kind is neither 'audio' nor 'video'"),
        },
    };
    let options = cx.dict(1)?;
    let direction = word(cx, options, "direction", &DIRECTIONS)?.unwrap_or("sendrecv");
    let encodings = match cx.member(options, "sendEncodings")? {
        Some(list) => read_encodings(cx, list)?,
        None => Vec::new(),
    };
    let streams = match cx.member(options, "streams")? {
        Some(list) => {
            let list = cx.vm.values_of(list)?;
            cx.hold(&list);
            stream_names(cx, &list)?
        }
        None => Vec::new(),
    };
    let peer = cx.state::<Peer>()?;
    if peer.is_closed() {
        return closed(cx);
    }
    let Some(direction) = direction_of(direction) else {
        return cx.type_error("A new transceiver cannot be stopped");
    };
    let is_word = |it: char| it.is_ascii_alphanumeric() || matches!(it, '-' | '_');
    let names: Vec<_> = encodings.iter().filter_map(|it| it.name.as_deref()).collect();
    let is_named = |name: &&str| (1..=255).contains(&name.len()) && name.chars().all(is_word);
    let is_twice = names.iter().enumerate().any(|(at, it)| names[..at].contains(it));
    if (encodings.len() > 1 && names.len() < encodings.len()) || !names.iter().all(is_named) || is_twice {
        return cx.type_error("The encodings do not have names of their own");
    }
    let encodings = check_encodings(cx, media, encodings)?;
    check_room(cx, &peer)?;
    let name = track.map_or_else(|| random_uuid().unwrap_or_default(), |it| it.id().to_owned());
    let key = peer.session.borrow_mut().add(media, direction, streams, name);
    let track = if cx.state_of::<Track>(given).is_some() { given } else { Value::Null };
    let pair = make(cx, cx.this, &peer, key, media, track, None)?;
    // There is one quality, which needs no name.
    if let Some(first) = encodings.into_iter().next() {
        pair.encodings.replace(vec![Encoding { name: None, ..first }]);
    }
    peer.check_negotiation(cx, cx.this);
    Ok(pair.objects.get()[0])
}

/// The transceivers, or the sender or receiver of each.
pub fn list(cx: &mut Cx, which: usize) -> JsResult {
    let all = cx.state::<Peer>()?.pairs.borrow().clone();
    let all = all.iter().filter(|it| which == 0 || !it.is_stopped());
    let all = all.map(|it| it.objects.get()[which]).collect();
    Ok(cx.vm.new_array(all).into())
}

// Parameters.

fn direction_of(name: &str) -> Option<Direction> {
    use Direction::{Both, Neither, Receive, Send};
    [Both, Send, Receive, Neither].into_iter().find(|it| it.name() == name)
}

fn range_error<T>(cx: &mut Cx, message: &str) -> JsResult<T> {
    Err(Error::Exception(cx.vm.new_error_named("RangeError", message).into()))
}

fn read_encodings(cx: &mut Cx, list: Value) -> JsResult<Vec<Encoding>> {
    let list = cx.vm.values_of(list)?;
    cx.hold(&list);
    let mut all = Vec::new();
    for value in list {
        let dict = cx.to_dict(value)?;
        let name = cx.member_string(dict, "rid")?;
        let is_active = cx.member(dict, "active")?.is_none_or(|it| cx.vm.to_boolean(it));
        let rate = match cx.member(dict, "maxBitrate")? {
            Some(value) => Some(cx.vm.to_uint32(value)?),
            None => None,
        };
        let mut number = |name| match cx.member(dict, name)? {
            Some(value) => cx.finite(value).map(Some),
            None => Ok(None),
        };
        let (frames, scale) = (number("maxFramerate")?, number("scaleResolutionDownBy")?);
        all.push(Encoding { name, is_active, rate, frames, scale });
    }
    Ok(all)
}

/// Whether numbers are in their range. Those for pictures are left out for sound.
fn check_encodings(cx: &mut Cx, media: Media, mut all: Vec<Encoding>) -> JsResult<Vec<Encoding>> {
    for it in &mut all {
        if media != Media::Video {
            (it.frames, it.scale) = (None, None);
            continue;
        }
        if it.scale.is_some_and(|it| it < 1.0) {
            return range_error(cx, "scaleResolutionDownBy is less than 1");
        }
        if it.frames.is_some_and(|it| it < 0.0) {
            return range_error(cx, "maxFramerate is less than 0");
        }
        it.scale = it.scale.or(Some(1.0));
    }
    Ok(all)
}

/// An object with these members. Those without a value are left out.
pub fn object(cx: &mut Cx, members: &[(&str, Option<Value>)]) -> ObjectId {
    let object = cx.vm.new_object();
    cx.hold(&[object.into()]);
    for (name, value) in members {
        if let Some(value) = value {
            cx.put(object, name, *value);
        }
    }
    object
}

pub fn string(cx: &mut Cx, text: &str) -> Value {
    let text = cx.vm.new_string(text);
    cx.hold(&[text]);
    text
}

fn array(cx: &mut Cx, values: Vec<Value>) -> Value {
    let array = cx.vm.new_array(values).into();
    cx.hold(&[array]);
    array
}

/// What the numbers in packets mean, for `codecs` of parameters and capabilities.
fn show_codec(cx: &mut Cx, media: Media, codec: &Codec, has_number: bool) -> Value {
    let kind = string(cx, &format!("{}/{}", media.name(), codec.name));
    let line = codec.parameters.as_ref().map(|it| string(cx, it));
    let members = [
        ("mimeType", Some(kind)),
        ("clockRate", Some(codec.clock.into())),
        ("channels", (media == Media::Audio).then(|| u32::from(codec.channels).into())),
        ("sdpFmtpLine", line),
        ("payloadType", has_number.then(|| u32::from(codec.payload).into())),
    ];
    object(cx, &members).into()
}

/// The members of all parameters.
fn show_common(cx: &mut Cx, pair: &Pair, name: Option<&str>) -> ObjectId {
    let (codecs, extensions) = agreed(pair);
    let codecs = codecs.iter().map(|it| show_codec(cx, pair.media, it, true)).collect();
    let codecs = array(cx, codecs);
    let mut list = Vec::new();
    for extension in &extensions {
        let uri = string(cx, &extension.uri);
        let members = [
            ("uri", Some(uri)),
            ("id", Some(u32::from(extension.id).into())),
            ("encrypted", Some(false.into())),
        ];
        list.push(object(cx, &members).into());
    }
    let extensions = array(cx, list);
    let name = name.map(|it| string(cx, it));
    let rtcp = object(cx, &[("cname", name), ("reducedSize", Some(true.into()))]);
    object(
        cx,
        &[("headerExtensions", Some(extensions)), ("rtcp", Some(rtcp.into())), ("codecs", Some(codecs))],
    )
}

fn agreed(pair: &Pair) -> (Vec<Codec>, Vec<Extension>) {
    let session = pair.peer.session.borrow();
    let mid = session.transceiver(pair.key).and_then(|it| it.mid.clone());
    let section = mid.and_then(|mid| session.agreed(&mid));
    section.map(|it| (it.codecs.clone(), it.extensions.clone())).unwrap_or_default()
}

/// Reads back what scripts must not change.
fn read_facts(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<Facts> {
    let lists: [(&str, &[&str]); 2] = [
        ("codecs", &["payloadType", "mimeType", "clockRate", "channels", "sdpFmtpLine"]),
        ("headerExtensions", &["uri", "id", "encrypted"]),
    ];
    let mut facts = Facts::default();
    for (place, (name, members)) in lists.into_iter().enumerate() {
        let Some(list) = cx.member(dict, name)? else {
            return cx.type_error(&format!("The parameters have no '{name}'"));
        };
        let list = cx.vm.values_of(list)?;
        cx.hold(&list);
        for value in list {
            let item = cx.to_dict(value)?;
            let mut fact = Vec::new();
            for member in members {
                fact.push(cx.member_string(item, member)?);
            }
            facts[place].push(fact);
        }
    }
    let Some(rtcp) = cx.member(dict, "rtcp")? else {
        return cx.type_error("The parameters have no 'rtcp'");
    };
    let rtcp = cx.to_dict(rtcp)?;
    facts[2] = vec![vec![cx.member_string(rtcp, "cname")?, cx.member_string(rtcp, "reducedSize")?]];
    Ok(facts)
}

fn sender_parameters(cx: &mut Cx) -> JsResult {
    let pair = cx.state::<Face>()?.0.clone();
    let name = pair.peer.session.borrow().source_name().to_owned();
    let all = show_common(cx, &pair, Some(&name));
    let known = pair.last.borrow().as_ref().map(|it| (it.transaction.clone(), it.encodings.clone()));
    let is_new = known.is_none();
    let (transaction, encodings) =
        known.unwrap_or_else(|| (random_uuid().unwrap_or_default(), pair.encodings.borrow().clone()));
    let mut list = Vec::new();
    for it in &encodings {
        let name = it.name.as_ref().map(|name| string(cx, name));
        let members = [
            ("rid", name),
            ("active", Some(it.is_active.into())),
            ("maxBitrate", it.rate.map(|it| f64::from(it).into())),
            ("maxFramerate", it.frames.map(Value::from)),
            ("scaleResolutionDownBy", it.scale.map(Value::from)),
        ];
        list.push(object(cx, &members).into());
    }
    let list = array(cx, list);
    cx.put(all, "encodings", list);
    let text = string(cx, &transaction);
    cx.put(all, "transactionId", text);
    if is_new {
        let facts = read_facts(cx, Some(all))?;
        pair.last.replace(Some(Parameters { transaction, encodings, facts }));
        // They can only be changed at once, as they may be others later.
        let window = cx.window();
        cx.world.clone().queue_for(Some(&window), vec![cx.this], move |_, _| _ = pair.last.take());
    }
    Ok(all.into())
}

/// <https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-setparameters>
fn set_parameters(cx: &mut Cx) -> JsResult {
    let dict = cx.dict(0)?;
    let facts = read_facts(cx, dict)?;
    let (transaction, encodings) = (cx.member_string(dict, "transactionId")?, cx.member(dict, "encodings")?);
    let (Some(transaction), Some(encodings)) = (transaction, encodings) else {
        return cx.type_error("The parameters have no 'transactionId' or no 'encodings'");
    };
    let encodings = read_encodings(cx, encodings)?;
    let pair = cx.state::<Face>()?.0.clone();
    if pair.is_stopping() {
        return cx.throw("InvalidStateError", "The transceiver is stopped");
    }
    let names = |all: &[Encoding]| all.iter().map(|it| it.name.clone()).collect::<Vec<_>>();
    let is_same = pair.last.borrow().as_ref().map(|last| {
        last.transaction == transaction && last.facts == facts && names(&last.encodings) == names(&encodings)
    });
    match is_same {
        None => return cx.throw("InvalidStateError", "getParameters() has to be called right before"),
        Some(false) => {
            return cx.throw("InvalidModificationError", "Something changed that cannot be changed");
        }
        Some(true) => {}
    }
    let encodings = check_encodings(cx, pair.media, encodings)?;
    pair.last.take();
    pair.encodings.replace(encodings);
    pair.peer.update_voices(cx);
    cx.resolved(Value::Undefined)
}

/// <https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-replacetrack>
fn replace_track(cx: &mut Cx) -> JsResult {
    let (given, pair) = (cx.arg(0), cx.state::<Face>()?.0.clone());
    if !given.is_nullish() {
        let Some(track) = cx.state_of::<Track>(given) else {
            return cx.type_error("That is not a MediaStreamTrack");
        };
        if media_of(&track) != pair.media {
            return cx.type_error("The track is of another kind");
        }
    }
    let given = if given.is_nullish() { Value::Null } else { given };
    let stopped = || Fault::State("The transceiver is stopped");
    let key = pair.key;
    let is_over = move |it: Option<&Transceiver>| it.is_none_or(|it| it.is_stopping);
    chain_on(
        cx,
        (pair.connection, given),
        &pair.peer,
        move |session| if is_over(session.transceiver(key)) { Err(stopped()) } else { Ok(()) },
        move |cx, _, peer| {
            if peer.pair(key).is_none_or(|it| it.is_stopping()) {
                return cx.throw("InvalidStateError", "The transceiver is stopped");
            }
            if let Some(pair) = peer.pair(key) {
                pair.set_track(cx, given);
                peer.update_voices(cx);
            }
            Ok(Value::Undefined)
        },
    )
}

// Capabilities.

fn abilities() -> Abilities {
    Abilities::new(cfg!(target_os = "macos"))
}

fn is_repeats(codec: &Codec) -> bool {
    codec.name == "rtx"
}

/// What this computer can do. The codec that repeats packets is there once, for all.
fn capable(media: Media) -> Vec<Codec> {
    let mut has_repeats = false;
    let mut all = abilities().codecs(media).to_vec();
    all.retain(|it| !is_repeats(it) || !std::mem::replace(&mut has_repeats, true));
    all.iter_mut().filter(|it| is_repeats(it)).for_each(|it| it.parameters = None);
    all
}

fn capabilities(cx: &mut Cx) -> JsResult {
    let media = match cx.string(0)?.as_str() {
        "audio" => Media::Audio,
        "video" => Media::Video,
        _ => return Ok(Value::Null),
    };
    let codecs = capable(media).iter().map(|it| show_codec(cx, media, it, false)).collect();
    let codecs = array(cx, codecs);
    let mut list = Vec::new();
    for extension in codecs::extensions(media) {
        let uri = string(cx, &extension.uri);
        list.push(object(cx, &[("uri", Some(uri))]).into());
    }
    let extensions = array(cx, list);
    Ok(object(cx, &[("codecs", Some(codecs)), ("headerExtensions", Some(extensions))]).into())
}

/// <https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-setcodecpreferences>
fn set_preferences(cx: &mut Cx) -> JsResult {
    let list = cx.vm.values_of(cx.arg(0))?;
    cx.hold(&list);
    let pair = cx.state::<Face>()?.0.clone();
    let (known, all) = (capable(pair.media), abilities());
    let mut wanted: Vec<Codec> = Vec::new();
    let (mut is_strange, mut repeats) = (false, false);
    for value in list {
        let dict = cx.to_dict(value)?;
        let channels = cx.member(dict, "channels")?;
        let channels = match channels {
            Some(value) => Some(cx.whole(value)?),
            None => None,
        };
        let (clock, kind) = (cx.member(dict, "clockRate")?, cx.member_string(dict, "mimeType")?);
        let (Some(clock), Some(kind)) = (clock, kind) else {
            return cx.type_error("A codec has no 'mimeType' or no 'clockRate'");
        };
        let clock = cx.whole(clock)?;
        let line = cx.member_string(dict, "sdpFmtpLine")?;
        let found = known.iter().find(|it| {
            kind.eq_ignore_ascii_case(&format!("{}/{}", pair.media.name(), it.name))
                && it.clock as usize == clock
                && channels == (pair.media == Media::Audio).then_some(it.channels.into())
                && line == it.parameters
        });
        match found {
            None => is_strange = true,
            Some(it) if is_repeats(it) => repeats = true,
            Some(it) if wanted.contains(it) => {}
            Some(it) => wanted.push(it.clone()),
        }
    }
    if is_strange || (repeats && wanted.is_empty()) {
        return cx.throw("InvalidModificationError", "This cannot be done with such codecs");
    }
    let mut preferred = Vec::new();
    for codec in wanted {
        let name = format!("apt={}", codec.payload);
        let repeat = all.codecs(pair.media).iter().find(|it| it.parameters.as_ref() == Some(&name));
        preferred.push(codec);
        preferred.extend(repeat.filter(|_| repeats).cloned());
    }
    if let Some(it) = pair.peer.session.borrow_mut().transceiver_mut(pair.key) {
        it.preferred = Some(preferred).filter(|it| !it.is_empty());
    }
    Ok(Value::Undefined)
}

// The objects.

pub fn face(cx: &mut Cx) -> JsResult<Rc<Pair>> {
    Ok(cx.state::<Face>()?.0.clone())
}

/// The transport, once a description has a section for this.
fn transport(cx: &mut Cx) -> JsResult {
    let pair = face(cx)?;
    let mid = pair.read(|it| it.mid.clone()).flatten();
    let has_section = mid.is_some_and(|mid| pair.peer.session.borrow().has_transport(&mid));
    let parts = pair.peer.parts.get().filter(|_| has_section);
    Ok(parts.map_or(Value::Null, |it| it.dtls))
}

fn set_direction(cx: &mut Cx) -> JsResult {
    let name = cx.string(0)?;
    if !DIRECTIONS.contains(&name.as_str()) {
        return Ok(Value::Undefined);
    }
    let pair = face(cx)?;
    if pair.peer.is_closed() {
        return closed(cx);
    }
    if pair.is_stopping() {
        return cx.throw("InvalidStateError", "The transceiver is stopped");
    }
    let Some(direction) = direction_of(&name) else {
        return cx.type_error("stop() stops a transceiver");
    };
    if let Some(it) = pair.peer.session.borrow_mut().transceiver_mut(pair.key) {
        it.direction = direction;
    }
    pair.peer.check_negotiation(cx, pair.connection);
    Ok(Value::Undefined)
}

/// Who spoke last, if that was not long ago.
fn sources(cx: &mut Cx) -> JsResult {
    let pair = face(cx)?;
    let last = lock(&pair.tally).last.filter(|it| it.3.elapsed() < RECENT && pair.is_receiving());
    let Some((source, time, level, at)) = last else { return Ok(cx.vm.new_array(Vec::new()).into()) };
    let when = origin(cx) + cx.window().now() - at.elapsed().as_secs_f64() * 1000.0;
    // From 0 to 1, where packets have decibels.
    let level = level.map(|it| if it <= -127 { 0.0 } else { 10_f64.powf(f64::from(it) / 20.0) });
    let members = [
        ("timestamp", Some(when.into())),
        ("source", Some(f64::from(source).into())),
        ("audioLevel", level.map(Value::from)),
        ("rtpTimestamp", Some(f64::from(time).into())),
    ];
    let source = object(cx, &members).into();
    Ok(cx.vm.new_array(vec![source]).into())
}

pub const TRANSCEIVER: Interface = interface("RTCRtpTransceiver").members(&[
    Get("mid", |cx| {
        let mid = face(cx)?.read(|it| it.mid.clone()).flatten();
        cx.nullable(mid.as_deref())
    }),
    Get("sender", |cx| Ok(face(cx)?.objects.get()[1])),
    Get("receiver", |cx| Ok(face(cx)?.objects.get()[2])),
    Attr(
        "direction",
        |cx| {
            let direction = face(cx)?.read(|it| (!it.is_stopping).then_some(it.direction)).flatten();
            cx.new_string(direction.map_or("stopped", Direction::name))
        },
        set_direction,
    ),
    Get("currentDirection", |cx| {
        let pair = face(cx)?;
        let current = pair.read(|it| it.current.map(Direction::name)).flatten();
        let current = if pair.is_stopped() { Some("stopped") } else { current };
        cx.nullable(current)
    }),
    Method("stop", 0, |cx| {
        let pair = face(cx)?;
        if pair.peer.is_closed() {
            return closed(cx);
        }
        if !pair.is_stopping() {
            pair.peer.session.borrow_mut().stop(pair.key);
            pair.end(cx);
            pair.peer.update_voices(cx);
            pair.peer.check_negotiation(cx, pair.connection);
        }
        Ok(Value::Undefined)
    }),
    Method("setCodecPreferences", 1, set_preferences),
]);

pub const SENDER: Interface = interface("RTCRtpSender").members(&[
    Get("track", |cx| Ok(face(cx)?.track.get())),
    Get("transport", transport),
    Static("getCapabilities", 1, capabilities),
    Method("getParameters", 0, sender_parameters),
    Async("setParameters", 1, set_parameters),
    Async("replaceTrack", 1, replace_track),
    Async("getStats", 0, |cx| stats::of_pair(cx, true)),
    Method("setStreams", 0, |cx| {
        let pair = face(cx)?;
        let given = cx.args();
        let streams = stream_names(cx, &given)?;
        if pair.peer.is_closed() {
            return closed(cx);
        }
        if let Some(it) = pair.peer.session.borrow_mut().transceiver_mut(pair.key) {
            it.streams = streams;
        }
        pair.peer.check_negotiation(cx, pair.connection);
        Ok(Value::Undefined)
    }),
]);

pub const RECEIVER: Interface = interface("RTCRtpReceiver").members(&[
    Get("track", |cx| Ok(face(cx)?.remote)),
    Get("transport", transport),
    Static("getCapabilities", 1, capabilities),
    Method("getParameters", 0, |cx| {
        let pair = face(cx)?;
        Ok(show_common(cx, &pair, None).into())
    }),
    Method("getContributingSources", 0, |cx| {
        face(cx)?;
        Ok(cx.vm.new_array(Vec::new()).into())
    }),
    Method("getSynchronizationSources", 0, sources),
    Async("getStats", 0, |cx| stats::of_pair(cx, false)),
    Attr(
        "jitterBufferTarget",
        |cx| Ok(face(cx)?.delay.get().map_or(Value::Null, Value::from)),
        |cx| {
            let delay = if cx.arg(0).is_nullish() { None } else { Some(cx.double(0)?) };
            let pair = face(cx)?;
            if delay.is_some_and(|it| !(0.0..=4000.0).contains(&it)) {
                return range_error(cx, "The target is not between 0 and 4000 milliseconds");
            }
            pair.delay.set(delay);
            pair.peer.update_voices(cx);
            Ok(Value::Undefined)
        },
    ),
]);

pub const TRACK_EVENT: Interface = event(
    "RTCTrackEvent",
    &[
        Field("receiver", RequiredOf("RTCRtpReceiver")),
        Field("track", RequiredOf("MediaStreamTrack")),
        Field("streams", Any),
        Field("transceiver", RequiredOf("RTCRtpTransceiver")),
    ],
)
.constructor(2, |cx| {
    let options = cx.dict(1)?;
    let streams = match cx.member(options, "streams")? {
        Some(list) => cx.vm.values_of(list)?,
        None => Vec::new(),
    };
    cx.hold(&streams);
    stream_names(cx, &streams)?;
    let streams = frozen(cx, streams)?;
    cx.hold(&[streams]);
    let event = events::construct(cx)?;
    if let Some(state) = cx.state_of::<Event>(event) {
        state.set_field("streams", streams);
    }
    Ok(event)
});
