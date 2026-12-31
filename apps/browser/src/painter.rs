//! Draws pages on a thread of its own, so that drawing does not keep scripts
//! waiting, nor scripts the drawing.
//!
//! The painter knows of the wheel as well. If a page takes too long to scroll,
//! the painter moves the last picture of it. That is a guess: what the page
//! says later replaces it.

use crate::pages::{Area, Frame, News, Order, PaneId, TabId, Turn, Waker, Wheel};
use crate::trace::Asked;
use spook_engine::{Ahead, Rasterizer, Scene};
use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// Scenes can be nested deeply.
const STACK: usize = 64 << 20;
/// How many frames of a window can be under way.
const FRAMES: usize = 2;
/// How long pages may take to scroll. That is a little more than a frame, so
/// nothing is drawn twice for those that keep up.
const PATIENCE: Duration = Duration::from_millis(20);
/// The same while they did not even begin, as a script runs.
const SHORT_PATIENCE: Duration = Duration::from_millis(4);
const MAX_THREADS: usize = 6;
/// How often things move that go on without their page.
const STEP: Duration = Duration::from_micros(16_667);

pub enum Job {
    /// Something new to show in a pane. The next one only comes after
    /// [`Order::Taken`].
    Show(PaneId, Box<Shot>),
    /// Memory of a frame that is not needed anymore.
    Return(PaneId, Vec<u8>),
    /// The page gets to know of this as well.
    Wheel(PaneId, Turn),
    /// The page knows of the wheel until here, and still looks as it did.
    Turned(PaneId, u64),
    /// The pane is about to show something else.
    Rest(PaneId),
    /// A page is gone.
    Forget(TabId),
    /// The window of a pane is gone.
    Close(PaneId),
}

pub struct Shot {
    pub tab: TabId,
    pub area: Area,
    /// Device pixels per CSS pixel.
    pub scale: f32,
    /// How many logical pixels a CSS pixel has.
    pub zoom: f32,
    pub scene: Scene,
    /// What scrolls the scene, if that can be done without the page.
    pub ahead: Option<Ahead>,
    /// The last turn of the wheel that the page knew of, if any is new.
    pub turned: Option<u64>,
    /// The first thing that the user did that this answers.
    pub asked: Option<Asked>,
    /// Whether it shows what the user did, so that others must not hold it up.
    pub is_answer: bool,
    /// Whether the window needs a frame even if nothing in it is new, as it had
    /// another page or size before.
    pub is_needed: bool,
}

impl Shot {
    fn painted(&self, size: (u32, u32)) -> Painted {
        Painted { tab: self.tab, area: self.area, scene: self.scene.clone(), scale: self.scale, size }
    }
}

#[derive(Default)]
struct Easel {
    /// Whether the shot is still to be drawn.
    is_new: bool,
    shot: Option<Shot>,
    buffers: Vec<Vec<u8>>,
    /// What is still on each buffer, by where that is in memory.
    pictures: HashMap<usize, Painted>,
    given: usize,
    /// What the wheel did that the page did not answer yet.
    turns: VecDeque<Turn>,
    guess: Option<Guess>,
    /// When something in the shot looks different by itself.
    next_look: Option<Instant>,
    /// What was drawn last, while something moves by itself.
    last: Option<Painted>,
    /// What the window got last.
    sent: Option<Painted>,
}

/// What a buffer has on it.
struct Painted {
    tab: TabId,
    area: Area,
    scene: Scene,
    scale: f32,
    size: (u32, u32),
}

/// Where the page may be by now.
struct Guess {
    ahead: Ahead,
    /// The last turn that is in it.
    until: u64,
    /// Whether it was drawn like that.
    is_shown: bool,
    /// The first turn that moved something since then.
    asked: Option<Instant>,
}

impl Easel {
    fn show(&mut self, mut shot: Shot) {
        if let Some(old) = self.shot.take_if(|_| self.is_new) {
            // What that one was for is in this one as well.
            shot.asked = old.asked.or(shot.asked);
            shot.is_answer |= old.is_answer;
            shot.is_needed |= old.is_needed;
        }
        if let Some(turned) = shot.turned {
            self.turns.retain(|turn| turn.id > turned);
        }
        // What was shown ahead of the page stays there.
        let was_ahead = self.guess.take().is_some();
        (self.shot, self.is_new) = (Some(shot), true);
        if was_ahead {
            self.guess();
        }
    }

    fn turned(&mut self, until: u64) {
        self.turns.retain(|turn| turn.id > until);
        if self.guess.take().is_some() {
            self.is_new = true;
            self.guess();
        }
    }

    /// Follows the wheel without the page. Returns false if that is not
    /// possible.
    fn guess(&mut self) -> bool {
        let Some(shot) = &self.shot else { return false };
        let Some(last) = self.turns.back() else { return false };
        if self.guess.is_none() {
            let Some(ahead) = shot.ahead.clone() else { return false };
            self.guess = Some(Guess { ahead, until: 0, is_shown: true, asked: None });
        }
        let Some(guess) = &mut self.guess else { return false };
        for Turn { at, what, .. } in self.turns.iter().filter(|turn| turn.id > guess.until) {
            match what {
                Wheel::Started => guess.ahead.wheel_started(*at),
                Wheel::Turned(x, y, by) => {
                    let ([x, y], by) = ([x, y].map(|at| at / shot.zoom), by.map(|by| by / shot.zoom));
                    if guess.ahead.wheel_turned(x, y, by, *at) {
                        guess.is_shown = false;
                        guess.asked.get_or_insert(*at);
                    }
                }
            }
        }
        guess.until = last.id;
        true
    }

    /// When the page has taken too long for something.
    fn due(&self, is_busy: bool) -> Option<Instant> {
        self.next_turn(is_busy).into_iter().chain(self.next_picture()).chain(self.next_look).min()
    }

    /// When a film shows something else.
    fn next_picture(&self) -> Option<Instant> {
        self.shot.as_ref()?.scene.moment.next_picture(Instant::now())
    }

    /// When to follow the wheel without the page, which is busy if it did not
    /// begin to look at what the user did.
    fn next_turn(&self, is_busy: bool) -> Option<Instant> {
        let known = self.guess.as_ref().map_or(0, |guess| guess.until);
        self.shot.as_ref()?.ahead.as_ref()?;
        let next = self.turns.iter().find(|turn| turn.id > known)?;
        // Once it is late, there is no use in waiting for it again.
        let patience = if is_busy { SHORT_PATIENCE } else { PATIENCE };
        Some(if self.guess.is_some() { next.at } else { next.at + patience })
    }

    fn has_room(&self) -> bool {
        !self.buffers.is_empty() || self.given < FRAMES
    }
}

struct Painter {
    rasterizer: Rasterizer,
    easels: HashMap<PaneId, Easel>,
    pages: Sender<Order>,
    window: Sender<News>,
    wake: Waker,
    /// Whether the user did something that the pages did not look at yet.
    is_awaited: Arc<AtomicBool>,
    /// Whether there is an answer to what the user did.
    is_urgent: Arc<AtomicBool>,
}

/// How many threads draw at once. Pages and the system need some room as well.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get().div_ceil(2).min(MAX_THREADS))
}

/// Frames go straight to the window.
pub fn start(
    rasterizer: Rasterizer,
    pages: Sender<Order>,
    window: Sender<News>,
    wake: Waker,
    is_awaited: Arc<AtomicBool>,
    is_urgent: Arc<AtomicBool>,
) -> std::io::Result<Sender<Job>> {
    let (jobs, inbox) = channel();
    let painter = Painter { rasterizer, easels: HashMap::new(), pages, window, wake, is_awaited, is_urgent };
    std::thread::Builder::new()
        .name("painter".into())
        .stack_size(STACK)
        .spawn(move || painter.run(&inbox))?;
    Ok(jobs)
}

impl Painter {
    fn run(mut self, inbox: &Receiver<Job>) {
        // Ends when both the window and the pages are gone.
        while self.round(inbox) {}
    }

    /// When there is something to do without any job.
    fn due(&self) -> Option<Instant> {
        // Without memory for it, a frame waits for the window.
        let is_busy = self.is_awaited.load(Ordering::Relaxed);
        let ready = || self.easels.values().filter(|easel| easel.has_room());
        let due = ready().filter_map(|easel| easel.due(is_busy)).min();
        // One that was stopped has to be drawn after all if nothing replaces it.
        let due = if ready().any(|easel| easel.is_new) { Some(Instant::now()) } else { due };
        // What is kept has to go even if nothing is drawn anymore.
        due.into_iter().chain(self.rasterizer.kept_until()).min()
    }

    /// Waits for something to do, and does it. Returns false at the end.
    fn round(&mut self, inbox: &Receiver<Job>) -> bool {
        let first = match self.due() {
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(due) => inbox.recv_timeout(due.saturating_duration_since(Instant::now())),
        };
        if matches!(first, Err(RecvTimeoutError::Disconnected)) {
            return false;
        }
        for job in first.ok().into_iter().chain(inbox.try_iter()) {
            self.follow(job);
        }
        let panes: Vec<PaneId> = self.easels.keys().copied().collect();
        for pane in panes {
            self.draw(pane);
        }
        self.rasterizer.end_unused(Instant::now());
        true
    }

    fn follow(&mut self, job: Job) {
        match job {
            Job::Show(pane, shot) => self.easels.entry(pane).or_default().show(*shot),
            Job::Return(pane, buffer) => {
                if let Some(easel) = self.easels.get_mut(&pane) {
                    easel.buffers.push(buffer);
                }
            }
            // It has frames as large as the window, and what was drawn on them.
            Job::Close(pane) => _ = self.easels.remove(&pane),
            Job::Wheel(pane, turn) => self.easels.entry(pane).or_default().turns.push_back(turn),
            Job::Turned(pane, until) => self.easels.entry(pane).or_default().turned(until),
            Job::Rest(pane) => {
                if let Some(easel) = self.easels.get_mut(&pane) {
                    (easel.next_look, easel.last) = (None, None);
                    easel.shot.iter_mut().for_each(|shot| shot.scene.tracks.clear());
                }
            }
            Job::Forget(tab) => {
                let of_tab = |easel: &Easel| easel.shot.as_ref().is_some_and(|shot| shot.tab == tab);
                for (pane, easel) in self.easels.iter_mut().filter(|(_, easel)| of_tab(easel)) {
                    if easel.is_new {
                        let _ = self.pages.send(Order::Taken(*pane));
                    }
                    (easel.shot, easel.is_new, easel.guess, easel.next_look) = (None, false, None, None);
                    easel.sent = None;
                    easel.turns.clear();
                    easel.pictures.clear();
                }
            }
        }
    }

    fn draw(&mut self, pane: PaneId) {
        let Some(easel) = self.easels.get_mut(&pane) else { return };
        if !easel.has_room() {
            return;
        }
        let now = Instant::now();
        let is_busy = self.is_awaited.load(Ordering::Relaxed);
        if easel.next_turn(is_busy).is_some_and(|due| due <= now) {
            easel.guess();
        }
        let is_due = easel.next_look.is_some_and(|next| next <= now);
        let is_moved = easel.guess.as_ref().is_some_and(|guess| !guess.is_shown);
        let has_other_picture = easel.shot.as_mut().is_some_and(|shot| shot.scene.moment.play(now));
        let is_moved = is_moved || has_other_picture;
        let Some(shot) = easel.shot.as_mut().filter(|_| easel.is_new || is_moved || is_due) else { return };
        let is_new = std::mem::take(&mut easel.is_new);
        if is_new {
            // These only fail once nobody is left to tell.
            let _ = self.pages.send(Order::Taken(pane));
        }
        let mut asked = shot.asked.take();
        if let Some(guess) = &mut easel.guess {
            asked = asked.or(guess.asked.take().map(|at| (at, "ahead")));
            guess.ahead.apply(&mut shot.scene);
            guess.is_shown = true;
        } else if let Some(ahead) = &mut shot.ahead {
            // An earlier guess may have been wrong.
            ahead.apply(&mut shot.scene);
        }
        // However late it is, this goes to where things are by now. A page that
        // is awake has the next frame ready by itself.
        let next = shot.scene.play(now);
        // Steps are even although each is drawn a little late, unless one was missed.
        let last = easel.next_look.filter(|last| *last <= now && now < *last + STEP);
        let soonest = if is_new { now + PATIENCE } else { last.unwrap_or(now) + STEP };
        easel.next_look = next.map(|next| next.max(soonest));
        let (width, height) = shot.area.pixels();
        let is_seen = |old: &Painted| {
            (old.scale, old.size) != (shot.scale, (width, height))
                || !self.rasterizer.is_same(&old.scene, &shot.scene, [width, height], shot.scale)
        };
        if is_due && !is_new && !is_moved && !easel.last.as_ref().is_none_or(is_seen) {
            return;
        }
        // Scripts often change something that does not show.
        let is_free = !shot.is_needed && !shot.is_answer && asked.is_none();
        if is_new && !is_moved && is_free && !shot.scene.moment.has_films() {
            let is_other = |old: &Painted| old.tab != shot.tab || old.area != shot.area || is_seen(old);
            if !easel.sent.as_ref().is_none_or(is_other) {
                return;
            }
        }
        shot.is_needed = false;
        let mut pixels = easel.buffers.pop().unwrap_or_else(|| {
            easel.given += 1;
            Vec::new()
        });
        let (tab, area) = (shot.tab, shot.area);
        let length = width as usize * height as usize * 4;
        // Answers are always finished, so that something shows however fast they
        // come. What moves later on in the same shot is none.
        let is_urgent = (!std::mem::take(&mut shot.is_answer)).then(|| self.is_urgent.clone());
        if is_urgent.is_none() {
            self.is_urgent.store(false, Ordering::Relaxed);
        }
        self.rasterizer.stop_if(is_urgent);
        let rasterizer = &mut self.rasterizer;
        // The window only looks at its frames. So those that come back still have
        // what was drawn, unless there is another size now.
        let old = easel.pictures.remove(&pixels.as_ptr().addr());
        let old = old.filter(|old| (old.size, old.scale) == ((width, height), shot.scale));
        pixels.resize(length, 0);
        let draw = || match &old {
            Some(old) => rasterizer.redraw(&old.scene, &shot.scene, &mut pixels, width, height, shot.scale),
            None => rasterizer.draw(&shot.scene, &mut pixels, width, height, shot.scale),
        };
        let start = Instant::now();
        let is_broken = catch_unwind(AssertUnwindSafe(draw)).is_err();
        if !is_broken && self.rasterizer.was_stopped() {
            crate::trace::drew(start, 0);
            self.is_urgent.store(false, Ordering::Relaxed);
            if let Some(old) = old {
                easel.pictures.insert(pixels.as_ptr().addr(), old);
            }
            easel.buffers.push(pixels);
            easel.is_new = true;
            if let Some(shot) = &mut easel.shot {
                (shot.asked, shot.is_needed) = (asked, true);
            }
            return;
        }
        crate::trace::drew(start, self.rasterizer.drawn());
        let is_heavy = shot.scene.is_heavy();
        if !is_broken && !is_heavy {
            // Buffers that never came back are not worth much.
            if easel.pictures.len() >= FRAMES {
                easel.pictures.clear();
            }
            let painted = shot.painted((width, height));
            easel.pictures.insert(pixels.as_ptr().addr(), painted);
        }
        let size = (width, height);
        let is_same_size = |old: &Painted| (old.scale, old.size) == (shot.scale, size);
        let changed =
            easel.sent.take().filter(is_same_size).and_then(|old| {
                self.rasterizer.difference(&old.scene, &shot.scene, [width, height], shot.scale)
            });
        // Those with a lot in them are not kept for this either.
        easel.sent = (!is_heavy).then(|| shot.painted(size));
        let has_films = shot.scene.moment.has_films();
        let plays = easel.next_look.is_some();
        easel.last = (plays && !is_broken).then(|| shot.painted(size));
        if is_broken || !has_films && !plays && (shot.ahead.is_none() || is_heavy) {
            (easel.shot, easel.next_look) = (None, None);
        }
        if is_broken {
            easel.sent = None;
            easel.buffers.push(pixels);
            self.rasterizer = self.rasterizer.fresh();
            let _ = self.pages.send(Order::Broke(tab));
            return;
        }
        let _ = self.window.send(News::Frame(pane, Frame { tab, area, pixels, changed, asked }));
        (self.wake)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_engine::{Modifiers, Page};

    const AREA: Area = Area { width: 40.0, height: 40.0, scale: 1.0 };

    fn shot(page: &mut Page, turned: Option<u64>) -> Box<Shot> {
        let scene = page.scene(1.0);
        Shot {
            tab: 1,
            area: AREA,
            scale: 1.0,
            zoom: 1.0,
            scene,
            ahead: page.ahead(),
            turned,
            asked: None,
            is_answer: false,
            is_needed: true,
        }
        .into()
    }

    /// The color at the top left of the next frame.
    fn next(jobs: &Sender<Job>, news: &Receiver<News>) -> [u8; 3] {
        match news.recv_timeout(Duration::from_secs(20)) {
            Ok(News::Frame(pane, Frame { pixels, .. })) => {
                let color = [pixels[0], pixels[1], pixels[2]];
                jobs.send(Job::Return(pane, pixels)).unwrap();
                color
            }
            _ => panic!("there is no frame"),
        }
    }

    #[test]
    fn busy_pages_scroll() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html(
            "<style>* { margin: 0 } p { height: 50px }</style><p style='background: red'></p>
            <p style='background: lime'></p><p style='background: blue'></p>",
            None,
        );
        let (red, lime, blue) = ([255, 0, 0], [0, 255, 0], [0, 0, 255]);
        let ((orders, _inbox), (window, news)) = (channel(), channel());
        let jobs = start(page.rasterizer(), orders, window, Arc::new(|| {}), Arc::default(), Arc::default())
            .unwrap();
        let wheel = |id, by| {
            let what = Wheel::Turned(20.0, 20.0, [0.0, by]);
            let turn = Turn { id, at: Instant::now(), what };
            jobs.send(Job::Wheel(7, turn)).unwrap();
            turn
        };
        jobs.send(Job::Show(7, shot(&mut page, None))).unwrap();
        assert_eq!(next(&jobs, &news), red);
        // The page says nothing at all.
        wheel(1, 50.0);
        assert_eq!(next(&jobs, &news), lime);
        wheel(2, 50.0);
        assert_eq!(next(&jobs, &news), blue);
        // It drew something in between, which must not take the user back.
        page.wheel_turned(20.0, 20.0, [0.0, 50.0], Modifiers::default());
        jobs.send(Job::Show(7, shot(&mut page, Some(1)))).unwrap();
        assert_eq!(next(&jobs, &news), blue);
        // It did not scroll for the second one after all.
        jobs.send(Job::Turned(7, 2)).unwrap();
        assert_eq!(next(&jobs, &news), lime);
        // Nothing goes on about pages that are gone.
        jobs.send(Job::Forget(1)).unwrap();
        wheel(3, 50.0);
        assert!(news.recv_timeout(PATIENCE * 5).is_err());
    }

    #[test]
    fn frames_with_nothing_new_are_not_drawn() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html("<body id=body style='background: red'><p>text", None);
        page.wait();
        let ((orders, inbox), (window, news)) = (channel(), channel());
        let jobs = start(page.rasterizer(), orders, window, Arc::new(|| {}), Arc::default(), Arc::default())
            .unwrap();
        let mut show = |page: &mut Page, tab, is_needed| {
            jobs.send(Job::Show(7, Shot { tab, is_needed, ..*shot(page, None) }.into())).unwrap();
            // The page can go on in any case.
            assert!(matches!(inbox.recv_timeout(Duration::from_secs(20)), Ok(Order::Taken(7))));
        };
        let (red, lime) = ([255, 0, 0], [0, 255, 0]);
        show(&mut page, 1, false);
        assert_eq!(next(&jobs, &news), red);
        page.evaluate("body.dataset.time = 5").unwrap();
        show(&mut page, 1, false);
        assert!(news.recv_timeout(PATIENCE * 5).is_err());
        // The window may have forgotten the one before, or shown something else.
        show(&mut page, 1, true);
        assert_eq!(next(&jobs, &news), red);
        show(&mut page, 2, false);
        assert_eq!(next(&jobs, &news), red);
        page.evaluate("body.style.background = 'lime'").unwrap();
        show(&mut page, 2, false);
        assert_eq!(next(&jobs, &news), lime);
    }

    #[test]
    fn unused_pictures_wake_the_painter_once() {
        let mut page = Page::new(40.0, 40.0);
        let ((pages, _orders), (window, news), (jobs, inbox)) = (channel(), channel(), channel());
        let mut painter = Painter {
            rasterizer: page.rasterizer().for_frames(),
            easels: HashMap::new(),
            pages,
            window,
            wake: Arc::new(|| {}),
            is_awaited: Arc::default(),
            is_urgent: Arc::default(),
        };
        assert_eq!(painter.due(), None);
        for color in ["red", "lime", "blue", "red"] {
            let shadow = "<p style='width: 9px; height: 9px; box-shadow: 0 0 9px black'>";
            page.load_html(&format!("<body style='background: {color}'>{shadow}"), None);
            jobs.send(Job::Show(7, shot(&mut page, None))).unwrap();
            assert!(painter.round(&inbox));
            next(&jobs, &news);
        }
        assert!(painter.round(&inbox));
        // Nothing else is left to wait for, and then nothing at all.
        let due = painter.due().unwrap();
        assert!(due > Instant::now() + Duration::from_secs(1));
        painter.rasterizer.end_unused(due);
        assert_eq!(painter.due(), None);
    }

    #[test]
    fn nothing_is_left_of_closed_windows() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html("<body style='background: red'>", None);
        let ((pages, _orders), (window, news), (jobs, inbox)) = (channel(), channel(), channel());
        let mut painter = Painter {
            rasterizer: page.rasterizer().for_frames(),
            easels: HashMap::new(),
            pages,
            window,
            wake: Arc::new(|| {}),
            is_awaited: Arc::default(),
            is_urgent: Arc::default(),
        };
        for pane in 0..50 {
            jobs.send(Job::Show(pane, shot(&mut page, None))).unwrap();
            assert!(painter.round(&inbox));
            next(&jobs, &news);
            jobs.send(Job::Close(pane)).unwrap();
            // A frame can come back late.
            jobs.send(Job::Return(pane, vec![0; 6400])).unwrap();
            assert!(painter.round(&inbox));
            assert_eq!(painter.easels.len(), 0);
        }
    }

    #[test]
    fn boxes_move_without_their_page() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html(
            "<style>* { margin: 0 } p { height: 40px; background: red; animation: go 0.4s infinite step-end }
            @keyframes go { 50% { opacity: 0 } }</style><p>",
            None,
        );
        page.wait();
        let mut shot = shot(&mut page, None);
        let start = Instant::now();
        while shot.scene.tracks.is_empty() && start.elapsed() < Duration::from_secs(20) {
            page.poll();
            shot.scene = page.played_scene(1.0);
            std::thread::sleep(Duration::from_millis(5));
        }
        let ((orders, _inbox), (window, news)) = (channel(), channel());
        let jobs =
            super::start(page.rasterizer(), orders, window, Arc::new(|| {}), Arc::default(), Arc::default())
                .unwrap();
        jobs.send(Job::Show(7, shot)).unwrap();
        let first = next(&jobs, &news);
        let others = [next(&jobs, &news), next(&jobs, &news), next(&jobs, &news)];
        // Nothing is drawn while it looks the same.
        assert!(others[0] != first && others[1] == first && others[2] == others[0]);
        jobs.send(Job::Forget(1)).unwrap();
        while news.try_recv().is_ok() {}
        assert!(news.recv_timeout(Duration::from_millis(500)).is_err());
    }

    #[test]
    fn stopped_frames_show_if_nothing_replaces_them() {
        let mut page = Page::new(40.0, 400.0);
        page.load_html("<style>* { margin: 0 } p { height: 900px; background: red }</style><p>", None);
        let ((orders, _inbox), (window, news)) = (channel(), channel());
        let is_urgent = Arc::new(AtomicBool::new(true));
        let rasterizer = page.rasterizer().on_threads(2);
        let wake = Arc::new(|| {});
        let jobs = start(rasterizer, orders, window, wake, Arc::default(), is_urgent.clone()).unwrap();
        let mut shot = shot(&mut page, None);
        shot.area.height = 400.0;
        jobs.send(Job::Show(7, shot)).unwrap();
        assert_eq!(next(&jobs, &news), [255, 0, 0]);
        assert!(!is_urgent.load(Ordering::Relaxed));
    }

    #[test]
    fn frames_that_replace_others_answer_the_same() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html("<p>", None);
        let mut easel = Easel::default();
        let asked = Some((Instant::now(), "key"));
        easel.show(Shot { asked, is_answer: true, ..*shot(&mut page, None) });
        easel.show(*shot(&mut page, None));
        assert!(easel.shot.is_some_and(|shot| shot.asked == asked && shot.is_answer));
    }

    #[test]
    fn pages_have_time_to_answer() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html("<p style='height: 900px'>", None);
        let mut easel = Easel::default();
        easel.show(*shot(&mut page, None));
        let at = Instant::now();
        easel.turns.push_back(Turn { id: 1, at, what: Wheel::Turned(9.0, 9.0, [0.0, 9.0]) });
        assert_eq!(easel.due(false), Some(at + PATIENCE));
        assert_eq!(easel.due(true), Some(at + SHORT_PATIENCE));
        easel.show(*shot(&mut page, Some(1)));
        assert!(easel.due(false).is_none() && easel.guess.is_none());
    }
}
