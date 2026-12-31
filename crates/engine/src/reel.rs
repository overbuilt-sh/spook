//! Pictures whose frames follow each other. The next one is decoded in the
//! background while the last is shown.

use crate::network::{Signal, Workers};
use crate::onlookers::Onlookers;
use spook_graphics::{Animation, Bitmap};
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// How far behind one can be and still show all frames sooner to catch up.
const LATE: Duration = Duration::from_millis(250);

pub struct Reel {
    /// What there is where nothing can move.
    pub still: Arc<Bitmap>,
    now: RefCell<Arc<Bitmap>>,
    state: RefCell<State>,
    pub onlookers: Onlookers,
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
        #[cfg(test)]
        tests::NEW.set(tests::NEW.get() + 1);
        let still = Arc::new(still);
        Self {
            now: still.clone().into(),
            still,
            state: State::New(animation.into()).into(),
            onlookers: Onlookers::default(),
        }
    }

    /// What to draw now.
    pub fn draw(&self) -> Arc<Bitmap> {
        self.onlookers.add();
        self.now.borrow().clone()
    }

    pub fn is_over(&self) -> bool {
        matches!(*self.state.borrow(), State::Over)
    }

    /// Whether the next frame is being made for somebody.
    pub fn is_decoding(&self) -> bool {
        self.onlookers.is_seen() && matches!(*self.state.borrow(), State::Decoding(..))
    }

    /// How much memory it takes, with the frame that is being made.
    pub fn bytes(&self) -> usize {
        self.still.bytes() * if self.is_over() { 2 } else { 4 }
    }

    /// When there is something to do, if nothing else wakes the page.
    pub fn due(&self) -> Option<Instant> {
        if !self.onlookers.is_seen() {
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
        if !self.onlookers.is_seen() {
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
    #[cfg(test)]
    tests::MADE.set(tests::MADE.get() + 1);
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

#[cfg(test)]
pub mod tests {
    use crate::Page;
    use crate::unseen::tests::SOUGHT;
    use std::cell::Cell;
    use std::time::Duration;

    thread_local! {
        /// How many pictures with frames there were.
        pub static NEW: Cell<u64> = const { Cell::new(0) };
        /// How many frames of them were asked for.
        pub static MADE: Cell<u64> = const { Cell::new(0) };
    }

    const LONG: Duration = Duration::from_secs(5);

    /// The address of a GIF with one pixel that is red and lime in turn, for ever or
    /// once.
    pub fn gif(is_endless: bool) -> String {
        let mut file = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\xff\0".to_vec();
        if is_endless {
            file.extend(b"!\xff\x0bNETSCAPE2.0\x03\x01\0\0\0");
        }
        for pixel in [0x44, 0x4c] {
            file.extend(b"!\xf9\x04\0\x02\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02");
            file.extend([pixel, 1, 0]);
        }
        file.push(b';');
        let bytes: String = file.iter().map(|byte| format!("%{byte:02x}")).collect();
        format!("data:image/gif,{bytes}")
    }

    /// Goes on as a window does, which shows all that is new.
    pub fn show(page: &mut Page, limit: Duration, mut is_done: impl FnMut() -> bool) {
        page.run_until(limit, &mut |page| {
            page.scene(1.0);
            is_done()
        });
    }

    #[test]
    fn pictures_only_move_where_somebody_sees_them() {
        let gif = gif(true);
        let image = format!("<img src='{gif}' style='width:9px;height:9px'>");
        let behind = format!("<div style='width:9px;height:9px;background:url({gif})'></div>");
        let tall = "<p style='height:3000px'></p>";
        let turning = "<style>@keyframes turn { to { rotate: 360deg } }</style>
            <p style='width:9px;height:9px;animation:turn 1s infinite'></p>";
        let moved = "<div style='margin-left:5000px;transform:translateX(-5000px)'>";
        let small = "<div style='height:50px;overflow:auto'><p style='height:300px'></p>";
        for (html, moves) in [
            (image.clone(), true),
            (behind.clone(), true),
            (format!("{moved}{image}</div>"), true),
            (format!("{tall}{image}"), false),
            (format!("{tall}{behind}"), false),
            // Something else that moves does not bring them into view.
            (format!("{turning}{tall}{image}"), false),
            // This is in the window, but in a box that scrolls.
            (format!("{small}{image}</div>"), false),
        ] {
            let (new, made) = (NEW.get(), MADE.get());
            let mut page = Page::new(400.0, 600.0);
            page.load_html(&format!("<!doctype html>{html}"), None);
            show(&mut page, LONG, || NEW.get() > new);
            if moves {
                show(&mut page, LONG, || MADE.get() >= made + 3);
                assert!(MADE.get() >= made + 3, "{html}");
                // It is known by now where it is.
                let sought = SOUGHT.get();
                show(&mut page, LONG, || MADE.get() >= made + 6);
                assert_eq!(SOUGHT.get(), sought, "{html}");
            } else {
                show(&mut page, Duration::from_millis(200), || false);
                assert_eq!(MADE.get(), made, "{html}");
            }
        }
    }

    #[test]
    fn drawings_out_of_sight_wake_nothing() {
        let image = "<img src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>\
            <rect width='9' height='9'><animate attributeName='width' from='0' to='9' dur='1s' \
            repeatCount='indefinite'/></rect></svg>\">";
        for (html, moves) in
            [(image.to_owned(), true), (format!("<p style='height:3000px'></p>{image}"), false)]
        {
            let mut page = Page::new(400.0, 600.0);
            page.load_html(&format!("<!doctype html>{html}"), None);
            show(&mut page, Duration::from_millis(300), || false);
            assert_eq!(page.is_at_rest(), !moves, "{html}");
        }
    }
}
