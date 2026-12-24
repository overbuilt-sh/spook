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
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// Scenes can be nested deeply.
const STACK: usize = 64 << 20;
/// How long pages may take to scroll. That is a little more than a frame, so
/// nothing is drawn twice for those that keep up.
const PATIENCE: Duration = Duration::from_millis(20);
const MAX_THREADS: usize = 6;
/// Scenes that keep more than this are not kept in case the page gets slow.
const HEAVY: usize = 4 << 20;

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
}

impl Easel {
    fn show(&mut self, shot: Shot) {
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
            self.guess = Some(Guess { ahead, until: 0, is_shown: true });
        }
        let Some(guess) = &mut self.guess else { return false };
        for Turn { at, what, .. } in self.turns.iter().filter(|turn| turn.id > guess.until) {
            match what {
                Wheel::Started => guess.ahead.wheel_started(*at),
                Wheel::Turned(x, y, by) => {
                    let ([x, y], by) = ([x, y].map(|at| at / shot.zoom), by.map(|by| by / shot.zoom));
                    guess.is_shown &= !guess.ahead.wheel_turned(x, y, by, *at);
                }
            }
        }
        guess.until = last.id;
        true
    }

    /// When the page has taken too long for something.
    fn due(&self) -> Option<Instant> {
        self.next_turn().into_iter().chain(self.next_picture()).min()
    }

    /// When a film shows something else.
    fn next_picture(&self) -> Option<Instant> {
        self.shot.as_ref()?.scene.moment.next_picture(Instant::now())
    }

    fn next_turn(&self) -> Option<Instant> {
        let known = self.guess.as_ref().map_or(0, |guess| guess.until);
        self.shot.as_ref()?.ahead.as_ref()?;
        let next = self.turns.iter().find(|turn| turn.id > known)?;
        // Once it is late, there is no use in waiting for it again.
        Some(if self.guess.is_some() { next.at } else { next.at + PATIENCE })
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
) -> std::io::Result<Sender<Job>> {
    let (jobs, inbox) = channel();
    let painter = Painter { rasterizer, easels: HashMap::new(), pages, outbox };
    std::thread::Builder::new()
        .name("painter".into())
        .stack_size(STACK)
        .spawn(move || painter.run(&inbox))?;
    Ok(jobs)
}

impl Painter {
    fn run(mut self, inbox: &Receiver<Job>) {
        // Ends when both the window and the pages are gone.
        loop {
            // Without memory for it, a frame waits for the window.
            let due = self.easels.values().filter(|easel| easel.has_room()).filter_map(Easel::due).min();
            let first = match due {
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(due) => inbox.recv_timeout(due.saturating_duration_since(Instant::now())),
            };
            if matches!(first, Err(RecvTimeoutError::Disconnected)) {
                return;
            }
            for job in first.ok().into_iter().chain(inbox.try_iter()) {
                self.follow(job);
            }
            let panes: Vec<PaneId> = self.easels.keys().copied().collect();
            for pane in panes {
                self.draw(pane);
            }
        }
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
            Job::Forget(tab) => {
                let of_tab = |easel: &Easel| easel.shot.as_ref().is_some_and(|shot| shot.tab == tab);
                for (pane, easel) in self.easels.iter_mut().filter(|(_, easel)| of_tab(easel)) {
                    if easel.is_new {
                        let _ = self.pages.send(Order::Taken(*pane));
                    }
                    (easel.shot, easel.is_new, easel.guess) = (None, false, None);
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
        if easel.next_turn().is_some_and(|due| due <= Instant::now()) {
            easel.guess();
        }
        let is_moved = easel.guess.as_ref().is_some_and(|guess| !guess.is_shown);
        let plays = easel.shot.as_mut().is_some_and(|shot| shot.scene.moment.play(Instant::now()));
        let is_moved = is_moved || plays;
        let Some(shot) = easel.shot.as_mut().filter(|_| easel.is_new || is_moved) else { return };
        if std::mem::take(&mut easel.is_new) {
            // These only fail once nobody is left to tell.
            let _ = self.pages.send(Order::Taken(pane));
        }
        if let Some(guess) = &mut easel.guess {
            guess.ahead.apply(&mut shot.scene);
            guess.is_shown = true;
        } else if let Some(ahead) = &mut shot.ahead {
            // An earlier guess may have been wrong.
            ahead.apply(&mut shot.scene);
        }
        let (tab, area, asked) = (shot.tab, shot.area, shot.asked.take());
        let (width, height) = area.pixels();
        let Some(canvas) = easel.canvas.as_mut().filter(|canvas| canvas.size == (width, height)) else {
            // The page was told of another size, and will come with that.
            easel.shot = None;
            return;
        };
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
        crate::trace::drew(start, self.rasterizer.drawn());
        let is_heavy = shot.scene.weight() > HEAVY;
        if !is_broken && !is_heavy {
            let (scene, scale) = (shot.scene.clone(), shot.scale);
            easel.painted = Some(Painted { scene, scale, size: (width, height) });
        }
        let has_films = shot.scene.moment.has_films();
        if is_broken || !has_films && (shot.ahead.is_none() || is_heavy) {
            easel.shot = None;
        }
        if is_broken {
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
        let _ = self.outbox.send(Told::Frame { pane, tab, area, id: canvas.memories[index].0, asked });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_engine::{Modifiers, Page};

    const AREA: Area = Area { width: 40.0, height: 40.0, scale: 1.0 };

    fn shot(page: &mut Page, turned: Option<u64>) -> Box<Shot> {
        let scene = page.scene(1.0);
        Shot { tab: 1, area: AREA, scale: 1.0, zoom: 1.0, scene, ahead: page.ahead(), turned, asked: None }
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
        let jobs = start(page.rasterizer(), orders, outbox).unwrap();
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
        let jobs = start(page.rasterizer(), orders, outbox).unwrap();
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
    fn pages_have_time_to_answer() {
        let mut page = Page::new(40.0, 40.0);
        page.load_html("<p style='height: 900px'>", None);
        let mut easel = Easel::default();
        easel.show(*shot(&mut page, None));
        let at = Instant::now();
        easel.turns.push_back(Turn { id: 1, at, what: Wheel::Turned(9.0, 9.0, [0.0, 9.0]) });
        assert_eq!(easel.due(), Some(at + PATIENCE));
        easel.show(*shot(&mut page, Some(1)));
        assert!(easel.due().is_none() && easel.guess.is_none());
    }
}
