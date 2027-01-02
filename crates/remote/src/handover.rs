//! Answers of servers that turn out to be for a page of another process. Nothing of
//! them goes to the process that asked. The browser keeps them until the right one
//! asks, so that nothing is sent twice.

use crate::lock;
use crate::rules::Home;
use spook_net::{Contents, Event, Loading, Tell, Url};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long an answer waits for a process.
const PATIENCE: Duration = Duration::from_secs(60);
/// How many bodies of forms wait, which are mostly files that stay where they are.
const MAX_BODIES: usize = 10;
/// How many can wait. More only come from who is up to something.
const MAX: usize = 100;

/// All answers that wait, for all processes of a browser. Each process has its own
/// number in this.
#[derive(Clone, Default)]
pub struct Handover {
    all: Arc<Mutex<All>>,
    process: u64,
}

#[derive(Default)]
struct All {
    last: u64,
    waiting: HashMap<u64, Waiting>,
    /// What forms send, for the process that will ask with it.
    bodies: VecDeque<(u64, Url, Contents)>,
}

struct Waiting {
    /// The process that asked.
    from: u64,
    url: Url,
    since: Instant,
    passage: Arc<Passage>,
}

impl fmt::Debug for Handover {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Handover({})", self.process)
    }
}

impl Handover {
    /// The same for a process with this number.
    pub fn of(&self, process: u64) -> Self {
        Self { all: self.all.clone(), process }
    }

    /// Keeps an answer, and returns its number.
    pub(crate) fn keep(&self, url: Url, passage: Arc<Passage>) -> u64 {
        let mut all = lock(&self.all);
        all.last += 1;
        let number = all.last;
        let mut over: Vec<Waiting> =
            all.waiting.extract_if(|_, old| old.since.elapsed() > PATIENCE).map(|(_, old)| old).collect();
        if all.waiting.len() >= MAX
            && let Some(oldest) = all.waiting.keys().min().copied()
        {
            over.extend(all.waiting.remove(&oldest));
        }
        all.waiting.insert(number, Waiting { from: self.process, url, since: Instant::now(), passage });
        drop(all);
        // This stops them.
        drop(over);
        number
    }

    pub(crate) fn keep_body(&self, to: Url, body: Contents) -> u64 {
        let mut all = lock(&self.all);
        all.last += 1;
        let number = all.last;
        if all.bodies.len() == MAX_BODIES {
            all.bodies.pop_front();
        }
        all.bodies.push_back((number, to, body));
        number
    }

    /// A body, for whoever it is for.
    pub(crate) fn body(&self, number: u64, home: &Home) -> Option<Contents> {
        let bodies = &mut lock(&self.all).bodies;
        let is_it =
            |(own, to, _): &(u64, Url, Contents)| *own == number && Home::of(to).as_ref() == Some(home);
        let at = bodies.iter().position(is_it)?;
        bodies.remove(at).map(|(.., body)| body)
    }

    /// Where an answer is from that this process asked for.
    pub fn url(&self, number: u64) -> Option<Url> {
        let all = lock(&self.all);
        all.waiting.get(&number).filter(|waiting| waiting.from == self.process).map(|it| it.url.clone())
    }

    /// Gives an answer to whoever it is for, if that is who asks.
    pub(crate) fn take(&self, number: u64, home: &Home, tell: Tell) -> Result<Loading, Tell> {
        let waiting = {
            let mut all = lock(&self.all);
            match all.waiting.get(&number) {
                Some(waiting) if Home::of(&waiting.url).as_ref() == Some(home) => all.waiting.remove(&number),
                _ => None,
            }
        };
        let Some(Waiting { passage, .. }) = waiting else { return Err(tell) };
        passage.open(tell);
        Ok(Loading::new(move || passage.stop()))
    }
}

/// What arrives of an answer, and who hears of it.
#[derive(Default)]
pub(crate) struct Passage {
    end: Mutex<End>,
    loading: Mutex<Option<Loading>>,
}

enum End {
    Kept(Vec<Event>),
    Open(Tell),
    Over,
}

impl Default for End {
    fn default() -> Self {
        Self::Kept(Vec::new())
    }
}

impl Passage {
    pub(crate) fn push(&self, event: Event) {
        let is_last = matches!(event, Event::End(_));
        match &mut *lock(&self.end) {
            End::Kept(events) => events.push(event),
            End::Open(tell) => tell(event),
            End::Over => {}
        }
        if is_last {
            // This runs on what would be stopped.
            self.finish();
        }
    }

    fn finish(&self) {
        let loading = lock(&self.loading).take();
        if let Some(loading) = loading {
            loading.detach();
        }
    }

    /// Without anyone who has this, the answer stops.
    pub(crate) fn set_loading(&self, loading: Loading) {
        *lock(&self.loading) = Some(loading);
    }

    fn open(&self, mut tell: Tell) {
        let mut end = lock(&self.end);
        if let End::Kept(events) = &mut *end {
            std::mem::take(events).into_iter().for_each(&mut tell);
        }
        *end = End::Open(tell);
    }

    fn stop(&self) {
        *lock(&self.end) = End::Over;
        let loading = lock(&self.loading).take();
        drop(loading);
    }
}
