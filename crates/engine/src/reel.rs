//! Pictures whose frames follow each other. The next one is decoded in the
//! background while the last is shown.

use crate::network::{Signal, Workers, lock};
use crate::onlookers::Onlookers;
use crate::room::{ROOM, Share};
use spook_css::PictureMotion;
use spook_dom::NodeId;
use spook_graphics::{Animation, Bitmap};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How far behind one can be and still show all frames sooner to catch up.
const LATE: Duration = Duration::from_millis(250);

/// How many frames one that moves has in memory: the one that shows, the next,
/// the one that it draws on, and what the decoder needs.
const PARTS: usize = 4;

/// More boxes than this are not known, and start over with the first frame.
const MAX_PLACES: usize = 4096;

/// What shows a picture: the box of an element, or one of its parts.
pub type Place = (Option<NodeId>, bool);

pub struct Reel {
    /// What there is where nothing can move.
    pub still: Arc<Bitmap>,
    now: RefCell<Arc<Bitmap>>,
    state: RefCell<State>,
    /// The frames that boxes stopped at, and those boxes that it moves in.
    held: RefCell<HashMap<Place, Option<Arc<Bitmap>>>>,
    pub onlookers: Onlookers,
    /// Whether it found no room for its frames.
    is_waiting: Cell<bool>,
    /// Whether nobody saw it for a while since its last frame.
    was_unseen: Cell<bool>,
    /// The sizes of the file and of one frame.
    sizes: [usize; 2],
}

struct Next {
    animation: Box<Animation>,
    share: Share,
    bitmap: Bitmap,
    /// When the first frame showed, or would have.
    begun: Instant,
    /// When this one shows, from then on.
    span: Range<Duration>,
}

/// What came of asking for a frame.
enum Made {
    Frame(Box<Next>),
    /// There are no more. If nobody has the last one, it is here.
    End(Box<Animation>, Share, Option<Bitmap>),
    /// Nobody wanted it anymore.
    Nothing(Box<Animation>, Instant),
}

enum State {
    /// Nothing is in memory but the first picture and the file. If it moved before,
    /// this is when the first frame showed, or would have.
    Resting(Box<Animation>, Option<Instant>),
    /// With whether anyone still wants it.
    Decoding(Receiver<Made>, Arc<Mutex<bool>>),
    Ready(Box<Next>),
    /// The last frame stays.
    Over(Box<Animation>, Share),
    /// Its decoder failed.
    Broken,
}

impl Next {
    fn due(&self) -> Instant {
        self.begun + self.span.start
    }
}

impl Made {
    /// Lets go of all but the file, and of when its first frame showed.
    fn without_frames(self) -> (Box<Animation>, Instant) {
        match self {
            Self::Frame(next) => {
                let Next { mut animation, begun, .. } = *next;
                let after = animation.rewind();
                (animation, begun + after)
            }
            // It does not matter for one that is over.
            Self::End(animation, ..) => (animation, Instant::now()),
            Self::Nothing(animation, begun) => (animation, begun),
        }
    }

    fn rest(self) -> State {
        let (animation, begun) = self.without_frames();
        State::Resting(animation, Some(begun))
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
            state: State::Resting(animation.into(), None).into(),
            held: RefCell::default(),
            onlookers: Onlookers::default(),
            is_waiting: Cell::new(false),
            was_unseen: Cell::new(false),
        }
    }

    /// What to draw now.
    pub fn draw(&self) -> Arc<Bitmap> {
        self.onlookers.add();
        self.now.borrow().clone()
    }

    /// The frame that a box keeps, if it does not move there.
    pub fn held(&self, place: Place, motion: PictureMotion) -> Option<Arc<Bitmap>> {
        let mut held = self.held.borrow_mut();
        if held.len() >= MAX_PLACES && !held.contains_key(&place) {
            held.clear();
        }
        let frame = match motion {
            PictureMotion::Running => None,
            PictureMotion::Stopped => Some(self.still.clone()),
            PictureMotion::Paused => Some(match held.get(&place) {
                Some(Some(frame)) => return Some(frame.clone()),
                Some(None) => self.now.borrow().clone(),
                // It never moved there.
                None => self.still.clone(),
            }),
        };
        held.insert(place, frame.clone());
        frame
    }

    /// Whether the next frame is being made for somebody.
    pub fn is_decoding(&self) -> bool {
        self.onlookers.is_seen() && matches!(*self.state.borrow(), State::Decoding(..))
    }

    /// Whether somebody would see it move if there was room for its frames.
    pub fn is_waiting(&self) -> bool {
        self.is_waiting.get() && self.onlookers.is_seen()
    }

    /// How much memory it takes, with the frame that is being made.
    pub fn bytes(&self) -> usize {
        let [file, frame] = self.sizes;
        let parts = match &*self.state.borrow() {
            State::Resting(..) | State::Broken => 0,
            State::Decoding(..) => PARTS * frame,
            State::Ready(next) => next.share.bytes(),
            State::Over(_, share) => share.bytes(),
        };
        self.still.bytes() + file + parts
    }

    /// Whether it needs a frame, where somebody sees it or soon may. That it ended
    /// has to show at once then.
    fn is_wanted(&self, state: &State) -> bool {
        let is_ended = matches!(state, State::Resting(animation, _) if animation.is_over());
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
            State::Resting(..) => (!self.is_waiting.get()).then(Instant::now),
            State::Ready(next) => Some(next.due()),
            State::Decoding(..) | State::Over(..) | State::Broken => None,
        }
    }

    /// Goes on if it is time. Returns whether it looks different now.
    pub fn advance(&self, workers: &Workers, signal: &Arc<Signal>) -> bool {
        let mut state = self.state.borrow_mut();
        let (is_seen, is_wanted) = (self.onlookers.is_seen(), self.is_wanted(&state));
        if !is_seen {
            self.was_unseen.set(true);
        }
        let (after, is_new) = match std::mem::replace(&mut *state, State::Broken) {
            State::Resting(animation, begun) if is_wanted => {
                (self.start(animation, begun, workers, signal), false)
            }
            State::Decoding(receiver, is_awaited) => match receiver.try_recv() {
                Ok(made) if !*lock(&is_awaited) => (made.rest(), false),
                Ok(Made::Frame(next)) if is_seen => self.show(next, workers, signal),
                Ok(Made::Frame(next)) => (State::Ready(next), false),
                Ok(Made::End(animation, share, last)) => {
                    let is_new = last.is_some();
                    if let Some(last) = last {
                        self.now.replace(last.into());
                    }
                    (State::Over(animation, share), is_new)
                }
                Ok(made @ Made::Nothing(..)) => (made.rest(), false),
                Err(TryRecvError::Empty) => (State::Decoding(receiver, is_awaited), false),
                Err(TryRecvError::Disconnected) => (State::Broken, false),
            },
            State::Ready(next) if is_seen => self.show(next, workers, signal),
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
            State::Decoding(receiver, is_awaited) => {
                // Where that has not begun, it does not even draw it now. What is made
                // after this has no frames, as nobody may come for them.
                let had_any = std::mem::replace(&mut *lock(&is_awaited), false);
                match receiver.try_recv() {
                    Ok(made) => (made.rest(), had_any),
                    Err(TryRecvError::Empty) => (State::Decoding(receiver, is_awaited), had_any),
                    Err(TryRecvError::Disconnected) => (State::Broken, false),
                }
            }
            State::Ready(next) => (Made::Frame(next).rest(), true),
            State::Over(animation, _) => (State::Resting(animation, None), true),
            state => (state, false),
        };
        *state = after;
        if had_any {
            self.now.replace(self.still.clone());
        }
        had_any
    }

    /// The same if nobody sees it now, for others that somebody does see. One that
    /// ended keeps its last frame, as it would only make that again.
    pub fn give_way(&self) -> bool {
        let is_ready = matches!(*self.state.borrow(), State::Ready(_));
        is_ready && !self.onlookers.is_seen() && self.rest()
    }

    fn start(
        &self,
        animation: Box<Animation>,
        begun: Option<Instant>,
        workers: &Workers,
        signal: &Arc<Signal>,
    ) -> State {
        let share = ROOM.take(signal, PARTS * self.sizes[1]);
        self.is_waiting.set(share.is_none());
        let Some(share) = share else { return State::Resting(animation, begun) };
        self.was_unseen.set(false);
        decode(animation, share, begun.unwrap_or_else(Instant::now), begun.is_some(), workers, signal)
    }

    fn show(&self, next: Box<Next>, workers: &Workers, signal: &Arc<Signal>) -> (State, bool) {
        let (now, due) = (Instant::now(), next.due());
        if due > now {
            return (State::Ready(next), false);
        }
        let Next { animation, share, bitmap, mut begun, span } = *next;
        let (late, delay) = (now - due, span.end - span.start);
        // Others would have been shown since.
        if self.was_unseen.take() && late >= delay {
            return (decode(animation, share, begun, true, workers, signal), false);
        }
        self.now.replace(bitmap.into());
        if late > delay.max(LATE) {
            begun += late;
        }
        (decode(animation, share, begun, false, workers, signal), true)
    }
}

/// Has the next frame made, or the one that its time says if it `is_behind`.
fn decode(
    animation: Box<Animation>,
    share: Share,
    begun: Instant,
    is_behind: bool,
    workers: &Workers,
    signal: &Arc<Signal>,
) -> State {
    #[cfg(test)]
    tests::MADE.set(tests::MADE.get() + 1);
    let (sender, receiver) = channel();
    let is_awaited = Arc::new(Mutex::new(true));
    let (signal, is_wanted) = (signal.clone(), is_awaited.clone());
    workers.run(move || {
        let mut made = make(animation, share, begun, is_behind, &|| *lock(&is_wanted));
        // Nobody can change that until it is sent.
        let is_still_wanted = lock(&is_wanted);
        if !*is_still_wanted {
            let (animation, begun) = made.without_frames();
            made = Made::Nothing(animation, begun);
        }
        // Nobody waits for it if the page is gone.
        let is_sent = sender.send(made).is_ok();
        drop(is_still_wanted);
        if is_sent {
            signal.wake();
        }
    });
    State::Decoding(receiver, is_awaited)
}

fn make(
    mut animation: Box<Animation>,
    mut share: Share,
    mut begun: Instant,
    is_behind: bool,
    is_wanted: &dyn Fn() -> bool,
) -> Made {
    let mut target = Duration::ZERO;
    if is_behind {
        let now = Instant::now();
        target = animation.aim(now.saturating_duration_since(begun));
        begun = now - target;
    } else {
        begun += animation.finish();
    }
    while is_wanted() {
        let frame = animation.frame_bytes();
        if animation.is_over() {
            let last = animation.last();
            share.shrink(frame);
            return Made::End(animation, share, last);
        }
        let Some(span) = animation.step() else {
            animation.end();
            share.shrink(frame);
            return Made::End(animation, share, None);
        };
        // Files can be wrong about how long they are.
        if span.end <= target && !animation.is_between() {
            continue;
        }
        let Some(bitmap) = animation.picture() else { break };
        return Made::Frame(Next { animation, share, bitmap, begun, span }.into());
    }
    begun += animation.rewind();
    Made::Nothing(animation, begun)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::Page;
    use crate::unseen::tests::SOUGHT;

    thread_local! {
        /// How many pictures with frames there were.
        pub static NEW: Cell<u64> = const { Cell::new(0) };
        /// How many frames of them were asked for.
        pub static MADE: Cell<u64> = const { Cell::new(0) };
    }

    const LONG: Duration = Duration::from_secs(5);
    /// Only one test may take most of the room.
    static ROOMY: Mutex<()> = Mutex::new(());

    /// The address of a GIF with one pixel that is red and lime in turn, for ever or
    /// once.
    pub fn gif(is_endless: bool) -> String {
        let bytes: String = file(is_endless, 2).iter().map(|byte| format!("%{byte:02x}")).collect();
        format!("data:image/gif,{bytes}")
    }

    /// Each of the frames shows for that many hundredths of a second.
    fn file(is_endless: bool, delay: u8) -> Vec<u8> {
        let mut file = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\xff\0".to_vec();
        if is_endless {
            file.extend(b"!\xff\x0bNETSCAPE2.0\x03\x01\0\0\0");
        }
        for pixel in [0x44, 0x4c] {
            file.extend([b'!', 0xf9, 4, 0, delay, 0, 0, 0]);
            file.extend(b",\0\0\0\0\x01\0\x01\0\0\x02\x02");
            file.extend([pixel, 1, 0]);
        }
        file.push(b';');
        file
    }

    /// Nobody has to touch the page for that.
    #[test]
    fn pictures_move_once_there_is_room() {
        let _alone = lock(&ROOMY);
        let mut page = Page::new(400.0, 600.0);
        let all = ROOM.take(&page.view().signal, 128 << 20).unwrap();
        let (new, made) = (NEW.get(), MADE.get());
        page.load_html(&format!("<!doctype html><img src='{}'>", gif(true)), None);
        show(&mut page, LONG, || NEW.get() > new);
        show(&mut page, Duration::from_millis(100), || false);
        assert!(page.is_at_rest());
        assert_eq!(MADE.get(), made);
        drop(all);
        show(&mut page, LONG, || MADE.get() >= made + 3);
        assert!(MADE.get() >= made + 3);
    }

    #[test]
    fn pictures_in_view_get_the_room_of_those_near_it() {
        let _alone = lock(&ROOMY);
        let mut page = Page::new(400.0, 600.0);
        // There is only enough for one of them.
        let _most = ROOM.take(&page.view().signal, (128 << 20) - PARTS * 4).unwrap();
        let gif = gif(true);
        // What comes after the end makes it another file.
        page.load_html(
            &format!("<!doctype html><script></script><img id=a src='{gif}'><img id=b src='{gif}%00'>"),
            None,
        );
        // What comes after a script is only read as the page goes on.
        page.run_until(LONG, &mut |page| page.evaluate("typeof b").unwrap() == "object");
        for (seen, other) in [("a", "b"), ("b", "a"), ("a", "b")] {
            page.evaluate(&format!("{other}.style.opacity = 0; {seen}.style.opacity = 1")).unwrap();
            show(&mut page, Duration::from_millis(100), || false);
            let made = MADE.get();
            show(&mut page, LONG, || MADE.get() >= made + 3);
            assert!(MADE.get() >= made + 3, "{seen}");
        }
    }

    #[test]
    fn pictures_go_on_where_their_time_says() {
        let signal = Arc::new(Signal::default());
        let after = |is_endless, seconds, is_behind| {
            let share = ROOM.take(&signal, PARTS * 4).unwrap();
            // Each frame takes two seconds.
            let animation = Animation::read(&file(is_endless, 200)).unwrap();
            let begun = Instant::now().checked_sub(Duration::from_secs(seconds)).unwrap();
            (make(animation.into(), share, begun, is_behind, &|| true), begun)
        };
        for (seconds, start, times) in [(1, 0, 0), (3, 2, 0), (5, 0, 1), (11, 2, 2)] {
            let (Made::Frame(next), begun) = after(true, seconds, true) else { panic!("it goes on") };
            assert_eq!(next.span.start, Duration::from_secs(start), "{seconds}");
            assert_eq!(next.begun, begun + Duration::from_secs(4) * times, "{seconds}");
            // It is still known after its frames are gone.
            let is_last = start > 0;
            let begun = next.begun + Duration::from_secs(4) * u32::from(is_last);
            let State::Resting(_, since) = Made::Frame(next).rest() else { panic!("it rests") };
            assert_eq!(since, Some(begun));
        }
        // That a frame is only made slowly leaves out none.
        let (Made::Frame(next), begun) = after(true, 3, false) else { panic!("it goes on") };
        assert_eq!((next.span.start, next.begun), (Duration::ZERO, begun));
        assert!(matches!(after(false, 3, true).0, Made::Frame(_)));
        assert!(matches!(after(false, 5, true).0, Made::End(_, _, Some(_))));
    }

    /// Nobody may come for them again.
    #[test]
    fn frames_that_nobody_waits_for_take_no_room() {
        let _alone = lock(&ROOMY);
        let signal = Arc::new(Signal::default());
        let share = ROOM.take(&signal, PARTS * 4).unwrap();
        let animation = Animation::read(&file(true, 200)).unwrap();
        let State::Decoding(receiver, is_awaited) =
            decode(animation.into(), share, Instant::now(), false, &Workers::default(), &signal)
        else {
            panic!("it is being made")
        };
        *lock(&is_awaited) = false;
        let made = receiver.recv_timeout(LONG).unwrap();
        // If that was too late, whoever says so takes it.
        assert!(matches!(made, Made::Nothing(..) | Made::Frame(_)));
        assert_eq!(matches!(made, Made::Nothing(..)), ROOM.take(&signal, 128 << 20).is_some());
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
            // In a line of text it would be further down than where the color is looked at.
            let style = "display:block;width:9px;height:9px";
            let image = format!("<img src='{}' style='{style}'>", gif(is_endless));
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
