//! Draws pages on a thread of its own, so that drawing does not keep scripts
//! waiting, nor scripts the drawing.
//!
//! The painter knows of the wheel as well. If a page takes too long to scroll,
//! the painter moves the last picture of it. That is a guess: what the page
//! says later replaces it.

use crate::pages::{Area, Order, PaneId, TabId, Told, Turn, Wheel};
use crate::trace::Asked;
use spook_engine::{Ahead, Rasterizer, Scene};
use spook_ipc::Memory;
use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// Scenes can be nested deeply.
const STACK: usize = 64 << 20;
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
    /// Where frames of a pane go to from now on.
    Canvas(PaneId, Canvas),
    /// A frame is not needed anymore, by the number of its memory.
    Return(PaneId, u64),
    /// The page gets to know of this as well.
    Wheel(PaneId, Turn),
    /// The page knows of the wheel until here, and still looks as it did.
    Turned(PaneId, u64),
    /// The pane is about to show something else.
    Rest(PaneId),
    /// A page is gone.
    Forget(TabId),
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
}

#[derive(Default)]
struct Easel {
    /// Whether the shot is still to be drawn.
    is_new: bool,
    shot: Option<Shot>,
    canvas: Option<Canvas>,
    /// The last picture, and what that has on it.
    pixels: Vec<u8>,
    painted: Option<Painted>,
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

/// Memory that the browser sees. Pictures are only copied there, as nobody can
/// draw where others may write.
pub struct Canvas {
    /// In device pixels.
    size: (u32, u32),
    memories: Vec<(u64, Memory)>,
    /// What each of them does not have yet. Copying all of a picture takes longer
    /// than drawing a letter.
    stale: Vec<Stale>,
    /// Those that the browser does not look at, by index.
    free: Vec<usize>,
}

impl Canvas {
    pub fn new(size: (u32, u32), memories: impl IntoIterator<Item = (u64, Memory)>) -> Self {
        let memories: Vec<_> = memories.into_iter().collect();
        let free = (0..memories.len()).rev().collect();
        let stale = memories.iter().map(|_| Stale::All).collect();
        Self { size, memories, stale, free }
    }

    /// Notes what a new picture changed.
    fn note(&mut self, changed: Option<&[[u32; 4]]>) {
        for stale in &mut self.stale {
            match (&mut *stale, changed) {
                (Stale::Parts(parts), Some(new)) if parts.len() + new.len() <= MAX_PARTS => parts.extend(new),
                _ => *stale = Stale::All,
            }
        }
    }

    /// Brings one of them up to date.
    fn copy(&mut self, index: usize, pixels: &[u8]) -> Result<(), spook_ipc::Error> {
        let memory = &self.memories[index].1;
        let row = self.size.0 as usize * 4;
        match std::mem::replace(&mut self.stale[index], Stale::Parts(Vec::new())) {
            Stale::All => memory.write(0, pixels),
            Stale::Parts(parts) => parts.into_iter().try_for_each(|[left, top, width, height]| {
                let (left, length) = (left as usize * 4, width as usize * 4);
                (top as usize..(top + height) as usize).try_for_each(|y| {
                    let start = y * row + left;
                    memory.write(start, &pixels[start..start + length])
                })
            }),
        }
    }
}

enum Stale {
    All,
    /// As `[left, top, width, height]`.
    Parts(Vec<[u32; 4]>),
}

/// How many parts are worth to be copied one by one.
const MAX_PARTS: usize = 64;

struct Painted {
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
        self.canvas.as_ref().is_some_and(|canvas| !canvas.free.is_empty())
    }
}

struct Painter {
    rasterizer: Rasterizer,
    easels: HashMap<PaneId, Easel>,
    pages: Sender<Order>,
    outbox: Sender<Told>,
    /// Whether the user did something that the pages did not look at yet.
    is_awaited: Arc<AtomicBool>,
    /// Whether there is an answer to what the user did.
    is_urgent: Arc<AtomicBool>,
}

/// How many threads draw at once. Pages and the system need some room as well.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get().div_ceil(2).min(MAX_THREADS))
}

/// Frames go straight to the browser.
pub fn start(
    rasterizer: Rasterizer,
    pages: Sender<Order>,
    outbox: Sender<Told>,
    is_awaited: Arc<AtomicBool>,
    is_urgent: Arc<AtomicBool>,
) -> std::io::Result<Sender<Job>> {
    let (jobs, inbox) = channel();
    let painter = Painter { rasterizer, easels: HashMap::new(), pages, outbox, is_awaited, is_urgent };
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
            Job::Canvas(pane, canvas) if canvas.memories.is_empty() => {
                // Nothing of this process is there now.
                if self.easels.remove(&pane).is_some_and(|easel| easel.is_new) {
                    let _ = self.pages.send(Order::Taken(pane));
                }
            }
            Job::Canvas(pane, canvas) => self.easels.entry(pane).or_default().canvas = Some(canvas),
            Job::Return(pane, id) => {
                // One of another size is gone already.
                if let Some(canvas) = self.easels.get_mut(&pane).and_then(|easel| easel.canvas.as_mut())
                    && let Some(index) = canvas.memories.iter().position(|(known, _)| *known == id)
                    && !canvas.free.contains(&index)
                {
                    canvas.free.push(index);
                }
            }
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
                    easel.painted = None;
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
            asked = asked.or(guess.asked.take().map(Asked::ahead));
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
        let (tab, area) = (shot.tab, shot.area);
        let Some(canvas) = easel.canvas.as_mut().filter(|canvas| canvas.size == (width, height)) else {
            // The page was told of another size, and will come with that.
            (easel.shot, easel.next_look) = (None, None);
            return;
        };
        // Answers are always finished, so that something shows however fast they
        // come. What moves later on in the same shot is none.
        let is_urgent = (!std::mem::take(&mut shot.is_answer)).then(|| self.is_urgent.clone());
        if is_urgent.is_none() {
            self.is_urgent.store(false, Ordering::Relaxed);
        }
        self.rasterizer.stop_if(is_urgent);
        let rasterizer = &mut self.rasterizer;
        let pixels = &mut easel.pixels;
        // The last picture is still there, unless there is another size now.
        let old = easel.painted.take();
        let old = old.filter(|old| (old.size, old.scale) == ((width, height), shot.scale));
        pixels.resize(width as usize * height as usize * 4, 0);
        let draw = || match &old {
            Some(old) => rasterizer.redraw(&old.scene, &shot.scene, pixels, width, height, shot.scale),
            None => rasterizer.draw(&shot.scene, pixels, width, height, shot.scale),
        };
        let start = Instant::now();
        let is_broken = catch_unwind(AssertUnwindSafe(draw)).is_err();
        if !is_broken && self.rasterizer.was_stopped() {
            crate::trace::drew(start, 0);
            self.is_urgent.store(false, Ordering::Relaxed);
            // The pixels are still those of the last picture.
            easel.painted = old;
            easel.is_new = true;
            if let Some(shot) = &mut easel.shot {
                shot.asked = asked;
            }
            return;
        }
        crate::trace::drew(start, self.rasterizer.drawn());
        let is_heavy = shot.scene.is_heavy();
        if !is_broken && !is_heavy {
            let (scene, scale) = (shot.scene.clone(), shot.scale);
            easel.painted = Some(Painted { scene, scale, size: (width, height) });
        }
        let size = (width, height);
        let is_same_size = |old: &Painted| (old.scale, old.size) == (shot.scale, size);
        let changed =
            easel.sent.take().filter(is_same_size).and_then(|old| {
                self.rasterizer.difference(&old.scene, &shot.scene, [width, height], shot.scale)
            });
        // Those with a lot in them are not kept for this either.
        easel.sent = (!is_heavy).then(|| Painted { scene: shot.scene.clone(), scale: shot.scale, size });
        let has_films = shot.scene.moment.has_films();
        let plays = easel.next_look.is_some();
        easel.last = (plays && !is_broken).then(|| Painted {
            scene: shot.scene.clone(),
            scale: shot.scale,
            size: (width, height),
        });
        if is_broken || !has_films && !plays && (shot.ahead.is_none() || is_heavy) {
            (easel.shot, easel.next_look) = (None, None);
        }
        if is_broken {
            easel.sent = None;
            self.rasterizer = self.rasterizer.fresh();
            let _ = self.pages.send(Order::Broke(tab));
            return;
        }
        canvas.note(self.rasterizer.changed());
        let Some(index) = canvas.free.pop() else { return };
        // It has the size that was asked for.
        if let Err(error) = canvas.copy(index, pixels) {
            eprintln!("a frame was lost: {error}");
        }
        let _ =
            self.outbox.send(Told::Frame { pane, tab, area, id: canvas.memories[index].0, changed, asked });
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
        }
        .into()
    }

    /// The color at the top left of the next frame.
    fn next(jobs: &Sender<Job>, memory: &Memory, told: &Receiver<Told>) -> [u8; 3] {
        match told.recv_timeout(Duration::from_secs(20)) {
            Ok(Told::Frame { pane, id: 5, .. }) => {
                let mut color = [0; 3];
                memory.read(0, &mut color).unwrap();
                jobs.send(Job::Return(pane, 5)).unwrap();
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
        let ((orders, _inbox), (outbox, told)) = (channel(), channel());
        let jobs = start(page.rasterizer(), orders, outbox, Arc::default(), Arc::default()).unwrap();
        let memory = Memory::new(40 * 40 * 4).unwrap();
        let same = Memory::from_handle(memory.handle().try_clone_to_owned().unwrap(), memory.size()).unwrap();
        jobs.send(Job::Canvas(7, Canvas::new((40, 40), [(5, same)]))).unwrap();
        let next = || next(&jobs, &memory, &told);
        let wheel = |id, by| {
            let what = Wheel::Turned(20.0, 20.0, [0.0, by]);
            let turn = Turn { id, at: Instant::now(), what };
            jobs.send(Job::Wheel(7, turn)).unwrap();
            turn
        };
        jobs.send(Job::Show(7, shot(&mut page, None))).unwrap();
        assert_eq!(next(), red);
        // The page says nothing at all.
        wheel(1, 50.0);
        assert_eq!(next(), lime);
        wheel(2, 50.0);
        assert_eq!(next(), blue);
        // It drew something in between, which must not take the user back.
        page.wheel_turned(20.0, 20.0, [0.0, 50.0], Modifiers::default());
        jobs.send(Job::Show(7, shot(&mut page, Some(1)))).unwrap();
        assert_eq!(next(), blue);
        // It did not scroll for the second one after all.
        jobs.send(Job::Turned(7, 2)).unwrap();
        assert_eq!(next(), lime);
        // Nothing goes on about pages that are gone.
        jobs.send(Job::Forget(1)).unwrap();
        wheel(3, 50.0);
        assert!(told.recv_timeout(PATIENCE * 5).is_err());
    }

    /// Both memories always have all of the picture, whatever was copied.
    #[test]
    fn frames_are_whole() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html(
            "<style>* { margin: 0 } body { height: 90px } i { position: absolute; width: 7px; height: 7px }</style>
            <i style='background: red'></i><i style='background: blue; left: 20px; top: 9px'></i>
            <script>let n = 0; onclick = () => { n++; const all = document.querySelectorAll('i');
            all[n % 2].style.top = n * 3 % 30 + 'px'; if (n % 5 == 0) scrollBy(0, n % 2 ? 7 : -7); }</script>",
            None,
        );
        let ((orders, _inbox), (outbox, told)) = (channel(), channel());
        let jobs = start(page.rasterizer(), orders, outbox, Arc::default(), Arc::default()).unwrap();
        let memories: Vec<_> = (0..2).map(|_| Memory::new(40 * 40 * 4).unwrap()).collect();
        let same = |memory: &Memory| {
            Memory::from_handle(memory.handle().try_clone_to_owned().unwrap(), memory.size()).unwrap()
        };
        let canvas = memories.iter().enumerate().map(|(id, memory)| (id as u64, same(memory)));
        jobs.send(Job::Canvas(7, Canvas::new((40, 40), canvas.collect::<Vec<_>>()))).unwrap();
        let (mut held, mut used, mut last) = (None, [0; 2], Vec::new());
        for _ in 0..40 {
            page.mouse_pressed(5.0, 35.0, 0, Modifiers::default());
            page.mouse_released(5.0, 35.0, 0, Modifiers::default());
            page.poll();
            let shot = shot(&mut page, None);
            let mut whole = vec![0; 40 * 40 * 4];
            page.rasterizer().draw(&shot.scene, &mut whole, 40, 40, 1.0);
            jobs.send(Job::Show(7, shot)).unwrap();
            let Ok(Told::Frame { id, .. }) = told.recv_timeout(Duration::from_secs(20)) else { panic!() };
            let mut seen = vec![0; 40 * 40 * 4];
            memories[id as usize].read(0, &mut seen).unwrap();
            assert!(seen == whole);
            assert!(seen != last, "the page did not change");
            last = seen;
            used[id as usize] += 1;
            // The window lets go of one once it has the next.
            if let Some(old) = held.replace(id) {
                jobs.send(Job::Return(7, old)).unwrap();
            }
        }
        assert_eq!(used, [20, 20]);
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
        let ((orders, _inbox), (outbox, told)) = (channel(), channel());
        let jobs = super::start(page.rasterizer(), orders, outbox, Arc::default(), Arc::default()).unwrap();
        let memory = Memory::new(40 * 40 * 4).unwrap();
        let same = Memory::from_handle(memory.handle().try_clone_to_owned().unwrap(), memory.size()).unwrap();
        jobs.send(Job::Canvas(7, Canvas::new((40, 40), [(5, same)]))).unwrap();
        jobs.send(Job::Show(7, shot)).unwrap();
        let next = || next(&jobs, &memory, &told);
        let first = next();
        let others = [next(), next(), next()];
        // Nothing is drawn while it looks the same.
        assert!(others[0] != first && others[1] == first && others[2] == others[0]);
        jobs.send(Job::Forget(1)).unwrap();
        while told.try_recv().is_ok() {}
        assert!(told.recv_timeout(Duration::from_millis(500)).is_err());
    }

    #[test]
    fn stopped_frames_show_if_nothing_replaces_them() {
        let mut page = Page::new(40.0, 400.0);
        page.load_html("<style>* { margin: 0 } p { height: 900px; background: red }</style><p>", None);
        let ((orders, _inbox), (outbox, told)) = (channel(), channel());
        let is_urgent = Arc::new(AtomicBool::new(true));
        let rasterizer = page.rasterizer().on_threads(2);
        let jobs = start(rasterizer, orders, outbox, Arc::default(), is_urgent.clone()).unwrap();
        let memory = Memory::new(40 * 400 * 4).unwrap();
        let same = Memory::from_handle(memory.handle().try_clone_to_owned().unwrap(), memory.size()).unwrap();
        jobs.send(Job::Canvas(7, Canvas::new((40, 400), [(5, same)]))).unwrap();
        let mut shot = shot(&mut page, None);
        shot.area.height = 400.0;
        jobs.send(Job::Show(7, shot)).unwrap();
        assert_eq!(next(&jobs, &memory, &told), [255, 0, 0]);
        assert!(!is_urgent.load(Ordering::Relaxed));
    }

    #[test]
    fn frames_that_replace_others_answer_the_same() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html("<p>", None);
        let mut easel = Easel::default();
        let asked = Some(Asked::ahead(Instant::now()));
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
