//! Prioritized tasks share the event loop across windows. A continuation
//! runs before fresh work of the same priority, after a microtask checkpoint.
//! <https://wicg.github.io/scheduling-apis/>

use crate::dom::abort::{self, priority, priority::Priority};
use crate::streams;
use crate::webidl::Member::Async;
use crate::webidl::{Cx, Interface, Platform, State, interface};
use crate::window::Window;
use crate::world::World;
use spook_js::{Error, HostData, JsResult, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

// Replacing an iframe's initial document can keep the global object. The
// scheduler belongs to that global, while queued work belongs to the document.
struct Scheduler {
    realm: u32,
    global: Weak<Platform>,
}

impl State for Scheduler {}

pub fn own(cx: &mut Cx) -> JsResult {
    cx.cached("scheduler", |cx| {
        let window = cx.window();
        let scheduler = Scheduler { realm: window.realm, global: Rc::downgrade(&window.platform) };
        cx.create("Scheduler", scheduler)
    })
}

pub const SCHEDULER: Interface = interface("Scheduler")
    .everywhere()
    .members(&[Async("postTask", 1, post_task), Async("yield", 0, yield_now)]);

#[derive(Clone, Copy)]
struct Context {
    realm: u32,
    serial: u64,
    /// An explicit priority overrides a TaskSignal for scheduling only.
    fixed: Option<Priority>,
    signal: Option<Value>,
}

impl HostData for Context {
    fn trace(&self, tracer: &mut Tracer) {
        self.signal.iter().for_each(|signal| tracer.value(*signal));
    }
}

impl Context {
    fn new(window: &Window, fixed: Option<Priority>, signal: Option<Value>) -> Self {
        Self { realm: window.realm, serial: window.serial, fixed, signal }
    }

    fn priority(self, cx: &Cx) -> Priority {
        self.fixed.or_else(|| self.signal.and_then(|s| priority::get(cx, s))).unwrap_or_default()
    }

    fn run<T>(self, cx: &mut Cx, run: impl FnOnce(&mut Cx) -> T) -> T {
        let world = cx.world.clone();
        let context = cx.vm.new_host_object(None, 0, Some(Rc::new(self)), None);
        cx.vm.with_job_context(Some(context), |vm| run(&mut Cx::new(vm, &world)))
    }
}

pub fn idle(cx: &mut Cx, run: impl FnOnce(&mut Cx)) {
    Context::new(&cx.window(), Some(Priority::Background), None).run(cx, run);
}

fn window(cx: &mut Cx) -> JsResult<Rc<Window>> {
    let scheduler = cx.state::<Scheduler>()?;
    if let Some(window) = cx.world.window_in(scheduler.realm)
        && !window.is_closed.get()
        && scheduler.global.ptr_eq(&Rc::downgrade(&window.platform))
    {
        return Ok(window);
    }
    cx.throw("NotSupportedError", "The scheduler's window is no longer active")
}

fn post_task(cx: &mut Cx) -> JsResult {
    let callback = cx.function(0)?;
    let options = cx.dict(1)?;
    let delay = match cx.member(options, "delay")? {
        Some(value) => cx.whole(value)? as u64,
        None => 0,
    };
    let fixed = cx.member(options, "priority")?.map(|value| Priority::parse(cx, value)).transpose()?;
    let signal = cx.member(options, "signal")?;
    if signal.is_some_and(|value| !abort::is_signal(cx, value)) {
        return cx.type_error("Expected an AbortSignal");
    }
    let window = window(cx)?;
    enqueue(cx, Context::new(&window, fixed, signal), Some(callback), delay)
}

fn yield_now(cx: &mut Cx) -> JsResult {
    let window = window(cx)?;
    let context = cx
        .vm
        .job_context()
        .and_then(|id| cx.vm.host_object::<Context>(id.into()))
        .copied()
        .filter(|context| context.realm == window.realm && context.serial == window.serial)
        .unwrap_or_else(|| Context::new(&window, None, None));
    enqueue(cx, context, None, 0)
}

/// The time at which work becomes runnable and a tie breaker for coarse clocks.
type Key = (Duration, u64);
/// An absent callback is a continuation. `false` sorts first.
type Order = (Priority, bool, Key);

// As with timers, do not add arbitrarily large script-provided delays to
// platform clocks. Recheck the absolute deadline when this wakeup arrives.
const MAX_WAIT: Duration = Duration::from_secs(1_000_000);

struct Task {
    context: Context,
    callback: Option<Value>,
    promise: Value,
    registration: Option<abort::Registration>,
}

#[derive(Default)]
pub struct Tasks {
    last: Cell<u64>,
    ready: RefCell<BTreeMap<Order, Task>>,
    delayed: RefCell<BTreeMap<Key, Task>>,
}

fn enqueue(cx: &mut Cx, context: Context, callback: Option<Value>, delay: u64) -> JsResult {
    if let Some(reason) = context.signal.and_then(|signal| abort::reason(cx, signal)) {
        return Err(Error::Exception(reason));
    }
    let promise = streams::new_promise(cx);
    let wait = Duration::from_millis(delay);
    let tasks = &cx.world.scheduler;
    let key = (cx.world.started.elapsed() + wait, tasks.last.get());
    tasks.last.set(key.1 + 1);
    let posted = callback.is_some();
    let registration = context.signal.and_then(|signal| {
        // Until the callback returns, the queue or the running task roots
        // both values. Aborting inside the callback rejects immediately too.
        abort::while_queued(cx, signal, move |cx| {
            cx.world.scheduler.cancel(key, posted);
            if let Some(reason) = abort::reason(cx, signal) {
                streams::reject(cx, promise, reason);
            }
        })
    });
    let task = Task { context, callback, promise, registration };
    if delay == 0 {
        tasks.ready.borrow_mut().insert((context.priority(cx), posted, key), task);
    } else {
        tasks.delayed.borrow_mut().insert(key, task);
    }
    cx.world.embedder.wake_after(wait.min(MAX_WAIT));
    Ok(promise)
}

impl Tasks {
    fn cancel(&self, key: Key, posted: bool) -> Option<Task> {
        self.delayed.borrow_mut().remove(&key).or_else(|| {
            let mut ready = self.ready.borrow_mut();
            [Priority::Blocking, Priority::Visible, Priority::Background]
                .into_iter()
                .find_map(|priority| ready.remove(&(priority, posted, key)))
        })
    }

    pub fn reprioritize(&self, signal: Value, priority: Priority) {
        // Delayed work takes its priority only when it becomes runnable.
        let mut ready = self.ready.borrow_mut();
        let changed: Vec<_> = ready
            .extract_if(.., |_, task| task.context.fixed.is_none() && task.context.signal == Some(signal))
            .collect();
        for ((_, posted, key), task) in changed {
            ready.insert((priority, posted, key), task);
        }
    }

    pub fn clear(&self) {
        self.ready.borrow_mut().clear();
        self.delayed.borrow_mut().clear();
    }

    pub fn close(&self, realm: u32) {
        self.ready.borrow_mut().retain(|_, task| task.context.realm != realm);
        self.delayed.borrow_mut().retain(|_, task| task.context.realm != realm);
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.ready.borrow().len() * size_of::<(Order, Task)>());
        tracer.add_bytes(self.delayed.borrow().len() * size_of::<(Key, Task)>());
        for task in self.ready.borrow().values().chain(self.delayed.borrow().values()) {
            tracer.value(task.promise);
            task.callback.iter().for_each(|callback| tracer.value(*callback));
            task.context.trace(tracer);
        }
    }

    pub fn next(&self, world: &World) -> Option<Duration> {
        if !self.ready.borrow().is_empty() {
            return Some(Duration::ZERO);
        }
        let (&(at, _), _) = self.delayed.borrow().first_key_value()?;
        Some(at.saturating_sub(world.started.elapsed()).min(MAX_WAIT))
    }

    fn take(&self, cx: &Cx, other: Option<f64>) -> Option<Task> {
        let mut delayed = self.delayed.borrow_mut();
        let mut ready = self.ready.borrow_mut();
        if !delayed.is_empty() {
            let now = cx.world.started.elapsed();
            while delayed.first_key_value().is_some_and(|(&(at, _), _)| at <= now) {
                let (key, task) = delayed.pop_first()?;
                ready.insert((task.context.priority(cx), true, key), task);
            }
        }
        let (&(priority, posted, (at, _)), _) = ready.first_key_value()?;
        if let Some(other) = other {
            // Ordinary work competes with user-visible tasks in time order.
            if priority == Priority::Background
                || (priority == Priority::Visible && posted && other <= at.as_secs_f64() * 1000.0)
            {
                return None;
            }
        }
        ready.pop_first().map(|(_, task)| task)
    }

    pub fn run(&self, world: &Rc<World>, vm: &mut Vm, next: Option<f64>) -> bool {
        if self.ready.borrow().is_empty() && self.delayed.borrow().is_empty() {
            return false;
        }
        let timer =
            world.timers.borrow().next().map(|(due, _)| due as f64).filter(|&at| at <= world.precise_now());
        let other = next.into_iter().chain(timer).min_by(f64::total_cmp);
        let Some(task) = self.take(&Cx::new(vm, world), other) else { return false };
        let Task { callback, context, promise, registration } = task;
        let Some(window) = world.window_in(context.realm) else { return true };
        if window.serial != context.serial {
            return true;
        }
        let values = [promise, callback.unwrap_or_default(), context.signal.unwrap_or_default()];
        world.run_for(vm, Some(&Rc::downgrade(&window)), &values, |cx| {
            if let Some(callback) = callback {
                context.run(cx, |cx| {
                    let result = cx.vm.call(callback, Value::Undefined, &[]);
                    // The task stops being abortable when the callback returns,
                    // even if its result is a promise that is still pending.
                    drop(registration);
                    if !streams::is_pending(cx, promise) {
                        return;
                    }
                    match result {
                        Ok(value) => streams::resolve(cx, promise, value),
                        Err(Error::Exception(reason)) => streams::reject(cx, promise, reason),
                        Err(Error::Terminated) => {}
                    }
                });
            } else {
                drop(registration);
                streams::resolve(cx, promise, Value::Undefined);
            }
        });
        true
    }
}
