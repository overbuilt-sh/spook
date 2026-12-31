//! When pages go on, and when the window is drawn.
//!
//! Systems hand out all messages before they ask for a drawing, and a busy page
//! sends itself the next message while it handles one. So a message only notes
//! that there is something to do. Pages get one turn in each round of the event
//! loop, and in between there is always room for a frame.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The least time from one frame to the next.
const SHORTEST: Duration = Duration::from_millis(8);
/// The same while pages have more to do.
const FRAME: Duration = Duration::from_millis(16);
/// The longest that busy pages keep a frame waiting.
const LONGEST: Duration = Duration::from_millis(100);

pub struct Frames {
    /// Whether pages have something to do.
    is_woken: Arc<AtomicBool>,
    /// Whether there is something new to show.
    is_stale: bool,
    /// Whether a frame was asked for that did not come yet, as in a window that
    /// is hidden.
    is_asked: bool,
    /// When the last frame began, and how long it took.
    last: Option<(Instant, Duration)>,
    /// When something that the user did was last drawn.
    answered: Option<Instant>,
    /// Tells the time.
    now: fn() -> Instant,
}

/// What to do at the end of a round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Draw,
    /// Wait for something to happen, or for this time.
    Wait(Option<Instant>),
}

impl Frames {
    /// Pages set `is_woken` when they have something to do.
    pub fn new(is_woken: Arc<AtomicBool>) -> Self {
        Self { is_woken, is_stale: false, is_asked: false, last: None, answered: None, now: Instant::now }
    }

    /// Notes that there is something to show, though not at once.
    pub fn changed(&mut self) {
        self.is_stale = true;
    }

    /// Ends a round of the event loop. `poll` gives pages a turn, and returns
    /// whether that changed what there is to see.
    pub fn turn(&mut self, poll: impl FnOnce() -> bool) -> Next {
        if self.is_woken.swap(false, Ordering::AcqRel) {
            self.is_stale |= poll();
        }
        if !self.is_stale || self.is_asked {
            return Next::Wait(None);
        }
        let due = self.due(self.is_woken.load(Ordering::Acquire));
        match due.filter(|due| *due > (self.now)()) {
            Some(due) => Next::Wait(Some(due)),
            None => {
                self.is_asked = true;
                Next::Draw
            }
        }
    }

    /// The same if what the user did is to be shown. That does not wait for other
    /// frames, but only so many of these are drawn in a second.
    pub fn answer(&mut self) -> Next {
        let now = (self.now)();
        match self.answered.map(|at| at + SHORTEST).filter(|due| *due > now) {
            Some(due) => Next::Wait(Some(due)),
            None => {
                (self.answered, self.is_asked) = (Some(now), true);
                Next::Draw
            }
        }
    }

    /// When the next frame can be drawn, or `None` for the first. Drawing takes
    /// no more than half of the time from pages that are busy.
    fn due(&self, is_busy: bool) -> Option<Instant> {
        let (start, took) = self.last?;
        Some(start + if is_busy { FRAME.max(took + took.min(LONGEST)) } else { SHORTEST })
    }

    /// Whether a frame was asked for that did not come yet. If not, it is the
    /// system that wants one.
    pub fn is_asked(&self) -> bool {
        self.is_asked
    }

    /// Has the next frame come as soon as there is something new.
    pub fn hurry(&mut self) {
        self.last = None;
    }

    /// Has a frame come whatever became of the one that was asked for. Systems can
    /// forget about that while nobody sees the window.
    pub fn again(&mut self) {
        (self.is_stale, self.is_asked) = (true, false);
    }

    /// Notes that everything was drawn, from `start` until now.
    pub fn drawn(&mut self, start: Instant) {
        (self.is_stale, self.is_asked) = (false, false);
        self.last = Some((start, (self.now)().saturating_duration_since(start)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// Only goes on when a test says so, however busy the machine is.
        static CLOCK: Cell<Instant> = Cell::new(Instant::now());
    }

    fn pass(time: Duration) {
        CLOCK.set(CLOCK.get() + time);
    }

    #[test]
    fn answers_only_wait_for_others() {
        let is_woken = Arc::new(AtomicBool::new(true));
        let mut frames = Frames { now: || CLOCK.get(), ..Frames::new(is_woken.clone()) };
        // Something moves on a page with more to do.
        assert_eq!(frames.turn(|| true), Next::Draw);
        frames.drawn(CLOCK.get());
        pass(Duration::from_millis(1));
        is_woken.store(true, Ordering::Release);
        assert_eq!(frames.answer(), Next::Draw);
        frames.drawn(CLOCK.get());
        pass(Duration::from_millis(3));
        assert_eq!(frames.answer(), Next::Wait(Some(CLOCK.get() + Duration::from_millis(5))));
        pass(Duration::from_millis(5));
        assert_eq!(frames.answer(), Next::Draw);
    }

    #[test]
    fn busy_pages_do_not_put_frames_off() {
        let is_woken = Arc::new(AtomicBool::new(true));
        let mut frames = Frames { now: || CLOCK.get(), ..Frames::new(is_woken.clone()) };
        // Each turn asks for the next one, as pages do while they load.
        let work = |frames: &mut Frames| {
            frames.turn(|| {
                pass(Duration::from_millis(2));
                is_woken.store(true, Ordering::Release);
                true
            })
        };
        assert_eq!(work(&mut frames), Next::Draw);
        for _ in 0..10 {
            let start = CLOCK.get();
            pass(Duration::from_millis(4));
            frames.drawn(start);
            // The next one comes once it is due, and pages have turns until then.
            for _ in 0..5 {
                assert_eq!(work(&mut frames), Next::Wait(Some(start + FRAME)));
            }
            assert_eq!(work(&mut frames), Next::Draw);
        }
    }

    #[test]
    fn slow_frames_leave_time_for_pages() {
        let mut frames = Frames::new(Arc::default());
        let start = Instant::now();
        let slow = Duration::from_millis(40);
        frames.last = Some((start, slow));
        assert_eq!(frames.due(true), Some(start + 2 * slow));
        assert_eq!(frames.due(false), Some(start + SHORTEST));
        frames.last = Some((start, Duration::from_secs(1)));
        assert_eq!(frames.due(true), Some(start + Duration::from_secs(1) + LONGEST));
    }

    #[test]
    fn nothing_new_needs_no_frame() {
        let is_woken = Arc::new(AtomicBool::new(true));
        let mut frames = Frames::new(is_woken.clone());
        assert_eq!(frames.turn(|| false), Next::Wait(None));
        // Nobody woke the pages, so they get no turn.
        assert_eq!(frames.turn(|| unreachable!()), Next::Wait(None));
        frames.changed();
        assert_eq!(frames.turn(|| unreachable!()), Next::Draw);
        // Once is enough, however long it takes to come.
        assert_eq!(frames.turn(|| unreachable!()), Next::Wait(None));
        frames.drawn(Instant::now());
        assert_eq!(frames.turn(|| unreachable!()), Next::Wait(None));
    }

    #[test]
    fn frames_that_never_came_are_asked_for_again() {
        let mut frames = Frames::new(Arc::default());
        frames.changed();
        assert_eq!(frames.turn(|| false), Next::Draw);
        // The window was hidden before that came, and now it is seen again.
        frames.changed();
        assert_eq!(frames.turn(|| false), Next::Wait(None));
        frames.again();
        assert!(!frames.is_asked());
        assert_eq!(frames.turn(|| false), Next::Draw);
        frames.drawn(Instant::now());
        assert_eq!(frames.turn(|| false), Next::Wait(None));
    }
}
