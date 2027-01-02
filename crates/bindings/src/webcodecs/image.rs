//! <https://w3c.github.io/webcodecs/#imagedecoder-interface>
//!
//! Known gaps: a file has one track, pictures only come once they are whole, and
//! always have their own size and the colors that they should be shown with.

use super::frame::Frame;
use super::{Given, choice, required, ulong};
use crate::cssom::sheets::Items;
use crate::jobs;
use crate::streams::collect;
use crate::streams::readable::{cancel, is_disturbed, is_locked, is_readable};
use crate::streams::{new_promise, reject, resolve, set_handled};
use crate::webidl::Member::{ArrayLike, Async, Attr, Get, Method, Static};
use crate::webidl::{Cx, Held, Interface, State, interface, promise_for};
use spook_graphics::surface::Picture;
use spook_graphics::{Animation, Bitmap, Contents};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

struct Decoder {
    kind: RefCell<String>,
    /// Whether we have anything for files of this kind.
    is_known: bool,
    is_closed: Cell<bool>,
    /// Where more of the file comes from.
    stream: Value,
    file: RefCell<Arc<Vec<u8>>>,
    is_whole: Cell<bool>,
    contents: Cell<Option<Contents>>,
    is_selected: Cell<bool>,
    completed: Value,
    ready: Value,
    /// The promises of each `decode()` that is not done, and the frames that they are
    /// about.
    promises: Held<(&'static str, Value)>,
    wanted: RefCell<VecDeque<u32>>,
    is_busy: Cell<bool>,
    /// Changes whenever all that was asked for before does not count anymore.
    age: Cell<u64>,
    /// How much of the file there was when a frame was not there yet.
    tried: Cell<usize>,
    reader: RefCell<Option<Reader>>,
}

impl State for Decoder {
    fn trace(&self, tracer: &mut Tracer) {
        [self.stream, self.completed, self.ready].iter().for_each(|value| tracer.value(*value));
        self.promises.borrow().iter().for_each(|(_, promise)| tracer.value(*promise));
        tracer.add_bytes(self.file.borrow().len());
    }
}

/// Goes through the frames of an animation.
struct Reader {
    animation: Animation,
    /// How much there was of the file.
    length: usize,
    next: u32,
}

/// A frame, and when it shows if others do after it.
type Shown = (Picture, Option<Range<Duration>>);

impl Reader {
    fn read(&mut self, index: u32) -> Option<Shown> {
        let mut times = None;
        while self.next <= index {
            times = Some(self.animation.step()?);
            self.next += 1;
        }
        Some((Picture::of(&self.animation.picture()?), times))
    }
}

fn read(reader: &mut Option<Reader>, file: &[u8], contents: Contents, index: u32) -> Option<Shown> {
    if !contents.is_animated {
        // The one frame of a GIF can be there before its end.
        let picture = Bitmap::decode(file).or_else(|| {
            let is_gif = file.starts_with(b"GIF8");
            if is_gif { Bitmap::decode_partial(file) } else { None }
        })?;
        return Some((Picture::of(&picture), None));
    }
    if reader.as_ref().is_none_or(|reader| reader.length != file.len() || reader.next > index) {
        *reader = Some(Reader { animation: Animation::read(file)?, length: file.len(), next: 0 });
    }
    reader.as_mut()?.read(index)
}

fn is_supported(kind: &str) -> bool {
    crate::html::hints::is_picture_type(kind) && !kind.to_ascii_lowercase().contains("svg")
}

/// The type of a file, which at least has to look like one.
fn check_kind(cx: &mut Cx, kind: String) -> JsResult<String> {
    let is_kind = kind.split_once('/').is_some_and(|(kind, rest)| !kind.is_empty() && !rest.is_empty());
    if is_kind { Ok(kind) } else { cx.type_error("That is no type of pictures") }
}

fn construct(cx: &mut Cx) -> JsResult {
    let init = cx.dict(0)?;
    choice(cx, init, "colorSpaceConversion", &["default", "none"])?;
    let data = required(cx, init, "data")?;
    let high = cx.member(init, "desiredHeight")?.map(|it| ulong(cx, it)).transpose()?;
    let wide = cx.member(init, "desiredWidth")?.map(|it| ulong(cx, it)).transpose()?;
    cx.member_bool(init, "preferAnimation")?;
    let is_stream = is_readable(cx, data);
    let given = if is_stream { Given::with(cx, data, init)? } else { Given::read(cx, data, init)? };
    let kind = required(cx, init, "type")?;
    let kind = cx.text(kind)?;
    let kind = check_kind(cx, kind)?;
    if high.is_some() != wide.is_some() {
        return cx.type_error("The size has to have both sides");
    }
    if is_stream && (is_disturbed(cx, data) || is_locked(cx, data)) {
        return cx.type_error("The stream is in use");
    }
    if !is_stream && given.length(cx) == 0 {
        return cx.type_error("There are no data");
    }
    given.check(cx)?;
    let file = if is_stream { Vec::new() } else { given.bytes(cx) };
    given.detach(cx);
    let (completed, ready) = (new_promise(cx), new_promise(cx));
    cx.hold(&[completed, ready]);
    // Scripts that do not care about these are not wrong.
    set_handled(cx, completed);
    set_handled(cx, ready);
    let object = cx.construct(Decoder {
        is_known: is_supported(&kind),
        kind: RefCell::new(kind),
        is_closed: Cell::new(false),
        stream: if is_stream { data } else { Value::Null },
        file: RefCell::new(Arc::new(file)),
        is_whole: Cell::new(!is_stream),
        contents: Cell::new(None),
        is_selected: Cell::new(true),
        completed,
        ready,
        promises: Held::default(),
        wanted: RefCell::default(),
        is_busy: Cell::new(false),
        age: Cell::new(0),
        tried: Cell::new(usize::MAX),
        reader: RefCell::default(),
    })?;
    let Some(decoder) = cx.state_of::<Decoder>(object) else { return Ok(object) };
    cx.hold(&[object]);
    if !decoder.is_known {
        let error = cx.new_exception("NotSupportedError", "There is no decoder for this type");
        reject(cx, ready, error);
        reject(cx, completed, error);
    } else if is_stream {
        let take = |cx: &mut Cx, values: &[Value], bytes: Vec<u8>| {
            let Some(decoder) = cx.state_of::<Decoder>(values[0]) else { return false };
            if !decoder.is_closed.get() {
                cx.vm.add_external_bytes(bytes.len());
                Arc::make_mut(&mut decoder.file.borrow_mut()).extend(bytes);
                decoder.look(cx, values[0]);
            }
            !decoder.is_closed.get()
        };
        collect::forward(cx, data, vec![object], take, |cx, values, result| {
            let Some(decoder) = cx.state_of::<Decoder>(values[0]) else { return };
            if decoder.is_closed.get() {
                return;
            }
            match result {
                Ok(_) => decoder.end(cx, values[0]),
                Err(_) => decoder.fail(cx, "EncodingError", "The file could not be read"),
            }
        })?;
    } else {
        decoder.end(cx, object);
    }
    Ok(object)
}

impl Decoder {
    /// Goes on with a file that is there to its end.
    fn end(self: &Rc<Self>, cx: &mut Cx, object: Value) {
        self.is_whole.set(true);
        self.look(cx, object);
        // If it is damaged, that has an answer already.
        resolve(cx, self.completed, Value::Undefined);
    }

    /// Finds out what there is, as there is more of the file.
    fn look(self: &Rc<Self>, cx: &mut Cx, object: Value) {
        let file = self.file.borrow().clone();
        let known = self.contents.get();
        // Only these do not say at their start how many frames they have.
        let can_grow = file.starts_with(b"GIF8") || file.starts_with(b"RIFF");
        if known.is_none() || can_grow {
            self.contents.set(Contents::of(&file).or(known));
        }
        drop(file);
        if self.contents.get().is_some() {
            resolve(cx, self.ready, Value::Undefined);
        } else if self.is_whole.get() {
            return self.fail(cx, "EncodingError", "The file is damaged");
        }
        self.go_on(cx, object);
    }

    /// Starts on the next frame, if it can be there.
    fn go_on(self: &Rc<Self>, cx: &mut Cx, object: Value) {
        let (Some(contents), false) = (self.contents.get(), self.is_busy.get()) else { return };
        let is_whole = self.is_whole.get();
        let index = loop {
            let Some(index) = self.wanted.borrow().front().copied() else { return };
            if index < contents.frames {
                break index;
            }
            if !is_whole {
                return;
            }
            let promise = self.next_promise();
            let error = cx.vm.new_error_named("RangeError", "There is no such frame").into();
            reject(cx, promise, error);
        };
        let file = self.file.borrow().clone();
        let is_early = !is_whole && !contents.is_animated && !file.starts_with(b"GIF8");
        if is_early || self.tried.get() == file.len() && !is_whole {
            return;
        }
        self.is_busy.set(true);
        let (decoder, age, length) = (self.clone(), self.age.get(), file.len());
        let mut reader = self.reader.take();
        let work = move || {
            let shown = read(&mut reader, &file, contents, index);
            (reader, shown)
        };
        jobs::start(cx, vec![object], work, move |cx, values, done| {
            if decoder.age.get() != age {
                return;
            }
            decoder.is_busy.set(false);
            let (reader, shown) = done.unwrap_or_default();
            *decoder.reader.borrow_mut() = reader;
            match shown {
                Some(shown) => {
                    let promise = decoder.next_promise();
                    cx.hold(&[promise]);
                    if let Ok(result) = result(cx, shown) {
                        resolve(cx, promise, result);
                    }
                }
                None if is_whole => return decoder.fail(cx, "EncodingError", "The file is damaged"),
                None => decoder.tried.set(length),
            }
            decoder.go_on(cx, values[0]);
        });
    }

    fn next_promise(&self) -> Value {
        self.wanted.borrow_mut().pop_front();
        self.promises.remove(0).1
    }

    /// Forgets all that was to be decoded.
    fn stop(&self, cx: &mut Cx, error: Value) {
        cx.hold(&[error]);
        self.age.set(self.age.get() + 1);
        self.is_busy.set(false);
        self.reader.take();
        self.wanted.borrow_mut().clear();
        let promises = self.promises.take();
        promises.iter().for_each(|(_, promise)| cx.hold(&[*promise]));
        promises.into_iter().for_each(|(_, promise)| reject(cx, promise, error));
    }

    fn abort(&self, cx: &mut Cx) {
        let error = cx.new_exception("AbortError", "The decoder was stopped");
        self.stop(cx, error);
    }

    /// <https://w3c.github.io/webcodecs/#close-imagedecoder>
    fn fail(&self, cx: &mut Cx, name: &str, message: &str) {
        if self.is_closed.replace(true) {
            return;
        }
        let error = cx.new_exception(name, message);
        self.stop(cx, error);
        self.kind.borrow_mut().clear();
        *self.file.borrow_mut() = Arc::default();
        reject(cx, self.completed, error);
        reject(cx, self.ready, error);
        if self.is_known && !self.is_whole.get() {
            let canceled = cancel(cx, self.stream, error);
            set_handled(cx, canceled);
        }
    }
}

/// An `ImageDecodeResult`.
fn result(cx: &mut Cx, (picture, times): Shown) -> JsResult {
    let micros = |time: Duration| time.as_micros() as i64;
    let start = times.as_ref().map_or(0, |times| micros(times.start));
    let length = times.map(|times| micros(times.end - times.start) as u64);
    let image = Frame::of_drawn(picture, start, length).object(cx)?;
    cx.hold(&[image]);
    let result = cx.vm.new_object();
    cx.put(result, "image", image);
    cx.put(result, "complete", true.into());
    Ok(result.into())
}

fn decode(cx: &mut Cx) -> JsResult {
    let decoder = cx.state::<Decoder>()?;
    let options = cx.dict(0)?;
    cx.member_bool(options, "completeFramesOnly")?;
    let index = cx.member(options, "frameIndex")?.map(|it| ulong(cx, it)).transpose()?.unwrap_or(0);
    if decoder.is_closed.get() {
        return cx.throw("InvalidStateError", "The decoder is closed");
    }
    if !decoder.is_known {
        return cx.throw("NotSupportedError", "There is no decoder for this type");
    }
    if !decoder.is_selected.get() {
        return cx.throw("InvalidStateError", "No track is selected");
    }
    let promise = new_promise(cx);
    cx.hold(&[promise]);
    decoder.promises.push(&cx.world, "decode", promise);
    decoder.wanted.borrow_mut().push_back(index);
    decoder.go_on(cx, cx.this);
    Ok(promise)
}

/// The tracks of a decoder, or one of them.
struct Tracks(Value);

impl State for Tracks {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

struct Track(Value);

impl State for Track {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

fn of_list(cx: &mut Cx) -> JsResult<(Value, Rc<Decoder>)> {
    let object = cx.state::<Tracks>()?.0;
    match cx.state_of::<Decoder>(object) {
        Some(decoder) => Ok((object, decoder)),
        None => cx.type_error("There is no decoder"),
    }
}

fn of_track(cx: &mut Cx) -> JsResult<Rc<Decoder>> {
    let object = cx.state::<Track>()?.0;
    match cx.state_of::<Decoder>(object) {
        Some(decoder) => Ok(decoder),
        None => cx.type_error("There is no decoder"),
    }
}

fn count(cx: &mut Cx) -> JsResult<usize> {
    let (_, decoder) = of_list(cx)?;
    Ok(usize::from(decoder.contents.get().is_some() && !decoder.is_closed.get()))
}

fn item(cx: &mut Cx, index: usize) -> JsResult {
    if index >= count(cx)? {
        return Ok(Value::Null);
    }
    let (object, _) = of_list(cx)?;
    cx.cached("track", |cx| cx.create("ImageTrack", Track(object)))
}

fn contents(cx: &mut Cx) -> JsResult<Contents> {
    let contents = of_track(cx)?.contents.get();
    Ok(contents.unwrap_or(Contents { frames: 0, repeats: Some(0), is_animated: false }))
}

pub const TRACK: Interface = interface("ImageTrack").with_dedicated_workers().secure().members(&[
    Get("animated", |cx| Ok(contents(cx)?.is_animated.into())),
    Get("frameCount", |cx| Ok(contents(cx)?.frames.into())),
    Get("repetitionCount", |cx| Ok(contents(cx)?.repeats.map_or(f64::INFINITY, f64::from).into())),
    Attr(
        "selected",
        |cx| Ok(of_track(cx)?.is_selected.get().into()),
        |cx| {
            let decoder = of_track(cx)?;
            let is_selected = cx.bool(0);
            if !decoder.is_closed.get() && decoder.is_selected.replace(is_selected) != is_selected {
                decoder.abort(cx);
            }
            Ok(Value::Undefined)
        },
    ),
]);

pub const TRACK_LIST: Interface = interface("ImageTrackList")
    .with_dedicated_workers()
    .secure()
    .class(|| Rc::new(Items { count, item }))
    .members(&[
        ArrayLike,
        Get("ready", |cx| Ok(of_list(cx)?.1.ready)),
        Get("length", |cx| Ok((count(cx)? as f64).into())),
        Get("selectedIndex", |cx| {
            let is_there = count(cx)? > 0 && of_list(cx)?.1.is_selected.get();
            Ok(if is_there { 0.0 } else { -1.0 }.into())
        }),
        Get("selectedTrack", |cx| {
            let is_selected = of_list(cx)?.1.is_selected.get();
            if is_selected { item(cx, 0) } else { Ok(Value::Null) }
        }),
    ]);

pub const IMAGE_DECODER: Interface =
    interface("ImageDecoder").with_dedicated_workers().secure().constructor(1, construct).members(&[
        Get("type", |cx| {
            let kind = cx.state::<Decoder>()?.kind.borrow().clone();
            cx.new_string(&kind)
        }),
        Get("complete", |cx| Ok(cx.state::<Decoder>()?.is_whole.get().into())),
        Get("completed", |cx| Ok(cx.state::<Decoder>()?.completed)),
        Get("tracks", |cx| {
            let object = cx.this;
            cx.cached("tracks", |cx| cx.create("ImageTrackList", Tracks(object)))
        }),
        Async("decode", 0, decode),
        Method("reset", 0, |cx| {
            cx.state::<Decoder>()?.abort(cx);
            Ok(Value::Undefined)
        }),
        Method("close", 0, |cx| {
            cx.state::<Decoder>()?.fail(cx, "AbortError", "The decoder is closed");
            Ok(Value::Undefined)
        }),
        Static("isTypeSupported", 1, |cx| {
            let answer = |cx: &mut Cx| {
                let kind = cx.string(0)?;
                let kind = check_kind(cx, kind)?;
                cx.resolved(is_supported(&kind).into())
            };
            let answer = answer(cx);
            promise_for(cx.vm, answer)
        }),
    ]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_are_no_pictures_to_decode() {
        assert!(is_supported("image/png") && is_supported("IMAGE/GIF"));
        assert!(!is_supported("image/svg+xml") && !is_supported("junk/type") && !is_supported("image/avif"));
    }
}
