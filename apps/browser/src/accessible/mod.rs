//! Connects windows to screen readers and whatever else helps people to use
//! them.
//!
//! Nothing here costs anything until the system says that something of that
//! kind runs. Then the window asks the pages and its interface for their trees,
//! sends them on as [`Tell`]s with what changes, and gets an [`Ask`] for
//! whatever the user does through a screen reader.
#![cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "AT-SPI needs parts of it that others do not")
)]

#[cfg(target_os = "linux")]
mod atspi;
mod scene;
mod table;
mod text;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "tests do not need all of it"))]
mod voiceover;

pub use scene::{Place, SurfaceId, Window};

use serde::{Deserialize, Serialize};
use spook_engine::accessibility::{Id, Spot, Update};

/// What changed in the documents of some surfaces.
pub type Updates = Vec<(SurfaceId, Vec<Update>)>;

/// What the window says to screen readers.
pub enum Tell {
    /// How a window is now, and what changed in its interface.
    Window(Window, Updates),
    WindowClosed(u64),
    Updates(SurfaceId, Vec<Update>),
    SurfaceClosed(SurfaceId),
}

/// What screen readers want from the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Something wants to know what is there, from now on or not any more.
    Listen(bool),
    /// The user wants this done in a window.
    Do(SurfaceId, Id, Act),
}

/// Something that a screen reader can do for the user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Act {
    Press,
    Focus,
    /// Scrolls until it is seen.
    Reveal,
    /// Puts this into a field.
    Write(String),
    SetValue(f64),
    /// A relative slider action, resolved against the live page.
    #[cfg(any(target_os = "macos", test))]
    StepRange {
        increase: bool,
    },
    /// Selects from one place to another, or puts the caret at one.
    Select([Spot; 2]),
}

/// The way to screen readers. It is there even if none of them runs.
pub struct Link {
    #[cfg(target_os = "linux")]
    inbox: std::sync::mpsc::Sender<atspi::Input>,
    #[cfg(target_os = "macos")]
    desk: std::rc::Rc<voiceover::system::Desk>,
}

impl Link {
    /// `ask` is called from other threads.
    #[cfg(target_os = "linux")]
    pub fn new(ask: impl Fn(Ask) + Send + 'static) -> Self {
        Self { inbox: atspi::start(Box::new(ask)) }
    }

    #[cfg(target_os = "linux")]
    pub fn tell(&self, tell: Tell) {
        // This only fails if there is no bus, so nobody wants to know.
        let _ = self.inbox.send(atspi::Input::Tell(tell));
    }

    #[cfg(target_os = "macos")]
    pub fn new(ask: impl Fn(Ask) + Send + 'static) -> Self {
        Self { desk: voiceover::start(Box::new(ask)) }
    }

    #[cfg(target_os = "macos")]
    pub fn tell(&self, tell: Tell) {
        self.desk.tell(tell);
    }

    /// Has the system find a window, if it does not do that by itself.
    #[cfg(target_os = "macos")]
    pub fn attach(&self, id: u64, window: &winit::window::Window) {
        voiceover::attach(&self.desk, id, window);
    }

    #[cfg(not(target_os = "macos"))]
    pub fn attach(&self, _: u64, _: &winit::window::Window) {}

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn new(_: impl Fn(Ask) + Send + 'static) -> Self {
        Self {}
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn tell(&self, _: Tell) {}
}
