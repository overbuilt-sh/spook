//! What windows are drawn on: the graphics card, or pixels that the system
//! copies.

use crate::settings::Settings;
use softbuffer::{Context, Surface};
use spook_compositor::{Area, Card, Parts, Past, Report, Screen, Software};
use spook_engine::trace;
use std::error::Error;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

#[cfg(any(target_os = "macos", test))]
mod wrapper;
#[cfg(any(target_os = "macos", test))]
pub(crate) use wrapper::Wrapper;

/// What all windows share.
pub struct Outputs {
    context: Context<OwnedDisplayHandle>,
    /// Nothing until a window looked for one.
    card: Option<Option<Arc<Card>>>,
}

pub enum Output {
    Card(Arc<Card>, Screen),
    Pixels(Pixels),
}

/// A window without the card.
pub struct Pixels {
    surface: Surface<OwnedDisplayHandle, Arc<Window>>,
    /// Used instead of the surface if the system has them.
    #[cfg(target_os = "macos")]
    shared: Option<crate::platform::surfaces::Surfaces>,
    canvas: Software,
    past: Past,
    /// Whether each frame is drawn and copied as a whole. `SPOOK_WHOLE=1` asks for
    /// that, in case something goes wrong with parts.
    is_whole: bool,
    /// When the system was last told that everything is new.
    renewed: Option<Instant>,
}

/// How often everything is shown again while parts of the window are. X11 forgets
/// what others were in front of, and says so in ways that can get lost.
const RENEWAL: Duration = Duration::from_secs(1);

impl Outputs {
    pub fn new(display: OwnedDisplayHandle) -> Result<Self, Box<dyn Error>> {
        Ok(Self { context: Context::new(display)?, card: None })
    }

    /// Uses the card if the user wants that and there is one that works.
    /// `SPOOK_CARD` is for trying it out, counts more than the setting, and does
    /// with a driver that only stands in for one.
    pub fn open(&mut self, window: &Arc<Window>, settings: &Settings) -> Result<Output, Box<dyn Error>> {
        let is_forced = std::env::var("SPOOK_CARD").ok().map(|value| value == "1");
        if is_forced.or(settings.uses_card).unwrap_or(false)
            && let Some(card) = self.card(is_forced.is_some())
            && let Some(screen) = screen(&card, window)
        {
            return Ok(Output::Card(card, screen));
        }
        self.pixels(window)
    }

    /// Goes on without the card if that failed.
    pub fn check(&self, output: &mut Output, window: &Arc<Window>) -> Result<(), Box<dyn Error>> {
        if matches!(output, Output::Card(card, _) if card.is_broken()) {
            *output = self.pixels(window)?;
        }
        Ok(())
    }

    fn pixels(&self, window: &Arc<Window>) -> Result<Output, Box<dyn Error>> {
        let surface = Surface::new(&self.context, window.clone())?;
        let is_whole = std::env::var("SPOOK_WHOLE").is_ok_and(|value| value == "1");
        #[cfg(target_os = "macos")]
        let shared = if is_whole { None } else { crate::platform::surfaces::Surfaces::new(window) };
        #[cfg(target_os = "macos")]
        trace::note(format_args!("surfaces {}", shared.is_some()));
        Ok(Output::Pixels(Pixels {
            #[cfg(target_os = "macos")]
            shared,
            surface,
            canvas: Software::default(),
            past: Past::default(),
            is_whole,
            renewed: None,
        }))
    }

    fn card(&mut self, may_be_slow: bool) -> Option<Arc<Card>> {
        let find = || {
            let card = Card::find(may_be_slow);
            if trace::is_on() {
                let name = card.as_ref().map_or("none".to_owned(), |card| card.name());
                trace::note(format_args!("card {name}"));
            }
            card
        };
        self.card.get_or_insert_with(find).clone().filter(|card| !card.is_broken())
    }
}

fn screen(card: &Arc<Card>, window: &Arc<Window>) -> Option<Screen> {
    let before = {
        let window = window.clone();
        move || window.pre_present_notify()
    };
    let after = {
        let (card, window) = (card.clone(), window.clone());
        move |Report { took, waited }| {
            if trace::is_on() {
                let [took, waited] = [took, waited].map(|time| time.as_secs_f64() * 1000.0);
                trace::note(format_args!("presented {took:.1} waited {waited:.1}"));
            }
            if card.is_broken() {
                window.request_redraw();
            }
        }
    };
    Screen::new(card.clone(), window.clone(), before, after)
}

impl Output {
    #[cfg(target_os = "macos")]
    pub fn update_glass(&mut self, window: &Window) {
        if let Self::Pixels(output) = self
            && let Some(shared) = &mut output.shared
        {
            shared.update(window);
        }
    }

    /// Calls `draw` with something to draw on, and shows the result. Then calls
    /// what that returned, maybe on another thread. `draw` is called once more if
    /// everything has to be drawn after all. `is_asked` is false if the system
    /// wants the frame, as it may have lost what was there.
    pub fn draw<Shown: FnOnce() + Send + 'static>(
        &mut self,
        window: &Window,
        size: (NonZeroU32, NonZeroU32),
        is_asked: bool,
        #[cfg(target_os = "macos")] wrapper: Wrapper,
        mut draw: impl FnMut(&mut dyn spook_compositor::Canvas) -> Shown,
    ) -> Result<(), Box<dyn Error>> {
        let pixels = (size.0.get(), size.1.get());
        match self {
            Self::Card(_, screen) => {
                screen.canvas.start(pixels);
                let shown = draw(&mut screen.canvas);
                if trace::is_on() {
                    let (new, all) = (screen.canvas.uploaded(), screen.canvas.weight());
                    trace::note(format_args!("card uploaded {new} holds {all}"));
                }
                screen.show(shown);
            }
            Self::Pixels(output) => {
                if output.is_whole {
                    output.canvas.forget();
                }
                output.canvas.start(pixels);
                let mut shown = draw(&mut output.canvas);
                if !output.canvas.finish() {
                    output.canvas.start(pixels);
                    shown = draw(&mut output.canvas);
                    // This time it was drawn as a whole.
                    let _ = output.canvas.finish();
                }
                output.show(
                    window,
                    size,
                    is_asked,
                    #[cfg(target_os = "macos")]
                    wrapper,
                )?;
                shown();
            }
        }
        Ok(())
    }
}

impl Output {
    /// Has the next frame shown as a whole, as others were in front of the window,
    /// and gives memory back while nobody sees it.
    pub fn renew(&mut self, is_hidden: bool) {
        let Self::Pixels(output) = self else { return };
        output.renewed = None;
        #[cfg(target_os = "macos")]
        if let Some(shared) = output.shared.as_mut().filter(|_| is_hidden) {
            shared.rest();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = is_hidden;
    }
}

impl Pixels {
    fn show(
        &mut self,
        window: &Window,
        size: (NonZeroU32, NonZeroU32),
        is_asked: bool,
        #[cfg(target_os = "macos")] wrapper: Wrapper,
    ) -> Result<(), Box<dyn Error>> {
        let changed = self.canvas.changed();
        // A frame without anything new is for something that we do not know of.
        let is_partial = is_asked
            && !changed.is_empty()
            && self.renewed.is_some_and(|renewed| renewed.elapsed() < RENEWAL);
        self.past.note((size.0.get(), size.1.get()), changed.clone());
        let news = if is_partial { self.past.since(1) } else { self.past.since(0) };
        if !is_partial {
            self.renewed = Some(Instant::now());
        }
        #[cfg(target_os = "macos")]
        if let Some(shared) = &mut self.shared {
            let (width, height) = (size.0.get() as usize, size.1.get() as usize);
            let glass = shared.has_glass();
            window.pre_present_notify();
            let is_shown = shared.show((width, height), |age, stride, pixels| {
                let lacks = self.past.since(age);
                for part in lacks.iter() {
                    copy(self.canvas.pixels(), (width, pixels), (stride, 255), part);
                    if glass {
                        wrapper.reveal(pixels, stride, part);
                    }
                }
            });
            if is_shown {
                return Ok(());
            }
            // The system has none for this size, so it gets pictures as a whole.
            self.shared = None;
            trace::note(format_args!("surfaces false"));
        }
        self.surface.resize(size.0, size.1)?;
        let mut buffer = self.surface.buffer_mut()?;
        let width = size.0.get() as usize;
        let lacks = self.past.since(buffer.age().into());
        for part in lacks.iter() {
            copy(self.canvas.pixels(), (width, &mut buffer), (width, 0), part);
        }
        window.pre_present_notify();
        buffer.present_with_damage(&rects(&news))?;
        Ok(())
    }
}

/// Copies a part of a window of some width to what systems want to have, where
/// rows can be further apart. `alpha` is what they get for that.
pub(crate) fn copy(
    from: &[u8],
    (width, to): (usize, &mut [u32]),
    (stride, alpha): (usize, u8),
    [left, top, right, bottom]: Area,
) {
    let from = from.as_chunks::<4>().0;
    for y in top..bottom {
        let to = &mut to[y * stride + left..y * stride + right];
        for (to, [r, g, b, _]) in to.iter_mut().zip(&from[y * width + left..y * width + right]) {
            *to = u32::from_be_bytes([alpha, *r, *g, *b]);
        }
    }
}

fn rects(parts: &Parts) -> Vec<softbuffer::Rect> {
    let side = |from: usize, to: usize| NonZeroU32::new((to - from) as u32);
    let rect = |[left, top, right, bottom]: Area| {
        let (width, height) = (side(left, right)?, side(top, bottom)?);
        Some(softbuffer::Rect { x: left as u32, y: top as u32, width, height })
    };
    parts.iter().filter_map(rect).collect()
}
