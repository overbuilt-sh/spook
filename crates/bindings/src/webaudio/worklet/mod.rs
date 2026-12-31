//! Scripts that make sound: <https://webaudio.github.io/web-audio-api/#AudioWorklet>
//!
//! Each context that wants one has a thread with a runtime of its own, as
//! workers do. It sleeps unless there is a quantum to make or a message to read.
//! Whoever renders asks it for each quantum by its post box and waits without
//! the graph, so a script that takes long, or never ends, keeps nobody else
//! waiting. Closing the context or its document stops the script.

mod node;
mod scope;

pub use node::{PARAM_MAP, WORKLET_NODE};
pub use scope::{GLOBAL, PROCESSOR, SCOPE, Scope};

use super::Context;
use crate::embedder::Credentials;
use crate::html::error::{self, Report};
use crate::html::messaging::{self, End, pipe};
use crate::jobs;
use crate::post::{Post, lock};
use crate::streams;
use crate::webidl::Member::{Async, Get};
use crate::webidl::{Cx, Interface, State, interface};
use crate::workers;
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_webaudio::Traits;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What a processor says about one of its parameters:
/// <https://webaudio.github.io/web-audio-api/#AudioParamDescriptor>
#[derive(Clone, Debug)]
struct Descriptor {
    name: String,
    traits: Traits,
}

/// What the thread of a page and that of a worklet share.
struct Commons {
    /// The names of the processors that there are, with their parameters.
    names: Mutex<HashMap<String, Vec<Descriptor>>>,
    /// Tells the frame of the context.
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
    rate: f32,
    quantum: usize,
}

#[derive(Clone)]
struct Thread {
    post: Arc<Post>,
    commons: Arc<Commons>,
}

/// The node of a processor.
struct Actor {
    object: Value,
    /// Whether the script is called.
    is_playing: Arc<AtomicBool>,
}

/// What a context knows about its worklet.
#[derive(Default)]
pub struct Stage {
    thread: RefCell<Option<Thread>>,
    /// The port for the global object, until there is one.
    end: Cell<Option<End>>,
    actors: RefCell<HashMap<u64, Actor>>,
    is_closed: Cell<bool>,
}

impl Stage {
    /// Keeps the nodes whose scripts may still have something to tell.
    pub fn trace(&self, tracer: &mut Tracer) {
        let actors = self.actors.borrow();
        let playing = actors.values().filter(|actor| actor.is_playing.load(Ordering::Relaxed));
        playing.for_each(|actor| tracer.value(actor.object));
    }

    fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.actors.borrow_mut().retain(|_, actor| actor.object.as_object().is_some_and(is_live));
    }

    /// Ends the thread, and the script that runs there.
    pub fn close(&self) {
        self.is_closed.set(true);
        self.end.take();
        self.actors.take();
        let thread = self.thread.take();
        if let Some(thread) = thread {
            thread.post.stop();
        }
    }

    fn descriptors(&self, name: &str) -> Option<Vec<Descriptor>> {
        let thread = self.thread.borrow();
        lock(&thread.as_ref()?.commons.names).get(name).cloned()
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.close();
    }
}

/// The contexts of a page that have a worklet.
#[derive(Default)]
pub struct Stages(RefCell<Vec<std::rc::Weak<Context>>>);

impl Stages {
    fn all(&self) -> Vec<Rc<Context>> {
        self.0.borrow().iter().filter_map(std::rc::Weak::upgrade).collect()
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.0.borrow_mut().retain(|context| context.strong_count() > 0);
        self.all().iter().for_each(|context| context.worklet.collected(is_live));
    }
}

/// Starts the thread of a context, unless it is there. There is none if the page
/// has too many.
fn thread(cx: &mut Cx, context: &Rc<Context>) -> Option<Thread> {
    let stage = &context.worklet;
    if let Some(thread) = &*stage.thread.borrow() {
        return Some(thread.clone());
    }
    let window = context.window.upgrade()?;
    let clock: Box<dyn Fn() -> u64 + Send + Sync> = match context.live() {
        Some(live) => Box::new(live.clock()),
        None => {
            let shared = context.shared.clone();
            Box::new(move || shared.lock().frame())
        }
    };
    let (rate, quantum) = (context.rate, context.graph().quantum());
    let commons = Arc::new(Commons { names: Mutex::default(), clock, rate, quantum });
    let (parent, end, own) = (cx.world.post.clone(), stage.end.take(), commons.clone());
    let post = workers::launch_worklet(cx, &window, move |cx| scope::open(cx, own, parent, end))?;
    let thread = Thread { post, commons };
    *stage.thread.borrow_mut() = Some(thread.clone());
    cx.world.audio.stages.0.borrow_mut().push(Rc::downgrade(context));
    Some(thread)
}

/// A processor threw something, so its node is silent from now on.
fn failed(world: &World, id: u64, report: Report) {
    let node = world.audio.stages.all().into_iter().find_map(|context| {
        let actors = context.worklet.actors.borrow();
        actors.get(&id).map(|actor| (context.window.upgrade(), actor.object))
    });
    if let Some((Some(window), object)) = node {
        world.queue_for(Some(&window), vec![object], move |cx, values| {
            error::fire(cx, values[0], "processorerror", &report);
        });
    }
}

/// Why a module did not run.
struct Failure {
    name: &'static str,
    message: String,
}

/// Tells the page what came of a module. Without an answer the thread is gone.
struct Answer(Option<Box<dyn FnOnce(Option<Failure>) + Send>>);

impl Answer {
    fn give(mut self, failure: Option<Failure>) {
        if let Some(tell) = self.0.take() {
            tell(failure);
        }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(tell) = self.0.take() {
            let message = "The worklet ended before the module ran".to_owned();
            tell(Some(Failure { name: "AbortError", message }));
        }
    }
}

struct Worklet {
    context: Rc<Context>,
    port: Value,
}

impl State for Worklet {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.context.object.get());
        tracer.value(self.port);
    }
}

/// `context.audioWorklet`
pub fn of_context(cx: &mut Cx) -> JsResult {
    let context = cx.state::<Context>()?;
    cx.cached("audioWorklet", |cx| {
        let [own, end] = pipe(&cx.world.commons);
        let port = messaging::open(cx, own)?;
        cx.hold(&[port]);
        if !context.worklet.is_closed.get() {
            context.worklet.end.set(Some(end));
        }
        cx.create("AudioWorklet", Worklet { context, port })
    })
}

/// <https://html.spec.whatwg.org/multipage/worklets.html#dom-worklet-addmodule>
fn add_module(cx: &mut Cx) -> JsResult {
    let context = cx.state::<Worklet>()?.context.clone();
    let address = cx.string(0)?;
    let options = cx.dict(1)?;
    let credentials = match cx.member_string(options, "credentials")?.as_deref() {
        None | Some("same-origin") => Credentials::SameOrigin,
        Some("omit") => Credentials::Omit,
        Some("include") => Credentials::Include,
        Some(_) => return cx.type_error("There are no such credentials"),
    };
    if context.is_gone() || context.worklet.is_closed.get() {
        return cx.throw("InvalidStateError", "The context is closed");
    }
    let document = cx.window().document.get();
    let Some(url) = cx.world.resolve_utf8(document, &address) else {
        return cx.throw("SyntaxError", &format!("'{address}' is not a valid address"));
    };
    let Some(thread) = thread(cx, &context) else {
        return cx.throw("NotSupportedError", "The page has too many workers and worklets already");
    };
    let promise = streams::new_promise(cx);
    let tell = jobs::expect(cx, vec![promise], |cx, values, failure: Option<Failure>| match failure {
        None => streams::resolve(cx, values[0], Value::Undefined),
        Some(Failure { name, message }) => {
            let error = match name {
                "SyntaxError" | "TypeError" => cx.vm.new_error_named(name, &message).into(),
                _ => cx.new_exception(name, &message),
            };
            streams::reject(cx, values[0], error);
        }
    });
    let answer = Answer(Some(Box::new(tell)));
    thread.post.send(move |world, vm| {
        world.task(vm, |cx| scope::load(cx, url.as_str(), credentials, answer));
    });
    Ok(promise)
}

pub const WORKLET: Interface = interface("Worklet").members(&[Async("addModule", 1, add_module)]);

pub const AUDIO_WORKLET: Interface = interface("AudioWorklet")
    .secure()
    .extends("Worklet")
    .members(&[Get("port", |cx| Ok(cx.state::<Worklet>()?.port))]);
