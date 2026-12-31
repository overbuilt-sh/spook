//! Pictures whose frames follow each other. The next one is decoded in the
//! background while the last is shown.

use crate::network::{Signal, Workers};
use crate::onlookers::Onlookers;
use crate::room::{ROOM, Share};
use spook_graphics::{Animation, Bitmap};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// How far behind one can be and still show all frames sooner to catch up.
const LATE: Duration = Duration::from_millis(250);

/// How many frames one that moves has in memory: the one that shows, the next,
/// the one that it draws on, and what the decoder needs.
const PARTS: usize = 4;

pub struct Reel {
    /// What there is where nothing can move.
    pub still: Arc<Bitmap>,
    now: RefCell<Arc<Bitmap>>,
    state: RefCell<State>,
    pub onlookers: Onlookers,
    /// Whether it found no room for its frames.
    is_waiting: Cell<bool>,
    /// The sizes of the file and of one frame.
    sizes: [usize; 2],
}

struct Next {
    animation: Box<Animation>,
    share: Share,
    bitmap: Bitmap,
    delay: Duration,
}

/// What came of asking for a frame.
enum Made {
    Frame(Box<Next>),
    /// There are no more. If nobody has the last one, it is here.
    End(Box<Animation>, Share, Option<Bitmap>),
    /// Nobody wanted it anymore.
    Nothing(Box<Animation>),
}

enum State {
    /// Nothing is in memory but the first picture and the file.
    Resting(Box<Animation>),
    /// With when it is to be shown, and whether anyone still wants it.
    Decoding(Receiver<Made>, Instant, Arc<AtomicBool>),
    Ready(Box<Next>, Instant),
    /// The last frame stays.
    Over(Box<Animation>, Share),
    /// Its decoder failed.
    Broken,
}

impl Made {
    /// Lets go of all but the file.
    fn rest(self) -> State {
        let mut animation = match self {
            Self::Frame(next) => next.animation,
            Self::End(animation, ..) | Self::Nothing(animation) => animation,
        };
        animation.rewind();
        State::Resting(animation)
    }
}

impl Reel {
    pub fn new(still: Bitmap, animation: Animation) -> Self {
        #[cfg(test)]
        tests::NEW.set(tests::NEW.get() + 1);
        let still = Arc::new(still);
        Self {
            now: still.clone().into(),
            still,
            sizes: [animation.file_bytes(), animation.frame_bytes()],
            state: State::Resting(animation.into()).into(),
            onlookers: Onlookers::default(),
            is_waiting: Cell::new(false),
        }
    }

    /// What to draw now.
    pub fn draw(&self) -> Arc<Bitmap> {
        self.onlookers.add();
        self.now.borrow().clone()
    }

    /// Whether the next frame is being made for somebody.
    pub fn is_decoding(&self) -> bool {
        self.onlookers.is_seen() && matches!(*self.state.borrow(), State::Decoding(..))
    }

    /// How much memory it takes, with the frame that is being made.
    pub fn bytes(&self) -> usize {
        let [file, frame] = self.sizes;
        let parts = match &*self.state.borrow() {
            State::Resting(_) | State::Broken => 0,
            State::Decoding(..) => PARTS * frame,
            State::Ready(next, _) => next.share.bytes(),
            State::Over(_, share) => share.bytes(),
        };
        self.still.bytes() + file + parts
    }

    /// Whether it needs a frame, where somebody sees it or soon may. That it ended
    /// has to show at once then.
    fn is_wanted(&self, state: &State) -> bool {
        let is_ended = matches!(state, State::Resting(animation) if animation.is_over());
        self.onlookers.is_seen() || is_ended && !self.onlookers.is_away()
    }

    /// When there is something to do, if nothing else wakes the page.
    pub fn due(&self) -> Option<Instant> {
        let state = self.state.borrow();
        if !self.is_wanted(&state) {
            return None;
        }
        match &*state {
            // The page is woken once there is room.
            State::Resting(_) => (!self.is_waiting.get()).then(Instant::now),
            State::Ready(_, due) => Some(*due),
            State::Decoding(..) | State::Over(..) | State::Broken => None,
        }
    }

    /// Goes on if it is time. Returns whether it looks different now.
    pub fn advance(&self, workers: &Workers, signal: &Arc<Signal>) -> bool {
        let mut state = self.state.borrow_mut();
        let (is_seen, is_wanted) = (self.onlookers.is_seen(), self.is_wanted(&state));
        let now = Instant::now();
        let (after, is_new) = match std::mem::replace(&mut *state, State::Broken) {
            State::Resting(animation) if is_wanted => (self.start(animation, now, workers, signal), false),
            State::Decoding(receiver, due, is_awaited) => match receiver.try_recv() {
                Ok(made) if !is_awaited.load(Ordering::Relaxed) => (made.rest(), false),
                Ok(Made::Frame(next)) if is_seen => self.show(next, due, now, workers, signal),
                Ok(Made::Frame(next)) => (State::Ready(next, due), false),
                Ok(Made::End(animation, share, last)) => {
                    let is_new = last.is_some();
                    if let Some(last) = last {
                        self.now.replace(last.into());
                    }
                    (State::Over(animation, share), is_new)
                }
                Ok(made @ Made::Nothing(_)) => (made.rest(), false),
                Err(TryRecvError::Empty) => (State::Decoding(receiver, due, is_awaited), false),
                Err(TryRecvError::Disconnected) => (State::Broken, false),
            },
            State::Ready(next, due) if is_seen => self.show(next, due, now, workers, signal),
            state => (state, false),
        };
        *state = after;
        is_new
    }

    /// Lets go of all frames, as nobody sees them. They are made again from the file
    /// once somebody does. Returns whether there were any.
    pub fn rest(&self) -> bool {
        self.is_waiting.set(false);
        let mut state = self.state.borrow_mut();
        let (after, had_any) = match std::mem::replace(&mut *state, State::Broken) {
            State::Decoding(receiver, due, is_awaited) => {
                // Where that has not begun, it does not even draw it now.
                let had_any = is_awaited.swap(false, Ordering::Relaxed);
                match receiver.try_recv() {
                    Ok(made) => (made.rest(), had_any),
                    Err(TryRecvError::Empty) => (State::Decoding(receiver, due, is_awaited), had_any),
                    Err(TryRecvError::Disconnected) => (State::Broken, false),
                }
            }
            State::Ready(next, _) => (Made::Frame(next).rest(), true),
            State::Over(animation, _) => (State::Resting(animation), true),
            state => (state, false),
        };
        *state = after;
        if had_any {
            self.now.replace(self.still.clone());
        }
        had_any
    }

    fn start(
        &self,
        animation: Box<Animation>,
        now: Instant,
        workers: &Workers,
        signal: &Arc<Signal>,
    ) -> State {
        let share = ROOM.take(signal, PARTS * self.sizes[1]);
        self.is_waiting.set(share.is_none());
        match share {
            Some(share) => decode(animation, share, now, workers, signal),
            None => State::Resting(animation),
        }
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
        let Next { animation, share, bitmap, delay } = *next;
        self.now.replace(bitmap.into());
        let since = if now - due > LATE { now } else { due };
        (decode(animation, share, since + delay, workers, signal), true)
    }
}

/// Has the next frame made, which is to be shown at `due`.
fn decode(
    animation: Box<Animation>,
    share: Share,
    due: Instant,
    workers: &Workers,
    signal: &Arc<Signal>,
) -> State {
    #[cfg(test)]
    tests::MADE.set(tests::MADE.get() + 1);
    let (sender, receiver) = channel();
    let is_awaited = Arc::new(AtomicBool::new(true));
    let (signal, is_wanted) = (signal.clone(), is_awaited.clone());
    workers.run(move || {
        let made = make(animation, share, &|| is_wanted.load(Ordering::Relaxed));
        // Nobody waits for it if the page is gone.
        if sender.send(made).is_ok() {
            signal.wake();
        }
    });
    State::Decoding(receiver, due, is_awaited)
}

fn make(mut animation: Box<Animation>, mut share: Share, is_wanted: &dyn Fn() -> bool) -> Made {
    if is_wanted() {
        let frame = animation.frame_bytes();
        if animation.is_over() {
            let last = animation.last();
            share.shrink(frame);
            return Made::End(animation, share, last);
        }
        let Some((bitmap, delay)) = animation.advance() else {
            animation.end();
            share.shrink(frame);
            return Made::End(animation, share, None);
        };
        if is_wanted() {
            return Made::Frame(Next { animation, share, bitmap, delay }.into());
        }
    }
    animation.rewind();
    Made::Nothing(animation)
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
            (format!("<div style='visibility:hidden'>{image}</div>"), false),
            (format!("<div style='opacity:0'>{image}</div>"), false),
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

    /// Fading needs no new painting.
    #[test]
    fn pictures_move_again_once_they_show() {
        for (hidden, shown) in [
            ("opacity: 0", "opacity: 1"),
            ("opacity: 0", "opacity: 1; transition: opacity 0.1s"),
            ("visibility: hidden", "visibility: visible"),
            ("margin-top: 3000px", "margin-top: 0"),
        ] {
            let mut page = Page::new(400.0, 600.0);
            let image = format!("<img src='{}' style='width:9px;height:9px'>", gif(true));
            page.load_html(&format!("<!doctype html><script></script><div id=box>{image}</div>"), None);
            for _ in 0..2 {
                let made = MADE.get();
                show(&mut page, LONG, || MADE.get() >= made + 3);
                assert!(MADE.get() >= made + 3, "{shown}");
                page.evaluate(&format!("box.style.cssText = '{hidden}'")).unwrap();
                show(&mut page, Duration::from_millis(100), || false);
                let made = MADE.get();
                show(&mut page, Duration::from_millis(100), || false);
                assert_eq!(MADE.get(), made, "{hidden}");
                page.evaluate(&format!("box.style.cssText = '{shown}'")).unwrap();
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

    #[test]
    fn frames_that_nobody_sees_are_let_go() {
        for is_endless in [true, false] {
            let image = format!("<img src='{}' style='width:9px;height:9px'>", gif(is_endless));
            let mut page = Page::new(400.0, 600.0);
            page.load_html(&format!("<!doctype html>{image}<p style='height:5000px'></p>"), None);
            let bytes = |page: &Page| page.view().picture_bytes();
            let color = |page: &mut Page| {
                let mut pixels = vec![0; 400 * 600 * 4];
                assert!(page.render(&mut pixels, 400, 600, 1.0));
                let at = (12 * 400 + 12) * 4;
                [pixels[at], pixels[at + 1]]
            };
            let play = |page: &mut Page| {
                let made = MADE.get();
                match is_endless {
                    true => show(page, LONG, || MADE.get() >= made + 3),
                    false => page.run_until(LONG, &mut |page| {
                        page.scene(1.0);
                        MADE.get() > made && page.is_at_rest()
                    }),
                }
                assert!(MADE.get() > made);
                assert!(is_endless || color(page) == [0, 255]);
                bytes(page)
            };
            let used = play(&mut page);
            page.scroll_to(3000.0);
            show(&mut page, Duration::from_millis(100), || false);
            assert!(bytes(&page) < used && page.is_at_rest());
            let made = MADE.get();
            show(&mut page, Duration::from_millis(100), || false);
            assert_eq!(MADE.get(), made);
            page.scroll_to(0.0);
            let used = play(&mut page);
            page.set_hidden(true);
            page.run_until(Duration::from_millis(100), &mut |_| false);
            assert!(bytes(&page) < used && page.is_at_rest());
            page.set_hidden(false);
            play(&mut page);
        }
    }
}
