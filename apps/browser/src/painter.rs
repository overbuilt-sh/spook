//! Draws pages on a thread of its own, so that drawing does not keep scripts
//! waiting, nor scripts the drawing.

use crate::pages::{Area, Frame, News, Order, PaneId, TabId, Waker};
use spook_engine::{Rasterizer, Scene};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, Sender, channel};

/// Scenes can be nested deeply.
const STACK: usize = 64 << 20;
/// How many frames of a window can be under way.
const FRAMES: usize = 2;

pub enum Job {
    /// Something new to show in a pane. The next one only comes after
    /// [`Order::Taken`].
    Show(PaneId, Box<Shot>),
    /// Memory of a frame that is not needed anymore.
    Return(PaneId, Vec<u8>),
}

pub struct Shot {
    pub tab: TabId,
    pub area: Area,
    /// Device pixels per CSS pixel.
    pub scale: f32,
    pub scene: Scene,
}

#[derive(Default)]
struct Easel {
    shot: Option<Shot>,
    buffers: Vec<Vec<u8>>,
    given: usize,
}

struct Painter {
    rasterizer: Rasterizer,
    easels: HashMap<PaneId, Easel>,
    pages: Sender<Order>,
    window: Sender<News>,
    wake: Waker,
}

/// Frames go straight to the window.
pub fn start(
    rasterizer: Rasterizer,
    pages: Sender<Order>,
    window: Sender<News>,
    wake: Waker,
) -> std::io::Result<Sender<Job>> {
    let (jobs, inbox) = channel();
    let painter = Painter { rasterizer, easels: HashMap::new(), pages, window, wake };
    std::thread::Builder::new()
        .name("painter".into())
        .stack_size(STACK)
        .spawn(move || painter.run(&inbox))?;
    Ok(jobs)
}

impl Painter {
    fn run(mut self, inbox: &Receiver<Job>) {
        // Ends when both the window and the pages are gone.
        while let Ok(job) = inbox.recv() {
            for job in std::iter::once(job).chain(inbox.try_iter()) {
                match job {
                    Job::Show(pane, shot) => self.easels.entry(pane).or_default().shot = Some(*shot),
                    Job::Return(pane, buffer) => {
                        self.easels.entry(pane).or_default().buffers.push(buffer);
                    }
                }
            }
            let panes: Vec<PaneId> = self.easels.keys().copied().collect();
            for pane in panes {
                self.draw(pane);
            }
        }
    }

    fn draw(&mut self, pane: PaneId) {
        let Some(easel) = self.easels.get_mut(&pane) else { return };
        // Without memory for it, a frame waits for the window.
        if easel.shot.is_none() || (easel.buffers.is_empty() && easel.given == FRAMES) {
            return;
        }
        let Some(Shot { tab, area, scale, scene }) = easel.shot.take() else { return };
        let mut pixels = easel.buffers.pop().unwrap_or_else(|| {
            easel.given += 1;
            Vec::new()
        });
        // These only fail once nobody is left to tell.
        let _ = self.pages.send(Order::Taken(pane));
        let (width, height) = area.pixels();
        pixels.resize(width as usize * height as usize * 4, 0);
        let rasterizer = &mut self.rasterizer;
        let draw = || rasterizer.draw(&scene, &mut pixels, width, height, scale);
        if catch_unwind(AssertUnwindSafe(draw)).is_err() {
            easel.buffers.push(pixels);
            self.rasterizer = self.rasterizer.fresh();
            let _ = self.pages.send(Order::Broke(tab));
            return;
        }
        let _ = self.window.send(News::Frame(pane, Frame { tab, area, pixels }));
        (self.wake)();
    }
}
