//! What windows are drawn on: the graphics card, or pixels that the system
//! copies.

use crate::settings::Settings;
use softbuffer::{Context, Surface};
use spook_compositor::{Card, Report, Screen, Software};
use spook_engine::trace;
use std::error::Error;
use std::num::NonZeroU32;
use std::sync::Arc;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

/// What all windows share.
pub struct Outputs {
    context: Context<OwnedDisplayHandle>,
    /// Nothing until a window looked for one.
    card: Option<Option<Arc<Card>>>,
}

pub enum Output {
    Card(Arc<Card>, Screen),
    Pixels(Surface<OwnedDisplayHandle, Arc<Window>>, Software),
}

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
        Ok(Output::Pixels(Surface::new(&self.context, window.clone())?, Software::default()))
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
    /// Calls `draw` with something to draw on, and shows the result. Then calls
    /// what that returned, maybe on another thread.
    pub fn draw<Shown: FnOnce() + Send + 'static>(
        &mut self,
        window: &Window,
        size: (NonZeroU32, NonZeroU32),
        draw: impl FnOnce(&mut dyn spook_compositor::Canvas) -> Shown,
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
            Self::Pixels(surface, canvas) => {
                canvas.start(pixels);
                let shown = draw(canvas);
                surface.resize(size.0, size.1)?;
                let mut buffer = surface.buffer_mut()?;
                for (to, [r, g, b, _]) in buffer.iter_mut().zip(canvas.pixels().as_chunks::<4>().0) {
                    *to = u32::from_be_bytes([0, *r, *g, *b]);
                }
                window.pre_present_notify();
                buffer.present()?;
                shown();
            }
        }
        Ok(())
    }
}
