//! Windows that the graphics card draws to.
//!
//! The system can make whoever wants to draw wait until the screen is ready, so
//! that happens on a thread of its own. It always draws the newest frame.

use crate::card::{Card, Frame, Recording};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often a frame is tried again if the system has no room for it.
const TRIES: usize = 5;
const PAUSE: Duration = Duration::from_millis(4);

/// What became of a frame.
#[derive(Clone, Copy, Debug)]
pub struct Report {
    /// From when it was handed over until the card had it.
    pub took: Duration,
    /// The part of that in which the system had no room for it.
    pub waited: Duration,
}

type Shown = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Next {
    frame: Option<(Frame, Instant)>,
    /// What to call once it is shown, also for frames that it replaced.
    shown: Vec<Shown>,
    is_closed: bool,
}

#[derive(Default)]
struct Desk {
    next: Mutex<Next>,
    is_new: Condvar,
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, Next> {
        self.next.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A window on the card.
pub struct Screen {
    pub canvas: Recording,
    desk: Arc<Desk>,
    thread: Option<JoinHandle<()>>,
    /// Systems want the last of these to go on the thread that made it.
    _surface: Arc<wgpu::Surface<'static>>,
}

impl Screen {
    /// Has to be called on the thread of the window. `before` is called right
    /// before a frame is shown, and `after` once it was, both on another thread.
    pub fn new(
        card: Arc<Card>,
        window: impl Into<wgpu::SurfaceTarget<'static>>,
        before: impl Fn() + Send + 'static,
        after: impl Fn(Report) + Send + 'static,
    ) -> Option<Self> {
        let surface = Arc::new(card.instance.create_surface(window).ok()?);
        let format = {
            use wgpu::TextureFormat::{Bgra8Unorm, Rgba8Unorm};
            let formats = surface.get_capabilities(&card.adapter).formats;
            formats.into_iter().find(|format| matches!(format, Bgra8Unorm | Rgba8Unorm))?
        };
        let desk = Arc::<Desk>::default();
        let presenter = Presenter {
            pipeline: card.pipeline(format),
            card: card.clone(),
            surface: surface.clone(),
            format,
            size: (0, 0),
            desk: desk.clone(),
        };
        let run = move || presenter.run(&before, &after);
        let thread = std::thread::Builder::new().name("screen".into()).spawn(run).ok()?;
        Some(Self { canvas: Recording::new(card), desk, thread: Some(thread), _surface: surface })
    }

    /// Shows what was drawn on the canvas, instead of what waits to be shown.
    /// Calls `shown` afterwards on another thread, or never if nobody can see the
    /// window.
    pub fn show(&mut self, shown: impl FnOnce() + Send + 'static) {
        let frame = self.canvas.finish();
        let mut next = self.desk.lock();
        next.frame = Some((frame, Instant::now()));
        next.shown.push(Box::new(shown));
        drop(next);
        self.desk.is_new.notify_one();
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.desk.lock().is_closed = true;
        self.desk.is_new.notify_one();
        if let Some(thread) = self.thread.take() {
            // If it panicked, there is nothing to wait for.
            let _ = thread.join();
        }
    }
}

struct Presenter {
    card: Arc<Card>,
    surface: Arc<wgpu::Surface<'static>>,
    pipeline: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    desk: Arc<Desk>,
}

impl Presenter {
    fn run(mut self, before: &dyn Fn(), after: &dyn Fn(Report)) {
        while let Some(size) = self.wait() {
            let start = Instant::now();
            if size != self.size {
                self.configure(size);
            }
            let Some(target) = self.target() else {
                // Nobody sees the window. It is drawn again once somebody does.
                let mut next = self.desk.lock();
                (next.frame, next.shown) = (None, Vec::new());
                continue;
            };
            let waited = start.elapsed();
            // There can be a newer one by now.
            let mut next = self.desk.lock();
            let Some((frame, since)) = next.frame.take_if(|(frame, _)| frame.size == self.size) else {
                continue;
            };
            let shown = std::mem::take(&mut next.shown);
            drop(next);
            self.card.draw(&frame, &self.pipeline, &target.texture.create_view(&Default::default()));
            before();
            self.card.queue.present(target);
            shown.into_iter().for_each(|shown| shown());
            after(Report { took: since.elapsed(), waited });
        }
    }

    /// Waits for a frame, and returns its size, or nothing at the end.
    fn wait(&self) -> Option<(u32, u32)> {
        let is_idle = |next: &mut Next| next.frame.is_none() && !next.is_closed;
        let next = self.desk.is_new.wait_while(self.desk.lock(), is_idle);
        let next = next.unwrap_or_else(PoisonError::into_inner);
        next.frame.as_ref().filter(|_| !next.is_closed).map(|(frame, _)| frame.size)
    }

    fn configure(&mut self, size: (u32, u32)) {
        self.size = size;
        let most = self.card.device.limits().max_texture_dimension_2d;
        self.surface.configure(
            &self.card.device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: self.format,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width: size.0.clamp(1, most),
                height: size.1.clamp(1, most),
                present_mode: wgpu::PresentMode::Fifo,
                // More would only make frames older.
                desired_maximum_frame_latency: 1,
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: Vec::new(),
            },
        );
    }

    fn target(&mut self) -> Option<wgpu::SurfaceTexture> {
        use wgpu::CurrentSurfaceTexture as Current;
        for _ in 0..TRIES {
            match self.surface.get_current_texture() {
                Current::Success(target) | Current::Suboptimal(target) => return Some(target),
                Current::Outdated | Current::Lost => self.configure(self.size),
                Current::Timeout => std::thread::sleep(PAUSE),
                Current::Occluded | Current::Validation => return None,
            }
        }
        None
    }
}
