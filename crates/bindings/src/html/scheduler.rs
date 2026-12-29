//! Prioritized tasks share the event loop across windows. A continuation
//! runs before fresh work of the same priority, after a microtask checkpoint.
//! <https://wicg.github.io/scheduling-apis/>

use crate::dom::abort::{self, priority, priority::Priority};
use crate::streams;
use crate::webidl::Member::Async;
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use crate::world::World;
use spook_js::{Error, HostData, JsResult, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

struct Scheduler(Weak<Window>);

impl State for Scheduler {}

pub fn own(cx: &mut Cx) -> JsResult {
    cx.cached("scheduler", |cx| cx.create("Scheduler", Scheduler(Rc::downgrade(&cx.window()))))
}

pub const SCHEDULER: Interface = interface("Scheduler")
    .everywhere()
    .members(&[Async("postTask", 1, post_task), Async("yield", 0, yield_now)]);

#[derive(Clone, Copy)]
struct Context {
    realm: u32,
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
    Context { realm: cx.vm.current_realm(), fixed: Some(Priority::Background), signal: None }.run(cx, run);
}

fn window(cx: &mut Cx) -> JsResult<Rc<Window>> {
    match cx.state::<Scheduler>()?.0.upgrade() {
        Some(window) if !window.is_closed.get() => Ok(window),
        _ => cx.throw("InvalidStateError", "The scheduler's window is no longer active"),
    }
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
    let realm = window(cx)?.realm;
    enqueue(cx, Context { realm, fixed, signal }, Some(callback), delay)
}

fn yield_now(cx: &mut Cx) -> JsResult {
    let realm = window(cx)?.realm;
    let context = cx
        .vm
        .job_context()
        .and_then(|id| cx.vm.host_object::<Context>(id.into()))
        .copied()
        .filter(|context| context.realm == realm)
        .unwrap_or(Context { realm, fixed: None, signal: None });
    enqueue(cx, context, None, 0)
}

/// The time at which work becomes runnable and a tie breaker for coarse clocks.
type Key = (Duration, u64);
/// An absent callback is a continuation. `false` sorts first.
type Order = (Priority, bool, Key);

struct Task {
    context: Context,
    callback: Option<Value>,
    promise: Value,
    abort_id: Option<u64>,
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
    let abort_id = context.signal.and_then(|signal| {
        abort::on_abort(cx, signal, Vec::new(), move |cx, _| {
            if let Some(task) = cx.world.scheduler.cancel(key, posted)
                && let Some(reason) = task.context.signal.and_then(|s| abort::reason(cx, s))
            {
                streams::reject(cx, task.promise, reason);
            }
        })
    });
    let task = Task { context, callback, promise, abort_id };
    if delay == 0 {
        tasks.ready.borrow_mut().insert((context.priority(cx), posted, key), task);
    } else {
        tasks.delayed.borrow_mut().insert(key, task);
    }
    cx.world.embedder.wake_after(wait.min(Duration::from_secs(1_000_000)));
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
        Some(at.saturating_sub(world.started.elapsed()))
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
        let Task { callback, context, promise, abort_id } = task;
        let Some(window) = world.window_in(context.realm) else { return true };
        let values = [promise, callback.unwrap_or_default(), context.signal.unwrap_or_default()];
        world.run_for(vm, Some(&Rc::downgrade(&window)), &values, |cx| {
            if let Some((signal, id)) = context.signal.zip(abort_id) {
                abort::forget(cx, signal, id);
            }
            if let Some(callback) = callback {
                context.run(cx, |cx| match cx.vm.call(callback, Value::Undefined, &[]) {
                    Ok(value) => streams::resolve(cx, promise, value),
                    Err(Error::Exception(reason)) => streams::reject(cx, promise, reason),
                    Err(Error::Terminated) => {}
                });
            } else {
                streams::resolve(cx, promise, Value::Undefined);
            }
        });
        true
    }
}
