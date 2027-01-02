//! A document that is shown, with its style and layout. Scripts reach the
//! engine through this.

mod content;
mod dragged;
mod following;
mod markers;
mod nearness;
mod nested;
mod print;
pub mod resizing;
mod transition;

pub use nearness::Nearby;
pub use print::Sheet;

use crate::ahead::Ahead;
use crate::anchor;
use crate::backgrounds::{self, FlowPictures};
use crate::bars::{Recent, intersect};
use crate::controls;
use crate::counts::VIEWS;
use crate::deck::{self, Deck, Decks};
use crate::find::{self, Finds, Search};
use crate::first_paint::Seen;
use crate::geometry::{self, Placed};
use crate::glide::{Glide, STEP};
use crate::images::{Image, Images, Pictures, Status};
use crate::kept_parts::Touched;
use crate::laid::Laid;
use crate::loader;
use crate::lookahead::{Bases, Lookahead, Spent};
use crate::motion::Motion;
use crate::network::{Network, Session, Signal};
use crate::page::Tabs;
use crate::page::{NoticeOrder, TellDevices};
use crate::paint::{self, Painting};
use crate::playing::{Playing, holds_movers};
use crate::prefetch::Prefetched;
use crate::responsive::{self, Choices, Screen};
use crate::scroll::{Gesture, Link, Offsets, Tree, WheelTarget, clamp};
use crate::selecting::{Article, Selected, Shown};
use crate::sheets::{LoadedSheet, Sheets};
use crate::snaps::{Again, Aim, Order, Snaps};
use crate::svg_queries;
use crate::timing::{Stage, measure};
use crate::turning::{Group, Turning};
use crate::unseen::{Sights, Unseen};
use crate::vector::{Instances, Kind, Surroundings};
use crate::web_fonts::WebFonts;
use spook_animation::{Animations, Handle, Line, Target};
use spook_bindings::media_controls::{Act, Look};
use spook_bindings::{
    Alignment, Behavior, BlobLoader, ChoiceRequest, Clip, ClipItem, Connect, Dialog, Embedder, FileRequest,
    FontState, HighlightRegistry, LiveRange, Loader, MAX_STEPS, Navigation, NewTab, Notice, Permission,
    Permit, PickerRequest, Picture as PictureState, PictureChoice, PictureSource, Pixels, Point, Post,
    Problem, Rect, Region, Request, Response, ScriptSheet, Scrolling, Seeker, ServiceWorkers, SessionAreas,
    SharedSurface, SheetRule, ShownContent, Side, Sight, StorageArea, SvgLetter, Tab, TabFrame, Tell,
    TellItem, TellPermit, TextPlace, TextStep, TextUnit,
};
use spook_css::filter::Filter;
use spook_css::font::FontFace;
use spook_css::hash::{FastMap, FastSet};
use spook_css::link;
use spook_css::registered::Registration;
use spook_css::scroll::Overscroll;
use spook_css::svg::SvgProperty;
use spook_css::{
    Around, BarLook, Changes, Color, ComputedStyle, CounterStyles, Display, Edges, FontFamily, FontRequest,
    LengthPercentage, MouseCursor, PointerEvents, Position, PseudoElement, Size, StyleInput, StyleMap,
    Styles, Viewport, is_in_corners, join_values, media_matches, side_names,
};
use spook_dom::{Alive, Document, Element, Interaction, Namespace, NodeId};
use spook_encoding::Encoding;
use spook_graphics::{DisplayItem, DisplayList, Live, Shift, Surface, surface};
use spook_layout::{
    Boxes, FlowPicture, FragmentContent, Input as LayoutInput, Known, LayoutTree, Natural, Pending, Picture,
    Remembered, Scrolls, Sources, layout, layout_again,
};
use spook_media::{Opening, Sound};
use spook_net::policies::{Cause, Destination, Policies, ReferrerPolicy};
use spook_net::ports::Ports;
use spook_net::{
    Control, Credentials, Event, EventStream, Load, Loading, Place, ScriptCookies, Socket, StreamNews,
    TellSocket, Url,
};
use spook_storage::Stores;
use spook_svg::{Highlights, Scene, outermost};
use spook_text::{Fonts, OutlineCommand, TextShaper};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::{self, Rc};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Fonts remembered because some unit was measured in them. With more than that,
/// any other font may be one of them.
const MAX_UNIT_FONTS: usize = 100;

/// The most nodes to look at for where scripts may stop the wheel.
const MAX_INSIDE: usize = 4096;
/// Console messages kept until the host asks for them.
const MAX_MESSAGES: usize = 1000;

/// Something a page wrote to the console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Such as "log" or "error".
    pub level: String,
    pub text: String,
}

/// How long after the last movement scrolling is over.
const REST: Duration = Duration::from_millis(100);

/// Identifies what there is to see.
pub type Stamp = (u64, u64, [u64; 2], [u64; 2], Interaction, Viewport, u64);

/// Identifies where everything is, as far as that does not follow from what the
/// user is doing.
pub type Places = (u64, u64, [u64; 2], [u64; 2], Viewport, u64);

/// See [`View::scrolled_area`].
type ScrolledArea = ([f32; 4], [f32; 4], [[f32; 2]; 2], [f32; 2], Rc<ComputedStyle>);

type Answer = (u64, Result<Response, String>);

/// Something that scrolled along with what is seen in it.
#[derive(Clone, Copy)]
struct Stayed {
    /// `None` stands for the page.
    node: Option<NodeId>,
    /// How far it was scrolled before.
    from: [f32; 2],
    /// Whether scripts have to hear anyway when it comes to rest.
    is_resting: bool,
}

/// An element that something glides to.
#[derive(Clone, Copy)]
struct Seek {
    node: NodeId,
    placement: Placement,
    /// How many boxes glide for it, with the page.
    count: usize,
    /// The layout that says where it is.
    layout: u64,
}

#[derive(Clone, Copy)]
enum Placement {
    /// Across and down, for search results and the caret.
    Physical([Alignment; 2]),
    /// Inline and block, for fragments and scrollIntoView.
    Logical([Alignment; 2]),
    /// Logical alignment limited to the first scrolling box.
    NearestContainer([Alignment; 2]),
}

impl Placement {
    fn physical(&self, style: Option<&ComputedStyle>) -> [Alignment; 2] {
        let [inline, block] = match *self {
            Self::Physical(place) => return place,
            Self::Logical(place) | Self::NearestContainer(place) => place,
        };
        let Some(style) = style else { return [inline, block] };
        let orient = |align, side| match (align, style.writing.side(side)) {
            // A logical start on the right or bottom is a physical end.
            (Alignment::Start, 1 | 2) => Alignment::End,
            (Alignment::End, 1 | 2) => Alignment::Start,
            _ => align,
        };
        let inline = orient(inline, if style.rtl { 1 } else { 3 });
        let block = orient(block, 0);
        if style.writing.is_vertical() { [block, inline] } else { [inline, block] }
    }
}

/// The longest that scripts wait for the page to be drawn.
const FIRST_LOOK: Duration = Duration::from_millis(100);

/// Whether a document was seen already.
#[derive(Clone, Copy, Default)]
pub enum FirstLook {
    /// Nobody looks.
    #[default]
    Unwanted,
    /// Scripts wait for it until then, once there is something to see.
    Wanted(Option<Instant>),
    Over,
}

/// What was being read, and where in the window that was.
type ReadPlace = (anchor::Read, [f32; 2]);

pub struct View {
    pub document: Rc<RefCell<Document>>,
    /// The document node, as others share the tree.
    pub root: NodeId,
    /// The view around this one, and the element there that shows it.
    pub around: Option<(rc::Weak<View>, NodeId)>,
    children: RefCell<Vec<(Option<NodeId>, rc::Weak<View>)>>,
    /// Whether scripts may open windows, which nobody sees.
    pub opens_windows: Cell<bool>,
    pub first_look: Cell<FirstLook>,
    pub fonts: Rc<Fonts>,
    session: Rc<Session>,
    /// `sessionStorage` by origin.
    storage: Rc<SessionAreas>,
    tabs: Rc<Tabs>,
    pub signal: Arc<Signal>,
    network: Network,
    pub url: RefCell<Option<Url>>,
    pub encoding: Cell<Encoding>,

    pub viewport: Cell<Viewport>,
    /// The size of the window while this is printed, so that scripts do not see
    /// any other.
    pub window: Cell<Option<[f32; 2]>>,
    pub scale: Cell<f32>,
    pub scroll: Cell<[f32; 2]>,
    /// Includes explicit requests that clamp to the current offset, unlike `scrolls`.
    pub viewport_requests: Cell<u64>,
    pub traversal_scroll: Cell<[f32; 2]>,
    pub deferred_traversal: Cell<bool>,
    /// A fragment may wait for parser input, including across a script turn.
    pub fragment_pending: Cell<bool>,
    /// Set if the page only replaced its entry while that was so, with the count of
    /// [`Self::viewport_requests`] then.
    pub fragment_kept: Cell<Option<u64>>,
    /// Whether the user asked for this document, and its address named no text
    /// to go to, so that one that it goes on to by itself still may, once.
    pub carries_text: Cell<bool>,
    /// Whether the page gave up what it already began to load.
    pub stops_navigating: Cell<bool>,
    /// How far the boxes in the page are scrolled.
    offsets: RefCell<Offsets>,
    /// The boxes with all that `content-visibility: hidden` skips, and what
    /// they are from.
    skipped_boxes: RefCell<Option<([u64; 3], Rc<Laid>)>>,
    /// How far anchors had scrolled when the boxes next to them first showed.
    remembered: RefCell<Remembered>,
    /// The state of scrolling in which boxes next to others were last looked at.
    looked: Cell<(u64, bool)>,
    /// Counts all scrolling, and changes of what is searched.
    pub scrolls: Cell<u64>,
    search: RefCell<Option<Search>>,
    article: RefCell<Option<Article>>,
    /// What the user or a script selected in this document.
    selection: RefCell<Option<Rc<LiveRange>>>,
    /// Created lazily by the window's `CSS.highlights` getter.
    pub custom_highlights: RefCell<Option<Rc<HighlightRegistry>>>,
    /// What of that is in SVG elements, as it was last drawn.
    highlights: RefCell<Option<Rc<Highlights>>>,
    /// Text that an input method is changing.
    composing: RefCell<Option<Rc<LiveRange>>>,
    /// What scripts have to hear about: what was scrolled, and what still is.
    /// `None` stands for the page.
    scrolled: RefCell<[Vec<Option<NodeId>>; 2]>,
    /// What only scrolled along with what is seen since they last heard.
    stayed: RefCell<Vec<Stayed>>,
    /// The lines and boxes that were read when the window got another size, and
    /// where that left what scrolls them.
    read: RefCell<HashMap<Option<NodeId>, ReadPlace>>,
    snap_events: RefCell<crate::snaps::Events>,
    /// Scrollbars that show, if any ever do.
    pub shows_bars: Cell<bool>,
    /// Whether there is a caret in text that cannot be changed too.
    pub has_caret: Cell<bool>,
    bars: RefCell<Vec<Recent>>,
    /// When the user will have stopped scrolling, unless there is more.
    rests_at: Cell<Option<Instant>>,
    /// Only these boxes wait for the current gesture to end before snapping.
    gesture_targets: RefCell<Vec<Option<NodeId>>>,
    /// What scrolls by itself for a moment.
    glides: RefCell<Vec<Glide>>,
    sheets: RefCell<Sheets>,
    /// Whether style sheets may have come or gone, and with which version of
    /// the document that was last looked at.
    sheets_changed: Cell<bool>,
    sheets_seen: Cell<u64>,
    /// Whether the parser may still add style sheets without saying so.
    pub is_parsing: Cell<bool>,
    /// Those that text flows around.
    flow_pictures: RefCell<FlowPictures>,
    images: RefCell<Images>,
    /// Last resolved intrinsic sizes, independent of the pending request's URL.
    image_sizes: RefCell<HashMap<NodeId, Natural>>,
    /// Which of their pictures elements show.
    choices: RefCell<Choices>,
    web_fonts: RefCell<WebFonts>,
    surfaces: RefCell<HashMap<NodeId, Weak<Mutex<Surface>>>>,
    films: RefCell<HashMap<NodeId, (spook_media::Screen, [u32; 2])>>,
    /// Media controls and caption overlays, and how often they changed.
    decks: RefCell<Decks>,
    decks_version: Cell<u64>,
    /// Counts changes to surfaces.
    drawings: Cell<u64>,
    /// The last drawing of several documents, and what it was made of.
    drawing: RefCell<Option<Drawing>>,
    transition: Cell<Option<Box<transition::Transition>>>,
    /// What the mouse drags, if this is the view of the whole window.
    dragged: RefCell<Option<dragged::Dragged>>,
    /// And where that would land if it is text.
    drop_caret: Cell<Option<Point>>,
    /// The old state for this document from the one before it, or for the next.
    captured: Cell<Option<Box<transition::Captives>>>,
    pub styles: RefCell<Styles>,
    /// What the styles were computed from.
    basis: Cell<Option<Basis>>,
    /// What was found to have the style that it had, though that was not sure.
    confirmed: RefCell<Confirmed>,
    /// The fonts that styles were measured in, for units like `ex`.
    unit_fonts: RefCell<Vec<FontRequest>>,
    /// Counts how often those became other ones.
    unit_changes: Cell<u64>,
    container_changes: Cell<u64>,
    /// Which layout has the sizes of containers that styles know, and which of
    /// them that were.
    contained: Cell<(u64, u64)>,
    /// When it was last seen which boxes are near.
    looked_near: Cell<Option<nearness::Look>>,
    /// What something was scrolled to, until it is there.
    sought: Cell<Option<NodeId>>,
    /// The element that is being brought into view right now.
    seeking: Cell<Option<NodeId>>,
    /// What the last glides to an element go by.
    seek: Cell<Option<Seek>>,
    /// The last layout whose sizes boxes remember.
    sized: Cell<u64>,
    marker_stamp: Cell<Option<(u64, u64, u64)>>,
    marker_targets: RefCell<HashMap<NodeId, (markers::Marker, [f32; 2])>>,
    counter_styles: RefCell<CounterStyles>,
    pub motion: Motion,
    /// The styles and the document that the names of timelines were looked up in.
    followed: Cell<Option<[u64; 2]>>,
    /// What screen readers know of the document, once there are any.
    pub accessible: RefCell<spook_accessibility::Tree>,
    /// What that was made from.
    pub read_from: RefCell<Option<crate::page::ReadFrom>>,
    /// Counts how often any element got another style.
    pub restyled: Cell<u64>,
    /// Counts these too, and when an element only got other rules, as those for
    /// highlights are in no style.
    rematched: Cell<u64>,
    instances: Instances,
    pub pending: RefCell<Pending>,
    boxes: RefCell<Boxes>,
    pub turning: RefCell<Turning>,
    pub unseen: RefCell<Unseen>,
    pub sights: RefCell<Sights>,
    pub playing: RefCell<Playing>,
    /// When the user pointed at something, and where, while that is handled.
    seen: Cell<Option<(Instant, [f32; 2])>>,
    pub laid: RefCell<Option<Rc<Laid>>>,
    /// The generation of the pictures that the layout knows.
    seen_images: Cell<u64>,
    /// Counts how often pictures came that only changed how the boxes look.
    shown_images: Cell<u64>,
    /// When something was painted at first, and when text or a picture was.
    painted: Cell<[Option<Instant>; 2]>,
    /// See [`Self::is_held`].
    held: Cell<Option<Instant>>,
    unshown: RefCell<content::Unshown>,
    /// When the last frame was painted, and how many there were.
    last_painted: Cell<(Option<Instant>, u64)>,
    /// The numbers of the frame, layout and places that were last searched for
    /// content. Nothing else may refer to a frame, as [`Self::turn`] changes it.
    pub searched: Cell<[u64; 3]>,
    pub frame: RefCell<Option<Rc<Frame>>>,
    /// What drawings of others may show, and changed since that frame.
    touched: RefCell<Touched>,

    /// Those of scripts that are on their way. Dropping them stops them.
    requests: RefCell<HashMap<u64, Loading>>,
    sender: Sender<Answer>,
    answers: Receiver<Answer>,
    navigations: RefCell<Vec<Navigation>>,
    pub prefetched: RefCell<Prefetched>,
    /// Looks at what the parser cannot get to yet, and how much that asked for.
    lookahead: RefCell<(Option<Lookahead>, Spent)>,
    messages: RefCell<Vec<Message>>,
    /// When there is something to do again.
    due: Cell<Option<Instant>>,
    pub wants_frame: Cell<bool>,
    /// Whether there are frames for scripts. Pages start without.
    pub has_scripts: Cell<bool>,
    /// How many entries the history has, and which one this is.
    pub history: Cell<(usize, usize)>,
    nested: RefCell<nested::History>,
    _alive: Alive,
}

impl Drop for View {
    fn drop(&mut self) {
        self.network.end();
    }
}

/// The boxes of a page, and all they depend on.
pub struct Aside {
    basis: Basis,
    styles: StyleMap,
    boxes: Boxes,
    pending: Pending,
    seen_images: u64,
    shown_images: u64,
    laid: Rc<Laid>,
    frame: Option<Rc<Frame>>,
}

/// How often to look at sizes again that styles depend on.
const MAX_CONTAINER_ROUNDS: usize = 32;

/// The width and height of the content box of an element.
fn content_size(place: &Placed, style: &ComputedStyle) -> [f32; 2] {
    let (border, padding) = (place.border, &style.padding);
    let resolve = |length: &LengthPercentage| length.resolve_size(place.around);
    let across = resolve(&padding.left) + border.left + resolve(&padding.right) + border.right;
    let down = resolve(&padding.top) + border.top + resolve(&padding.bottom) + border.bottom;
    [place.size[0] - across, place.size[1] - down].map(|length| length.max(0.0))
}

/// What the styles were computed from.
#[derive(Clone, Copy, PartialEq)]
struct Basis {
    document: u64,
    animated: u64,
    interaction: Interaction,
    sheets: u64,
    /// Lengths can depend on the size of letters.
    fonts: u64,
    viewport: Viewport,
    /// The version of animations and transitions.
    motion: u64,
    /// How often containers had another size.
    containers: u64,
}

/// Elements whose styles an update would leave as they are.
#[derive(Default)]
struct Confirmed {
    /// The version of the document that this is about.
    version: Option<(u64, Interaction)>,
    nodes: Vec<NodeId>,
    /// How many elements were looked at.
    count: usize,
}

/// With more elements than this to look at, an update of all costs no more.
const MAX_CONFIRMED: usize = 48;

/// The list of a document, and how far that is scrolled.
type Source = (Arc<DisplayList>, [f32; 2]);
type Drawing = (Box<[Source]>, Arc<DisplayList>);

/// Where a selection starts and ends.
type Selection = (Point, Point);
/// An element at a point, where that is in its box, and what a marker is for.
type Hit = (NodeId, [f32; 2], Option<crate::hits::MarkerHit>);

pub struct Frame {
    pub laid: Rc<Laid>,
    /// The version of what animations do.
    animated: u64,
    /// How often pictures had moved.
    moves: u64,
    /// See [`View::shown_images`].
    images: u64,
    focused: Option<NodeId>,
    /// See [`View::decks`].
    decks: u64,
    search: Option<Search>,
    finds: Option<Rc<Finds>>,
    selected: Shown,
    /// What that comes to in the boxes.
    pub marks: Option<Rc<Selected>>,
    /// How often boxes had turned.
    turns: u64,
    /// See [`View::restyled`]. Unset if nothing is highlighted.
    marked: Option<u64>,
    pub painting: Painting,
}

/// What a view gets from the page that shows it.
pub struct Setup {
    pub tabs: Rc<Tabs>,
    pub fonts: Rc<Fonts>,
    pub session: Rc<Session>,
    pub storage: Rc<SessionAreas>,
    pub signal: Arc<Signal>,
    pub viewport: Viewport,
    pub scale: f32,
    /// Of the document.
    pub encoding: Encoding,
}

impl View {
    pub fn new(
        setup: Setup,
        mut document: Document,
        sheets: Vec<LoadedSheet>,
        url: Option<Url>,
        network: Network,
    ) -> Self {
        document.validity = spook_bindings::selector_validity;
        document.in_range = spook_bindings::selector_range;
        let root = document.root();
        Self::of(setup, Rc::new(RefCell::new(document)), root, sheets, url, network)
    }

    fn of(
        setup: Setup,
        document: Rc<RefCell<Document>>,
        root: NodeId,
        sheets: Vec<LoadedSheet>,
        url: Option<Url>,
        network: Network,
    ) -> Self {
        let Setup { tabs, fonts, session, storage, signal, viewport, scale, encoding } = setup;
        let (sender, answers) = channel();
        let parsed = session.sheets.clone();
        let given = session.pictures.clone();
        network.set_document(url.clone());
        Self {
            document,
            root,
            around: None,
            children: RefCell::default(),
            opens_windows: Cell::new(false),
            first_look: Cell::default(),
            web_fonts: RefCell::new(WebFonts::new(fonts.clone(), network.clone(), signal.clone())),
            fonts: fonts.clone(),
            session,
            storage,
            tabs,
            sheets: RefCell::new(Sheets::new(sheets, encoding, network.clone(), signal.clone(), parsed)),
            sheets_changed: Cell::new(false),
            sheets_seen: Cell::new(0),
            is_parsing: Cell::new(false),
            flow_pictures: RefCell::default(),
            images: RefCell::new(Images::new(network.clone(), given, signal.clone(), fonts.clone())),
            image_sizes: RefCell::default(),
            choices: RefCell::default(),
            signal,
            network,
            url: RefCell::new(url),
            encoding: Cell::new(encoding),
            viewport: Cell::new(viewport),
            window: Cell::default(),
            scale: Cell::new(scale),
            scroll: Cell::default(),
            viewport_requests: Cell::default(),
            traversal_scroll: Cell::default(),
            deferred_traversal: Cell::default(),
            fragment_pending: Cell::new(true),
            fragment_kept: Cell::default(),
            offsets: RefCell::default(),
            skipped_boxes: RefCell::default(),
            remembered: RefCell::default(),
            looked: Cell::default(),
            scrolls: Cell::default(),
            search: RefCell::default(),
            article: RefCell::default(),
            selection: RefCell::default(),
            custom_highlights: RefCell::default(),
            highlights: RefCell::default(),
            composing: RefCell::default(),
            scrolled: RefCell::default(),
            stayed: RefCell::default(),
            read: RefCell::default(),
            snap_events: RefCell::default(),
            rests_at: Cell::default(),
            gesture_targets: RefCell::default(),
            glides: RefCell::default(),
            shows_bars: Cell::default(),
            has_caret: Cell::default(),
            bars: RefCell::default(),
            surfaces: RefCell::default(),
            films: RefCell::default(),
            decks: RefCell::default(),
            decks_version: Cell::default(),
            drawings: Cell::new(0),
            drawing: RefCell::default(),
            transition: Cell::default(),
            dragged: RefCell::default(),
            drop_caret: Cell::default(),
            captured: Cell::default(),
            styles: RefCell::default(),
            basis: Cell::new(None),
            confirmed: RefCell::default(),
            unit_fonts: RefCell::default(),
            unit_changes: Cell::new(0),
            container_changes: Cell::new(0),
            contained: Cell::default(),
            looked_near: Cell::default(),
            sought: Cell::default(),
            seeking: Cell::default(),
            seek: Cell::default(),
            sized: Cell::default(),
            marker_stamp: Cell::default(),
            marker_targets: RefCell::default(),
            counter_styles: RefCell::default(),
            motion: Motion::default(),
            followed: Cell::default(),
            accessible: RefCell::default(),
            read_from: RefCell::default(),
            restyled: Cell::new(0),
            rematched: Cell::new(0),
            instances: Instances::default(),
            pending: RefCell::default(),
            boxes: RefCell::default(),
            turning: RefCell::default(),
            unseen: RefCell::default(),
            sights: RefCell::default(),
            playing: RefCell::default(),
            seen: Cell::default(),
            laid: RefCell::default(),
            seen_images: Cell::new(0),
            shown_images: Cell::new(0),
            painted: Cell::default(),
            held: Cell::default(),
            unshown: RefCell::default(),
            last_painted: Cell::default(),
            searched: Cell::default(),
            frame: RefCell::default(),
            touched: RefCell::default(),
            requests: RefCell::default(),
            sender,
            answers,
            navigations: RefCell::default(),
            prefetched: RefCell::default(),
            lookahead: RefCell::default(),
            messages: RefCell::default(),
            due: Cell::new(None),
            wants_frame: Cell::new(false),
            carries_text: Cell::new(false),
            stops_navigating: Cell::new(false),
            has_scripts: Cell::new(false),
            history: Cell::new((1, 0)),
            nested: RefCell::default(),
            _alive: Alive::new(&VIEWS),
        }
    }

    /// The document has another address, but is still the same. One in a
    /// sandbox does not become part of its site by that.
    pub fn set_url(&self, url: Url) {
        self.clear_article();
        if self.network.client().is_none_or(|client| client.origin() == url.origin()) {
            self.network.set_client(Some(url.clone()));
        }
        // What is in `srcdoc` is still relative to what is around it.
        if url.scheme() != "about" {
            let before = self.url.replace(Some(url.clone()));
            // It can say which part of a drawing shows.
            if before.is_some_and(|before| before.fragment() != url.fragment()) && self.is_drawing() {
                self.frame.take();
            }
        }
    }

    /// Whether the document is one of SVG.
    fn is_drawing(&self) -> bool {
        let document = self.document.borrow();
        let is_svg = |node| document.element(node).is_some_and(|e| e.namespace == Namespace::Svg);
        document.children(document.root()).any(is_svg)
    }

    /// Whose cache and connections the document uses.
    pub fn place(&self) -> Place {
        self.network.place.clone()
    }

    pub fn policies(&self) -> Arc<Policies> {
        self.network.policies.clone()
    }

    // Documents inside of this one.

    pub fn children(&self) -> Vec<Rc<Self>> {
        self.children.borrow().iter().filter_map(|(_, view)| view.upgrade()).collect()
    }

    /// Sets how many device pixels there are per CSS pixel, also for the
    /// documents inside, which choose pictures and places to scroll to by it.
    pub fn set_scale(&self, scale: f32) {
        self.scale.set(scale);
        self.children().iter().for_each(|child| child.set_scale(scale));
    }

    pub fn child(&self, container: NodeId) -> Option<Rc<Self>> {
        self.children.borrow().iter().find(|(node, _)| *node == Some(container))?.1.upgrade()
    }

    /// The size of the window, or of the box that shows this.
    pub fn current_viewport(&self) -> Viewport {
        #[cfg(test)]
        tests::ASKED.set(tests::ASKED.get() + 1);
        let Some((around, container)) = &self.around else {
            return Viewport { density: self.scale.get(), ..self.viewport.get() };
        };
        let around = around.upgrade();
        // This asks the same of what is around that. Doing it more than once for
        // each document would double the work with each one inside of another,
        // so everything else only reads what is up to date now.
        let laid = around.as_ref().map(|around| around.laid());
        let style = around.as_ref().and_then(|around| around.styles.borrow().map().get(container).cloned());
        let area = match (&around, &laid, &style) {
            (Some(around), Some(laid), Some(style)) => around.area_in(laid, *container, style),
            _ => None,
        };
        let [_, _, width, height] = area.unwrap_or_default();
        // Frames follow what is around them, not the user.
        let (dark, zoom) = style.map_or((false, 1.0), |style| (style.dark, style.whole_zoom()));
        let outer = around.map(|around| around.styled_viewport());
        let paper = outer.and_then(|outer| outer.paper).map(|_| [width, height]);
        let needs = outer.map(|outer| outer.needs).unwrap_or_default();
        let density = outer.map_or(1.0, |outer| outer.density) * zoom;
        let window = outer.map(|outer| outer.window.or(outer.paper).unwrap_or([outer.width, outer.height]));
        Viewport { width: width / zoom, height: height / zoom, dark, paper, needs, density, window }
    }

    /// How much larger than its own pixels say an element is.
    fn zoom_of(&self, node: NodeId) -> f32 {
        self.style_of(node).map_or(1.0, |style| style.whole_zoom())
    }

    /// The viewport that the styles are for, which is the current one right
    /// after they were brought up to date.
    fn styled_viewport(&self) -> Viewport {
        self.basis.get().map_or_else(|| self.current_viewport(), |basis| basis.viewport)
    }

    /// The element of another document that shows this one.
    fn container(&self) -> Option<NodeId> {
        self.around.as_ref().map(|(_, container)| *container)
    }

    /// The content box of an element, relative to the viewport.
    fn content_area(&self, node: NodeId) -> Option<[f32; 4]> {
        let laid = self.laid();
        let style = self.styles.borrow().map().get(&node).cloned()?;
        self.area_in(&laid, node, &style)
    }

    fn area_in(&self, laid: &Laid, node: NodeId, style: &ComputedStyle) -> Option<[f32; 4]> {
        let place = laid.place(&self.document.borrow(), node)?;
        let ([left, top], [width, height]) = content_box(&place, style);
        let rect = laid.on_window(&place, self.scroll.get());
        Some([rect.x as f32 + left, rect.y as f32 + top, width, height])
    }

    /// The innermost document at a point of the viewport, and where the point
    /// is in there.
    pub fn view_at(self: &Rc<Self>, x: f32, y: f32) -> (Rc<Self>, f32, f32) {
        let (mut view, mut x, mut y) = (self.clone(), x, y);
        loop {
            let Some((child, [left, top])) = view.child_at(x, y) else { return (view, x, y) };
            (view, x, y) = (child, left, top);
        }
    }

    /// The document in the topmost element at a point, if the point is in it,
    /// and where it is in there.
    fn child_at(&self, x: f32, y: f32) -> Option<(Rc<Self>, [f32; 2])> {
        let (node, [x, y]) = self.hit_in(x, y)?;
        let child = self.child(node)?;
        let place = self.laid().place(&self.document.borrow(), node)?;
        let style = self.styles.borrow().map().get(&node).cloned()?;
        let ([left, top], size) = content_box(&place, &style);
        let point = [x - left, y - top];
        // The corners of the box cut the document in it too.
        let outer = place.size;
        let [right, bottom] = [outer[0] - left - size[0], outer[1] - top - size[1]];
        let radii = style.corner_radii(outer[0], outer[1]).inset([top, right, bottom, left]);
        let zoom = self.zoom_of(node);
        is_in_corners(size, radii, point).then_some((child, point.map(|length| length / zoom)))
    }

    /// Where the corner of this document is in that of the page.
    pub fn corner(&self) -> [f32; 2] {
        let around = self.around.as_ref().and_then(|(around, node)| Some((around.upgrade()?, *node)));
        let place = around.and_then(|(around, node)| Some((around.corner(), around.content_area(node)?)));
        place.map_or([0.0; 2], |([x, y], [left, top, ..])| [x + left, y + top])
    }

    /// Whether anything of another document is drawn in this one.
    pub fn has_embedded(&self) -> bool {
        !self.children.borrow().is_empty()
    }

    /// Everything to draw, with the documents inside in their places.
    pub fn drawing(&self) -> Arc<DisplayList> {
        let mut sources = Vec::new();
        self.sources(&mut sources);
        let mut last = self.drawing.borrow_mut();
        let is_same = |(a, from): &Source, (b, to): &Source| Arc::ptr_eq(a, b) && from == to;
        if let Some((old, drawing)) = &*last
            && old.len() == sources.len()
            && old.iter().zip(&sources).all(|(old, new)| is_same(old, new))
        {
            return drawing.clone();
        }
        let mut drawing = DisplayList::default();
        self.draw_list(&self.shown().0, None, &mut drawing.items, &mut Vec::new());
        drawing.finish();
        let drawing = Arc::new(drawing);
        *last = Some((sources.into_boxed_slice(), drawing.clone()));
        drawing
    }

    /// All that [`Self::drawing`] is made of.
    fn sources(&self, sources: &mut Vec<Source>) {
        // This one decides how large those inside are.
        if self.around.is_none() {
            sources.push((self.shown().0, [0.0; 2]));
        }
        for child in self.children().into_iter().filter(|child| !child.is_held()) {
            sources.push((child.shown().0, child.scroll.get()));
            child.sources(sources);
        }
    }

    /// Draws what the window shows, or something else. `scroll` is that of a
    /// document inside of another, and `open` are the pushes around what follows.
    fn draw_list(
        &self,
        list: &DisplayList,
        scroll: Option<[f32; 2]>,
        items: &mut Vec<DisplayItem>,
        open: &mut Vec<DisplayItem>,
    ) {
        for item in &list.items {
            let item = match (item, scroll) {
                (&DisplayItem::Embedded(node, area), _) => {
                    let node = NodeId::from_bits(node);
                    if let Some(child) = self.child(node).filter(|child| !child.is_held()) {
                        self.draw_child(node, &child, area, items, open);
                    }
                    continue;
                }
                // For the reason in `draw_child`, which leaves these marks.
                (DisplayItem::Backdrop { groups, .. }, _)
                    if !groups.is_empty()
                        && items.iter().any(|item| matches!(item, DisplayItem::Embedded(..))) =>
                {
                    continue;
                }
                // Only the page itself has a window that it could be fixed to.
                (DisplayItem::PushFixed, Some([across, down])) => {
                    DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, across, down])
                }
                _ => item.clone(),
            };
            if item.is_push() {
                open.push(item.clone());
            } else if matches!(item, DisplayItem::Pop) {
                open.pop();
            }
            items.push(item);
        }
    }

    fn draw_child(
        &self,
        node: NodeId,
        child: &Self,
        [x, y, width, height]: [f32; 4],
        items: &mut Vec<DisplayItem>,
        open: &mut Vec<DisplayItem>,
    ) {
        // Filters could mislead about what other sites show, or measure it, so
        // these are drawn in between two filtered parts.
        let is_filter = |item: &DisplayItem| matches!(item, DisplayItem::PushEffects(_));
        let is_foreign = self.is_foreign(node, child) || child.keeps_foreign();
        let first = open.iter().position(is_filter).filter(|_| is_foreign);
        let filtered = first.map(|first| open.split_off(first));
        if let Some(filtered) = &filtered {
            items.extend(filtered.iter().map(|_| DisplayItem::Pop));
            open.extend(filtered.iter().filter(|item| !is_filter(item)).cloned());
            items.extend_from_slice(&open[first.unwrap_or(0)..]);
        }
        let frame = child.frame();
        let scroll = child.scroll.get();
        let (list, color) = child.shown();
        if !frame.painting.is_clear {
            let rect = [x, y, width, height];
            items.push(DisplayItem::Rect { rect, radii: Default::default(), color });
        }
        let zoom = self.zoom_of(node);
        let corner = [x - scroll[0] * zoom, y - scroll[1] * zoom];
        let moved = DisplayItem::PushTransform([zoom, 0.0, 0.0, zoom, corner[0], corner[1]]);
        open.push(moved.clone());
        items.push(moved);
        child.draw_list(&list, Some(scroll), items, open);
        items.push(DisplayItem::Pop);
        open.pop();
        if let (Some(filtered), Some(first)) = (filtered, first) {
            items.extend(open.drain(first..).map(|_| DisplayItem::Pop));
            items.extend_from_slice(&filtered);
            open.extend(filtered);
        }
        if width > 0.0 && height > 0.0 && is_foreign {
            items.push(DisplayItem::Embedded(node.to_bits(), [x, y, width, height]));
        }
    }

    /// Whether a document inside of this one is from somewhere else.
    fn is_foreign(&self, node: NodeId, child: &Self) -> bool {
        let document = self.document.borrow();
        let sandbox = document.element(node).and_then(|element| element.attr("sandbox"));
        let is_apart = |list: &str| {
            !list.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("allow-same-origin"))
        };
        let (own, other) = (self.network.client(), child.network.client());
        sandbox.is_some_and(is_apart)
            || match (own, other) {
                (Some(own), Some(other)) => other.scheme() != "about" && own.origin() != other.origin(),
                _ => false,
            }
    }

    pub fn base(&self) -> Option<Url> {
        let fallback = self.url.borrow();
        let document = self.document.borrow();
        document
            .base(self.root)
            .and_then(|href| loader::resolve_in(self.encoding.get(), fallback.as_ref(), href))
            .filter(|url| {
                !matches!(url.scheme(), "data" | "javascript") && self.network.policies.would_allow_base(url)
            })
            .or_else(|| fallback.clone())
    }

    // Work in the background.

    /// Takes in style sheets, pictures and fonts that have loaded.
    pub fn receive(&self) {
        self.images.borrow_mut().poll();
        self.web_fonts.borrow_mut().poll();
        // Something else may have woken this before the time of a font is over.
        self.start_fonts();
        self.sheets.borrow_mut().poll();
        self.children.borrow_mut().retain(|(_, view)| view.strong_count() > 0);
        self.children().iter().for_each(|child| child.receive());
    }

    /// The next answer to a request of a script.
    pub fn answer(&self) -> Option<Answer> {
        if let Ok(answer) = self.answers.try_recv() {
            self.requests.borrow_mut().remove(&answer.0);
            return Some(answer);
        }
        // Frames answer what they asked for early.
        self.children().iter().find_map(|child| child.answer())
    }

    pub fn navigations(&self) -> Vec<Navigation> {
        self.navigations.take()
    }

    pub fn messages(&self) -> Vec<Message> {
        self.messages.take()
    }

    pub fn is_loading(&self) -> bool {
        self.images.borrow().is_pending()
            || self.web_fonts.borrow().is_pending()
            || self.has_pending_sheets()
            || self.is_importing()
            || self.children().iter().any(|child| child.is_loading())
    }

    /// When this or a document inside of it asked to be woken.
    pub fn due(&self) -> Option<Instant> {
        self.children().iter().filter_map(|child| child.due()).chain(self.due.get()).min()
    }

    /// Asks to be woken at some time, unless that happens earlier anyway.
    pub fn wake_at(&self, time: Instant) {
        if self.due.get().is_none_or(|due| time < due) {
            self.due.set(Some(time));
            self.signal.wake_at(time);
        }
    }

    pub fn woken(&self) {
        #[cfg(test)]
        tests::WOKEN.set(tests::WOKEN.get() + 1);
        self.children().iter().for_each(|child| child.woken());
        if self.due.get().is_some_and(|due| due <= Instant::now()) {
            self.due.set(None);
        }
        if let Some(rests_at) = self.rests_at.get() {
            if rests_at <= Instant::now() {
                self.rests_at.set(None);
                self.settle();
            } else {
                self.wake_at(rests_at);
            }
        }
        self.follow_bars();
    }

    /// Loads what text needed so far, and makes sure that none stays hidden for
    /// a font that does not come.
    fn start_fonts(&self) {
        let due = {
            let mut fonts = self.web_fonts.borrow_mut();
            fonts.start();
            fonts.due()
        };
        if let Some(due) = due {
            self.wake_at(due);
        }
    }

    // Style and layout.

    /// Whether the page says what a custom property may be. Not knowing it
    /// counts as that.
    pub(crate) fn is_registered(&self, name: &str) -> bool {
        self.sheets.try_borrow().map_or(true, |sheets| sheets.is_registered(name))
    }

    /// Brings the sheets up to date for a script, which also sees those that do
    /// not apply.
    fn complete_sheets(&self) {
        if self.sheets.borrow_mut().complete() {
            self.sheets_changed.set(true);
        }
        self.update_sheets();
    }

    fn update_sheets(&self) {
        let document = self.document.borrow();
        let is_new = self.is_parsing.get() && self.sheets_seen.get() != document.version();
        if self.sheets_changed.take() || is_new {
            self.sheets_seen.set(document.version());
            let base = loader::base(&document, self.root, self.url.borrow().as_ref(), self.encoding.get());
            let viewport = || self.current_viewport();
            self.sheets.borrow_mut().update(&document, self.root, base.as_ref(), viewport);
        }
    }

    /// Identifies what there is to see. A frame only changes along with it.
    pub fn stamp(&self) -> Stamp {
        self.stamp_at(self.current_viewport())
    }

    /// What a stamp of this says about where everything is, and what the user is
    /// doing. What is drawn on surfaces moves nothing.
    pub fn places(&self, stamp: Stamp) -> (Places, Interaction) {
        let (version, sheets, loaded, [_, scrolls], interaction, viewport, inside) = stamp;
        let moved = [self.motion.version(), scrolls];
        ((version, sheets, loaded, moved, viewport, inside), interaction)
    }

    fn stamp_at(&self, viewport: Viewport) -> Stamp {
        let document = self.document.borrow();
        let (sheets, images) = (self.sheets.borrow().generation, self.images.borrow().generation);
        let images = images + self.images.borrow().moves;
        let loaded = [images, self.web_fonts.borrow().generation];
        let mut inside = DefaultHasher::new();
        self.selection().hash(&mut inside);
        if let Some(stamp) = self.highlight_stamp() {
            stamp.hash(&mut inside);
        }
        for child in self.children() {
            // Its size follows from this document, and only a layout knows it.
            let (_, sheets, loaded, drawings, .., inner) = child.stamp_at(viewport);
            (sheets, loaded, drawings, inner).hash(&mut inside);
        }
        let drawings = [self.drawings.get() + self.motion.version(), self.scrolls.get()];
        let interaction = document.interaction();
        let version = document.version() + document.animation_version();
        (version, sheets, loaded, drawings, interaction, viewport, inside.finish())
    }

    /// Brings the styles up to date.
    pub fn update_styles(&self) {
        self.update_containers();
        if self.styles.borrow().map().has_marker_groups() {
            self.update_markers();
        }
    }

    fn update_containers(&self) {
        self.update_styles_once();
        // Styles can depend on sizes that depend on other styles. As nothing in
        // a container changes its size, this ends once for each one in another.
        for _ in 0..MAX_CONTAINER_ROUNDS {
            let asks = self.styles.borrow().container_asks();
            if asks == 0 {
                return;
            }
            let laid = self.lay_out_once(false);
            if self.contained.replace((laid.number, asks)) == (laid.number, asks) {
                return;
            }
            let containers = self.styles.borrow().containers();
            let places = laid.first_places(&self.document.borrow(), &containers);
            let mut styles = self.styles.borrow_mut();
            let mut sizes = Vec::new();
            let mut choices = Vec::new();
            for (node, place) in places {
                let Some(style) = styles.map().get(&node) else { continue };
                if style.containment(false).width {
                    sizes.push((node, content_size(&place, style)));
                }
                if style.container_type.anchored()
                    && let Some(index) = place.fallback
                {
                    choices.push((node, index));
                }
            }
            if !styles.update_containers(sizes, choices) {
                return;
            }
            drop(styles);
            self.container_changes.set(self.container_changes.get() + 1);
            self.update_styles_once();
        }
    }

    /// When this asks to be woken as it brings styles up to date.
    #[cfg(test)]
    pub(crate) fn due_after_styles(&self) -> Option<Instant> {
        self.due.set(None);
        self.container_changes.set(self.container_changes.get() + 1);
        self.update_styles();
        self.due.get()
    }

    fn update_styles_once(&self) {
        self.update_sheets();
        let document = self.document.borrow();
        let mut sheets = self.sheets.borrow_mut();
        let viewport = self.current_viewport();
        let mut web_fonts = self.web_fonts.borrow_mut();
        let basis = Basis {
            document: document.version(),
            animated: document.animation_version(),
            interaction: document.interaction(),
            sheets: sheets.generation,
            fonts: web_fonts.generation,
            viewport,
            motion: self.motion.version(),
            containers: self.container_changes.get(),
        };
        let before = self.basis.replace(Some(basis));
        // That was about the styles from before.
        self.confirmed.take();
        if before == Some(basis) {
            return;
        }
        let mut styles = self.styles.borrow_mut();
        if before.is_none_or(|before| before.sheets != basis.sheets) {
            styles.release();
        }
        let is_first = sheets.take_arrived() && self.painted.get()[0].is_none();
        let engine = sheets.engine(self.root);
        let is_other = before.is_none_or(|b| (b.sheets, b.viewport) != (basis.sheets, viewport));
        if is_other || web_fonts.is_stale() {
            // These are still the styles from before.
            let map = styles.map();
            let has_shown = self.painted.get()[1].is_some();
            web_fonts.select(&engine, viewport, |name| {
                let is_it = |family: &FontFamily| {
                    matches!(family, FontFamily::Named(own) if own.to_lowercase() == name)
                };
                has_shown && map.iter().any(|(_, style)| style.font_family.iter().any(is_it))
            });
        }
        if is_other {
            let counter_styles = engine.counter_styles(viewport);
            if self.counter_styles.replace(counter_styles.clone()) != counter_styles {
                self.pending.borrow_mut().all = true;
            }
        }
        web_fonts.activate();
        let news = web_fonts.take_news();
        let is_affected = |font: &FontRequest| web_fonts.affects(&news, font);
        let mut unit_fonts = self.unit_fonts.borrow_mut();
        if unit_fonts.iter().any(is_affected) || unit_fonts.len() == MAX_UNIT_FONTS && !news.is_empty() {
            unit_fonts.clear();
            self.unit_changes.set(self.unit_changes.get() + 1);
        }
        drop(unit_fonts);
        let units = |font: &FontRequest, unit| {
            let look = |font: &FontRequest| (font.weight, font.style, font.stretch);
            let is_same = |other: &FontRequest| other.families == font.families && look(other) == look(font);
            let mut known = self.unit_fonts.borrow_mut();
            // Pages nearly always measure the same few.
            if known.len() < MAX_UNIT_FONTS && !known.iter().rev().any(is_same) {
                known.push(font.clone());
            }
            self.fonts.unit(font, unit)
        };
        let input = StyleInput {
            engine: &engine,
            document: &document,
            root: self.root,
            container: self.container(),
            viewport,
            units: &units,
            fonts: self.unit_changes.get(),
        };
        let mut changes = measure(Stage::Style, || self.motion.update(&mut styles, &input, is_first));
        if changes.all || !changes.styles.is_empty() {
            self.restyled.set(self.restyled.get() + 1);
        }
        if changes.all || !changes.styles.is_empty() || !changes.elements.is_empty() {
            self.rematched.set(self.rematched.get() + 1);
        }
        self.basis.set(Some(Basis { motion: self.motion.version(), ..basis }));
        if is_checking()
            && let Err(difference) = styles.check(&input)
        {
            panic!("a style is out of date: {difference}");
        }
        if let Some(next) = self.next_step_by(&|name| engine.is_registered(name)) {
            self.wake_at(next);
        }
        self.instances.clear();
        let is_drawing = before.is_some_and(|before| {
            let nodes = document.animated_since(before.animated).unwrap_or_default();
            let is_inside = |node: &NodeId| {
                let outer = outermost(&document, *node);
                outer != *node && document.element(outer).is_some_and(|element| element.name == "svg")
            };
            Basis { animated: basis.animated, ..before } == basis
                && !nodes.is_empty()
                && nodes.iter().all(is_inside)
                && self.laid.borrow().as_ref().is_none_or(|laid| !laid.tree.has_foreign)
        });
        let has_fonts = !news.is_empty() || news.all;
        let is_same = before.is_some_and(|before| before.viewport == viewport) && !has_fonts;
        {
            let mut touched = self.touched.borrow_mut();
            let of_all = |basis: Basis| (basis.sheets, basis.fonts, basis.containers);
            // Units like `rem` go by the style of the root element.
            let is_root = |node: &NodeId| document.parent(*node) == Some(self.root);
            touched.all |= changes.all
                || has_fonts
                || before.map(of_all) != Some(of_all(basis))
                || changes.styles.iter().any(|(node, _)| is_root(node));
            #[cfg(test)]
            if touched.all {
                let is_restyled = changes.styles.iter().any(|(node, _)| is_root(node));
                let basis = [before.map(of_all), Some(of_all(basis))];
                crate::kept_parts::tests::TOUCHED.with_borrow_mut(|why| {
                    *why += &format!("all {} fonts {has_fonts} root {is_restyled} {basis:?}; ", changes.all);
                });
            }
            if !touched.all {
                let others = changes.children.iter().chain(&changes.elements);
                touched.add(&document, changes.styles.iter().map(|(node, _)| node).chain(others));
            }
        }
        self.turn(&mut changes, styles.map(), is_same);
        // No box knows what is drawn in an SVG element, unless there are others
        // in it.
        if !is_drawing {
            let mut pending = self.pending.borrow_mut();
            pending.add(&document, &changes, styles.map());
            let animated = before.map(|before| before.animated).filter(|from| *from != basis.animated);
            match animated.map(|from| document.animated_since(from)) {
                Some(Some(nodes)) => {
                    pending.moves |= !nodes.is_empty();
                    pending.nodes.extend(nodes);
                }
                Some(None) => (pending.all, pending.moves) = (true, true),
                None => {}
            }
            pending.all |= news.all || before.is_none();
            if !pending.all && !news.is_empty() {
                pending.add_fonts(&document, styles.map(), &is_affected);
            }
            pending.moves |= pending.all || before.is_none_or(|before| before.viewport != viewport);
        }
        web_fonts.start();
        if let Some(due) = web_fonts.due() {
            self.wake_at(due);
        }
    }

    /// Calls `run` with the styles as they were last worked out.
    pub fn with_styled<T>(&self, run: impl FnOnce(&StyleMap, &CounterStyles) -> T) -> T {
        run(self.styles.borrow().map(), &self.counter_styles.borrow())
    }

    /// Takes out what only turns boxes or makes them see-through, and has these
    /// look like that.
    fn turn(&self, changes: &mut Changes, styles: &StyleMap, is_same: bool) {
        let mut turning = self.turning.borrow_mut();
        turning.leads_others = false;
        if changes.all || changes.styles.is_empty() {
            return;
        }
        let mut turned: FastMap<NodeId, Vec<Target>> = FastMap::default();
        let mut others = FastSet::default();
        for (node, old) in &changes.styles {
            match old.as_ref().zip(styles.get(node)).and_then(|(old, new)| old.turned_parts(new)) {
                Some(parts) => {
                    turned.entry(*node).or_default().extend(parts.into_iter().map(|part| (*node, part)))
                }
                None => _ = others.insert(*node),
            }
        }
        turned.retain(|node, _| !others.contains(node));
        turned.values().flatten().for_each(|target| turning.note(*target));
        let moving = self.motion.animations.borrow().moving();
        turning.leads_others = !turned.values().flatten().all(|target| moving.contains(target));
        // Another layout comes anyway, or the boxes are not the ones in the list.
        if !is_same || !self.pending.borrow().is_empty() {
            return;
        }
        let mut frame = self.frame.borrow_mut();
        let Some(frame) = frame.as_mut().and_then(Rc::get_mut) else { return };
        if !self.laid.borrow().as_ref().is_some_and(|laid| Rc::ptr_eq(laid, &frame.laid)) {
            return;
        }
        let document = self.document.borrow();
        let movers = &frame.laid.movers;
        // The page scrolls at least as far as these reach.
        let Viewport { width, height, .. } = self.current_viewport();
        let window = spook_layout::Rect { x: 0.0, y: 0.0, width, height };
        let areas: Vec<_> =
            frame.laid.tree.root.iter().map(|root| root.rect).chain(std::iter::once(window)).collect();
        // Something else that scrolls or turns can be around it.
        let is_free = |(node, part): Target| {
            let around = document.flat_ancestors(node).skip(usize::from(part.is_none()));
            let is_plain = |around| {
                movers.of_node(around).is_none()
                    && styles.get(&around).is_none_or(|style| style.transform.is_none())
            };
            movers.snaps.is_none() && around.into_iter().all(is_plain)
        };
        let mut spreads = false;
        turned.retain(|node, targets| {
            let find = |(_, part): &Target| {
                let own = styles.get(node)?;
                part.map_or(Some(own), |part| own.parts.as_deref()?.get(part))
            };
            let groups = &mut frame.painting.groups;
            // Either all of an element is drawn like that, or none of it.
            let can_turn = |target: &Target| {
                let (Some(groups), Some(style)) = (groups.get(target), find(target)) else { return false };
                let any = |is_so: &dyn Fn(&Group) -> bool| groups.iter().any(is_so);
                (!any(&|group| group.is_bent(style, movers)) || !holds_movers(&document, movers, *target))
                    && (!any(&|group| group.is_moved(style, movers))
                        || !movers.holds_anchors(&document, target.0))
            };
            if !targets.iter().all(can_turn) {
                return false;
            }
            for target in targets {
                let (Some(groups), Some(style)) = (groups.get_mut(target), find(target)) else { continue };
                let is_still = groups.iter().all(|group| group.is_still(style));
                let is_in = |groups: &[Group]| groups.iter().all(|group| group.is_in(&areas));
                let was_in = is_still || is_in(groups);
                groups.iter_mut().for_each(|group| group.turn(style, movers));
                spreads |= !is_still && !(was_in && is_in(groups) && is_free(*target));
            }
            true
        });
        if turned.is_empty() {
            return;
        }
        frame.laid.forget_places(turned.keys());
        turning.count += 1;
        turning.stale.extend(turned.keys());
        turning.spreads |= spreads;
        changes.styles.retain(|(node, _)| !turned.contains_key(node));
    }

    pub fn style_of(&self, node: NodeId) -> Option<Rc<ComputedStyle>> {
        self.update_styles();
        self.styles.borrow().map().get(&node).cloned()
    }

    /// The same without an update of all others, if nothing that changed since
    /// the last one can matter to this element.
    fn kept_style(&self, node: NodeId) -> Option<Rc<ComputedStyle>> {
        let before = self.basis.get()?;
        let style = {
            let document = self.document.borrow();
            let is_parsed = !self.is_parsing.get() || self.sheets_seen.get() == document.version();
            if self.sheets_changed.get() || !is_parsed {
                return None;
            }
            let now = Basis {
                document: before.document,
                animated: document.animation_version(),
                interaction: before.interaction,
                sheets: self.sheets.borrow().generation,
                fonts: self.web_fonts.borrow().generation,
                viewport: self.current_viewport(),
                motion: self.motion.version(),
                containers: self.container_changes.get(),
            };
            let styles = self.styles.borrow();
            let is_kept = now == before
                && !styles.map().has_marker_groups()
                && (document.interaction() == before.interaction && styles.keeps(&document, self.root, node)
                    || self.confirms(&styles, &document, node));
            styles.map().get(&node).filter(|_| is_kept).cloned()?
        };
        if is_checking() {
            self.update_styles();
            let styles = self.styles.borrow();
            assert!(styles.map().get(&node) == Some(&style), "a style that was kept is out of date");
        }
        Some(style)
    }

    /// Whether an element and all around it turn out to have the styles that
    /// they had. Most changes that could matter to them do not.
    fn confirms(&self, styles: &Styles, document: &Document, node: NodeId) -> bool {
        let confirmed = &mut *self.confirmed.borrow_mut();
        let version = Some((document.version(), document.interaction()));
        if confirmed.version != version {
            *confirmed = Confirmed { version, ..Confirmed::default() };
        }
        if confirmed.nodes.contains(&node) {
            return true;
        }
        let mut chain: Vec<NodeId> =
            document.flat_ancestors(node).take_while(|id| *id != self.root).take(MAX_CONFIRMED).collect();
        confirmed.count += chain.len();
        if confirmed.count > MAX_CONFIRMED {
            return false;
        }
        chain.reverse();
        let around = Around { root: self.root, container: self.container() };
        let units = |font: &FontRequest, unit| self.fonts.unit(font, unit);
        let is_same = styles.confirms(document, &chain, around, &units);
        if is_same {
            confirmed.nodes.extend(chain);
        } else {
            confirmed.count = MAX_CONFIRMED;
        }
        is_same
    }

    /// The style of an element, and as little else as possible.
    fn own_style(&self, node: NodeId) -> Option<Rc<ComputedStyle>> {
        self.kept_style(node).or_else(|| self.style_of(node))
    }

    /// The last frame with other drawings in its SVG elements, if nothing else
    /// is different.
    fn redrawn(&self, old: Rc<Frame>) -> Option<Rc<Frame>> {
        let document = &*self.document.borrow();
        let nodes = document.animated_since(old.animated)?;
        // What others can refer to may show in any of them.
        let mut own = Some(Vec::new());
        for node in nodes {
            let outer = outermost(document, node);
            let mut next = Some(node);
            while let Some(node) = next.filter(|node| *node != outer) {
                let element = document.element(node)?;
                // Boxes of the page can use these too.
                if matches!(element.name.as_str(), "filter" | "mask" | "clipPath") {
                    return None;
                }
                if element.attr("id").is_some() {
                    own = None;
                }
                next = document.parent(node);
            }
            own.iter_mut().for_each(|own| own.push(outer));
        }
        let mut frame = Rc::try_unwrap(old).ok()?;
        (frame.animated, frame.decks) = (document.animation_version(), self.decks_version.get());
        let decks = self.decks.borrow();
        let count = frame.painting.referred.len();
        let is_done = self.with_scene(document, |scene, _| {
            frame.painting.redraw(scene, own.as_deref(), &decks, &self.fonts)
        });
        if frame.painting.referred.len() != count {
            self.wake_for_frame();
        }
        is_done.then(|| Rc::new(frame))
    }

    /// Starts and ends animations, as styles are only worked out when something
    /// needs them. Before a page `is_complete` some style sheets may be missing.
    pub fn start_motion(&self, is_complete: bool) {
        if is_complete || !self.motion.animations.borrow().is_empty() {
            self.update_styles();
        }
        self.children().iter().for_each(|child| child.start_motion(is_complete));
    }

    /// When animations here or in a document inside of this one go on.
    pub fn next_motion(&self) -> Option<Instant> {
        self.children().iter().filter_map(|child| child.next_motion()).chain(self.next_step()).min()
    }

    /// The same for a page that nobody sees. What only looks different has time
    /// there, but scripts hear of what starts and ends, as far as anything goes on
    /// without frames.
    pub fn next_unseen_motion(&self) -> Option<Instant> {
        // Looking for the next step shows what waits.
        let next = self.next_unseen_step();
        next.filter(|_| self.goes_on())
    }

    /// Moves what is animated in a page without scripts.
    pub fn play_alone(&self) {
        // Nobody else looks at what is scrolled here.
        let has_moved = self.sample(false);
        if has_moved || self.next_step().is_some_and(|next| next <= Instant::now()) {
            self.motion.advance_alone();
            self.sample(true);
        }
        self.children().iter().for_each(|child| child.play_alone());
    }

    /// The same whether it is time for that or not.
    pub fn advance_alone(&self) {
        self.sample(false);
        self.motion.advance_alone();
        self.sample(true);
        self.children().iter().for_each(|child| child.advance_alone());
    }

    /// Whether pictures are about to move, though nothing has a time yet.
    pub fn is_making_frames(&self) -> bool {
        !self.tabs.is_hidden.get()
            && (self.images.borrow().is_making_frames()
                || self.children().iter().any(|child| child.is_making_frames()))
    }

    /// Finds out which pictures anyone can see. Returns whether some can be seen
    /// better than before.
    fn look_at_pictures(&self) -> bool {
        let nodes = self.images.borrow().watched();
        let sights = nodes.into_iter().map(|node| (node, self.sight(node))).collect();
        self.images.borrow_mut().look(&sights)
    }

    /// Lets go of the frames of pictures that move, here and in documents inside.
    /// Returns whether there were any.
    pub fn rest_pictures(&self) -> bool {
        let inside = self.children().iter().filter(|child| child.rest_pictures()).count() > 0;
        let is_own = self.images.borrow().rest();
        // They are also in what was painted.
        if is_own {
            self.frame.take();
        }
        if is_own || inside {
            self.drawing.take();
        }
        is_own || inside
    }

    /// Moves what is animated in pictures.
    pub fn advance_pictures(&self) {
        for child in self.children() {
            child.advance_pictures();
        }
        // What nobody sees does not move.
        if self.tabs.is_hidden.get() {
            self.rest_pictures();
            return;
        }
        self.look_at_pictures();
        let due = self.images.borrow_mut().advance();
        if let Some(due) = due {
            self.wake_at(due);
        }
    }

    /// The boxes as they are now, though they may still look like before.
    pub fn laid(&self) -> Rc<Laid> {
        self.lay_out(false)
    }

    /// The same after boxes that turned were laid out again, so that even what
    /// scrolls does so far enough.
    pub fn settled(&self) -> Rc<Laid> {
        self.update_styles();
        let stale = self.turning.borrow_mut().take_stale();
        if !stale.is_empty() {
            self.pending.borrow_mut().add_turned(&self.document.borrow(), stale);
        }
        self.laid()
    }

    /// The same if only how far things scroll matters.
    pub fn ranged(&self) -> Rc<Laid> {
        self.update_styles();
        if self.turning.borrow().spreads { self.settled() } else { self.laid() }
    }

    pub(super) fn lay_out(&self, is_shown: bool) -> Rc<Laid> {
        self.update_styles();
        self.lay_out_once(is_shown)
    }

    /// The same from the styles that are there.
    fn lay_out_once(&self, is_shown: bool) -> Rc<Laid> {
        let viewport = self.styled_viewport();
        let images = self.images.borrow().generation;
        let mut pending = self.pending.borrow_mut();
        let screen = Screen { viewport, scale: self.scale.get() };
        pending.pictures = self.choices.borrow_mut().take_changes(screen) || self.seen_images.get() != images;
        if let Some(laid) = &*self.laid.borrow()
            && laid.movers.has_placed()
            && self.looked.replace(self.scroll_state()) != self.scroll_state()
        {
            let [has_moved, has_none] =
                laid.movers.have_moved(self.scroll.get(), &mut self.offsets.borrow_mut());
            let is_new = || self.remembered.borrow().values().any(Known::is_new);
            pending.moves |= has_none || self.is_at_rest() && (has_moved || is_new());
        }
        // Letters stop to share a glyph once they have different colors.
        pending.moves |= !pending.nodes.is_empty() && self.boxes.borrow().shares_glyphs();
        if let Some(laid) = &*self.laid.borrow()
            && !pending.pictures
            && !pending.moves
            && (!is_shown || pending.is_empty())
        {
            return laid.clone();
        }
        self.seen_images.set(images);
        #[cfg(test)]
        tests::LAID.set(tests::LAID.get() + 1);
        let stale = self.turning.borrow_mut().take_stale();
        pending.add_turned(&self.document.borrow(), stale);
        let pending = std::mem::take(&mut *pending);
        let document = &*self.document.borrow();
        self.web_fonts.borrow().activate();
        let tree = self.with_input(document, viewport, &self.remembered, |input| {
            if let Some(laid) = &*self.laid.borrow()
                && pending.is_only_pictures()
                && !laid.tree.has_foreign
                && !self.flow_pictures.borrow().is_used
                && !self.boxes.borrow().is_picture_resized(input.styles, input.sources.pictures)
            {
                if is_checking()
                    && let Some(difference) = laid.tree.difference(&layout(input))
                {
                    panic!("a picture changed the layout: {difference}");
                }
                return Err(laid.clone());
            }
            let tree = measure(Stage::Layout, || layout_again(input, &mut self.boxes.borrow_mut(), &pending));
            if is_checking()
                && let Some(difference) = tree.difference(&layout(input))
            {
                panic!("the layout is out of date: {difference}");
            }
            Ok(tree)
        });
        self.start_fonts();
        let tree = match tree {
            Ok(tree) => tree,
            Err(same) => {
                self.shown_images.set(self.shown_images.get() + 1);
                return same;
            }
        };
        let laid = Laid::new(document, tree, viewport);
        if !laid.is_print {
            let old = self.laid.borrow();
            let previous = old.as_ref().map_or(&laid.movers, |old| &old.movers);
            laid.movers.reveal_markers(self.styles.borrow().map(), previous);
        }
        if let Some(old) = &*self.laid.borrow() {
            laid.follow(old);
        }
        if !laid.is_print {
            self.stay(&laid, &pending.strayed);
            if self.is_at_rest() {
                // The old offset identifies the snapped box, even when the new
                // page is too short to scroll that far.
                self.snap_again(&laid.movers);
            }
            self.scroll.set(clamp(self.scroll.get(), laid.movers.range));
        }
        laid.movers.place(self.scroll.get(), &mut self.offsets.borrow_mut());
        self.looked.set(self.scroll_state());
        let laid = Rc::new(laid);
        *self.laid.borrow_mut() = Some(laid.clone());
        laid
    }

    /// Runs something with all that a layout needs to know.
    fn with_input<T>(
        &self,
        document: &Document,
        viewport: Viewport,
        remembered: &RefCell<Remembered>,
        run: impl FnOnce(&LayoutInput) -> T,
    ) -> T {
        let images = self.images.borrow().generation;
        self.with_scene(document, |scene, find| {
            let styles = self.styles.borrow();
            let foreign = |node, size| scene.foreign(node, size);
            let sizes = |picture: Picture| {
                let image = find(picture);
                let size = image.as_ref().map(Image::natural_size);
                let Picture::Element(node) = picture else { return size };
                if !document.element(node).is_some_and(|e| e.is_html("img")) {
                    return size;
                }
                // An awaited replacement has no dimensions yet. Collapsing
                // the current image to zero would select a different scroll
                // anchor between the source change and the response.
                let mut known = self.image_sizes.borrow_mut();
                let source = match image.as_ref() {
                    Some(Image::Dense(inner, _)) => Some(inner.as_ref()),
                    other => other,
                };
                if matches!(source, Some(Image::Awaited(_))) {
                    return known.get(&node).copied().or(size);
                }
                if let Some(size) = size {
                    // Sweep detached elements only when the map would grow.
                    if known.len() == known.capacity() && !known.contains_key(&node) {
                        known.retain(|id, _| styles.map().get(id).is_some());
                    }
                    known.insert(node, size);
                } else {
                    known.remove(&node);
                }
                size
            };
            let draw = |picture: &FlowPicture| {
                self.flow_pictures.borrow_mut().is_used = true;
                let known = self.flow_pictures.borrow().get(picture, images);
                known.or_else(|| {
                    let drawn = backgrounds::opacity(picture, find, &self.fonts)?;
                    self.flow_pictures.borrow_mut().add(picture, images, drawn.clone());
                    Some(drawn)
                })
            };
            let offset = |node| self.offsets.borrow().get(&node).copied().unwrap_or_default();
            let scrolls = Scrolls {
                page: self.scroll.get(),
                offset: &offset,
                is_at_rest: self.is_at_rest(),
                remembered,
            };
            let input = LayoutInput {
                document,
                root: self.root,
                styles: styles.map(),
                counter_styles: &self.counter_styles.borrow(),
                viewport,
                sources: Sources { shaper: &*self.fonts, pictures: &sizes, foreign: &foreign, draw: &draw },
                scrolls: viewport.paper.is_none().then_some(scrolls),
            };
            run(&input)
        })
    }

    /// The boxes that something in `content-visibility: hidden` would have. Only
    /// scripts that ask for these need them, so they are not in the page:
    /// <https://drafts.csswg.org/css-contain-2/#cv-notes>
    fn laid_unseen(&self, node: NodeId, is_scroller: bool) -> Option<Rc<Laid>> {
        self.update_styles();
        let viewport = self.styled_viewport();
        let is_unseen = {
            let (document, styles) = (self.document.borrow(), self.styles.borrow());
            let mut around = document.flat_ancestors(node).skip(usize::from(!is_scroller));
            around.any(|node| styles.map().get(&node).is_some_and(|style| style.skips_content()))
        };
        if !is_unseen || viewport.paper.is_some() {
            return None;
        }
        // Pictures that do not show can load without another layout.
        let number = [self.laid().number, self.seen_images.get(), self.shown_images.get()];
        let known = self
            .skipped_boxes
            .borrow()
            .as_ref()
            .filter(|(of, _)| *of == number)
            .map(|(_, laid)| laid.clone());
        let laid = known.unwrap_or_else(|| {
            #[cfg(test)]
            tests::LAID.set(tests::LAID.get() + 1);
            let document = &*self.document.borrow();
            let everything = Pending { all: true, moves: true, ..Pending::default() };
            let tree = self.with_input(document, viewport, &RefCell::default(), |input| {
                layout_again(input, &mut Boxes::with_skipped(), &everything)
            });
            let laid = Rc::new(Laid::new(document, tree, viewport));
            *self.skipped_boxes.borrow_mut() = Some((number, laid.clone()));
            laid
        });
        laid.movers.place(self.scroll.get(), &mut self.offsets.borrow_mut());
        Some(laid)
    }

    /// The boxes to measure something in, even if it does not show.
    pub(crate) fn laid_for(&self, node: NodeId) -> Rc<Laid> {
        self.laid_unseen(node, false).unwrap_or_else(|| self.laid())
    }

    /// The same to scroll an element, or the page, which is about what is in it.
    fn laid_to_scroll(&self, node: Option<NodeId>) -> Rc<Laid> {
        node.and_then(|node| self.laid_unseen(node, true)).unwrap_or_else(|| self.ranged())
    }

    /// How much memory the pictures take, here and in documents inside.
    pub fn picture_bytes(&self) -> usize {
        let inside: usize = self.children().iter().map(|child| child.picture_bytes()).sum();
        inside + self.images.borrow().bytes()
    }

    /// Puts the boxes away while the page has others for a moment.
    pub fn put_away(&self) -> Option<Aside> {
        self.update_styles();
        let laid = self.laid.take()?;
        // These boxes, not the others, have an older style.
        let stale = self.turning.borrow_mut().take_stale();
        self.pending.borrow_mut().add_turned(&self.document.borrow(), stale);
        let everything = Pending { all: true, moves: true, ..Pending::default() };
        Some(Aside {
            basis: self.basis.get()?,
            styles: self.styles.borrow().map().clone(),
            boxes: self.boxes.take(),
            pending: self.pending.replace(everything),
            seen_images: self.seen_images.get(),
            shown_images: self.shown_images.get(),
            frame: self.frame.take(),
            laid,
        })
    }

    /// Takes the boxes back that were put away, unless something changed.
    pub fn take_back(&self, aside: Aside) {
        self.update_styles();
        // What animations did shows in the styles.
        let is_same =
            self.basis.get().is_some_and(|now| Basis { motion: aside.basis.motion, ..now } == aside.basis);
        self.confirmed.take();
        if !is_same || !self.styles.borrow_mut().go_back(aside.styles) {
            return;
        }
        *self.boxes.borrow_mut() = aside.boxes;
        *self.pending.borrow_mut() = aside.pending;
        self.pending.borrow_mut().moves |= is_checking();
        self.seen_images.set(aside.seen_images);
        self.shown_images.set(aside.shown_images);
        *self.frame.borrow_mut() = aside.frame;
        // Others were painted in the meantime.
        self.touched.borrow_mut().all = true;
        aside.laid.movers.place(self.scroll.get(), &mut self.offsets.borrow_mut());
        *self.laid.borrow_mut() = Some(aside.laid);
    }

    /// Forgets the boxes of this and of all documents inside, and how to draw
    /// them. Whoever asks for some of that gets it made from nothing.
    pub fn drop_boxes(&self) {
        self.frame.take();
        self.drawing.take();
        self.skipped_boxes.take();
        if self.laid.take().is_some() {
            self.boxes.take();
            self.instances.clear();
            let is_used = self.flow_pictures.take().is_used;
            self.flow_pictures.borrow_mut().is_used = is_used;
            self.pending.replace(Pending { all: true, moves: true, ..Pending::default() });
        }
        self.children().iter().for_each(|child| child.drop_boxes());
    }

    /// The boxes and how to draw them.
    pub fn frame(&self) -> Rc<Frame> {
        let (frame, is_new) = self.painted_frame();
        if is_new {
            self.note_painting(&frame);
        }
        // What moves in it may be somewhere else now, and boxes can also turn or fade
        // without being painted.
        if !self.tabs.is_hidden.get() && (self.look_at_pictures() || is_new) {
            let due = self.images.borrow().next_move();
            if let Some(due) = due {
                self.wake_at(due);
            }
        }
        frame
    }

    /// The same, and whether something was painted for it.
    fn painted_frame(&self) -> (Rc<Frame>, bool) {
        let had_changes = self.styles.borrow().has_near_changes();
        self.look_near();
        if !had_changes && self.styles.borrow().has_near_changes() {
            // Scripts hear of it.
            self.wake_for_frame();
        }
        if !self.styles.borrow().has_near_changes() {
            self.stop_seeking();
        }
        let mut laid = self.lay_out(true);
        // Other pages do this in their frames, when observers would hear of a
        // size. Documents inside of others only exist where there are scripts.
        if self.around.is_none() && !self.has_scripts.get() {
            self.remember_sizes();
        }
        self.remembered.borrow_mut().values_mut().for_each(Known::show);
        let (focused, animated) = {
            let document = self.document.borrow();
            (document.interaction().focused, document.animation_version())
        };
        let (moves, images) = (self.images.borrow().moves, self.shown_images.get());
        let shown = self.shown_selection();
        // Highlight colors can change without any box.
        let marked = (shown.range.is_some() || shown.custom.is_some()).then(|| self.restyled.get());
        if let Some(frame) = &*self.frame.borrow()
            && Rc::ptr_eq(&frame.laid, &laid)
            && (frame.animated, frame.moves, frame.images) == (animated, moves, images)
            && (frame.focused, frame.decks) == (focused, self.decks_version.get())
            && frame.search == *self.search.borrow()
            && (frame.selected == shown && frame.marked == marked)
        {
            return (frame.clone(), false);
        }
        // A new one can have the memory of this.
        let mut last = self.frame.take();
        if last.as_ref().is_some_and(|old| {
            Rc::ptr_eq(&old.laid, &laid)
                && (old.moves, old.images, old.focused) == (moves, images, focused)
                && old.search == *self.search.borrow()
                && (old.selected == shown && old.marked == marked)
        }) && let Some(old) = last.take()
            && let Some(frame) = self.redrawn(old)
        {
            *self.frame.borrow_mut() = Some(frame.clone());
            return (frame, true);
        }
        if !self.turning.borrow().stale.is_empty() {
            laid = self.settled();
        }
        self.turning.borrow_mut().tidy();
        self.web_fonts.borrow().activate();
        // Pictures that move have the page painted often, but the words in it are
        // where they were.
        let turns = self.turning.borrow().count;
        let same = last.as_ref().filter(|old| Rc::ptr_eq(&old.laid, &laid) && old.turns == turns);
        let asks = self.styles.borrow().container_asks();
        let mut selected = same
            .filter(|old| old.selected == shown && old.marked == marked)
            .and_then(|old| old.marks.clone());
        if selected.is_none() {
            #[cfg(test)]
            tests::READ.set(tests::READ.get() + u64::from(shown != Shown::default()));
            let mut new = (shown != Shown::default()).then(|| self.selected(&laid, shown));
            if let Some(article) = self.article.borrow().as_ref() {
                let _ = article.paint(self, &laid, new.get_or_insert_with(Default::default));
            }
            let highlights = new.as_mut().map(|new| std::mem::take(&mut new.highlights));
            self.highlights.replace(highlights.filter(|all| !all.is_empty()).map(Rc::new));
            selected = new.map(Rc::new);
        }
        if self.styles.borrow().container_asks() != asks {
            // Highlights only get their styles here, and nothing knew the size
            // of their containers yet. Each one is new only once.
            return self.painted_frame();
        }
        // This can lay out the document around this one.
        let viewport = self.current_viewport();
        let turning = self.turning.borrow();
        self.images.borrow_mut().forget_shown();
        let loaded = (self.images.borrow().generation, self.scale.get());
        let document = &*self.document.borrow();
        let search = self.search.borrow().clone();
        let finds = match same.filter(|old| old.search == search) {
            Some(old) => old.finds.clone(),
            None => {
                let find = |search| self.find_in(&laid.tree, &laid.movers, search);
                search.as_ref().and_then(find).map(Rc::new)
            }
        };
        let decks = self.decks.borrow();
        let mut touched = self.touched.borrow_mut();
        touched.follow(self.url.borrow().as_ref().and_then(|url| url.as_str().split('#').next()));
        let painting = self.with_scene(document, |scene, find| {
            let source = paint::Source {
                decks: &decks,
                tree: &laid.tree,
                movers: &laid.movers,
                finds: finds.as_deref(),
                selected: selected.as_deref(),
                turning: Some(&turning),
                paper: None,
                loaded,
                old: last.as_deref().map(|old| &old.painting),
                touched: Some(&touched),
            };
            let paint = |source| paint::paint(document, source, viewport, find, &self.fonts, scene);
            let painting = measure(Stage::Paint, || paint(source));
            if is_checking() && source.old.is_some() {
                let fresh = paint(paint::Source { old: None, ..source });
                assert!(painting.is_like(&fresh), "what was kept of a painting is out of date");
            }
            painting
        });
        touched.clear();
        drop(touched);
        // Hidden drawings that rest go on once others show them, which only this
        // painting knows. They are looked at in the next frame.
        let is_like = |old: &Rc<Frame>| old.painting.referred == painting.referred;
        if document.has_animations() && !last.as_ref().is_some_and(is_like) {
            self.wake_for_frame();
        }
        self.start_fonts();
        let frame = Rc::new(Frame {
            laid,
            animated,
            moves,
            images,
            focused,
            decks: self.decks_version.get(),
            search,
            finds,
            selected: shown,
            marks: selected,
            turns,
            marked,
            painting,
        });
        *self.frame.borrow_mut() = Some(frame.clone());
        (frame, true)
    }

    /// Remembers when there was something to see for the first time. This only
    /// looks at the frame, as nothing may change what was just painted.
    fn note_painting(&self, frame: &Frame) {
        #[cfg(test)]
        tests::PAINTED.set(tests::PAINTED.get() + 1);
        let (known, now) = (self.painted.get(), Some(Instant::now()));
        self.last_painted.set((now, self.last_painted.get().1 + 1));
        if known[1].is_some() {
            return;
        }
        let mut seen = frame.painting.seen();
        if seen == Seen::Something && self.shows_drawing(&frame.laid) {
            seen = Seen::Content;
        }
        let first = known[0].or(now.filter(|_| seen >= Seen::Something));
        let next = [first, now.filter(|_| seen == Seen::Content)];
        if next != known {
            self.painted.set(next);
            // Scripts hear of it.
            self.wants_frame.set(true);
            self.signal.wake();
        }
    }

    /// Where something is that is searched for.
    fn find_in(&self, tree: &LayoutTree, movers: &Tree, search: &Search) -> Option<Finds> {
        #[cfg(test)]
        tests::READ.set(tests::READ.get() + 1);
        let (document, styles) = (self.document.borrow(), self.styles.borrow());
        let root = tree.root.as_ref()?;
        let place = find::Place { document: &document, styles: styles.map(), root, movers };
        Some(find::find(&place, &self.fonts, search))
    }

    /// The text of a find that has to be revealed before the user can see it.
    pub fn hidden_find(&self, index: usize) -> Option<NodeId> {
        let frame = self.frame();
        let finds = frame.finds.as_ref()?;
        finds.hidden.get(&index).copied()
    }

    /// Where the selection starts and ends, even if nothing is in it.
    pub fn selected_range(&self) -> Option<Selection> {
        self.selection.borrow().as_ref().map(|range| (range.start.get(), range.end.get()))
    }

    /// Where the selection starts and ends, if anything is selected.
    pub fn selection(&self) -> Option<Selection> {
        let selection = self.selection.borrow();
        let (start, end) = selection.as_ref().map(|range| (range.start.get(), range.end.get()))?;
        (start != end).then_some((start, end))
    }

    /// Where the caret is in something that the user can edit, if it is there.
    fn caret(&self) -> Option<Point> {
        let point = {
            let selection = self.selection.borrow();
            let range = selection.as_ref()?;
            (range.start.get() == range.end.get()).then(|| range.start.get())?
        };
        let document = self.document.borrow();
        let Some(host) = spook_bindings::editing_host(&document, point.0) else {
            let focused = document.interaction().focused.and_then(|focused| document.element(focused));
            let is_free = self.has_caret.get() && !focused.is_some_and(|field| field.is_text_control());
            return is_free.then_some(point);
        };
        let is_in_use = document.interaction().focused.is_none_or(|focused| {
            document.is_inclusive_descendant(host, focused)
                || document.is_inclusive_descendant(focused, host)
                    && !document.element(focused).is_some_and(|element| element.is_text_control())
        });
        is_in_use.then_some(point)
    }

    fn highlight_stamp(&self) -> Option<u64> {
        self.custom_highlights.borrow().as_ref()?.stamp()
    }

    fn shown_selection(&self) -> Shown {
        let composing = self.composing.borrow();
        let composing = composing.as_ref().map(|range| (range.start.get(), range.end.get()));
        let stamp = self.highlight_stamp();
        let custom = (stamp.is_some() || self.article.borrow().is_some()).then(|| {
            // Static ranges can become invalid even if the layout survives.
            // A change of selector can also affect only highlight rules. Where
            // the mouse is does not matter by itself.
            let mut hash = DefaultHasher::new();
            (stamp, self.document.borrow().version(), self.rematched.get()).hash(&mut hash);
            (self.sheets.borrow().generation, self.container_changes.get()).hash(&mut hash);
            hash.finish()
        });
        Shown { range: self.selection(), caret: self.caret(), composing, custom }
    }

    /// Where the caret is in the text control with the focus, or the end of what
    /// is selected there, as `[x, y, width, height]` in the window of the page.
    pub fn caret_area(self: &Rc<Self>) -> Option<[f32; 4]> {
        let node = self.document.borrow().interaction().focused?;
        let view = self.view_of(node);
        let laid = view.laid();
        if let Some(caret) = view.caret() {
            let (rect, corner) = (view.text_rect(&laid, caret)?.0, view.corner());
            let [x, y, height] = [rect.x, rect.y, rect.height].map(|side| side as f32);
            return Some([x + corner[0], y + corner[1], 1.0, height]);
        }
        let editing = {
            let document = view.document.borrow();
            crate::controls::editing(&document, laid.tree.root.as_ref()?, &view.fonts)?
        };
        let [x, y, width, height] =
            editing.caret.or_else(|| editing.selection.last().map(|[x, y, w, h]| [x + w, *y, 1.0, *h]))?;
        let own = *view.boxes(node).first()?;
        let corner = view.corner();
        let left = own.x as f32 + corner[0] + x - editing.shift[0];
        let top = own.y as f32 + corner[1] + y - editing.shift[1];
        Some([left, top, width, height])
    }

    /// The selected text of this document or one inside of it.
    pub fn copied_text(&self) -> Option<String> {
        let own = self.selection().map(|(start, end)| self.text_between(start, end));
        let inside = || self.children().iter().find_map(|child| child.copied_text());
        own.filter(|text| !text.is_empty()).or_else(inside)
    }

    pub fn search(&self) -> Option<Search> {
        self.search.borrow().clone()
    }

    pub fn set_search(&self, search: Option<Search>) {
        if self.search.replace(search.clone()) != search {
            self.scrolls.set(self.scrolls.get() + 1);
        }
    }

    /// How many times this document has what is searched for.
    pub fn count_finds(&self) -> usize {
        self.frame().finds.as_ref().map_or(0, |finds| finds.places.len())
    }

    /// The first find that is not above the window.
    pub fn first_find(&self) -> Option<usize> {
        let frame = self.frame();
        let places = &frame.finds.as_ref()?.places;
        places.iter().position(|place| frame.laid.on_window(place, self.scroll.get()).y >= 0.0)
    }

    /// Search just this document without changing the user's find session.
    pub fn show_text(&self, search: &Search) -> Sight {
        let frame = self.frame();
        let found = self.find_in(&frame.laid.tree, &frame.laid.movers, search).unwrap_or_default();
        let Some(place) = found.places.first() else { return Sight::Missing };
        if let Some(node) = found.hidden.get(&0) {
            return Sight::Hidden(*node);
        }
        if found.holders.first().copied().flatten().is_some_and(|holder| self.bring_near(holder)) {
            // Now nothing around it is in the way of the next look.
            return self.show_text(search);
        }
        if let Some(article) = Article::capture(&self.document.borrow(), &frame.laid, &found) {
            self.article.replace(Some(article));
            self.frame.take();
            self.surface_changed();
        }
        let rect = || frame.laid.on_window(place, self.scroll.get());
        let placement = Placement::Physical([Alignment::Center; 2]);
        self.bring(place.link, None, &rect, Edges::all(0.0), placement, Behavior::Instant);
        Sight::Shown(found.first)
    }

    pub fn clear_article(&self) {
        if self.article.take().is_some() {
            self.frame.take();
            self.surface_changed();
        }
    }

    /// Scrolls until a find is seen, in all documents around this one too.
    pub fn show_find(&self, index: usize) {
        let mut frame = self.frame();
        let holder = frame.finds.as_ref().and_then(|finds| finds.holders.get(index).copied().flatten());
        if holder.is_some_and(|holder| self.bring_near(holder)) {
            frame = self.frame();
        }
        let Some(place) = frame.finds.as_ref().and_then(|finds| finds.places.get(index)) else { return };
        let rect = || frame.laid.on_window(place, self.scroll.get());
        // In the middle, unless it is seen already.
        let space = 40.0;
        let is_seen = {
            let Viewport { width, height, .. } = self.current_viewport();
            let Rect { x, y, width: wide, height: high } = rect();
            y >= space && y + high <= f64::from(height) - space && x >= 0.0 && x + wide <= f64::from(width)
        };
        let down = if is_seen { Alignment::Nearest } else { Alignment::Center };
        let place_on_screen = Placement::Physical([Alignment::Nearest, down]);
        self.bring(place.link, None, &rect, Edges::all(0.0), place_on_screen, Behavior::Instant);
        if let Some((around, container)) = &self.around
            && let Some(around) = around.upgrade()
        {
            around.scroll_into_view(*container, [Alignment::Nearest; 2], Behavior::Instant);
        }
    }

    /// Calls `run` with what SVG elements need to know, and with a way to find
    /// pictures.
    pub fn with_scene<T>(&self, document: &Document, run: impl FnOnce(&Scene, paint::Pictures) -> T) -> T {
        self.with_styles(document, None, run)
    }

    /// `detached` are the styles of elements outside of the page.
    pub fn with_styles<T>(
        &self,
        document: &Document,
        detached: Option<&StyleMap>,
        run: impl FnOnce(&Scene, paint::Pictures) -> T,
    ) -> T {
        self.with_pictures(document, detached, true, run)
    }

    /// Only finds pictures that something else asked for, unless it `may_load`.
    pub fn with_pictures<T>(
        &self,
        document: &Document,
        detached: Option<&StyleMap>,
        may_load: bool,
        run: impl FnOnce(&Scene, paint::Pictures) -> T,
    ) -> T {
        let base = loader::base(document, self.root, self.url.borrow().as_ref(), self.encoding.get());
        let mut images = self.images.borrow_mut();
        let pictures = Pictures::new(document, &mut images, |images, picture, element| {
            let (address, is_shared, is_document) = match picture {
                Picture::Address(address) | Picture::Unturned(address) => (address, false, false),
                Picture::Shared(address, _) => (address, true, false),
                Picture::Document(address, _) => (address, true, true),
                Picture::Element(_) => return None,
            };
            let own = element.and_then(|(_, element)| loader::picture_base(element));
            let base = own.as_ref().or(base.as_ref());
            let choice = match element {
                Some((node, element)) if responsive::has_choice(document, node, element) => {
                    Some(match may_load {
                        true => self.choice(document, base, node, images)?,
                        false => self.choices.borrow().known(node)?,
                    })
                }
                _ => None,
            };
            let address = choice.as_ref().map_or(address, |choice| &choice.address);
            let (plain, ..) = link::split(address);
            if plain.is_empty() && element.is_none() {
                return None;
            }
            let url = match element.is_some() || matches!(picture, Picture::Document(_, true)) {
                true => loader::resolve_in(self.encoding.get(), base, plain)?,
                false => loader::resolve(base, plain)?,
            };
            let mut source = match (element, &choice) {
                (Some((_, element)), Some(choice)) => PictureSource::chosen(element, url, choice),
                (Some((_, element)), None) => PictureSource::of(element, url),
                (None, _) => url.into(),
            };
            if is_shared {
                source.cors = Some(Credentials::SameOrigin);
            }
            if element.is_none() {
                let asked = link::modifiers(address);
                source.cors = asked.cross_origin.as_deref().map(spook_bindings::credentials).or(source.cors);
                source.referrer_policy = asked
                    .referrer_policy
                    .and_then(|name| ReferrerPolicy::from_name(&name))
                    .unwrap_or_default();
                source.integrity = (*asked.integrity).to_owned();
            }
            source.is_document = is_document;
            let density = match &choice {
                Some(choice) => choice.density as f32,
                None if element.is_none() => link::density(address),
                None => 1.0,
            };
            // In styles that is only about pictures made of pixels:
            // <https://drafts.csswg.org/css-images-4/#image-set-notation>
            let is_exact = |image: &Image| element.is_none() && matches!(image, Image::Vector(_));
            let dense = |image: Image| match density {
                1.0 => image,
                _ if is_exact(&image) => image,
                density => Image::Dense(image.into(), density),
            };
            // Scripts ask for it once the user is near.
            let is_lazy = element.is_some_and(|(_, element)| responsive::is_lazy(element));
            let status = if is_lazy || !may_load { images.known(&source) } else { Some(images.get(&source)) };
            let status = status.unwrap_or(Status::Loading);
            let image = match status {
                // How it is turned is not for sites to know that may not see it.
                Status::Loaded(image @ Image::Bitmap(_), true)
                    if matches!(picture, Picture::Unturned(_) | Picture::Shared(_, false))
                        || element.is_some_and(|(node, _)| {
                            let styles = self.styles.borrow();
                            let style = detached.unwrap_or(styles.map()).get(&node);
                            style.is_some_and(|style| !style.turns_pictures())
                        }) =>
                {
                    Some(image.unturned())
                }
                Status::Loaded(image, _) if is_document || !matches!(image, Image::Vector(_)) => Some(image),
                Status::Loaded(image, _) => {
                    let Some((node, _)) = element else {
                        return Some(dense(images.vary(image, &link::passed(address))));
                    };
                    let styles = self.styles.borrow();
                    let style = detached.unwrap_or(styles.map()).get(&node).map(|style| &**style);
                    let own = style.and_then(|style| {
                        Some(link::resolve(style.link_parameters.as_deref()?, Some(style)))
                    });
                    let fragment = address.split_once('#').map_or("", |(_, fragment)| fragment);
                    let passed = [own.unwrap_or_default(), link::of_fragment(fragment, style)].concat();
                    Some(images.vary(image, &passed))
                }
                Status::Loading if element.is_some_and(|(_, element)| element.is_html("img")) => {
                    Some(Image::Awaited(images.partial_size(&source).unwrap_or_default()))
                }
                _ => None,
            };
            image.map(dense)
        });
        let (surfaces, films) = (self.surfaces.borrow(), self.films.borrow());
        let find = |picture: Picture| match picture {
            Picture::Element(node) if surfaces.contains_key(&node) => {
                surfaces.get(&node)?.upgrade().map(Image::Surface)
            }
            Picture::Element(node) if films.contains_key(&node) => {
                films.get(&node).map(|(screen, size)| Image::Film(screen.clone(), *size))
            }
            picture => pictures.get(picture),
        };
        let (styles, url) = (self.styles.borrow(), self.url.borrow());
        let host = Surroundings {
            document,
            styles: &styles,
            instances: &self.instances,
            fonts: &self.fonts,
            pictures: &find,
            kind: Kind::Page,
            highlights: self.highlights.borrow().clone(),
            address: url.as_ref().and_then(|url| url.as_str().split('#').next()),
            fragment: url.as_ref().and_then(|url| url.fragment()),
        };
        run(&Scene::new(document, detached.unwrap_or(styles.map()), &self.fonts, &host), &find)
    }

    fn screen(&self) -> Screen {
        Screen { viewport: self.current_viewport(), scale: self.scale.get() }
    }

    /// See [`Embedder::picture_choice`].
    fn choice(
        &self,
        document: &Document,
        base: Option<&Url>,
        node: NodeId,
        images: &mut Images,
    ) -> Option<PictureChoice> {
        let own = document.element(node).and_then(loader::picture_base);
        let base = own.as_ref().or(base);
        let source = |choice: &PictureChoice| {
            let url = loader::resolve_in(self.encoding.get(), base, link::split(&choice.address).0)?;
            Some(PictureSource::chosen(document.element(node)?, url, choice))
        };
        self.choices.borrow_mut().of(document, node, self.screen(), images, source)
    }

    /// Has the user point somewhere at some time, or ends that. What is there
    /// is what showed then.
    pub fn see(&self, seen: Option<(Instant, [f32; 2])>) {
        self.seen.set(seen);
        let Some((at, [x, y])) = seen else {
            return self.children().iter().for_each(|child| child.see(None));
        };
        if let Some((child, point)) = self.child_at(x, y) {
            child.see(Some((at, point)));
        }
    }

    /// The topmost element at a point of the viewport. This can be a part of an
    /// image, which has no box.
    pub fn hit(&self, x: f32, y: f32) -> Option<NodeId> {
        let (node, point) = self.hit_in(x, y)?;
        self.area_at(node, point).or(Some(node))
    }

    /// The topmost element at a point of the viewport that has a box there.
    pub fn hit_box(&self, x: f32, y: f32) -> Option<NodeId> {
        self.hit_in(x, y).map(|(node, _)| node)
    }

    /// The `<area>` at a point in the box of an image.
    fn area_at(&self, image: NodeId, [x, y]: [f32; 2]) -> Option<NodeId> {
        self.document.borrow().map_of(image)?;
        let place = self.laid().place(&self.document.borrow(), image)?;
        let style = self.styles.borrow().map().get(&image).cloned()?;
        let ([left, top], size) = content_box(&place, &style);
        let zoom = f64::from(style.whole_zoom());
        let point = [x - left, y - top].map(|length| f64::from(length) / zoom);
        let size = size.map(|length| f64::from(length) / zoom);
        let document = self.document.borrow();
        document.area_at(image, point, size).filter(|area| !document.is_inert(*area))
    }

    /// The same, and where the point is in that box, before any transforms.
    fn hit_in(&self, x: f32, y: f32) -> Option<(NodeId, [f32; 2])> {
        self.hit_detail(x, y).map(|(node, point, _)| (node, point))
    }

    pub(crate) fn hit_detail(&self, x: f32, y: f32) -> Option<Hit> {
        self.find_at(x, y, Some)
    }

    /// Everything at a point, from the top down. What is there with several
    /// boxes in a row, like those of its text, counts once for these.
    fn hit_all(&self, x: f32, y: f32) -> Vec<NodeId> {
        let all = RefCell::new(Vec::new());
        self.find_at(x, y, |(node, point, _)| {
            all.borrow_mut().push((node, point));
            None::<()>
        });
        let with_area = |(node, point)| self.area_at(node, point).into_iter().chain([node]);
        let mut all: Vec<_> = all.into_inner().into_iter().flat_map(with_area).collect();
        all.dedup();
        all
    }

    /// Goes through what is at a point, from the top down, until something is
    /// made of it.
    fn find_at<T>(&self, x: f32, y: f32, make: impl Fn(Hit) -> Option<T>) -> Option<T> {
        if let Some(root) = self.transition_hit([x, y]) {
            return make((root, [x, y], None));
        }
        let above = self.shown_above();
        let frame = self.frame();
        let document = self.document.borrow();
        let now = |_, shift: &Shift| shift.get();
        let seen = self.seen.get().filter(|(_, point)| *point == [x, y]);
        let turn = |live: &Live| {
            let then = seen.and_then(|(at, _)| self.playing.borrow().transform(live.id, at));
            then.unwrap_or_else(|| live.get().transform)
        };
        frame.painting.hits.find([x, y], self.scroll.get(), now, turn, |node, point, _, marker| {
            if document.is_inert(node)
                || marker.and_then(|hit| hit.host()).is_some_and(|host| document.is_inert(host))
            {
                return None;
            }
            if above.contains(&node)
                || !above.is_empty() && document.ancestors(node).any(|id| above.contains(&id))
            {
                return None;
            }
            if marker.is_some()
                || document.element(node).is_none_or(|e| e.name != "svg" || e.namespace != Namespace::Svg)
            {
                return make((node, point, marker));
            }
            let fragment = frame.laid.find(&document, node)?;
            if let FragmentContent::Replaced { area, .. } = &fragment.content {
                let area = [area.x, area.y, area.width, area.height];
                let made = Cell::new(None);
                let take = |inside: NodeId| {
                    let new = make((inside, point, marker));
                    let is_enough = new.is_some();
                    made.set(new);
                    is_enough
                };
                self.with_scene(&document, |scene, _| {
                    spook_svg::hit(scene, node, area, spook_svg::IDENTITY, point, &take)
                });
                if let Some(made) = made.into_inner() {
                    return Some(made);
                }
            }
            let is_hit = fragment.style.pointer_events != PointerEvents::None;
            if is_hit { make((node, point, marker)) } else { None }
        })
    }

    /// The controls at a point, and the point in the element that has them. Other
    /// ones with the mouse on them have none there.
    pub fn deck_at(&self, x: f32, y: f32) -> Option<(NodeId, Option<deck::Part>, [f32; 2])> {
        if self.decks.borrow().controls.is_empty() {
            return None;
        }
        let (node, [left, top]) = self.hit_in(x, y)?;
        let deck = self.decks.borrow().controls.get(&node).copied()?;
        let (size, zoom, [x, y]) = self.deck_size(node)?;
        let point = [left - x, top - y];
        Some((node, deck.part_at(size, zoom, point), point))
    }

    /// What using a part of controls does at a point.
    pub fn deck_act(&self, node: NodeId, part: deck::Part, point: [f32; 2]) -> Option<Act> {
        let deck = self.decks.borrow().controls.get(&node).copied()?;
        let (size, zoom, _) = self.deck_size(node)?;
        Some(deck.act(part, size, zoom, point))
    }

    /// The size of an element with controls, its zoom, and where its content is.
    fn deck_size(&self, node: NodeId) -> Option<([f32; 2], f32, [f32; 2])> {
        let frame = self.frame();
        let fragment = frame.laid.find(&self.document.borrow(), node)?;
        let FragmentContent::Replaced { area, .. } = &fragment.content else { return None };
        Some(([area.width, area.height], fragment.style.scale, [area.x, area.y]))
    }

    /// Notes that the mouse is over an element with controls, so that they show.
    pub fn use_deck(&self, node: NodeId) {
        if let Some(deck) = self.decks.borrow_mut().controls.get_mut(&node) {
            deck.used = Some(Instant::now());
        }
    }

    /// The place in the text of a control under a point of the viewport.
    pub fn text_offset(&self, node: NodeId, x: f32, y: f32) -> Option<u32> {
        let frame = self.frame();
        let rect = self.boxes(node).first().copied()?;
        let document = self.document.borrow();
        let fragment = frame.laid.find(&document, node)?;
        let point = [x - rect.x as f32, y - rect.y as f32];
        controls::offset_at(&document, fragment, &self.fonts(), point)
    }

    /// A drag keeps using the original field's viewport even outside it.
    pub fn drag_offset(&self, node: NodeId, point: [f32; 2]) -> Option<u32> {
        let [x, y] = self.local_point(point)?;
        self.text_offset(node, x, y)
    }

    fn local_point(&self, point: [f32; 2]) -> Option<[f32; 2]> {
        let Some((parent, frame)) = &self.around else { return Some(point) };
        let parent = parent.upgrade()?;
        let [x, y] = parent.local_point(point)?;
        let [left, top, ..] = parent.content_area(*frame)?;
        let zoom = parent.zoom_of(*frame);
        Some([(x - left) / zoom, (y - top) / zoom])
    }

    /// What the mouse pointer should look like over a point.
    pub fn cursor(&self, x: f32, y: f32) -> MouseCursor {
        if let Some((node, _, Some(crate::hits::MarkerHit::Corner))) = self.hit_detail(x, y)
            && let Some(style) = self.style_of(node)
        {
            return resizing::cursor(&style);
        }
        let Some(node) = self.hit(x, y) else { return MouseCursor::Default };
        let cursor = self.style_of(node).map_or(MouseCursor::Auto, |style| style.cursor);
        let is_text = cursor == MouseCursor::Auto && self.is_over_text(node, [x, y]);
        let document = self.document.borrow();
        let is_link = || {
            std::iter::once(node)
                .chain(document.ancestors(node))
                .any(|n| document.element(n).is_some_and(leads_somewhere))
        };
        match cursor {
            MouseCursor::Auto if is_link() => MouseCursor::Pointer,
            MouseCursor::Auto if is_text => MouseCursor::Text,
            MouseCursor::Auto => MouseCursor::Default,
            cursor => cursor,
        }
    }

    // Scrolling. `None` stands for the page, and nodes for their boxes.

    /// How far the page is scrolled.
    pub fn page_scroll(&self) -> [f32; 2] {
        self.scroll.get()
    }

    fn offset(&self, node: Option<NodeId>) -> [f32; 2] {
        match node {
            Some(node) => self.offsets.borrow().get(&node).copied().unwrap_or_default(),
            None => self.scroll.get(),
        }
    }

    /// Returns whether this moved the page.
    pub fn set_scroll(&self, to: [f32; 2]) -> bool {
        self.scroll_target(None, to, false)
    }

    /// Scrolls something as far as it goes, and returns whether it moved.
    pub fn scroll_target(&self, node: Option<NodeId>, to: [f32; 2], by_user: bool) -> bool {
        if node.is_none() || by_user {
            self.fragment_pending.set(false);
        }
        if node.is_none() {
            self.viewport_requests.set(self.viewport_requests.get().wrapping_add(1));
        }
        // This is where it stays.
        self.glides.borrow_mut().retain(|glide| glide.node != node);
        self.put_at(node, to, by_user)
    }

    /// Scrolls something, if it should take a moment then not at once. Returns
    /// whether it has to go anywhere.
    fn scroll_with(&self, node: Option<NodeId>, scrolling: Scrolling) -> bool {
        let Scrolling { to, behavior, is_relative } = scrolling;
        let to = to.map(|along| along as f32);
        let to = self.aim(node, Aim { from: self.offset(node), to, is_directed: is_relative });
        let moves = self.scroll_to_place(node, to, behavior);
        let mut glides = self.glides.borrow_mut();
        if let Some(glide) = glides.iter_mut().find(|glide| glide.node == node) {
            glide.is_fixed = !is_relative && glide.seeks.is_none();
        }
        moves
    }

    /// The destination already accounts for snapping.
    fn scroll_to_place(&self, node: Option<NodeId>, to: [f32; 2], behavior: Behavior) -> bool {
        let is_smooth = match behavior {
            Behavior::Auto => {
                let laid = self.laid();
                let style = match node {
                    Some(node) => self.style_of(node),
                    None => laid.tree.root.as_ref().map(|root| root.style.clone()),
                };
                style.is_some_and(|style| style.scroll.is_smooth)
            }
            Behavior::Instant => false,
            Behavior::Smooth => true,
        };
        if is_smooth { self.glide_to(node, to) } else { self.scroll_target(node, to, false) }
    }

    /// Scrolls something bit by bit.
    fn glide_to(&self, node: Option<NodeId>, to: [f32; 2]) -> bool {
        if self.current_viewport().needs.less_motion {
            return self.scroll_target(node, to, false);
        }
        if node.is_none() {
            self.fragment_pending.set(false);
            self.viewport_requests.set(self.viewport_requests.get().wrapping_add(1));
        }
        let Some(range) = self.range_of(node) else { return false };
        let (from, to, now) = (self.offset(node), clamp(to, range), Instant::now());
        if let Some(node) = node {
            self.nested.borrow_mut().requested(node);
        }
        let mut glides = self.glides.borrow_mut();
        let seeks = self.seeking.get();
        match glides.iter_mut().find(|glide| glide.node == node) {
            Some(glide) => {
                (glide.seeks, glide.is_fixed) = (seeks, false);
                if glide.to == to {
                    return true;
                }
                glide.turn(to, now);
            }
            None if from == to => return false,
            None => {
                let mut glide = Glide::new(node, from, to, now);
                glide.seeks = seeks;
                glides.push(glide);
            }
        }
        self.marker_stamp.set(None);
        self.wake_at(now);
        self.signal.wake();
        true
    }

    /// Has everyone hear that something scrolled.
    fn note_scroll(&self, node: Option<NodeId>) {
        self.scrolls.set(self.scrolls.get() + 1);
        self.stayed.borrow_mut().retain(|stayed| stayed.node != node);
        for list in self.scrolled.borrow_mut().iter_mut().filter(|list| !list.contains(&node)) {
            list.push(node);
        }
        self.signal.wake();
    }

    /// Scrolls along with what is seen if a new layout moves that. Elements in
    /// `strayed` left the flow or came into it.
    fn stay(&self, new: &Laid, strayed: &[NodeId]) {
        let old = self.laid.borrow();
        let Some(old) = old.as_ref().filter(|old| !old.is_print) else { return };
        let document = self.document.borrow();
        let styles = self.styles.borrow();
        let style_of = |node: NodeId| styles.map().get(&node).cloned();
        let is_resized = old.movers.window() != new.movers.window();
        let mut targets = vec![(None, self.scroll.get())];
        targets.extend(self.offsets.borrow().iter().map(|(node, offset)| (Some(*node), *offset)));
        for (node, offset) in targets.into_iter().filter(|(_, offset)| *offset != [0.0; 2]) {
            let (range, snaps) = match node.map(|node| new.movers.of_node(node)) {
                Some(Some((_, scroller))) => (scroller.range, &scroller.snaps),
                Some(None) => continue,
                None => (new.movers.range, &new.movers.snaps),
            };
            // Re-snapping owns these offsets. Avoid looking up an anchor in
            // either layout when its adjustment would be discarded.
            if snaps.is_some() {
                continue;
            }
            // Pages do that to what they place themselves once it is scrolled.
            let is_inside =
                |id: &NodeId| node.is_none_or(|node| document.flat_ancestors(*id).any(|id| id == node));
            if !is_resized && strayed.iter().any(is_inside) {
                continue;
            }
            // Only what is still where the last size of the window left it.
            let read = self.read.borrow_mut().remove(&node).filter(|(_, at)| *at == offset);
            let read = read.map(|(line, _)| line);
            let Some((by, line)) = anchor::moved([old, new], &document, node, offset, read, &style_of) else {
                continue;
            };
            let is_same = by == [0.0; 2];
            let to = if is_same { offset } else { clamp([offset[0] + by[0], offset[1] + by[1]], range) };
            self.read.borrow_mut().extend(line.or(read).map(|line| (node, (line, to))));
            if to == offset {
                continue;
            }
            match node {
                Some(node) => _ = self.offsets.borrow_mut().insert(node, to),
                None => self.scroll.set(to),
            }
            let glides = &mut *self.glides.borrow_mut();
            glides.iter_mut().filter(|glide| glide.node == node).for_each(|glide| glide.shift(by));
            let known = self.stayed.borrow().iter().find(|stayed| stayed.node == node).copied();
            let is_known = self.scrolled.borrow().each_ref().map(|list| list.contains(&node));
            let stayed =
                known.or((!is_known[0]).then_some(Stayed { node, from: offset, is_resting: is_known[1] }));
            self.note_scroll(node);
            self.stayed.borrow_mut().extend(stayed);
        }
    }

    fn snap_rank(document: &Document) -> impl Fn(NodeId) -> u8 + '_ {
        let (focused, targets) = (document.interaction().focused, document.targets().collect::<Vec<_>>());
        let holds = move |node: NodeId, inner: Option<NodeId>| {
            inner.is_some_and(|inner| document.is_inclusive_descendant(inner, node))
        };
        // What the user is at matters more than other things in the same place.
        move |node: NodeId| match () {
            () if holds(node, focused) => 2,
            () if targets.iter().any(|target| holds(node, Some(*target))) => 1,
            () => 0,
        }
    }

    fn holds(document: &Document) -> impl Fn(NodeId, NodeId) -> bool + '_ {
        move |outer, inner| document.is_inclusive_descendant(inner, outer)
    }

    /// Whether something that was laid out before scrolls smoothly by itself.
    fn is_smooth(&self, node: Option<NodeId>) -> bool {
        let old = self.laid.borrow();
        let Some(old) = old.as_ref().filter(|_| !self.current_viewport().needs.less_motion) else {
            return false;
        };
        match node {
            Some(node) if old.movers.of_node(node).is_none() => false,
            Some(node) => self.styles.borrow().map().get(&node).is_some_and(|style| style.scroll.is_smooth),
            None => old.tree.root.as_ref().is_some_and(|root| root.style.scroll.is_smooth),
        }
    }

    /// Has everything that scrolls stay with what it snapped to in the layout
    /// before: <https://drafts.csswg.org/css-scroll-snap-1/#re-snap>
    fn snap_again(&self, movers: &Tree) {
        let old = self.laid.borrow();
        let document = self.document.borrow();
        let (rank, holds) = (Self::snap_rank(&document), Self::holds(&document));
        let order = Order { rank: &rank, holds: &holds };
        let mut events = self.snap_events.borrow_mut();
        events.clear_missing(movers);
        let is_known = events.mark(document.interaction().focused, document.targets().collect());
        let mut again = |snaps: &Snaps, before: Option<&Snaps>, at, range, node: Option<NodeId>| {
            let chosen = if is_known { events.chosen(node) } else { [None; 2] };
            let Again { to, kept } = snaps.again(before, at, range, &order, chosen);
            // It stays with a box at once, but goes to another one as pages ask.
            let is_smooth = to != at && kept == [None; 2] && at == clamp(at, range) && self.is_smooth(node);
            events.update(node, snaps.targets(to, &order, kept), !is_smooth);
            if is_smooth {
                let now = Instant::now();
                self.glides.borrow_mut().push(Glide::new(node, at, to, now));
                self.wake_at(now);
                self.signal.wake();
                return at;
            }
            if to != at {
                self.note_scroll(node);
            }
            to
        };
        if let Some(snaps) = &movers.snaps {
            let before = old.as_ref().and_then(|old| old.movers.snaps.as_ref());
            self.scroll.set(again(snaps, before, self.scroll.get(), movers.range, None));
        }
        for mover in &movers.movers {
            let Some(scroller) = mover.scroller() else { continue };
            let (Some(node), Some(snaps)) = (mover.node, &scroller.snaps) else { continue };
            let before = old.as_ref().and_then(|old| old.movers.of_node(node)?.1.snaps.as_ref());
            let at = self.offset(Some(node));
            let to = again(snaps, before, at, scroller.range, Some(node));
            if to != at {
                self.offsets.borrow_mut().insert(node, to);
            }
        }
        if events.has_pending() {
            self.signal.wake();
        }
    }

    /// Where something will be once it rests.
    fn destination(&self, node: Option<NodeId>) -> [f32; 2] {
        let glides = self.glides.borrow();
        glides.iter().find(|glide| glide.node == node).map_or_else(|| self.offset(node), |glide| glide.to)
    }

    /// Moves everything that scrolls by itself, here and further inside.
    pub fn glide(&self) {
        self.children().iter().for_each(|child| child.glide());
        if self.glides.borrow().is_empty() {
            return;
        }
        self.follow_sought();
        let (now, scale) = (Instant::now(), self.scale.get());
        let places: Vec<_> =
            self.glides.borrow().iter().map(|glide| (glide.node, glide.place(now, scale))).collect();
        for (node, (place, is_there)) in places {
            self.put_at(node, place, false);
            // Boxes can go away, or stop to scroll.
            if is_there || self.range_of(node).is_none() {
                self.glides.borrow_mut().retain(|glide| glide.node != node);
                // Everything may be elsewhere by now.
                let at = self.offset(node);
                self.put_at(node, self.aim(node, Aim { from: at, to: at, is_directed: false }), false);
            }
        }
        // At the end, scripts still have to hear about it.
        self.wake_at(now + STEP);
    }

    /// Turns what glides to an element if a new layout has that elsewhere, as when
    /// boxes on the way get their real size.
    fn follow_sought(&self) {
        let Some(seek) = self.seek.get() else { return };
        // Whoever scrolls one of the boxes elsewhere ends this.
        if self.glides_to(seek.node) != seek.count {
            return self.seek.set(None);
        }
        if self.laid.borrow().as_ref().is_none_or(|laid| laid.number == seek.layout) {
            return;
        }
        // This is still the same request.
        let (requests, is_pending) = (self.viewport_requests.get(), self.fragment_pending.get());
        self.bring_into_view(seek.node, seek.placement, Behavior::Smooth, &[]);
        self.viewport_requests.set(requests);
        self.fragment_pending.set(is_pending);
    }

    /// How many boxes glide to bring an element into view.
    fn glides_to(&self, node: NodeId) -> usize {
        self.glides.borrow().iter().filter(|glide| glide.seeks == Some(node)).count()
    }

    fn range_of(&self, node: Option<NodeId>) -> Option<[[f32; 2]; 2]> {
        let laid = self.laid_to_scroll(node);
        match node {
            Some(node) => laid.movers.of_node(node).map(|(_, scroller)| scroller.range),
            None => Some(laid.movers.range),
        }
    }

    fn put_at(&self, node: Option<NodeId>, to: [f32; 2], by_user: bool) -> bool {
        if let Some(node) = node {
            self.nested.borrow_mut().requested(node);
        }
        // The wheel must not wait for a layout each time while things move.
        let laid =
            if by_user && !self.turning.borrow().rests() { self.laid() } else { self.laid_to_scroll(node) };
        let range = match node {
            Some(node) => laid.movers.of_node(node).map(|(_, scroller)| scroller.range),
            None => Some(laid.movers.range),
        };
        let Some(range) = range else { return false };
        let to = clamp(to, range);
        let from = self.offset(node);
        if from == to {
            return false;
        }
        if (from[0] == 0.0) != (to[0] == 0.0)
            && let Some(id) = node
            && self.document.borrow().element(id).is_some_and(|e| e.is_text_control())
        {
            self.frame.take();
        }
        for axis in (0..2).filter(|axis| from[*axis] != to[*axis]) {
            self.show_bar(node, axis, false);
        }
        match node {
            Some(node) => _ = self.offsets.borrow_mut().insert(node, to),
            None => self.scroll.set(to),
        }
        laid.movers.place(self.scroll.get(), &mut self.offsets.borrow_mut());
        self.note_scroll(node);
        let mut targets = self.gesture_targets.borrow_mut();
        if by_user {
            if !targets.contains(&node) {
                targets.push(node);
            }
            let rests_at = Instant::now() + REST;
            self.rests_at.set(Some(rests_at));
            self.wake_at(rests_at);
        } else if self.rests_at.get().is_some() {
            targets.retain(|target| *target != node);
            if targets.is_empty() {
                self.rests_at.set(None);
            }
        }
        true
    }

    /// Shows a scrollbar for a while.
    pub fn show_bar(&self, node: Option<NodeId>, axis: usize, is_wide: bool) {
        if !self.shows_bars.get() {
            return;
        }
        let mut bars = self.bars.borrow_mut();
        let known = bars.iter().position(|bar| (bar.node, bar.axis) == (node, axis));
        let was_wide = known.is_some_and(|known| bars.remove(known).is_wide);
        bars.push(Recent { node, axis, since: Instant::now(), is_wide: is_wide || was_wide });
        drop(bars);
        self.follow_bars();
    }

    /// Forgets bars that are gone, and wakes the page when others change.
    fn follow_bars(&self) {
        let now = Instant::now();
        self.bars.borrow_mut().retain(|bar| bar.changes_at(now).is_some());
        let next = self.bars.borrow().iter().filter_map(|bar| bar.changes_at(now)).min();
        if let Some(next) = next {
            self.wake_at(next);
        }
    }

    pub fn recent_bars(&self) -> Vec<Recent> {
        self.bars.borrow().clone()
    }

    /// Lays out what changed here and in the frames, as if it was drawn. Some things
    /// are only loaded then.
    pub fn prepare(&self) {
        self.frame();
        let shown = self.shown_children();
        shown.iter().filter(|(child, _)| !child.is_held()).for_each(|(child, _)| child.prepare());
    }

    /// Whether the document around this one shows nothing of it yet, as the
    /// styles in its head are still on their way. All of it would have to be laid
    /// out again, and transitions would start from how it looks without these.
    fn is_held(&self) -> bool {
        self.held.get().is_some_and(|until| Instant::now() < until) && self.has_pending_sheets()
    }

    /// The documents that show in this one, and where.
    pub fn shown_children(&self) -> Vec<(Rc<Self>, [f32; 4])> {
        let children = self.children.borrow().clone();
        let shown = |(node, view): (Option<NodeId>, rc::Weak<Self>)| {
            Some((view.upgrade()?, self.content_area(node?)?))
        };
        children.into_iter().filter_map(shown).collect()
    }

    /// Where something scrolls in the window, what of that is not hidden by
    /// boxes around it, how far it goes and is, and its style.
    pub fn scrolled_area(&self, node: Option<NodeId>) -> Option<ScrolledArea> {
        let laid = self.laid();
        let Viewport { width, height, .. } = self.current_viewport();
        let window = [0.0, 0.0, width, height];
        let area = |node: NodeId| {
            let rect = *self.boxes(node).first()?;
            let [top, right, bottom, left] = self.borders(node);
            let size = [rect.width - left - right, rect.height - top - bottom];
            Some([rect.x + left, rect.y + top, size[0], size[1]].map(|side| side as f32))
        };
        let Some(node) = node else {
            let style = laid.tree.root.as_ref()?.style.clone();
            return Some((window, window, laid.movers.range, self.scroll.get(), style));
        };
        let (index, scroller) = laid.movers.of_node(node)?;
        let (own, mut seen) = (area(node)?, window);
        let mut next = Some(index);
        while let Some(index) = laid.movers.scroller_around(next) {
            let mover = &laid.movers.movers[index as usize];
            seen = intersect(seen, area(mover.node?)?);
            next = mover.around.mover;
        }
        Some((own, seen, scroller.range, self.offset(Some(node)), self.style_of(node)?))
    }

    /// What the page says about the scroll bars of an element with
    /// `::-webkit-scrollbar`. Those of the window are as `<html>` or `<body>` say.
    pub fn bar_look(&self, node: Option<NodeId>) -> BarLook {
        let (styles, document) = (self.styles.borrow(), self.document.borrow());
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let look = |node| styles.bar_look(&document, node, &units).unwrap_or_default();
        if let Some(node) = node {
            return look(node);
        }
        let named = |around: NodeId, name: &str| {
            let is_it = |node: &NodeId| document.element(*node).is_some_and(|element| element.is_html(name));
            document.children(around).find(is_it)
        };
        let Some(root) = named(document.root(), "html") else { return BarLook::default() };
        let (own, body) = (look(root), named(root, "body").map(look).unwrap_or_default());
        BarLook {
            is_hidden: [0, 1].map(|axis| own.is_hidden[axis] || body.is_hidden[axis]),
            thickness: [0, 1].map(|axis| own.thickness[axis].or(body.thickness[axis])),
            thumb: own.thumb.or(body.thumb),
            hovered: own.hovered.or(body.hovered),
            track: own.track.or(body.track),
        }
    }

    /// Changes when something scrolls or stops.
    fn scroll_state(&self) -> (u64, bool) {
        (self.scrolls.get(), self.is_at_rest())
    }

    fn is_at_rest(&self) -> bool {
        self.glides.borrow().is_empty() && self.rests_at.get().is_none()
    }

    fn scroll_finished(&self, node: Option<NodeId>) -> bool {
        !self.gesture_targets.borrow().contains(&node)
            && !self.glides.borrow().iter().any(|glide| glide.node == node)
    }

    /// What scrolls a picture of this document without the document.
    pub fn ahead(&self, gesture: Option<Gesture<WheelTarget>>, blocked: HashSet<NodeId>) -> Ahead {
        let frame = self.frame();
        Ahead {
            hits: frame.painting.hits.clone(),
            movers: frame.laid.movers.clone(),
            overflow: frame.laid.tree.overflow,
            offsets: self.offsets.borrow().clone(),
            groups: frame.laid.movers.group_offsets(),
            scroll: self.scroll.get(),
            embedded: self.children.borrow().iter().filter_map(|(node, _)| *node).collect(),
            blocked: blocked.into(),
            gesture,
        }
    }

    /// These nodes of this document and all in them. `None` if that is all of
    /// it, too much, or hard to tell.
    pub fn inside(&self, nodes: &[Option<NodeId>]) -> Option<HashSet<NodeId>> {
        let mut found = HashSet::new();
        let document = self.document.borrow();
        for node in nodes {
            let mut waiting = vec![(*node)?];
            if !document.is_connected(waiting[0]) {
                continue;
            }
            // What is in slots is also in what is around them.
            if document.host(document.root_of(waiting[0])).is_some() {
                return None;
            }
            while let Some(node) = waiting.pop() {
                if found.insert(node) {
                    waiting.extend(document.children(node).chain(document.shadow_root(node)));
                }
                if found.len() > MAX_INSIDE {
                    return None;
                }
            }
        }
        Some(found)
    }

    /// Whether scripts have to hear about scrolling, here or further inside.
    pub fn has_news(&self) -> bool {
        self.has_scrolled() || self.children().iter().any(|child| child.has_news())
    }

    /// What the user scrolls along an axis from a node: the innermost box
    /// around it that can still go that way.
    /// <https://drafts.csswg.org/css-overscroll-1/#scroll-chaining-and-boundary-default-actions>
    pub fn find_scroller(
        self: &Rc<Self>,
        node: Option<NodeId>,
        axis: usize,
        by: f32,
    ) -> Option<(Rc<Self>, Option<NodeId>)> {
        self.find_from(node, None, axis, by, false)
    }

    pub fn wheel_target(
        self: &Rc<Self>,
        node: Option<NodeId>,
        group: Option<NodeId>,
        axis: usize,
        by: f32,
        latch: bool,
    ) -> Option<(Rc<Self>, WheelTarget)> {
        let mut start = None;
        if let Some(host) = group {
            let laid = self.laid();
            let tree = &laid.movers;
            match tree.group_wheel(host, axis, by, latch, None) {
                Ok(target) => return Some((self.clone(), target)),
                Err(Overscroll::Auto) => {}
                Err(_) => return None,
            }
            start = Some(match tree.group(host) {
                Some((i, _)) => tree.movers[i as usize].around.mover,
                None => laid.place(&self.document.borrow(), host)?.link.mover,
            });
        }
        self.find_from(node, start, axis, by, latch).map(|(view, node)| (view, WheelTarget::Box(node)))
    }

    pub fn wheel_axis(&self, target: WheelTarget, axis: usize, by: f32) -> bool {
        let host = match target {
            WheelTarget::Box(node) => return self.scroll_axis(node, axis, by),
            WheelTarget::Group(host) => host,
        };
        let laid = self.laid();
        let tree = &laid.movers;
        let Some((index, scroller)) = tree.group(host) else { return false };
        if !scroller.overflow[axis].is_user_scrollable() {
            return false;
        }
        let shift = &tree.movers[index as usize].shift;
        let mut at = shift.get();
        let [low, high] = scroller.range[axis];
        let next = -(-at[axis] + by).clamp(low, high);
        if next == at[axis] {
            return false;
        }
        at[axis] = next;
        shift.set(at);
        tree.place(self.scroll.get(), &mut self.offsets.borrow_mut());
        // Invalidate the scene without dispatching a scroll event on the host.
        self.scrolls.set(self.scrolls.get() + 1);
        self.signal.wake();
        true
    }

    fn find_from(
        self: &Rc<Self>,
        mut node: Option<NodeId>,
        mut start: Option<Option<u32>>,
        axis: usize,
        by: f32,
        latch: bool,
    ) -> Option<(Rc<Self>, Option<NodeId>)> {
        let mut view = self.clone();
        loop {
            let laid = view.laid();
            let movers = &laid.movers;
            let around = |node: &NodeId| Some(laid.place(&view.document.borrow(), *node)?.link.mover);
            let own = |node: &NodeId| movers.of_node(*node).map(|(index, _)| Some(index));
            let next = start.take().unwrap_or_else(|| {
                node.as_ref().and_then(|node| own(node).or_else(|| around(node))).flatten()
            });
            match movers.find_scroller(next, axis, by, latch, |node| view.offset(Some(node))) {
                Ok(node) => return Some((view.clone(), Some(node))),
                Err(Overscroll::Auto) => {}
                Err(_) => return None,
            }
            let ([least, most], from) = (movers.range[axis], view.scroll.get()[axis]);
            let goes = (from + by).clamp(least, most) != from;
            if goes && laid.tree.overflow[axis].is_user_scrollable() {
                return Some((view.clone(), None));
            }
            let root = laid.tree.root.as_ref();
            if root.is_some_and(|root| root.style.scroll.overscroll[axis] != Overscroll::Auto) {
                return None;
            }
            let (outer, container) = view.around.as_ref()?;
            (node, view) = (Some(*container), outer.upgrade()?);
        }
    }

    /// Each enclosing scrollport can have a different block direction. Resolve
    /// the key again when chaining, including at a document boundary.
    pub fn scroll_block(
        self: &Rc<Self>,
        mut node: Option<NodeId>,
        key: crate::BlockKey,
        glide: bool,
    ) -> bool {
        use crate::BlockKey::{End, Home, PageDown};
        let mut view = self.clone();
        loop {
            let laid = view.laid();
            let tree = &laid.movers;
            let mut next = node.and_then(|id| {
                tree.of_node(id)
                    .map(|(index, _)| index)
                    .or_else(|| laid.place(&view.document.borrow(), id)?.link.mover)
            });
            loop {
                let index = tree.scroller_around(next);
                let (target, style, size, range, overflow) = if let Some(i) = index {
                    let mover = &tree.movers[i as usize];
                    next = mover.around.mover;
                    let Some(id) = mover.node else { continue };
                    let Some(style) = view.style_of(id) else { continue };
                    let Some(s) = mover.scroller() else { continue };
                    (Some(id), style, [s.port.width, s.port.height], s.range, s.overflow)
                } else {
                    let Some(root) = &laid.tree.root else { return false };
                    let Viewport { width, height, .. } = view.current_viewport();
                    (None, root.style.clone(), [width, height], tree.range, laid.tree.overflow)
                };
                let axis = usize::from(!style.writing.is_vertical());
                let positive = matches!(key, PageDown | End) != (style.writing.side(0) == 1);
                let from = view.destination(target);
                let bound = range[axis][usize::from(positive)];
                if overflow[axis].is_user_scrollable() && from[axis] != bound {
                    let mut to = from;
                    let endpoint = matches!(key, Home | End);
                    to[axis] = if endpoint {
                        bound
                    } else {
                        let step = Self::page_step(&style, axis, size[axis]);
                        from[axis] + if positive { step } else { -step }
                    };
                    if to == from {
                        return false;
                    }
                    // Home and End specify only an end position. Page steps
                    // also specify a direction, so snap-stop applies to them.
                    let to = view.aim(target, Aim { from, to, is_directed: !endpoint });
                    if to == from {
                        return false;
                    }
                    view.fragment_pending.set(false);
                    // An instant key action already has its final snap target.
                    // Only a glide needs to defer snapchange and scrollend.
                    return if glide {
                        view.glide_to(target, to)
                    } else {
                        view.scroll_target(target, to, false)
                    };
                }
                if style.scroll.overscroll[axis] != Overscroll::Auto {
                    return false;
                }
                if index.is_none() {
                    break;
                }
            }
            let Some((parent, container)) = &view.around else { return false };
            let Some(outer) = parent.upgrade() else { return false };
            node = Some(*container);
            view = outer;
        }
    }

    /// The same for a key, which takes a moment.
    pub fn glide_axis(&self, node: Option<NodeId>, axis: usize, by: f32) -> bool {
        self.glide_to(node, self.after_key(node, axis, by))
    }

    /// The same at once.
    pub fn jump_axis(&self, node: Option<NodeId>, axis: usize, by: f32) -> bool {
        self.scroll_target(node, self.after_key(node, axis, by), true)
    }

    fn after_key(&self, node: Option<NodeId>, axis: usize, by: f32) -> [f32; 2] {
        let from = self.destination(node);
        let mut to = from;
        to[axis] += by;
        self.aim(node, Aim { from, to, is_directed: true })
    }

    /// Where scrolling should end.
    fn aim(&self, node: Option<NodeId>, aim: Aim) -> [f32; 2] {
        let laid = self.laid_to_scroll(node);
        let (range, snaps) = match node.map(|node| laid.movers.of_node(node)) {
            Some(Some((_, scroller))) => (scroller.range, &scroller.snaps),
            Some(None) => return aim.to,
            None => (laid.movers.range, &laid.movers.snaps),
        };
        let to = clamp(aim.to, range);
        snaps.as_ref().map_or(to, |snaps| snaps.place(Aim { to, ..aim }))
    }

    /// Goes to a better place close to where scrolling ended.
    fn settle(&self) {
        let ended = self.gesture_targets.take();
        for node in ended {
            let at = self.offset(node);
            let to = self.aim(node, Aim { from: at, to: at, is_directed: false });
            if to != at {
                self.glide_to(node, to);
            }
        }
    }

    /// Keeps scrolling from ending, as something still holds on to it.
    pub fn hold(&self) {
        if self.rests_at.get().is_some() {
            let rests_at = Instant::now() + REST;
            self.rests_at.set(Some(rests_at));
            self.wake_at(rests_at);
        }
    }

    /// Scrolls one axis for the user.
    pub fn scroll_axis(&self, node: Option<NodeId>, axis: usize, by: f32) -> bool {
        let mut to = self.offset(node);
        to[axis] += by;
        self.scroll_target(node, to, true)
    }

    /// How far a key like Page Down goes, which leaves a bit of what was there.
    pub fn page_length(&self, node: Option<NodeId>, axis: usize) -> f32 {
        let Some((area, _, _, _, style)) = self.scrolled_area(node) else { return 0.0 };
        Self::page_step(&style, axis, area[axis + 2])
    }

    fn page_step(style: &ComputedStyle, axis: usize, size: f32) -> f32 {
        let Edges { top, right, bottom, left } = &style.scroll.padding;
        let [before, after] = [[left, right], [top, bottom]][axis];
        let padding = [before, after].map(|side| side.as_ref().map_or(0.0, |side| side.resolve(size)));
        let size = (size - padding[0] - padding[1]).max(0.0);
        (size * 0.875).max(size - 100.0)
    }

    /// The innermost document that has a node.
    pub fn view_of(self: &Rc<Self>, node: NodeId) -> Rc<Self> {
        let owner = self.document.borrow().owner(node);
        if self.root == owner {
            return self.clone();
        }
        let inside = self.children().into_iter().map(|child| child.view_of(node));
        inside.into_iter().find(|view| view.root == owner).unwrap_or_else(|| self.clone())
    }

    pub fn scroll_axis_to(&self, node: Option<NodeId>, axis: usize, to: f32) -> bool {
        let mut offset = self.offset(node);
        offset[axis] = to;
        self.scroll_target(node, offset, true)
    }

    /// Scrolls everything around a node until it is seen:
    /// <https://drafts.csswg.org/cssom-view/#scroll-a-target-into-view>
    fn bring_into_view(&self, node: NodeId, placement: Placement, behavior: Behavior, frames: &[NodeId]) {
        self.seeking.set(Some(node));
        self.bring_with_frames(node, placement, behavior, frames);
        self.seeking.set(None);
        // Known gap: frames around this document only go where it was at first.
        let count = self.glides_to(node);
        if count > 0
            && let Some(layout) = self.laid.borrow().as_ref().map(|laid| laid.number)
        {
            self.seek.set(Some(Seek { node, placement, count, layout }));
        }
    }

    fn bring_with_frames(&self, node: NodeId, placement: Placement, behavior: Behavior, frames: &[NodeId]) {
        self.bring_near(node);
        let style = self.style_of(node);
        let snaps = style.as_ref().is_some_and(|style| style.scroll.snap_align != [None; 2]);
        // A transform may have moved the snap area since the last layout.
        let laid = if snaps { self.ranged() } else { self.laid() };
        let link = {
            // What is in an `<svg>` moves with that.
            let document = self.document.borrow();
            let is_svg = |n: NodeId| document.element(n).is_some_and(|e| e.namespace == Namespace::Svg);
            let around = std::iter::successors(Some(node), |n| document.parent(*n).filter(|_| is_svg(*n)));
            { around }.find_map(|node| Some(laid.place(&document, node)?.link))
        };
        let Some(link) = link.filter(|_| !self.boxes(node).is_empty()) else { return };
        let margin = style.map(|style| style.scroll.margin.map(|m| m.resolve(0.0)));
        let margin = margin.unwrap_or(Edges::all(0.0)).map(|length| f64::from(*length));
        // Carry the displayed position through every frame, including when
        // an inner panel keeps a sticky header at its inset.
        // https://drafts.csswg.org/css-position-3/#stickypos-scroll
        let rect = || spook_bindings::union(&self.boxes(node));
        let mut ahead = self.bring(link, Some((node, snaps)), &rect, margin, placement, behavior);
        if frames.is_empty() {
            return;
        }
        // The target may be offset within the child viewport when scrolling
        // clamps or padding reserves space. Carry that offset through each frame.
        let mut target = rect();
        let mut margin = margin;
        let mut around = self.around.clone();
        for &frame in frames {
            let Some((parent, container)) = around else { return };
            if container != frame {
                return;
            }
            let Some(parent) = parent.upgrade() else { return };
            parent.bring_near(frame);
            let laid = parent.laid();
            let Some(place) = laid.place(&parent.document.borrow(), frame) else { return };
            let Some(style) = parent.style_of(frame) else { return };
            let ([left, top], _) = content_box(&place, &style);
            let zoom = f64::from(style.whole_zoom());
            let x = f64::from(left) + (target.x - ahead[0]) * zoom;
            let y = f64::from(top) + (target.y - ahead[1]) * zoom;
            let (width, height) = (target.width * zoom, target.height * zoom);
            let rect = || {
                let frame = parent.laid().on_window(&place, parent.scroll.get());
                Rect { x: frame.x + x, y: frame.y + y, width, height }
            };
            margin = margin.map(|length| *length * zoom);
            ahead = parent.bring(place.link, Some((frame, false)), &rect, margin, placement, behavior);
            target = rect();
            around = parent.around.clone();
        }
    }

    /// Scrolls everything around something that `link` moves. Returns the
    /// movement still pending after smooth scrolls have been scheduled.
    fn bring(
        &self,
        link: Link,
        element: Option<(NodeId, bool)>,
        rect: &dyn Fn() -> Rect,
        margin: Edges<f64>,
        placement: Placement,
        behavior: Behavior,
    ) -> [f64; 2] {
        let laid = self.laid();
        let mut snap_target = element.and_then(|(node, snaps)| snaps.then_some(node));
        let mut next = link.mover;
        // How much further it moves once what is further inside rests.
        let mut ahead = [0.0; 2];
        loop {
            let scroller = laid.movers.scroller_around(next);
            let target = scroller.and_then(|index| laid.movers.movers[index as usize].node);
            let follows = if scroller.is_none() { laid.movers.follows_page(link) } else { [true; 2] };
            if follows == [false; 2] {
                return ahead;
            }
            let (port, style) = match target {
                Some(target) => {
                    let Some(rect) = self.boxes(target).first().copied() else { return ahead };
                    let [top, right, bottom, left] = self.borders(target);
                    let (x, y) = (rect.x + left, rect.y + top);
                    let (width, height) = (rect.width - left - right, rect.height - top - bottom);
                    (Rect { x, y, width, height }, self.style_of(target))
                }
                None => {
                    let Viewport { width, height, .. } = self.current_viewport();
                    let port = Rect { x: 0.0, y: 0.0, width: width.into(), height: height.into() };
                    let root = laid.tree.root.as_ref();
                    (port, root.map(|root| root.style.clone()))
                }
            };
            let rect = rect();
            let rect = Rect { x: rect.x - ahead[0], y: rect.y - ahead[1], ..rect };
            // Each enclosing scrollport has its own writing direction. The
            // measured rectangle, scroll margins and padding are physical.
            let place = placement.physical(style.as_deref());
            let padding = style.map(|style| {
                let of = |length: &Option<LengthPercentage>, size: f64| {
                    f64::from(length.as_ref().map_or(0.0, |length| length.resolve(size as f32)))
                };
                let Edges { top, right, bottom, left } = &style.scroll.padding;
                [
                    [of(left, port.width), of(right, port.width)],
                    [of(top, port.height), of(bottom, port.height)],
                ]
            });
            let padding = padding.unwrap_or_default();
            let stuck = laid.movers.stuck_by(next, None);
            let stuck_at = |to| {
                let mut offsets = self.offsets.borrow().clone();
                let page = if let Some(node) = target {
                    offsets.insert(node, to);
                    self.scroll.get()
                } else {
                    to
                };
                let shifts = laid.movers.shifts(page, &mut offsets);
                laid.movers.stuck_by(next, Some(&shifts))
            };
            // Something that comes into view on the way there still goes to the
            // middle.
            let seeks = self.seeking.get();
            let known = seeks.and_then(|_| {
                let glides = self.glides.borrow();
                let glide = glides.iter().find(|glide| glide.node == target && glide.seeks == seeks)?;
                Some(glide.was_hidden)
            });
            let was_hidden = Cell::new(known.unwrap_or_default());
            let along = |axis: usize, start: f64, size: f64, from: f64, length: f64, margins: [f64; 2]| {
                // A visible sticky control can occupy the edge reserved for
                // its header. Rows and outer scrollports retain their padding.
                let [mut before, mut after] = padding[axis];
                if place[axis] == Alignment::Focus && start >= from && start + size <= from + length {
                    if stuck[axis] > 0.0 {
                        before = 0.0;
                    } else if stuck[axis] < 0.0 {
                        after = 0.0;
                    }
                }
                let (start, end) = (start - margins[0], start + size + margins[1]);
                let (from, to) = (from + before, from + length - after);
                let mut hidden = was_hidden.get();
                if known.is_none() {
                    hidden[axis] = end <= from || start >= to;
                    was_hidden.set(hidden);
                }
                let place = match place[axis] {
                    Alignment::CenterIfHidden | Alignment::Focus if hidden[axis] => Alignment::Center,
                    place => place,
                };
                let by = match place {
                    Alignment::Start => start - from,
                    Alignment::End => end - to,
                    Alignment::Center => (start + end - from - to) / 2.0,
                    // Something larger than the space is fine where it covers all of it.
                    _ if (start >= from) == (end <= to) => 0.0,
                    _ if (start < from) == (end - start <= to - from) => start - from,
                    _ => end - to,
                };
                let by = by as f32;
                // Avoid scrolling behind a visible target pinned at its inset.
                if by * stuck[axis] > 0.0 && start >= from && end <= to { 0.0 } else { by }
            };
            let by = [
                along(0, rect.x, rect.width, port.x, port.width, [margin.left, margin.right]),
                along(1, rect.y, rect.height, port.y, port.height, [margin.top, margin.bottom]),
            ];
            // Scrolling brings nothing closer that does not move along.
            let mut by = [0, 1].map(|axis| if follows[axis] { by[axis] } else { 0.0 });
            let [x, y] = self.offset(target);
            // A header pushed out by its table's end can move back into
            // view without releasing any sticky offset. Only scroll through
            // the pinned distance if the box would stick before alignment.
            if (0..2).any(|axis| by[axis] * stuck[axis] < 0.0) {
                let proposed = stuck_at([x + by[0], y + by[1]]);
                for axis in 0..2 {
                    if by[axis] * stuck[axis] < 0.0 && proposed[axis] != stuck[axis] {
                        by[axis] -= stuck[axis];
                    }
                }
            }
            // Only the nearest scroller can snap to the named box. A request
            // for alignment can snap even if the box is already visible.
            let named = snap_target.take();
            let moves = by != [0.0; 2] || self.destination(target) != [x, y];
            let aligns =
                place.iter().any(|p| matches!(p, Alignment::Start | Alignment::End | Alignment::Center));
            if moves || named.is_some() && aligns {
                // Text is only sharp on whole pixels.
                let scale = f64::from(self.scale.get());
                let to = [x + by[0], y + by[1]].map(|to| (f64::from(to) * scale).round() / scale);
                let snapped = named.and_then(|node| {
                    let (snaps, range) = match scroller {
                        Some(index) => {
                            let scroller = laid.movers.scroller_at(index)?;
                            (&scroller.snaps, scroller.range)
                        }
                        None => (&laid.movers.snaps, laid.movers.range),
                    };
                    let to = clamp(to.map(|at| at as f32), range);
                    let aim = Aim { from: [x, y], to, is_directed: false };
                    snaps.as_ref()?.for_element(node, aim, aligns)
                });
                if let Some(to) = snapped {
                    self.scroll_to_place(target, to, behavior);
                } else if moves {
                    self.scroll_with(target, Scrolling { to, behavior, is_relative: false });
                }
                let mut glides = self.glides.borrow_mut();
                if let Some(glide) = glides.iter_mut().find(|glide| glide.node == target)
                    && seeks.is_some()
                    && glide.seeks == seeks
                {
                    glide.was_hidden = was_hidden.get();
                }
            }
            // Target only groups reached by this request, even if several
            // columns share the same clamped destination.
            if let (Some(host), Some((node, _))) = (target, element) {
                let conditional = place == [Alignment::Focus; 2] || place == [Alignment::CenterIfHidden; 2];
                self.target_column(&laid, host, node, conditional);
            }
            // The boundary is the box itself, even if the target is already
            // aligned or the scroll range clamps the requested movement.
            if matches!(placement, Placement::NearestContainer(_)) {
                return ahead;
            }
            let (now, then) = (self.offset(target), self.destination(target));
            if then != now {
                let predicted = if stuck == [0.0; 2] { stuck } else { stuck_at(then) };
                for axis in 0..2 {
                    ahead[axis] += f64::from(then[axis] - now[axis] + stuck[axis] - predicted[axis]);
                }
            }
            let Some(index) = scroller else { return ahead };
            next = laid.movers.movers[index as usize].around.mover;
        }
    }

    /// Scrolls to the element that an address names. Returns whether there is one.
    pub fn show_fragment(&self, name: &str, behavior: Behavior) -> bool {
        use spook_bindings::{FragmentTarget, fragment_target};

        // In pictures inside of pages, a fragment names a view and not a place:
        // <https://github.com/w3c/svgwg/issues/1219>
        let is_picture = {
            let document = self.document.borrow();
            let mut elements = document.children(self.root).filter_map(|node| document.element(node));
            elements.next().is_some_and(|root| root.namespace == Namespace::Svg && root.name == "svg")
        };
        if is_picture && self.around.is_some() {
            return true;
        }
        let target = fragment_target(&self.document.borrow(), self.root, name);
        match target {
            FragmentTarget::Element(node) => {
                // Initial loads can find the element only after parsing. Apply
                // :target before measuring: it can reveal a hidden destination.
                if self.around.is_none() {
                    self.document.borrow_mut().set_target(self.root, Some(node));
                }
                self.scroll_into_view(node, [Alignment::Nearest, Alignment::Start], behavior);
            }
            FragmentTarget::Top => {
                self.scroll_with(None, Scrolling { behavior, ..Scrolling::default() });
            }
            FragmentTarget::Missing => return false,
        }
        true
    }

    /// The used value of a property that depends on the layout.
    fn used_value(&self, node: NodeId, style: &ComputedStyle, property: &str) -> Option<String> {
        if style.display.is_grid() && matches!(property, "grid-template-rows" | "grid-template-columns") {
            let rows = property == "grid-template-rows";
            let laid = self.laid_for(node);
            let fragment = laid.find(&self.document.borrow(), node)?;
            let (sizes, before, repeats, inherited) = fragment.children.grid_tracks(rows)?;
            return Some(style.used_template(rows, &sizes, before, repeats, inherited));
        }
        if property == "transform" {
            let transform = style.transform.as_ref()?;
            let has_percentages = transform.list_matrix([0.0; 2]) != transform.list_matrix([100.0; 2]);
            let size = self.reference_size(node, style).filter(|_| has_percentages)?;
            let list = Rc::new(style.clone()).without_zoom();
            return Some(list.transform_text(size.map(|side| side / style.scale)));
        }
        if property == "perspective-origin" {
            let size = self.reference_size(node, style)?;
            let origin = style.perspective_origin(size);
            return Some(origin.map(|side| used_pixels(side / style.scale)).join(" "));
        }
        let is_layout = matches!(property, "width" | "height" | "top" | "right" | "bottom" | "left")
            || property.starts_with("padding-")
            || property.starts_with("margin-");
        if !is_layout || matches!(style.display, Display::None | Display::Contents) {
            return None;
        }
        if matches!(property, "top" | "right" | "bottom" | "left") {
            return self.used_inset(node, style, property).map(|inset| used_pixels(inset / style.scale));
        }
        let place = self.laid_for(node).place(&self.document.borrow(), node)?;
        let resolve = |length: &LengthPercentage| length.resolve_size(place.around);
        let (padding, margin) = (&style.padding, &style.margin);
        let value = match property {
            // Buttons and the like are never just a part of a line.
            "width" | "height" if style.display == Display::Inline && place.is_inline => return None,
            "width" if style.border_box => place.size[0],
            "height" if style.border_box => place.size[1],
            "width" => {
                let around = resolve(&padding.left) + resolve(&padding.right);
                place.size[0] - place.border.left - place.border.right + place.title[0] - around
            }
            "height" => {
                let around = resolve(&padding.top) + resolve(&padding.bottom);
                place.size[1] - place.border.top - place.border.bottom + place.title[1] - around
            }
            "padding-top" => resolve(&padding.top),
            "padding-right" => resolve(&padding.right),
            "padding-bottom" => resolve(&padding.bottom),
            "padding-left" => resolve(&padding.left),
            "margin-top" => margin.top.resolve(place.around)?,
            "margin-right" => margin.right.resolve(place.around)?,
            "margin-bottom" => margin.bottom.resolve(place.around)?,
            "margin-left" => margin.left.resolve(place.around)?,
            _ => return None,
        };
        Some(used_pixels(value / style.scale))
    }
}

impl View {
    /// The style of a box with lengths in place of all that is about anchors.
    fn anchored_style(&self, node: NodeId, style: &Rc<ComputedStyle>) -> Option<Rc<ComputedStyle>> {
        style.anchor.as_ref().filter(|anchor| anchor.is_placed())?;
        let laid = self.laid_for(node);
        if let Some(anchored) = laid.anchored(&self.document.borrow(), node, style) {
            return Some(anchored.style.clone());
        }
        let mut style = ComputedStyle::clone(style);
        style.resolve_anchors(|_, _| None);
        Some(style.into())
    }

    /// How far a box is from a side of its containing block, or from where it
    /// would be: <https://drafts.csswg.org/cssom/#resolved-values>
    fn used_inset(&self, node: NodeId, style: &ComputedStyle, property: &str) -> Option<f32> {
        let side = ["top", "right", "bottom", "left"].iter().position(|side| *side == property)?;
        let (axis, is_end) = (usize::from(side % 2 == 0), matches!(side, 1 | 2));
        let inset = style.inset.get(side as u8);
        if style.position == Position::Static {
            return None;
        }
        let laid = self.laid_for(node);
        let document = self.document.borrow();
        let place = laid.place(&document, node)?;
        let is_out = style.position.leaves_flow();
        let contains = |style: &ComputedStyle| match style.position {
            _ if !is_out => !matches!(style.display, Display::Inline | Display::Contents),
            _ => style.contains_absolute(),
        };
        let styles = self.styles.borrow();
        let mut ancestors = document.flat_ancestors(node).skip(1).filter(|_| !style.is_on_top);
        let around = ancestors.find_map(|node| {
            let own = styles.map().get(&node)?;
            let is_it = if style.position == Position::Fixed { own.contains_fixed() } else { contains(own) };
            is_it.then(|| Some((own, laid.place(&document, node)?)))?
        });
        // Where the area for the box starts and how long it is.
        let (start, length) = match around {
            Some((own, around)) => {
                let border = [around.border.left, around.border.top][axis];
                let ends = [around.border.right, around.border.bottom][axis];
                let mut length = around.size[axis] - border - ends;
                if !is_out {
                    let padding = &own.padding;
                    let [a, b] = [[&padding.left, &padding.right], [&padding.top, &padding.bottom]][axis];
                    length -= a.resolve(around.around) + b.resolve(around.around);
                }
                (around.corner[axis] + border, length)
            }
            None => {
                let window = <Self as Embedder>::viewport(self);
                (0.0, window[axis] as f32)
            }
        };
        let resolve = |inset: &Size| match inset {
            Size::Fixed(inset) => Some(inset.resolve(length)),
            _ => None,
        };
        if let Some(inset) = resolve(inset) {
            return Some(inset);
        }
        match style.position {
            Position::Relative => {
                let other = style.inset.get((side as u8 + 2) % 4);
                Some(resolve(other).map_or(0.0, |other| -other))
            }
            Position::Sticky => None,
            _ => {
                let margin = style.margin.get(side as u8).resolve(place.around).unwrap_or(0.0);
                let before = place.corner[axis] - start;
                Some(if is_end { length - before - place.size[axis] } else { before } - margin)
            }
        }
    }

    /// The size of the box that transforms refer to, if there is one.
    fn reference_size(&self, node: NodeId, style: &ComputedStyle) -> Option<[f32; 2]> {
        let (is_svg, is_movable) = {
            let document = self.document.borrow();
            let element = document.element(node);
            let is_svg = element.is_some_and(|e| e.namespace == Namespace::Svg && e.name != "svg");
            let is_movable = element.is_some_and(|e| spook_svg::is_transformable(&e.name));
            (is_svg, is_movable || !is_svg)
        };
        if !is_movable {
            Some([0.0; 2])
        } else if is_svg {
            let part = style.svg.word(SvgProperty::TransformBox);
            let sides = |area: [f32; 4]| [area[2], area[3]];
            self.ask(node, |scene, placed| match part {
                "fill-box" | "content-box" => sides(scene.script_bounds(node, placed.view, false)),
                "stroke-box" | "border-box" => sides(scene.script_bounds(node, placed.view, true)),
                _ => placed.view.viewport,
            })
        } else {
            let laid = self.laid();
            let document = self.document.borrow();
            match style.svg.word(SvgProperty::TransformBox) {
                "content-box" | "fill-box" => laid.find(&document, node).map(|fragment| {
                    let [.., width, height] = fragment.content_area();
                    [width, height]
                }),
                // Transforms have no effect on parts of lines.
                _ if style.display == Display::Inline => {
                    let replaced = laid.find(&document, node).filter(|fragment| fragment.is_replaced());
                    Some(replaced.map_or([0.0; 2], |fragment| [fragment.rect.width, fragment.rect.height]))
                }
                _ => laid.place(&document, node).map(|placed| placed.size),
            }
        }
    }

    /// Where transforms start from, in pixels if there is a box.
    fn origin(&self, node: NodeId, style: &ComputedStyle) -> String {
        let origin = style.transform.as_ref().and_then(|transform| transform.origin.clone());
        let is_svg = {
            let document = self.document.borrow();
            document.element(node).is_some_and(|e| e.namespace == Namespace::Svg && e.name != "svg")
        };
        let size = self.reference_size(node, style);
        let usual = || {
            let share = if is_svg { 0.0 } else { 0.5 };
            [LengthPercentage::Percent(share), LengthPercentage::Percent(share), LengthPercentage::ZERO]
        };
        let [x, y, z] = origin.unwrap_or_else(usual);
        let [width, height] = size.unwrap_or_default();
        let sides = [(x, width), (y, height)].map(|(side, whole)| match side {
            LengthPercentage::Percent(share) if size.is_none() => format!("{}%", plain(share * 100.0)),
            side => used_pixels(side.resolve(whole) / style.scale),
        });
        let z = z.resolve(0.0) / style.scale;
        if z == 0.0 { sides.join(" ") } else { format!("{} {}", sides.join(" "), used_pixels(z)) }
    }

    /// The used size of an SVG element that `width` and `height` have an effect
    /// on: <https://svgwg.org/svg2-draft/geometry.html#Sizing>
    fn svg_size(&self, node: NodeId, style: &ComputedStyle, property: &str) -> Option<String> {
        let size = match property {
            "width" => &style.width,
            "height" => &style.height,
            _ => return None,
        };
        let is_sized = self.document.borrow().element(node).is_some_and(|element| {
            element.namespace == Namespace::Svg
                && matches!(&*element.name, "rect" | "image" | "foreignObject")
        });
        if !is_sized || style.display == Display::None {
            return None;
        }
        // Only what is drawn has a box for other content.
        let is_box = self.document.borrow().element(node).is_some_and(|e| e.name == "foreignObject");
        if is_box && !self.ask(node, |scene, _| scene.is_rendered(node))? {
            return None;
        }
        let axis = usize::from(property == "height");
        let size = match size {
            Size::Fixed(LengthPercentage::Px(n)) => *n,
            Size::Fixed(size) => size.resolve(self.ask(node, |_, placed| placed.viewport[axis])?),
            _ => 0.0,
        };
        Some(used_pixels(size.max(0.0)))
    }

    /// The same value with addresses that make sense everywhere. Those that are
    /// only a fragment always mean the page itself, and empty ones nothing.
    fn with_whole_addresses(&self, value: &str) -> String {
        let base =
            loader::base(&self.document.borrow(), self.root, self.url.borrow().as_ref(), self.encoding.get());
        let mut out = String::new();
        let mut rest = value;
        while let Some((before, after)) = rest.split_once("url(\"") {
            // It can go on with how to ask for it.
            let mut is_escaped = false;
            let end = after.find(|c: char| {
                let is_end = c == '"' && !is_escaped;
                is_escaped = c == '\\' && !is_escaped;
                is_end
            });
            let Some((address, after)) = end.map(|end| after.split_at(end)) else { break };
            let stays = address.is_empty() || address.starts_with('#');
            let whole = if stays { None } else { loader::resolve(base.as_ref(), address) };
            let whole = whole.map_or_else(|| address.to_owned(), |url| url.to_string());
            out += &format!("{before}url(\"{whole}");
            rest = after;
        }
        out + rest
    }
}

/// Whether an element is a link, as all of HTML and SVG have them.
pub(crate) fn leads_somewhere(element: &Element) -> bool {
    (element.name == "a" || element.is_html("area")) && element.link().is_some()
}

/// The corner of the content box of an element in its border box, and its size.
fn content_box(place: &Placed, style: &ComputedStyle) -> ([f32; 2], [f32; 2]) {
    let padding = &style.padding;
    let resolve = |length: &LengthPercentage| length.resolve_size(place.around);
    let [left, top] = [resolve(&padding.left) + place.border.left, resolve(&padding.top) + place.border.top];
    let [right, bottom] =
        [resolve(&padding.right) + place.border.right, resolve(&padding.bottom) + place.border.bottom];
    let size = [place.size[0] - left - right, place.size[1] - top - bottom].map(|length| length.max(0.0));
    ([left, top], size)
}

fn used_pixels(value: f32) -> String {
    format!("{}px", plain(value))
}

fn plain(value: f32) -> String {
    let text = format!("{:.4}", value + 0.0);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Whether to compare all that is kept between changes to what comes out from
/// nothing, which is slow but finds mistakes: `SPOOK_CHECK=1`.
pub fn is_checking() -> bool {
    static CHECKS: OnceLock<bool> = OnceLock::new();
    *CHECKS.get_or_init(|| std::env::var_os("SPOOK_CHECK").is_some())
}

pub(crate) fn url_decode(bytes: &[u8]) -> Vec<u8> {
    let digit = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        match (bytes[at], digit(at + 1), digit(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

/// Loads for the workers of a page.
struct Background {
    network: Network,
    signal: Arc<Signal>,
}

/// Loads things for workers.
pub fn background(network: Network, signal: Arc<Signal>) -> Arc<dyn Loader> {
    Arc::new(Background { network, signal })
}

impl Loader for Background {
    fn cookies(&self) -> Arc<dyn ScriptCookies> {
        self.network.cookies.clone()
    }

    fn load(&self, request: Request, done: Box<dyn FnOnce(Result<Response, String>) + Send>) {
        let loading = self.network.load(request, |result| done(result.map_err(|error| error.to_string())));
        // A worker that is gone does not listen.
        if let Some(loading) = loading {
            loading.detach();
        }
    }

    fn stream(&self, request: Request, tell: Box<dyn FnMut(Event) + Send>) -> Option<Loading> {
        self.network.stream_known(request, tell)
    }

    fn listen(&self, request: Request, tell: Box<dyn FnMut(StreamNews) + Send>) -> Option<EventStream> {
        Some(self.network.listen(request, tell))
    }

    fn open_socket(
        &self,
        request: Request,
        origin: String,
        protocols: Vec<String>,
        limits: spook_net::Limits,
        tell: TellSocket,
    ) -> Socket {
        self.network.open_socket(request, origin, protocols, limits, tell)
    }

    fn open_ports(&self, settings: spook_net::ports::Settings, tell: spook_net::ports::Tell) -> Ports {
        self.network.open_ports(settings, tell)
    }

    fn wake(&self) {
        self.signal.wake();
    }
}

impl View {
    /// What passes the answer to a request of a script on to the page.
    fn answers_to(
        &self,
        id: u64,
    ) -> impl FnOnce(Result<Response, spook_net::Error>) + Send + 'static + use<> {
        let (sender, signal) = (self.sender.clone(), self.signal.clone());
        move |result| {
            if sender.send((id, result.map_err(|error| error.to_string()))).is_ok() {
                signal.wake();
            }
        }
    }

    /// Lets other pages reach the scripts of this one.
    pub fn share_post(&self, post: &Arc<Post>) {
        let mut posts = self.session.posts.borrow_mut();
        posts.retain(|post| post.strong_count() > 0);
        posts.push(Arc::downgrade(post));
        self.tabs.set_post(Some(post.clone()));
    }
}

/// Takes out the steps back and forward that wait in the end, as the document
/// changed its entry, which is at `index`, or got a new one after it. They come
/// after that, but lead where they did. Nothing is ahead of a new entry.
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#sync-navigations-jump-queue>
fn take_steps(waiting: &mut Vec<Navigation>, index: usize, is_new: bool) -> Vec<Navigation> {
    let stays = |navigation: &Navigation| {
        use Navigation::{Note, RestoreScroll, SameDocument, Traverse};
        matches!(navigation, Traverse(_) | SameDocument { .. } | Note { .. } | RestoreScroll { .. })
    };
    let start = waiting.iter().rposition(|navigation| !stays(navigation)).map_or(0, |at| at + 1);
    let mut steps = Vec::new();
    let mut place = index;
    for navigation in waiting.split_off(start) {
        let Navigation::Traverse(by) = navigation else {
            waiting.push(navigation);
            continue;
        };
        let target = isize::try_from(by).ok().and_then(|by| place.checked_add_signed(by));
        if !is_new {
            steps.push(navigation);
        } else if let Some(target) = target.filter(|target| *target <= index) {
            place = target;
            // The first one starts from the new entry.
            steps.push(Navigation::Traverse(if steps.is_empty() { by.saturating_sub(1) } else { by }));
        }
    }
    steps
}

impl View {
    /// Whether a point in the window is in the upper half of a part of a control,
    /// or nothing if it is not in that part.
    fn is_in_upper_half(
        &self,
        node: NodeId,
        [x, y]: [f64; 2],
        part: impl Fn(&spook_layout::Fragment) -> Option<spook_layout::Rect>,
    ) -> Option<bool> {
        let laid = self.lay_out(true);
        let (fragment, matrix, link) = laid.locate(&self.document.borrow(), node)?;
        let [a, b, c, d, e, f] = geometry::invert(matrix)?;
        let [left, top] = laid.movers.on_window(link, self.scroll.get());
        let (x, y) = (x as f32 - left, y as f32 - top);
        let (x, y) = (a * x + c * y + e, b * x + d * y + f);
        let area = part(fragment)?;
        (x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height)
            .then_some(y < area.y + area.height / 2.0)
    }
}

impl Embedder for View {
    fn frame_loader(&self) -> Option<Arc<dyn Loader>> {
        Some(self.loader())
    }

    fn loader(&self) -> Arc<dyn Loader> {
        background(self.network.clone(), self.signal.clone())
    }

    fn console(&self, level: &str, message: &str) {
        let mut messages = self.messages.borrow_mut();
        if messages.len() < MAX_MESSAGES {
            messages.push(Message { level: level.to_owned(), text: message.to_owned() });
        }
    }

    /// This is also for the frames of the page, which must not get what was
    /// asked for ahead of the page itself.
    fn request(&self, id: u64, request: Request) {
        let loading = self.network.load_anew(request, self.answers_to(id));
        if let Some(loading) = loading {
            self.requests.borrow_mut().insert(id, loading);
        }
    }

    fn request_early(&self, id: u64, request: Request) -> Option<Request> {
        if !self.network.has_early(&request) {
            return Some(request);
        }
        let loading = self.network.load(request, self.answers_to(id));
        if let Some(loading) = loading {
            self.requests.borrow_mut().insert(id, loading);
        }
        None
    }

    fn preload(&self, request: Request) {
        if request.destination == Destination::CompressionDictionary {
            self.network.start_late(request);
        } else {
            self.network.start_early(request);
        }
    }

    fn page_loaded(&self) {
        self.network.page_loaded();
    }

    fn look_ahead(&self, ahead: Option<spook_html::Ahead>) {
        let Some(spook_html::Ahead { written, all, more, has_sets }) = ahead else {
            self.lookahead.borrow_mut().0 = None;
            return;
        };
        // Finding out how large a frame is can take a layout.
        let screen = has_sets.then(|| self.screen());
        let bases = Bases {
            fallback: self.url.borrow().clone(),
            now: self.base(),
            is_final: self.document.borrow().base(self.root).is_some(),
        };
        let start =
            |parts| Lookahead::behind(parts, bases.clone(), self.encoding.get(), self.network.clone());
        let is_known = |source: &PictureSource| self.images.borrow().known(source).is_some();
        let (stream, spent) = &mut *self.lookahead.borrow_mut();
        if let Some(parts) = written {
            start(parts).go_on("", screen, spent, &is_known);
        }
        if let Some(parts) = all {
            *stream = Some(start(parts));
        }
        if let Some(stream) = stream {
            stream.go_on(&more, screen, spent, &is_known);
        }
    }

    fn set_encoding(&self, encoding: Encoding) {
        self.encoding.set(encoding);
        self.sheets.borrow_mut().set_encoding(encoding);
    }

    fn preload_state(&self, request: &Request) -> Option<bool> {
        self.network.early_state(request)
    }

    fn prefetch(&self, request: Request) {
        self.prefetched.borrow_mut().add(request, &self.network);
    }

    fn take_prefetched(&self, request: &Request) -> Option<Box<dyn FnOnce() -> Option<Response> + Send>> {
        let arriving = self.prefetched.borrow_mut().take(request)?;
        // Service workers did not see what came ahead.
        if self.session.workers.would_answer(&request.url) {
            return None;
        }
        let url = request.url.clone();
        Some(Box::new(move || {
            let mut response = arriving.finish()?;
            // The way there may name another part of it.
            response.url.set_fragment(url.fragment());
            Some(response)
        }))
    }

    fn connect(&self, url: &Url, how: Connect) {
        self.network.connect(url, Some(&self.network.place), how);
    }

    fn request_now(&self, request: Request, limit: Duration) -> Result<Response, String> {
        let (network, (sender, answer)) = (self.network.clone(), channel());
        let done = move |result: Result<_, spook_net::Error>| {
            _ = sender.send(result.map_err(|error| error.to_string()));
        };
        let _loading = network.load(request, done);
        answer.recv_timeout(limit).map_err(|error| error.to_string())?
    }

    fn cancel(&self, id: u64) {
        self.requests.borrow_mut().remove(&id);
    }

    fn open_view(
        self: Rc<Self>,
        document: NodeId,
        url: &Url,
        encoding: Encoding,
        container: Option<NodeId>,
        place: Place,
        policies: Arc<Policies>,
    ) -> Rc<dyn Embedder> {
        let setup = Setup {
            tabs: self.tabs.clone(),
            fonts: self.fonts.clone(),
            session: self.session.clone(),
            storage: self.storage.clone(),
            signal: self.signal.clone(),
            viewport: self.viewport.get(),
            scale: self.scale.get(),
            encoding,
        };
        let mut network = self.network.with(policies).at(place);
        network.reserved = None;
        network.use_controller(Control::Unknown);
        let shows_bars = self.shows_bars.get();
        let has_caret = self.has_caret.get();
        let mut view =
            Self::of(setup, self.document.clone(), document, Vec::new(), Some(url.clone()), network);
        view.around = container.map(|node| (Rc::downgrade(&self), node));
        view.is_parsing.set(true);
        view.shows_bars.set(shows_bars);
        view.has_caret.set(has_caret);
        let view = Rc::new(view);
        let mut children = self.children.borrow_mut();
        children.retain(|(node, view)| view.strong_count() > 0 && (node.is_none() || *node != container));
        children.push((container, Rc::downgrade(&view)));
        view
    }

    fn act_for(&self, client: &Url, base: &Url) {
        self.network.set_client(Some(client.clone()));
        *self.url.borrow_mut() = Some(base.clone());
    }

    fn region(&self) -> Region {
        self.session.region.borrow().clone()
    }

    fn own_tab(&self) -> Option<Arc<Tab>> {
        self.tabs.own()
    }

    fn known_tabs(&self) -> (Option<TabFrame>, Vec<Arc<Tab>>) {
        self.tabs.known()
    }

    fn open_tab(&self, new: NewTab) {
        self.tabs.open(new);
        self.signal.wake();
    }

    fn opens_windows(&self) -> bool {
        self.opens_windows.get()
    }

    fn clear_as_asked(&self) {
        self.session.clear_as_asked();
    }

    fn use_controller(&self, controller: Control) {
        self.network.use_controller(controller);
    }

    fn use_blobs(&self, blobs: BlobLoader) {
        self.network.use_blobs(blobs);
    }

    fn navigate(&self, navigation: Navigation) {
        if let Navigation::SameDocument { entry, scrolls, replace, .. } = &navigation {
            if self.around.is_none() {
                // The same script may move a box again before the host sees this entry.
                if !*replace {
                    self.save_boxes();
                }
                self.set_box_entry(&entry.id);
            }
            self.set_url(entry.url.clone());
            let was_pending = self.fragment_pending.replace(*scrolls);
            if *scrolls || !*replace {
                self.fragment_kept.set(None);
            } else if was_pending {
                self.fragment_kept.set(Some(self.viewport_requests.get()));
            }
            if self.around.is_some() {
                return;
            }
        }
        if let Navigation::ForgetInside { steps, current } = &navigation {
            let (count, index) = self.history.get();
            let before = steps.partition_point(|step| step <= current);
            self.history.set((count.saturating_sub(steps.len()).max(1), index.saturating_sub(before)));
        }
        let mut steps = Vec::new();
        if let Navigation::SameDocument { replace, .. } = &navigation {
            steps = take_steps(&mut self.navigations.borrow_mut(), self.history.get().1, !replace);
        }
        if matches!(navigation, Navigation::SameDocument { replace: false, .. } | Navigation::Inside { .. }) {
            let (_, index) = self.history.get();
            let count = (index + 2).min(MAX_STEPS);
            self.history.set((count, count - 1));
        }
        let mut navigations = self.navigations.borrow_mut();
        navigations.push(navigation);
        navigations.extend(steps);
        drop(navigations);
        self.signal.wake();
    }

    fn stop_navigating(&self) {
        let is_load = |n: &Navigation| matches!(n, Navigation::To { .. } | Navigation::Reload { .. });
        self.navigations.borrow_mut().retain(|navigation| !is_load(navigation));
        self.stops_navigating.set(true);
        self.signal.wake();
    }

    fn set_address(&self, url: &Url) {
        self.set_url(url.clone());
    }

    fn defer_traversal_scroll(&self) {
        self.deferred_traversal.set(true);
    }

    fn viewport_scroll_generation(&self) -> u64 {
        self.viewport_requests.get()
    }

    fn restore_traversal_scroll(&self, id: &str) {
        if !self.is_current_entry(id) || !self.deferred_traversal.get() {
            return;
        }
        let target = self.traversal_scroll.get();
        self.set_scroll(target);
        // Success listeners see the restored offset immediately. A clamped
        // target still uses the page's bounded retry after delayed layout.
        if self.page_scroll() != target {
            self.navigate(Navigation::RestoreScroll {
                id: id.to_owned(),
                request: self.viewport_requests.get(),
            });
        }
    }

    fn scroll_to_fragment(&self, fragment: &str) {
        self.show_fragment(fragment, Behavior::Auto);
    }

    fn go_to_text(&self, directives: &str) -> Sight {
        let Some(search) = Search::directives(directives) else { return Sight::Missing };
        let sight = self.show_text(&search);
        if matches!(sight, Sight::Shown(_)) {
            self.fragment_pending.set(false);
        }
        sight
    }

    fn awaits_fragment(&self) -> bool {
        self.fragment_pending.get()
    }

    fn finish_fragment(&self, fragment: &str) -> bool {
        if !self.fragment_pending.get() {
            return false;
        }
        let found = self.show_fragment(fragment, Behavior::Auto);
        self.fragment_pending.set(!found);
        found
    }

    fn print(&self) {
        self.tabs.asks.wants_print.set(true);
        self.signal.wake();
    }

    fn ask(&self, dialog: &Dialog) -> Option<String> {
        let asker = self.tabs.asks.asker.borrow().clone();
        match (asker, dialog) {
            (Some(asker), _) => asker(dialog, self.url.borrow().as_ref()),
            // Without a user, nobody minds.
            (None, Dialog::Leave) => Some(String::new()),
            (None, Dialog::Alert(message)) => {
                self.console("alert", message);
                None
            }
            (None, _) => None,
        }
    }

    fn copy(&self, clip: Clip) {
        self.tabs.asks.copied_item.take();
        self.tabs.asks.copied.replace(Some(clip));
        self.signal.wake();
    }

    fn has_clip_items(&self) -> bool {
        self.tabs.asks.has_clip_items.get()
    }

    fn copy_item(&self, item: ClipItem) {
        self.tabs.asks.copied.take();
        self.tabs.asks.copied_item.replace(Some(item));
        self.signal.wake();
    }

    fn read_clip_item(&self, tell: TellItem) {
        if self.has_clip_items() {
            self.tabs.asks.item_pastes.borrow_mut().push(tell);
            self.signal.wake();
        } else {
            self.read_clipboard(Box::new(|text| {
                tell(text.map(|text| ClipItem { text: Some(text), ..ClipItem::default() }));
            }));
        }
    }

    fn read_clipboard(&self, tell: Tell) {
        self.tabs.asks.pastes.borrow_mut().push(tell);
        self.signal.wake();
    }

    fn permit(&self, permission: Permission) -> Permit {
        let permits = self.tabs.asks.permits.borrow().clone();
        // It is up to the page whether its frames may ask in its name.
        match (permits, self.url.borrow().as_ref()) {
            (Some(permits), Some(url)) => permits(permission, url),
            _ => Permit::Denied,
        }
    }

    fn ask_permit(&self, permission: Permission, tell: TellPermit) {
        self.tabs.asks.questions.borrow_mut().push((permission, tell));
        self.signal.wake();
    }

    fn locate(&self, seeker: Seeker) {
        self.tabs.asks.seekers.borrow_mut().push(seeker);
        self.signal.wake();
    }

    fn list_devices(&self, tell: TellDevices) {
        self.tabs.asks.device_lists.borrow_mut().push(tell);
        self.signal.wake();
    }

    fn device_secret(&self) -> [u8; 32] {
        self.session.device_secret
    }

    fn open_device(&self, opening: Opening) {
        self.tabs.asks.openings.borrow_mut().push(opening);
        self.signal.wake();
    }

    fn notify(&self, notice: Notice) {
        self.tabs.asks.notices.borrow_mut().push(NoticeOrder::Show(notice));
        self.signal.wake();
    }

    fn close_notice(&self, id: u64) {
        self.tabs.asks.notices.borrow_mut().push(NoticeOrder::Close(id));
        self.signal.wake();
    }

    fn show_choices(&self, request: ChoiceRequest) {
        self.tabs.asks.choices.replace(Some(request));
        self.signal.wake();
    }

    fn show_picker(&self, request: PickerRequest) {
        self.tabs.asks.picker.replace(Some(request));
        self.signal.wake();
    }

    fn show_problem(&self, problem: Problem) {
        self.tabs.asks.problem.replace(Some(problem));
        self.signal.wake();
    }

    fn choose_files(&self, request: FileRequest) {
        self.tabs.asks.files.replace(Some(request));
        self.signal.wake();
    }

    fn download(&self, request: Request, name: Option<String>) {
        self.tabs.asks.download(request, name, self.network.clone(), self.signal.clone());
    }

    fn save(&self, response: Response) {
        self.tabs.asks.save(response, &self.signal);
    }

    fn scroll_into_view(&self, node: NodeId, place: [Alignment; 2], behavior: Behavior) {
        self.bring_into_view(node, Placement::Logical(place), behavior, &[]);
    }

    fn scroll_into_view_through(
        &self,
        node: NodeId,
        place: [Alignment; 2],
        behavior: Behavior,
        frames: &[NodeId],
    ) {
        self.bring_into_view(node, Placement::Logical(place), behavior, frames);
    }

    fn scroll_into_nearest(&self, node: NodeId, place: [Alignment; 2], behavior: Behavior) {
        self.bring_into_view(node, Placement::NearestContainer(place), behavior, &[]);
    }

    fn wake_after(&self, delay: Duration) {
        // Until then, the page is not at rest.
        self.wake_at(Instant::now() + delay);
        if delay.is_zero() {
            self.signal.wake();
        }
    }

    fn wake_for_frame(&self) {
        self.wants_frame.set(true);
        self.signal.wake();
    }

    fn sheets_changed(&self) {
        self.sheets_changed.set(true);
    }

    fn sheet_renewed(&self, node: NodeId) {
        self.sheets.borrow_mut().renew(node);
        self.sheets_changed();
    }

    fn has_pending_sheets(&self) -> bool {
        self.update_sheets();
        self.sheets.borrow().is_pending(|| self.current_viewport())
    }

    fn is_importing(&self) -> bool {
        self.update_sheets();
        self.sheets.borrow().is_importing(|| self.current_viewport())
    }

    fn holds_scripts(&self) -> bool {
        self.update_sheets();
        self.sheets.borrow().holds_scripts(|| self.current_viewport())
    }

    fn waits_to_show(&self) -> bool {
        let FirstLook::Wanted(end) = self.first_look.get() else { return false };
        if self.has_pending_sheets() || self.frame().painting.list.items.is_empty() {
            return false;
        }
        let now = Instant::now();
        let end = end.unwrap_or(now + FIRST_LOOK);
        let waits = now < end;
        self.first_look.set(if waits { FirstLook::Wanted(Some(end)) } else { FirstLook::Over });
        if waits {
            self.wake_at(end);
        }
        waits
    }

    fn sheet_state(&self, node: NodeId) -> Option<bool> {
        self.update_sheets();
        self.sheets.borrow().state(node)
    }

    fn show_first(&self) {
        if self.painted.get()[1].is_none() && !self.has_pending_sheets() {
            self.frame();
        }
    }

    fn hold_back(&self, until: Option<Instant>) {
        if self.around.is_some() && self.held.replace(until).is_some() && until.is_none() {
            // It shows now, even if nothing else changed.
            self.drawings.set(self.drawings.get() + 1);
        }
    }

    fn painted(&self) -> [Option<Instant>; 2] {
        self.painted.get()
    }

    fn shown_content(&self, is_known: &dyn Fn(NodeId, u64) -> bool) -> Option<(Instant, Vec<ShownContent>)> {
        self.frame();
        let ([layout, places], (at, count)) = (self.layout_number(), self.last_painted.get());
        let now = [count, layout, places];
        if self.searched.replace(now) == now {
            return None;
        }
        Some((at?, self.find_content(is_known)))
    }

    fn has_loads(&self) -> bool {
        self.network.has_loads()
    }

    fn take_loads(&self) -> Vec<Load> {
        self.network.take_loads()
    }

    fn font_faces(&self) -> Vec<Rc<FontFace>> {
        self.update_sheets();
        self.sheets.borrow().font_faces(self.root, self.current_viewport())
    }

    fn add_fonts(&self, faces: Vec<Rc<FontFace>>) {
        self.web_fonts.borrow_mut().add(faces);
    }

    fn change_font(&self, old: &Rc<FontFace>, new: &Rc<FontFace>) {
        self.web_fonts.borrow_mut().change(old, new);
    }

    fn load_font(&self, face: &Rc<FontFace>, data: Option<Vec<u8>>) {
        self.web_fonts.borrow_mut().load(face, data);
    }

    fn font_state(&self, face: &Rc<FontFace>) -> FontState {
        self.web_fonts.borrow_mut().state(face)
    }

    fn is_loading_fonts(&self) -> bool {
        self.web_fonts.borrow().is_pending()
    }

    fn has_fonts_for_text(&self) -> bool {
        self.frame();
        !self.web_fonts.borrow().is_pending()
    }

    fn has_style_pictures(&self) -> bool {
        self.update_styles();
        if !self.styles.borrow().map().all().any(|style| style.uses_picture_url()) {
            return true;
        }
        self.frame();
        !self.images.borrow().has_pending_style_pictures()
    }

    fn sheet(&self, node: NodeId) -> Option<Rc<ScriptSheet>> {
        self.complete_sheets();
        self.sheets.borrow_mut().script(node)
    }

    fn sheets(&self, root: NodeId) -> Vec<NodeId> {
        self.complete_sheets();
        self.sheets.borrow().nodes(Some(root).filter(|root| *root != self.root))
    }

    fn rules_changed(&self, sheet: &Rc<ScriptSheet>) {
        self.sheets.borrow_mut().rules_changed(sheet);
    }

    fn import(&self, around: Vec<Rc<ScriptSheet>>, rule: &Rc<SheetRule>) {
        self.sheets.borrow_mut().import(around, rule);
    }

    fn adopt_sheets(&self, root: NodeId, sheets: Vec<Rc<ScriptSheet>>) {
        self.sheets.borrow_mut().adopt(root, sheets);
    }

    fn register_property(&self, registration: Registration) -> bool {
        self.sheets.borrow_mut().register(registration)
    }

    fn viewport(&self) -> [f64; 2] {
        if let Some([width, height]) = self.window.get() {
            return [width.into(), height.into()];
        }
        let Viewport { width, height, .. } = self.current_viewport();
        [width.into(), height.into()]
    }

    fn resize(&self, [width, height]: [f64; 2]) {
        let size = Viewport { width: width as f32, height: height as f32, ..self.viewport.get() };
        self.viewport.set(size);
    }

    fn screen_size(&self) -> [f64; 2] {
        self.styled_viewport().window.map_or_else(|| self.viewport(), |size| size.map(f64::from))
    }

    fn device_pixel_ratio(&self) -> f64 {
        match self.around.as_ref().and_then(|(around, node)| Some((around.upgrade()?, *node))) {
            Some((around, node)) => around.device_pixel_ratio() * f64::from(around.zoom_of(node)),
            None => self.scale.get().into(),
        }
    }

    fn layout_number(&self) -> [u64; 2] {
        let number = self.laid().number;
        [number, self.scrolls.get() + self.turning.borrow().count]
    }

    fn hides(&self, node: NodeId) -> bool {
        self.own_style(node);
        // Only boxes that are next to an anchor may not show.
        let is_placed = {
            let styles = self.styles.borrow();
            let anchor = |id| styles.map().get(&id)?.anchor.as_ref();
            let document = self.document.borrow();
            document.flat_ancestors(node).filter_map(anchor).any(|anchor| anchor.is_placed())
        };
        if !is_placed {
            return false;
        }
        let laid = self.laid();
        laid.hides(&self.document.borrow(), node)
    }

    fn scroll_regions(&self) -> Vec<NodeId> {
        self.laid()
            .movers
            .movers
            .iter()
            .filter_map(|mover| mover.scroller()?.allows_user_scroll().then_some(mover.node?))
            .collect()
    }

    fn is_scroll_region(&self, node: NodeId) -> bool {
        self.laid().movers.of_node(node).is_some_and(|(_, region)| region.allows_user_scroll())
    }

    fn reading_scopes(&self) -> Vec<(NodeId, Vec<NodeId>)> {
        use spook_css::{Display, ReadingFlow};
        self.update_styles();
        let containers: Vec<_> = self
            .styles
            .borrow()
            .map()
            .reading_candidates()
            .filter_map(|(id, style)| {
                let flow = style.flex.reading_flow;
                let display = style.display;
                let active = match flow {
                    ReadingFlow::Normal => false,
                    ReadingFlow::SourceOrder => {
                        matches!(
                            display,
                            Display::Block
                                | Display::InlineBlock
                                | Display::FlowRoot
                                | Display::ListItem
                                | Display::Flex
                                | Display::InlineFlex
                        ) || display.is_grid()
                    }
                    ReadingFlow::FlexFlow | ReadingFlow::FlexVisual => {
                        matches!(display, Display::Flex | Display::InlineFlex)
                    }
                    ReadingFlow::GridRows | ReadingFlow::GridColumns | ReadingFlow::GridOrder => {
                        matches!(display, Display::Grid | Display::InlineGrid)
                    }
                    _ => display.is_grid_lanes(),
                };
                active.then_some((id, flow))
            })
            .collect();
        if containers.is_empty() {
            return Vec::new();
        }
        let laid = self.laid();
        let document = self.document.borrow();
        let styles = self.styles.borrow();
        let map = styles.map();
        let mut scopes = Vec::new();
        for (id, flow) in containers {
            let Some(fragment) = laid.find(&document, id) else { continue };
            let mut ranks = HashMap::new();
            if flow != ReadingFlow::SourceOrder
                && let Some(items) = fragment.children.reading_items()
            {
                ranks.extend(items.iter().copied().enumerate().map(|(i, node)| (node, i)));
            }
            // A contents wrapper occupies its first ordered child's position.
            // Slots distribute their children directly into the surrounding scope.
            let mut groups = Vec::new();
            let mut pending = vec![id];
            while let Some(parent) = pending.pop() {
                let mut children = Vec::new();
                let mut open: Vec<_> = document.flat_children(parent).collect();
                open.reverse();
                while let Some(child) = open.pop() {
                    if map.get(&child).is_some_and(|s| s.display == Display::Contents) {
                        if document.element(child).is_some_and(|e| e.is_html("slot")) {
                            let from = open.len();
                            open.extend(document.flat_children(child));
                            open[from..].reverse();
                            continue;
                        }
                        pending.push(child);
                    }
                    children.push(child);
                }
                groups.push((parent, children));
            }
            let mut first = HashMap::new();
            for (parent, mut children) in groups.into_iter().rev() {
                let key = |child: &NodeId| {
                    first.get(child).copied().unwrap_or_else(|| {
                        (
                            map.get(child).map_or(0, |s| s.flex.reading_order),
                            ranks.get(child).copied().unwrap_or(usize::MAX),
                        )
                    })
                };
                children.sort_by_key(key);
                if let Some(rank) = children.first().map(key) {
                    first.insert(parent, rank);
                }
                scopes.push((parent, children));
            }
        }
        scopes
    }

    fn boxes(&self, node: NodeId) -> Vec<Rect> {
        let laid = self.laid();
        let boxes = laid.places(&self.document.borrow(), node);
        if boxes.is_empty() {
            let document = self.document.borrow();
            let is_svg = document.element(node).is_some_and(|e| e.namespace == Namespace::Svg);
            drop(document);
            return if is_svg { self.svg_box(node).into_iter().collect() } else { Vec::new() };
        }
        boxes.iter().map(|place| laid.on_window(place, self.scroll.get())).collect()
    }

    fn measured_boxes(&self, node: NodeId) -> Vec<Rect> {
        self.look_at_held();
        let Some(laid) = self.laid_unseen(node, false) else { return Embedder::boxes(self, node) };
        let boxes = laid.places(&self.document.borrow(), node);
        boxes.iter().map(|place| laid.on_window(place, self.scroll.get())).collect()
    }

    fn plain_boxes(&self, node: NodeId) -> Vec<Rect> {
        self.look_at_held();
        let places = self.laid_for(node).places(&self.document.borrow(), node);
        if places.is_empty() {
            return Embedder::boxes(self, node);
        }
        let plain = |place: &Placed| {
            let ([x, y], [width, height]) = (place.corner.map(f64::from), place.size.map(f64::from));
            Rect { x, y, width, height }
        };
        places.iter().map(plain).collect()
    }

    fn has_caret(&self) -> bool {
        self.has_caret.get()
    }

    fn text_at(&self, x: f64, y: f64) -> Option<TextPlace> {
        self.text_place(x as f32, y as f32)
    }

    fn control_text_at(&self, node: NodeId, x: f64, y: f64) -> Option<u32> {
        self.text_offset(node, x as f32, y as f32)
    }

    fn has_text_at(&self, node: NodeId, x: f64, y: f64) -> bool {
        self.is_over_text(node, [x as f32, y as f32])
    }

    fn selected_areas(&self, control: NodeId) -> Vec<Rect> {
        let laid = self.laid();
        let editing = {
            let document = self.document.borrow();
            let root = laid.tree.root.as_ref();
            root.and_then(|root| controls::editing(&document, root, &self.fonts))
        };
        let Some(editing) = editing.filter(|editing| editing.node == control) else { return Vec::new() };
        let Some(own) = self.boxes(control).first().copied() else { return Vec::new() };
        let area = |[x, y, width, height]: &[f32; 4]| Rect {
            x: own.x + f64::from(x - editing.shift[0]),
            y: own.y + f64::from(y - editing.shift[1]),
            width: f64::from(*width),
            height: f64::from(*height),
        };
        editing.selection.iter().map(area).collect()
    }

    fn show_dragged(&self, areas: &[Rect], from: [f64; 2]) {
        self.keep_dragged(areas, from);
    }

    fn move_dragged(&self, to: Option<[f64; 2]>) {
        self.drag_to(to);
    }

    fn show_drop_caret(&self, at: Option<Point>) {
        self.set_drop_caret(at);
    }

    fn number_step_at(&self, node: NodeId, x: f64, y: f64) -> Option<bool> {
        self.is_in_upper_half(node, [x, y], controls::stepper)
    }

    fn is_picker_sign_at(&self, node: NodeId, x: f64, y: f64) -> bool {
        let is_dated = self.document.borrow().element(node).is_some_and(Element::is_dated);
        is_dated && self.is_in_upper_half(node, [x, y], controls::sign).is_some()
    }

    fn slider_at(&self, node: NodeId, x: f64, y: f64) -> Option<(f64, f64)> {
        // The thumb's size also depends on paint-only changes to appearance.
        let laid = self.lay_out(true);
        let (fragment, matrix, link) = laid.locate(&self.document.borrow(), node)?;
        let [a, b, c, d, e, f] = geometry::invert(matrix)?;
        let [left, top] = laid.movers.on_window(link, self.scroll.get());
        let (x, y) = (x as f32 - left, y as f32 - top);
        let point = [a * x + c * y + e, b * x + d * y + f];
        controls::Track::new(fragment).position(point)
    }

    fn image_coordinate(&self, node: NodeId, x: f64, y: f64) -> Option<[i32; 2]> {
        let (x, y) = (x as f32, y as f32);
        let hit = self.hit_in(x, y).filter(|(target, _)| *target == node);
        let laid = self.laid();
        let place = laid.place(&self.document.borrow(), node)?;
        let style = self.styles.borrow().map().get(&node).cloned()?;
        let ([left, top], _) = content_box(&place, &style);
        let [across, down] = match hit {
            Some((_, point)) => point,
            None => {
                // A dispatched event need not be on the topmost element.
                let rect = laid.on_window(&place, self.scroll.get());
                let (u, v) = (x - rect.x as f32, y - rect.y as f32);
                if !(0.0..=place.size[0]).contains(&u) || !(0.0..=place.size[1]).contains(&v) {
                    return None;
                }
                [u, v]
            }
        };
        Some([across - left, down - top].map(|n| (n / style.whole_zoom()).round() as i32))
    }

    fn can_select(&self, node: NodeId) -> bool {
        self.allows_selecting(node)
    }

    fn text_unit(&self, at: Point, unit: TextUnit) -> Option<(Point, Point)> {
        self.unit_around(at, unit)
    }

    fn text_step(&self, from: Point, step: TextStep, forward: bool) -> Option<Point> {
        self.step_from(from, step, forward)
    }

    fn caret_beside(&self, host: NodeId, hidden: NodeId) -> Option<Point> {
        self.beside_hidden(host, hidden)
    }

    fn selected_text(&self, start: Point, end: Point) -> Option<String> {
        Some(self.text_between(start, end))
    }

    fn set_composing(&self, range: Option<Rc<LiveRange>>) {
        self.composing.replace(range);
    }

    fn set_selection(&self, range: Option<Rc<LiveRange>>) {
        *self.selection.borrow_mut() = range;
        self.signal.wake();
    }

    fn set_highlight_registry(&self, registry: Rc<HighlightRegistry>) {
        self.custom_highlights.replace(Some(registry));
    }

    fn reveal_text(&self, at: Point) {
        self.bring_near(at.0);
        let laid = self.laid();
        if let Some((_, link)) = self.text_rect(&laid, at) {
            let rect = || self.text_rect(&laid, at).map_or(Rect::default(), |(rect, _)| rect);
            let place = Placement::Physical([Alignment::Nearest; 2]);
            self.bring(link, None, &rect, Edges::all(4.0), place, Behavior::Instant);
        }
    }

    fn text_boxes(&self, node: NodeId, part: Range<u32>) -> Vec<Rect> {
        let parent = {
            let document = self.document.borrow();
            let is_svg = |n: &NodeId| document.element(*n).is_some_and(|e| e.namespace == Namespace::Svg);
            document.parent(node).filter(is_svg)
        };
        let Some(parent) = parent else { return self.text_areas(node, part) };
        let letters =
            self.ask(parent, |scene, placed| scene.letters(parent, placed.view)).unwrap_or_default();
        let matrix = self.svg_matrix_of(parent, true);
        let mut found: Vec<[f32; 4]> = Vec::new();
        for letter in letters.iter().flatten() {
            if letter.origin.0 != node || !part.contains(&(letter.origin.1 as u32)) {
                continue;
            }
            let area = spook_svg::bounds_of(letter.corners.map(|corner| spook_svg::place(matrix, corner)));
            // Those that are next to each other on a line share a box.
            match found.last_mut() {
                Some(last)
                    if (last[1] - area[1]).abs() < 0.01
                        && (last[3] - area[3]).abs() < 0.01
                        && ((last[0] + last[2] - area[0]).abs() < 0.01
                            || (area[0] + area[2] - last[0]).abs() < 0.01
                            || (last[0] - area[0]).abs() < 0.01) =>
                {
                    *last = spook_svg::union(Some(*last), Some(area)).unwrap_or(area);
                }
                _ => found.push(area),
            }
        }
        found.into_iter().map(svg_queries::rect).collect()
    }

    fn borders(&self, node: NodeId) -> [f64; 4] {
        let place = self.laid_for(node).place(&self.document.borrow(), node);
        let Some(place) = place else { return [0.0; 4] };
        let border = place.border;
        [border.top, border.right, border.bottom, border.left].map(f64::from)
    }

    fn scroll_size(&self, node: NodeId) -> [f64; 2] {
        let laid = self.laid_unseen(node, true).unwrap_or_else(|| self.settled());
        // One line does not scroll for the sake of its placeholder.
        let is_still = {
            let document = self.document.borrow();
            document.element(node).is_some_and(|element| element.is_html("input"))
                && spook_layout::control_text(&document, node).is_some_and(|shown| shown.is_placeholder)
        };
        if is_still && let Some(fragment) = laid.find(&self.document.borrow(), node) {
            let (rect, border) = (fragment.rect, fragment.border);
            let inside = [rect.width - border.left - border.right, rect.height - border.top - border.bottom];
            return inside.map(f64::from);
        }
        if let Some((_, scroller)) = laid.movers.of_node(node) {
            let [across, down] = scroller.beyond;
            return [scroller.port.width + across, scroller.port.height + down].map(f64::from);
        }
        let fragment = laid.find(&self.document.borrow(), node);
        fragment.map_or([0.0; 2], |fragment| geometry::scroll_size(fragment).map(f64::from))
    }

    fn is_out_of_sight(&self, node: NodeId, named: &[NodeId]) -> bool {
        self.is_out_of_sight(node, named)
    }

    fn svg_unit(&self, node: Option<NodeId>, unit: &str, side: Side) -> f64 {
        self.unit(node, unit, side).into()
    }

    fn svg_bounds(&self, node: NodeId, strokes: bool) -> Rect {
        let bounds = self.ask(node, |scene, placed| scene.script_bounds(node, placed.view, strokes));
        svg_queries::rect(bounds.unwrap_or_default())
    }

    fn svg_matrix(&self, node: NodeId, to_page: bool) -> [f64; 6] {
        self.svg_matrix_of(node, to_page).map(f64::from)
    }

    fn svg_outline(&self, node: NodeId) -> Vec<OutlineCommand> {
        self.ask(node, |scene, placed| scene.outline(node, placed.view)).unwrap_or_default()
    }

    fn svg_contains(&self, node: NodeId, point: [f64; 2], on_line: bool) -> bool {
        let point = point.map(|n| n as f32);
        self.ask(node, |scene, placed| scene.contains(node, placed, point, on_line)).unwrap_or(false)
    }

    fn svg_letters(&self, node: NodeId) -> Vec<Option<SvgLetter>> {
        let letters = self.ask(node, |scene, placed| scene.letters(node, placed.view)).unwrap_or_default();
        letters.into_iter().map(|letter| letter.map(svg_queries::letter)).collect()
    }

    fn svg_touching(&self, svg: NodeId, area: Rect, enclosed: bool) -> Vec<NodeId> {
        let area = [area.x, area.y, area.width, area.height].map(|n| n as f32);
        self.ask(svg, |scene, placed| scene.touching(svg, placed.content(scene), area, enclosed))
            .unwrap_or_default()
    }

    fn page_size(&self) -> [f64; 2] {
        let Viewport { width, height, .. } = self.current_viewport();
        let [across, down] = self.ranged().movers.range.map(|[least, most]| most - least);
        [width + across, height + down].map(f64::from)
    }

    fn scroll(&self) -> [f64; 2] {
        self.scroll.get().map(f64::from)
    }

    fn settled_scroll(&self) -> [f64; 2] {
        // Content may be gone, or snap to another place.
        self.laid();
        self.scroll()
    }

    fn scroll_to(&self, scrolling: Scrolling) {
        self.scroll_with(None, scrolling);
    }

    fn scroll_offset(&self, node: NodeId) -> [f64; 2] {
        let laid = self.laid_unseen(node, true).unwrap_or_else(|| self.laid());
        match laid.movers.of_node(node) {
            Some(_) => self.offset(Some(node)).map(f64::from),
            None => [0.0; 2],
        }
    }

    fn scroll_element(&self, node: NodeId, scrolling: Scrolling) {
        self.scroll_with(Some(node), scrolling);
    }

    fn unscrolled_box(&self, node: NodeId) -> Option<Rect> {
        let laid = self.laid_for(node);
        let place = laid.place(&self.document.borrow(), node)?;
        let [x, y] = laid.movers.moved(place.link, true).map(f64::from);
        let ([left, top], [width, height]) = (place.corner.map(f64::from), place.size.map(f64::from));
        Some(Rect { x: left + x, y: top + y, width, height })
    }

    fn has_scrolled(&self) -> bool {
        if self.snap_events.borrow().has_pending() {
            return true;
        }
        let [scrolled, resting] = &*self.scrolled.borrow();
        !scrolled.is_empty() || resting.iter().any(|&node| self.scroll_finished(node))
    }

    fn take_scrolled(&self) -> [Vec<Option<NodeId>>; 2] {
        let [scrolled, resting] = &mut *self.scrolled.borrow_mut();
        // Whoever measures a box by showing it for a moment did not scroll. If that
        // was told, pages that do so when they hear of it would never stop.
        for Stayed { node, from, is_resting } in self.stayed.take() {
            if self.offset(node) == from {
                scrolled.retain(|other| *other != node);
                resting.retain(|other| is_resting || *other != node);
            }
        }
        // Keep unfinished targets queued even on frames with no new movement.
        let ended: Vec<_> = resting.extract_if(.., |node| self.scroll_finished(*node)).collect();
        if !ended.is_empty() && self.laid.borrow().as_ref().is_some_and(|laid| laid.movers.has_placed()) {
            // Boxes next to others may look different now.
            self.scrolls.set(self.scrolls.get() + 1);
        }
        [std::mem::take(scrolled), ended]
    }

    fn take_near_changes(&self) -> Vec<(NodeId, bool)> {
        self.stop_seeking();
        if self.styles.borrow().has_near_changes() {
            self.styles.borrow_mut().take_near_changes()
        } else {
            Vec::new()
        }
    }

    fn take_snap_changes(
        &self,
        moved: &[Option<NodeId>],
        ended: &[Option<NodeId>],
    ) -> Vec<spook_bindings::SnapChange> {
        let mut events = self.snap_events.borrow_mut();
        let laid = self.laid.borrow();
        let Some(laid) = laid.as_ref() else { return events.take() };
        let document = self.document.borrow();
        let (rank, holds) = (Self::snap_rank(&document), Self::holds(&document));
        let order = Order { rank: &rank, holds: &holds };
        for (nodes, settled) in [(moved, false), (ended, true)] {
            for &node in nodes {
                let snaps = match node {
                    Some(node) => laid.movers.of_node(node).and_then(|(_, s)| s.snaps.as_ref()),
                    None => laid.movers.snaps.as_ref(),
                };
                let Some(snaps) = snaps else { continue };
                let at = self.offset(node);
                let to = if settled {
                    at
                } else {
                    // Predict the destination, not intermediate stops passed by a glide.
                    snaps.place(Aim { from: at, to: self.destination(node), is_directed: false })
                };
                let chosen = events.chosen(node);
                events.update(node, snaps.targets(to, &order, chosen), settled);
            }
        }
        events.take()
    }

    fn element_at(&self, x: f64, y: f64) -> Option<NodeId> {
        let [width, height] = Embedder::viewport(self);
        if !(x >= 0.0 && y >= 0.0 && x < width && y < height) {
            return None;
        }
        self.hit(x as f32, y as f32).or_else(|| {
            let document = self.document.borrow();
            document.children(self.root).find(|n| document.element(*n).is_some())
        })
    }

    fn elements_at(&self, x: f64, y: f64) -> Vec<NodeId> {
        let [width, height] = Embedder::viewport(self);
        let is_inside = x >= 0.0 && y >= 0.0 && x < width && y < height;
        if is_inside { self.hit_all(x as f32, y as f32) } else { Vec::new() }
    }

    fn target_at(&self, x: f64, y: f64) -> Option<NodeId> {
        let inside = self.element_at(x, y)?;
        let Some((child, [x, y])) = self.child_at(x as f32, y as f32) else { return Some(inside) };
        child.target_at(x.into(), y.into()).or(Some(inside))
    }

    fn marker_owner_at(&self, target: NodeId, x: f64, y: f64) -> Option<(NodeId, Option<usize>)> {
        let style = self.style_of(target)?;
        let parts = style.parts.as_ref()?;
        parts.scroll_marker.as_ref().or(parts.column_marker.as_ref())?;
        let (node, _, owner) = self.hit_detail(x as f32, y as f32)?;
        let crate::hits::MarkerHit::Marker(host, column) = owner? else { return None };
        (node == target).then_some((host, column))
    }

    fn is_on_default_summary(&self, details: NodeId, x: f64, y: f64) -> bool {
        let hit = self.hit_detail(x as f32, y as f32);
        hit.is_some_and(|(node, _, part)| node == details && part == Some(crate::hits::MarkerHit::Summary))
    }

    fn current_marker(&self, targets: &[NodeId]) -> Option<NodeId> {
        self.update_styles();
        let styles = self.styles.borrow();
        targets.iter().copied().find(|id| styles.map().is_current_marker(*id))
    }

    fn activate_marker(&self, host: NodeId, target: NodeId) {
        self.pin(host, markers::Marker::Element(target));
    }

    fn marker_columns(&self, host: NodeId) -> Vec<Vec<NodeId>> {
        self.column_members(host)
    }

    fn activate_column(&self, host: NodeId, index: usize) -> bool {
        self.scroll_to_column(host, index)
    }

    fn computed_value(&self, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String> {
        // What is about a part of it goes by more than its own style.
        let style = &if pseudo.is_none() { self.own_style(node) } else { self.style_of(node) }?;
        let has_used = |sides: &Vec<String>| {
            // What layout makes of these is known for each side.
            sides.len() == 2 || matches!(property, "margin" | "padding" | "inset")
        };
        if let Some(sides) = side_names(property).filter(has_used) {
            let values: Option<_> =
                sides.iter().map(|side| self.computed_value(node, pseudo, side)).collect();
            return values.map(|values| join_values(property, values));
        }
        let property = &*style.placed_name(property);
        if let Some(pseudo) = pseudo {
            if pseudo.trim_start_matches(':') == "scroll-marker" {
                let document = self.document.borrow();
                let styles = self.styles.borrow();
                let owner = document.flat_ancestors(node).skip(1).find_map(|ancestor| {
                    let style = styles.map().get(&ancestor)?;
                    (style.overflow_x.scrolls() || style.overflow_y.scrolls()).then_some(style)
                });
                let owner = owner.filter(|s| s.scroll.marker_group.enabled())?;
                if property == "interactivity" {
                    let marker = style.parts.as_ref()?.scroll_marker.as_ref()?;
                    return Some(if owner.marker_is_inert(marker) { "inert" } else { "auto" }.to_owned());
                }
            }
            let highlight = match pseudo.trim_start_matches(':') {
                "selection" => Some(None),
                "target-text" => Some(Some("")),
                name => name.strip_prefix("highlight(").and_then(|s| s.strip_suffix(')')).map(Some),
            };
            if let Some(name) = highlight
                && matches!(
                    property,
                    "color"
                        | "background-color"
                        | "text-shadow"
                        | "text-underline-offset"
                        | "text-decoration-thickness"
                )
            {
                let units = |font: &_, unit| self.fonts.unit(font, unit);
                let (styles, document) = (self.styles.borrow(), self.document.borrow());
                let paint = match name {
                    // Names of others are not empty.
                    Some("") => styles.target_text_paint(&document, node, &units),
                    name => styles.highlight_paint(&document, node, name, &units),
                };
                let (ink, background) = paint.as_ref().map_or((None, None), |own| (own.ink, own.background));
                return match property {
                    "color" => Some(spook_css::color_text(ink.unwrap_or(style.color))),
                    "background-color" => {
                        Some(spook_css::color_text(background.unwrap_or(Color::TRANSPARENT)))
                    }
                    "text-shadow" => {
                        Some(paint.map_or_else(|| "none".to_owned(), |paint| paint.shadow_text(style.color)))
                    }
                    _ => paint.map_or_else(|| Some("auto".to_owned()), |paint| paint.line_text(property)),
                };
            }
            let parts = style.parts.as_ref();
            let part = match pseudo.trim_start_matches(':') {
                "before" => parts.and_then(|p| p.before.clone()),
                "after" => parts.and_then(|p| p.after.clone()),
                "marker" => parts.and_then(|p| p.marker.clone()),
                "scroll-marker" => parts.and_then(|p| p.scroll_marker.clone()),
                "scroll-marker-group" => parts.and_then(|p| p.scroll_marker_group.clone()),
                "backdrop" => parts.and_then(|p| p.backdrop.clone()),
                "first-letter" => parts.and_then(|p| p.first_letter.clone()),
                "first-line" => parts.and_then(|p| p.first_line.clone()),
                "details-content" => parts.and_then(|p| p.details_content.clone()),
                "picker(select)" => parts.and_then(|p| p.picker.clone()),
                "picker-icon" => parts.and_then(|p| p.picker_icon.clone()),
                "checkmark" => parts.and_then(|p| p.checkmark.clone()),
                "placeholder" | "-webkit-input-placeholder" => parts.and_then(|p| p.placeholder.clone()),
                "-webkit-slider-runnable-track" => parts.and_then(|p| p.slider_track.clone()),
                "-webkit-slider-thumb" => parts.and_then(|p| p.slider_thumb.clone()),
                "file-selector-button" | "-webkit-file-upload-button" => {
                    parts.and_then(|p| p.file_button.clone())
                }
                name if name.starts_with("view-transition") => {
                    let part = self.transition_style(node, name);
                    if property == "transform"
                        && let Some(style) = &part
                    {
                        let viewport = self.current_viewport();
                        return Some(style.without_zoom().transform_text([viewport.width, viewport.height]));
                    }
                    part
                }
                _ => None,
            };
            let boxless = match pseudo.trim_start_matches(':') {
                "before" => Some(PseudoElement::Before),
                "after" => Some(PseudoElement::After),
                "scroll-marker" => Some(PseudoElement::ScrollMarker),
                _ => None,
            };
            let part = match (part, boxless) {
                (None, Some(_)) if property == "content" => return Some("none".to_owned()),
                // Rules can be about it even if it has no box.
                (None, Some(part)) => self.style_with((node, Some(part)), &[]),
                (part, _) => part,
            };
            let part = part.unwrap_or_else(|| Rc::new(ComputedStyle::inheriting(style)));
            let part = self.anchored_style(node, &part).unwrap_or(part);
            return part.without_zoom().value_text(property);
        }
        if property == "transform-origin" {
            return Some(self.origin(node, style));
        }
        let anchored = self.anchored_style(node, style);
        let style = anchored.as_ref().unwrap_or(style);
        let used = self.used_value(node, style, property).or_else(|| self.svg_size(node, style, property));
        let value = used.or_else(|| style.without_zoom().value_text(property))?;
        Some(if value.contains("url(") { self.with_whole_addresses(&value) } else { value })
    }

    fn computed_style_text(&self, node: NodeId, property: &str) -> Option<String> {
        let style = self.style_of(node)?.without_zoom();
        if let Some(sides) = side_names(property).filter(|sides| sides.len() == 2) {
            let values: Option<_> = sides.iter().map(|side| self.computed_style_text(node, side)).collect();
            return values.map(|values| join_values(property, values));
        }
        let property = &*style.placed_name(property);
        if property == "transform"
            && let Some(text) = style.typed_transform()
        {
            return Some(text);
        }
        if property == "line-height"
            && let Some(text) = style.typed_line_height()
        {
            return Some(text);
        }
        if let Some(text) = style.typed_border_width(property) {
            return Some(text);
        }
        if property == "transform-origin" {
            let document = self.document.borrow();
            let shape =
                document.element(node).is_some_and(|e| e.namespace == Namespace::Svg && e.name != "svg");
            return Some(style.typed_transform_origin(shape));
        }
        let value = style.value_text(property)?;
        Some(if value.contains("url(") { self.with_whole_addresses(&value) } else { value })
    }

    fn zoom(&self, node: NodeId) -> f64 {
        self.zoom_of(node).into()
    }

    fn settle_styles(&self) {
        self.update_styles();
        self.follow_transition();
    }

    fn settle_places(&self) {
        self.look_near();
        self.remember_sizes();
        if !self.remembered.borrow().is_empty() {
            self.laid();
            self.remembered.borrow_mut().values_mut().for_each(Known::show);
        }
        self.sample(true);
        self.children().iter().for_each(|child| child.settle_places());
    }

    fn layout_style(&self, node: NodeId) -> Option<Rc<ComputedStyle>> {
        self.own_style(node)
    }

    fn uses_base_select(&self) -> bool {
        self.update_styles();
        self.styles.borrow().uses_base_select()
    }

    fn is_skipped(&self, node: NodeId) -> bool {
        // Those around it are kept if it is.
        self.own_style(node);
        self.styles.borrow().map().is_skipped(&self.document.borrow(), node)
    }

    fn hidden_ancestor(&self, node: NodeId) -> Option<NodeId> {
        // Style is enough here. Looking up each ancestor's computed values
        // separately would repeat style and layout work on every key.
        self.update_styles();
        let document = self.document.borrow();
        let styles = self.styles.borrow();
        let mut hidden = None;
        let mut visible = false;
        let mut root = node;
        for outer in document.flat_ancestors(node) {
            let inner = std::mem::replace(&mut root, outer);
            let Some(style) = styles.map().get(&outer) else { continue };
            visible |= style.visible;
            if !visible || style.display == Display::None || style.skips_content() {
                hidden = Some(outer);
            } else if inner != outer && style.folds_away(&document, inner) {
                hidden = Some(inner);
            }
        }
        // An unassigned child or superseded slot fallback has a DOM
        // parent, but its flat ancestors never reach the document.
        if document.parent(root).is_some() { Some(root) } else { hidden }
    }

    fn holds_absolute(&self, node: NodeId) -> bool {
        self.style_of(node).is_some_and(|style| style.contains_absolute())
    }

    fn holds_fixed(&self, node: NodeId) -> bool {
        self.style_of(node).is_some_and(|style| style.contains_fixed())
    }

    fn animations(&self) -> Option<&RefCell<Animations>> {
        Some(&self.motion.animations)
    }

    fn style_with(&self, target: Target, more: &[spook_css::Declaration]) -> Option<Rc<ComputedStyle>> {
        self.update_styles();
        if let (node, Some(part)) = target
            && more.is_empty()
            && let Some(style) = self.still_style(node, part)
        {
            return Some(style.without_zoom());
        }
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        self.styles
            .borrow()
            .with_declarations(&self.document.borrow(), target, more, &units)
            .as_ref()
            .map(ComputedStyle::without_zoom)
    }

    fn is_set_by_page(&self, node: NodeId, property: spook_css::Longhand) -> bool {
        self.update_styles();
        self.styles.borrow().is_set_by_page(node, property)
    }

    fn style_up_to(&self, node: NodeId, animation: &Handle) -> Option<Rc<ComputedStyle>> {
        self.update_styles();
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let effects = self.motion.animations.borrow().effects_up_to(animation, node);
        self.styles
            .borrow()
            .with_effects(&self.document.borrow(), node, effects, &units)
            .as_ref()
            .map(ComputedStyle::without_zoom)
    }

    fn capture_transition(&self) -> bool {
        View::capture_transition(self)
    }

    fn activate_transition(&self, index: &mut dyn FnMut(&str) -> Option<u16>) -> bool {
        self.show_transition(index)
    }

    fn transition_running(&self) -> bool {
        View::transition_running(self)
    }

    fn transition_holds(&self) -> bool {
        View::transition_holds(self)
    }

    fn end_transition(&self) {
        View::end_transition(self);
    }

    fn navigation_types(&self) -> Option<Vec<String>> {
        let engine = self.sheets.borrow_mut().engine(self.root);
        engine.navigation_types(self.current_viewport())
    }

    fn capture_for_next(&self, since: Instant) -> bool {
        View::capture_for_next(self, since)
    }

    fn take_captured(&self) -> Option<Box<dyn Any>> {
        self.captured.take().map(|captured| captured as Box<dyn Any>)
    }

    fn give_captured(&self, captured: Box<dyn Any>) {
        self.captured.set(captured.downcast().ok());
    }

    fn use_captured(&self) -> bool {
        View::use_captured(self)
    }

    fn settle_timelines(&self) {
        self.update_styles();
        self.follow_names();
    }

    fn add_timeline(&self, line: &Rc<Line>) {
        self.sample_line(line);
    }

    fn timeline_source(&self, line: &Line) -> Option<Option<NodeId>> {
        self.source_of(&self.laid(), line)
    }

    fn animate(&self, now: f64) -> Vec<spook_animation::Event> {
        self.sample(false);
        let events = self.motion.advance(now);
        if let Some(next) = self.next_step() {
            self.wake_at(next);
        }
        events
    }

    fn unanimated_value(&self, node: NodeId, property: &str, value: Option<&str>) -> Option<String> {
        self.update_styles();
        let document = self.document.borrow();
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let value = value.map(|value| (property, value));
        self.styles.borrow().unanimated(&document, node, value, &units)?.without_zoom().value_text(property)
    }

    fn custom_properties(&self, node: NodeId) -> Vec<String> {
        self.style_of(node).map(|style| style.custom_names()).unwrap_or_default()
    }

    fn matches_media(&self, query: &str) -> bool {
        media_matches(query, self.current_viewport())
    }

    fn preferences(&self) -> [bool; 5] {
        let Viewport { dark, needs, paper, .. } = self.current_viewport();
        [dark, needs.less_motion, needs.more_contrast, paper.is_some(), needs.forced_colors]
    }

    fn picture_choice(&self, node: NodeId) -> Option<PictureChoice> {
        let document = self.document.borrow();
        let base = loader::base(&document, self.root, self.url.borrow().as_ref(), self.encoding.get());
        self.choice(&document, base.as_ref(), node, &mut self.images.borrow_mut())
    }

    fn next_choice(&self, node: NodeId) -> Option<PictureChoice> {
        self.picture_choice(node)?;
        self.choices.borrow_mut().take_next(node)
    }

    fn choose_picture(&self, set: &str, sizes: &str, fallback: Option<&str>) -> Option<PictureChoice> {
        responsive::choose_set(set, sizes, fallback, self.screen())
    }

    fn fit_picture(&self, node: NodeId, width: f64) {
        self.choices.borrow_mut().fit(&self.document.borrow(), node, width, self.screen());
    }

    fn initial_picture_width(&self, node: NodeId, width: f64) {
        self.choices.borrow_mut().initial_width(&self.document.borrow(), node, width, self.screen());
    }

    fn choices_changed(&self, node: NodeId) {
        self.choices.borrow_mut().forget(node);
    }

    fn unchanged_replacement(&self, node: NodeId) -> Option<PictureChoice> {
        self.choices.borrow().unchanged_replacement(&self.document.borrow(), node, self.screen())
    }

    fn discard_picture_size(&self, node: NodeId) {
        self.image_sizes.borrow_mut().remove(&node);
    }

    fn partial_picture_size(&self, node: NodeId, source: &PictureSource, density: f64) -> Option<[f64; 2]> {
        let size = self.images.borrow().partial_size(source)?;
        // A displayed image remains current until its replacement decodes.
        if let Some(current) = self.image_sizes.borrow().get(&node) {
            return Some([current.width?, current.height?].map(|side| f64::from(side).round()));
        }
        Some(size.map(|side| (f64::from(side) / density).round()))
    }

    fn picture(&self, source: &PictureSource) -> PictureState {
        match self.images.borrow_mut().get(source) {
            Status::Loading => PictureState::Loading,
            Status::Failed => PictureState::Failed,
            Status::Loaded(image, _) => {
                let [width, height] = image.default_size().map(|length| length.round() as u32);
                PictureState::Loaded(width, height)
            }
        }
    }

    fn has_picture(&self, source: &PictureSource) -> bool {
        matches!(self.images.borrow().known(source), Some(Status::Loaded(..)))
    }

    fn picture_loading(&self, source: &PictureSource) -> bool {
        matches!(self.images.borrow().known(source), Some(Status::Loading))
    }

    fn picture_failed(&self, source: &PictureSource) -> bool {
        matches!(self.images.borrow().known(source), Some(Status::Failed))
    }

    fn picture_size(&self, source: &PictureSource, density: f64) -> Option<[f64; 2]> {
        let Some(Status::Loaded(image, _)) = self.images.borrow().known(source) else { return None };
        let size = Image::Dense(image.into(), density as f32).default_size();
        Some(size.map(|length| f64::from(length).round()))
    }

    fn picture_for(&self, source: &PictureSource, cause: Cause) -> PictureState {
        self.images.borrow_mut().get_again(source, cause);
        self.picture(source)
    }

    fn give_picture(&self, source: &PictureSource, response: Response) {
        self.images.borrow_mut().give(source, response);
    }

    fn fonts(&self) -> Rc<Fonts> {
        self.web_fonts.borrow().activate();
        self.fonts.clone()
    }

    fn pixels(
        &self,
        node: Option<NodeId>,
        source: &PictureSource,
        scale: &dyn Fn([f64; 2]) -> f64,
    ) -> Option<Pixels> {
        let Status::Loaded(mut image, is_shared) = self.images.borrow_mut().get(source) else { return None };
        if let Some(node) = node.filter(|_| is_shared)
            && matches!(&image, Image::Bitmap(bitmap) if bitmap.is_turned())
            && self.computed_value(node, None, "image-orientation").as_deref() == Some("none")
        {
            image = image.unturned();
        }
        let (picture, size) = match &image {
            // Scripts get the picture that is there for others:
            // <https://html.spec.whatwg.org/multipage/canvas.html#drawing-images>
            Image::Bitmap(_) | Image::Reel(_) => {
                let bitmap = image.still()?;
                let picture = surface::Picture::of(bitmap);
                (picture, bitmap.natural_size().map(f64::from))
            }
            Image::Vector(vector) => vector.pixels(scale)?,
            Image::Surface(_) | Image::Film(..) | Image::Dense(..) | Image::Awaited(_) | Image::Held(..) => {
                return None;
            }
        };
        Some(Pixels { picture, size, is_shared })
    }

    fn canvas_filter(
        &self,
        canvas: NodeId,
        filters: &Arc<[Filter<f32>]>,
        color: Color,
        ([width, height], is_clean): ([f32; 2], bool),
    ) -> Option<Vec<DisplayItem>> {
        self.update_styles();
        let document = self.document.borrow();
        // One that is not in the document still finds what is.
        let from = if document.is_connected(canvas) { canvas } else { self.root };
        let mut groups = Vec::new();
        let area = [0.0, 0.0, width, height];
        let count = self.with_scene(&document, |scene, _| {
            spook_svg::push_filters(scene, from, filters, color, (area, !is_clean), &mut groups)
        });
        (count > 0).then_some(groups)
    }

    fn show_surface(&self, node: NodeId, surface: &SharedSurface) {
        let mut surfaces = self.surfaces.borrow_mut();
        surfaces.retain(|_, surface| surface.strong_count() > 0);
        surfaces.insert(node, Arc::downgrade(surface));
        // It may have another size now.
        self.seen_images.set(u64::MAX);
        self.surface_changed();
    }

    fn show_film(&self, node: NodeId, film: Option<(spook_media::Screen, [u32; 2])>) {
        let mut films = self.films.borrow_mut();
        films.retain(|_, (screen, _)| !screen.is_over());
        match film {
            Some(film) => _ = films.insert(node, film),
            None => _ = films.remove(&node),
        }
        drop(films);
        self.surface_resized();
    }

    fn show_captions(&self, node: NodeId, cues: Vec<(spook_html::webvtt::Caption, spook_css::CueClasses)>) {
        if self.decks.borrow_mut().set_captions(node, cues) {
            self.decks_version.set(self.decks_version.get() + 1);
            self.surface_changed();
        }
    }

    fn show_controls(&self, node: NodeId, look: Option<Look>) {
        let mut overlays = self.decks.borrow_mut();
        let decks = &mut overlays.controls;
        let old = decks.get(&node).copied();
        let new = look.map(|look| {
            let used = old.and_then(|deck| deck.used);
            let is_used = used.is_some_and(|used| used.elapsed() < deck::STAY);
            Deck { look, shows: !(look.is_film && look.is_playing) || is_used, used }
        });
        if new == old {
            return;
        }
        match new {
            Some(new) => _ = decks.insert(node, new),
            None => _ = decks.remove(&node),
        }
        let is_seen = |deck: Option<Deck>| deck.filter(|deck| deck.shows).map(|deck| deck.look);
        if is_seen(old).is_some() && is_seen(new).is_none() {
            overlays.controls_hidden(node);
        }
        if is_seen(new) != is_seen(old) {
            self.decks_version.set(self.decks_version.get() + 1);
            self.surface_changed();
        }
    }

    fn closed(&self) {
        // The page itself may come back.
        let Some((around, _)) = &self.around else { return };
        // This stays until a collection finds that no script has the window. Till
        // then each frame and each question about a layout would look at it.
        if let Some(around) = around.upgrade() {
            around.children.borrow_mut().retain(|(_, view)| !std::ptr::eq(view.as_ptr(), self));
        }
        self.drop_boxes();
        self.styles.take();
        self.basis.set(None);
    }

    fn is_hidden(&self) -> bool {
        self.tabs.is_hidden.get()
    }

    fn has_focus(&self) -> bool {
        !self.tabs.is_unfocused.get()
    }

    fn play_sound(&self, sound: &Sound, is_on: bool) -> bool {
        let mixer = self.session.mixer.borrow();
        let Some(mixer) = &*mixer else { return false };
        if is_on {
            mixer.start(sound);
        } else {
            mixer.stop(sound);
        }
        is_on
    }

    /// Without a sound card, nobody hears it.
    fn may_start_sound(&self) -> bool {
        self.session.mixer.borrow().is_none()
    }

    fn surface_resized(&self) {
        // It may have another size now.
        self.seen_images.set(u64::MAX);
        self.surface_changed();
    }

    fn surface_changed(&self) {
        self.drawings.set(self.drawings.get() + 1);
    }

    fn place(&self) -> Place {
        self.network.place.clone()
    }

    fn cookies(&self) -> Arc<dyn ScriptCookies> {
        self.session.services.cookies.clone()
    }

    fn service_workers(&self) -> Arc<ServiceWorkers> {
        self.session.workers.clone()
    }

    fn stores(&self) -> Arc<Stores> {
        self.session.stores.clone()
    }

    fn local_storage(&self, key: &str) -> Rc<StorageArea> {
        self.session.storage(key)
    }

    fn session_storage(&self) -> Rc<SessionAreas> {
        self.storage.clone()
    }

    fn posts(&self) -> Vec<Arc<Post>> {
        self.session.posts.borrow().iter().filter_map(Weak::upgrade).collect()
    }

    fn history_length(&self) -> usize {
        self.history.get().0
    }
}

#[cfg(test)]
mod tests {
    use super::is_checking;
    use crate::Page;
    use std::cell::Cell;
    use std::sync::Arc;

    thread_local! {
        /// How often a document was asked for its viewport.
        pub static ASKED: Cell<u64> = const { Cell::new(0) };
        /// How often a document was laid out for the screen, or for scripts
        /// that measure what is not on it.
        pub static LAID: Cell<u64> = const { Cell::new(0) };
        /// How often a document was woken.
        pub static WOKEN: Cell<u64> = const { Cell::new(0) };
        /// How often a document was painted.
        pub static PAINTED: Cell<u64> = const { Cell::new(0) };
        /// How often all text was gone through for a search or a selection.
        pub static READ: Cell<u64> = const { Cell::new(0) };
        /// How often a layout was searched for drawings.
        pub static WALKED: Cell<u64> = const { Cell::new(0) };
    }

    /// How often that is to print a page and to show it again, and how high an
    /// element is afterwards.
    fn laid_for_print(script: &str) -> (u64, String) {
        let html = "<style>p{height:20px} @media print{p{height:70px;color:red}}</style><p>a<p>b
            <script>let heard = [], high = () => document.querySelector('p').offsetHeight</script>";
        let mut page = Page::new(800.0, 600.0);
        page.load_html(html, None);
        page.evaluate(script).unwrap();
        page.wait();
        page.scene(1.0);
        let before = LAID.get();
        assert_eq!(page.print([400.0, 200.0]).len(), 2);
        page.scene(1.0);
        let height = page.evaluate("high() + ' ' + heard").unwrap();
        (LAID.get() - before, height)
    }

    #[test]
    fn closed_frames_take_no_part_in_what_comes_after() {
        let mut page = Page::new(400.0, 200.0);
        page.load_html("<!doctype html><body><script>globalThis.kept = []</script>", None);
        page.wait();
        for _ in 0..50 {
            page.evaluate(
                "frame = document.createElement('iframe');
                 frame.srcdoc = '<!doctype html><p style=\"width:90px\">text</p>'; document.body.append(frame); 0",
            )
            .unwrap();
            page.wait();
            page.scene(1.0);
            // Scripts may keep all of them.
            page.evaluate("kept.push(frame.contentDocument); frame.remove(); 0").unwrap();
        }
        assert_eq!(page.view().children().len(), 0);
        let before = PAINTED.get();
        page.evaluate("document.body.append('text'); 0").unwrap();
        page.wait();
        page.scene(1.0);
        assert!(PAINTED.get() - before <= 2, "{} documents were painted", PAINTED.get() - before);
        let measure = "kept.map(d => [d.querySelector('p').offsetWidth, d.querySelector('p').textContent,
            typeof getComputedStyle(d.querySelector('p')).width][1]).join('') === 'text'.repeat(50)";
        assert_eq!(page.evaluate(measure).as_deref(), Ok("true"));
    }

    #[test]
    fn resizing_auto_images_does_not_lay_out_once_per_image() {
        let mut page = Page::new(400.0, 200.0);
        let image = "<img loading=lazy sizes=auto style='width:50vw;height:20px' srcset='data:,x 400w'>";
        page.load_html("<!doctype html><div style='height:5000px'></div><div id=gallery></div>", None);
        page.wait();
        let before = LAID.get();
        page.evaluate(&format!("gallery.innerHTML = \"{image}\".repeat(32); 0")).unwrap();
        page.wait();
        page.scene(1.0);
        let layouts = LAID.get() - before;
        assert!(layouts < 8, "{layouts} layouts for one insertion");
        let before = LAID.get();
        page.resize(600.0, 200.0);
        page.wait();
        page.scene(1.0);
        let layouts = LAID.get() - before;
        assert!(layouts < 8, "{layouts} layouts for one resize");
        let before = LAID.get();
        page.poll();
        page.scene(1.0);
        assert_eq!(LAID.get(), before);
    }

    #[test]
    fn measuring_what_is_hidden_lays_out_once_until_something_changes() {
        let mut page = Page::new(400.0, 200.0);
        let html = "<!doctype html><div id=hidden style='content-visibility:hidden'></div>";
        page.load_html(html, None);
        page.evaluate("hidden.innerHTML = '<p style=\"width:90px\">text</p>'.repeat(20); 0").unwrap();
        page.wait();
        page.scene(1.0);
        let measure = "[...hidden.children].reduce((sum, p) => {
            p.getBoundingClientRect(); getComputedStyle(p).width; return sum + p.offsetWidth }, 0)";
        let mut layouts_for = |script: &str, width: &str| {
            let before = LAID.get();
            assert_eq!(page.evaluate(&format!("{script}; {measure}")).as_deref(), Ok(width), "{script}");
            LAID.get() - before
        };
        assert_eq!(layouts_for("0", "1800"), 1);
        // The next task knows it as well.
        assert_eq!(layouts_for("0", "1800"), 0);
        // Once for what shows, and once for what does not.
        assert_eq!(layouts_for("hidden.firstChild.style.width = '80px'", "1790"), 2);
        assert_eq!(layouts_for("0", "1790"), 0);
    }

    #[test]
    fn looking_for_drawings_changes_nothing() {
        const PICTURE: &str = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>\
            <rect width='9' height='9' fill='red'/></svg>";
        let mut page = Page::new(200.0, 100.0);
        let html = format!(
            "<!doctype html><style>
            main {{ width: 100px; height: 40px; overflow: auto; scroll-marker-group: before; container-type: size }}
            main::scroll-marker-group {{ display: flex; height: 20px }}
            section {{ height: 40px; background: lime; transition: transform 1s }}
            section::scroll-marker {{ content: ''; width: 20px; height: 20px; background: red }}
            @container (width > 80px) {{ section {{ background: blue }} }}
            </style><main id=a><section></section><section></section></main>
            <div style='opacity: 0'><svg width=20 height=20><image id=b width=9 height=9 href=\"{PICTURE}\"/></svg></div>"
        );
        page.load_html(&html, None);
        for width in [100, 70, 110, 60] {
            page.evaluate(&format!("a.style.width = '{width}px'; a.scrollTop = {width}; 0")).unwrap();
            page.scene(1.0);
            page.wait();
            page.scene(1.0);
        }
        let view = page.view().clone();
        let laid = view.frame().laid.clone();
        // Now all of it is due again.
        page.evaluate(
            "a.style.width = '90px'; a.firstChild.style.transform = 'rotate(9deg)';
            b.setAttribute('href', 'other.svg'); b.closest('div').style.opacity = 1; 0",
        )
        .unwrap();
        let before = (LAID.get(), view.restyled.get(), view.images.borrow().generation);
        {
            // It does not matter who else looks at these.
            let _borrowed = (view.document.borrow(), view.turning.borrow(), view.decks.borrow());
            view.shows_drawing(&laid);
        }
        assert_eq!((LAID.get(), view.restyled.get(), view.images.borrow().generation), before);
        page.wait();
        page.scene(1.0);
    }

    #[test]
    fn asking_about_an_element_leaves_what_is_filled_elsewhere_for_later() {
        let mut page = Page::new(300.0, 200.0);
        let html = "<!doctype html><style>li:last-child { color: red } input + p { margin: 0 }</style>
            <div><input id=field placeholder=a></div><section id=part><p>a</p><ul id=list></ul></section>
            <footer id=end style='display: none'></footer>";
        page.load_html(html, None);
        page.wait();
        page.scene(1.0);
        page.evaluate("field.focus(); part.offsetHeight").unwrap();
        let view = page.view().clone();
        let before = (view.restyled.get(), LAID.get());
        let script = "let shown = 0;
            for (let count = 1; count <= 20; count++) {
                field.value = 'text ' + count;
                list.innerHTML = '<li><b>a</b> b'.repeat(count);
                shown += getComputedStyle(part).display === 'block';
                shown += getComputedStyle(end).display === 'none';
                field.value = '';
                field.focus();
                shown += document.activeElement === field;
            }
            shown";
        assert_eq!(page.evaluate(script).unwrap(), "60");
        if !is_checking() {
            assert_eq!((view.restyled.get(), LAID.get()), before);
        }
        // All of it is there once something asks.
        assert_eq!(page.evaluate("getComputedStyle(list.lastChild).color").unwrap(), "rgb(255, 0, 0)");
        assert!(view.restyled.get() > before.0);
    }

    #[test]
    fn asking_about_an_element_looks_at_no_more_than_what_is_around_it() {
        let mut page = Page::new(300.0, 200.0);
        let html = "<!doctype html><style>section:focus-within { color: red } .on + p { color: blue }
            .off { display: none } .hid { visibility: hidden }</style>
            <section id=part><input id=field><input id=other><b id=next>b</b><p id=last>a</p></section>";
        page.load_html(html, None);
        page.wait();
        page.scene(1.0);
        page.evaluate("other.focus(); field.focus(); part.offsetHeight").unwrap();
        let view = page.view().clone();
        let before = view.restyled.get();
        // These are right next to it, so they could matter.
        let script = "let shown = 0;
            for (let count = 1; count <= 20; count++) {
                next.style.width = count + 'px';
                part.dataset.count = count;
                shown += getComputedStyle(field).display !== 'none';
                shown += getComputedStyle(part).color === 'rgb(255, 0, 0)';
                shown += field.checkVisibility();
                field.focus();
                shown += document.activeElement === field;
            }
            shown";
        assert_eq!(page.evaluate(script).unwrap(), "80");
        if !is_checking() {
            assert_eq!(view.restyled.get(), before);
        }
        // Where it does matter, all of it is as it should be.
        let script = "const all = [], color = (e) => getComputedStyle(e).color;
            next.className = 'on'; all.push(color(last) === 'rgb(0, 0, 255)');
            next.className = ''; all.push(color(last) === 'rgb(255, 0, 0)');
            part.className = 'off'; other.focus(); all.push(document.activeElement === field);
            part.className = 'hid'; other.focus(); all.push(document.activeElement === field);
            part.className = ''; part.inert = true; other.focus(); all.push(document.activeElement === field);
            part.inert = false; other.focus(); all.push(document.activeElement === other);
            all.push(other.matches(':focus-visible'), part.matches(':focus-within'));
            other.blur(); all.push(color(part) === 'rgb(0, 0, 0)');
            all.join()";
        assert_eq!(page.evaluate(script).unwrap(), ["true"; 9].join(","));
        // What an update that waits changes still moves from where it was.
        let script = "last.style.transition = 'opacity 9s'; color(last); next.style.width = '1px';
            color(field); last.style.opacity = 0; +getComputedStyle(last).opacity > 0.5";
        assert_eq!(page.evaluate(script).unwrap(), "true");
    }

    #[test]
    fn what_was_right_before_the_focus_came_is_asked_again_after_it_left() {
        let mut page = Page::new(300.0, 200.0);
        let html = "<!doctype html><style>p { color: red } p:focus { color: lime }</style>
            <section><b id=next>b</b><p id=it tabindex=1>a</p></section>";
        page.load_html(html, None);
        page.wait();
        page.scene(1.0);
        // The document is the same all the time after the first line.
        let script = "const color = () => getComputedStyle(it).color; next.style.width = '1px';
            const all = [color()];
            for (let count = 0; count < 2; count++) {
                it.focus(); all.push(color()); it.blur(); all.push(color());
            }
            all.join('|')";
        let (off, on) = ("rgb(255, 0, 0)", "rgb(0, 255, 0)");
        assert_eq!(page.evaluate(script).unwrap(), [off, on, off, on, off].join("|"));
    }

    #[test]
    fn a_hidden_field_loses_the_focus_though_it_was_asked_to_keep_it() {
        let mut page = Page::new(300.0, 200.0);
        page.load_html("<!doctype html><input id=field><script>let told = []</script>", None);
        page.wait();
        let script = "field.onfocus = field.onblur = (e) => told.push(e.type);
            field.focus(); field.focus(); field.style.display = 'none'; field.focus();
            told.push(document.activeElement === field); told.join()";
        assert_eq!(page.evaluate(script).unwrap(), "focus,true");
        page.scene(1.0);
        page.wait();
        assert_eq!(page.evaluate("document.activeElement === document.body").unwrap(), "true");
    }

    #[test]
    fn lists_that_are_filled_many_times_wait_for_one_update() {
        let mut page = Page::new(300.0, 200.0);
        let html = "<!doctype html><style>li:first-child { color: red } li:last-child { color: blue }
            li + li { margin: 0 } ul:empty { height: 9px }</style>
            <section id=part><ul id=list><li>a<li>b</ul></section><p id=end>c</p>";
        page.load_html(html, None);
        page.wait();
        page.scene(1.0);
        page.evaluate("part.offsetHeight").unwrap();
        let view = page.view().clone();
        let before = view.restyled.get();
        let script = "let shown = 0;
            for (let count = 0; count < 200; count++) {
                list.innerHTML = '<li><b>a</b> b</li> '.repeat(100);
                shown += getComputedStyle(end).display === 'block';
            }
            shown";
        assert_eq!(page.evaluate(script).unwrap(), "200");
        if !is_checking() {
            assert_eq!(view.restyled.get(), before);
        }
        let colors = "[...list.children].map(li => getComputedStyle(li).color.match(/[0-9]+/g).join(' '))";
        let ends = format!("{colors}.filter(color => color != '0 0 0').join()");
        assert_eq!(page.evaluate(&ends).unwrap(), "255 0 0,0 0 255");
        // What was new for a while matters if something old left before it.
        let script = "list.innerHTML = '<li>a</li><li>b</li><li>c</li>'; list.offsetHeight;
            const [a, b] = list.children, li = document.createElement('li');
            b.before(li); a.remove(); li.remove();";
        assert_eq!(page.evaluate(&format!("{script} {colors}.join()")).unwrap(), "255 0 0,0 0 255");
        let script = "list.append(document.createElement('li')); list.lastChild.remove();";
        assert_eq!(page.evaluate(&format!("{script} {colors}.join()")).unwrap(), "255 0 0,0 0 255");
        let script = "list.innerHTML = ''; list.append('a'); list.lastChild.remove(); list.offsetHeight";
        assert_eq!(page.evaluate(script).unwrap(), "9");
    }

    #[test]
    fn asking_about_an_element_shows_what_others_did_to_it() {
        let ask = |css: &str, script: &str| {
            let mut page = Page::new(300.0, 200.0);
            let html = format!(
                "<!doctype html><style>{css}</style><main id=main><p id=other></p><form id=form>
                <fieldset id=set><input id=field></fieldset></form><div id=box><b id=b>a</b></div>
                <i id=i>a</i></main><details id=more><summary>a</summary><u id=u>a</u></details>"
            );
            page.load_html(&html, None);
            page.wait();
            page.scene(1.0);
            page.evaluate(&format!("getComputedStyle(i).color; {script}")).unwrap()
        };
        let red = "rgb(255, 0, 0)";
        for (css, script) in [
            (
                "p:empty ~ div { color: red }",
                "other.append('a'); other.textContent = ''; getComputedStyle(b).color",
            ),
            ("p:not(:empty) ~ div { color: red }", "other.append('a'); getComputedStyle(b).color"),
            (".x ~ div b { color: red }", "other.className = 'x'; getComputedStyle(b).color"),
            (
                "main { color: red }",
                "const s = document.createElement('main'); s.append(i); u.after(s); getComputedStyle(i).color",
            ),
            ("main:has(.x) { color: red }", "b.className = 'x'; getComputedStyle(main).color"),
            (
                "div:last-of-type { color: red }",
                "box.after(document.createElement('div')); box.nextSibling.id = 'n'; getComputedStyle(n).color",
            ),
            ("form:invalid + div { color: red }", "field.required = true; getComputedStyle(b).color"),
            (
                "input:placeholder-shown { color: red }",
                "field.placeholder = 'a'; getComputedStyle(field).color",
            ),
            (
                "main:dir(rtl) { color: red }",
                "main.dir = 'auto'; other.textContent = '\u{5d0}'; getComputedStyle(main).color",
            ),
            (
                "i:nth-last-child(2) { color: red }",
                "main.append(document.createElement('s')); getComputedStyle(i).color",
            ),
            (
                "",
                "document.head.append(Object.assign(document.createElement('style'), {textContent: 'i{color:red}'})); getComputedStyle(i).color",
            ),
            ("", "main.style.color = 'red'; getComputedStyle(b).color"),
            (
                "input:not(:placeholder-shown) { color: red }",
                "field.value = 'a'; getComputedStyle(field).color",
            ),
        ] {
            assert_eq!(ask(css, script), red, "{css} {script}");
        }
        let hidden = "u.tabIndex = 0; u.focus(); document.activeElement === u";
        assert_eq!(ask("", hidden), "false");
        assert_eq!(ask("", &format!("more.open = true; {hidden}")), "true");
        assert_eq!(ask("", &format!("more.open = true; main.hidden = true; {hidden}")), "true");
        assert_eq!(
            ask("", "i.tabIndex = 0; main.hidden = true; i.focus(); document.activeElement === i"),
            "false"
        );
        assert_eq!(ask("", "const gone = i; gone.remove(); getComputedStyle(gone).color"), "");
    }

    #[test]
    fn highlights_do_not_have_the_page_painted_wherever_the_mouse_is() {
        let mut page = Page::new(200.0, 200.0);
        let html = format!(
            "<!doctype html><style>
            * {{ margin: 0 }} p {{ height: 20px }} ::highlight(note) {{ background: lime }}
            </style>{}<p class=other>text</p><script>
                const range = new Range();
                range.selectNodeContents(document.body);
                CSS.highlights.set('note', new Highlight(range));
            </script>",
            "<p>text</p>".repeat(9)
        );
        page.load_html(&html, None);
        page.wait();
        let mut paintings = |rule: &str| {
            page.evaluate(&format!("document.querySelector('style').append('{rule}'); 0")).unwrap();
            let mut look = |y: f32| {
                page.mouse_moved(9.0, y, Default::default());
                page.wait();
                page.scene(1.0);
            };
            look(10.0);
            look(30.0);
            let before = PAINTED.get();
            (0..20).for_each(|step| look([170.0, 190.0][step % 2]));
            PAINTED.get() - before
        };
        assert_eq!(paintings(""), 0);
        // A rule that only highlights go by still counts.
        let count = paintings(".other:hover::highlight(note) { background: red }");
        assert!(count >= 19, "{count} paintings");
    }

    #[test]
    fn words_are_looked_for_once_while_they_stay_where_they_are() {
        let mut page = Page::new(200.0, 200.0);
        page.load_html(
            "<!doctype html><style>b { display: block; height: 9px; outline: none }</style>
            <b id=x tabindex=0></b><b id=y tabindex=0></b><p id=text>some words and more words</p>
            <script>getSelection().selectAllChildren(text)</script>",
            None,
        );
        page.wait();
        assert_eq!(page.find("words").count, 2);
        let mut focus = |id: &str| {
            page.evaluate(&format!("{id}.focus({{ preventScroll: true }}); 0")).unwrap();
            page.wait();
            page.scene(1.0);
        };
        focus("x");
        focus("y");
        let (painted, read) = (PAINTED.get(), READ.get());
        for _ in 0..5 {
            focus("x");
            focus("y");
        }
        assert!(PAINTED.get() - painted >= 10, "{} paintings", PAINTED.get() - painted);
        assert_eq!(READ.get(), read);
        // It is there again after something else moved it.
        page.evaluate("text.textContent = 'more words'; 0").unwrap();
        page.wait();
        page.scene(1.0);
        assert!(READ.get() > read);
        assert_eq!(page.find("words").count, 1);
    }

    #[test]
    fn pages_without_content_are_not_searched_for_each_frame() {
        const DRAWING: &str = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'>\
            <rect width='40' height='30' fill='red'/></svg>";
        let hidden = format!("<div style='opacity: 0'><img src=\"{DRAWING}\"></div>");
        for inside in ["", &hidden] {
            let mut page = Page::new(200.0, 200.0);
            let box_ = "<div style='width: 50px; height: 50px; background: red'></div>";
            page.load_html(&format!("<!doctype html>{box_}{inside}"), None);
            for _ in 0..4 {
                page.wait();
                page.scene(1.0);
            }
            let (painted, walked) = (PAINTED.get(), WALKED.get());
            for index in 0..20 {
                // Each of these is painted again without another layout.
                page.find(["one", "two"][index % 2]);
                page.scene(1.0);
            }
            assert!(PAINTED.get() - painted >= 20, "{} paintings", PAINTED.get() - painted);
            assert_eq!(WALKED.get(), walked);
        }
    }

    #[test]
    fn printing_keeps_the_boxes_on_the_screen() {
        let (count, height) = laid_for_print("1");
        // Checks lay everything out once more.
        assert!((count == 0 || is_checking()) && height == "20 ", "{count} {height}");
        // What scripts change is seen, on paper and afterwards.
        let change = "onafterprint = () => document.querySelector('p').style.height = '30px'";
        let (count, height) = laid_for_print(change);
        assert!(((1..=2).contains(&count) || is_checking()) && height == "30 ", "{count} {height}");
        // Those that ask can prepare the page for paper.
        let listen = "matchMedia('print').onchange = e => heard.push(e.matches, high())";
        assert_eq!(laid_for_print(listen).1, "20 true,70");
    }

    #[test]
    fn dropped_boxes_come_back() {
        let html =
            "<style>p{height:20px} #s{height:50px;overflow:auto}</style><p>a<div id=s><p>b<p>c<p>d</div>
            <iframe srcdoc='<p>inside'></iframe><div style='height:3000px'></div>
            <script>const s = document.querySelector('#s');
            const state = () => [s.scrollTop, scrollY, s.offsetTop].join()</script>";
        let mut page = Page::new(800.0, 600.0);
        page.load_html(html, None);
        page.wait();
        page.evaluate("s.scrollTop = 30; scrollTo(0, 100)").unwrap();
        page.wait();
        let draw = |page: &mut Page| {
            let mut pixels = vec![0; 800 * 600 * 4];
            assert!(page.render(&mut pixels, 800, 600, 1.0));
            pixels
        };
        let (seen, state) = (draw(&mut page), page.evaluate("state()").unwrap());
        assert!(state.starts_with("30,100,"), "{state}");
        let list = Arc::downgrade(&page.scene(1.0).list);
        page.drop_boxes();
        assert!(list.upgrade().is_none(), "somebody still has the drawing");
        // Nobody needs them while nothing happens.
        let before = LAID.get();
        page.poll();
        page.drop_boxes();
        assert_eq!(LAID.get(), before);
        assert!(page.needs_drawing());
        assert_eq!(page.evaluate("state()").unwrap(), state);
        assert!(draw(&mut page) == seen);
        // What changes in the meantime is there too.
        page.drop_boxes();
        page.evaluate("document.querySelector('p').style.height = '40px'").unwrap();
        page.drop_boxes();
        assert_ne!(page.evaluate("state()").unwrap(), state);
    }

    #[test]
    fn nested_views_wake_once_and_keep_pending_deadlines() {
        use super::{Document, Encoding, Network, Session, Setup, Signal, View, Viewport};
        use std::rc::Rc;
        use std::time::{Duration, Instant};

        let session = Rc::<Session>::default();
        let signal = Arc::<Signal>::default();
        let view = || {
            let setup = Setup {
                tabs: Rc::default(),
                fonts: Rc::default(),
                session: session.clone(),
                storage: Rc::default(),
                signal: signal.clone(),
                viewport: Viewport::screen(100.0, 100.0),
                scale: 1.0,
                encoding: Encoding::Utf8,
            };
            Rc::new(View::new(setup, Document::new(), Vec::new(), None, Network::new(&session)))
        };
        let (page, frame, inner) = (view(), view(), view());
        page.children.borrow_mut().push((None, Rc::downgrade(&frame)));
        frame.children.borrow_mut().push((None, Rc::downgrade(&inner)));

        // All three wake together, but only the outer frame has finished scrolling.
        let now = Instant::now();
        let later = now + Duration::from_secs(3600);
        for view in [&page, &frame, &inner] {
            view.due.set(Some(now));
        }
        frame.rests_at.set(Some(now));
        inner.rests_at.set(Some(later));

        let before = WOKEN.get();
        page.woken();
        assert_eq!(WOKEN.get() - before, 3);
        assert!(frame.is_at_rest());
        assert_eq!(page.due(), Some(later));
    }

    #[test]
    fn nothing_waits_in_the_network_of_a_document_that_is_gone() {
        use super::{Network, Url};
        use spook_net::Request;
        use spook_net::policies::ReferrerPolicy;

        let mut page = Page::new(100.0, 100.0);
        let url = Url::parse("https://example.org/").unwrap();
        page.load_html("some text", Some(url.clone()));
        // A service worker of the site would have this for as long as it is there.
        let network: Network = page.view().network.clone();
        network.mentioned("https://example.org/a.png", &url, ReferrerPolicy::default());
        network.start_early(Request::get(Url::parse("data:,some").unwrap(), None));
        assert_eq!(network.count(), 2);
        drop(page);
        assert_eq!(network.count(), 0);
    }

    #[test]
    fn style_sheets_take_the_fonts_that_links_with_a_nonce_ask_for() {
        use super::Url;
        use spook_net::policies::Destination;
        use spook_net::{Credentials, Mode, Request};

        let mut page = Page::new(100.0, 100.0);
        page.load_html("some text", Url::parse("https://example.org/").ok());
        let network = page.view().network.clone();
        let is_known = |destination: Destination| {
            let wanted = Request {
                mode: Mode::Cors,
                credentials: Credentials::SameOrigin,
                destination,
                ..Request::get(Url::parse("data:,some").unwrap(), None)
            };
            network.start_early(Request { nonce: "abc".into(), ..wanted.clone() });
            network.has_early(&wanted)
        };
        assert!(is_known(Destination::Font));
        assert!(!is_known(Destination::Style));
    }

    /// How often that is to draw this many frames in each other, and to draw
    /// them again when the outermost has another size.
    fn asked(frames: usize) -> [u64; 2] {
        let mut page = Page::new(800.0, 600.0);
        page.load_html("<body><script>1</script>", None);
        page.wait();
        let nest = format!(
            "let inner = document;
            for (let i = 0; i < {frames}; i++) {{
                const frame = inner.createElement('iframe');
                inner.body.append(frame);
                inner = frame.contentDocument;
            }}
            inner.body.append('x')"
        );
        page.evaluate(&nest).unwrap();
        ["1", "document.querySelector('iframe').style.width = '200px'"].map(|script| {
            page.evaluate(script).unwrap();
            let before = ASKED.get();
            page.scene(1.0);
            ASKED.get() - before
        })
    }

    #[test]
    fn frames_in_frames_are_not_asked_again_and_again() {
        // Each document may ask all around it, and that for each drawing, but
        // the work must not double with every frame.
        let mut before = asked(4);
        for frames in [8, 16] {
            let now = asked(frames);
            println!("{now:?} times for {frames} frames, {before:?} for half of them");
            assert!(now.iter().zip(before).all(|(now, before)| *now <= before * 8));
            before = now;
        }
    }
}
