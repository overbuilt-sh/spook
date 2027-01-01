//! Work that takes too long for the thread of a page, or that others do.

use crate::post::Post;
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_js::{Tracer, Value};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

type Work = Box<dyn FnOnce() + Send>;
type Done = Box<dyn FnOnce(&mut Cx, &[Value], Box<dyn Any>)>;

/// What waits for a job, and what happens then.
struct Waiting {
    done: Done,
    values: Vec<Value>,
    window: Weak<Window>,
}

/// The jobs of one page or worker. Each has its own threads, so that none can
/// keep others waiting.
#[derive(Default)]
pub struct Jobs {
    waiting: RefCell<HashMap<u64, Waiting>>,
    last: Cell<u64>,
    crew: Arc<Crew>,
}

#[derive(Default)]
struct Crew {
    state: Mutex<Inside>,
    changed: Condvar,
}

#[derive(Default)]
struct Inside {
    work: VecDeque<Work>,
    threads: usize,
    idle: usize,
    is_over: bool,
}

/// How long a thread waits for more.
const PATIENCE: Duration = Duration::from_secs(5);

impl Crew {
    fn lock(&self) -> MutexGuard<'_, Inside> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(self: &Arc<Self>, work: Work) {
        let mut state = self.lock();
        state.work.push_back(work);
        let most = std::thread::available_parallelism().map_or(1, usize::from).min(4);
        if state.idle < state.work.len() && state.threads < most {
            let crew = self.clone();
            let thread = std::thread::Builder::new().name("jobs".to_owned());
            if thread.spawn(move || crew.run()).is_ok() {
                state.threads += 1;
            } else if state.threads == 0 {
                // Slow is better than never.
                let work = std::mem::take(&mut state.work);
                drop(state);
                work.into_iter().for_each(|work| work());
                return;
            }
        }
        drop(state);
        self.changed.notify_one();
    }

    fn run(&self) {
        let mut state = self.lock();
        while !state.is_over {
            if let Some(work) = state.work.pop_front() {
                drop(state);
                work();
                state = self.lock();
                continue;
            }
            state.idle += 1;
            let (next, waited) =
                self.changed.wait_timeout(state, PATIENCE).unwrap_or_else(PoisonError::into_inner);
            state = next;
            state.idle -= 1;
            if waited.timed_out() && state.work.is_empty() {
                break;
            }
        }
        state.threads -= 1;
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        let mut state = self.crew.lock();
        state.is_over = true;
        state.work.clear();
        drop(state);
        self.crew.changed.notify_all();
    }
}

impl Jobs {
    pub fn is_busy(&self) -> bool {
        !self.waiting.borrow().is_empty()
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        self.waiting.borrow().values().flat_map(|job| &job.values).for_each(|value| tracer.value(*value));
    }

    /// Does `work` in another thread if one gets to it. Nothing hears of its
    /// end, and it may never start.
    pub fn help(&self, work: impl FnOnce() + Send + 'static) {
        let at_end = move || _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        self.crew.add(Box::new(at_end));
    }

    /// Forgets what a window waits for.
    pub fn close(&self, window: Option<&Rc<Window>>) {
        let is_own = |of: &Weak<Window>| {
            window.is_none_or(|window| of.upgrade().is_none_or(|of| Rc::ptr_eq(&of, window)))
        };
        self.waiting.borrow_mut().retain(|_, job| !is_own(&job.window));
    }
}

/// Lets `done` run in a task here once what this returns is called, in any
/// thread. The values are kept until then.
pub fn expect<T: Send + 'static>(
    cx: &Cx,
    values: Vec<Value>,
    done: impl FnOnce(&mut Cx, &[Value], T) + 'static,
) -> impl FnOnce(T) + Send + 'static {
    expect_for(&cx.world, Rc::downgrade(&cx.window()), values, done)
}

fn expect_for<T: Send + 'static>(
    world: &World,
    window: Weak<Window>,
    values: Vec<Value>,
    done: impl FnOnce(&mut Cx, &[Value], T) + 'static,
) -> impl FnOnce(T) + Send + 'static {
    let jobs = &world.jobs;
    let id = jobs.last.get() + 1;
    jobs.last.set(id);
    let done: Done = Box::new(move |cx, values, result| {
        if let Ok(result) = result.downcast::<T>() {
            done(cx, values, *result);
        }
    });
    let waiting = Waiting { done, values, window };
    jobs.waiting.borrow_mut().insert(id, waiting);
    let post: Arc<Post> = world.post.clone();
    move |result| {
        let result: Box<T> = Box::new(result);
        post.send(move |world, _| finish(world, id, result));
    }
}

/// Does `work` in another thread, then `done` in a task here. That gets the
/// values, and nothing if the work panicked.
pub fn start<T: Send + 'static>(
    cx: &Cx,
    values: Vec<Value>,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut Cx, &[Value], Option<T>) + 'static,
) {
    start_for(&cx.world, &cx.window(), values, work, done);
}

/// The same for a window that is not the one whose script runs.
pub fn start_for<T: Send + 'static>(
    world: &World,
    window: &Rc<Window>,
    values: Vec<Value>,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut Cx, &[Value], Option<T>) + 'static,
) {
    let tell = expect_for(world, Rc::downgrade(window), values, done);
    world.jobs.crew.add(Box::new(move || {
        tell(std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok());
    }));
}

fn finish(world: &World, id: u64, result: Box<dyn Any>) {
    let Some(Waiting { done, values, window }) = world.jobs.waiting.borrow_mut().remove(&id) else { return };
    if let Some(window) = window.upgrade() {
        world.queue_for(Some(&window), values, move |cx, values| done(cx, values, result));
    }
}
