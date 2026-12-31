//! Windows that the graphics card draws to.
//!
//! The system can make whoever wants to draw wait until the screen is ready, so
//! that happens on a thread of its own. It always draws the newest frame.

use crate::card::{Card, Frame, Recording};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often a frame is tried again at once if the system has no room for it.
const TRIES: usize = 5;
const PAUSE: Duration = Duration::from_millis(4);
/// How long to wait before the next tries, which doubles each time up to the
/// second one.
const PAUSES: [Duration; 2] = [Duration::from_millis(16), Duration::from_secs(1)];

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
    /// Whether nobody can see the window.
    is_hidden: bool,
    /// When to try again to show a frame that the system did not take, and how
    /// long that was waited for.
    late: Option<(Instant, Duration)>,
}

/// When there is something to do.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Due {
    Now,
    At(Instant),
    /// Not before something new comes.
    Never,
}

impl Next {
    /// Has a new frame shown instead of what waits.
    fn put(&mut self, frame: Frame, shown: Shown) {
        self.frame = Some((frame, Instant::now()));
        self.shown.push(shown);
        self.late = None;
    }

    /// Keeps a frame that the system did not take, as nobody draws it again.
    fn missed(&mut self, now: Instant) {
        // Whoever wants to know when it showed cannot learn anything from it now.
        self.shown.clear();
        let pause = self.late.map_or(PAUSES[0], |(_, last)| (2 * last).min(PAUSES[1]));
        self.late = Some((now + pause, pause));
    }

    fn hide(&mut self, is_hidden: bool) {
        self.is_hidden = is_hidden;
        // The system may take it now.
        self.late = self.late.map(|_| (Instant::now(), PAUSES[0]));
    }

    fn due(&self, now: Instant) -> Due {
        match self.late {
            _ if self.is_closed => Due::Now,
            _ if self.frame.is_none() => Due::Never,
            Some(_) if self.is_hidden => Due::Never,
            Some((at, _)) if at > now => Due::At(at),
            _ => Due::Now,
        }
    }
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
    /// before a frame is shown, `after` once it was, and `missed` if the system did
    /// not take it, all on another thread.
    pub fn new(
        card: Arc<Card>,
        window: impl Into<wgpu::SurfaceTarget<'static>>,
        before: impl Fn() + Send + 'static,
        after: impl Fn(Report) + Send + 'static,
        missed: impl Fn() + Send + 'static,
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
        let run = move || presenter.run(&before, &after, &missed);
        let thread = std::thread::Builder::new().name("screen".into()).spawn(run).ok()?;
        Some(Self { canvas: Recording::new(card), desk, thread: Some(thread), _surface: surface })
    }

    /// Shows what was drawn on the canvas, instead of what waits to be shown.
    /// Calls `shown` afterwards on another thread, or never if the system does not
    /// take it at once.
    pub fn show(&mut self, shown: impl FnOnce() + Send + 'static) {
        let frame = self.canvas.finish();
        self.desk.lock().put(frame, Box::new(shown));
        self.desk.is_new.notify_one();
    }

    /// Notes whether anybody can see the window. What the system did not take is
    /// shown as soon as somebody does.
    pub fn hide(&self, is_hidden: bool) {
        self.desk.lock().hide(is_hidden);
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
    fn run(mut self, before: &dyn Fn(), after: &dyn Fn(Report), missed: &dyn Fn()) {
        while let Some(size) = self.wait() {
            let start = Instant::now();
            if size != self.size {
                self.configure(size);
            }
            let Some(target) = self.target() else {
                // Nobody sees the window, or the system is busy or asleep.
                self.desk.lock().missed(Instant::now());
                missed();
                continue;
            };
            let waited = start.elapsed();
            // There can be a newer one by now.
            let mut next = self.desk.lock();
            let Some((frame, since)) = next.frame.take_if(|(frame, _)| frame.size == self.size) else {
                continue;
            };
            let shown = std::mem::take(&mut next.shown);
            next.late = None;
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
        let mut next = self.desk.lock();
        loop {
            let now = Instant::now();
            next = match next.due(now) {
                Due::Now => break,
                Due::Never => self.desk.is_new.wait(next).unwrap_or_else(PoisonError::into_inner),
                Due::At(at) => {
                    let waited = self.desk.is_new.wait_timeout(next, at - now);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_that_the_system_did_not_take_are_tried_again() {
        let mut next = Next::default();
        let start = Instant::now();
        assert_eq!(next.due(start), Due::Never);
        next.put(Frame::default(), Box::new(|| {}));
        assert_eq!(next.due(start), Due::Now);
        // Each time a little later, but always again.
        let (mut now, mut last) = (start, Duration::ZERO);
        for _ in 0..20 {
            next.missed(now);
            let Due::At(at) = next.due(now) else { panic!("it was dropped") };
            assert!(at - now >= last && at - now <= PAUSES[1]);
            (last, now) = (at - now, at);
            assert_eq!(next.due(now), Due::Now);
        }
        // Another one does not wait for that.
        next.missed(now);
        next.put(Frame::default(), Box::new(|| {}));
        assert_eq!(next.due(now), Due::Now);
        // Nothing goes on while nobody can see it, and all of it right after.
        next.missed(now);
        next.hide(true);
        assert_eq!(next.due(now + 100 * PAUSES[1]), Due::Never);
        next.hide(false);
        assert_eq!(next.due(Instant::now()), Due::Now);
        next.is_closed = true;
        assert_eq!(next.due(start), Due::Now);
    }

    #[test]
    fn windows_that_are_seen_again_wait_for_their_next_frame() {
        let mut next = Next::default();
        next.hide(true);
        next.hide(false);
        assert_eq!(next.due(Instant::now()), Due::Never);
        // A window can be drawn before the system says that it is seen.
        next.hide(true);
        next.put(Frame::default(), Box::new(|| {}));
        assert_eq!(next.due(Instant::now()), Due::Now);
    }
}
