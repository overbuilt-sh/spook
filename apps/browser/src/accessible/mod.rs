//! Connects windows to screen readers and whatever else helps people to use
//! them.
//!
//! Nothing here costs anything until the system says that something of that
//! kind runs. Then the window asks the pages and its interface for their trees,
//! sends them on as [`Tell`]s with what changes, and gets an [`Ask`] for
//! whatever the user does through a screen reader.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "nothing reads it yet"))]

#[cfg(target_os = "linux")]
mod atspi;
mod scene;
mod text;

pub use scene::{Place, SurfaceId, Window};

use serde::{Deserialize, Serialize};
use spook_engine::accessibility::{Id, Update};

/// What the window says to screen readers.
pub enum Tell {
    Window(Window),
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
}

/// The way to screen readers. It is there even if none of them runs.
pub struct Link {
    #[cfg(target_os = "linux")]
    inbox: std::sync::mpsc::Sender<atspi::Input>,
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

    #[cfg(not(target_os = "linux"))]
    pub fn new(_: impl Fn(Ask) + Send + 'static) -> Self {
        Self {}
    }

    #[cfg(not(target_os = "linux"))]
    pub fn tell(&self, _: Tell) {}
}
