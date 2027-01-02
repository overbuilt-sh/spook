//! What the engine around the document provides.

use crate::dom::range::{LiveRange, Point};
use crate::html::choices::ChoiceRequest;
use crate::html::clipboard::{Tell, TellItem};
use crate::html::files::FileRequest;
use crate::html::forms::Problem;
use crate::html::geolocation::{NoPlace, Seeker};
use crate::html::notifications::Notice;
use crate::html::permission_status::{Permission, Permit, TellPermit};
use crate::html::pickers::PickerRequest;
use crate::html::storage::{SessionAreas, StorageArea};
use crate::html::tabs::{Tab, TabFrame};
use crate::post::Post;
use crate::service_workers::ServiceWorkers;
pub use crate::svg::Side;
use spook_animation::{Animations, Handle, Line, Target};
use spook_css::filter::Filter;
use spook_css::font::FontFace;
use spook_css::{Color, ComputedStyle, CueClasses, Declaration, Longhand};
use spook_dom::{Element, Namespace, NodeId};
use spook_net::policies::Cause;
pub use spook_net::policies::{Destination, Policies, ReferrerPolicy};
use spook_net::ports::Ports;
pub use spook_net::{
    CacheMode, Credentials, Mode, Priority, Redirect, Request, Response, ResponseKind, Revisit,
};
use spook_net::{
    Control, Cookies, Event, EventStream, Load, Loading, Place, ScriptCookies, Socket, StreamNews, TellSocket,
};
use spook_storage::Stores;
use spook_text::OutlineCommand;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// A box in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A text or picture that shows in a window.
#[derive(Clone, Debug)]
pub struct ShownContent {
    /// The element that has it. For text, that is the block that it is in.
    pub node: NodeId,
    /// Tells the texts and pictures of an element apart, however they change.
    pub key: u64,
    /// Where the picture comes from.
    pub url: Option<String>,
    /// Where it is in the window, even if other boxes cut it off.
    pub rect: Rect,
    /// How much its area counts. Pictures that are drawn larger than they are
    /// count for less.
    pub scale: f64,
}

/// A place in the text at a point: the nearest one between two letters, and the
/// start of the letter there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextPlace {
    pub nearest: Point,
    pub under: Point,
}

/// What one selects with a double or triple click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextUnit {
    Word,
    Paragraph,
}

/// How far the end of a selection moves with a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextStep {
    Letter,
    Word,
    Line,
    LineEnd,
    Document,
}

/// Something in the clipboard of the system.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Clip {
    pub text: String,
    /// The same with how it looks, if that is known.
    pub html: Option<String>,
}

impl Clip {
    /// HTML editors use nonbreaking spaces to keep runs of typed spaces
    /// visible. Let the plain-text destination wrap those spaces normally.
    /// Form fields and text supplied by a copy handler are already literal.
    pub fn from_selection(text: String, html: Option<String>) -> Self {
        let text = if text.contains('\u{a0}') { text.replace('\u{a0}', " ") } else { text };
        Self { text, html }
    }
}

impl From<String> for Clip {
    fn from(text: String) -> Self {
        Self { text, html: None }
    }
}

/// All that pages can write to the clipboard at once, or get from it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipItem {
    pub text: Option<String>,
    pub html: Option<String>,
    /// The file of a picture.
    pub png: Option<Vec<u8>>,
}

impl From<Clip> for ClipItem {
    fn from(Clip { text, html }: Clip) -> Self {
        Self { text: Some(text), html, png: None }
    }
}

impl From<String> for ClipItem {
    fn from(text: String) -> Self {
        Clip::from(text).into()
    }
}

/// Values that a script stored with a history entry.
pub type State = Rc<crate::html::structured_clone::Stored>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontState {
    Unloaded,
    Loading,
    Loaded,
    Failed,
}

/// A place that a window was at:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#session-history-entry>
#[derive(Clone, Debug)]
pub struct Entry {
    /// What names its place, also after something else is there.
    pub key: String,
    pub id: String,
    pub url: Url,
    /// The [`crate::next_serial`] of the document that it was last shown with.
    pub document: u64,
    pub origin: url::Origin,
    /// What `history` stores with it.
    pub state: Option<State>,
    /// Shared by the host and script views of this entry. A new entry
    /// inherits the value, but later changes apply to that entry alone.
    pub manual_scroll: Rc<Cell<bool>>,
    /// What `navigation` stores with it.
    pub own: Option<State>,
    /// When it came, compared to those of other windows in the page.
    pub step: u64,
    pub referrer_policy: ReferrerPolicy,
    pub made: Option<Rc<Made>>,
}

/// What a document without a server got from the one that made it. It gets the
/// same again whenever it is shown, whoever asks for that:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-2>
#[derive(Debug)]
pub struct Made {
    pub origin: url::Origin,
    /// Where its requests come from.
    pub client: Url,
    /// What addresses in it are relative to.
    pub base: Url,
    pub policies: Policies,
}

impl Entry {
    pub fn new(url: Url, document: u64) -> Self {
        let id = || crate::crypto::random_uuid().unwrap_or_default();
        Self {
            key: id(),
            id: id(),
            origin: url.origin(),
            url,
            document,
            state: None,
            manual_scroll: Rc::default(),
            own: None,
            step: 0,
            referrer_policy: ReferrerPolicy::Unset,
            made: None,
        }
    }
}

/// What a navigation does to the entries of a window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    New,
    #[default]
    Replace,
    Reload,
    /// Goes to the entry with this ID.
    Traverse(String),
}

/// The history that a new document of the page itself is in. It has its own
/// entry already.
#[derive(Clone, Debug)]
pub struct Past {
    /// Those of the page, but not of what is inside.
    pub entries: Vec<Entry>,
    pub at: usize,
    pub step: u64,
    /// The one before this.
    pub from: Option<Entry>,
}

/// What the address of a document says about text to go to, and who asks. Only
/// the user may, and only for a document that no other page of another site
/// knows, or pages could find out what others say:
/// <https://wicg.github.io/scroll-to-text-fragment/#restricting-the-text-fragment>
#[derive(Clone, Debug, Default)]
pub struct TextRequest {
    pub directives: Option<String>,
    pub is_by_user: bool,
    /// Where it comes from, if that is a page.
    pub asker: Option<url::Origin>,
}

/// A change to what the window shows, asked for by a script.
#[derive(Clone, Debug)]
#[expect(clippy::large_enum_variant, reason = "there is hardly ever more than one")]
pub enum Navigation {
    /// Loads a document. A replacement does not get a history entry.
    To {
        request: Request,
        replace: bool,
        /// What `navigation` stores with the entry.
        own: Option<State>,
        text: TextRequest,
    },
    Reload {
        own: Option<State>,
    },
    /// Goes this many entries forward, or back if negative.
    Traverse(i32),
    /// Goes to the nearest entry of the page with this key.
    TraverseTo(String),
    /// Goes to the nearest step from this one on, or before it.
    TraverseToStep {
        step: u64,
        before: bool,
    },
    /// The document has another entry without loading anything.
    SameDocument {
        entry: Entry,
        replace: bool,
        /// Position before the script continues, or a fragment scrolls.
        previous_scroll: [f32; 2],
        /// Whether to show what the fragment names.
        scrolls: bool,
        /// What the address said about text to show instead.
        text: Option<String>,
    },
    /// Something in the page has a new entry.
    Inside {
        step: u64,
    },
    /// Steps contributed by a frame that has been discarded, in order.
    ForgetInside {
        steps: Vec<u64>,
        current: u64,
    },
    /// The entry selected before serializing the Navigation API state.
    Note {
        id: String,
        own: State,
    },
    /// Scrolls to where the current entry was.
    RestoreScroll {
        id: String,
        request: u64,
    },
}

/// What scripts can ask, while everything on the page waits.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Dialog {
    Alert(String),
    Confirm(String),
    /// Asks for a text, and has one to start with.
    Prompt(String, String),
    /// Whether the user wants to leave although something may get lost.
    Leave,
}

/// A tab that a page wants to open.
#[derive(Clone, Debug)]
pub struct NewTab {
    pub tab: Arc<Tab>,
    /// The window that opened it, if the two may know of each other.
    pub opener: Option<TabFrame>,
    pub is_in_front: bool,
    /// Whether the user did something that may have asked for this. Without, it
    /// should not open on its own, and the page is told that it did not.
    pub is_wanted: bool,
    /// Where it goes, as far as that is known.
    pub url: Option<Url>,
}

/// How a document has the text that an address names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sight {
    Missing,
    /// This has it, but something around that hides it until it is looked for.
    Hidden(NodeId),
    /// It is where the user sees it. This is the text that it starts in.
    Shown(Option<NodeId>),
}

/// Answers requests for `blob:` addresses.
pub type BlobLoader = Arc<dyn Fn(&Request) -> Result<Response, String> + Send + Sync>;

/// A picture, and how elements want it to be asked for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PictureSource {
    pub url: Url,
    /// Of a request with CORS.
    pub cors: Option<Credentials>,
    pub referrer_policy: ReferrerPolicy,
    /// The hashes that it may have, if that matters.
    pub integrity: String,
    /// What it is for, which decides which policy allows it.
    pub destination: Destination,
    /// Whether it is one of those in a `srcset`.
    pub is_from_set: bool,
    /// Whether it is not an element that asks, but its style.
    pub is_from_style: bool,
    /// What pages see as the one who asked.
    pub initiator: &'static str,
    /// Whether it is not shown, but has elements that others refer to.
    pub is_document: bool,
}

/// The pixels of a picture.
pub struct Pixels {
    pub picture: spook_graphics::surface::Picture,
    /// How large it is meant to be, which can differ from how many there are.
    pub size: [f64; 2],
    /// Whether scripts may know them.
    pub is_shared: bool,
}

/// How to prepare for requests to a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connect {
    /// Open a connection for requests that send cookies, or that do not.
    Fully { with_credentials: bool },
    /// Find out where it is.
    OnlyName,
}

/// Which of the pictures that it names an `<img>` shows.
#[derive(Clone, Debug, PartialEq)]
pub struct PictureChoice {
    pub address: String,
    /// How many of its pixels are as wide as one of CSS.
    pub density: f64,
    /// Whether it had others to choose from.
    pub is_from_set: bool,
}

impl From<Url> for PictureSource {
    fn from(url: Url) -> Self {
        Self {
            url,
            cors: None,
            referrer_policy: ReferrerPolicy::Unset,
            integrity: String::new(),
            destination: Destination::Image,
            is_from_set: false,
            is_from_style: true,
            initiator: "",
            is_document: false,
        }
    }
}

impl PictureSource {
    /// What an element at `url` asks for.
    pub fn of(element: &Element, url: Url) -> Self {
        Self {
            url,
            is_from_set: false,
            is_from_style: false,
            initiator: match element.name.as_str() {
                "embed" => "embed",
                "object" => "object",
                "input" => "input",
                "video" => "video",
                "image" if element.namespace == Namespace::Svg => "image",
                _ => "img",
            },
            is_document: false,
            destination: match element.name.as_str() {
                "embed" => Destination::Embed,
                "object" => Destination::Object,
                _ => Destination::Image,
            },
            cors: element.attr("crossorigin").map(credentials),
            integrity: String::new(),
            referrer_policy: element
                .attr("referrerpolicy")
                .and_then(ReferrerPolicy::from_name)
                .unwrap_or_default(),
        }
    }

    /// One that an element shows out of several.
    pub fn chosen(element: &Element, url: Url, choice: &PictureChoice) -> Self {
        // For others it makes no difference, and they are the same picture.
        let is_from_set = choice.is_from_set && url.scheme() == "http";
        Self { is_from_set, ..Self::of(element, url) }
    }

    /// `from` says where it is asked for.
    pub fn request(&self, from: Request) -> Request {
        Request {
            mode: if self.cors.is_some() { Mode::Cors } else { Mode::NoCors },
            credentials: self.cors.unwrap_or_default(),
            referrer_policy: self.referrer_policy.or(from.referrer_policy),
            integrity: self.integrity.clone(),
            destination: self.destination,
            is_from_set: self.is_from_set,
            initiator: if self.initiator.is_empty() { from.initiator } else { self.initiator },
            ..from
        }
    }
}

/// What a `crossorigin` attribute says:
/// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-settings-attributes>
pub fn credentials(cross_origin: &str) -> Credentials {
    if cross_origin.eq_ignore_ascii_case("use-credentials") {
        Credentials::Include
    } else {
        Credentials::SameOrigin
    }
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

    /// The cookies that service workers have.
    fn cookies(&self) -> Arc<dyn ScriptCookies> {
        Arc::new(Cookies::default())
    }

    /// Loads something, and calls `tell` with each part as it comes, on any thread.
    /// Dropping what this returns stops it.
    fn stream(&self, request: Request, mut tell: Box<dyn FnMut(Event) + Send>) -> Option<Loading> {
        self.load(
            request,
            Box::new(move |result| match result {
                Ok(mut response) => {
                    let body = std::mem::take(&mut response.body);
                    tell(Event::Start(Box::new(response)));
                    tell(Event::Data(body.into()));
                    tell(Event::End(Ok(())));
                }
                Err(reason) => tell(Event::End(Err(spook_net::Error::Network(reason)))),
            }),
        );
        None
    }

    /// Opens a stream of messages, and calls `tell` with what happens to it, on any
    /// thread. Dropping what this returns closes it.
    fn listen(&self, _: Request, _: Box<dyn FnMut(StreamNews) + Send>) -> Option<EventStream> {
        None
    }

    /// Opens a `WebSocket`. `origin` is that of whoever asks.
    fn open_socket(
        &self,
        request: Request,
        origin: String,
        protocols: Vec<String>,
        limits: spook_net::Limits,
        tell: TellSocket,
    ) -> Socket;

    /// Opens ports for a call, and calls `tell` with what happens there, on any
    /// thread. Without a network, nothing does.
    fn open_ports(&self, _: spook_net::ports::Settings, _: spook_net::ports::Tell) -> Ports {
        Ports::new(|_| {})
    }

    /// Wakes the thread of the page, for a call to `World::run`.
    fn wake(&self);
}

/// Where a letter of a `<text>` element is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgLetter {
    pub start: [f64; 2],
    pub end: [f64; 2],
    pub area: Rect,
    /// The corners of the same as it is turned.
    pub corners: [[f64; 2]; 4],
    /// In degrees.
    pub angle: f64,
    /// How far it is to the next letter. Zero for what is part of the letter
    /// before it.
    pub advance: f64,
    /// The text node that it is from, and its place there.
    pub origin: (NodeId, u32),
}

/// Where something should be within what scrolls it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alignment {
    Start,
    Center,
    End,
    /// Where it is, if all of it can be seen there.
    Nearest,
    /// The same, but in the middle if nothing of it can be seen.
    CenterIfHidden,
    /// Like CenterIfHidden, but a sticky control can occupy its own reserved edge.
    Focus,
}

/// Whether scrolling takes a moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Behavior {
    /// What the style of the box says.
    #[default]
    Auto,
    Instant,
    Smooth,
}

/// How a script scrolls something.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scrolling {
    /// Where to, across and down.
    pub to: [f64; 2],
    pub behavior: Behavior,
    /// Whether that is some way from where it is, and not just a place.
    pub is_relative: bool,
}

/// A change of snap targets, in block and inline order. The document's
/// viewport has no container element.
pub struct SnapChange {
    pub container: Option<NodeId>,
    pub targets: [Option<NodeId>; 2],
    pub changing: bool,
    pub changed: bool,
}

/// The engine around a document. Implementations must not call back into
/// scripts from any of these.
pub trait Embedder {
    fn console(&self, level: &str, message: &str);

    /// Starts to load something. The answer goes to `World::respond`.
    fn request(&self, id: u64, request: Request);

    /// The same if `preload` or `look_ahead` has started this here already.
    /// Gives the request back otherwise.
    fn request_early(&self, _id: u64, request: Request) -> Option<Request> {
        Some(request)
    }

    /// A streaming equivalent of `request` for child document navigations.
    /// Embedders with a separate request path keep delivering whole answers.
    fn frame_loader(&self) -> Option<Arc<dyn Loader>> {
        None
    }

    fn cancel(&self, id: u64);

    /// Says who may answer what the document asks for by itself, in place of a
    /// server.
    fn use_controller(&self, _: Control) {}

    /// Forgets what a server asked to be forgotten with an answer, before scripts
    /// know of that.
    fn clear_as_asked(&self) {}

    /// Starts to load something that will be asked for in the same way later.
    fn preload(&self, _request: Request) {}

    /// The page is complete, so what only later ones profit from may be loaded.
    fn page_loaded(&self) {}

    /// Starts to load what markup asks for that the parser cannot get to yet, as
    /// it waits for a script. `None` says that the parser is done.
    fn look_ahead(&self, _ahead: Option<spook_html::Ahead>) {}

    /// The head of the document named another encoding than its start seemed to
    /// have.
    fn set_encoding(&self, _encoding: spook_encoding::Encoding) {}

    /// Whether that worked, or `None` while it is on its way.
    fn preload_state(&self, _request: &Request) -> Option<bool> {
        Some(false)
    }

    /// Starts to load a page that the user may go to next.
    fn prefetch(&self, _request: Request) {}

    /// Takes that page if it is what is asked for. What this returns waits for
    /// all of it, and has nothing if it cannot be shown.
    fn take_prefetched(&self, _request: &Request) -> Option<Box<dyn FnOnce() -> Option<Response> + Send>> {
        None
    }

    /// Prepares for requests to a server.
    fn connect(&self, _url: &Url, _how: Connect) {}

    /// Loads something while the script waits, for this long at most.
    fn request_now(&self, request: Request, limit: Duration) -> Result<Response, String>;

    fn loader(&self) -> Arc<dyn Loader>;

    fn navigate(&self, navigation: Navigation);

    /// The page does not want to load what it asked for last anymore.
    fn stop_navigating(&self) {}

    /// The view of a document inside of this one, whose size is that of the
    /// element that shows it, or of one in a window of its own.
    fn open_view(
        self: Rc<Self>,
        document: NodeId,
        url: &Url,
        encoding: spook_encoding::Encoding,
        container: Option<NodeId>,
        place: Place,
        policies: Arc<Policies>,
    ) -> Rc<dyn Embedder>;

    /// Whom the document of this view asks for things as, which is nobody's
    /// site in a sandbox, and what its addresses are relative to.
    fn act_for(&self, _client: &Url, _base: &Url) {}

    /// Gives the view of a document a way to load what its scripts made.
    fn use_blobs(&self, _: BlobLoader) {}

    /// Whether scripts and links can open windows. Without, they use the one
    /// that is there.
    fn opens_windows(&self) -> bool {
        false
    }

    /// What other tabs know of the page, if there can be others.
    fn own_tab(&self) -> Option<Arc<Tab>> {
        None
    }

    /// The window that opened this page, and all tabs that this one opened.
    fn known_tabs(&self) -> (Option<TabFrame>, Vec<Arc<Tab>>) {
        (None, Vec::new())
    }

    fn open_tab(&self, _: NewTab) {}

    /// Shows a dialog and waits for the user, who can say nothing but no with
    /// `None`. What else there is to say depends on the dialog.
    fn ask(&self, _: &Dialog) -> Option<String> {
        None
    }

    /// Has the user print the page, once it is there.
    fn print(&self) {}

    /// Puts something into the clipboard of the system.
    fn copy(&self, _clip: Clip) {}

    /// Tells what is in the clipboard, or nothing if the user minds that.
    fn read_clipboard(&self, tell: Tell) {
        tell(None);
    }

    /// Whether [`Embedder::copy_item`] and [`Embedder::read_clip_item`] know of
    /// more than text.
    fn has_clip_items(&self) -> bool {
        false
    }

    /// Puts something with a picture into the clipboard of the system, in place
    /// of all that is there. This is only used if there are items.
    fn copy_item(&self, _item: ClipItem) {}

    /// Tells all that is in the clipboard, or nothing if the user minds that.
    fn read_clip_item(&self, tell: TellItem) {
        tell(None);
    }

    /// What the user said about something that the page wants to do.
    fn permit(&self, _: Permission) -> Permit {
        Permit::Denied
    }

    /// Asks the user about it.
    fn ask_permit(&self, _: Permission, tell: TellPermit) {
        tell(Permit::Denied);
    }

    /// Finds out where the user is. The page may know.
    fn locate(&self, seeker: Seeker) {
        seeker.tell(Err(NoPlace::Unavailable));
    }

    /// Tells which cameras and microphones there are.
    fn list_devices(&self, tell: Box<dyn FnOnce(Vec<spook_media::Device>) + Send>) {
        tell(Vec::new());
    }

    /// What names for devices are made with, so that nobody can guess them.
    fn device_secret(&self) -> [u8; 32] {
        [0; 32]
    }

    /// Opens a camera or microphone for as long as somebody has its source. The
    /// page may do that.
    fn open_device(&self, opening: spook_media::Opening) {
        (opening.answer)(Err("There are no devices".to_owned()));
    }

    /// Lets the user choose something of the screen for the page, which is shared for as
    /// long as somebody has the source.
    fn share_screen(&self, sharing: spook_media::Sharing) {
        (sharing.answer)(Err(spook_media::Unshared::Impossible));
    }

    /// Has the system show something. The page may do that.
    fn notify(&self, _: Notice) {}

    fn close_notice(&self, _id: u64) {}

    /// Shows the options of a `<select>`.
    fn show_choices(&self, _: ChoiceRequest) {}

    /// Has the user choose a value for a control.
    fn show_picker(&self, _: PickerRequest) {}

    /// Tells the user what is wrong with a control.
    fn show_problem(&self, _: Problem) {}

    /// Has the user choose files for a control.
    fn choose_files(&self, _: FileRequest) {}

    /// Loads something and saves it as a file, maybe with a name for it.
    fn download(&self, _: Request, _name: Option<String>) {}

    /// Saves what came instead of a document as a file.
    fn save(&self, _: Response) {}

    /// Reveals an element that gets the focus by scrolling. Unlike what
    /// <https://html.spec.whatwg.org/multipage/interaction.html#dom-focus> says,
    /// but like in other browsers, what is seen already stays where it is.
    fn reveal(&self, node: NodeId) {
        self.scroll_into_view(node, [Alignment::Focus; 2], Behavior::Auto);
    }

    /// The same, with inline and block alignment in each scrolling box.
    fn scroll_into_view(&self, _node: NodeId, _place: [Alignment; 2], _behavior: Behavior) {}

    /// Continue through these same-origin frame containers, innermost first.
    fn scroll_into_view_through(
        &self,
        node: NodeId,
        place: [Alignment; 2],
        behavior: Behavior,
        _frames: &[NodeId],
    ) {
        self.scroll_into_view(node, place, behavior);
    }

    /// Only scroll the innermost scrolling box, which may be the viewport.
    fn scroll_into_nearest(&self, _node: NodeId, _place: [Alignment; 2], _behavior: Behavior) {}

    /// Asks to be run again after some time, or as soon as possible.
    fn wake_after(&self, delay: Duration);

    /// Asks for a call to `World::run_frame` soon.
    fn wake_for_frame(&self);

    // Style sheets.

    /// Says that a `<style>` or `<link>` changed, came or went.
    fn sheets_changed(&self);

    /// Says that what is in a `<style>` changed. It gets another sheet even if
    /// it still says the same.
    fn sheet_renewed(&self, _node: NodeId) {
        self.sheets_changed();
    }

    /// Whether any style sheet that applies is on its way.
    fn has_pending_sheets(&self) -> bool;

    /// Whether something is on its way that style sheets import, without which
    /// the document is shown already.
    fn is_importing(&self) -> bool {
        false
    }

    /// Whether scripts of the parser have to wait for style sheets before them.
    fn holds_scripts(&self) -> bool {
        self.has_pending_sheets()
    }

    /// Whether the document can be seen for the first time once scripts that
    /// are in no hurry leave time for that.
    fn waits_to_show(&self) -> bool {
        false
    }

    /// Whether the sheet of a `<style>` or `<link>` could be loaded, or `None`
    /// while that is not known yet.
    fn sheet_state(&self, node: NodeId) -> Option<bool>;

    /// The fonts of style sheets.
    fn font_faces(&self) -> Vec<std::rc::Rc<FontFace>> {
        Vec::new()
    }

    /// Lets text use these too.
    fn add_fonts(&self, _faces: Vec<std::rc::Rc<FontFace>>) {}

    /// Puts another description in place of one, for the same font.
    fn change_font(&self, _old: &std::rc::Rc<FontFace>, _new: &std::rc::Rc<FontFace>) {}

    /// Loads a font, or takes it from `data`.
    fn load_font(&self, _face: &std::rc::Rc<FontFace>, _data: Option<Vec<u8>>) {}

    /// Lets a font of a worker be what was found for it, or nothing.
    fn finish_font(&self, _face: &std::rc::Rc<FontFace>, _data: Option<spook_text::FontData>) {}

    fn font_state(&self, _face: &std::rc::Rc<FontFace>) -> FontState {
        FontState::Unloaded
    }

    fn is_loading_fonts(&self) -> bool {
        false
    }

    /// Lays the page out, and tells whether all fonts that its text needs are
    /// there.
    fn has_fonts_for_text(&self) -> bool {
        true
    }

    /// Whether pictures requested by style have finished loading. Layout
    /// discovers which of the styled boxes actually need them.
    fn has_style_pictures(&self) -> bool {
        true
    }

    /// Works out what there is to see, until that was text or a picture once.
    fn show_first(&self) {}

    /// The document is not drawn in the one around it while style sheets are
    /// missing, but only until then. `None` ends that.
    fn hold_back(&self, _until: Option<std::time::Instant>) {}

    /// When something was painted at first, and when text or a picture was.
    fn painted(&self) -> [Option<std::time::Instant>; 2] {
        [None; 2]
    }

    /// The texts and pictures in the last frame that are not known yet, and when
    /// that was made. There are none if nothing changed since this was asked.
    fn shown_content(
        &self,
        _is_known: &dyn Fn(NodeId, u64) -> bool,
    ) -> Option<(std::time::Instant, Vec<ShownContent>)> {
        None
    }

    fn has_loads(&self) -> bool {
        false
    }

    /// What was loaded for the page since this was last asked.
    fn take_loads(&self) -> Vec<Load> {
        Vec::new()
    }

    /// The style sheet of an element, once it is loaded.
    fn sheet(&self, _node: NodeId) -> Option<std::rc::Rc<crate::ScriptSheet>> {
        None
    }

    /// The elements in a tree that have style sheets.
    fn sheets(&self, _root: NodeId) -> Vec<NodeId> {
        Vec::new()
    }

    /// Tells that a script has changed a style sheet.
    fn rules_changed(&self, _sheet: &std::rc::Rc<crate::ScriptSheet>) {}

    /// Loads what a rule imports that a script added to the first of these
    /// sheets. The others are those that import that one, up to the one that an
    /// element has.
    fn import(&self, _around: Vec<std::rc::Rc<crate::ScriptSheet>>, _rule: &std::rc::Rc<crate::SheetRule>) {}

    /// Applies style sheets to a tree after those of its elements.
    fn adopt_sheets(&self, _root: NodeId, _sheets: Vec<std::rc::Rc<crate::ScriptSheet>>) {}

    /// Registers a custom property. Returns whether no script had done so
    /// already.
    fn register_property(&self, _registration: spook_css::registered::Registration) -> bool {
        true
    }

    // Animations.

    /// Brings styles up to date, along with the animations that they ask for.
    fn settle_styles(&self) {}

    /// Captures the old state before the update callback runs.
    fn capture_transition(&self) -> bool {
        false
    }

    /// Shows the new state of all elements with a name. `index` numbers those.
    fn activate_transition(&self, _index: &mut dyn FnMut(&str) -> Option<u16>) -> bool {
        false
    }

    fn transition_running(&self) -> bool {
        false
    }

    /// Whether the window and the new elements still are what a transition needs.
    fn transition_holds(&self) -> bool {
        true
    }

    fn end_transition(&self) {}

    /// The types of view transitions to and from other documents, or `None` if
    /// style sheets do not ask for any.
    fn navigation_types(&self) -> Option<Vec<String>> {
        None
    }

    /// Captures the old state for the document that comes next. It is not shown.
    /// That one has to be there soon after `since`, when this one was told.
    fn capture_for_next(&self, _since: Instant) -> bool {
        false
    }

    /// Takes what another document captured, or this one for the next.
    fn take_captured(&self) -> Option<Box<dyn Any>> {
        None
    }

    /// Gives this document what the one before it captured.
    fn give_captured(&self, _captured: Box<dyn Any>) {}

    /// Makes what it was given the old state of a transition. Returns whether
    /// there is any.
    fn use_captured(&self) -> bool {
        false
    }

    /// Makes boxes next to others stay on the side where they are now, as this
    /// is what the user gets to see.
    fn settle_places(&self) {}

    /// The animations of the document, if it can have any.
    fn animations(&self) -> Option<&RefCell<Animations>> {
        None
    }

    /// The style of an element or of a part of it with more declarations, but
    /// without what animates it.
    fn style_with(&self, _target: Target, _more: &[Declaration]) -> Option<Rc<ComputedStyle>> {
        None
    }

    /// Whether a rule in a style sheet of the page sets a property of an element.
    fn is_set_by_page(&self, _node: NodeId, _property: Longhand) -> bool {
        false
    }

    /// The style of an element with an animation and those that it is on top of.
    fn style_up_to(&self, _node: NodeId, _animation: &Handle) -> Option<Rc<ComputedStyle>> {
        None
    }

    /// Finds out what the styles of animations have them follow, though not yet
    /// how far that is.
    fn settle_timelines(&self) {}

    /// Finds out how far something is that a script wants to follow, now and
    /// with each frame.
    fn add_timeline(&self, _line: &Rc<Line>) {}

    /// The element that is scrolled for a timeline, or `Some(None)` for the page.
    fn timeline_source(&self, _line: &Line) -> Option<Option<NodeId>> {
        None
    }

    /// Moves them to the time of another frame, and tells what happened.
    fn animate(&self, _now: f64) -> Vec<spook_animation::Event> {
        Vec::new()
    }

    // Layout. Asking brings it up to date.

    /// The viewport's size.
    fn viewport(&self) -> [f64; 2];

    /// The size of the window around all frames, which stands for the screen.
    fn screen_size(&self) -> [f64; 2] {
        self.viewport()
    }

    /// Changes the size of a window that a script opened.
    fn resize(&self, _size: [f64; 2]) {}

    fn device_pixel_ratio(&self) -> f64;

    /// A number that no other layout of any document has, and how often anything
    /// scrolled. Boxes are where they were as long as both stay the same.
    fn layout_number(&self) -> [u64; 2];

    /// The border boxes of an element, relative to the viewport.
    fn boxes(&self, node: NodeId) -> Vec<Rect>;

    /// The same, also for what `content-visibility` skips.
    fn measured_boxes(&self, node: NodeId) -> Vec<Rect> {
        self.boxes(node)
    }

    /// The same as layout made them, without any transforms. They are somewhere
    /// in the page.
    fn plain_boxes(&self, node: NodeId) -> Vec<Rect> {
        self.measured_boxes(node)
    }

    /// Whether an element does not show because of where its box, or one around
    /// it, is, as `position-visibility` asks.
    fn hides(&self, _node: NodeId) -> bool {
        false
    }

    /// Elements with a nonempty scroll range accessible to the user.
    fn scroll_regions(&self) -> Vec<NodeId> {
        Vec::new()
    }

    fn is_scroll_region(&self, node: NodeId) -> bool {
        self.scroll_regions().contains(&node)
    }

    /// Sequential navigation scopes and their ordered flat-tree children.
    fn reading_scopes(&self) -> Vec<(NodeId, Vec<NodeId>)> {
        Vec::new()
    }

    /// The style used for positioning and clipping boxes in the current layout.
    fn layout_style(&self, _node: NodeId) -> Option<Rc<ComputedStyle>> {
        None
    }

    /// Whether any `<select>` ever had `appearance: base-select`. While it is
    /// not so, no page shows the options of one itself.
    fn uses_base_select(&self) -> bool {
        false
    }

    /// Whether something does not show because an element around it skips what
    /// is in it, or is a closed `<details>`.
    fn is_skipped(&self, _node: NodeId) -> bool {
        false
    }

    /// The outermost part of the flat tree hiding an editing position,
    /// including the node itself. A visible child can override visibility.
    fn hidden_ancestor(&self, _node: NodeId) -> Option<NodeId> {
        None
    }

    /// Whether absolutely positioned boxes in an element are placed in it.
    fn holds_absolute(&self, _node: NodeId) -> bool {
        false
    }

    /// The same for boxes with `position: fixed`.
    fn holds_fixed(&self, _node: NodeId) -> bool {
        false
    }

    /// How much larger than its own pixels say an element is, which is what
    /// scripts count in. All else here is in pixels of the page.
    fn zoom(&self, _node: NodeId) -> f64 {
        1.0
    }

    /// The boxes around part of a text, given in UTF-16 units.
    // Known gap: this is all of the text outside of SVG.
    fn text_boxes(&self, node: NodeId, _part: std::ops::Range<u32>) -> Vec<Rect> {
        self.boxes(node)
    }

    /// The place in the text of this document that is nearest to a point.
    fn text_at(&self, _x: f64, _y: f64) -> Option<TextPlace> {
        None
    }

    /// The place in the text of a control that is nearest to a point.
    fn control_text_at(&self, _control: NodeId, _x: f64, _y: f64) -> Option<u32> {
        None
    }

    /// Whether a point is on text of an element that the user can select.
    fn has_text_at(&self, _node: NodeId, _x: f64, _y: f64) -> bool {
        false
    }

    /// The boxes around what is selected in the text of the control with the focus.
    fn selected_areas(&self, _control: NodeId) -> Vec<Rect> {
        Vec::new()
    }

    /// Keeps a picture of some areas of this document while something is dragged.
    /// The mouse holds that at `from`.
    fn show_dragged(&self, _areas: &[Rect], _from: [f64; 2]) {}

    /// Shows this picture where the mouse is, or not anymore.
    fn move_dragged(&self, _to: Option<[f64; 2]>) {}

    /// Shows a caret where dropped text would land, or none anymore. In a control
    /// that is how far in its text.
    fn show_drop_caret(&self, _at: Option<Point>) {}

    /// True for the upper half of a native number stepper, false for the lower.
    /// Whether a point is on the sign that opens the picker of a date or time.
    fn is_picker_sign_at(&self, _node: NodeId, _x: f64, _y: f64) -> bool {
        false
    }

    fn number_step_at(&self, _node: NodeId, _x: f64, _y: f64) -> Option<bool> {
        None
    }

    /// Position from the minimum end of a slider, and the thumb's hit radius,
    /// both as fractions of its travel. A drag can continue past either end.
    fn slider_at(&self, _node: NodeId, _x: f64, _y: f64) -> Option<(f64, f64)> {
        None
    }

    /// Coordinates in an image submit button, relative to its content edge.
    fn image_coordinate(&self, _node: NodeId, _x: f64, _y: f64) -> Option<[i32; 2]> {
        None
    }

    /// Whether the user can select text in an element.
    fn can_select(&self, _node: NodeId) -> bool {
        true
    }

    /// Where the word or paragraph around a place starts and ends.
    fn text_unit(&self, _at: Point, _unit: TextUnit) -> Option<(Point, Point)> {
        None
    }

    /// Whether the user goes through text that cannot be changed with a caret.
    fn has_caret(&self) -> bool {
        false
    }

    fn text_step(&self, _from: Point, _step: TextStep, _forward: bool) -> Option<Point> {
        None
    }

    /// The visible insertion point beside a subtree that stopped rendering.
    fn caret_beside(&self, _host: NodeId, _hidden: NodeId) -> Option<Point> {
        None
    }

    /// The text between two places as it looks.
    fn selected_text(&self, _start: Point, _end: Point) -> Option<String> {
        None
    }

    /// Shows what is selected from now on, wherever the range goes.
    fn set_selection(&self, _range: Option<Rc<LiveRange>>) {}

    /// The named ranges of this window, shared with scripts from first use.
    fn set_highlight_registry(&self, _registry: Rc<crate::HighlightRegistry>) {}

    /// Marks the text that an input method is changing.
    fn set_composing(&self, _range: Option<Rc<LiveRange>>) {}

    /// Scrolls until a place in the text is seen.
    fn reveal_text(&self, _at: Point) {}

    /// The widths of an element's borders: top, right, bottom and left.
    fn borders(&self, node: NodeId) -> [f64; 4];

    /// The size of what is inside an element's padding box, however much of it
    /// is seen.
    fn scroll_size(&self, node: NodeId) -> [f64; 2];

    fn page_size(&self) -> [f64; 2];

    // SVG, which workers do not have. All of these are in the units of the
    // element.

    /// Whether an outermost `<svg>` does not show at all, until the page changes or
    /// something is scrolled, and neither do others that refer to any of `named`.
    fn is_out_of_sight(&self, _node: NodeId, _named: &[NodeId]) -> bool {
        false
    }

    /// How many pixels a unit such as `em` or `%` is for an element, or for
    /// none in particular.
    fn svg_unit(&self, _node: Option<NodeId>, _unit: &str, _side: Side) -> f64 {
        0.0
    }

    /// The box around an element, with its line if `strokes`.
    fn svg_bounds(&self, _node: NodeId, _strokes: bool) -> Rect {
        Rect::default()
    }

    /// The transform from an element to the viewport it is in, or to that of
    /// the page.
    fn svg_matrix(&self, _node: NodeId, _to_page: bool) -> [f64; 6] {
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
    }

    /// The outline of a shape, which is empty if nothing would be drawn.
    fn svg_outline(&self, _node: NodeId) -> Vec<OutlineCommand> {
        Vec::new()
    }

    /// Whether a point is in a shape, or on its line.
    fn svg_contains(&self, _node: NodeId, _point: [f64; 2], _on_line: bool) -> bool {
        false
    }

    /// Where each UTF-16 unit of a text is, or `None` for those not drawn.
    fn svg_letters(&self, _node: NodeId) -> Vec<Option<SvgLetter>> {
        Vec::new()
    }

    /// The elements in an `<svg>` that are drawn in an area of it, or only
    /// there if `enclosed`.
    fn svg_touching(&self, _svg: NodeId, _area: Rect, _enclosed: bool) -> Vec<NodeId> {
        Vec::new()
    }

    /// How far the page was scrolled when that last mattered.
    fn scroll(&self) -> [f64; 2];

    /// The same now that everything has its place.
    fn settled_scroll(&self) -> [f64; 2] {
        self.scroll()
    }

    fn scroll_to(&self, scrolling: Scrolling);

    /// The document has another address now.
    fn set_address(&self, _: &Url) {}

    /// Shows what a fragment names.
    fn scroll_to_fragment(&self, _: &str) {}

    /// The intercept handler controls when traversal restores the viewport.
    fn defer_traversal_scroll(&self) {}

    fn viewport_scroll_generation(&self) -> u64 {
        0
    }

    fn restore_traversal_scroll(&self, _id: &str) {}

    /// Shows the text that the directives of an address name.
    fn go_to_text(&self, _directives: &str) -> Sight {
        Sight::Missing
    }

    /// Whether nothing else has scrolled since the document was to go to a
    /// fragment.
    fn awaits_fragment(&self) -> bool {
        true
    }

    /// Finish a same-document fragment after popstate. A handler may already
    /// have selected a different scroll position or focus target.
    fn finish_fragment(&self, fragment: &str) -> bool {
        self.scroll_to_fragment(fragment);
        true
    }

    /// How far the content of an element is scrolled.
    fn scroll_offset(&self, _node: NodeId) -> [f64; 2] {
        [0.0; 2]
    }

    /// Scrolls the content of an element as far as that goes.
    fn scroll_element(&self, _node: NodeId, _scrolling: Scrolling) {}

    /// The first box of an element on the page as if nothing was scrolled or
    /// transformed. Only sticky boxes are where scrolling puts them.
    fn unscrolled_box(&self, node: NodeId) -> Option<Rect> {
        let ([x, y], rect) = (self.scroll(), *self.boxes(node).first()?);
        Some(Rect { x: rect.x + x, y: rect.y + y, ..rect })
    }

    /// Whether [`Self::take_scrolled`] has something to tell.
    fn has_scrolled(&self) -> bool {
        false
    }

    /// What was scrolled since this was last asked, and what came to rest.
    /// `None` stands for the page.
    fn take_scrolled(&self) -> [Vec<Option<NodeId>>; 2] {
        Default::default()
    }

    /// The elements with `content-visibility: auto` that came near or went away
    /// since the last call, and whether they are away.
    fn take_near_changes(&self) -> Vec<(NodeId, bool)> {
        Vec::new()
    }

    /// Snapshot predicted and settled snap targets before dispatching any events.
    fn take_snap_changes(&self, _moved: &[Option<NodeId>], _ended: &[Option<NodeId>]) -> Vec<SnapChange> {
        Vec::new()
    }

    /// The topmost element at a point of the viewport.
    fn element_at(&self, x: f64, y: f64) -> Option<NodeId>;

    /// All elements at a point of the viewport, from the top down.
    fn elements_at(&self, x: f64, y: f64) -> Vec<NodeId> {
        self.element_at(x, y).into_iter().collect()
    }

    /// The topmost one, but this looks into the documents inside too.
    fn target_at(&self, x: f64, y: f64) -> Option<NodeId> {
        self.element_at(x, y)
    }

    /// Scroller that owns a marker hit on this originating element.
    fn marker_owner_at(&self, _target: NodeId, _x: f64, _y: f64) -> Option<(NodeId, Option<usize>)> {
        None
    }

    /// Whether a point is on the summary that a `<details>` without one shows.
    fn is_on_default_summary(&self, _details: NodeId, _x: f64, _y: f64) -> bool {
        false
    }

    fn current_marker(&self, _targets: &[NodeId]) -> Option<NodeId> {
        None
    }

    fn activate_marker(&self, _host: NodeId, _target: NodeId) {}

    /// Elements with a fragment in each column, once per column in layout order.
    fn marker_columns(&self, _host: NodeId) -> Vec<Vec<NodeId>> {
        Vec::new()
    }

    fn activate_column(&self, _host: NodeId, _index: usize) -> bool {
        false
    }

    /// The computed or used value of a property, serialized.
    fn computed_value(&self, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String>;

    /// The computed value of a property, without resolving it against layout.
    fn computed_style_text(&self, node: NodeId, property: &str) -> Option<String> {
        self.computed_value(node, None, property)
    }

    /// The value of a property without what animates that element, or what a
    /// value for it would become. `None` if it has no such value.
    fn unanimated_value(&self, _node: NodeId, _property: &str, _value: Option<&str>) -> Option<String> {
        None
    }

    /// The names of the custom properties an element has.
    fn custom_properties(&self, node: NodeId) -> Vec<String>;

    fn matches_media(&self, query: &str) -> bool;

    /// Whether the user prefers dark pages, less movement and more contrast,
    /// whether this is being printed, and whether colors are forced.
    fn preferences(&self) -> [bool; 5] {
        [false; 5]
    }

    /// The picture that an `<img>` shows.
    fn picture_choice(&self, _node: NodeId) -> Option<PictureChoice> {
        None
    }

    /// Another one that it shows as soon as it is there, because the screen
    /// changed. It is only told once.
    fn next_choice(&self, _node: NodeId) -> Option<PictureChoice> {
        None
    }

    /// The best picture of a `srcset`.
    fn choose_picture(&self, _set: &str, _sizes: &str, _fallback: Option<&str>) -> Option<PictureChoice> {
        None
    }

    /// How wide an `<img>` is, which may decide which picture is the best.
    fn fit_picture(&self, _node: NodeId, _width: f64) {}

    /// Replace the provisional fallback before the first request.
    fn initial_picture_width(&self, node: NodeId, width: f64) {
        self.fit_picture(node, width);
        self.choices_changed(node);
    }

    /// An `<img>` has something else to choose from.
    fn choices_changed(&self, _node: NodeId) {}

    /// A pending replacement still selected after editing picture sources.
    fn unchanged_replacement(&self, _node: NodeId) -> Option<PictureChoice> {
        None
    }

    /// A broken or removed source no longer supplies fallback layout dimensions.
    fn discard_picture_size(&self, _node: NodeId) {}

    /// Intrinsic dimensions available before decoding, never pixels.
    fn partial_picture_size(
        &self,
        _node: NodeId,
        _source: &PictureSource,
        _density: f64,
    ) -> Option<[f64; 2]> {
        None
    }

    fn picture(&self, source: &PictureSource) -> Picture;

    /// Whether a picture has loaded already. This does not ask for it.
    fn has_picture(&self, _source: &PictureSource) -> bool {
        false
    }

    /// Whether this request is in flight. Inspecting it must not start a load.
    fn picture_loading(&self, _source: &PictureSource) -> bool {
        false
    }

    /// Inspect a failed request without retrying it.
    fn picture_failed(&self, _source: &PictureSource) -> bool {
        false
    }

    /// How large it is where nothing else is said, if it has loaded and that
    /// many of its pixels are as wide as one of CSS.
    fn picture_size(&self, source: &PictureSource, density: f64) -> Option<[f64; 2]> {
        match self.picture(source) {
            Picture::Loaded(width, height) => {
                Some([width, height].map(|length| (f64::from(length) / density).round()))
            }
            _ => None,
        }
    }

    /// The same, if it is known what wants it.
    fn picture_for(&self, source: &PictureSource, _: Cause) -> Picture {
        self.picture(source)
    }

    /// Hands on the answer to a request that turned out to be for a picture, so
    /// that nothing asks for it again.
    fn give_picture(&self, _source: &PictureSource, _response: Response) {}

    // Canvases.

    fn fonts(&self) -> Rc<spook_text::Fonts>;

    /// The pixels of a picture that has loaded. With an element, that decides
    /// whether it turns the way that the camera says. `scale` says how large one of a
    /// size is going to be drawn, for those that are sharp at any size.
    fn pixels(
        &self,
        _node: Option<NodeId>,
        _source: &PictureSource,
        _scale: &dyn Fn([f64; 2]) -> f64,
    ) -> Option<Pixels> {
        None
    }

    /// The groups that change what is drawn on a canvas of this size, for filters of which some are elements.
    /// `None` if one of them is not there. After the size comes whether scripts may know what is drawn.
    fn canvas_filter(
        &self,
        _canvas: NodeId,
        _filters: &Arc<[Filter<f32>]>,
        _color: Color,
        _canvas_is: ([f32; 2], bool),
    ) -> Option<Vec<spook_graphics::DisplayItem>> {
        None
    }

    /// Says what a `<canvas>` shows from now on.
    fn show_surface(&self, _node: NodeId, _surface: &crate::SharedSurface) {}

    /// Says what a `<video>` shows from now on, and how large that is.
    fn show_film(&self, _node: NodeId, _film: Option<(spook_media::Screen, [u32; 2])>) {}

    /// Active video cue boxes in track order. An empty list clears the overlay.
    fn show_captions(&self, _node: NodeId, _cues: Vec<(spook_html::webvtt::Caption, CueClasses)>) {}

    /// Says what the controls of a `<video>` or `<audio>` show, if it has any.
    fn show_controls(&self, _node: NodeId, _look: Option<crate::media_controls::Look>) {}

    /// The window that this is for was closed. Scripts may still have it, but
    /// nobody sees it again.
    fn closed(&self) {}

    /// Whether nobody can see the page.
    fn is_hidden(&self) -> bool {
        false
    }

    /// Whether keys go to the page, or would if it had something for them. They
    /// do not while the user is in another window.
    fn has_focus(&self) -> bool {
        true
    }

    /// Has a sound heard, or not anymore. Returns whether it is.
    fn play_sound(&self, _sound: &spook_media::Sound, _is_on: bool) -> bool {
        false
    }

    /// Whether pages may make sound before the user does something.
    fn may_start_sound(&self) -> bool {
        true
    }

    /// Says that something was drawn on a surface.
    fn surface_changed(&self) {}

    /// Says that a surface has another size.
    fn surface_resized(&self) {}

    /// The user's languages and time zone.
    fn region(&self) -> crate::Region {
        crate::Region::default()
    }

    // Data that outlives the document.

    /// Where the document is.
    fn place(&self) -> Place;

    fn cookies(&self) -> Arc<dyn ScriptCookies>;

    /// What `localStorage` has, by the key of [`Place::storage_key`].
    fn local_storage(&self, key: &str) -> Rc<StorageArea>;

    /// What `indexedDB` and `caches` have, for all origins.
    fn stores(&self) -> Arc<Stores>;

    /// The service workers of all pages.
    fn service_workers(&self) -> Arc<ServiceWorkers>;

    /// What the page itself has as `sessionStorage`.
    fn session_storage(&self) -> Rc<SessionAreas>;

    /// Where to reach the other pages that share this data, and maybe this one.
    fn posts(&self) -> Vec<Arc<Post>> {
        Vec::new()
    }

    /// How many entries the history has.
    fn history_length(&self) -> usize;
}
