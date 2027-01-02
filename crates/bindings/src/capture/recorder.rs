//! Records what tracks give: <https://w3c.github.io/mediacapture-record/>
//!
//! Known gaps: there is only WebM with VP8 and Opus, one track with pictures, and no
//! more than 1280 × 720 of it. Files do not say how long they are.

use super::stream::Stream;
use super::tape::{Order, Tape, Told};
use super::track::Track;
use crate::dom::events::{self, event};
use crate::fetch::blob::Blob;
use crate::post::Rest;
use crate::webidl::Field::{Double, RequiredOf};
use crate::webidl::Member::{Field, Get, Handler, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How many a page may have at once. Each has a thread that encodes.
const MAX_RUNNING: usize = 16;
/// How many bits a second sound and pictures take if nobody says.
const USUAL: [u32; 2] = [128_000, 2_500_000];
/// The least that there is for sound, and for pictures.
const LEAST: [u32; 2] = [6000, 30_000];
/// How long it is from one picture that needs no other to the next.
const BETWEEN_KEYS: Duration = Duration::from_secs(5);
/// The shortest parts that a page gets.
const LEAST_SLICE: u32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Inactive,
    Recording,
    Paused,
}

pub struct Recorder {
    stream: Value,
    realm: u32,
    kind: RefCell<String>,
    /// What that becomes once it starts, if it does not say all.
    full: Cell<Option<&'static str>>,
    /// The last of its recordings.
    run: Cell<u64>,
    status: Cell<Status>,
    /// How many bits a second, for sound and for pictures.
    rates: Cell<[u32; 2]>,
    /// For both together, if that was said.
    total: Option<u32>,
    is_constant: bool,
    between_keys: (Duration, u32),
    tape: RefCell<Option<Tape>>,
    /// Those that are recorded.
    tracks: RefCell<Vec<Rc<Track>>>,
}

impl State for Recorder {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.stream);
    }
}

struct Known {
    object: ObjectId,
    realm: u32,
    recorder: Rc<Recorder>,
}

/// The recordings of a page, until it has all of them.
#[derive(Default)]
pub struct Recorders(RefCell<HashMap<u64, Known>>);

impl Recorders {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.0.borrow().values().for_each(|known| tracer.object(known.object));
    }

    /// Ends those in windows that `is_over` finds, without telling.
    pub fn close(&self, is_over: impl Fn(u32) -> bool) {
        let over: Vec<_> = self.0.borrow_mut().extract_if(|_, known| is_over(known.realm)).collect();
        for (_, known) in over {
            known.recorder.status.set(Status::Inactive);
            known.recorder.tape.take();
        }
    }

    pub fn are_running(&self) -> bool {
        !self.0.borrow().is_empty()
    }

    /// Something may come at any time, and does if one just ended.
    pub fn rest(&self) -> Rest {
        let rest = |known: &Known| match known.recorder.tape.borrow().is_some() {
            true => Rest::Until(Instant::now() + Duration::from_secs(3600)),
            false => Rest::Never,
        };
        self.0.borrow().values().map(rest).min().unwrap_or(Rest::Forever)
    }

    /// Those that were not stopped yet.
    fn running(&self) -> Vec<(u64, Rc<Recorder>)> {
        let all = self.0.borrow();
        let running = all.iter().filter(|(id, known)| {
            known.recorder.run.get() == **id && known.recorder.status.get() != Status::Inactive
        });
        running.map(|(id, known)| (*id, known.recorder.clone())).collect()
    }
}

/// Whether files of a type can be made, and whether they can have pictures. What comes
/// after the first point of a codec does not count.
fn can_write(kind: &str) -> Option<bool> {
    let mut parts = kind.split(';');
    let has_pictures = match &*parts.next()?.trim().to_ascii_lowercase() {
        "" if kind.is_empty() => return Some(true),
        "video/webm" => true,
        "audio/webm" => false,
        _ => return None,
    };
    let codecs = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim().eq_ignore_ascii_case("codecs").then(|| value.trim().trim_matches(['"', '\'']))
    });
    let is_known =
        |codec: &str| match &*codec.trim().split('.').next().unwrap_or_default().to_ascii_lowercase() {
            "opus" => true,
            "vp8" => has_pictures,
            _ => false,
        };
    codecs.is_none_or(|codecs| codecs.split(',').all(is_known)).then_some(has_pictures)
}

fn unsigned(cx: &mut Cx, dict: Option<ObjectId>, name: &str) -> JsResult<Option<u32>> {
    cx.member(dict, name)?.map(|value| cx.vm.to_uint32(value)).transpose()
}

fn construct(cx: &mut Cx) -> JsResult {
    let stream = cx.arg(0);
    if cx.state_of::<Stream>(stream).is_none() {
        return cx.type_error("That is not a MediaStream");
    }
    let options = cx.dict(1)?;
    let is_constant = match cx.member_string(options, "audioBitrateMode")?.as_deref() {
        None | Some("variable") => false,
        Some("constant") => true,
        Some(_) => return cx.type_error("The mode is neither 'constant' nor 'variable'"),
    };
    let sound = unsigned(cx, options, "audioBitsPerSecond")?;
    let total = unsigned(cx, options, "bitsPerSecond")?;
    let kind = cx.member_string(options, "mimeType")?.unwrap_or_default();
    let pictures = unsigned(cx, options, "videoBitsPerSecond")?;
    let count = unsigned(cx, options, "videoKeyFrameIntervalCount")?;
    let time = match cx.member(options, "videoKeyFrameIntervalDuration")? {
        Some(value) => Some(cx.finite(value)?),
        None => None,
    };
    let realm = cx.vm.current_realm();
    if cx.world.window_in(realm).is_none() {
        return cx.throw("NotSupportedError", "The page of this is gone");
    }
    if can_write(&kind).is_none() {
        return cx.throw("NotSupportedError", &format!("Nothing here records '{kind}'"));
    }
    if count.is_some() && time.is_some() {
        return cx.throw("NotSupportedError", "Only one of both intervals can be set");
    }
    let rates = match total {
        Some(total) => {
            let sound = (total / 10).clamp(LEAST[0], USUAL[0]);
            [sound, total.saturating_sub(sound).max(LEAST[1])]
        }
        None => [sound.unwrap_or(USUAL[0]), pictures.unwrap_or(USUAL[1])],
    };
    let between_keys = match (time, count) {
        (Some(time), _) => (Duration::try_from_secs_f64(time / 1000.0).unwrap_or_default(), u32::MAX),
        (None, Some(count)) => (Duration::MAX, count),
        (None, None) => (BETWEEN_KEYS, u32::MAX),
    };
    cx.construct(Recorder {
        stream,
        realm,
        kind: RefCell::new(kind),
        full: Cell::default(),
        run: Cell::default(),
        status: Cell::new(Status::Inactive),
        rates: Cell::new(rates),
        total,
        is_constant,
        between_keys,
        tape: RefCell::default(),
        tracks: RefCell::default(),
    })
}

fn start(cx: &mut Cx) -> JsResult {
    let slice = if cx.has(0) { Some(cx.vm.to_uint32(cx.arg(0))?) } else { None };
    let (recorder, Value::Object(object)) = (cx.state::<Recorder>()?, cx.this) else {
        return Ok(Value::Undefined);
    };
    if recorder.status.get() != Status::Inactive {
        return cx.throw("InvalidStateError", "It records already");
    }
    if cx.world.window_in(recorder.realm).is_none() {
        return cx.throw("NotSupportedError", "The page of this is gone");
    }
    let tracks = cx.state_of::<Stream>(recorder.stream).map(|it| it.tracks(cx)).unwrap_or_default();
    let tracks: Vec<_> = tracks.into_iter().map(|it| it.1).filter(|track| track.is_live()).collect();
    let films = tracks.iter().filter(|track| track.is_video).count();
    let has_sound = films < tracks.len();
    let can_film = can_write(&recorder.kind.borrow()) == Some(true);
    if tracks.is_empty() || films > 1 || films > 0 && !can_film {
        let why = match tracks.len() {
            0 => "The stream has no track that is live",
            _ if films > 1 => "Only one track with pictures can be recorded",
            _ => "Files of this type have no pictures",
        };
        return cx.throw("NotSupportedError", why);
    }
    if cx.world.recorders.0.borrow().len() >= MAX_RUNNING {
        return cx.throw("UnknownError", "The page records too much at once");
    }
    if let Some(total) = recorder.total {
        match (has_sound, films > 0) {
            (true, false) => recorder.rates.set([total, 0]),
            (false, true) => recorder.rates.set([0, total]),
            _ => {}
        }
    }
    let codecs = match (films > 0, has_sound) {
        (true, true) => "video/webm;codecs=vp8,opus",
        (true, false) => "video/webm;codecs=vp8",
        (false, _) => "audio/webm;codecs=opus",
    };
    let given = recorder.kind.borrow().to_ascii_lowercase();
    let is_told = (films == 0 || given.contains("vp8")) && (!has_sound || given.contains("opus"));
    recorder.full.set((!is_told).then_some(codecs));
    let order = Order {
        rates: recorder.rates.get(),
        is_constant: recorder.is_constant,
        slice: slice.map(|slice| Duration::from_millis(slice.max(LEAST_SLICE).into())),
        between_keys: recorder.between_keys,
    };
    let id = cx.world.next_id();
    let post = cx.world.post.clone();
    let tell = move |told| post.send(move |world, _| hear(world, id, told));
    let tape = Tape::start(&tracks, order, Box::new(tell));
    recorder.tape.replace(Some(tape));
    recorder.run.set(id);
    recorder.tracks.replace(tracks);
    recorder.status.set(Status::Recording);
    let known = Known { object, realm: recorder.realm, recorder: recorder.clone() };
    cx.world.recorders.0.borrow_mut().insert(id, known);
    Ok(Value::Undefined)
}

/// Takes what a recording gives.
fn hear(world: &World, id: u64, told: Told) {
    let found = world.recorders.0.borrow().get(&id).map(|known| (known.object, known.realm));
    let Some((object, realm)) = found else { return };
    let window = world.window_of(realm);
    world.queue_for(Some(&window), vec![object.into()], move |cx, values| {
        let found = cx.world.recorders.0.borrow().get(&id).map(|known| known.recorder.clone());
        let Some(recorder) = found else { return };
        match told {
            Told::Started => {
                if let Some(full) = recorder.full.take() {
                    recorder.kind.replace(full.to_owned());
                }
                events::fire(cx, values[0], "start", false, false);
            }
            Told::Paused(is_paused) => {
                events::fire(cx, values[0], if is_paused { "pause" } else { "resume" }, false, false);
            }
            Told::Changed => {
                fail(cx, values[0], "InvalidModificationError", "The stream has other tracks now");
            }
            Told::Data(bytes, time) => {
                let kind = recorder.kind.borrow().clone();
                let blob = Blob { bytes: bytes.into(), kind, name: None, modified: 0.0 };
                let Ok(blob) = cx.create("Blob", blob) else { return };
                cx.hold(&[blob]);
                let fields = [("data", blob), ("timecode", time.into())];
                let event = events::create(cx, "BlobEvent", "dataavailable", [false; 3], &fields);
                events::dispatch(cx, values[0], event);
            }
            Told::Over { has_failed } => {
                cx.world.recorders.0.borrow_mut().remove(&id);
                // It may have started again since.
                if has_failed && recorder.run.get() == id {
                    recorder.status.set(Status::Inactive);
                    recorder.tape.take();
                    fail(cx, values[0], "UnknownError", "The recording is too long, or cannot go on");
                }
                events::fire(cx, values[0], "stop", false, false);
            }
        }
    });
}

fn fail(cx: &mut Cx, object: Value, name: &str, message: &str) {
    let error = cx.new_exception(name, message);
    cx.hold(&[error]);
    let fields = [("message", cx.vm.new_string(message)), ("error", error)];
    let event = events::create(cx, "ErrorEvent", "error", [false; 3], &fields);
    events::dispatch(cx, object, event);
}

/// Ends it. What there is still comes, and then the event.
fn end(recorder: &Recorder, has_changed: bool) {
    recorder.status.set(Status::Inactive);
    recorder.tracks.take();
    if let Some(tape) = recorder.tape.take() {
        tape.stop(has_changed);
    }
}

/// Ends a recording soon, unless it ends before that. Scripts that
/// stop it right now do so first.
fn end_soon(cx: &Cx, id: u64, recorder: Rc<Recorder>, has_changed: bool) {
    let window = cx.world.window_of(recorder.realm);
    cx.world.queue_for(Some(&window), Vec::new(), move |_, _| {
        if recorder.run.get() == id && recorder.status.get() != Status::Inactive {
            end(&recorder, has_changed);
        }
    });
}

/// Ends the recordings whose tracks have all ended.
pub fn track_ended(cx: &Cx) {
    for (id, recorder) in cx.world.recorders.running() {
        if !recorder.tracks.borrow().iter().any(|track| track.is_live()) {
            end_soon(cx, id, recorder, false);
        }
    }
}

/// Recordings end if their stream gets other tracks.
pub fn stream_changed(cx: &Cx, stream: &Stream) {
    for (id, recorder) in cx.world.recorders.running() {
        let own = cx.state_of::<Stream>(recorder.stream);
        if own.is_some_and(|own| std::ptr::eq(&raw const *own, stream)) {
            end_soon(cx, id, recorder, true);
        }
    }
}

fn pause(cx: &mut Cx, is_paused: bool) -> JsResult {
    let recorder = cx.state::<Recorder>()?;
    let status = if is_paused { Status::Paused } else { Status::Recording };
    match recorder.status.get() {
        Status::Inactive => return cx.throw("InvalidStateError", "It does not record"),
        before if before == status => return Ok(Value::Undefined),
        _ => {}
    }
    recorder.status.set(status);
    if let Some(tape) = &*recorder.tape.borrow() {
        tape.pause(is_paused);
    }
    Ok(Value::Undefined)
}

pub const RECORDER: Interface =
    interface("MediaRecorder").extends("EventTarget").constructor(1, construct).members(&[
        Get("stream", |cx| Ok(cx.state::<Recorder>()?.stream)),
        Get("mimeType", |cx| {
            let recorder = cx.state::<Recorder>()?;
            cx.new_string(&recorder.kind.borrow())
        }),
        Get("state", |cx| {
            let status = cx.state::<Recorder>()?.status.get();
            cx.new_string(match status {
                Status::Inactive => "inactive",
                Status::Recording => "recording",
                Status::Paused => "paused",
            })
        }),
        Handler("onstart"),
        Handler("onstop"),
        Handler("ondataavailable"),
        Handler("onpause"),
        Handler("onresume"),
        Handler("onerror"),
        Get("videoBitsPerSecond", |cx| Ok(cx.state::<Recorder>()?.rates.get()[1].into())),
        Get("audioBitsPerSecond", |cx| Ok(cx.state::<Recorder>()?.rates.get()[0].into())),
        Get("audioBitrateMode", |cx| {
            let is_constant = cx.state::<Recorder>()?.is_constant;
            cx.new_string(if is_constant { "constant" } else { "variable" })
        }),
        Method("start", 0, start),
        Method("stop", 0, |cx| {
            let recorder = cx.state::<Recorder>()?;
            if recorder.status.get() != Status::Inactive {
                end(&recorder, false);
            }
            Ok(Value::Undefined)
        }),
        Method("pause", 0, |cx| pause(cx, true)),
        Method("resume", 0, |cx| pause(cx, false)),
        Method("requestData", 0, |cx| {
            let recorder = cx.state::<Recorder>()?;
            match &*recorder.tape.borrow() {
                Some(tape) => tape.cut(),
                None => return cx.throw("InvalidStateError", "It does not record"),
            }
            Ok(Value::Undefined)
        }),
        Static("isTypeSupported", 1, |cx| {
            let kind = cx.string(0)?;
            Ok(can_write(&kind).is_some().into())
        }),
    ]);

pub const BLOB_EVENT: Interface =
    event("BlobEvent", &[Field("data", RequiredOf("Blob")), Field("timecode", Double(f64::NAN))]);
