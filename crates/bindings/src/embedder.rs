//! What the engine around the document provides.

use spook_dom::NodeId;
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

/// <https://fetch.spec.whatwg.org/#concept-request-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    NoCors,
    Cors,
    SameOrigin,
    Navigate,
}

/// <https://fetch.spec.whatwg.org/#concept-request-credentials-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Credentials {
    Omit,
    SameOrigin,
    #[default]
    Include,
}

/// <https://fetch.spec.whatwg.org/#concept-request-redirect-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Redirect {
    #[default]
    Follow,
    Error,
    Manual,
}

/// <https://fetch.spec.whatwg.org/#concept-request>
#[derive(Clone, Debug)]
pub struct Request {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub mode: Mode,
    pub credentials: Credentials,
    pub redirect: Redirect,
    /// The document that asks.
    pub client: Url,
    /// What to send as the referrer, if anything.
    pub referrer: Option<Url>,
}

impl Request {
    pub fn get(url: Url, client: Url) -> Self {
        Self {
            url,
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            mode: Mode::NoCors,
            credentials: Credentials::Include,
            redirect: Redirect::Follow,
            referrer: Some(client.clone()),
            client,
        }
    }
}

/// How much a page may know about a response:
/// <https://fetch.spec.whatwg.org/#concept-response-type>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResponseKind {
    #[default]
    Basic,
    Cors,
    Opaque,
    OpaqueRedirect,
}

#[derive(Clone, Debug)]
pub struct Response {
    pub url: Url,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub kind: ResponseKind,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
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

/// The engine around a document. Implementations must not call back into
/// scripts from any of these.
pub trait Embedder {
    fn console(&self, level: &str, message: &str);

    /// Starts to load something. The answer goes to `World::respond`.
    fn request(&self, id: u64, request: Request);

    fn cancel(&self, id: u64);

    fn navigate(&self, navigation: Navigation);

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

    /// The computed or used value of a property, serialized.
    fn computed_value(&self, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String>;

    /// The names of the custom properties an element has.
    fn custom_properties(&self, node: NodeId) -> Vec<String>;

    fn matches_media(&self, query: &str) -> bool;

    fn picture(&self, url: &Url) -> Picture;

    // Data that outlives the document.

    fn cookies(&self, url: &Url) -> String;

    fn set_cookie(&self, url: &Url, cookie: &str);

    /// The storage area of an origin, for all pages or only this one.
    fn storage(&self, origin: &str, session: bool) -> std::rc::Rc<std::cell::RefCell<Vec<(String, String)>>>;

    /// How many entries the history has.
    fn history_length(&self) -> usize;
}
