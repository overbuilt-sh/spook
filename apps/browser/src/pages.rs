//! Web pages, in a process of their own.
//!
//! However long a page takes, the window stays usable, and a page that breaks
//! the engine does not take the browser down. The window sends [`Order`]s and
//! gets [`News`]. All pages are on one thread, as they share fonts and stored
//! data. See [`crate::process`] for how both sides talk.

use crate::frames::{Frames, Next};
use crate::painter::{self, Job, Shot};
use crate::powers::{Agreed, Power, Reply, Said};
use crate::printing::{self, Purpose};
use crate::process::{Event, Process};
use serde::{Deserialize, Serialize};
use spook_engine::{
    Borders, ChoiceRequest, ChosenFile, Clip, Context, Departure, Dialog, Download, Failure, FileRequest,
    Finding, Key, Modifiers, MouseCursor, NodeId, NoticeOrder, Noticed, Page, Permission, Permit, Picture,
    Region, Seeker, Services, SignIn, SiteData, TellPermit, Url, Visit, Wish, is_file, is_web, wire,
};
use spook_ipc::Memory;
use spook_remote::flow::Piece;
use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

pub type TabId = u64;

/// An id that nothing else has.
pub fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A window, or rather the part of it that shows a page.
pub type PaneId = u64;

/// How far one arrow key press or wheel notch scrolls.
pub const LINE: f32 = 40.0;
/// Further than any page goes.
const FAR: f32 = 1e9;
/// How often tabs that nobody sees get their turn.
const PAUSE: Duration = Duration::from_secs(1);
/// How long after a change of the page to look what is under the mouse now.
const LOOK: Duration = Duration::from_millis(100);
/// Pages with deep trees need more than threads usually get.
pub const STACK: usize = 256 << 20;
/// How many files a page can save until the user does something with it again.
const MAX_FILES: usize = 10;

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

#[derive(Serialize, Deserialize)]
pub enum Order {
    /// Makes a page.
    Open {
        tab: TabId,
        is_private: bool,
        history: Option<(Vec<Visit>, usize)>,
    },
    Close(TabId),
    /// The number is higher than that of orders before it.
    Navigate(TabId, Url, u64),
    Reload(TabId),
    Stop(TabId),
    /// This many entries forward, or back if negative.
    Go(TabId, isize),
    Show(PaneId, Option<TabId>),
    Area(PaneId, Area),
    /// How large sites are shown, by [`site_key`], in private tabs or others.
    Zooms(bool, BTreeMap<String, f32>),
    /// What sites may do in private tabs or others, by origin and name. What
    /// counts for others counts in private ones as well.
    Permits(bool, Said),
    /// What became of something that the page has shown.
    Noticed(TabId, u64, Noticed),
    /// Whether the user prefers dark pages.
    PrefersDark(bool),
    LessMotion(bool),
    Moved(PaneId, f32, f32, Modifiers),
    Left(PaneId),
    Pressed(PaneId, f32, f32, u8, Modifiers),
    Released(PaneId, f32, f32, u8, Modifiers),
    Wheel(PaneId, Turn, Modifiers),
    KeyPressed(PaneId, Key),
    KeyReleased(PaneId, Key),
    Paste(PaneId, Clip),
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
    /// The files that the user chose for what the page asked last.
    Files(TabId, Vec<ChosenFile>),
    /// The option that the user chose for what the page asked last.
    Pick(TabId, NodeId),
    /// Goes on with what a page of another process began.
    Arrive(TabId, Departure),
    /// Saves something as a file.
    Download(TabId, Url),
    /// Makes a file of the page on paper of this size, see [`News::Printed`].
    Print(TabId, Purpose, [f32; 2]),
    /// The name and the password that the user has on a server.
    SignIn(TabId, String, String),
    /// Asks whether something is lost if the tab closes, see [`News::Objects`].
    AskToClose(TabId),
    /// Asks what sites have stored, in private windows or others.
    SiteData(PaneId, bool),
    /// Removes what a site stored, or all of them.
    ForgetSite(bool, Option<String>),
    /// What a pane shows is being drawn, so that the next can follow.
    Taken(PaneId),
    /// Drawing a page broke the engine.
    Broke(TabId),
    /// Something happened in the background.
    Wake(TabId),
    /// Writes everything to disk, and says where all tabs are. [`News::Saved`]
    /// comes last.
    Save(u64),
    Quit,
    /// The answer of the user, which has to come after [`Order::Permits`]. This is
    /// only said within a process.
    #[serde(skip)]
    Grant(TellPermit, Permit),
}

/// Whom an order is for.
enum For {
    Tab(TabId),
    Pane(PaneId),
    All,
}

impl Order {
    fn target(&self) -> For {
        match self {
            Self::Open { tab, .. }
            | Self::Close(tab)
            | Self::Navigate(tab, ..)
            | Self::Reload(tab)
            | Self::Stop(tab)
            | Self::Go(tab, _)
            | Self::Find(tab, _)
            | Self::FindNext(tab, _)
            | Self::Files(tab, _)
            | Self::Pick(tab, _)
            | Self::Arrive(tab, _)
            | Self::Download(tab, _)
            | Self::Print(tab, ..)
            | Self::SignIn(tab, ..)
            | Self::AskToClose(tab)
            | Self::Broke(tab)
            | Self::Noticed(tab, ..)
            | Self::Wake(tab) => For::Tab(*tab),
            Self::Show(pane, _)
            | Self::Area(pane, _)
            | Self::Moved(pane, ..)
            | Self::Left(pane)
            | Self::Pressed(pane, ..)
            | Self::Released(pane, ..)
            | Self::Wheel(pane, ..)
            | Self::KeyPressed(pane, _)
            | Self::KeyReleased(pane, _)
            | Self::Paste(pane, _)
            | Self::Compose { pane, .. }
            | Self::FinishComposing(pane)
            | Self::Copy { pane, .. }
            | Self::SelectAll(pane)
            | Self::SiteData(pane, _)
            | Self::Taken(pane) => For::Pane(*pane),
            Self::Zooms(..)
            | Self::Permits(..)
            | Self::Grant(..)
            | Self::PrefersDark(_)
            | Self::LessMotion(_)
            | Self::ForgetSite(..)
            | Self::Save(_)
            | Self::Quit => For::All,
        }
    }

    /// Whether the user waits for this to happen. A script that waits for an
    /// answer of the user does not get to be in the way then.
    fn is_urgent(&self) -> bool {
        !matches!(
            self,
            Self::Area(..)
                | Self::Zooms(..)
                | Self::Permits(..)
                | Self::PrefersDark(_)
                | Self::LessMotion(_)
                | Self::Moved(..)
                | Self::Left(_)
                | Self::Released(..)
                | Self::KeyReleased(..)
                | Self::Wake(_)
                | Self::Wheel(_, Turn { what: Wheel::Started, .. }, _)
        )
    }
}

/// Tells a script the answer.
pub struct Answering(Option<Box<dyn FnOnce(Answer) + Send>>);

impl Answering {
    pub fn new(tell: impl FnOnce(Answer) + Send + 'static) -> Self {
        Self(Some(Box::new(tell)))
    }

    pub fn send(mut self, answer: Answer) {
        if let Some(tell) = self.0.take() {
            tell(answer);
        }
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        if let Some(tell) = self.0.take() {
            tell(Answer::No);
        }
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
    pub(crate) answer: Answering,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Yes(String),
    No,
    /// No, and also to all others until the page is left.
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
    State(TabId, Box<State>),
    Cursor(PaneId, MouseCursor),
    Copied(PaneId, Clip),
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
    /// The page wants to have something shown.
    Notices(TabId, Url, NoticeOrder),
    /// A control of the page wants to show its options.
    WantsChoice(TabId, ChoiceRequest),
    /// The page wants to be printed.
    Prints(TabId),
    Printed(TabId, Purpose, Result<Paper, String>),
    /// What a search has found, or nothing if the page is gone.
    Found(TabId, Option<Finding>),
    SiteData(PaneId, Vec<SiteData>),
    /// Whether the page wants to keep its tab open.
    Objects(TabId, bool),
    /// The page goes where only another process does.
    Leaves(TabId, Departure),
    /// All of an [`Order::Save`] is done.
    Saved(u64),
    // These are said in another way between the processes. They have to come last,
    // as the others would be counted wrong.
    #[serde(skip)]
    Frame(PaneId, Frame),
    #[serde(skip)]
    Asks(TabId, Question),
    /// A script of this page wants to do what the user has to allow.
    #[serde(skip)]
    Wants(TabId, Power, Url, Reply),
    /// The page may know where the user is.
    #[serde(skip)]
    Seeks(TabId, Seeker),
    /// A file to save, or why there is none.
    #[serde(skip)]
    Download(TabId, Result<Download, String>),
}

/// A file in the format of [`crate::printing`].
#[derive(Serialize, Deserialize)]
pub struct Paper(#[serde(with = "wire::vec")] pub Vec<u8>);

impl News {
    /// The tab that this is about, if it is about one.
    pub fn tab(&self) -> Option<TabId> {
        match self {
            Self::State(tab, _)
            | Self::Broken(tab)
            | Self::Opened { opener: tab, .. }
            | Self::Blocked(tab, _)
            | Self::Closes(tab)
            | Self::Focuses(tab)
            | Self::Asks(tab, _)
            | Self::WantsFiles(tab, _)
            | Self::Copies(tab, _)
            | Self::Wants(tab, ..)
            | Self::Seeks(tab, _)
            | Self::Notices(tab, ..)
            | Self::WantsChoice(tab, _)
            | Self::Download(tab, _)
            | Self::Prints(tab)
            | Self::Printed(tab, ..)
            | Self::Found(tab, _)
            | Self::Leaves(tab, _)
            | Self::Objects(tab, _) => Some(*tab),
            Self::Frame(_, frame) => Some(frame.tab),
            Self::Cursor(..)
            | Self::Copied(..)
            | Self::Caret(..)
            | Self::FreeKey(..)
            | Self::Link(..)
            | Self::Menu(..)
            | Self::SiteData(..)
            | Self::Saved(_) => None,
        }
    }

    /// The pane that this is about, if a page in it says so.
    pub fn pane(&self) -> Option<PaneId> {
        match self {
            Self::Cursor(pane, _)
            | Self::Copied(pane, _)
            | Self::Caret(pane, _)
            | Self::FreeKey(pane, _)
            | Self::Link(pane, _)
            | Self::Menu(pane, ..)
            | Self::Frame(pane, _) => Some(*pane),
            _ => None,
        }
    }
}

/// What the pages say in their process.
pub enum Told {
    News(News),
    /// The memory with this number has what a pane shows.
    Frame {
        pane: PaneId,
        tab: TabId,
        area: Area,
        id: u64,
    },
    Asks {
        tab: TabId,
        dialog: Dialog,
        url: Option<Url>,
        can_block: bool,
        answer: Sender<Answer>,
    },
    Wants(TabId, Power, Url, Reply),
    Seeks(TabId, Url, Seeker),
    Download(TabId, Result<Download, String>),
    File(u64, Piece),
}

impl From<News> for Told {
    fn from(news: News) -> Self {
        Self::News(news)
    }
}

pub struct Frame {
    pub tab: TabId,
    pub area: Area,
    pub id: u64,
    /// Tightly packed RGBA. The process of the pages can still change it.
    pub pixels: Arc<Memory>,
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
}

impl State {
    pub fn can_go(&self, by: isize) -> bool {
        self.current.checked_add_signed(by).is_some_and(|index| index < self.visits.len())
    }
}

pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The window's side.
/// Pages that share a process. Those with other cookies and stored data never
/// do, and neither do files of the user and the web.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Group {
    pub is_private: bool,
    pub is_files: bool,
}

impl Group {
    /// Whether it gets to know what sites may do in private windows, or in others.
    fn hears_permits(self, is_private: bool) -> bool {
        self.is_private || !is_private
    }
}

/// What the browser knows of a tab, to take it to another process.
struct Held {
    group: Group,
    visits: Vec<Visit>,
    current: usize,
}

pub struct Pages {
    services: Services,
    /// For as long as there are private tabs.
    private: RefCell<Option<Services>>,
    /// Those that broke are not here, until there is a new tab.
    processes: RefCell<HashMap<Group, Process>>,
    tabs: RefCell<HashMap<TabId, Held>>,
    /// Which tab a pane shows.
    panes: RefCell<HashMap<PaneId, TabId>>,
    /// How many processes there were.
    count: Cell<u64>,
    events: Receiver<Event>,
    outbox: Sender<Event>,
    /// What came while waiting for something else.
    early: RefCell<VecDeque<News>>,
    settings: RefCell<Settings>,
    /// Whether anything will be there after a restart.
    pub keeps_data: bool,
    /// Tells the window that something happened, from any thread.
    pub wake: Waker,
    /// What a script waits for, and in which tab.
    asking: RefCell<Option<(TabId, Question)>>,
}

/// What a new process has to know.
#[derive(Default)]
struct Settings {
    areas: HashMap<PaneId, Area>,
    /// For usual tabs, and private ones.
    zooms: [Option<BTreeMap<String, f32>>; 2],
    permits: [Option<Said>; 2],
    prefers_dark: Option<bool>,
    less_motion: Option<bool>,
}

impl Settings {
    fn note(&mut self, order: &Order) {
        match order {
            Order::Area(pane, area) => _ = self.areas.insert(*pane, *area),
            Order::Zooms(is_private, zooms) => self.zooms[usize::from(*is_private)] = Some(zooms.clone()),
            Order::Permits(is_private, said) => self.permits[usize::from(*is_private)] = Some(said.clone()),
            Order::PrefersDark(dark) => self.prefers_dark = Some(*dark),
            Order::LessMotion(less) => self.less_motion = Some(*less),
            _ => {}
        }
    }

    fn orders(&self, group: Group) -> Vec<Order> {
        // Panes have an area once they show something.
        let is_private = group.is_private;
        let zooms = self.zooms[usize::from(is_private)].clone();
        let zooms = zooms.map(|zooms| Order::Zooms(is_private, zooms));
        let permits = [false, true].into_iter().zip(&self.permits).filter(|(of, _)| group.hears_permits(*of));
        let permits = permits.filter_map(|(of, said)| Some(Order::Permits(of, said.clone()?)));
        let dark = self.prefers_dark.map(Order::PrefersDark);
        zooms.into_iter().chain(permits).chain(dark).chain(self.less_motion.map(Order::LessMotion)).collect()
    }
}

/// The languages and time zone that the system is set to.
pub fn system_region() -> Region {
    let languages: Vec<String> = sys_locale::get_locales().collect();
    let time_zone = iana_time_zone::get_timezone().unwrap_or_default();
    Region::new(languages.iter().map(String::as_str), &time_zone)
}

/// Cookies, stored data and the network. They are kept in `profile`, or forgotten
/// without one.
pub fn services(profile: Option<&Path>) -> Services {
    match profile.map(Services::with_profile) {
        Some(Ok(services)) => services,
        Some(Err(error)) => {
            eprintln!("cannot open the profile: {error}");
            Services::default()
        }
        None => Services::default(),
    }
}

/// Writes cookies to disk a moment after they change.
fn save_cookies(services: &Services) -> std::io::Result<()> {
    let (sender, changes) = channel();
    services.cookies.watch(Box::new(move || sender.send(()).is_ok()));
    let browser = Arc::downgrade(&services.browser);
    let run = move || {
        while changes.recv().is_ok() {
            std::thread::sleep(Duration::from_secs(1));
            changes.try_iter().for_each(drop);
            let Some(browser) = browser.upgrade() else { return };
            browser.save(true);
        }
    };
    std::thread::Builder::new().name("cookies".into()).spawn(run).map(|_| ())
}

impl Pages {
    /// `wake` is called from another thread when there is news.
    pub fn start(wake: Waker, services: Services) -> Result<Self, spook_ipc::Error> {
        let (outbox, events) = channel();
        let keeps_data = services.browser.keeps_data();
        if keeps_data {
            save_cookies(&services)?;
        }
        let pages = Self {
            services,
            private: RefCell::default(),
            processes: RefCell::default(),
            tabs: RefCell::default(),
            panes: RefCell::default(),
            count: Cell::default(),
            events,
            outbox,
            early: RefCell::default(),
            settings: RefCell::default(),
            keeps_data,
            wake,
            asking: RefCell::default(),
        };
        // Most start with a page of the web.
        pages.start_process(Group { is_private: false, is_files: false })?;
        Ok(pages)
    }

    fn start_process(&self, group: Group) -> Result<(), spook_ipc::Error> {
        if self.processes.borrow().contains_key(&group) {
            return Ok(());
        }
        self.count.set(self.count.get() + 1);
        let services = if group.is_private {
            self.private.borrow_mut().get_or_insert_with(Services::default).clone()
        } else {
            self.services.clone()
        };
        let (outbox, wake) = (self.outbox.clone(), self.wake.clone());
        let process = Process::start(self.count.get(), group, services, outbox, wake)?;
        self.settings.borrow().orders(group).into_iter().for_each(|order| process.send(order));
        self.processes.borrow_mut().insert(group, process);
        Ok(())
    }

    /// Lets go of processes that nobody needs, without waiting for them.
    fn end_processes(&self) {
        let tabs = self.tabs.borrow();
        let is_used = |group: &Group| {
            let is_usual = !group.is_private && !group.is_files;
            is_usual || tabs.values().any(|held| held.group == *group)
        };
        let unused: Vec<Process> =
            self.processes.borrow_mut().extract_if(|group, _| !is_used(group)).map(|(_, old)| old).collect();
        if !tabs.values().any(|held| held.group.is_private) {
            self.private.take();
        }
        if !unused.is_empty()
            && let Err(error) = std::thread::Builder::new().name("ends".into()).spawn(move || drop(unused))
        {
            // They were dropped here then.
            eprintln!("a process had to be waited for: {error}");
        }
    }

    pub fn send(&self, order: Order) {
        if order.is_urgent() {
            self.asking.take();
        }
        self.settings.borrow_mut().note(&order);
        match &order {
            // Tabs that broke only come back if the user wants that, so pages that
            // break each time do not go on forever.
            Order::Open { tab, is_private, history } => {
                let (visits, current) = history.clone().unwrap_or_default();
                let is_files = visits.get(current).is_some_and(|visit| is_file(&visit.url));
                let group = Group { is_private: *is_private, is_files };
                self.tabs.borrow_mut().insert(*tab, Held { group, visits, current });
                if !self.has_process(*tab, group) {
                    return;
                }
            }
            Order::Navigate(tab, url, _) => self.bring(*tab, url),
            Order::Go(tab, by) => {
                let tabs = self.tabs.borrow();
                let target = tabs.get(tab).and_then(|held| {
                    held.visits.get(held.current.checked_add_signed(*by)?).map(|visit| visit.url.clone())
                });
                drop(tabs);
                if let Some(url) = target {
                    self.bring(*tab, &url);
                }
            }
            Order::Show(pane, tab) => return self.show(*pane, *tab),
            Order::ForgetSite(is_private, site) => self.forget_site(*is_private, site.as_deref()),
            _ => {}
        }
        let gone = if let Order::Close(tab) = &order { Some(*tab) } else { None };
        self.pass_on(order);
        if let Some(tab) = gone {
            self.tabs.borrow_mut().remove(&tab);
            self.end_processes();
        }
    }

    fn pass_on(&self, order: Order) {
        let processes = self.processes.borrow();
        let group_of = |tab: &TabId| self.tabs.borrow().get(tab).map(|held| held.group);
        let group = match (order.target(), &order) {
            // The pane shows something of the browser then.
            (_, Order::SiteData(_, is_private)) => Some(Group { is_private: *is_private, is_files: false }),
            (For::Tab(tab), _) => group_of(&tab),
            (For::Pane(pane), _) => self.panes.borrow().get(&pane).and_then(group_of),
            (For::All, Order::Save(id)) => {
                return processes.values().for_each(|process| process.send(Order::Save(*id)));
            }
            (For::All, order) => {
                for (group, process) in &*processes {
                    match order {
                        Order::Zooms(is_private, zooms) if *is_private == group.is_private => {
                            process.send(Order::Zooms(*is_private, zooms.clone()));
                        }
                        Order::Permits(is_private, said) if group.hears_permits(*is_private) => {
                            process.send(Order::Permits(*is_private, said.clone()));
                        }
                        Order::ForgetSite(is_private, site) if *is_private == group.is_private => {
                            process.send(Order::ForgetSite(*is_private, site.clone()));
                        }
                        Order::PrefersDark(dark) => process.send(Order::PrefersDark(*dark)),
                        Order::LessMotion(less) => process.send(Order::LessMotion(*less)),
                        _ => {}
                    }
                }
                return;
            }
        };
        if let Some(process) = group.and_then(|group| processes.get(&group)) {
            process.send(order);
        }
    }

    /// Starts the process for a tab if there is none, or says that the tab broke.
    fn has_process(&self, tab: TabId, group: Group) -> bool {
        if let Err(error) = self.start_process(group) {
            eprintln!("pages do not work: {error}");
            self.tabs.borrow_mut().remove(&tab);
            self.early.borrow_mut().push_back(News::Broken(tab));
            (self.wake)();
            return false;
        }
        true
    }

    /// Takes a tab to the process that shows an address. It does not go there
    /// yet, but has its history.
    fn bring(&self, tab: TabId, url: &Url) {
        // Others are shown wherever the tab is.
        let is_files = is_file(url);
        if !is_files && !is_web(url) {
            return;
        }
        let new = match self.tabs.borrow().get(&tab) {
            Some(held) if held.group.is_files != is_files => Group { is_files, ..held.group },
            _ => return,
        };
        let shown = |(pane, shown): (&PaneId, &TabId)| (*shown == tab).then_some(*pane);
        let panes: Vec<PaneId> = self.panes.borrow().iter().filter_map(shown).collect();
        panes.iter().for_each(|pane| self.pass_on(Order::Show(*pane, None)));
        self.pass_on(Order::Close(tab));
        let history = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(held) = tabs.get_mut(&tab) else { return };
            held.group = new;
            (!held.visits.is_empty()).then(|| (held.visits.clone(), held.current))
        };
        self.asking.borrow_mut().take_if(|(asking, _)| *asking == tab);
        if self.has_process(tab, new) {
            self.pass_on(Order::Open { tab, is_private: new.is_private, history });
            panes.iter().for_each(|pane| self.show(*pane, Some(tab)));
        }
        self.end_processes();
    }

    fn show(&self, pane: PaneId, tab: Option<TabId>) {
        let group_of = |tab: TabId| self.tabs.borrow().get(&tab).map(|held| held.group);
        let old = self.panes.borrow().get(&pane).copied();
        if tab.is_none() || old.and_then(group_of) != tab.and_then(group_of) {
            self.pass_on(Order::Show(pane, None));
        }
        let mut panes = self.panes.borrow_mut();
        match tab {
            Some(tab) => panes.insert(pane, tab),
            None => panes.remove(&pane),
        };
        drop(panes);
        if let Some(tab) = tab {
            let area = self.settings.borrow().areas.get(&pane).copied();
            if let Some(area) = area {
                self.pass_on(Order::Area(pane, area));
            }
            self.pass_on(Order::Show(pane, Some(tab)));
        }
    }

    /// Pages only forget what they have themselves.
    fn forget_site(&self, is_private: bool, site: Option<&str>) {
        let private = self.private.borrow();
        let services = if is_private { private.as_ref() } else { Some(&self.services) };
        if let Some(services) = services {
            let sites = site.map_or_else(|| services.sites(), |site| [site.to_owned()].into());
            sites.iter().for_each(|site| services.browser.forget_site(site));
        }
    }

    /// The process that a tab is in.
    #[cfg(test)]
    pub fn process_of(&self, tab: TabId) -> Option<u64> {
        let group = self.tabs.borrow().get(&tab)?.group;
        self.processes.borrow().get(&group).map(|process| process.number)
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.processes.borrow().len()
    }

    #[cfg(test)]
    pub fn kill(&self) {
        self.processes.borrow().values().for_each(Process::kill);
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
        self.send(Order::Wheel(pane, Turn { id: next_id(), at: Instant::now(), what }, modifiers));
    }

    /// Lets another frame be drawn where this one is.
    pub fn give_back(&self, pane: PaneId, id: u64) {
        let tab = self.panes.borrow().get(&pane).copied();
        let group = tab.and_then(|tab| self.tabs.borrow().get(&tab).map(|held| held.group));
        // Another one has let go of its memory.
        let processes = self.processes.borrow();
        if let Some(process) = group.and_then(|group| processes.get(&group)) {
            process.give_back(pane, id);
        }
    }

    pub fn next(&self) -> Option<News> {
        loop {
            if let Some(news) = self.early.borrow_mut().pop_front() {
                return Some(news);
            }
            let event = self.events.try_recv().ok()?;
            self.take(event);
        }
    }

    /// Waits for news, for a while.
    pub fn wait(&self, limit: Duration) -> Option<News> {
        let end = Instant::now() + limit;
        loop {
            if let Some(news) = self.early.borrow_mut().pop_front() {
                return Some(news);
            }
            let event = self.events.recv_timeout(end.saturating_duration_since(Instant::now())).ok()?;
            self.take(event);
        }
    }

    fn take(&self, event: Event) {
        match event {
            Event::News(number, news) => self.take_news(number, news),
            Event::Gone(number) => {
                let mut processes = self.processes.borrow_mut();
                let gone = processes.iter().find(|(_, process)| process.number == number);
                let Some(group) = gone.map(|(group, _)| *group) else { return };
                processes.remove(&group);
                drop(processes);
                let mut early = self.early.borrow_mut();
                self.tabs.borrow_mut().retain(|tab, held| {
                    if held.group == group {
                        self.asking.borrow_mut().take_if(|(asking, _)| asking == tab);
                        early.push_back(News::Broken(*tab));
                    }
                    held.group != group
                });
            }
        }
    }

    fn take_news(&self, number: u64, mut news: News) {
        // A tab may be somewhere else by now.
        let is_there = |tab: &TabId| {
            let group = self.tabs.borrow().get(tab).map(|held| held.group);
            group.filter(|group| self.processes.borrow().get(group).is_some_and(|own| own.number == number))
        };
        let group = news.tab().map(|tab| is_there(&tab));
        if group == Some(None) {
            return;
        }
        match &mut news {
            News::State(tab, state) => {
                if let Some(held) = self.tabs.borrow_mut().get_mut(tab) {
                    held.visits.clone_from(&state.visits);
                    held.current = state.current;
                }
            }
            News::Opened { tab, .. } => {
                let mut tabs = self.tabs.borrow_mut();
                let Some(group) = group.flatten().filter(|_| !tabs.contains_key(tab)) else { return };
                tabs.insert(*tab, Held { group, visits: Vec::new(), current: 0 });
            }
            News::Broken(tab) => {
                self.tabs.borrow_mut().remove(tab);
            }
            _ => {}
        }
        match news {
            News::Leaves(tab, departure) => {
                self.bring(tab, departure.url());
                self.pass_on(Order::Arrive(tab, departure));
            }
            news => self.early.borrow_mut().push_back(news),
        }
    }

    /// Has everything written to disk. The states of all tabs are news then.
    pub fn save(&self) {
        let id = next_id();
        self.send(Order::Save(id));
        let mut left: Vec<u64> = self.processes.borrow().values().map(|process| process.number).collect();
        // A page that takes forever must not keep the browser from quitting.
        let end = Instant::now() + Duration::from_secs(8);
        while !left.is_empty() {
            let Ok(event) = self.events.recv_timeout(end.saturating_duration_since(Instant::now())) else {
                break;
            };
            match event {
                Event::News(number, News::Saved(saved)) if saved == id => left.retain(|own| *own != number),
                event => {
                    if let Event::Gone(number) = event {
                        left.retain(|own| *own != number);
                    }
                    self.take(event);
                }
            }
        }
        self.services.browser.save(true);
        self.services.browser.finish();
    }
}

/// What the thread of the pages does, until it is told to quit. `ready` gets who
/// draws.
#[expect(clippy::too_many_arguments, reason = "it is called once")]
pub fn host(
    services: Services,
    region: Region,
    first_tab: TabId,
    can: Vec<Permission>,
    borders: Borders,
    own: Sender<Order>,
    outbox: Sender<Told>,
    ready: &Sender<Sender<Job>>,
    inbox: &Receiver<Order>,
) -> std::io::Result<()> {
    let mut first = Page::with_services(800.0, 600.0, services);
    first.set_region(region);
    first.set_borders(borders);
    let rasterizer = first.rasterizer().on_threads(painter::threads());
    let jobs = painter::start(rasterizer, own.clone(), outbox.clone())?;
    let _ = ready.send(jobs.clone());
    let host = Host {
        jobs,
        first,
        next_tab: first_tab,
        tabs: HashMap::new(),
        panes: HashMap::new(),
        own,
        outbox,
        zooms: BTreeMap::new(),
        agreed: Rc::new(RefCell::new(Agreed::new(can))),
    };
    host.run(inbox);
    Ok(())
}

/// The side of the pages.
struct Host {
    /// Has the cookies and stored data, and is never shown.
    first: Page,
    next_tab: TabId,
    tabs: HashMap<TabId, Tab>,
    panes: HashMap<PaneId, Pane>,
    own: Sender<Order>,
    jobs: Sender<Job>,
    outbox: Sender<Told>,
    zooms: BTreeMap<String, f32>,
    /// What the user said that sites may do.
    agreed: Rc<RefCell<Agreed>>,
}

struct Tab {
    page: Page,
    /// Whether another process sent it here, and it shows nothing yet.
    has_arrived: bool,
    zoom: f32,
    told: Option<State>,
    /// The number of the last order to go somewhere.
    followed: u64,
    /// Whether it may have changed since.
    is_touched: bool,
    /// When it last had its turn, and whether it wants another one.
    turn: Instant,
    is_waiting: bool,
    /// Files that it saved since the user did something with it.
    files: usize,
    /// Whether it wanted to be printed since then.
    has_printed: bool,
    /// What a search in it has found.
    finding: Option<Finding>,
}

struct Pane {
    tab: Option<TabId>,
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
}

impl Tab {
    fn new(page: Page) -> Self {
        let turn = Instant::now();
        let (is_touched, is_waiting) = (true, false);
        Self {
            page,
            has_arrived: false,
            zoom: 1.0,
            told: None,
            followed: 0,
            is_touched,
            turn,
            is_waiting,
            files: 0,
            has_printed: false,
            finding: None,
        }
    }
}

impl Default for Pane {
    fn default() -> Self {
        let is_busy = Arc::<AtomicBool>::default();
        Self {
            tab: None,
            area: Area::default(),
            is_stale: false,
            turned: None,
            is_full: false,
            cursor: None,
            link: None,
            mouse: None,
            look: None,
            frames: Frames::new(is_busy.clone()),
            is_busy,
            due: None,
        }
    }
}

impl Host {
    fn run(mut self, inbox: &Receiver<Order>) {
        loop {
            let first = match self.next_turn() {
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(time) => inbox.recv_timeout(time.saturating_duration_since(Instant::now())),
            };
            let mut orders = VecDeque::new();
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
                if !orders.front().is_some_and(|next| replaces(next, &order)) {
                    self.follow(order);
                }
            }
            self.give_turns();
            self.look_at_rest();
            self.zoom();
            self.look_again();
            // The state tells which page the rest is about.
            let later = self.open_tabs();
            self.tell();
            later.into_iter().for_each(|told| self.send(told));
            self.draw();
        }
    }

    fn send(&self, told: impl Into<Told>) {
        // This only fails once the browser is gone.
        let _ = self.outbox.send(told.into());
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
    }

    /// The tab in a pane, and how much larger than usual it is.
    fn in_pane<T>(&mut self, pane: PaneId, run: impl FnOnce(&mut Page, f32) -> T) -> Option<T> {
        let tab = self.panes.get(&pane)?.tab?;
        self.with(tab, |tab| run(&mut tab.page, tab.zoom))
    }

    fn follow(&mut self, order: Order) {
        match order {
            Order::Open { tab, history, .. } => self.open(tab, history),
            Order::Close(tab) => self.forget(tab),
            Order::Arrive(tab, departure) => {
                self.with(tab, |tab| {
                    tab.has_arrived = true;
                    tab.page.arrive(departure);
                });
            }
            Order::Navigate(tab, url, order) => {
                self.with(tab, |tab| {
                    tab.followed = order;
                    tab.page.navigate(url);
                });
            }
            Order::Reload(tab) => _ = self.with(tab, |tab| tab.page.reload()),
            Order::Stop(tab) => _ = self.with(tab, |tab| tab.page.stop()),
            Order::Go(tab, by) => {
                self.with(tab, |tab| {
                    for _ in 0..by.unsigned_abs() {
                        if by < 0 { tab.page.go_back() } else { tab.page.go_forward() }
                    }
                });
            }
            Order::Show(pane, tab) => {
                self.leave(pane);
                let pane = self.panes.entry(pane).or_default();
                (pane.tab, pane.is_stale, pane.cursor) = (tab, true, None);
                self.fit(tab);
                if let Some(tab) = tab {
                    self.follow(Order::Wake(tab));
                }
            }
            Order::Area(pane, area) => {
                let pane = self.panes.entry(pane).or_default();
                if pane.area != area {
                    (pane.area, pane.is_stale) = (area, true);
                    let tab = pane.tab;
                    self.fit(tab);
                }
            }
            Order::Permits(is_private, said) => {
                self.agreed.borrow_mut().note(is_private, said);
                for tab in self.tabs.values_mut() {
                    tab.page.permits_changed();
                }
            }
            Order::Grant(tell, permit) => tell(permit),
            Order::Noticed(tab, id, what) => _ = self.with(tab, |tab| tab.page.noticed(id, what)),
            Order::Zooms(_, zooms) => {
                self.zooms = zooms;
                self.tabs.values_mut().for_each(|tab| tab.is_touched = true);
            }
            Order::PrefersDark(dark) => {
                self.first.set_prefers_dark(dark);
                let tabs: Vec<TabId> = self.tabs.keys().copied().collect();
                for tab in tabs {
                    self.with(tab, |tab| tab.page.set_prefers_dark(dark));
                }
            }
            Order::LessMotion(less) => {
                self.first.set_less_motion(less);
                let tabs: Vec<TabId> = self.tabs.keys().copied().collect();
                for tab in tabs {
                    self.with(tab, |tab| tab.page.set_less_motion(less));
                }
            }
            Order::Moved(pane, x, y, modifiers) => {
                if let Some(pane) = self.panes.get_mut(&pane) {
                    (pane.mouse, pane.look) = (Some((x, y, modifiers)), None);
                }
                self.in_pane(pane, |page, zoom| page.mouse_moved(x / zoom, y / zoom, modifiers));
                self.point(pane);
            }
            Order::Left(pane) => self.leave(pane),
            Order::Pressed(pane, x, y, button, modifiers) => {
                self.noticed(pane);
                self.in_pane(pane, |page, zoom| page.mouse_pressed(x / zoom, y / zoom, button, modifiers));
            }
            Order::Released(pane, x, y, button, modifiers) => {
                let context = self.in_pane(pane, |page, zoom| {
                    let (x, y) = (x / zoom, y / zoom);
                    page.mouse_released(x, y, button, modifiers).then(|| page.context_at(x, y))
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
                        let by = by.map(|by| by / zoom);
                        page.wheel_turned_at(x / zoom, y / zoom, by, modifiers, turn.at);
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
            Order::KeyReleased(pane, key) => _ = self.in_pane(pane, |page, _| page.key_released(&key)),
            Order::Paste(pane, clip) => _ = self.in_pane(pane, |page, _| page.paste(&clip)),
            Order::Copy { pane, cut } => {
                if let Some(clip) = self.in_pane(pane, |page, _| page.copy(cut)).flatten() {
                    self.send(News::Copied(pane, clip));
                }
            }
            Order::SelectAll(pane) => _ = self.in_pane(pane, |page, _| page.select_all()),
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
            Order::Pick(tab, option) => _ = self.with(tab, |tab| tab.page.pick(option)),
            Order::Download(tab, url) => {
                self.with(tab, |tab| {
                    (tab.files, tab.has_printed) = (0, false);
                    tab.page.download(url);
                });
            }
            Order::Print(tab, purpose, paper) => self.print(tab, purpose, paper),
            Order::SignIn(tab, name, password) => {
                self.with(tab, |tab| tab.page.sign_in_as(&name, &password));
            }
            Order::AskToClose(tab) => {
                let objects = self.with(tab, |tab| tab.page.objects()).unwrap_or(false);
                self.send(News::Objects(tab, objects));
            }
            Order::SiteData(pane, _) => {
                self.send(News::SiteData(pane, self.first.site_data()));
            }
            Order::ForgetSite(_, site) => {
                let every = || self.first.site_data().into_iter().map(|data| data.site).collect();
                let sites: Vec<String> = site.map_or_else(every, |site| vec![site]);
                sites.iter().for_each(|site| self.first.remove_site_data(site));
            }
            Order::Taken(pane) => {
                if let Some(pane) = self.panes.get_mut(&pane) {
                    pane.is_full = false;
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
            Order::Save(id) => {
                self.tabs.values_mut().for_each(|tab| (tab.told, tab.is_touched) = (None, true));
                self.tell();
                self.first.save();
                self.send(News::Saved(id));
            }
            Order::Quit => {}
        }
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

    fn open(&mut self, id: TabId, history: Option<(Vec<Visit>, usize)>) {
        let mut page = self.first.sibling();
        self.links().prepare(&mut page, id);
        page.set_opens_tabs(true);
        page.set_shows_scrollbars(true);
        page.set_keys_glide(true);
        if let Some((visits, current)) = history {
            page.restore(visits, current);
        }
        let agreed = self.agreed.clone();
        page.set_permits(Some(Rc::new(move |permission, url| agreed.borrow().permit(permission, url))));
        self.tabs.insert(id, Tab::new(page));
    }

    /// The page only has to make the sheets. Writing them goes on elsewhere.
    fn print(&mut self, tab: TabId, purpose: Purpose, paper: [f32; 2]) {
        let made = self
            .with(tab, |Tab { page, .. }| (page.print(paper), page.rasterizer(), page.title().to_owned()));
        let Some((sheets, rasterizer, title)) = made else { return };
        let outbox = self.outbox.clone();
        let write = move || {
            let file = printing::write(rasterizer, &sheets, &title).map(Paper);
            // This only fails once the browser is gone.
            let _ = outbox.send(News::Printed(tab, purpose, file).into());
        };
        if let Err(error) = std::thread::Builder::new().name("print".into()).stack_size(STACK).spawn(write) {
            self.send(News::Printed(tab, purpose, Err(error.to_string())));
        }
    }

    fn links(&self) -> Links {
        Links { own: self.own.clone(), outbox: self.outbox.clone() }
    }

    /// The user did something with the page in a pane.
    fn noticed(&mut self, pane: PaneId) {
        let tab = self.panes.get(&pane).and_then(|pane| pane.tab);
        if let Some(tab) = tab.and_then(|tab| self.tabs.get_mut(&tab)) {
            (tab.files, tab.has_printed) = (0, false);
        }
    }

    /// Opens the tabs that pages want, and tells what else they want.
    fn open_tabs(&mut self) -> Vec<Told> {
        let mut told: Vec<Told> = Vec::new();
        let touched: Vec<TabId> =
            self.tabs.iter().filter(|(_, tab)| tab.is_touched).map(|(id, _)| *id).collect();
        for opener in touched {
            let (links, mut next) = (self.links(), self.next_tab);
            let found = self.with(opener, |tab| {
                let (wanted, blocked): (Vec<_>, Vec<_>) =
                    tab.page.new_tabs().into_iter().partition(|new| new.is_wanted);
                let open = |new| {
                    let (mut page, id) = (tab.page.open(&new), next);
                    next += 1;
                    links.prepare(&mut page, id);
                    (id, new.is_in_front, Tab { is_waiting: true, ..Tab::new(page) })
                };
                let opened: Vec<_> = wanted.into_iter().map(open).collect();
                let request = tab.page.file_request();
                let mut files = tab.page.downloads();
                files.truncate(MAX_FILES.saturating_sub(tab.files));
                tab.files += files.len();
                let mut choices = tab.page.choice_request();
                if let Some(ChoiceRequest { area, .. }) = &mut choices {
                    *area = area.map(|length| length * tab.zoom);
                }
                let site = tab.page.url().cloned();
                let mut wants: Vec<Told> = Vec::new();
                if let Some(site) = site {
                    let want = |power, reply| Told::Wants(opener, power, site.clone(), reply);
                    let pastes = tab.page.clipboard_requests().into_iter();
                    wants.extend(pastes.map(|tell| want(Power::Clipboard, Reply::Paste(tell))));
                    let asks = tab.page.permission_requests().into_iter();
                    wants.extend(asks.map(|(permission, tell)| want(permission.into(), Reply::Permit(tell))));
                    let seekers = tab.page.seekers().into_iter();
                    wants.extend(seekers.map(|seeker| Told::Seeks(opener, site.clone(), seeker)));
                    let notices = tab.page.notices().into_iter();
                    wants.extend(notices.map(|order| News::Notices(opener, site.clone(), order).into()));
                }
                let mut wishes = tab.page.wishes();
                // Nobody can use a page that asks again and again.
                wishes.retain(|wish| *wish != Wish::Print || !std::mem::replace(&mut tab.has_printed, true));
                // What was a file to save leaves the tab where it was before.
                if tab.has_arrived && !tab.page.is_loading() {
                    tab.has_arrived = false;
                    if tab.page.is_stranded() {
                        tab.page.reload();
                    }
                }
                let goes = (tab.page.departure(), next);
                (opened, blocked, wishes, request, choices, (tab.page.copied(), wants), files, goes)
            });
            let Some((opened, blocked, wishes, request, choices, (copied, wants), files, (departure, next))) =
                found
            else {
                continue;
            };
            self.next_tab = next;
            let clips = copied.map(|text| News::Copies(opener, text).into());
            told.extend(clips);
            told.extend(wants);
            told.extend(choices.map(|request| News::WantsChoice(opener, request).into()));
            told.extend(request.map(|request| News::WantsFiles(opener, request).into()));
            told.extend(files.into_iter().map(|file| Told::Download(opener, file)));
            for (tab, is_in_front, held) in opened {
                self.tabs.insert(tab, held);
                self.follow(Order::Wake(tab));
                told.push(News::Opened { opener, tab, is_in_front }.into());
            }
            let urls = blocked.into_iter().filter_map(|new| new.url);
            told.extend(urls.map(|url| News::Blocked(opener, url).into()));
            let wish = |wish| match wish {
                Wish::Close => News::Closes(opener),
                Wish::Focus => News::Focuses(opener),
                Wish::Print => News::Prints(opener),
            };
            told.extend(wishes.into_iter().map(|wanted| wish(wanted).into()));
            // The tab is gone from here after this.
            told.extend(departure.map(|departure| News::Leaves(opener, departure).into()));
        }
        told
    }

    /// Shows sites as large as they should be.
    fn zoom(&mut self) {
        let mut changed = Vec::new();
        for (id, tab) in self.tabs.iter_mut().filter(|(_, tab)| tab.is_touched) {
            let zoom = tab.page.url().and_then(|url| self.zooms.get(site_key(url))).copied().unwrap_or(1.0);
            if tab.zoom != zoom {
                tab.zoom = zoom;
                changed.push(*id);
            }
        }
        changed.into_iter().for_each(|tab| self.fit(Some(tab)));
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
        let turns = self.tabs.values().filter(|tab| tab.is_waiting).map(|tab| tab.turn + PAUSE);
        turns.chain(self.panes.values().flat_map(|pane| [pane.due, pane.look]).flatten()).min()
    }

    fn give_turns(&mut self) {
        let now = Instant::now();
        let is_due = |(id, tab): (&TabId, &Tab)| (tab.is_waiting && tab.turn + PAUSE <= now).then_some(*id);
        let due: Vec<TabId> = self.tabs.iter().filter_map(is_due).collect();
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
                tab.is_touched = false;
                state(&mut tab.page, tab.followed, tab.told.as_ref())
            });
            if let (Some(Some(state)), Some(tab)) = (state, self.tabs.get_mut(&id)) {
                tab.told = Some(state.clone());
                self.send(News::State(id, state.into()));
            }
        }
    }

    fn draw(&mut self) {
        let panes: Vec<PaneId> = self.panes.keys().copied().collect();
        for id in panes {
            let Some(pane) = self.panes.get_mut(&id) else { continue };
            let Some(tab) = pane.tab else { continue };
            pane.due = None;
            let Some((needs_drawing, is_busy)) =
                self.tabs.get(&tab).map(|tab| (tab.page.needs_drawing(), tab.is_waiting))
            else {
                continue;
            };
            if pane.area.scale <= 0.0 || pane.is_full {
                continue;
            }
            if !(pane.is_stale || needs_drawing) {
                if let Some(turn) = pane.turned.take() {
                    let _ = self.jobs.send(Job::Turned(id, turn));
                }
                continue;
            }
            pane.frames.changed();
            pane.is_busy.store(true, Ordering::Relaxed);
            let next = pane.frames.turn(|| {
                pane.is_busy.store(is_busy, Ordering::Relaxed);
                false
            });
            // A new size or another tab does not wait.
            if let (Next::Wait(due), false) = (next, pane.is_stale) {
                pane.due = due;
                continue;
            }
            let start = Instant::now();
            (pane.is_stale, pane.is_full) = (false, true);
            let (area, turned) = (pane.area, pane.turned.take());
            let scene = self.with(tab, |Tab { page, zoom, .. }| {
                let scale = area.scale * *zoom;
                let scene = page.scene(scale);
                Shot { tab, area, scale, zoom: *zoom, scene, ahead: page.ahead(), turned }
            });
            let Some(pane) = self.panes.get_mut(&id) else { continue };
            pane.frames.drawn(start);
            pane.is_full = scene.is_some();
            if let Some(shot) = scene {
                pane.look = pane.look.or_else(|| pane.mouse.map(|_| Instant::now() + LOOK));
                // This only fails along with the whole browser.
                let _ = self.jobs.send(Job::Show(id, shot.into()));
            }
        }
    }
}

/// What a page needs to reach the rest of the browser.
struct Links {
    own: Sender<Order>,
    outbox: Sender<Told>,
}

impl Links {
    fn prepare(&self, page: &mut Page, id: TabId) {
        let own = self.own.clone();
        // This only fails once the thread is gone.
        page.set_waker(Arc::new(move || _ = own.send(Order::Wake(id))));
        page.set_wants_icons(true);
        page.set_saves_files(true);
        let outbox = self.outbox.clone();
        // Where the page was that asked last, how often, and whether the user
        // has enough of it.
        let asked = RefCell::new((None::<Url>, 0, false));
        page.set_asker(Some(Rc::new(move |dialog, url| {
            let mut asked = asked.borrow_mut();
            if asked.0.as_ref() != url {
                *asked = (url.cloned(), 0, false);
            }
            // Whoever wants to leave has to be asked by the browser.
            if asked.2 && *dialog != Dialog::Leave {
                return None;
            }
            let can_block = asked.1 > 0 && *dialog != Dialog::Leave;
            asked.1 += 1;
            let (sender, answer) = channel();
            let (dialog, url) = (dialog.clone(), url.cloned());
            outbox.send(Told::Asks { tab: id, dialog, url, can_block, answer: sender }).ok()?;
            match answer.recv().ok()? {
                Answer::Yes(text) => Some(text),
                Answer::No => None,
                Answer::Block => {
                    asked.2 = true;
                    None
                }
            }
        })));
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
        _ => false,
    }
}

/// What to tell about a page, or nothing if that did not change.
fn state(page: &mut Page, followed: u64, told: Option<&State>) -> Option<State> {
    let may_object = page.may_object();
    let page = &*page;
    let target = page.loading().map(|(url, _)| url);
    // The history only changes along with one of these.
    if let Some(told) = told
        && told.followed == followed
        && told.url.as_ref() == page.url()
        && told.title == page.title()
        && told.is_loading == page.is_loading()
        && told.target.as_ref() == target
        && told.icon.as_ref() == page.icon()
        && told.failure.as_ref() == page.failure()
        && told.sign_in.as_ref() == page.sign_in()
        && told.may_object == may_object
        && (told.can_go(-1), told.can_go(1)) == (page.can_go_back(), page.can_go_forward())
    {
        return None;
    }
    let (visits, current) = page.visits();
    Some(State {
        url: page.url().cloned(),
        title: page.title().to_owned(),
        is_loading: page.is_loading(),
        target: target.cloned(),
        followed,
        icon: page.icon().cloned(),
        failure: page.failure().cloned(),
        visits,
        current,
        sign_in: page.sign_in().cloned(),
        may_object,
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
        "ArrowDown" => ([0.0, LINE], false),
        "ArrowUp" => ([0.0, -LINE], false),
        "ArrowRight" => ([LINE, 0.0], false),
        "ArrowLeft" => ([-LINE, 0.0], false),
        " " if shift => ([0.0, -1.0], true),
        "PageDown" | " " => ([0.0, 1.0], true),
        "PageUp" => ([0.0, -1.0], true),
        "Home" => ([0.0, -FAR], false),
        "End" => ([0.0, FAR], false),
        _ => return false,
    };
    page.scroll_by_key(by, in_pages);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheels_do_not_wait_for_scripts() {
        let pages = Pages::start(Arc::new(|| {}), services(None)).unwrap();
        let (tab, pane) = (next_id(), next_id());
        pages.send(Order::Open { tab, is_private: false, history: None });
        pages.send(Order::Area(pane, Area { width: 50.0, height: 50.0, scale: 1.0 }));
        pages.send(Order::Show(pane, Some(tab)));
        let url = "data:text/html,<style>*{margin:0}p{height:90px}</style><p style=background:red>\
            <p style=background:lime><p><script>onkeydown=()=>{let end=Date.now()+3000;while(Date.now()<end);}\
            </script>";
        pages.send(Order::Navigate(tab, Url::parse(url).unwrap(), next_id()));
        let shows = |color: [u8; 3]| {
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end {
                if let Some(News::Frame(pane, Frame { id, pixels, .. })) = pages.wait(Duration::from_secs(1))
                {
                    let mut first = [0; 3];
                    pixels.read(0, &mut first).unwrap();
                    pages.give_back(pane, id);
                    let is_it = first == color;
                    if is_it {
                        return true;
                    }
                }
            }
            false
        };
        assert!(shows([255, 0, 0]));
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
    fn a_mouse_at_rest_knows_what_is_under_it() {
        let pages = Pages::start(Arc::new(|| {}), services(None)).unwrap();
        let (tab, pane) = (next_id(), next_id());
        pages.send(Order::Open { tab, is_private: false, history: None });
        pages.send(Order::Area(pane, Area { width: 50.0, height: 50.0, scale: 1.0 }));
        pages.send(Order::Show(pane, Some(tab)));
        // The link goes away once the mouse was over it for a while. What is there
        // then only turns green if it knows of the mouse, which never moves.
        let url = "data:text/html,<style>*{margin:0;display:block;height:90px}a{background:red}\
            p:hover{background:lime}head{display:none}</style><a href=x:y></a><p></p><script>let a=document.links[0];\
            a.onmouseover=()=>setTimeout(()=>a.remove(),300);onmousemove=()=>document.title+='m'</script>";
        pages.send(Order::Navigate(tab, Url::parse(url).unwrap(), next_id()));
        let end = Instant::now() + Duration::from_secs(30);
        let (mut cursors, mut links, mut title, mut color) = (Vec::new(), Vec::new(), String::new(), [0; 3]);
        while Instant::now() < end && (color != [0, 255, 0] || links.last() != Some(&false)) {
            match pages.wait(Duration::from_secs(1)) {
                Some(News::Frame(pane, Frame { id, pixels, .. })) => {
                    let last = color;
                    pixels.read(0, &mut color).unwrap();
                    let is_first = last != [255, 0, 0] && color == [255, 0, 0];
                    pages.give_back(pane, id);
                    if is_first {
                        pages.send(Order::Moved(pane, 9.0, 9.0, Modifiers::default()));
                    }
                }
                Some(News::Cursor(_, cursor)) => cursors.push(cursor),
                Some(News::Link(_, link)) => links.push(link.is_some()),
                Some(News::State(_, state)) => title.clone_from(&state.title),
                _ => {}
            }
        }
        assert_eq!((color, links), ([0, 255, 0], vec![true, false]));
        assert!(cursors.len() >= 2 && cursors.first() != cursors.last(), "{cursors:?}");
        assert_eq!(title, "m");
    }

    /// `cargo test --release -p spook-browser measure -- --ignored --nocapture`
    #[test]
    #[ignore = "prints how long things take"]
    fn measure() {
        const AREA: Area = Area { width: 1440.0, height: 900.0, scale: 2.0 };
        fn frame(pages: &Pages) -> bool {
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end {
                if let Some(News::Frame(pane, Frame { id, .. })) = pages.wait(Duration::from_secs(1)) {
                    pages.give_back(pane, id);
                    return true;
                }
            }
            false
        }
        /// Until nothing is drawn for a while.
        fn rest(pages: &Pages) {
            let mut last = Instant::now();
            while last.elapsed() < Duration::from_millis(300) {
                if let Some(News::Frame(pane, Frame { id, .. })) = pages.wait(Duration::from_millis(50)) {
                    pages.give_back(pane, id);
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
            let pages = Pages::start(Arc::new(|| {}), services(None)).unwrap();
            let (tab, pane) = (next_id(), next_id());
            pages.send(Order::Open { tab, is_private: false, history: None });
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
                if let News::Frame(pane, Frame { id, .. }) = news {
                    pages.give_back(pane, id);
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
        pages.send(Order::Pressed(pane, 60.0, 40.0, 0, Modifiers::default()));
        pages.send(Order::Released(pane, 60.0, 40.0, 0, Modifiers::default()));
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
