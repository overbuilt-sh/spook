//! How the threads of a page talk: each has a world of its own and a post box,
//! where the others leave something to do.

use crate::embedder::Loader;
use crate::fetch::blob::Blobs;
use crate::html::broadcast::Air;
use crate::html::messaging::Pipes;
use crate::world::World;
use spook_js::Vm;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// Something for another thread's world to do.
pub type Letter = Box<dyn FnOnce(&Rc<World>, &mut Vm) + Send>;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What all pages share. Storage keys keep the sites in there apart.
#[derive(Clone, Default)]
pub struct Shared {
    pub blobs: Arc<Blobs>,
    pub air: Arc<Air>,
}

/// What the page and all of its workers share.
pub struct Commons {
    pub shared: Shared,
    pub pipes: Pipes,
    /// How many workers there are.
    pub workers: AtomicUsize,
    /// How many of them nobody knows any more, whose threads still clear up. That
    /// may give others something to do, as with the locks that they had.
    pub leaving: Arc<AtomicUsize>,
    /// The post box of the page.
    pub page: OnceLock<Weak<Post>>,
}

impl Commons {
    pub fn new(shared: Shared) -> Arc<Self> {
        Arc::new(Self {
            shared,
            pipes: Pipes::default(),
            workers: AtomicUsize::new(0),
            leaving: Arc::default(),
            page: OnceLock::new(),
        })
    }
}

/// What a thread waits for.
/// The one that ends first is the least.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rest {
    /// It works, or waits for something that is on its way.
    #[default]
    Never,
    /// Only a timer.
    Until(Instant),
    /// Nothing but what others may send.
    Forever,
}

/// How many letters were ever sent, to notice when some were while one looks at
/// several threads.
static SENT: AtomicU64 = AtomicU64::new(0);

pub fn sent() -> u64 {
    SENT.load(Ordering::SeqCst)
}

#[derive(Default)]
struct Inside {
    /// With when they were sent.
    letters: VecDeque<(Instant, Letter)>,
    /// Whether to look around although no letter came.
    is_called: bool,
    rest: Rest,
    /// The thread, while a script blocks it.
    blocked: Option<Thread>,
    /// Counts the threads that nobody knows any more, while this one runs.
    leaving: Option<Arc<AtomicUsize>>,
    /// Whether this one is among them.
    has_left: bool,
}

pub struct Post {
    state: Mutex<Inside>,
    changed: Condvar,
    is_stopped: AtomicBool,
    /// Whether this belongs to a page that nobody sees now, but may again.
    is_asleep: AtomicBool,
    /// Wakes a thread that waits for other things as well.
    wake: Option<Arc<dyn Loader>>,
}

impl Post {
    pub fn new(wake: Option<Arc<dyn Loader>>) -> Arc<Self> {
        let (is_stopped, is_asleep) = (AtomicBool::new(false), AtomicBool::new(false));
        Arc::new(Self { state: Mutex::default(), changed: Condvar::new(), is_stopped, is_asleep, wake })
    }

    pub fn send(&self, letter: impl FnOnce(&Rc<World>, &mut Vm) + Send + 'static) {
        SENT.fetch_add(1, Ordering::SeqCst);
        let mut state = lock(&self.state);
        // Nobody reads it any more.
        if self.is_stopped() {
            return;
        }
        state.letters.push_back((Instant::now(), Box::new(letter)));
        drop(state);
        self.call();
    }

    pub fn set_asleep(&self, is_asleep: bool) {
        self.is_asleep.store(is_asleep, Ordering::Relaxed);
    }

    /// Whether someone reads the letters soon.
    pub fn is_attentive(&self) -> bool {
        !self.is_stopped() && !self.is_asleep.load(Ordering::Relaxed)
    }

    /// Sends something that is only of interest at the moment.
    pub fn send_if_awake(&self, letter: impl FnOnce(&Rc<World>, &mut Vm) + Send + 'static) {
        if !self.is_asleep.load(Ordering::Relaxed) {
            self.send(letter);
        }
    }

    /// Wakes the thread.
    pub fn call(&self) {
        let mut state = lock(&self.state);
        state.is_called = true;
        state.rest = Rest::Never;
        drop(state);
        self.changed.notify_all();
        if let Some(host) = &self.wake {
            host.wake();
        }
    }

    pub fn take(&self) -> VecDeque<(Instant, Letter)> {
        std::mem::take(&mut lock(&self.state).letters)
    }

    pub fn is_empty(&self) -> bool {
        lock(&self.state).letters.is_empty()
    }

    pub fn state(&self) -> Rest {
        // One that was stopped still has to clear up, and tells when it did.
        if self.is_stopped() { Rest::Never } else { lock(&self.state).rest }
    }

    /// Waits until something comes, or for some time.
    pub fn wait(&self, most: Option<Duration>) {
        let mut state = lock(&self.state);
        if !state.is_called && !self.is_stopped() {
            state = match most {
                Some(most) => {
                    self.changed.wait_timeout(state, most).unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
            };
        }
        state.is_called = false;
        state.rest = Rest::Never;
    }

    /// Says what the thread waits for now, unless something came in the meantime.
    pub fn rest(&self, rest: Rest) -> bool {
        let mut state = lock(&self.state);
        if !state.is_called {
            state.rest = rest;
        }
        !state.is_called
    }

    /// Ends the thread soon, and any script that runs there.
    pub fn stop(&self) {
        self.is_stopped.store(true, Ordering::Relaxed);
        // What a letter has may send others as it goes.
        drop(self.take());
        self.call();
        if let Some(thread) = &lock(&self.state).blocked {
            thread.unpark();
        }
    }

    /// A thread starts to work for this.
    pub fn begin(&self, leaving: &Arc<AtomicUsize>) {
        lock(&self.state).leaving = Some(leaving.clone());
    }

    /// Whoever started the thread forgets about it, and stops it.
    pub fn leave(&self) {
        let mut state = lock(&self.state);
        if !state.has_left
            && let Some(leaving) = state.leaving.clone()
        {
            state.has_left = true;
            leaving.fetch_add(1, Ordering::SeqCst);
        }
        drop(state);
        self.stop();
    }

    /// The thread has cleared up.
    pub fn end(&self) {
        let mut state = lock(&self.state);
        if let Some(leaving) = state.leaving.take()
            && state.has_left
        {
            leaving.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Notes the thread that a script blocks, so that stopping this wakes it.
    pub fn set_blocked(&self, thread: Option<Thread>) {
        lock(&self.state).blocked = thread;
    }

    pub fn is_stopped(&self) -> bool {
        self.is_stopped.load(Ordering::Relaxed)
    }
}

#[test]
fn stopping_wakes_a_thread_that_a_script_blocks() {
    let post = Post::new(None);
    let own = post.clone();
    let (sender, news) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        own.set_blocked(Some(std::thread::current()));
        sender.send(()).unwrap();
        while !own.is_stopped() {
            std::thread::park();
        }
        sender.send(()).unwrap();
    });
    news.recv().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    post.stop();
    assert!(news.recv_timeout(Duration::from_secs(10)).is_ok(), "it sleeps for ever");
}
