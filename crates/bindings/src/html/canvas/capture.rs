//! Pictures of a canvas as they change, for calls:
//! <https://w3c.github.io/mediacapture-fromelement/#html-canvas-element-media-capture-extensions>

use super::{Backing, backing_of, kept};
use crate::capture::{stream, track};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_css::color_space::Space;
use spook_js::{JsResult, Value};
use spook_media::{Feeder, Live, LiveSource, Picture};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A track that wants pictures of a canvas.
struct Eye {
    feeder: Arc<Feeder>,
    /// The least time between two, or nothing if only scripts ask for them.
    pause: Option<Duration>,
    next: Option<Instant>,
    /// Whether something was drawn that it did not see.
    is_behind: bool,
    is_asked: Arc<AtomicBool>,
    /// Whether it looks again by itself.
    is_timed: bool,
}

impl Eye {
    fn wants(&self) -> bool {
        self.is_asked.load(Ordering::Relaxed) || (self.is_behind && self.pause.is_some())
    }
}

/// Who wants pictures of one canvas, which may be drawn on another thread.
#[derive(Default)]
pub struct Watch {
    eyes: Mutex<Vec<Eye>>,
    was_drawn: AtomicBool,
    /// Whether a task for it is queued.
    is_queued: AtomicBool,
}

impl Watch {
    fn lock(&self) -> MutexGuard<'_, Vec<Eye>> {
        self.eyes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Something was drawn. What a script draws at once is one picture.
    pub fn changed(&self, cx: &Cx, backing: &Backing) {
        self.was_drawn.store(true, Ordering::Relaxed);
        let mut eyes = self.lock();
        if !eyes.is_empty() {
            eyes.iter_mut().for_each(|eye| eye.is_behind = true);
            drop(eyes);
            self.queue(cx, backing);
        }
    }

    fn queue(&self, cx: &Cx, backing: &Backing) {
        if !self.is_queued.swap(true, Ordering::Relaxed) {
            let backing = backing.clone();
            cx.queue(Vec::new(), move |cx, _| look(cx, &backing));
        }
    }
}

/// Gives a picture to all that want one now.
fn look(cx: &mut Cx, backing: &Backing) {
    let watch = &backing.watch;
    watch.is_queued.store(false, Ordering::Relaxed);
    // Nobody may see what came from other origins.
    let picture = backing.surface().picture().filter(|_| backing.is_clean());
    let Some(picture) = picture else { return };
    let now = Instant::now();
    let (mut due, mut wait) = (Vec::new(), None::<Duration>);
    let mut eyes = watch.lock();
    eyes.retain(|eye| eye.feeder.is_wanted());
    for eye in eyes.iter_mut().filter(|eye| eye.wants()) {
        let left = eye.next.map_or(Duration::ZERO, |next| next.saturating_duration_since(now));
        if left.is_zero() || eye.is_asked.load(Ordering::Relaxed) {
            eye.next = eye.pause.map(|pause| now + pause);
            (eye.is_behind, eye.is_timed) = (false, false);
            eye.is_asked.store(false, Ordering::Relaxed);
            due.push(eye.feeder.clone());
        } else if !eye.is_timed {
            eye.is_timed = true;
            wait = Some(wait.map_or(left, |wait| wait.min(left)));
        }
    }
    drop(eyes);
    if !due.is_empty() {
        let picture = picture.in_space(Space::Srgb);
        let [width, height] = picture.size().map(|side| side as usize);
        // What is not opaque is on black.
        let live = Live::Picture(Arc::new(Picture::from_rgba(width, height, picture.bytes())));
        due.iter().for_each(|feeder| _ = feeder.give(&live));
    }
    if let Some(wait) = wait {
        let backing = backing.clone();
        let again = cx.vm.new_function_from("", 0, move |vm, _| {
            if let Some(world) = world_of(vm) {
                // Those with a longer wait start over.
                backing.watch.lock().iter_mut().for_each(|eye| eye.is_timed = false);
                look(&mut Cx::new(vm, &world), &backing);
            }
            Ok(Value::Undefined)
        });
        crate::html::timers::start(cx, again.into(), Vec::new(), wait.as_secs_f64() * 1000.0, false);
    }
}

/// What a canvas without a context keeps until it has one.
struct Early(Arc<Watch>);

impl State for Early {}

/// Who wanted pictures of an element before anything could be drawn on it.
pub fn early(cx: &Cx, canvas: Value) -> Arc<Watch> {
    let early = kept(cx, canvas, "watch").and_then(|early| cx.state_of::<Early>(early));
    early.map(|early| early.0.clone()).unwrap_or_default()
}

fn watch_of(cx: &mut Cx) -> JsResult<Arc<Watch>> {
    if let Some(backing) = backing_of(cx, cx.this) {
        return Ok(backing.watch);
    }
    let watch = early(cx, cx.this);
    if kept(cx, cx.this, "watch").is_none() {
        let early = cx.create("OffscreenCanvas", Early(watch.clone()))?;
        cx.set_cached("watch", early);
    }
    Ok(watch)
}

/// `canvas.captureStream()`
pub fn capture_stream(cx: &mut Cx) -> JsResult {
    cx.this_node()?;
    let rate = if cx.arg(0).is_undefined() { None } else { Some(cx.double(0)?) };
    if rate.is_some_and(|rate| rate < 0.0) {
        return cx.throw("NotSupportedError", "The rate is less than nothing");
    }
    let backing = backing_of(cx, cx.this);
    if backing.as_ref().is_some_and(|backing| !backing.is_clean()) {
        return cx.throw("SecurityError", "The canvas shows data of other origins");
    }
    let (canvas, watch, source) = (cx.this, watch_of(cx)?, LiveSource::new());
    let is_asked = Arc::new(AtomicBool::new(true));
    let pause = match rate {
        None => Some(Duration::ZERO),
        Some(0.0) => None,
        Some(rate) => Some(Duration::try_from_secs_f64(1.0 / rate).unwrap_or(Duration::MAX / 4)),
    };
    watch.lock().push(Eye {
        feeder: Arc::new(source.feeder()),
        pause,
        next: None,
        is_behind: false,
        is_asked: is_asked.clone(),
        is_timed: false,
    });
    if let Some(backing) = &backing
        && watch.was_drawn.load(Ordering::Relaxed)
    {
        watch.queue(cx, backing);
    }
    let track = track::make_of_canvas(cx, source, is_asked)?;
    cx.hold(&[track]);
    cx.set_cached_in(track, "canvas", canvas);
    stream::make(cx, track.as_object().into_iter().collect())
}

fn request_frame(cx: &mut Cx) -> JsResult {
    let asks = cx.state::<track::Track>()?.asks.clone();
    let canvas = cx.cached("canvas", |_| Ok(Value::Null))?;
    if let Some(asks) = asks {
        asks.store(true, Ordering::Relaxed);
        if let Some(backing) = backing_of(cx, canvas) {
            backing.watch.queue(cx, &backing);
        }
    }
    Ok(Value::Undefined)
}

pub const CANVAS_TRACK: Interface =
    interface("CanvasCaptureMediaStreamTrack").extends("MediaStreamTrack").members(&[
        Get("canvas", |cx| cx.cached("canvas", |_| Ok(Value::Null))),
        Method("requestFrame", 0, request_frame),
    ]);
