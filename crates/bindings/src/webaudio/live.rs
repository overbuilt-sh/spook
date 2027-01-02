//! Contexts that are heard: <https://webaudio.github.io/web-audio-api/#AudioContext>

use super::engine::{Engine, Goal};
use super::nodes::{self, kinds};
use super::offline::QUANTUM;
use super::worklet::Stages;
use super::{
    CLOSED, Context, Driver, RUNNING, SUSPENDED, answer_requests, check, check_window, float_option, later,
    open, set_state, size_hint, tell_ended, tracks,
};
use crate::html::media;
use crate::post::Rest;
use crate::streams;
use crate::webidl::Member::{Async, Get, Method};
use crate::webidl::{Cx, Interface, interface};
use crate::window::Window;
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_media::{RATE, Sound};
use spook_webaudio::{Graph, Shared};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

const INTERRUPTED: &str = "interrupted";

/// How far ahead contexts render, in seconds, by how quickly pages want to hear
/// what they do.
const INTERACTIVE: f64 = 0.02;
const BALANCED: f64 = 0.05;
const PLAYBACK: f64 = 0.2;

/// How many contexts a page can have open. Each may have a thread.
const MOST_CONTEXTS: usize = 100;

pub struct Live {
    engine: Arc<Engine>,
    sound: Sound,
    /// Whether the sound card was asked to play this.
    is_joined: Cell<bool>,
    /// Whether scripts want it to run.
    is_wanted: Cell<bool>,
    /// Whether it would run if its frame was not hidden.
    is_interrupted: Cell<bool>,
    /// The promises of `resume()` that wait for the user to do something.
    waiting: RefCell<Vec<Value>>,
}

impl Live {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.waiting.borrow().iter().for_each(|promise| tracer.value(*promise));
    }

    /// Something may be heard now that was not before.
    pub fn wake(&self) {
        self.engine.kick();
    }

    pub fn catch_up(&self, graph: &mut Graph) {
        self.engine.catch_up(graph);
    }

    pub fn is_idle(&self) -> bool {
        self.engine.is_idle()
    }

    /// Tells the frame of the context to any thread.
    pub fn clock(&self) -> impl Fn() -> u64 + Send + Sync + use<> {
        let engine = self.engine.clone();
        move || engine.frame()
    }

    pub fn is_running(&self) -> bool {
        self.engine.is_running()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.engine.set_goal(Goal::Closed);
    }
}

/// The contexts of a page that can be heard.
#[derive(Default)]
pub struct Contexts {
    all: RefCell<Vec<(u64, Weak<Context>)>>,
    last: Cell<u64>,
    pub(super) stages: Stages,
}

impl Contexts {
    fn all(&self) -> Vec<Rc<Context>> {
        self.all.borrow().iter().filter_map(|(_, context)| context.upgrade()).collect()
    }

    /// Keeps those that are heard or will be, although no script can reach them.
    pub fn trace(&self, tracer: &mut Tracer) {
        for context in self.all() {
            if let Some(live) = context.live()
                && live.is_wanted.get()
                && (live.engine.has_plans() || !live.waiting.borrow().is_empty())
            {
                tracer.value(context.object.get());
            }
        }
    }

    pub fn rest(&self) -> Rest {
        let all = self.all();
        all.iter().filter_map(|context| Some(context.live()?.engine.rest())).min().unwrap_or(Rest::Forever)
    }

    /// Forgets the nodes of worklets that are gone.
    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.stages.collected(is_live);
    }

    /// Ends those of a window, or all.
    pub fn close(&self, window: Option<&Rc<Window>>) {
        for context in self.all() {
            let is_meant = window
                .is_none_or(|window| context.window.upgrade().is_none_or(|own| Rc::ptr_eq(&own, window)));
            if let Some(live) = context.live().filter(|_| is_meant) {
                context.is_closed.set(true);
                live.is_wanted.set(false);
                live.waiting.take();
                context.sources.take();
                context.scripts.take();
                context.ties.take();
                move_to(&context, live, Goal::Closed);
            }
        }
        self.all
            .borrow_mut()
            .retain(|(_, context)| context.upgrade().is_some_and(|context| !context.is_closed.get()));
    }

    /// Whether the frame of any may have to be looked at before the next picture.
    pub fn may_be_hidden(&self, world: &World) -> bool {
        let is_open = |context: &Rc<Context>| {
            context.live().is_some_and(|live| live.is_wanted.get()) && !may_play_hidden(world, context)
        };
        self.all().iter().any(is_open)
    }
}

/// Whether the sound may go on in frames that nobody can see.
fn may_play_hidden(world: &World, context: &Context) -> bool {
    context.window.upgrade().is_none_or(|window| media::may_play_hidden(world, window.document.get()))
}

fn is_hidden(world: &World, context: &Context) -> bool {
    let window = context.window.upgrade();
    !may_play_hidden(world, context) && window.is_some_and(|window| media::is_in_hidden_frame(world, &window))
}

/// <https://webaudio.github.io/web-audio-api/#allowed-to-start>
fn may_start(world: &World, context: &Context) -> bool {
    let window = context.window.upgrade();
    world.embedder.may_start_sound() || window.is_some_and(|window| window.user.has_been_active())
}

/// Starts or stops the thread, and has the sound card listen or not.
fn move_to(context: &Context, live: &Live, goal: Goal) {
    live.engine.set_goal(goal);
    if goal == Goal::Closed {
        context.worklet.close();
    }
    // Those whose sound this takes go on without it, or have it again.
    let elements: Vec<_> = context.elements.borrow().iter().filter_map(Weak::upgrade).collect();
    elements.iter().for_each(|media| media.follow_route());
    join(context, live);
}

fn join(context: &Context, live: &Live) {
    let wants_card = live.engine.wants_card();
    if live.is_joined.replace(wants_card) != wants_card {
        let window = context.window.upgrade();
        let is_heard = window.is_some_and(|window| window.view.play_sound(&live.sound, wants_card));
        live.engine.set_card(wants_card && is_heard);
    }
}

/// Has it run, unless its frame is hidden. Those that waited for this hear of it.
fn run(cx: &mut Cx, context: &Rc<Context>, live: &Live) {
    if context.is_closed.get() {
        return;
    }
    if is_hidden(&cx.world, context) {
        live.is_interrupted.set(true);
        move_to(context, live, Goal::Suspended);
        return set_state(cx, context, INTERRUPTED);
    }
    live.is_interrupted.set(false);
    move_to(context, live, Goal::Running);
    set_state(cx, context, RUNNING);
    let waiting = live.waiting.take();
    cx.hold(&waiting);
    waiting.into_iter().for_each(|promise| streams::resolve(cx, promise, Value::Undefined));
}

/// Sees to what the thread has to tell.
fn look(cx: &mut Cx, context: &Rc<Context>) {
    let Some(live) = context.live() else { return };
    live.engine.heed();
    join(context, live);
    tell_ended(cx, context);
    if context.state.get() == RUNNING {
        answer_requests(cx, context);
    }
}

/// The user did something, so sound may start now.
pub fn activated(cx: &Cx) {
    for context in cx.world.audio.all() {
        let is_waiting = context.live().is_some_and(|live| live.is_wanted.get())
            && context.state.get() == SUSPENDED
            && may_start(&cx.world, &context);
        if is_waiting {
            later(cx, &context, &[], |cx, context, _| {
                if let Some(live) = context.live().filter(|live| live.is_wanted.get()) {
                    run(cx, &context, live);
                }
            });
        }
    }
}

/// Interrupts contexts in frames that are hidden now, and has them go on when
/// those are shown again:
/// <https://webaudio.github.io/web-audio-api/#context-interruptions>
pub fn look_at_frames(cx: &mut Cx) {
    for context in cx.world.audio.all() {
        let Some(live) = context.live().filter(|live| live.is_wanted.get()) else { continue };
        let is_running = context.state.get() == RUNNING;
        if (is_running || live.is_interrupted.get())
            && is_hidden(&cx.world, &context) != live.is_interrupted.get()
        {
            run(cx, &context, live);
        }
    }
}

/// How far ahead a page wants a context to render.
fn latency_hint(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<f64> {
    let Some(hint) = cx.member(options, "latencyHint")? else { return Ok(INTERACTIVE) };
    if matches!(hint, Value::String(_)) {
        return match cx.text(hint)?.as_str() {
            "interactive" => Ok(INTERACTIVE),
            "balanced" => Ok(BALANCED),
            "playback" => Ok(PLAYBACK),
            _ => cx.type_error("There is no such latencyHint"),
        };
    }
    Ok(cx.finite(hint)?.clamp(INTERACTIVE, PLAYBACK))
}

fn construct(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let latency = latency_hint(cx, options)?;
    let quantum = size_hint(cx, options)?.unwrap_or(QUANTUM);
    let rate = float_option(cx, options, "sampleRate", RATE as f32)?;
    check_window(cx)?;
    if cx.world.audio.all().iter().filter(|context| !context.is_closed.get()).count() >= MOST_CONTEXTS {
        return cx.throw("NotSupportedError", "The page has too many contexts already");
    }
    let graph = check(cx, Graph::new(rate, quantum, 2, false))?;
    let id = cx.world.audio.last.get() + 1;
    cx.world.audio.last.set(id);
    let post = cx.world.post.clone();
    let tell = move || {
        post.send(move |world, _| {
            let known = world.audio.all.borrow().iter().find(|(known, _)| *known == id).cloned();
            if let Some(context) = known.and_then(|(_, context)| context.upgrade())
                && let Some(window) = context.window.upgrade()
            {
                world.queue_for(Some(&window), vec![context.object.get()], |cx, values| {
                    if let Some(context) = cx.state_of::<Context>(values[0]) {
                        look(cx, &context);
                    }
                });
            }
        });
    };
    let object = Context::create(cx, graph, |shared: &Arc<Shared>| {
        let engine = Engine::new(shared.clone(), latency, tell);
        Driver::Live(Live {
            sound: Sound::new(engine.clone()),
            engine,
            is_joined: Cell::new(false),
            is_wanted: Cell::new(true),
            is_interrupted: Cell::new(false),
            waiting: RefCell::default(),
        })
    })?;
    if let Some(context) = cx.state_of::<Context>(object) {
        let mut all = cx.world.audio.all.borrow_mut();
        all.retain(|(_, context)| context.strong_count() > 0);
        all.push((id, Rc::downgrade(&context)));
        drop(all);
        if may_start(&cx.world, &context) {
            // Whatever scripts want by then is in tasks of its own after this.
            later(cx, &context, &[], |cx, context, _| {
                if let Some(live) = context.live()
                    && context.state.get() == SUSPENDED
                {
                    run(cx, &context, live);
                }
            });
        }
    }
    Ok(object)
}

/// The context that a method is called on, which has to be open and heard.
fn playing_context(cx: &mut Cx) -> JsResult<Rc<Context>> {
    let context = open(cx)?;
    if context.live().is_some() { Ok(context) } else { cx.type_error("Illegal invocation") }
}

/// <https://webaudio.github.io/web-audio-api/#dom-audiocontext-resume>
fn resume(cx: &mut Cx) -> JsResult {
    let context = playing_context(cx)?;
    let Some(live) = context.live() else { return Ok(Value::Undefined) };
    live.is_wanted.set(true);
    if is_hidden(&cx.world, &context) {
        if may_start(&cx.world, &context) {
            later(cx, &context, &[], |cx, context, _| {
                if let Some(live) = context.live().filter(|live| live.is_wanted.get()) {
                    run(cx, &context, live);
                }
            });
        }
        return cx.throw("InvalidStateError", "The frame of this document is hidden");
    }
    let promise = streams::new_promise(cx);
    if !may_start(&cx.world, &context) {
        live.waiting.borrow_mut().push(promise);
        return Ok(promise);
    }
    later(cx, &context, &[promise], |cx, context, values| {
        if let Some(live) = context.live() {
            run(cx, &context, live);
        }
        streams::resolve(cx, values[0], Value::Undefined);
    });
    Ok(promise)
}

/// <https://webaudio.github.io/web-audio-api/#dom-audiocontext-suspend>
fn suspend(cx: &mut Cx) -> JsResult {
    let context = playing_context(cx)?;
    let Some(live) = context.live() else { return Ok(Value::Undefined) };
    live.is_wanted.set(false);
    let promise = streams::new_promise(cx);
    later(cx, &context, &[promise], |cx, context, values| {
        if let Some(live) = context.live().filter(|_| !context.is_closed.get()) {
            live.is_interrupted.set(false);
            move_to(&context, live, Goal::Suspended);
            set_state(cx, &context, SUSPENDED);
        }
        streams::resolve(cx, values[0], Value::Undefined);
    });
    Ok(promise)
}

/// <https://webaudio.github.io/web-audio-api/#dom-audiocontext-close>
fn close(cx: &mut Cx) -> JsResult {
    let context = playing_context(cx)?;
    let Some(live) = context.live() else { return Ok(Value::Undefined) };
    context.is_closed.set(true);
    live.is_wanted.set(false);
    let promise = streams::new_promise(cx);
    later(cx, &context, &[promise], |cx, context, values| {
        let Some(live) = context.live() else { return };
        move_to(&context, live, Goal::Closed);
        context.sources.take();
        context.scripts.take();
        context.ties.take();
        let waiting = live.waiting.take();
        cx.hold(&waiting);
        set_state(cx, &context, CLOSED);
        for promise in waiting {
            let error = cx.new_exception("InvalidStateError", "The context was closed");
            streams::reject(cx, promise, error);
        }
        streams::resolve(cx, values[0], Value::Undefined);
    });
    Ok(promise)
}

/// <https://webaudio.github.io/web-audio-api/#dom-audiocontext-getoutputtimestamp>
fn output_timestamp(cx: &mut Cx) -> JsResult {
    let context = cx.state::<Context>()?;
    let output = context.live().and_then(|live| live.engine.output());
    let (heard, now) = match (output, context.window.upgrade()) {
        (Some((heard, at)), Some(window)) => (heard, window.timeline.time_of(at)),
        _ => (0.0, 0.0),
    };
    let stamp = cx.vm.new_object();
    cx.put(stamp, "contextTime", heard.into());
    cx.put(stamp, "performanceTime", now.into());
    Ok(stamp.into())
}

pub const AUDIO_CONTEXT: Interface =
    interface("AudioContext").extends("BaseAudioContext").constructor(0, construct).members(&[
        Get("baseLatency", |cx| {
            let context = cx.state::<Context>()?;
            Ok(context.live().map_or(0.0, |live| live.engine.base_latency()).into())
        }),
        Get("outputLatency", |cx| {
            let context = cx.state::<Context>()?;
            Ok(context.live().map_or(0.0, |live| live.engine.output_latency()).into())
        }),
        Method("getOutputTimestamp", 0, output_timestamp),
        Method("createMediaElementSource", 1, |cx| nodes::create(cx, kinds::element_source)),
        Method("createMediaStreamDestination", 0, |cx| nodes::create(cx, tracks::stream_destination)),
        Method("createMediaStreamSource", 1, |cx| nodes::create(cx, tracks::stream_source)),
        Async("resume", 0, resume),
        Async("suspend", 0, suspend),
        Async("close", 0, close),
    ]);
