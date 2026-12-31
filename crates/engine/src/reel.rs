//! Pictures whose frames follow each other. The next one is decoded in the
//! background while the last is shown.

use crate::network::{Signal, Workers};
use spook_dom::NodeId;
use spook_graphics::{Animation, Bitmap};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// How far behind one can be and still show all frames sooner to catch up.
const LATE: Duration = Duration::from_millis(250);
/// More elements than this are not looked for.
const MAX_NODES: usize = 16;

pub struct Reel {
    /// What there is where nothing can move.
    pub still: Arc<Bitmap>,
    now: RefCell<Arc<Bitmap>>,
    state: RefCell<State>,
    /// Whether it is in the last frame of the page.
    is_shown: Cell<bool>,
    pub viewers: Viewers,
}

/// The elements that show a picture that moves.
#[derive(Default)]
pub struct Viewers {
    nodes: RefCell<Nodes>,
    /// Whether all are far from the window.
    are_far: Cell<bool>,
}

#[derive(Default)]
struct Nodes {
    all: Vec<NodeId>,
    has_others: bool,
}

impl Viewers {
    pub fn are_far(&self) -> bool {
        self.are_far.get()
    }

    pub fn forget(&self) {
        self.nodes.replace(Nodes::default());
    }

    /// Notes that an element, or something in a style, is about to show it.
    pub fn ask(&self, node: Option<NodeId>) {
        let mut nodes = self.nodes.borrow_mut();
        match node {
            Some(node) if nodes.all.contains(&node) => {}
            Some(node) if nodes.all.len() < MAX_NODES => nodes.all.push(node),
            _ => nodes.has_others = true,
        }
    }

    /// Finds out whether to go on, from which elements are far from the window.
    pub fn look(&self, is_far: impl Fn(NodeId) -> bool) {
        let nodes = self.nodes.borrow();
        let are_far =
            !nodes.has_others && !nodes.all.is_empty() && nodes.all.iter().all(|node| is_far(*node));
        self.are_far.set(are_far);
    }
}

struct Next {
    animation: Animation,
    bitmap: Bitmap,
    delay: Duration,
}

enum State {
    New(Box<Animation>),
    /// With when it is to be shown.
    Decoding(Receiver<Option<Box<Next>>>, Instant),
    Ready(Box<Next>, Instant),
    /// The last frame stays.
    Over,
}

impl Reel {
    pub fn new(still: Bitmap, animation: Animation) -> Self {
        let still = Arc::new(still);
        Self {
            now: still.clone().into(),
            still,
            state: State::New(animation.into()).into(),
            is_shown: Cell::new(false),
            viewers: Viewers::default(),
        }
    }

    /// What to draw now.
    pub fn draw(&self) -> Arc<Bitmap> {
        self.is_shown.set(true);
        self.now.borrow().clone()
    }

    pub fn is_over(&self) -> bool {
        matches!(*self.state.borrow(), State::Over)
    }

    /// Whether the next frame is being made for somebody.
    pub fn is_decoding(&self) -> bool {
        self.is_shown.get() && !self.viewers.are_far() && matches!(*self.state.borrow(), State::Decoding(..))
    }

    /// How much memory it takes, with the frame that is being made.
    pub fn bytes(&self) -> usize {
        self.still.bytes() * if self.is_over() { 2 } else { 4 }
    }

    pub fn is_shown(&self) -> bool {
        self.is_shown.get()
    }

    pub fn forget_shown(&self) {
        self.is_shown.set(false);
        self.viewers.forget();
    }

    /// When there is something to do, if nothing else wakes the page.
    pub fn due(&self) -> Option<Instant> {
        if !self.is_shown.get() || self.viewers.are_far() {
            return None;
        }
        match &*self.state.borrow() {
            State::New(_) => Some(Instant::now()),
            State::Ready(_, due) => Some(*due),
            State::Decoding(..) | State::Over => None,
        }
    }

    /// Goes on if it is time. Returns whether it looks different now.
    pub fn advance(&self, workers: &Workers, signal: &Arc<Signal>) -> bool {
        if !self.is_shown.get() || self.viewers.are_far() {
            return false;
        }
        let mut state = self.state.borrow_mut();
        let now = Instant::now();
        let (after, is_new) = match std::mem::replace(&mut *state, State::Over) {
            State::New(animation) => (decode(*animation, now, workers, signal), false),
            State::Decoding(receiver, due) => match receiver.try_recv() {
                Ok(Some(next)) => self.show(next, due, now, workers, signal),
                Err(TryRecvError::Empty) => (State::Decoding(receiver, due), false),
                Ok(None) | Err(TryRecvError::Disconnected) => (State::Over, false),
            },
            State::Ready(next, due) => self.show(next, due, now, workers, signal),
            State::Over => (State::Over, false),
        };
        *state = after;
        is_new
    }

    fn show(
        &self,
        next: Box<Next>,
        due: Instant,
        now: Instant,
        workers: &Workers,
        signal: &Arc<Signal>,
    ) -> (State, bool) {
        if due > now {
            return (State::Ready(next, due), false);
        }
        let Next { animation, bitmap, delay } = *next;
        self.now.replace(bitmap.into());
        let since = if now - due > LATE { now } else { due };
        (decode(animation, since + delay, workers, signal), true)
    }
}

/// Has the next frame made, which is to be shown at `due`.
fn decode(mut animation: Animation, due: Instant, workers: &Workers, signal: &Arc<Signal>) -> State {
    let (sender, receiver) = channel();
    let signal = signal.clone();
    workers.run(move || {
        let next = animation.advance();
        let next = next.map(|(bitmap, delay)| Box::new(Next { animation, bitmap, delay }));
        // Nobody waits for it if the page is gone.
        if sender.send(next).is_ok() {
            signal.wake();
        }
    });
    State::Decoding(receiver, due)
}
