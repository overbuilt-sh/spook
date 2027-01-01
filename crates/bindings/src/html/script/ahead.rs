//! Scripts that are parsed in other threads while they wait for their turn.
//!
//! When and in which order they run stays the same: a script whose turn comes
//! before a thread got to it is parsed here, and one that a thread is at is
//! waited for, which takes no longer than to start over.

use crate::jobs::Jobs;
use spook_js::ParsedScript;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// Smaller ones are parsed sooner than another thread hears of them.
const SMALL: usize = 16 << 10;

/// How much text may wait as syntax trees, which take several times as much.
const ROOM: usize = 24 << 20;

enum State {
    Waiting,
    Started,
    /// Nothing if it has to be parsed again to know what is wrong.
    Done(Option<Box<ParsedScript>>),
    Taken,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn work(&self, text: Arc<str>) {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if !matches!(*state, State::Waiting) {
                return;
            }
            *state = State::Started;
        }
        // Whoever waits has to hear of the end in any case.
        let parsed = std::panic::catch_unwind(|| ParsedScript::new(text).map(Box::new));
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*state, State::Started) {
            *state = State::Done(parsed.unwrap_or_default());
        }
        drop(state);
        self.changed.notify_all();
    }
}

/// A script that another thread may parse. Dropping it lets go of the tree.
pub struct Ahead {
    shared: Arc<Shared>,
    used: Rc<Cell<usize>>,
    length: usize,
}

impl Ahead {
    /// Lets a thread parse `text` if that is worth it. `used` counts the text
    /// of all that wait.
    pub fn start(jobs: &Jobs, text: &Arc<str>, used: &Rc<Cell<usize>>) -> Option<Self> {
        let length = text.len();
        if length < SMALL || used.get() + length > ROOM {
            return None;
        }
        used.set(used.get() + length);
        let shared = Arc::new(Shared { state: Mutex::new(State::Waiting), changed: Condvar::new() });
        let (theirs, text) = (shared.clone(), text.clone());
        jobs.help(move || theirs.work(text));
        Some(Self { shared, used: used.clone(), length })
    }

    /// The script, if a thread parsed it or is about to be done with it.
    pub fn take(self) -> Option<ParsedScript> {
        let state = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        let is_started = |state: &mut State| matches!(state, State::Started);
        let mut state =
            self.shared.changed.wait_while(state, is_started).unwrap_or_else(PoisonError::into_inner);
        let found = std::mem::replace(&mut *state, State::Taken);
        drop(state);
        match found {
            State::Done(parsed) => parsed.map(|parsed| *parsed),
            _ => None,
        }
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.used.set(self.used.get() - self.length);
        *self.shared.state.lock().unwrap_or_else(PoisonError::into_inner) = State::Taken;
    }
}
