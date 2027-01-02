//! Web pages, on a thread of their own.
//!
//! However long a page takes, the window stays usable, and a page that breaks
//! the engine does not take the browser down. The window sends [`Order`]s and
//! gets [`News`]. All pages are on one thread, as they share fonts, cookies and
//! stored data. That thread is in this process, or in others that the user asked
//! for, see [`crate::apart`].

use crate::accessible::Act;
use crate::apart::Apart;
use crate::files::{self, Dropped};
use crate::frames::{Frames, Next};
use crate::painter::{self, Job, Shot};
use crate::platform;
use crate::powers::{Agreed, Power, Reply, Said};
use crate::printing::{self, Purpose};
use crate::process;
use crate::spaces::FIRST;
use crate::trace::{Asked, Round};
use serde::{Deserialize, Serialize};
use spook_engine::accessibility::{Id, Spot, Update};
use spook_engine::media::{Mixer, Opening};
use spook_engine::{
    Arrivals, ChoiceRequest, ChosenFile, Clip, ClipItem, Context, Departure, Dialog, Download, Failure,
    FileRequest, Finding, Key, Landing, MediaCommand, Modifiers, MouseCursor, Needs, NodeId, NoticeOrder,
    Noticed, NowPlaying, Page, Permission, Permit, Permits, PickerRequest, Picture, Problem, Region, Seeker,
    SignIn, SiteData, TellDevices, TellPermit, Url, Visit, Wish, wire,
};
use spook_engine::{Assist, BlockKey};
use spook_engine::{Carrier, Mail, Parcel, Tab as Known, TabFrame, take_in_port};
use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub type TabId = u64;

/// One of the sets of tabs that share no data, see [`crate::spaces`].
pub type SpaceId = u64;

/// Whose cookies, stored data and connections a page has. No two of them ever
/// share any of that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Whose {
    Space(SpaceId),
    /// Private windows have their own, until the last one closes.
    Private,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// An id that nothing else has.
pub fn next_id() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Has ids start there, so that those of several processes are different.
pub fn count_from(first: u64) {
    NEXT.store(first, Ordering::Relaxed);
}

/// A window, or rather the part of it that shows a page.
pub type PaneId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardKey {
    Copy,
    Cut,
    Paste,
}

pub struct PasteRequest {
    pub tab: TabId,
    pub reply: Answering<ClipItem>,
}

/// Who waits for something. Letting go of this is an answer as well.
pub struct Answering<T>(Box<dyn FnOnce(T) + Send>);

impl<T> Answering<T> {
    pub fn new(tell: impl FnOnce(T) + Send + 'static) -> Self {
        Self(Box::new(tell))
    }

    pub fn send(self, answer: T) {
        (self.0)(answer);
    }
}

impl<T: Send + 'static> From<Sender<T>> for Answering<T> {
    fn from(sender: Sender<T>) -> Self {
        // This only fails if nobody waits any more.
        Self::new(move |answer| _ = sender.send(answer))
    }
}

/// How far one arrow key press or wheel notch scrolls.
pub const LINE: f32 = 40.0;
/// Further than any page goes.
const FAR: f32 = 1e9;
/// How often tabs that nobody sees get their turn.
const PAUSE: Duration = Duration::from_secs(1);
/// How long after a change of the page to look what is under the mouse now.
const LOOK: Duration = Duration::from_millis(100);
/// How long scripts wait until what the user did shows.
const ANSWER: Duration = Duration::from_millis(16);
/// How long the user does nothing before pages are tidied up, and the time from
/// one to the next. All pages share a thread, so while a hidden one is tidied up
/// the others have to wait as well.
const UNUSED: Duration = Duration::from_secs(10);
const TIDY_PAUSE: Duration = Duration::from_secs(1);
/// How many files a page can save until the user does something with it again.
pub const MAX_FILES: usize = 10;
/// How often to look for files to save while a page waits for an answer.
const FILES_PAUSE: Duration = Duration::from_millis(250);
/// How long screen readers wait at least before they hear of the next change,
/// and how much longer than finding out about it takes.
const READING_PAUSE: Duration = Duration::from_millis(60);
const READING_SHARE: u32 = 8;

/// Something that the wheel did, or fingers on a trackpad.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Turn {
    /// Later ones have greater numbers.
    pub id: u64,
    #[serde(with = "wire::moment")]
    pub at: Instant,
    pub what: Wheel,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Wheel {
    /// Fingers start to scroll.
    Started,
    /// Where the mouse is, and how far to scroll.
    Turned(f32, f32, [f32; 2]),
}

/// What the local command-line driver and tests ask of a page in their own
/// sessions.
#[derive(Serialize, Deserialize)]
pub enum Inspection {
    Evaluate(String),
    Console,
    Metrics,
}

impl Inspection {
    fn run(self, page: &mut Page) -> Result<String, String> {
        use serde_json::json;
        use spook_engine::timing::{Stage, measure};
        match self {
            Self::Evaluate(source) => measure(Stage::Script, || page.evaluate(&source)),
            Self::Console => {
                let messages: Vec<_> =
                    page.messages().into_iter().map(|m| json!({"level":m.level,"text":m.text})).collect();
                Ok(json!(messages).to_string())
            }
            Self::Metrics => {
                let times = spook_engine::timing::take();
                let mut stages = json!({});
                for (i, name) in ["script", "style", "layout", "paint", "draw"].iter().enumerate() {
                    stages[*name] =
                        json!({"ms": times.spent[i].as_secs_f64() * 1000.0, "count":times.count[i]});
                }
                Ok(json!({"page_thread":stages}).to_string())
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
pub enum Order {
    /// The answer has the same number, see [`News::Inspected`].
    Inspect(TabId, u64, Inspection),
    /// Makes a page. Private ones have nothing of the space.
    Open {
        tab: TabId,
        space: SpaceId,
        is_private: bool,
        history: Option<(Vec<Visit>, usize)>,
    },
    Close(TabId),
    /// The number is higher than that of orders before it.
    Navigate(TabId, Url, u64),
    Reload(TabId),
    Stop(TabId),
    /// The number is higher than that of orders before it, see [`State::left`].
    ExitFullscreen(TabId, u64),
    PointerLock(TabId, bool),
    Gamepad(TabId, usize, Option<spook_engine::Gamepad>),
    RelativeMotion(TabId, (f64, f64), Modifiers),
    /// This many entries forward, or back if negative.
    Go(TabId, isize),
    Show(PaneId, Option<TabId>),
    /// The window is closed, and nothing comes for it anymore.
    PaneClosed(PaneId),
    /// Whether the window has the focus.
    Focused(PaneId, bool),
    Area(PaneId, Area),
    /// How large sites are shown, by [`site_key`].
    Zooms(Whose, BTreeMap<String, f32>),
    /// What sites may do, by origin and name.
    Permits(Whose, Said),
    /// A camera or microphone came or went.
    DevicesChanged,
    /// What became of something that the page has shown.
    Noticed(TabId, u64, Noticed),
    /// The user pressed a key for what plays there.
    Media(TabId, MediaCommand),
    /// Whether the user prefers dark pages.
    PrefersDark(bool),
    Needs(Needs),
    /// Whether arrow keys move a caret.
    Caret(bool),
    /// Whether something wants to hear [`News::Accessible`].
    Listen(bool),
    /// Does something for the user with an element.
    Assist(TabId, Id, Act),
    /// These say when that was, as pages may only hear of it later.
    Moved(PaneId, f32, f32, Modifiers, #[serde(with = "wire::moment")] Instant),
    Left(PaneId),
    Pressed(PaneId, f32, f32, u8, Modifiers, #[serde(with = "wire::moment")] Instant),
    Released(PaneId, f32, f32, u8, Modifiers, #[serde(with = "wire::moment")] Instant),
    Wheel(PaneId, Turn, Modifiers),
    KeyPressed(PaneId, Key),
    ClipboardKey(PaneId, Key, ClipboardKey),
    KeyReleased(PaneId, Key),
    CancelKey(PaneId),
    Paste(PaneId, ClipItem),
    /// Shows text of an input method, and which bytes of it are selected.
    Compose {
        pane: PaneId,
        text: String,
        selected: Option<(usize, usize)>,
        is_final: bool,
    },
    FinishComposing(PaneId),
    /// Searches in a page, or ends that without any text.
    Find(TabId, String),
    /// Goes to the next find, or to the one before.
    FindNext(TabId, bool),
    /// Asks for the selected text, and deletes it if `cut`.
    Copy {
        pane: PaneId,
        cut: bool,
    },
    SelectAll(PaneId),
    ReplayEdit {
        pane: PaneId,
        forward: bool,
    },
    /// The files that the user chose for what the page asked last, if any.
    Files(TabId, Vec<ChosenFile>),
    /// The user holds files over a pane, or no longer does.
    Hovering(PaneId, Option<Dropped>),
    /// The user drops files on a pane. The answer is [`News::WantsDropped`] or
    /// [`News::LeavesDropped`], or nothing if the page refuses them.
    Dropping(PaneId, Dropped),
    /// What is in files that the page wanted, or nothing if they cannot be read.
    Drop(TabId, Dropped, Vec<ChosenFile>),
    /// The option that the user chose for what the page asked last.
    Pick(TabId, NodeId),
    /// Goes on with what a page of another process began. Comes with the number of the
    /// last order to go somewhere.
    Arrive(TabId, Departure, u64),
    /// Another process shows the tab from now on. What is there stays for going back.
    Sleep(TabId),
    /// The tab is shown here again. Comes with its history, where in there it is, and how
    /// many entries are still the same.
    Rouse(TabId, Vec<Visit>, usize, usize),
    /// Lets go of a page that nobody looks at, if nothing is lost by that.
    Rest(TabId),
    /// Whether the page of a tab stays there in any case.
    Keep(TabId, bool),
    /// Says which window opened a tab, if the two know each other, by its tab and the
    /// frames there, and whether a script did. Comes before anything is there.
    Related(TabId, Option<(TabId, Vec<u64>)>, bool),
    /// A page in another process sent a message to this one.
    Mail(TabId, Mail),
    /// Something came for a port with this number, or nothing will any more.
    Port(u64, Option<(Vec<u8>, Vec<u64>)>),
    /// What the `sessionStorage` of the tab had when another process had it.
    Remember(TabId, Vec<(String, String)>),
    /// The page of this tab does not want to be known to others any more, or is gone.
    Cut(TabId),
    /// What the user chose for the control that asked last, such as a date. More
    /// can follow unless this is final.
    Give(TabId, String, bool),
    /// Saves something as a file.
    Download(TabId, Url),
    /// Makes a file of the page on paper of this size, see [`News::Printed`].
    Print(TabId, Purpose, [f32; 2]),
    /// The name and the password that the user has on the server that asked.
    SignIn(TabId, SignIn, String, String),
    /// Asks whether something is lost if the tab closes, see [`News::Objects`].
    AskToClose(TabId),
    /// Asks what sites have stored.
    SiteData(PaneId, Whose),
    /// Removes what a site stored, or all of them.
    ForgetSite(Whose, Option<String>),
    /// What a pane shows is being drawn, so that the next can follow.
    Taken(PaneId),
    /// The window never got what was drawn last for a pane.
    Missed(PaneId),
    /// Drawing a page broke the engine.
    Broke(TabId),
    /// Something happened in the background.
    Wake(TabId),
    Quit,
    // These are only said within a process. They have to come last, as the others
    // would be counted wrong.
    /// Has a space keep its data in a directory, or forget it without one. This
    /// comes before anything else about it. The first one is there from the start.
    #[serde(skip)]
    Space(SpaceId, Option<PathBuf>),
    /// Closes all pages of a space, see [`News::SpaceClosed`].
    #[serde(skip)]
    CloseSpace(SpaceId),
    /// The user agreed to something, which the last order said as well.
    #[serde(skip)]
    Grant(TellPermit),
    /// Writes everything to disk, and says where all tabs are.
    #[serde(skip)]
    Save(Sender<()>),
}

impl Order {
    /// Whether the user waits for this to happen. A script that waits for an
    /// answer of the user does not get to be in the way then.
    pub fn is_urgent(&self) -> bool {
        self.is_input()
            && !matches!(
                self,
                Self::Moved(..)
                    | Self::Left(_)
                    | Self::Released(..)
                    | Self::KeyReleased(..)
                    | Self::CancelKey(_)
                    | Self::Wheel(_, Turn { what: Wheel::Started, .. }, _)
            )
    }

    /// Whether this is something that the user does.
    pub fn is_input(&self) -> bool {
        !matches!(
            self,
            Self::Area(..)
                | Self::Focused(..)
                | Self::Zooms(..)
                | Self::Permits(..)
                | Self::PrefersDark(_)
                | Self::Needs(_)
                | Self::Caret(_)
                | Self::Listen(_)
                | Self::Taken(_)
                | Self::Missed(_)
                | Self::Broke(_)
                | Self::Wake(_)
        )
    }
}

/// A question of a script. Everything on the thread of the pages waits for the
/// answer, and letting go of this is a no.
pub struct Question {
    pub id: u64,
    pub dialog: Dialog,
    pub url: Option<Url>,
    /// Whether the page asked before, so the user may have enough of it.
    pub can_block: bool,
    pub(crate) answer: Answering<Answer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Yes(String),
    No,
    /// No, and also to all others until the user or the page goes elsewhere.
    Block,
}

/// The part of a window that shows a page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub width: f32,
    pub height: f32,
    /// Device pixels per logical one.
    pub scale: f32,
}

impl Area {
    /// In device pixels.
    pub fn pixels(&self) -> (u32, u32) {
        let count = |length: f32| (length * self.scale).round().max(1.0) as u32;
        (count(self.width), count(self.height))
    }
}

#[derive(Serialize, Deserialize)]
pub enum News {
    Inspected(TabId, u64, Result<String, String>),
    State(TabId, Box<State>),
    Cursor(PaneId, MouseCursor),
    Copied(PaneId, Clip),
    /// The page takes files that the user drops there, once they are read.
    WantsDropped(TabId, Dropped),
    /// The page left it to the browser to open these files.
    LeavesDropped(TabId, Vec<PathBuf>),
    /// Where text is typed in the pane.
    Caret(PaneId, [f32; 4]),
    /// The page did not want a key.
    FreeKey(PaneId, Key),
    /// The page broke the engine and is gone.
    Broken(TabId),
    /// The address of the link that the mouse is over.
    Link(PaneId, Option<Url>),
    /// The page left it to the browser to show a menu at a place in the pane.
    Menu(PaneId, (f32, f32), Box<Context>),
    /// A tab opened another one, which has a page already.
    Opened {
        opener: TabId,
        tab: TabId,
        is_in_front: bool,
    },
    /// A tab wanted to open this without being asked to.
    Blocked(TabId, Url),
    /// The page wants its tab to be closed, or to be in front.
    Closes(TabId),
    Focuses(TabId),
    /// A control of the page wants files.
    WantsFiles(TabId, FileRequest),
    /// A script puts text into the clipboard.
    Copies(TabId, Clip),
    /// The same with a picture.
    CopiesItem(TabId, ClipItem),
    /// The page wants to have something shown, and may.
    Notices(TabId, Url, NoticeOrder),
    /// What plays there now, if anything.
    Plays(TabId, Option<Box<NowPlaying>>),
    /// A control of the page wants to show its options.
    WantsChoice(TabId, ChoiceRequest),
    WantsValue(TabId, PickerRequest),
    /// Something is wrong with a control.
    Problem(TabId, Problem),
    /// The page wants to be printed.
    Prints(TabId),
    Printed(TabId, Purpose, Result<Vec<u8>, String>),
    /// What a search has found, or nothing if the page is gone.
    Found(TabId, Option<Finding>),
    SiteData(PaneId, Vec<SiteData>),
    /// Whether the page wants to keep its tab open.
    Objects(TabId, bool),
    /// What screen readers have to know about a page that is shown, or what
    /// changed about it.
    Accessible(TabId, Vec<Update>),
    /// The page goes where only another process does. It is there until that has
    /// something to show.
    Leaves(TabId, Departure),
    /// A page that left goes nowhere after all, or one that arrived has nothing to show.
    Stays(TabId),
    /// The page of a tab is not there any more until somebody looks at it, with what was in
    /// its `sessionStorage`. Without that, it has to stay.
    Rested(TabId, Option<Vec<(String, String)>>),
    /// Says the same as [`Order::Related`] of a tab that was just opened here.
    Related(TabId, Option<(TabId, Vec<u64>)>, bool),
    /// A page wants something of a tab that is in another process.
    Sends(u64, Parcel),
    /// What is in the `sessionStorage` of a tab that another process shows now.
    Keeps(TabId, Vec<(String, String)>),
    /// The page does not want to be known to the tabs that knew the one before.
    Cuts(TabId),
    // These are said in another way between processes, see [`crate::process`]. They
    // have to come last, as the others would be counted wrong.
    #[serde(skip)]
    Frame(PaneId, Frame),
    #[serde(skip)]
    PasteRequested(PasteRequest),
    #[serde(skip)]
    Asks(TabId, Question),
    /// A script of this page wants to read the clipboard.
    #[serde(skip)]
    Wants(TabId, Power, Url, Reply),
    /// The page may know where the user is.
    #[serde(skip)]
    Seeks(TabId, Seeker),
    /// The page wants to know which cameras and microphones there are, or to use one.
    /// Only said between processes.
    #[serde(skip)]
    ListsDevices(TabId, TellDevices),
    #[serde(skip)]
    OpensDevice(TabId, Opening),
    /// Whether a camera and a microphone are open for a page of another process.
    #[serde(skip)]
    Records(TabId, [bool; 2]),
    /// A file to save, or why there is none.
    #[serde(skip)]
    Download(TabId, Result<Download, String>),
    /// Nothing uses the files of a space anymore.
    #[serde(skip)]
    SpaceClosed(SpaceId),
    /// What sites store in a space will be forgotten, for this reason.
    #[serde(skip)]
    SpaceForgets(SpaceId, String),
}

pub struct Frame {
    pub tab: TabId,
    pub area: Area,
    /// Tightly packed RGBA.
    pub pixels: Vec<u8>,
    /// Where it is different from the frame before in the same pane, as `[left,
    /// top, width, height]`, if that is known.
    pub changed: Option<Vec<[u32; 4]>>,
    /// The first thing that the user did that this answers.
    pub asked: Option<Asked>,
}

/// What the interface shows of a page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub url: Option<Url>,
    pub title: String,
    pub is_loading: bool,
    /// Where it is going.
    pub target: Option<Url>,
    /// The number of the last order to go somewhere that this comes after.
    pub followed: u64,
    pub icon: Option<Picture>,
    pub failure: Option<Failure>,
    pub visits: Vec<Visit>,
    pub current: usize,
    pub sign_in: Option<SignIn>,
    /// Whether the page may not want to be closed.
    pub may_object: bool,
    pub fullscreen: bool,
    /// The number of the last order to leave fullscreen that this comes after.
    pub left: u64,
    pub pointer_lock: bool,
    pub gamepads: bool,
    /// Whether the page uses a camera, and a microphone.
    pub records: [bool; 2],
}

impl State {
    pub fn can_go(&self, by: isize) -> bool {
        self.current.checked_add_signed(by).is_some_and(|index| index < self.visits.len())
    }
}

pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// What a script waits for, and in which tab.
pub type Asking = Rc<RefCell<Option<(TabId, Question)>>>;

/// The window's side.
pub struct Pages {
    side: Side,
    /// Whether anything will be there after a restart.
    pub keeps_data: bool,
    /// Tells the window that something happened, from any thread.
    pub wake: Waker,
    asking: Asking,
}

/// Where the pages are.
enum Side {
    Here(Here),
    Apart(Box<Apart>),
}

/// The thread that has all of them.
struct Here {
    orders: Sender<Order>,
    news: Receiver<News>,
    jobs: Sender<Job>,
    thread: Option<JoinHandle<()>>,
    /// Set while the pages do not know of something that the user did.
    is_awaited: Arc<AtomicBool>,
}

/// The languages and time zone that the system is set to.
pub fn system_region() -> Region {
    let languages: Vec<String> = sys_locale::get_locales().collect();
    let time_zone = iana_time_zone::get_timezone().unwrap_or_default();
    Region::new(languages.iter().map(String::as_str), &time_zone)
}

impl Pages {
    /// Cookies and site data are kept in `profile`, or forgotten without one.
    /// `wake` is called from the other thread when there is news. Without
    /// `speakers` nobody hears the sound of pages.
    pub fn start(
        wake: Waker,
        profile: Option<PathBuf>,
        speakers: Option<Arc<Mixer>>,
    ) -> std::io::Result<Self> {
        if process::is_wanted() {
            Self::apart(wake, profile, speakers)
        } else {
            Self::here(wake, profile, speakers)
        }
    }

    /// Has the pages in processes of their own. This fails if those cannot be kept
    /// away from files and the system.
    pub fn apart(
        wake: Waker,
        profile: Option<PathBuf>,
        speakers: Option<Arc<Mixer>>,
    ) -> std::io::Result<Self> {
        let asking = Asking::default();
        let apart = Apart::start(wake.clone(), profile.as_deref(), speakers, asking.clone())?;
        let keeps_data = apart.keeps_data;
        Ok(Self { side: Side::Apart(apart.into()), keeps_data, wake, asking })
    }

    fn here(wake: Waker, profile: Option<PathBuf>, speakers: Option<Arc<Mixer>>) -> std::io::Result<Self> {
        let (orders, inbox) = channel();
        let (outbox, news) = channel();
        let (ready, is_ready) = channel();
        let own = orders.clone();
        let waker = wake.clone();
        let is_awaited = Arc::<AtomicBool>::default();
        let awaited = is_awaited.clone();
        let run = move || {
            let page = profile.map(|path| Page::with_profile(800.0, 600.0, &path));
            let mut first = match page {
                Some(Ok(page)) => page,
                Some(Err(error)) => {
                    eprintln!("cannot open the profile: {error}");
                    Page::new(800.0, 600.0)
                }
                None => Page::new(800.0, 600.0),
            };
            first.set_region(system_region());
            first.set_mixer(speakers);
            first.set_awaited(awaited.clone());
            // This only fails if the window gave up.
            let is_urgent = Arc::<AtomicBool>::default();
            let drawn = painter::start(
                first.rasterizer().on_threads(painter::threads()).for_frames(),
                own.clone(),
                outbox.clone(),
                wake.clone(),
                awaited.clone(),
                is_urgent.clone(),
            );
            let jobs = match drawn {
                Ok(jobs) => jobs,
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return;
                }
            };
            let _ = ready.send(Ok((first.keeps_data(), jobs.clone())));
            let _lock = first.profile_lock();
            let can = platform::permissions();
            let host = Host { wake, ..Host::new(first, jobs, own, outbox, can, (awaited, is_urgent)) };
            host.run(&inbox);
        };
        let thread = spook_engine::spawn_for_pages("pages", run)?;
        let gone = |_| std::io::Error::other("the engine did not start");
        let (keeps_data, jobs) = is_ready.recv().map_err(gone)??;
        let here = Here { orders, news, jobs, thread: Some(thread), is_awaited };
        Ok(Self { side: Side::Here(here), keeps_data, wake: waker, asking: Asking::default() })
    }

    pub fn send(&self, order: Order) {
        if order.is_urgent() {
            self.asking.take();
        }
        let here = match &self.side {
            Side::Here(here) => here,
            Side::Apart(apart) => return apart.send(order),
        };
        if let Some(asked) = crate::trace::asked(&order) {
            crate::trace::sent(asked);
        }
        let is_input = order.is_input();
        // This only fails once the thread is gone, and nobody is left to tell.
        let _ = here.orders.send(order);
        if is_input {
            here.is_awaited.store(true, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub fn as_apart(&self) -> &Apart {
        match &self.side {
            Side::Here(_) => panic!("the pages are here"),
            Side::Apart(apart) => apart,
        }
    }

    /// Notes what a script waits for.
    pub fn ask(&self, tab: TabId, question: Question) {
        self.asking.replace(Some((tab, question)));
    }

    /// The question of a script in a tab.
    pub fn asks(&self, tab: TabId) -> Option<Ref<'_, Question>> {
        Ref::filter_map(self.asking.borrow(), |asking| {
            asking.as_ref().filter(|(id, _)| *id == tab).map(|(_, question)| question)
        })
        .ok()
    }

    pub fn answer(&self, answer: Answer) {
        if let Some((_, question)) = self.asking.take() {
            question.answer.send(answer);
        }
    }

    /// The page scrolls, or the painter does so for it if the page is busy.
    pub fn wheel(&self, pane: PaneId, what: Wheel, modifiers: Modifiers) {
        let turn = Turn { id: next_id(), at: Instant::now(), what };
        self.send(Order::Wheel(pane, turn, modifiers));
        if let Side::Here(here) = &self.side {
            let _ = here.jobs.send(Job::Wheel(pane, turn));
        }
    }

    /// Gives the memory of a frame back.
    pub fn give_back(&self, pane: PaneId, buffer: Vec<u8>) {
        match &self.side {
            Side::Here(here) => _ = here.jobs.send(Job::Return(pane, buffer)),
            Side::Apart(apart) => apart.give_back(pane, buffer),
        }
    }

    pub fn next(&self) -> Option<News> {
        match &self.side {
            Side::Here(here) => here.news.try_recv().ok(),
            Side::Apart(apart) => apart.next(),
        }
    }

    /// Waits for news, for a while.
    pub fn wait(&self, limit: Duration) -> Option<News> {
        match &self.side {
            Side::Here(here) => here.news.recv_timeout(limit).ok(),
            Side::Apart(apart) => apart.wait(limit),
        }
    }

    /// Has everything written to disk. The states of all tabs are news then.
    pub fn save(&self) {
        if let Side::Apart(apart) = &self.side {
            return apart.save();
        }
        let (sender, done) = channel();
        self.send(Order::Save(sender));
        // A page that takes forever must not keep the browser from quitting.
        let _ = done.recv_timeout(Duration::from_secs(8));
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        // Whoever has other processes ends them itself.
        let Side::Here(here) = &mut self.side else { return };
        let _ = here.orders.send(Order::Quit);
        if let Some(thread) = here.thread.take() {
            let end = Instant::now() + Duration::from_secs(2);
            while !thread.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

/// The side of the pages.
pub struct Host {
    /// Has the data of the first space, and is never shown.
    first: Page,
    /// Whether this is a process of pages that all have the data of that one. The
    /// browser starts others for the rest.
    pub is_apart: bool,
    /// The same for the others that are in use.
    spaces: HashMap<SpaceId, Page>,
    /// The same for private tabs, for as long as there are any.
    private: Option<Page>,
    tabs: HashMap<TabId, Tab>,
    /// Tabs of other processes that pages here know.
    strangers: HashMap<TabId, Arc<Known>>,
    panes: HashMap<PaneId, Pane>,
    own: Sender<Order>,
    jobs: Sender<Job>,
    outbox: Sender<News>,
    wake: Waker,
    has_news: bool,
    /// Whether the user did something that is not followed yet.
    is_awaited: Arc<AtomicBool>,
    /// Tells the painter that there is something more important than what it
    /// draws.
    is_urgent: Arc<AtomicBool>,
    /// The first thing that the user did that does not show yet.
    asked: Option<Asked>,
    /// Until when scripts wait for something that the user did to show.
    answer: Option<Instant>,
    zooms: HashMap<Whose, BTreeMap<String, f32>>,
    /// What the user said that sites may do.
    agreed: Rc<RefCell<Agreed>>,
    files: AllFiles,
    /// Whether a screen reader wants to know what is in pages.
    is_heard: bool,
    /// When the user did something last, and when a page was tidied up.
    used: Instant,
    tidied: Instant,
}

struct Tab {
    page: Page,
    /// Whether another process sent it here, and it shows nothing yet.
    has_arrived: bool,
    /// Where it goes in another process, if it does.
    leaves_for: Option<Url>,
    whose: Whose,
    zoom: f32,
    told: Option<State>,
    /// What the browser knows to play here.
    plays: Option<NowPlaying>,
    /// The cameras and microphones that it may open once somebody sees it.
    openings: Vec<Opening>,
    /// The number of the last order to go somewhere.
    followed: u64,
    /// The number of the last order to leave fullscreen.
    left: u64,
    /// Whether it may have changed since.
    is_touched: bool,
    /// When it last had its turn, and whether it wants another one.
    turn: Instant,
    is_waiting: bool,
    files: Rc<TabFiles>,
    /// Whether it wanted to be printed since then.
    has_printed: bool,
    /// What it asked in dialogs.
    asked: Rc<RefCell<Dialogs>>,
    /// What a search in it has found.
    finding: Option<Finding>,
    /// Whether screen readers do not know yet what changed, and when they can
    /// hear of it. Also how [`Around`] was when they last did.
    is_news: bool,
    hears: Option<Instant>,
    heard: Option<Vec<Around>>,
}

/// The files that a tab saves.
struct TabFiles {
    tab: TabId,
    arrivals: Arrivals,
    /// How many there were since the user did something with it.
    count: Cell<usize>,
}

impl TabFiles {
    fn take(&self) -> Vec<News> {
        let mut files = std::mem::take(&mut *self.arrivals.lock().unwrap_or_else(PoisonError::into_inner));
        files.truncate(MAX_FILES.saturating_sub(self.count.get()));
        self.count.set(self.count.get() + files.len());
        let tab = self.tab;
        files.into_iter().map(|file| News::Download(tab, file)).collect()
    }
}

/// The files of all tabs that the browser knows of. While a page waits for an
/// answer, no tab gets its turn, and files that nobody takes keep connections
/// that others need.
type AllFiles = Rc<RefCell<Vec<Weak<TabFiles>>>>;

/// The dialogs of a page, which could go on without end.
#[derive(Default)]
struct Dialogs {
    /// The site that asked last, and how often it did. Pages change the rest of
    /// their address as they like.
    site: Option<String>,
    count: usize,
    /// Whether the user has enough of them.
    is_blocked: bool,
    /// Whether the user wanted to stay, and did nothing since that could make
    /// the page leave.
    stays: bool,
}

struct Pane {
    tab: Option<TabId>,
    /// Whether its window has the focus. This is so until the window tells.
    has_focus: bool,
    area: Area,
    /// Whether to draw even if the page did not change.
    is_stale: bool,
    /// The last turn of the wheel that the page knows and the painter does not
    /// know of.
    turned: Option<u64>,
    /// Whether something waits to be drawn, so that more has to wait as well.
    is_full: bool,
    cursor: Option<MouseCursor>,
    link: Option<Url>,
    /// Where the mouse is, if it is over the page.
    mouse: Option<(f32, f32, Modifiers)>,
    /// When to look what is under it, as the page changed while it rests.
    look: Option<Instant>,
    /// Keeps pages that are always busy from being drawn all the time.
    frames: Frames,
    is_busy: Arc<AtomicBool>,
    /// When to draw what is not drawn yet.
    due: Option<Instant>,
    /// The display list that was given to the painter last, and how far it had
    /// scrolled.
    list: Option<(usize, [f32; 2])>,
}

impl Tab {
    fn new(tab: TabId, page: Page, whose: Whose, asked: Rc<RefCell<Dialogs>>) -> Self {
        let turn = Instant::now();
        let files = Rc::new(TabFiles { tab, arrivals: page.arrivals(), count: Cell::new(0) });
        let (is_touched, is_waiting) = (true, false);
        Self {
            page,
            has_arrived: false,
            leaves_for: None,
            whose,
            zoom: 1.0,
            told: None,
            plays: None,
            openings: Vec::new(),
            followed: 0,
            left: 0,
            is_touched,
            turn,
            is_waiting,
            files,
            has_printed: false,
            asked,
            finding: None,
            is_news: true,
            hears: None,
            heard: None,
        }
    }

    /// It may do again what it can only do so often without the user.
    fn user_acted(&mut self) {
        self.files.count.set(0);
        self.has_printed = false;
    }
}

impl Default for Pane {
    fn default() -> Self {
        let is_busy = Arc::<AtomicBool>::default();
        Self {
            tab: None,
            has_focus: true,
            area: Area::default(),
            is_stale: false,
            turned: None,
            is_full: false,
            cursor: None,
            link: None,
            mouse: None,
            look: None,
            list: None,
            frames: Frames::new(is_busy.clone()),
            is_busy,
            due: None,
        }
    }
}

impl Host {
    /// All pages are made from the first one. The painter tells of what is awaited
    /// and what is urgent.
    pub fn new(
        first: Page,
        jobs: Sender<Job>,
        own: Sender<Order>,
        outbox: Sender<News>,
        can: Vec<Permission>,
        (is_awaited, is_urgent): (Arc<AtomicBool>, Arc<AtomicBool>),
    ) -> Self {
        Self {
            first,
            is_apart: false,
            spaces: HashMap::new(),
            private: None,
            tabs: HashMap::new(),
            strangers: HashMap::new(),
            panes: HashMap::new(),
            own,
            jobs,
            outbox,
            wake: Arc::new(|| {}),
            has_news: false,
            is_awaited,
            is_urgent,
            asked: None,
            answer: None,
            zooms: HashMap::new(),
            agreed: Rc::new(RefCell::new(Agreed::new(can))),
            files: Rc::default(),
            is_heard: false,
            used: Instant::now(),
            tidied: Instant::now(),
        }
    }

    pub fn run(mut self, inbox: &Receiver<Order>) {
        loop {
            let first = match self.next_turn() {
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(time) => inbox.recv_timeout(time.saturating_duration_since(Instant::now())),
            };
            let mut round = Round::start();
            let mut orders = VecDeque::new();
            // What comes from here on may be for the next round.
            self.is_awaited.store(false, Ordering::Relaxed);
            let mut has_input = false;
            match first {
                Ok(order) => orders.push_back(order),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            orders.extend(inbox.try_iter());
            while let Some(order) = orders.pop_front() {
                if matches!(order, Order::Quit) {
                    return;
                }
                let asked = crate::trace::arrived(&order);
                self.asked = self.asked.or(asked);
                has_input |= order.is_input();
                if !orders.front().is_some_and(|next| replaces(next, &order)) {
                    if let Some(round) = &mut round {
                        round.follows(&order);
                    }
                    self.follow(order);
                }
            }
            if has_input {
                self.used = Instant::now();
                self.answer = self.answer.or_else(|| Some(Instant::now() + ANSWER));
            }
            // What the user did shows before scripts go on.
            if let Some(end) = self.answer {
                self.zoom();
                if self.draw(true) || end <= Instant::now() {
                    self.answer = None;
                }
                if std::mem::take(&mut self.has_news) {
                    (self.wake)();
                }
            }
            if self.answer.is_none() {
                self.give_turns();
            }
            self.look_at_rest();
            self.zoom();
            self.look_again();
            // The state tells which page the rest is about.
            let later = self.open_tabs();
            self.tell();
            self.tell_readers();
            later.into_iter().for_each(|news| self.send(news));
            // An answer that waits is drawn as one, and does so for less time.
            if self.answer.is_none() {
                self.draw(false);
            }
            if std::mem::take(&mut self.has_news) {
                (self.wake)();
            }
            if let Some(round) = round {
                round.end();
            }
            self.tidy_up();
        }
    }

    /// The page to tidy up next, and when. Hidden ones come first.
    fn untidy(&self) -> Option<(TabId, Instant)> {
        let since = (self.used + UNUSED).max(self.tidied + TIDY_PAUSE);
        let untidy = self.tabs.iter().filter_map(|(id, tab)| Some((*id, tab.page.tidies_at()?.max(since))));
        untidy.min_by_key(|(id, time)| (*time, self.is_shown(*id)))
    }

    /// Only one at a time, as the user may be back.
    fn tidy_up(&mut self) {
        if let Some((tab, _)) = self.untidy().filter(|(_, time)| *time <= Instant::now()) {
            self.with(tab, |tab| {
                tab.page.tidy_up();
                // Scripts may want to hear what is gone.
                tab.is_waiting = true;
            });
            self.tidied = Instant::now();
        }
    }

    fn send(&mut self, news: News) {
        // This only fails once the window is gone.
        let _ = self.outbox.send(news);
        self.has_news = true;
    }

    fn is_shown(&self, tab: TabId) -> bool {
        self.panes.values().any(|pane| pane.tab == Some(tab))
    }

    /// Runs something with a page, and lets go of it if that breaks it.
    fn with<T>(&mut self, tab: TabId, run: impl FnOnce(&mut Tab) -> T) -> Option<T> {
        let held = self.tabs.get_mut(&tab)?;
        held.is_touched = true;
        match catch_unwind(AssertUnwindSafe(|| run(held))) {
            Ok(result) => Some(result),
            Err(_) => {
                self.forget(tab);
                self.send(News::Broken(tab));
                None
            }
        }
    }

    fn forget(&mut self, tab: TabId) {
        let _ = self.jobs.send(Job::Forget(tab));
        if let Some(held) = self.tabs.remove(&tab) {
            // What is broken may break again while it is cleaned up.
            let _ = catch_unwind(AssertUnwindSafe(move || drop(held)));
        }
        if !self.tabs.values().any(|tab| tab.whose == Whose::Private) {
            self.private = None;
        }
    }

    /// The tab in a pane, and how much larger than usual it is.
    fn in_pane<T>(&mut self, pane: PaneId, run: impl FnOnce(&mut Page, f32) -> T) -> Option<T> {
        let tab = self.panes.get(&pane)?.tab?;
        self.with(tab, |tab| {
            // Clicks go to what shows, and the painter may be further by now.
            tab.page.catch_up();
            run(&mut tab.page, tab.zoom)
        })
    }

    fn copy_selection(&mut self, pane: PaneId, cut: bool) {
        if let Some(clip) = self.in_pane(pane, |page, _| page.copy(cut)).flatten() {
            self.send(News::Copied(pane, clip));
        }
    }

    fn follow(&mut self, order: Order) {
        match order {
            Order::Inspect(id, serial, inspection) => {
                let result = self.with(id, |tab| inspection.run(&mut tab.page));
                let result = result.unwrap_or_else(|| Err("the page is gone".into()));
                self.send(News::Inspected(id, serial, result));
            }
            Order::Space(space, directory) => self.open_space(space, directory),
            Order::CloseSpace(space) => self.close_space(space),
            Order::Open { tab, space, is_private, history } => self.open(tab, space, is_private, history),
            Order::Close(tab) => self.forget(tab),
            Order::Navigate(tab, url, order) => {
                self.with(tab, |tab| {
                    tab.asked.take();
                    tab.followed = order;
                    tab.page.navigate(url);
                });
            }
            Order::Reload(tab) => {
                self.with(tab, |tab| {
                    tab.asked.take();
                    tab.page.reload();
                });
            }
            Order::Stop(tab) => {
                self.with(tab, |tab| {
                    tab.leaves_for = None;
                    tab.page.stop();
                });
            }
            Order::ExitFullscreen(tab, order) => {
                self.with(tab, |tab| {
                    tab.left = order;
                    tab.page.exit_fullscreen();
                });
            }
            Order::PointerLock(tab, grant) => _ = self.with(tab, |tab| tab.page.set_pointer_lock(grant)),
            Order::Gamepad(tab, index, sample) => _ = self.with(tab, |tab| tab.page.gamepad(index, sample)),
            Order::RelativeMotion(tab, delta, modifiers) => {
                _ = self.with(tab, |tab| tab.page.relative_motion(delta, modifiers))
            }
            Order::Go(tab, by) => {
                self.with(tab, |tab| {
                    tab.asked.take();
                    tab.page.go(by);
                });
            }
            Order::Show(pane, tab) => {
                self.leave(pane);
                let last = self.panes.get(&pane).and_then(|pane| pane.tab);
                last.into_iter().chain(tab).for_each(|tab| self.unhear(tab));
                // Nothing goes on in a page that nobody sees.
                let _ = self.jobs.send(Job::Rest(pane));
                let pane = self.panes.entry(pane).or_default();
                (pane.tab, pane.is_stale, pane.cursor) = (tab, true, None);
                self.fit(tab);
                if let Some(tab) = tab {
                    self.follow(Order::Wake(tab));
                }
                self.watch();
            }
            Order::PaneClosed(pane) => {
                self.panes.remove(&pane);
                let _ = self.jobs.send(Job::Close(pane));
                self.watch();
            }
            Order::Focused(pane, has_focus) => {
                self.panes.entry(pane).or_default().has_focus = has_focus;
                self.watch();
            }
            Order::Area(pane, area) => {
                let pane = self.panes.entry(pane).or_default();
                if pane.area != area {
                    (pane.area, pane.is_stale) = (area, true);
                    let tab = pane.tab;
                    self.fit(tab);
                }
            }
            Order::Permits(whose, said) => {
                self.agreed.borrow_mut().note(whose, said);
                for tab in self.tabs.values_mut() {
                    tab.page.permits_changed();
                }
            }
            Order::DevicesChanged => self.tabs.values_mut().for_each(|tab| tab.page.devices_changed()),
            Order::Grant(tell) => tell(Permit::Granted),
            Order::Media(tab, command) => _ = self.with(tab, |tab| tab.page.media_command(command)),
            Order::Noticed(tab, id, what) => _ = self.with(tab, |tab| tab.page.noticed(id, what)),
            Order::Zooms(whose, zooms) => {
                self.zooms.insert(whose, zooms);
                self.tabs.values_mut().for_each(|tab| tab.is_touched = true);
            }
            Order::PrefersDark(dark) => {
                self.unseen().for_each(|page| page.set_prefers_dark(dark));
                let tabs: Vec<TabId> = self.tabs.keys().copied().collect();
                for tab in tabs {
                    self.with(tab, |tab| tab.page.set_prefers_dark(dark));
                }
            }
            Order::Needs(needs) => {
                self.unseen().for_each(|page| page.set_needs(needs));
                let tabs: Vec<TabId> = self.tabs.keys().copied().collect();
                for tab in tabs {
                    self.with(tab, |tab| tab.page.set_needs(needs));
                }
            }
            Order::Caret(has_caret) => {
                self.unseen().for_each(|page| page.set_has_caret(has_caret));
                let tabs: Vec<TabId> = self.tabs.keys().copied().collect();
                for tab in tabs {
                    self.with(tab, |tab| tab.page.set_has_caret(has_caret));
                }
            }
            Order::Listen(is_heard) => {
                self.is_heard = is_heard;
                let known: Vec<TabId> = self.tabs.keys().copied().collect();
                known.into_iter().for_each(|tab| self.unhear(tab));
            }
            Order::Assist(tab, id, act) => {
                self.with(tab, |tab| {
                    let act = match act {
                        Act::Press => Assist::Press,
                        Act::Focus => Assist::Focus,
                        Act::Write(text) => Assist::Write(text),
                        Act::SetValue(value) => Assist::SetValue(value),
                        #[cfg(any(target_os = "macos", test))]
                        Act::StepRange { increase } => Assist::StepRange { increase },
                        Act::Select(spots) => return tab.page.select_accessible(spots),
                        Act::Reveal => return tab.page.reveal_accessible(id),
                    };
                    tab.user_acted();
                    tab.page.catch_up();
                    tab.page.assist(id, &act);
                });
            }
            Order::Moved(pane, x, y, modifiers, at) => {
                if let Some(pane) = self.panes.get_mut(&pane) {
                    (pane.mouse, pane.look) = (Some((x, y, modifiers)), None);
                }
                self.in_pane(pane, |page, zoom| {
                    let [x, y] = [x / zoom, y / zoom];
                    page.pointed_at(at, [x, y], |page| page.mouse_moved(x, y, modifiers));
                });
                self.point(pane);
            }
            Order::Left(pane) => self.leave(pane),
            Order::Pressed(pane, x, y, button, modifiers, at) => {
                self.noticed(pane);
                self.in_pane(pane, |page, zoom| {
                    let [x, y] = [x / zoom, y / zoom];
                    page.pointed_at(at, [x, y], |page| page.mouse_pressed(x, y, button, modifiers));
                });
            }
            Order::Released(pane, x, y, button, modifiers, at) => {
                let context = self.in_pane(pane, |page, zoom| {
                    let (x, y) = (x / zoom, y / zoom);
                    page.pointed_at(at, [x, y], |page| {
                        page.mouse_released(x, y, button, modifiers).then(|| page.context_at(x, y))
                    })
                });
                if let Some(context) = context.flatten() {
                    self.send(News::Menu(pane, (x, y), context.into()));
                }
                self.point(pane);
            }
            Order::Wheel(pane, turn, modifiers) => {
                // What passes by does not matter.
                if let Some(pane) = self.panes.get_mut(&pane) {
                    pane.look = Some(Instant::now() + LOOK);
                }
                self.in_pane(pane, |page, zoom| match turn.what {
                    Wheel::Started => page.wheel_started_at(turn.at),
                    Wheel::Turned(x, y, by) => {
                        let (x, y, by) = (x / zoom, y / zoom, by.map(|by| by / zoom));
                        page.pointed_at(turn.at, [x, y], |page| {
                            page.wheel_turned_at(x, y, by, modifiers, turn.at);
                        });
                    }
                });
                if let Some(pane) = self.panes.get_mut(&pane) {
                    pane.turned = Some(turn.id);
                }
            }
            Order::KeyPressed(pane, key) => {
                self.noticed(pane);
                if self.in_pane(pane, |page, _| page.key_pressed(&key) && !scroll(page, &key)) != Some(false)
                {
                    self.send(News::FreeKey(pane, key));
                }
            }
            Order::ClipboardKey(pane, key, action) => {
                self.noticed(pane);
                if self.in_pane(pane, |page, _| page.key_pressed(&key)) != Some(true) {
                    return;
                }
                // Finish the edit before later keys in this batch. Only ask the
                // window for a paste after an uncancelled keyboard shortcut.
                match action {
                    ClipboardKey::Copy | ClipboardKey::Cut => {
                        self.copy_selection(pane, matches!(action, ClipboardKey::Cut));
                    }
                    ClipboardKey::Paste => {
                        let Some(tab) = self.panes.get(&pane).and_then(|p| p.tab) else { return };
                        let (reply, answer) = channel();
                        self.send(News::PasteRequested(PasteRequest { tab, reply: reply.into() }));
                        (self.wake)();
                        if let Ok(clip) = answer.recv_timeout(Duration::from_secs(1)) {
                            self.with(tab, |tab| tab.page.paste_item(&clip));
                        }
                    }
                }
            }
            Order::KeyReleased(pane, key) => _ = self.in_pane(pane, |page, _| page.key_released(&key)),
            Order::CancelKey(pane) => _ = self.in_pane(pane, |page, _| page.cancel_key()),
            Order::Paste(pane, clip) => _ = self.in_pane(pane, |page, _| page.paste_item(&clip)),
            Order::Copy { pane, cut } => self.copy_selection(pane, cut),
            Order::SelectAll(pane) => _ = self.in_pane(pane, |page, _| page.select_all()),
            Order::ReplayEdit { pane, forward } => {
                self.in_pane(pane, |page, _| page.replay_edit(forward));
            }
            Order::Compose { pane, text, selected, is_final } => {
                let caret = self.in_pane(pane, |page, zoom| {
                    page.compose(&text, selected, is_final);
                    page.caret_area().map(|area| area.map(|at| at * zoom))
                });
                if let Some(caret) = caret.flatten() {
                    self.send(News::Caret(pane, caret));
                }
            }
            Order::FinishComposing(pane) => _ = self.in_pane(pane, |page, _| page.finish_composing()),
            Order::Find(tab, text) => {
                self.with(tab, |tab| {
                    // This is told even if it is the same as before.
                    let finding = tab.page.find(&text);
                    tab.finding = (!text.is_empty()).then_some(finding);
                });
                self.tell_finding(tab);
            }
            Order::FindNext(tab, forward) => {
                self.with(tab, |tab| tab.finding = Some(tab.page.find_next(forward)));
                self.tell_finding(tab);
            }
            Order::Files(tab, files) => _ = self.with(tab, |tab| tab.page.give_files(files)),
            Order::Hovering(pane, held) => {
                self.in_pane(pane, |page, zoom| match held {
                    Some(Dropped { paths, at: [x, y], modifiers }) => {
                        page.files_over(x / zoom, y / zoom, modifiers, &files::kinds(&paths));
                    }
                    None => page.files_left(),
                });
            }
            Order::Dropping(pane, mut dropped) => {
                let Some(tab) = self.panes.get(&pane).and_then(|pane| pane.tab) else { return };
                let kinds = files::kinds(&dropped.paths);
                let landing = self.in_pane(pane, |page, zoom| {
                    let Dropped { at, modifiers, .. } = &mut dropped;
                    *at = at.map(|side| side / zoom);
                    let landing = page.files_over(at[0], at[1], *modifiers, &kinds);
                    if landing != Landing::Taken {
                        page.files_left();
                    }
                    landing
                });
                match landing {
                    Some(Landing::Taken) => self.send(News::WantsDropped(tab, dropped)),
                    Some(Landing::Unwanted) => self.send(News::LeavesDropped(tab, dropped.paths)),
                    Some(Landing::Refused) | None => {}
                }
            }
            Order::Drop(tab, Dropped { paths, at: [x, y], modifiers }, files) => {
                let landing = self.with(tab, |tab| {
                    // The tab may have gone to another site while they were read.
                    if files.is_empty() || !tab.page.has_files_over() {
                        tab.page.files_left();
                        return Landing::Refused;
                    }
                    tab.page.drop_files(x, y, modifiers, files)
                });
                if landing == Some(Landing::Unwanted) {
                    self.send(News::LeavesDropped(tab, paths));
                }
            }
            Order::Give(tab, value, is_final) => {
                self.with(tab, |tab| tab.page.give_value(&value, is_final));
            }
            Order::Pick(tab, option) => _ = self.with(tab, |tab| tab.page.pick(option)),
            Order::Arrive(tab, departure, order) => {
                self.with(tab, |tab| {
                    (tab.has_arrived, tab.leaves_for) = (true, None);
                    tab.followed = tab.followed.max(order);
                    tab.page.arrive(departure);
                });
            }
            Order::Sleep(tab) => {
                self.with(tab, |tab| {
                    tab.asked.take();
                    (tab.has_arrived, tab.leaves_for, tab.told) = (false, None, None);
                    tab.page.sleep();
                });
                // What others want of it is for the process that shows it.
                let carrier = self.carrier();
                let session = self.with(tab, |tab| {
                    tab.page.set_carrier(Some(carrier));
                    tab.page.session_data()
                });
                self.send(News::Keeps(tab, session.unwrap_or_default()));
            }
            Order::Rest(tab) => {
                let rest = |tab: &mut Tab| tab.page.may_rest().then(|| tab.page.session_data());
                let session = self.with(tab, rest).flatten();
                if session.is_some() {
                    self.forget(tab);
                }
                self.send(News::Rested(tab, session));
            }
            // Only for who has several processes.
            Order::Keep(..) => {}
            Order::Related(tab, opener, is_from_script) => {
                let opener = opener.map(|(opener, frames)| TabFrame::far(self.known(opener), frames));
                self.with(tab, |tab| tab.page.set_opener(opener, is_from_script));
            }
            Order::Mail(tab, mail) => {
                let source = self.known(mail.source);
                let carrier = self.carrier();
                self.with(tab, |tab| tab.page.take_in(mail, source, &carrier));
            }
            Order::Port(number, mail) => take_in_port(number, mail, &self.carrier()),
            Order::Remember(tab, session) => _ = self.with(tab, |tab| tab.page.remember(session)),
            Order::Cut(tab) => {
                if let Some(stranger) = self.strangers.remove(&tab) {
                    stranger.set_closed();
                }
                self.with(tab, |tab| tab.page.cut());
            }
            Order::Rouse(tab, visits, current, same) => {
                self.with(tab, |tab| {
                    tab.told = None;
                    tab.page.rouse(visits, current, same);
                });
            }
            Order::Download(tab, url) => {
                self.with(tab, |tab| {
                    tab.user_acted();
                    tab.page.download(url);
                });
            }
            Order::Print(tab, purpose, paper) => self.print(tab, purpose, paper),
            Order::SignIn(tab, asked, name, password) => {
                self.with(tab, |tab| tab.page.sign_in_as(&asked, &name, &password));
            }
            Order::AskToClose(tab) => {
                let objects = self.with(tab, |tab| tab.page.objects()).unwrap_or(false);
                self.send(News::Objects(tab, objects));
            }
            Order::SiteData(pane, whose) => {
                let all = self.stored(whose).map(Page::site_data).unwrap_or_default();
                self.send(News::SiteData(pane, all));
            }
            Order::ForgetSite(whose, site) => {
                if let Some(page) = self.stored(whose) {
                    let every = || page.site_data().into_iter().map(|data| data.site).collect();
                    let sites: Vec<String> = site.map_or_else(every, |site| vec![site]);
                    sites.iter().for_each(|site| page.remove_site_data(site));
                }
            }
            Order::Taken(pane) => {
                if let Some(pane) = self.panes.get_mut(&pane) {
                    pane.is_full = false;
                }
            }
            Order::Missed(pane) => {
                if let Some(pane) = self.panes.get_mut(&pane) {
                    pane.is_stale = true;
                }
            }
            Order::Broke(tab) => {
                if self.tabs.contains_key(&tab) {
                    self.forget(tab);
                    self.send(News::Broken(tab));
                }
            }
            Order::Wake(tab) => {
                let is_shown = self.is_shown(tab);
                if let Some(tab) = self.tabs.get_mut(&tab) {
                    tab.is_waiting = true;
                    // Those that load do so at full speed.
                    if is_shown || tab.page.is_loading() {
                        tab.turn = Instant::now().checked_sub(PAUSE).unwrap_or(tab.turn);
                    }
                }
            }
            Order::Save(done) => {
                self.tabs.values_mut().for_each(|tab| (tab.told, tab.is_touched) = (None, true));
                self.tell();
                self.first.save();
                self.spaces.values().for_each(Page::save);
                // Nobody may be waiting anymore.
                let _ = done.send(());
            }
            Order::Quit => {}
        }
    }

    /// Takes what pages here want of tabs in other processes.
    fn carrier(&self) -> Carrier {
        let (outbox, wake) = (Mutex::new(self.outbox.clone()), self.wake.clone());
        Arc::new(move |tab, parcel| {
            // This only fails once the browser is gone.
            let _ = outbox.lock().unwrap_or_else(PoisonError::into_inner).send(News::Sends(tab, parcel));
            wake();
        })
    }

    /// What pages here know of a tab, wherever that is.
    fn known(&mut self, tab: TabId) -> Arc<Known> {
        if let Some(tab) = self.tabs.get(&tab) {
            return tab.page.tab();
        }
        let carrier = self.carrier();
        self.strangers.entry(tab).or_insert_with(|| Known::far(tab, carrier)).clone()
    }

    /// A page with this data, if there is any.
    fn stored(&self, whose: Whose) -> Option<&Page> {
        match whose {
            _ if self.is_apart => Some(&self.first),
            Whose::Private => self.private.as_ref(),
            Whose::Space(FIRST) => Some(&self.first),
            Whose::Space(space) => self.spaces.get(&space),
        }
    }

    /// The pages that others are made from.
    fn unseen(&mut self) -> impl Iterator<Item = &mut Page> {
        self.spaces.values_mut().chain(&mut self.private).chain([&mut self.first])
    }

    fn open_space(&mut self, space: SpaceId, directory: Option<PathBuf>) {
        // Opening a directory again would only let this read it.
        if space == FIRST || self.spaces.contains_key(&space) {
            return;
        }
        let page = match directory.map(|path| self.first.profile_sibling(&path)) {
            Some(Ok(page)) => {
                if !page.keeps_data() {
                    self.send(News::SpaceForgets(space, "another browser uses it".into()));
                }
                page
            }
            Some(Err(error)) => {
                self.send(News::SpaceForgets(space, error.to_string()));
                self.first.private_sibling()
            }
            None => self.first.private_sibling(),
        };
        self.spaces.insert(space, page);
    }

    fn close_space(&mut self, space: SpaceId) {
        let own = |(id, tab): (&TabId, &Tab)| (tab.whose == Whose::Space(space)).then_some(*id);
        let tabs: Vec<TabId> = self.tabs.iter().filter_map(own).collect();
        tabs.into_iter().for_each(|tab| self.forget(tab));
        let last = if space == FIRST {
            // Others are still made from this one, but not with its data.
            let next = self.first.private_sibling();
            Some(std::mem::replace(&mut self.first, next))
        } else {
            self.spaces.remove(&space)
        };
        if let Some(page) = last {
            page.save();
            let _ = catch_unwind(AssertUnwindSafe(move || drop(page)));
        }
        self.zooms.remove(&Whose::Space(space));
        self.agreed.borrow_mut().forget(Whose::Space(space));
        self.send(News::SpaceClosed(space));
    }

    fn tell_finding(&mut self, tab: TabId) {
        if let Some(finding) = self.tabs.get(&tab).and_then(|tab| tab.finding) {
            self.send(News::Found(tab, Some(finding)));
        }
    }

    /// Tells what pages did to the finds in them.
    fn look_again(&mut self) {
        let searched = |(id, tab): (&TabId, &Tab)| (tab.is_touched && tab.finding.is_some()).then_some(*id);
        let searched: Vec<TabId> = self.tabs.iter().filter_map(searched).collect();
        for id in searched {
            let found = self.with(id, |tab| {
                let new = tab.page.is_searched().then(|| tab.page.found());
                (std::mem::replace(&mut tab.finding, new) != new).then_some(new)
            });
            if let Some(Some(finding)) = found {
                self.send(News::Found(id, finding));
            }
        }
    }

    fn open(&mut self, id: TabId, space: SpaceId, is_private: bool, history: Option<(Vec<Visit>, usize)>) {
        let whose = if is_private { Whose::Private } else { Whose::Space(space) };
        let apart = || self.first.private_sibling();
        let mut page = match whose {
            _ if self.is_apart => self.first.sibling(),
            Whose::Private => self.private.get_or_insert_with(apart).sibling(),
            Whose::Space(FIRST) => self.first.sibling(),
            // It must not get the data of another one, whatever happens.
            Whose::Space(space) => self.spaces.entry(space).or_insert_with(apart).sibling(),
        };
        let asked = self.links().prepare(&mut page, id);
        page.set_opens_tabs(true);
        page.set_shows_scrollbars(true);
        page.set_keys_glide(true);
        if let Some((visits, current)) = history {
            page.restore(visits, current);
        }
        page.set_permits(Some(self.permits(whose)));
        self.add(id, Tab::new(id, page, whose, asked));
        self.watch();
    }

    fn add(&mut self, id: TabId, tab: Tab) {
        let mut files = self.files.borrow_mut();
        files.retain(|files| files.strong_count() > 0);
        files.push(Rc::downgrade(&tab.files));
        drop(files);
        self.tabs.insert(id, tab);
    }

    /// The page only has to make the sheets. Writing them goes on elsewhere.
    fn print(&mut self, tab: TabId, purpose: Purpose, paper: [f32; 2]) {
        let made = self
            .with(tab, |Tab { page, .. }| (page.print(paper), page.rasterizer(), page.title().to_owned()));
        let Some((sheets, rasterizer, title)) = made else { return };
        let (outbox, wake) = (self.outbox.clone(), self.wake.clone());
        let write = move || {
            // This only fails once the window is gone.
            let _ = outbox.send(News::Printed(tab, purpose, printing::write(rasterizer, &sheets, &title)));
            wake();
        };
        if let Err(error) = spook_engine::spawn_for_pages("print", write) {
            self.send(News::Printed(tab, purpose, Err(error.to_string())));
        }
    }

    /// Says what pages may do. What the system cannot do is not asked about.
    fn permits(&self, whose: Whose) -> Permits {
        let agreed = self.agreed.clone();
        Rc::new(move |permission, url| agreed.borrow().permit(whose, permission, url))
    }

    fn links(&self) -> Links {
        Links {
            own: self.own.clone(),
            outbox: self.outbox.clone(),
            wake: self.wake.clone(),
            files: self.files.clone(),
        }
    }

    /// The user did something with the page in a pane.
    fn noticed(&mut self, pane: PaneId) {
        let tab = self.panes.get(&pane).and_then(|pane| pane.tab);
        if let Some(tab) = tab.and_then(|tab| self.tabs.get_mut(&tab)) {
            tab.user_acted();
            tab.asked.borrow_mut().stays = false;
        }
    }

    /// Opens the tabs that pages want, and tells what else they want.
    fn open_tabs(&mut self) -> Vec<News> {
        let mut news = Vec::new();
        let touched: Vec<TabId> =
            self.tabs.iter().filter(|(_, tab)| tab.is_touched).map(|(id, _)| *id).collect();
        for opener in touched {
            let links = self.links();
            let is_shown = self.panes.values().any(|pane| pane.tab == Some(opener));
            let is_apart = self.is_apart;
            let found = self.with(opener, |tab| {
                // Only the browser's process gets to devices.
                let mut asks = Vec::new();
                for tell in tab.page.device_lists() {
                    if is_apart {
                        asks.push(News::ListsDevices(opener, tell));
                    } else {
                        platform::devices::list(tell);
                    }
                }
                tab.openings.extend(tab.page.openings());
                // Those that do not wait anymore have nobody to fill them.
                tab.openings.retain(|opening| Arc::strong_count(&opening.source) > 1);
                // Nobody would know who films them in a tab that is not seen.
                let openings = if is_shown { std::mem::take(&mut tab.openings) } else { Vec::new() };
                for opening in openings {
                    if is_apart {
                        asks.push(News::OpensDevice(opener, opening));
                    } else {
                        platform::devices::open(opening);
                    }
                }
                if tab.page.was_cut() {
                    asks.push(News::Cuts(opener));
                }
                let (wanted, blocked): (Vec<_>, Vec<_>) =
                    tab.page.new_tabs().into_iter().partition(|new| new.is_wanted);
                let open = |new| {
                    let (mut page, id) = (tab.page.open(&new), next_id());
                    let asked = links.prepare(&mut page, id);
                    let frames = new.opener.as_ref().map(|spot| (opener, spot.frames().to_vec()));
                    let relation = News::Related(id, frames, new.tab.is_from_script());
                    (
                        relation,
                        id,
                        new.is_in_front,
                        Tab { is_waiting: true, ..Tab::new(id, page, tab.whose, asked) },
                    )
                };
                let opened: Vec<_> = wanted.into_iter().map(open).collect();
                let request = tab.page.file_request();
                let files = tab.files.take();
                let mut choices = tab.page.choice_request();
                if let Some(ChoiceRequest { area, .. }) = &mut choices {
                    *area = area.map(|length| length * tab.zoom);
                }
                let zoom = tab.zoom;
                let zoomed = |area: [i32; 4]| area.map(|length| (length as f32 * zoom).round() as i32);
                let picker = tab.page.picker_request().map(|request| {
                    News::WantsValue(opener, PickerRequest { area: zoomed(request.area), ..request })
                });
                let problem = tab
                    .page
                    .problem()
                    .map(|problem| News::Problem(opener, Problem { area: zoomed(problem.area), ..problem }));
                let site = tab.page.url().cloned();
                let mut wants: Vec<News> = asks.into_iter().chain(picker).chain(problem).collect();
                if let Some(site) = site {
                    let pastes = tab.page.clipboard_requests().into_iter();
                    wants.extend(
                        pastes.map(|tell| {
                            News::Wants(opener, Power::Clipboard, site.clone(), Reply::Paste(tell))
                        }),
                    );
                    let pastes = tab.page.clip_item_requests().into_iter();
                    wants.extend(pastes.map(|tell| {
                        News::Wants(opener, Power::Clipboard, site.clone(), Reply::PasteItem(tell))
                    }));
                    let asks = tab.page.permission_requests().into_iter();
                    wants.extend(asks.map(|(permission, tell)| {
                        News::Wants(opener, permission.into(), site.clone(), Reply::Permit(tell))
                    }));
                    wants.extend(tab.page.seekers().into_iter().map(|seeker| News::Seeks(opener, seeker)));
                    let notices = tab.page.notices().into_iter();
                    wants.extend(notices.map(|order| News::Notices(opener, site.clone(), order)));
                }
                let plays = tab.page.now_playing();
                if plays != tab.plays {
                    tab.plays.clone_from(&plays);
                    wants.push(News::Plays(opener, plays.map(Box::new)));
                }
                let copied = tab.page.copied().map(|text| News::Copies(opener, text));
                let copied = copied.or_else(|| Some(News::CopiesItem(opener, tab.page.copied_item()?)));
                let mut wishes = tab.page.wishes();
                // Nobody can use a page that asks again and again.
                wishes.retain(|wish| *wish != Wish::Print || !std::mem::replace(&mut tab.has_printed, true));
                let departure = tab.page.departure();
                let mut stays = false;
                // What was a file to save leaves the tab where it was before.
                if departure.is_none() && tab.has_arrived && (!tab.page.is_blank() || tab.page.is_stranded())
                {
                    tab.has_arrived = false;
                    stays = tab.page.is_blank();
                    if !stays {
                        tab.page.set_carrier(None);
                    }
                }
                // It changed its mind.
                stays |= tab.page.is_loading() && tab.leaves_for.take().is_some();
                if let Some(departure) = &departure {
                    tab.leaves_for = Some(departure.url().clone());
                }
                let wants = (copied, wants, departure, stays);
                (opened, blocked, wishes, request, choices, wants, files)
            });
            let Some((opened, blocked, wishes, request, choices, wants, files)) = found else {
                continue;
            };
            let (copied, wants, departure, stays) = wants;
            news.extend(copied);
            news.extend(wants);
            news.extend(choices.map(|request| News::WantsChoice(opener, request)));
            news.extend(request.map(|request| News::WantsFiles(opener, request)));
            news.extend(files);
            for (relation, tab, is_in_front, held) in opened {
                self.add(tab, held);
                self.watch();
                self.follow(Order::Wake(tab));
                news.extend([News::Opened { opener, tab, is_in_front }, relation]);
            }
            let urls = blocked.into_iter().filter_map(|new| new.url);
            news.extend(urls.map(|url| News::Blocked(opener, url)));
            news.extend(wishes.into_iter().map(|wish| match wish {
                Wish::Close => News::Closes(opener),
                Wish::Focus => News::Focuses(opener),
                Wish::Print => News::Prints(opener),
            }));
            // Nobody hears of anything here after this, such as of a file.
            news.extend(stays.then_some(News::Stays(opener)));
            news.extend(departure.map(|departure| News::Leaves(opener, departure)));
        }
        news
    }

    /// Shows sites as large as they should be.
    fn zoom(&mut self) {
        let mut changed = Vec::new();
        for (id, tab) in self.tabs.iter_mut().filter(|(_, tab)| tab.is_touched) {
            let zooms = self.zooms.get(&tab.whose);
            let zoom = tab.page.url().and_then(|url| zooms?.get(site_key(url))).copied().unwrap_or(1.0);
            if tab.zoom != zoom {
                tab.zoom = zoom;
                changed.push(*id);
            }
        }
        changed.into_iter().for_each(|tab| self.fit(Some(tab)));
    }

    /// Tells pages whether anyone can see them, and whether keys go there.
    fn watch(&mut self) {
        let shown: Vec<TabId> = self.panes.values().filter_map(|pane| pane.tab).collect();
        let used: Vec<TabId> =
            self.panes.values().filter(|pane| pane.has_focus).filter_map(|pane| pane.tab).collect();
        for (id, tab) in &mut self.tabs {
            let (is_shown, is_used) = (shown.contains(id), used.contains(id));
            // Pages lose the focus before they are hidden, and get it after they are seen.
            if !is_used {
                tab.page.set_focused(false);
            }
            tab.page.set_hidden(!is_shown);
            tab.is_touched |= is_shown && !tab.openings.is_empty();
            if is_used {
                tab.page.set_focused(true);
            }
        }
    }

    /// Gives a page the size of the pane that it is in.
    fn fit(&mut self, tab: Option<TabId>) {
        let Some(tab) = tab else { return };
        let Some(area) = self.panes.values().find(|pane| pane.tab == Some(tab)).map(|pane| pane.area) else {
            return;
        };
        if area.scale > 0.0 {
            self.with(tab, |Tab { page, zoom, .. }| {
                page.set_scale(area.scale * *zoom);
                page.resize(area.width / *zoom, area.height / *zoom);
            });
        }
    }

    fn leave(&mut self, pane: PaneId) {
        if self.panes.get_mut(&pane).is_some_and(|pane| pane.mouse.take().is_some()) {
            self.in_pane(pane, |page, _| page.mouse_left());
            self.show_link(pane, None);
        }
    }

    /// Something else may be under a mouse that did not move.
    fn look_at_rest(&mut self) {
        let now = Instant::now();
        let is_due = |(id, pane): (&PaneId, &Pane)| pane.look.is_some_and(|due| due <= now).then_some(*id);
        let due: Vec<PaneId> = self.panes.iter().filter_map(is_due).collect();
        for id in due {
            let Some(pane) = self.panes.get_mut(&id) else { continue };
            pane.look = None;
            let Some((x, y, modifiers)) = pane.mouse else { continue };
            // The page only hears of it if it is over something else.
            self.in_pane(id, |page, zoom| page.mouse_moved(x / zoom, y / zoom, modifiers));
            self.point(id);
        }
    }

    /// Tells what the mouse pointer should look like, if that changed.
    fn point(&mut self, id: PaneId) {
        let Some((x, y, _)) = self.panes.get(&id).and_then(|pane| pane.mouse) else { return };
        let found = self.in_pane(id, |page, zoom| {
            let (x, y) = (x / zoom, y / zoom);
            (page.cursor_at(x, y), page.link_at(x, y))
        });
        let (cursor, link) = found.unzip();
        self.show_link(id, link.flatten());
        if let Some(pane) = self.panes.get_mut(&id)
            && pane.cursor != cursor
            && let Some(cursor) = cursor
        {
            pane.cursor = Some(cursor);
            self.send(News::Cursor(id, cursor));
        }
    }

    fn show_link(&mut self, id: PaneId, link: Option<Url>) {
        if let Some(pane) = self.panes.get_mut(&id)
            && pane.link != link
        {
            pane.link.clone_from(&link);
            self.send(News::Link(id, link));
        }
    }

    /// When the next page wants to go on, or to be drawn.
    fn next_turn(&self) -> Option<Instant> {
        let turns = self.tabs.values().filter(|tab| tab.is_waiting && self.answer.is_none());
        let turns = turns.map(|tab| tab.turn + PAUSE).chain(self.answer);
        let hears =
            self.panes.values().filter_map(|pane| self.tabs.get(&pane.tab?).filter(|tab| tab.is_news)?.hears);
        let looks = self.panes.values().flat_map(|pane| [pane.due, pane.look]).flatten();
        let tidies = self.untidy().map(|(_, time)| time);
        turns.chain(looks).chain(hears.filter(|_| self.is_heard)).chain(tidies).min()
    }

    fn give_turns(&mut self) {
        let now = Instant::now();
        let due = self.tabs.iter().filter(|(_, tab)| tab.is_waiting && tab.turn + PAUSE <= now);
        let (mut due, others): (Vec<_>, Vec<_>) = due.partition(|(id, _)| self.is_shown(**id));
        // One that nobody sees is enough, and only while nobody waits.
        if !self.is_awaited.load(Ordering::Relaxed) {
            due.extend(others.into_iter().min_by_key(|(_, tab)| tab.turn));
        }
        let due: Vec<TabId> = due.into_iter().map(|(id, _)| *id).collect();
        for tab in due {
            self.with(tab, |tab| {
                (tab.is_waiting, tab.turn) = (false, now);
                tab.page.poll();
            });
        }
    }

    /// Tells what changed about the tabs.
    fn tell(&mut self) {
        let touched: Vec<TabId> =
            self.tabs.iter().filter(|(_, tab)| tab.is_touched).map(|(id, _)| *id).collect();
        for id in touched {
            let state = self.with(id, |tab| {
                (tab.is_touched, tab.is_news) = (false, true);
                let numbers = (tab.followed, tab.left);
                state(&mut tab.page, numbers, tab.leaves_for.as_ref(), tab.told.as_ref())
            });
            if let (Some(Some(state)), Some(tab)) = (state, self.tabs.get_mut(&id)) {
                tab.told = Some(state.clone());
                self.send(News::State(id, state.into()));
            }
        }
    }

    /// Has screen readers hear everything about a page the next time.
    fn unhear(&mut self, tab: TabId) {
        if let Some(tab) = self.tabs.get_mut(&tab) {
            (tab.is_news, tab.hears, tab.heard) = (true, None, None);
            tab.page.forget_accessible();
        }
    }

    /// Tells screen readers what changed about pages that show. Those that
    /// always change only do so now and then.
    fn tell_readers(&mut self) {
        if !self.is_heard {
            return;
        }
        let shown: Vec<TabId> = self.panes.values().filter_map(|pane| pane.tab).collect();
        for id in shown {
            let start = Instant::now();
            let Some(tab) = self.tabs.get_mut(&id).filter(|tab| tab.is_news) else { continue };
            // It is asked again once that is over.
            if tab.hears.is_some_and(|due| due > start) {
                continue;
            }
            let updates = self.with(id, |tab| {
                let updates = tab.page.read_accessible();
                let around = |update: &Update| (update.focus, update.selection, update.scroll);
                let now = Some(updates.iter().map(around).collect());
                let has_moved = tab.heard != now;
                tab.heard = now;
                let is_same = |update: &Update| update.nodes.is_empty() && update.gone.is_empty();
                (has_moved || !updates.iter().all(is_same)).then_some(updates)
            });
            if let Some(tab) = self.tabs.get_mut(&id) {
                (tab.is_touched, tab.is_news) = (false, false);
                tab.hears = Some(Instant::now() + READING_PAUSE.max(start.elapsed() * READING_SHARE));
            }
            if let Some(Some(updates)) = updates {
                self.send(News::Accessible(id, updates));
            }
        }
    }

    /// Shows what changed, at once if the user waits for it. Returns whether
    /// nothing is left for later.
    fn draw(&mut self, is_answer: bool) -> bool {
        let mut is_done = true;
        let panes: Vec<PaneId> = self.panes.keys().copied().collect();
        for id in panes {
            let Some(pane) = self.panes.get_mut(&id) else { continue };
            let Some(tab) = pane.tab else { continue };
            pane.due = None;
            // Something else is still shown in its place.
            if self.tabs.get(&tab).is_some_and(|tab| tab.has_arrived && tab.page.is_blank()) {
                continue;
            }
            let Some((needs_drawing, is_busy)) =
                self.tabs.get(&tab).map(|tab| (tab.page.needs_drawing(), tab.is_waiting && !is_answer))
            else {
                continue;
            };
            if pane.area.scale <= 0.0 {
                continue;
            }
            // What the user did replaces what waits.
            if pane.is_full && !is_answer {
                is_done &= !needs_drawing;
                continue;
            }
            if !(pane.is_stale || needs_drawing) {
                if let Some(turn) = pane.turned.take() {
                    let _ = self.jobs.send(Job::Turned(id, turn));
                }
                if !is_busy && !is_answer {
                    // It changed nothing.
                    self.asked = None;
                }
                continue;
            }
            pane.frames.changed();
            pane.is_busy.store(true, Ordering::Relaxed);
            let next = match is_answer {
                true => pane.frames.answer(),
                false => pane.frames.turn(|| {
                    pane.is_busy.store(is_busy, Ordering::Relaxed);
                    false
                }),
            };
            // A new size or another tab does not wait.
            if let (Next::Wait(due), false) = (next, pane.is_stale) {
                pane.due = due;
                is_done = false;
                continue;
            }
            let start = Instant::now();
            let is_needed = std::mem::take(&mut pane.is_stale);
            pane.is_full = true;
            let (area, turned, asked) = (pane.area, pane.turned.take(), self.asked.take());
            let scene = self.with(tab, |Tab { page, zoom, .. }| {
                let scale = area.scale * *zoom;
                let scene = page.played_scene(scale);
                let ahead = page.ahead();
                Shot { tab, area, scale, zoom: *zoom, scene, ahead, turned, asked, is_answer, is_needed }
            });
            let Some(pane) = self.panes.get_mut(&id) else { continue };
            pane.frames.drawn(start);
            pane.is_full = scene.is_some();
            if let Some(shot) = scene {
                // What only moves along its track would come here again and again.
                let list = (Arc::as_ptr(&shot.scene.list).addr(), shot.scene.scroll);
                let is_other = pane.list.replace(list) != Some(list) || shot.scene.tracks.is_empty();
                let look = pane.mouse.filter(|_| is_other).map(|_| Instant::now() + LOOK);
                pane.look = pane.look.or(look);
                // This only fails along with the whole browser.
                let _ = self.jobs.send(Job::Show(id, shot.into()));
                if is_answer {
                    self.is_urgent.store(true, Ordering::Relaxed);
                }
            }
        }
        is_done
    }
}

/// What has the focus in a document, what is selected, and how far it is
/// scrolled.
type Around = (Option<Id>, Option<[Spot; 2]>, [f32; 2]);

/// What a page needs to reach the rest of the browser.
struct Links {
    own: Sender<Order>,
    outbox: Sender<News>,
    wake: Waker,
    files: AllFiles,
}

impl Links {
    /// Returns what the page asks from now on.
    fn prepare(&self, page: &mut Page, id: TabId) -> Rc<RefCell<Dialogs>> {
        let own = self.own.clone();
        // This only fails once the thread is gone.
        page.set_waker(Arc::new(move || _ = own.send(Order::Wake(id))));
        page.set_tab_number(id);
        page.set_wants_icons(true);
        page.set_saves_files(true);
        page.set_has_clip_items(platform::HAS_CLIP_ITEMS);
        let (outbox, wake, files) = (self.outbox.clone(), self.wake.clone(), self.files.clone());
        let asked = Rc::<RefCell<Dialogs>>::default();
        let known = asked.clone();
        page.set_asker(Some(Rc::new(move |dialog, url| {
            let mut asked = asked.borrow_mut();
            let (site, leaves) = (url.map(site_key), *dialog == Dialog::Leave);
            if asked.site.as_deref() != site {
                *asked = Dialogs { site: site.map(str::to_owned), ..Dialogs::default() };
            }
            // Whoever wants to leave has to be asked by the browser, but a page
            // that tries again and again gets the same answer.
            if if leaves { asked.stays } else { asked.is_blocked } {
                return None;
            }
            let can_block = asked.count > 0 && !leaves;
            asked.count += 1;
            let (sender, answer) = channel();
            let question = Question::new(dialog.clone(), url.cloned(), can_block, sender);
            outbox.send(News::Asks(id, question)).ok()?;
            wake();
            let answer = loop {
                match answer.recv_timeout(FILES_PAUSE) {
                    Ok(answer) => break answer,
                    Err(RecvTimeoutError::Disconnected) => return None,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                let known = files.borrow();
                let news: Vec<News> = known.iter().filter_map(Weak::upgrade).flat_map(|f| f.take()).collect();
                if !news.is_empty() {
                    // This only fails once the window is gone.
                    news.into_iter().for_each(|news| _ = outbox.send(news));
                    wake();
                }
            };
            match answer {
                Answer::Yes(text) => Some(text),
                Answer::No => {
                    asked.stays |= leaves;
                    None
                }
                Answer::Block => {
                    asked.is_blocked = true;
                    None
                }
            }
        })));
        known
    }
}

/// What settings for a site are kept by.
pub fn site_key(url: &Url) -> &str {
    url.host_str().filter(|host| !host.is_empty()).unwrap_or(url.scheme())
}

/// Whether a later order makes this one pointless, or includes it.
fn replaces(next: &Order, order: &Order) -> bool {
    match (next, order) {
        (Order::Find(a, _), Order::Find(b, _)) => a == b,
        (Order::Moved(a, ..), Order::Moved(b, ..)) | (Order::Area(a, _), Order::Area(b, _)) => a == b,
        (Order::Hovering(a, Some(_)), Order::Hovering(b, Some(_))) => a == b,
        _ => false,
    }
}

/// What to tell about a page, or nothing if that did not change.
fn state(
    page: &mut Page,
    (followed, left): (u64, u64),
    leaves_for: Option<&Url>,
    told: Option<&State>,
) -> Option<State> {
    let may_object = page.may_object();
    let fullscreen = page.fullscreen_element().is_some();
    let pointer_lock = page.wants_pointer_lock();
    let gamepads = page.wants_gamepads();
    let records = page.recording();
    let page = &*page;
    let target = page.loading().map(|(url, _)| url).or(leaves_for);
    let is_loading = page.is_loading() || leaves_for.is_some();
    // The history only changes along with one of these.
    if let Some(told) = told
        && (told.followed, told.left) == (followed, left)
        && told.url.as_ref() == page.url()
        && told.title == page.title()
        && told.is_loading == is_loading
        && told.target.as_ref() == target
        && told.icon.as_ref() == page.icon()
        && told.failure.as_ref() == page.failure()
        && told.sign_in.as_ref() == page.sign_in()
        && told.may_object == may_object
        && told.fullscreen == fullscreen
        && told.pointer_lock == pointer_lock
        && told.gamepads == gamepads
        && told.records == records
        && (told.can_go(-1), told.can_go(1)) == (page.can_go_back(), page.can_go_forward())
    {
        return None;
    }
    let (visits, current) = page.visits();
    Some(State {
        url: page.url().cloned(),
        title: page.title().to_owned(),
        is_loading,
        target: target.cloned(),
        followed,
        icon: page.icon().cloned(),
        failure: page.failure().cloned(),
        visits,
        current,
        sign_in: page.sign_in().cloned(),
        may_object,
        fullscreen,
        left,
        pointer_lock,
        gamepads,
        records,
    })
}

/// What keys do that no page wanted. Returns whether this was one of them.
fn scroll(page: &mut Page, key: &Key) -> bool {
    let Modifiers { shift, control, alt, meta } = key.modifiers;
    if control || alt {
        return false;
    }
    let (by, in_pages) = match key.key.as_str() {
        "ArrowDown" if meta => ([0.0, FAR], false),
        "ArrowUp" if meta => ([0.0, -FAR], false),
        _ if meta => return false,
        "PageUp" | "PageDown" | "Home" | "End" => {
            let action = match key.key.as_str() {
                "PageUp" => BlockKey::PageUp,
                "PageDown" => BlockKey::PageDown,
                "Home" => BlockKey::Home,
                _ => BlockKey::End,
            };
            page.scroll_block_by_key(action);
            return true;
        }
        "ArrowDown" => ([0.0, LINE], false),
        "ArrowUp" => ([0.0, -LINE], false),
        "ArrowRight" => ([LINE, 0.0], false),
        "ArrowLeft" => ([-LINE, 0.0], false),
        " " if shift => ([0.0, -1.0], true),
        " " => ([0.0, 1.0], true),
        _ => return false,
    };
    page.scroll_by_key(by, in_pages);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_navigation_runs_only_after_editing_and_keydown_handlers() {
        let mut page = Page::new(400.0, 300.0);
        page.load_html(
            "<style>#pane {overflow:auto; height:80px; width:240px}
             #tile {height:400px}</style><div id=pane tabindex=0><div id=tile>
             <input id=field value=abcd></div></div>",
            None,
        );
        page.wait();
        let press = |page: &mut Page, name: &str| {
            let key = Key { key: name.into(), ..Key::default() };
            page.key_pressed(&key) && scroll(page, &key)
        };
        page.evaluate("field.focus(); field.setSelectionRange(2,2)").unwrap();
        assert!(!press(&mut page, "Home"));
        assert_eq!(page.evaluate("field.selectionStart").unwrap(), "0");
        assert!(!press(&mut page, "End"));
        assert_eq!(page.evaluate("field.selectionStart").unwrap(), "4");
        page.evaluate("pane.focus(); pane.onkeydown = e => e.preventDefault()").unwrap();
        assert!(!press(&mut page, "PageDown"));
        assert_eq!(page.evaluate("pane.scrollTop").unwrap(), "0");
        page.evaluate("pane.onkeydown = null").unwrap();
        for (key, y) in [("PageDown", "70"), ("End", "320"), ("PageUp", "250"), ("Home", "0"), (" ", "70")] {
            assert!(press(&mut page, key), "{key}");
            assert_eq!(page.evaluate("pane.scrollTop").unwrap(), y, "{key}");
        }
    }

    /// Waits until a page shows in a color and its script has run, which sets
    /// the title. Pages can show before that.
    fn wait_for(pages: &Pages, color: [u8; 3], title: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        let mut is = (false, false);
        while is != (true, true) {
            assert!(Instant::now() < end, "it shows, and has the title: {is:?}");
            match pages.wait(Duration::from_secs(1)) {
                Some(News::Frame(pane, Frame { pixels, .. })) => {
                    is.0 = pixels[..3] == color;
                    pages.give_back(pane, pixels);
                }
                Some(News::State(_, state)) => is.1 = state.title == title,
                _ => {}
            }
        }
    }

    #[test]
    fn wheels_do_not_wait_for_scripts() {
        let pages = Pages::start(Arc::new(|| {}), None, None).unwrap();
        let (tab, pane) = (next_id(), next_id());
        pages.send(Order::Open { tab, space: FIRST, is_private: false, history: None });
        pages.send(Order::Area(pane, Area { width: 50.0, height: 50.0, scale: 1.0 }));
        pages.send(Order::Show(pane, Some(tab)));
        let url = "data:text/html,<style>*{margin:0}p{height:90px}</style><p style=background:red>\
            <p style=background:lime><p><script>onkeydown=()=>{let end=Date.now()+3000;while(Date.now()<end);};\
            document.title='ready'</script>";
        pages.send(Order::Navigate(tab, Url::parse(url).unwrap(), next_id()));
        let shows = |color: [u8; 3]| {
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end {
                if let Some(News::Frame(pane, Frame { pixels, .. })) = pages.wait(Duration::from_secs(1)) {
                    let is_it = pixels[..3] == color;
                    pages.give_back(pane, pixels);
                    if is_it {
                        return true;
                    }
                }
            }
            false
        };
        wait_for(&pages, [255, 0, 0], "ready");
        let key =
            Key { key: "a".into(), code: "KeyA".into(), modifiers: Modifiers::default(), repeat: false };
        pages.send(Order::KeyPressed(pane, key));
        std::thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        pages.wheel(pane, Wheel::Turned(9.0, 9.0, [0.0, 90.0]), Modifiers::default());
        assert!(shows([0, 255, 0]));
        assert!(start.elapsed() < Duration::from_secs(2), "it took {:?}", start.elapsed());
    }

    #[test]
    fn answers_show_before_scripts_go_on() {
        let pages = Pages::start(Arc::new(|| {}), None, None).unwrap();
        let (tab, pane) = (next_id(), next_id());
        pages.send(Order::Open { tab, space: FIRST, is_private: false, history: None });
        pages.send(Order::Area(pane, Area { width: 50.0, height: 50.0, scale: 1.0 }));
        pages.send(Order::Show(pane, Some(tab)));
        let url = "data:text/html,<body style=background:red><script>onkeydown=()=>{\
            document.body.style.background='lime';let end=Date.now()+3000;\
            setTimeout(()=>{while(Date.now()<end);})};document.title='ready'</script>";
        pages.send(Order::Navigate(tab, Url::parse(url).unwrap(), next_id()));
        wait_for(&pages, [255, 0, 0], "ready");
        let key =
            Key { key: "a".into(), code: "KeyA".into(), modifiers: Modifiers::default(), repeat: false };
        pages.send(Order::KeyPressed(pane, key));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            let Some(News::Frame(pane, Frame { pixels, .. })) = pages.wait(Duration::from_secs(1)) else {
                continue;
            };
            let is_answer = pixels[..3] == [0, 255, 0];
            pages.give_back(pane, pixels);
            if is_answer {
                let took = start.elapsed();
                assert!(took < Duration::from_secs(2), "it took {took:?}");
                return;
            }
        }
        panic!("it never shows");
    }

    #[test]
    fn a_mouse_at_rest_knows_what_is_under_it() {
        let pages = Pages::start(Arc::new(|| {}), None, None).unwrap();
        let (tab, pane) = (next_id(), next_id());
        pages.send(Order::Open { tab, space: FIRST, is_private: false, history: None });
        pages.send(Order::Area(pane, Area { width: 50.0, height: 50.0, scale: 1.0 }));
        pages.send(Order::Show(pane, Some(tab)));
        // The link goes away once the mouse was over it for a while. What is there
        // then only turns green if it knows of the mouse, which never moves.
        let url = "data:text/html,<style>*{margin:0;display:block;height:90px}a{background:red}\
            p:hover{background:lime}head{display:none}</style><a href=x:y></a><p></p><script>let a=document.links[0];\
            a.onmouseover=()=>setTimeout(()=>a.remove(),300);onmousemove=()=>document.title+='m';\
            document.title='s'</script>";
        pages.send(Order::Navigate(tab, Url::parse(url).unwrap(), next_id()));
        let end = Instant::now() + Duration::from_secs(30);
        let (mut cursors, mut links, mut title, mut color) = (Vec::new(), Vec::new(), String::new(), [0; 3]);
        let mut is_over = false;
        // The page can show what is under the mouse before the pointer changes,
        // of which there is news after that of the link.
        while Instant::now() < end
            && (color != [0, 255, 0]
                || links.last() != Some(&false)
                || cursors.last() != Some(&MouseCursor::Default))
        {
            match pages.wait(Duration::from_secs(1)) {
                Some(News::Frame(pane, Frame { pixels, .. })) => {
                    color = [pixels[0], pixels[1], pixels[2]];
                    pages.give_back(pane, pixels);
                }
                Some(News::Cursor(_, cursor)) => cursors.push(cursor),
                Some(News::Link(_, link)) => links.push(link.is_some()),
                Some(News::State(_, state)) => title.clone_from(&state.title),
                _ => {}
            }
            // The link can show before the script listens.
            if !is_over && color == [255, 0, 0] && title == "s" {
                pages.send(Order::Moved(pane, 9.0, 9.0, Modifiers::default(), Instant::now()));
                is_over = true;
            }
        }
        assert_eq!((color, links), ([0, 255, 0], vec![true, false]));
        assert!(cursors.len() >= 2 && cursors.first() != cursors.last(), "{cursors:?}");
        assert_eq!(title, "sm");
    }

    #[test]
    fn a_mouse_that_was_there_before_the_page_knows_it_too() {
        let pages = Pages::start(Arc::new(|| {}), None, None).unwrap();
        let (tab, pane) = (next_id(), next_id());
        pages.send(Order::Open { tab, space: FIRST, is_private: false, history: None });
        pages.send(Order::Area(pane, Area { width: 50.0, height: 50.0, scale: 1.0 }));
        pages.send(Order::Show(pane, Some(tab)));
        pages.send(Order::Moved(pane, 9.0, 9.0, Modifiers::default(), Instant::now()));
        // Nothing is red or lime unless the mouse is over it.
        let url = "data:text/html,<style>*{margin:0;display:block;height:90px}head{display:none}\
            a:hover{background:red}p:hover{background:lime}</style><a href=x:y></a><p></p>\
            <script>onkeydown=()=>document.links[0].remove();document.title='ready'</script>";
        pages.send(Order::Navigate(tab, Url::parse(url).unwrap(), next_id()));
        let end = Instant::now() + Duration::from_secs(30);
        let (mut cursors, mut links, mut title, mut color) = (Vec::new(), Vec::new(), String::new(), [0; 3]);
        let mut is_pressed = false;
        // The page can show what is under the mouse before the pointer changes,
        // of which there is news after that of the link.
        while Instant::now() < end
            && (color != [0, 255, 0]
                || links.last() != Some(&false)
                || cursors.last() != Some(&MouseCursor::Default))
        {
            match pages.wait(Duration::from_secs(1)) {
                Some(News::Frame(pane, Frame { pixels, .. })) => {
                    color = [pixels[0], pixels[1], pixels[2]];
                    pages.give_back(pane, pixels);
                }
                Some(News::Cursor(_, cursor)) => cursors.push(cursor),
                Some(News::Link(_, link)) => links.push(link.is_some()),
                Some(News::State(_, state)) => title.clone_from(&state.title),
                _ => {}
            }
            if !is_pressed && color == [255, 0, 0] && title == "ready" && links == [true] {
                pages.send(Order::KeyPressed(pane, Key { key: "a".into(), ..Key::default() }));
                is_pressed = true;
            }
        }
        assert_eq!((color, links), ([0, 255, 0], vec![true, false]));
        assert!(
            cursors.len() >= 2
                && cursors[cursors.len() - 2..] == [MouseCursor::Pointer, MouseCursor::Default]
        );
    }

    /// `cargo test --release -p spook-browser measure -- --ignored --nocapture`
    #[test]
    #[ignore = "prints how long things take"]
    fn measure() {
        const AREA: Area = Area { width: 1440.0, height: 900.0, scale: 2.0 };
        fn frame(pages: &Pages) -> bool {
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end {
                if let Some(News::Frame(pane, Frame { pixels, .. })) = pages.wait(Duration::from_secs(1)) {
                    pages.give_back(pane, pixels);
                    return true;
                }
            }
            false
        }
        /// Until nothing is drawn for a while.
        fn rest(pages: &Pages) {
            let mut last = Instant::now();
            while last.elapsed() < Duration::from_millis(300) {
                if let Some(News::Frame(pane, Frame { pixels, .. })) = pages.wait(Duration::from_millis(50)) {
                    pages.give_back(pane, pixels);
                    last = Instant::now();
                }
            }
        }
        let print = |name: &str, mut times: Vec<Duration>| {
            times.sort();
            let at = |share: usize| times[(times.len() * share / 100).min(times.len() - 1)];
            println!("{name:<24} median {:>9.2?}  95% {:>9.2?}  fastest {:>9.2?}", at(50), at(95), times[0]);
        };
        let section = "<section><h2>Section</h2><p>The quick brown fox jumps over the lazy dog, then <b>rests</b> \
            for <i>some</i> minutes before <a href=x>doing it again</a>.</p><ul><li>One<li>Two</ul></section>";
        let page = |start: &str| {
            Url::parse(&format!(
                "data:text/html,<style>body{{font:16px sans-serif}}</style>{start}{}",
                section.repeat(400)
            ))
            .unwrap()
        };
        let (long, field) = (page(""), page("<textarea rows=5 cols=80></textarea>"));
        let mut kept = None;
        let (mut starts, mut paints) = (Vec::new(), Vec::new());
        for _ in 0..15 {
            let start = Instant::now();
            let pages = Pages::start(Arc::new(|| {}), None, None).unwrap();
            let (tab, pane) = (next_id(), next_id());
            pages.send(Order::Open { tab, space: FIRST, is_private: false, history: None });
            pages.send(Order::Area(pane, AREA));
            pages.send(Order::Show(pane, Some(tab)));
            assert!(frame(&pages));
            starts.push(start.elapsed());
            rest(&pages);
            let start = Instant::now();
            pages.send(Order::Navigate(tab, long.clone(), 0));
            assert!(frame(&pages));
            paints.push(start.elapsed());
            kept = Some((pages, tab, pane));
        }
        print("start to first frame", starts);
        print("address to first frame", paints);
        let (pages, tab, pane) = kept.unwrap();
        rest(&pages);
        let mut turns = Vec::new();
        for turn in 0..300 {
            // What is still on its way answers something else.
            while let Some(news) = pages.wait(Duration::ZERO) {
                if let News::Frame(pane, Frame { pixels, .. }) = news {
                    pages.give_back(pane, pixels);
                }
            }
            let start = Instant::now();
            let by = if turn / 50 % 2 == 0 { 120.0 } else { -120.0 };
            pages.wheel(pane, Wheel::Turned(700.0, 400.0, [0.0, by]), Modifiers::default());
            assert!(frame(&pages));
            turns.push(start.elapsed());
            std::thread::sleep(Duration::from_millis(5));
        }
        print("wheel to frame", turns);
        pages.send(Order::Navigate(tab, field, 0));
        assert!(frame(&pages));
        rest(&pages);
        pages.send(Order::Pressed(pane, 60.0, 40.0, 0, Modifiers::default(), Instant::now()));
        pages.send(Order::Released(pane, 60.0, 40.0, 0, Modifiers::default(), Instant::now()));
        let mut letters = Vec::new();
        for _ in 0..100 {
            // The caret blinks as well.
            rest(&pages);
            let start = Instant::now();
            let key = Key { key: "a".into(), ..Key::default() };
            pages.send(Order::KeyPressed(pane, key));
            assert!(frame(&pages));
            letters.push(start.elapsed());
        }
        print("letter to frame", letters);
        let own = std::process::id().to_string();
        let ps = std::process::Command::new("ps").args(["-A", "-o", "pid=,ppid=,rss="]).output().unwrap();
        let all: Vec<Vec<u64>> = String::from_utf8_lossy(&ps.stdout)
            .lines()
            .map(|line| line.split_whitespace().filter_map(|part| part.parse().ok()).collect())
            .collect();
        for part in all.iter().filter(|part| part.len() == 3) {
            if part[0].to_string() == own || part[1].to_string() == own {
                println!("process {} has {} MB", part[0], part[2] / 1024);
            }
        }
    }
}
