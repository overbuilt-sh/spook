//! What the engine around the document provides.

use spook_dom::NodeId;
pub use spook_net::{Credentials, Mode, Redirect, Request, Response, ResponseKind};
use std::time::Duration;
use url::Url;

/// A box in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Values that a script stored with a history entry.
pub type State = std::rc::Rc<crate::html::structured_clone::Stored>;

/// A change to what the window shows, asked for by a script.
#[derive(Clone, Debug)]
#[expect(clippy::large_enum_variant, reason = "there is hardly ever more than one")]
pub enum Navigation {
    /// Loads a document. A replacement does not get a history entry.
    To {
        request: Request,
        replace: bool,
    },
    Reload,
    /// Goes this many entries forward, or back if negative.
    Traverse(i32),
    /// The document's address changed without loading anything.
    SameDocument {
        url: Url,
        replace: bool,
        state: Option<State>,
    },
}

/// Pictures belong to the engine; scripts only ask how they are doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    Loading,
    Failed,
    Loaded(u32, u32),
}

/// Loads things for the workers of a page, on whatever thread they are.
pub trait Loader: Send + Sync {
    /// Calls `done` with the answer, on any thread.
    fn load(&self, request: Request, done: Box<dyn FnOnce(Result<Response, String>) + Send>);

    /// Wakes the thread of the page, for a call to `World::run`.
    fn wake(&self);
}

/// The engine around a document. Implementations must not call back into
/// scripts from any of these.
pub trait Embedder {
    fn console(&self, level: &str, message: &str);

    /// Starts to load something. The answer goes to `World::respond`.
    fn request(&self, id: u64, request: Request);

    fn cancel(&self, id: u64);

    /// Loads something while the script waits, for this long at most.
    fn request_now(&self, request: Request, limit: Duration) -> Result<Response, String>;

    fn loader(&self) -> std::sync::Arc<dyn Loader>;

    fn navigate(&self, navigation: Navigation);

    /// The view of a document inside of this one, whose size is that of the
    /// element that shows it, or of one in a window of its own.
    fn open_view(
        self: std::rc::Rc<Self>,
        document: NodeId,
        url: &Url,
        encoding: spook_encoding::Encoding,
        container: Option<NodeId>,
    ) -> std::rc::Rc<dyn Embedder>;

    /// Whether scripts and links can open windows. Without, they use the one
    /// that is there.
    fn opens_windows(&self) -> bool {
        false
    }

    /// Shows a message, and returns once the user dismissed it.
    fn alert(&self, _message: &str) {}

    /// Asks a question, which without anyone to answer is a no.
    fn confirm(&self, _message: &str) -> bool {
        false
    }

    /// Reveals an element by scrolling.
    fn reveal(&self, _node: NodeId) {}

    /// Asks to be run again after some time, or as soon as possible.
    fn wake_after(&self, delay: Duration);

    /// Asks for a call to `World::run_frame` soon.
    fn wake_for_frame(&self);

    // Style sheets.

    /// Says that a `<style>` or `<link>` changed, came or went.
    fn sheets_changed(&self);

    /// Whether scripts have to wait for style sheets before them.
    fn has_pending_sheets(&self) -> bool;

    /// Whether the sheet of a `<style>` or `<link>` could be loaded, or `None`
    /// while that is not known yet.
    fn sheet_state(&self, node: NodeId) -> Option<bool>;

    // Layout. Asking brings it up to date.

    /// The viewport's size.
    fn viewport(&self) -> [f64; 2];

    fn device_pixel_ratio(&self) -> f64;

    /// The border boxes of an element, relative to the viewport.
    fn boxes(&self, node: NodeId) -> Vec<Rect>;

    /// The widths of an element's borders: top, right, bottom and left.
    fn borders(&self, node: NodeId) -> [f64; 4];

    /// The size of what is inside an element's padding box, however much of it
    /// is seen.
    fn scroll_size(&self, node: NodeId) -> [f64; 2];

    fn page_size(&self) -> [f64; 2];

    fn scroll(&self) -> [f64; 2];

    fn scroll_to(&self, x: f64, y: f64) -> bool;

    /// The topmost element at a point of the viewport.
    fn element_at(&self, x: f64, y: f64) -> Option<NodeId>;

    /// The same, but looks into the documents inside too.
    fn target_at(&self, x: f64, y: f64) -> Option<NodeId> {
        self.element_at(x, y)
    }

    /// The computed or used value of a property, serialized.
    fn computed_value(&self, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String>;

    /// The names of the custom properties an element has.
    fn custom_properties(&self, node: NodeId) -> Vec<String>;

    fn matches_media(&self, query: &str) -> bool;

    fn picture(&self, url: &Url) -> Picture;

    // Canvases.

    fn fonts(&self) -> std::rc::Rc<spook_text::Fonts>;

    /// The pixels of a picture that has loaded.
    fn pixels(&self, _url: &Url) -> Option<spook_graphics::surface::Picture> {
        None
    }

    /// Says what a `<canvas>` shows from now on.
    fn show_surface(&self, _node: NodeId, _surface: &crate::SharedSurface) {}

    /// Says that something was drawn on a surface.
    fn surface_changed(&self) {}

    /// Says that a surface has another size.
    fn surface_resized(&self) {}

    /// The user's languages and time zone.
    fn region(&self) -> crate::Region {
        crate::Region::default()
    }

    // Data that outlives the document.

    fn cookies(&self, url: &Url) -> String;

    fn set_cookie(&self, url: &Url, cookie: &str);

    /// The storage area of an origin, for all pages or only this one.
    fn storage(&self, origin: &str, session: bool) -> std::rc::Rc<crate::StorageArea>;

    /// How many entries the history has.
    fn history_length(&self) -> usize;
}
