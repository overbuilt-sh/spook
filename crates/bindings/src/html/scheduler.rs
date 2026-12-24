//! Tasks with priorities: <https://wicg.github.io/scheduling-apis/>

use crate::dom::{abort, events};
use crate::webidl::Field::OneOf;
use crate::webidl::Member::{Async, Field, Get, Handler, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{Error, JsResult, ObjectId, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Background,
    Visible,
    Blocking,
}

impl Level {
    /// The first is what things have without saying so.
    const NAMES: &'static [&'static str] = &["user-visible", "background", "user-blocking"];

    fn name(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Visible => "user-visible",
            Self::Blocking => "user-blocking",
        }
    }

    fn parse(cx: &mut Cx, value: Value) -> JsResult<Self> {
        let name = cx.text(value)?;
        let known = [Self::Background, Self::Visible, Self::Blocking].into_iter().find(|l| l.name() == name);
        match known {
            Some(level) => Ok(level),
            None => cx.type_error(&format!("There is no priority \"{name}\"")),
        }
    }
}

/// What a `TaskSignal` knows on top of other signals.
pub struct Priority {
    level: Cell<Level>,
    is_changing: Cell<bool>,
    /// Whether nobody can ever change it.
    is_fixed: bool,
    /// The signal that this one follows.
    source: Option<Value>,
    followers: RefCell<Vec<Value>>,
}

impl Priority {
    fn new(level: Level, is_fixed: bool, source: Option<Value>) -> Rc<Self> {
        let (level, is_changing) = (Cell::new(level), Cell::new(false));
        Rc::new(Self { level, is_changing, is_fixed, source, followers: RefCell::default() })
    }

    fn fixed(level: Level) -> Rc<Self> {
        Self::new(level, true, None)
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        self.source.iter().chain(&*self.followers.borrow()).for_each(|v| tracer.value(*v));
    }

    /// Whether tasks of both can wait in one queue.
    fn is_like(self: &Rc<Self>, other: &Rc<Self>) -> bool {
        Rc::ptr_eq(self, other) || self.is_fixed && other.is_fixed && self.level == other.level
    }
}

/// Which task a script belongs to, also after it waited for something. This
/// says what a `yield` in there gets.
struct Origin {
    signal: Option<Value>,
    priority: Rc<Priority>,
    /// Those of other windows do not count.
    realm: u32,
}

impl State for Origin {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.signal.unwrap_or_default());
        self.priority.trace(tracer);
    }
}

struct Task {
    id: u64,
    /// When it began to wait for its turn, also as a number that no other has.
    since: f64,
    place: u64,
    /// Without one, a script only goes on after its `yield`.
    callback: Option<Value>,
    promise: ObjectId,
    /// The signal that can abort it, and what that would run.
    signal: Option<(Value, u64)>,
    priority: Rc<Priority>,
    realm: u32,
}

struct Queue {
    priority: Rc<Priority>,
    goes_on: bool,
    tasks: VecDeque<Task>,
}

impl Queue {
    /// What has begun comes before what has not, if both are as important.
    fn rank(&self) -> u8 {
        self.priority.level.get() as u8 * 2 + u8::from(self.goes_on)
    }
}

/// From here on, tasks come before all others.
pub const URGENT: u8 = Level::Visible as u8 * 2 + 1;
/// From here on, they take turns with others.
pub const NORMAL: u8 = Level::Visible as u8 * 2;

#[derive(Default)]
pub struct Scheduler {
    queues: RefCell<Vec<Queue>>,
    count: Cell<u64>,
}

impl Scheduler {
    pub fn clear(&self) {
        self.queues.take();
    }

    pub fn close(&self, realm: u32) {
        self.retain(|task| task.realm != realm);
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        for task in self.queues.borrow().iter().flat_map(|queue| &queue.tasks) {
            tracer.object(task.promise);
            tracer.value(task.callback.unwrap_or_default());
            tracer.value(task.signal.map(|(signal, _)| signal).unwrap_or_default());
            task.priority.trace(tracer);
        }
    }

    fn retain(&self, keep: impl Fn(&Task) -> bool) {
        let mut queues = self.queues.borrow_mut();
        queues.iter_mut().for_each(|queue| queue.tasks.retain(&keep));
        queues.retain(|queue| !queue.tasks.is_empty());
    }

    fn next_id(&self) -> u64 {
        self.count.replace(self.count.get() + 1)
    }

    fn add(&self, world: &World, mut task: Task) {
        (task.since, task.place) = (world.precise_now(), self.next_id());
        let goes_on = task.callback.is_none();
        let mut queues = self.queues.borrow_mut();
        let known = queues
            .iter_mut()
            .find(|queue| queue.goes_on == goes_on && queue.priority.is_like(&task.priority));
        match known {
            Some(queue) => queue.tasks.push_back(task),
            None => queues.push(Queue { priority: task.priority.clone(), goes_on, tasks: [task].into() }),
        }
        world.embedder.wake_after(std::time::Duration::ZERO);
    }

    /// The place of the queue whose turn it is, if it has at least this rank.
    fn first(&self, least: u8) -> Option<usize> {
        let queues = self.queues.borrow();
        let ranked = queues.iter().enumerate().filter(|(_, queue)| queue.rank() >= least);
        let first = ranked.max_by_key(|(_, queue)| {
            (queue.rank(), std::cmp::Reverse(queue.tasks.front().map(|task| task.place)))
        });
        first.map(|(index, _)| index)
    }

    /// Since when the next task of at least this rank has been waiting.
    pub fn since(&self, least: u8) -> Option<f64> {
        let first = self.first(least)?;
        self.queues.borrow()[first].tasks.front().map(|task| task.since)
    }

    fn take(&self, least: u8) -> Option<Task> {
        let first = self.first(least)?;
        let mut queues = self.queues.borrow_mut();
        let task = queues[first].tasks.pop_front();
        if queues[first].tasks.is_empty() {
            queues.remove(first);
        }
        task
    }
}

/// Runs the next task of at least this rank. Returns whether there was one.
pub fn run(world: &Rc<World>, vm: &mut Vm, least: u8) -> bool {
    let Some(task) = world.scheduler.take(least) else { return false };
    world.task(vm, |cx| {
        let promise = task.promise;
        cx.hold(&[promise.into(), task.callback.unwrap_or_default()]);
        let signal = task.signal.map(|(signal, _)| signal);
        cx.hold(&[signal.unwrap_or_default()]);
        cx.in_realm(task.realm, |cx| {
            let result = match task.callback {
                Some(callback) => {
                    let origin = Origin { signal, priority: task.priority, realm: task.realm };
                    within(cx, origin, |cx| cx.vm.call(callback, Value::Undefined, &[]))
                }
                None => Ok(Value::Undefined),
            };
            match result {
                Ok(value) => cx.vm.settle_promise(promise, Ok(value)),
                Err(Error::Exception(error)) => cx.vm.settle_promise(promise, Err(error)),
                Err(Error::Terminated) => {}
            }
        });
        if let Some((signal, id)) = task.signal {
            abort::forget(cx, signal, id);
        }
    });
    true
}

/// Runs a script as part of a task, which what it starts will remember.
fn within<T>(cx: &mut Cx, origin: Origin, f: impl FnOnce(&mut Cx) -> T) -> T {
    let origin = cx.create("Scheduler", origin).unwrap_or_default();
    cx.vm.set_origin(origin);
    let result = f(cx);
    cx.vm.set_origin(Value::Undefined);
    result
}

/// Runs a callback for when nothing else is to do.
pub fn in_background<T>(cx: &mut Cx, f: impl FnOnce(&mut Cx) -> T) -> T {
    let (priority, realm) = (Priority::fixed(Level::Background), cx.vm.current_realm());
    within(cx, Origin { signal: None, priority, realm }, f)
}

pub const SCHEDULER: Interface = interface("Scheduler").everywhere().members(&[
    Async("postTask", 1, post_task),
    Async("yield", 0, |cx| {
        let origin = cx.vm.origin();
        let realm = cx.vm.current_realm();
        let origin = cx.state_of::<Origin>(origin).filter(|origin| origin.realm == realm);
        let priority = origin.as_ref().map(|origin| origin.priority.clone());
        let priority = priority.unwrap_or_else(|| Priority::fixed(Level::Visible));
        schedule(cx, None, origin.and_then(|origin| origin.signal), priority, 0.0)
    }),
]);

fn post_task(cx: &mut Cx) -> JsResult {
    let callback = cx.function(0)?;
    let options = cx.dict(1)?;
    let delay = match cx.member(options, "delay")? {
        Some(delay) => cx.whole(delay)? as f64,
        None => 0.0,
    };
    let level = match cx.member(options, "priority")? {
        Some(name) => Some(Level::parse(cx, name)?),
        None => None,
    };
    let signal = cx.member(options, "signal")?;
    if signal.is_some_and(|signal| !abort::is_signal(cx, signal)) {
        return cx.type_error("The signal is not an AbortSignal");
    }
    let priority = match level {
        Some(level) => Priority::fixed(level),
        None => signal
            .and_then(|signal| abort::priority(cx, signal))
            .unwrap_or_else(|| Priority::fixed(Level::Visible)),
    };
    schedule(cx, Some(callback), signal, priority, delay)
}

fn schedule(
    cx: &mut Cx,
    callback: Option<Value>,
    signal: Option<Value>,
    priority: Rc<Priority>,
    delay: f64,
) -> JsResult {
    let promise = cx.vm.new_host_promise();
    cx.hold(&[promise.into()]);
    if let Some(reason) = signal.and_then(|signal| abort::reason(cx, signal)) {
        cx.vm.settle_promise(promise, Err(reason));
        return Ok(promise.into());
    }
    let id = cx.world.scheduler.next_id();
    let abort = signal.and_then(|signal| {
        let stop = move |cx: &mut Cx, values: &[Value]| {
            cx.world.scheduler.retain(|task| task.id != id);
            let reason = abort::reason(cx, values[1]).unwrap_or_default();
            if let Value::Object(promise) = values[0] {
                cx.vm.settle_promise(promise, Err(reason));
            }
        };
        Some((signal, abort::on_abort(cx, signal, vec![promise.into(), signal], stop)?))
    });
    let realm = cx.vm.current_realm();
    let task = Task { id, since: 0.0, place: 0, callback, promise, signal: abort, priority, realm };
    if delay <= 0.0 {
        cx.world.scheduler.add(&cx.world, task);
        return Ok(promise.into());
    }
    // The timer keeps what the task needs, until that waits with the others.
    let values = vec![promise.into(), callback.unwrap_or_default(), signal.unwrap_or_default()];
    let task = Cell::new(Some(task));
    let begin = cx.vm.new_function_from("", 0, move |vm, _| {
        if let Some(world) = crate::webidl::world_of(vm)
            && let Some(task) = task.take()
        {
            let cx = Cx::new(vm, &world);
            if !signal.is_some_and(|signal| abort::is_aborted(&cx, signal)) {
                world.scheduler.add(&world, task);
            }
        }
        Ok(Value::Undefined)
    });
    super::timers::start(cx, begin.into(), values, delay, false);
    Ok(promise.into())
}

// Signals and what controls them.

pub const TASK_CONTROLLER: Interface = interface("TaskController")
    .everywhere()
    .extends("AbortController")
    .constructor(0, |cx| {
        let options = cx.dict(0)?;
        let level = match cx.member(options, "priority")? {
            Some(name) => Level::parse(cx, name)?,
            None => Level::Visible,
        };
        let signal = abort::new_task_signal(cx, Priority::new(level, false, None))?;
        cx.construct(abort::controller(signal))
    })
    .members(&[Method("setPriority", 1, |cx| {
        let level = Level::parse(cx, cx.arg(0))?;
        let signal = abort::controlled(cx)?;
        change(cx, signal, level)?;
        Ok(Value::Undefined)
    })]);

pub const TASK_SIGNAL: Interface = interface("TaskSignal").everywhere().extends("AbortSignal").members(&[
    Static("any", 1, |cx| {
        let sources = abort::list(cx)?;
        let options = cx.dict(1)?;
        let priority = match cx.member(options, "priority")? {
            None => Priority::fixed(Level::Visible),
            Some(value) => match abort::priority(cx, value) {
                Some(source) if source.is_fixed => Priority::fixed(source.level.get()),
                Some(source) => {
                    Priority::new(source.level.get(), false, Some(source.source.unwrap_or(value)))
                }
                None => Priority::fixed(Level::parse(cx, value)?),
            },
        };
        let source = priority.source;
        let signal = abort::any(cx, &sources, Some(priority))?;
        if let Some(source) = source.and_then(|source| abort::priority(cx, source)) {
            source.followers.borrow_mut().push(signal);
        }
        Ok(signal)
    }),
    Get("priority", |cx| {
        let level = abort::priority(cx, cx.this).map_or(Level::Visible, |priority| priority.level.get());
        cx.new_string(level.name())
    }),
    Handler("onprioritychange"),
]);

pub const PRIORITY_CHANGE_EVENT: Interface =
    events::event("TaskPriorityChangeEvent", &[Field("previousPriority", OneOf(Level::NAMES))]).everywhere();

/// <https://wicg.github.io/scheduling-apis/#tasksignal-signal-priority-change>
fn change(cx: &mut Cx, signal: Value, level: Level) -> JsResult<()> {
    let Some(priority) = abort::priority(cx, signal) else { return Ok(()) };
    if priority.is_changing.get() {
        return cx.throw("NotAllowedError", "The priority is changing already");
    }
    let previous = priority.level.replace(level);
    if previous == level {
        return Ok(());
    }
    priority.is_changing.set(true);
    let name = cx.new_string(previous.name())?;
    let fields = [("previousPriority", name)];
    let event = events::create(cx, "TaskPriorityChangeEvent", "prioritychange", [false; 3], &fields);
    events::dispatch(cx, signal, event);
    let followers = priority.followers.borrow().clone();
    cx.hold(&followers);
    let result = followers.into_iter().try_for_each(|follower| change(cx, follower, level));
    priority.is_changing.set(false);
    result
}
