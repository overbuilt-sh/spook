//! A window of the browser, independent of the system's window that shows it.

use crate::bookmarks::BookmarkId;
use crate::commands::{Command, Shortcut};
use crate::downloads::{Downloads, Status};
use crate::edit::Edit;
use crate::files::Dropped;
use crate::history::History;
use crate::pages::{
    Answer, Area, ClipboardKey, Frame, LINE, News, Order, Pages, PaneId, SpaceId, State, TabId, Wheel, Whose,
    next_id, site_key, system_region,
};
use crate::platform::title_bar::TitleBar;
use crate::powers::Said;
use crate::printing::{self, Purpose};
use crate::settings::{self, Settings};
use crate::spaces::{self, Color, FIRST, Look, Space};
use crate::store::Store;
use crate::tabs::{Saved, Tab, Tabs, name_of};
use crate::trace::Asked;
use crate::ui::menu::Menu;
use crate::ui::{
    Html, Panel, Screen, Theme, downloads, escape, find, header, icon, icons, screens, strip, styles,
    suggestions,
};
use spook_compositor::{Canvas, Corners, Picture};
use spook_engine::{
    Clip, ClipItem, Download, FileRequest, Key, MediaCommand, Modifiers, MouseCursor, Needs, NoticeOrder,
    Noticed, NowPlaying, Page, Seeker, Url, Visit, source_of,
};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

mod asking;
mod assisted;
mod choices;
pub(crate) mod cli;
mod column;
mod finding;
mod library;
mod menus;
mod moving;
mod popups;
mod stepping;
mod switching;
mod typing;

pub use asking::Exit;
use asking::{Closing, Sheet};
use finding::Find;
use library::Library;
pub use moving::Grip;
use stepping::Stops;
pub use switching::Naming;
use switching::{Away, remember_closed};
pub use typing::Field;
use typing::Typing;

/// Space around the pane that holds the page, and the radius of its corners.
const MARGIN: f32 = 8.0;
const RADIUS: f32 = 11.0;
const BORDER: f32 = 1.0;
const BAR_HEIGHT: f32 = 32.0;
/// Closed tabs that can be opened again.
const MAX_CLOSED: usize = 50;
/// How long the window waits for a page before it is drawn without.
const PATIENCE: Duration = Duration::from_millis(60);
/// How long something is said.
const NOTICE: Duration = Duration::from_secs(4);
const DOUBLE_CLICK: Duration = Duration::from_millis(450);
const ZOOMS: [f32; 15] = [0.3, 0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];

/// What decides how the empty window looks: its size, scale, pane and colors.
type Basis = ([u32; 2], u32, [f32; 4], Theme, Option<Color>);

/// What all windows have in common.
pub struct Shared {
    pub pages: Pages,
    /// The parent of all pages of the interface, which are no web pages.
    interface: Page,
    pub store: RefCell<Store>,
    pub settings: RefCell<Settings>,
    /// The oldest first. There is at least one.
    spaces: RefCell<Vec<Rc<Space>>>,
    next_space: Cell<SpaceId>,
    current: Cell<SpaceId>,
    /// Whether the browser stopped unexpectedly, and how often in a row it did
    /// soon after it started.
    pub ended: (bool, u64),
    pub downloads: RefCell<Downloads>,
    /// What the user said in private windows that sites may do.
    private_permits: RefCell<Said>,
    /// The windows whose pages are fine with quitting.
    pub may_quit: RefCell<Vec<PaneId>>,
    /// Whether the user wants to quit although files are not complete.
    pub may_lose_downloads: Cell<bool>,
    /// Whether arrow keys move a caret through pages.
    has_caret: Cell<bool>,
    offset: OnceCell<i64>,
    /// News that came while waiting for something else.
    early: RefCell<VecDeque<News>>,
}

impl Shared {
    /// Reads what the store has.
    pub fn new(pages: Pages, store: Store) -> Rc<Self> {
        let (settings, sites) = store.load(settings::FILE, Settings::from_text);
        let (spaces, session, next) = spaces::load(&store);
        if let Some(first) = spaces.iter().find(|space| space.id == FIRST) {
            first.sites.replace(sites);
        }
        Rc::new(Self {
            pages,
            current: Cell::new(spaces::current(&store).unwrap_or(FIRST)),
            store: RefCell::new(store),
            spaces: RefCell::new(spaces.into_iter().map(Rc::new).collect()),
            next_space: Cell::new(next),
            ended: (session.is_running, session.crashes),
            interface: Page::new(800.0, 600.0),
            settings: RefCell::new(settings),
            downloads: RefCell::default(),
            private_permits: RefCell::default(),
            may_quit: RefCell::default(),
            has_caret: Cell::new(false),
            may_lose_downloads: Cell::default(),
            offset: OnceCell::new(),
            early: RefCell::default(),
        })
    }

    /// The settings as they are written, along with what the user chose for the
    /// sites of the first space.
    pub fn settings_text(&self) -> String {
        let spaces = self.spaces.borrow();
        let first = spaces.iter().find(|space| space.id == FIRST);
        let sites = first.map(|space| space.sites.borrow().clone()).unwrap_or_default();
        self.settings.borrow().to_text(&sites)
    }

    /// Takes in what a page says about itself. Returns whether it now wants to
    /// know who the user is.
    fn take_state(&self, tab: &mut Tab, state: State) -> bool {
        if state.icon != tab.state.icon {
            let name = state.icon.as_ref().map(|_| format!("icon-{}", next_id()));
            if let Some(old) = &tab.icon_name {
                self.interface.set_picture(old, None);
            }
            if let Some(name) = &name {
                self.interface.set_picture(name, state.icon.clone());
            }
            tab.icon_name = name;
        }
        if state.url != tab.state.url {
            tab.blocked.clear();
            tab.declined.clear();
            // An address can change while the page stays.
            std::mem::take(&mut tab.wants).into_iter().for_each(|want| want.refuse(false));
        }
        let wants_name = state.sign_in.is_some() && state.sign_in != tab.state.sign_in;
        tab.refuses_sign_in &= !wants_name;
        let since = tab.loading_since.or_else(|| Some(Instant::now()));
        tab.loading_since = since.filter(|_| state.is_loading);
        tab.update(state);
        wants_name
    }

    /// The space for new windows and links from elsewhere, if none is in front.
    pub fn current(&self) -> SpaceId {
        self.current.get()
    }

    /// Notes which space is in front, for the next launch as well.
    pub fn note_current(&self, id: SpaceId) {
        if self.current.replace(id) != id {
            spaces::write_current(&self.store.borrow(), id);
        }
    }

    pub fn spaces(&self) -> Vec<Rc<Space>> {
        self.spaces.borrow().clone()
    }

    /// The space with this id, or the oldest one, ready to be used.
    pub fn space(&self, id: SpaceId) -> Rc<Space> {
        let spaces = self.spaces.borrow();
        let space = spaces.iter().find(|space| space.id == id).unwrap_or(&spaces[0]).clone();
        let store = self.store.borrow();
        if space.open(&store) {
            let directory = store.directory().map(|profile| spaces::directory(profile, space.id));
            self.pages.send(Order::Space(space.id, directory));
            self.pages.send(Order::Zooms(Whose::Space(space.id), space.sites.borrow().zooms.clone()));
            self.tell_permits(&space);
            space.read_downloads(&store, &mut self.downloads.borrow_mut());
        }
        space
    }

    pub fn new_space(&self, look: Look) -> std::io::Result<Rc<Space>> {
        let id = self.next_space.get();
        let space = Rc::new(spaces::create(&self.store.borrow(), id, look)?);
        self.next_space.set(id + 1);
        self.spaces.borrow_mut().push(space);
        Ok(self.space(id))
    }

    /// Deletes a space and all that it has, unless it is the last one. No window
    /// may show it anymore. This cannot be undone.
    pub fn delete_space(&self, id: SpaceId) -> std::io::Result<()> {
        if self.spaces.borrow().iter().all(|space| space.id == id) {
            return Ok(());
        }
        // From here on, it is gone after a restart at the latest.
        spaces::condemn(&self.store.borrow(), id)?;
        self.spaces.borrow_mut().retain(|space| space.id != id);
        self.downloads.borrow_mut().forget(Whose::Space(id));
        self.pages.send(Order::CloseSpace(id));
        Ok(())
    }

    /// Lets the pages know what the user said that sites may do.
    fn tell_permits(&self, space: &Space) {
        self.pages.send(Order::Permits(Whose::Space(space.id), space.sites.borrow().permissions.clone()));
        self.pages.send(Order::Permits(Whose::Private, self.private_permits.borrow().clone()));
    }

    /// Forgets what only counted in private windows, once there are none.
    pub fn forget_private(&self) {
        self.downloads.borrow_mut().forget(Whose::Private);
        self.private_permits.take();
        self.pages.send(Order::Permits(Whose::Private, Said::default()));
        self.pages.send(Order::Zooms(Whose::Private, BTreeMap::new()));
    }

    /// Takes in news that are about no window. Gives others back.
    pub fn receive(&self, news: News) -> Option<News> {
        match news {
            News::SpaceClosed(id) => spaces::bury(&self.store.borrow(), id),
            news => return Some(news),
        }
        None
    }

    pub fn next_news(&self) -> Option<News> {
        let early = self.early.borrow_mut().pop_front();
        early.or_else(|| self.pages.next())
    }

    /// The first frame for a pane that came while another window waited for its own.
    fn early_frame(&self, id: PaneId) -> Option<News> {
        let mut early = self.early.borrow_mut();
        let index = early.iter().position(|news| matches!(news, News::Frame(pane, _) if *pane == id))?;
        early.remove(index)
    }

    pub fn has_early_news(&self) -> bool {
        !self.early.borrow().is_empty()
    }

    /// Of the local time from UTC, in seconds.
    fn offset(&self) -> i64 {
        *self.offset.get_or_init(|| {
            let mut page = Page::new(1.0, 1.0);
            page.set_region(system_region());
            let minutes = page.evaluate("new Date().getTimezoneOffset()");
            minutes.ok().and_then(|minutes| minutes.parse::<i64>().ok()).map_or(0, |minutes| -60 * minutes)
        })
    }

    fn text_width(&self, text: &str) -> f32 {
        self.interface.text_width(text, header::FONT_SIZE, 400)
    }
}

/// What a window wants from the system or from the other windows.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    NewWindow {
        is_private: bool,
    },
    Close,
    Quit,
    /// Gives a page what is in files that the user dropped there.
    ReadDropped(TabId, Dropped),
    /// Opens files that no page wanted.
    OpenFiles(Vec<PathBuf>),
    /// The mouse pulls a tab out of the window.
    PullTab(Grip),
    /// Gives a tab a window of its own.
    PartTab(TabId),
    /// Puts the tabs of all windows into this one.
    MergeWindows,
    Minimize,
    FullScreen,
    Copy(Clip),
    /// Something with a picture, and all that goes with it.
    CopyItem(ClipItem),
    Paste,
    /// Tells the system where text is typed, for the window of an input method.
    CaretAt([f32; 4]),
    /// The input method has to forget the text that it was changing.
    StopComposing,
    /// Opens the menu of all spaces, see [`Browser::open_spaces_menu`].
    SpacesMenu,
    /// Lets go of a space in all windows, and then of all that it has.
    DeleteSpace(SpaceId),
    /// Tells the page in a tab what is in the clipboard.
    GiveClipboard(TabId),
    /// The same with pictures and markup, see [`Browser::give_clip_item`].
    GiveClipItem(TabId),
    /// The window follows the mouse, or fills the screen after a double click.
    Drag,
    Maximize,
    /// All windows have to look at them again.
    SettingsChanged,
    ImportBookmarks,
    /// Asks for the file with the history of another browser.
    ImportHistory,
    /// Has the user choose where to put a file.
    ExportBookmarks(String),
    /// Has the user choose files for a page.
    ChooseFiles(TabId, FileRequest),
    /// Has the system open a file, or show where it is.
    OpenFile(PathBuf),
    ShowFile(PathBuf),
    /// Has the user choose where downloads go.
    ChooseDirectory,
    /// Finds out where the user is, for [`Browser::seekers`].
    Locate,
    /// Has the system show something of a page, below the name of its site.
    Notice(TabId, String, NoticeOrder),
    /// What a tab plays now, if anything.
    Plays(TabId, Option<Box<NowPlaying>>),
    /// Prints or saves a PDF file with this name.
    Paper(Purpose, Vec<u8>, String),
}

/// What the main button of the mouse was pressed on.
#[derive(Clone, Debug, PartialEq)]
enum Held {
    /// A control, which acts once the button is let go over it.
    Control(String),
    Action(Command),
    /// A tab, where the mouse was, and whether it moves already.
    Tab {
        grip: Grip,
        from: f32,
        is_moving: bool,
    },
    /// The edge of the column with the tabs, and how far from it the mouse is.
    Edge(f32),
    /// The text of the address, which is being selected.
    Text,
}

/// Parts that are over the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Overlay {
    /// The name of a tab that only shows its icon.
    Name,
    Notice,
    Bookmark,
    Space,
    Downloads,
    Find,
    Sheet(Sheet),
    Suggestions,
}

pub struct Browser {
    shared: Rc<Shared>,
    /// Where its tabs are. Private windows only see what the user has there.
    pub space: Rc<Space>,
    /// The tabs of other spaces.
    away: Vec<Away>,
    /// The space that the user is naming.
    naming: Option<Naming>,
    /// The space to delete if the user is sure, and since when that is asked.
    condemned: Option<(SpaceId, Instant)>,
    pub id: PaneId,
    pub is_private: bool,
    pub tabs: Tabs,
    pub theme: Theme,
    system_theme: Theme,
    title_bar: TitleBar,
    size: (f32, f32),
    scale: f32,

    strip: Panel,
    header: Panel,
    /// The bookmarks, if they are shown.
    bar: Panel,
    /// One of the browser's own screens, in place of the page.
    screen: Panel,
    menu: Option<(Menu, Panel)>,
    /// What is open next to a control of the page.
    popup: Option<popups::Shown>,
    /// What is over the page, the topmost at the end.
    overlays: Vec<(Overlay, Panel)>,
    typing: Option<Typing>,
    stops: Stops,
    /// The page as it was drawn last.
    frame: Option<Frame>,
    /// Whether nobody can see the window.
    is_hidden: bool,
    /// How many there were.
    frames: u64,
    /// Where it is different from the one with this number, which was drawn last.
    changed: Option<(u64, Vec<[u32; 4]>)>,
    /// Whether a page is what the window shows now.
    has_page: bool,
    /// The tab that the window waits for, and until when.
    awaited: Option<(TabId, Instant)>,
    /// Whether the page before it is shown meanwhile.
    is_held: bool,
    /// Memory of frames before it. The pages get it back once the window is
    /// drawn, so they stop drawing while nobody sees it.
    spent: Vec<Vec<u8>>,
    /// What is behind it all, and what it was drawn for.
    basis: (u64, Option<Basis>),

    mouse: (f32, f32),
    is_over_page: bool,
    /// Whether the page knows of files that the user holds over it.
    has_files_over: bool,
    page_cursor: MouseCursor,
    /// Whether an input method still changes the text it typed.
    is_composing: bool,
    /// Where the link goes that the mouse is over.
    link: Option<Url>,
    status: Panel,
    /// Buttons that are pressed over the page.
    pressed: u8,
    held: Option<Held>,
    last_press: Option<(Instant, f32, f32, u32)>,
    /// How far the tabs are scrolled.
    scroll: f32,
    swipe: switching::Swipe,
    /// The active tab when the tabs were scrolled so that it shows.
    revealed: Option<TabId>,
    /// How large sites are shown in a private window. Others share that.
    zooms: BTreeMap<String, f32>,
    library: Library,
    /// The bookmark that is being changed, and whether it was just made.
    editing: Option<BookmarkId>,
    is_new_bookmark: bool,
    shows_downloads: bool,
    find: Option<Find>,
    /// What was searched before that.
    last_find: String,
    /// What the user types to answer a script, or to sign in: the name and the
    /// password.
    answer: String,
    login: (String, String),
    closing: Option<Closing>,
    /// The question that was drawn last.
    asked: Option<u64>,
    /// Something that is said for a moment, and until when.
    notice: Option<(String, Instant)>,
    /// Whether the user asked for less movement.
    needs: Needs,
    is_stale: bool,
    /// Its tabs were put aside, and are not closed.
    pub is_resting: bool,
    /// Pages that want to know where the user is, and may.
    pub seekers: Vec<Seeker>,
    pub effects: Vec<Effect>,
}

impl Browser {
    pub fn new(shared: Rc<Shared>, space: Rc<Space>, is_private: bool) -> Self {
        let panel = || Panel::new(shared.interface.sibling());
        Self {
            id: next_id(),
            is_private,
            tabs: Tabs::default(),
            theme: Theme::default(),
            system_theme: Theme::default(),
            title_bar: TitleBar::default(),
            size: (800.0, 600.0),
            scale: 1.0,
            strip: panel(),
            header: panel(),
            bar: panel(),
            screen: panel(),
            menu: None,
            popup: None,
            overlays: Vec::new(),
            typing: None,
            stops: Stops::default(),
            frame: None,
            is_hidden: false,
            frames: 0,
            changed: None,
            has_page: false,
            awaited: None,
            is_held: false,
            spent: Vec::new(),
            basis: (0, None),
            mouse: (0.0, 0.0),
            is_over_page: false,
            has_files_over: false,
            page_cursor: MouseCursor::Default,
            is_composing: false,
            link: None,
            status: panel(),
            pressed: 0,
            held: None,
            last_press: None,
            scroll: 0.0,
            swipe: switching::Swipe::default(),
            revealed: None,
            zooms: BTreeMap::new(),
            library: Library::default(),
            editing: None,
            is_new_bookmark: false,
            shows_downloads: false,
            find: None,
            last_find: String::new(),
            answer: String::new(),
            login: Default::default(),
            closing: None,
            asked: None,
            notice: None,
            needs: Needs::default(),
            is_stale: true,
            is_resting: false,
            seekers: Vec::new(),
            effects: Vec::new(),
            shared,
            space,
            away: Vec::new(),
            naming: None,
            condemned: None,
        }
    }

    // Tabs.

    pub(crate) fn send(&self, order: Order) {
        self.shared.pages.send(order);
    }

    /// Whose data the pages have.
    pub fn whose(&self) -> Whose {
        if self.is_private { Whose::Private } else { Whose::Space(self.space.id) }
    }

    /// Opens an empty tab, and starts typing its address.
    pub fn new_tab(&mut self) {
        if let Some(home) = self.home() {
            self.open(home, None, true);
            return self.edit_address();
        }
        let id = self.add_tab(Some(Screen::Start), None);
        self.select(id);
        self.typing = Some(Typing::new(Field::Address, Edit::default()));
    }

    /// Opens an address in a tab of its own.
    pub fn open(&mut self, url: Url, opener: Option<TabId>, is_in_front: bool) {
        let id = self.add_tab(None, opener);
        self.go_to(id, url);
        if is_in_front {
            self.select(id);
        }
    }

    fn add_tab(&mut self, screen: Option<Screen>, opener: Option<TabId>) -> TabId {
        let id = next_id();
        self.open_page(id, None);
        self.tabs.add(Tab { opener, ..Tab::new(id, screen) });
        self.is_stale = true;
        id
    }

    fn open_page(&self, tab: TabId, history: Option<(Vec<Visit>, usize)>) {
        self.send(Order::Open { tab, space: self.space.id, is_private: self.is_private, history });
    }

    /// Opens a tab as it was. It loads once it is looked at.
    pub fn restore(&mut self, saved: Saved, place: Option<usize>) -> TabId {
        let id = next_id();
        let Saved { visits, current, is_pinned, screen } = saved;
        let history = Some((visits.clone(), current));
        self.open_page(id, history);
        self.send(Order::Keep(id, is_pinned));
        let screen = screen.as_deref().and_then(Screen::from_name);
        let screen = screen.or(visits.is_empty().then_some(Screen::Start));
        let is_loaded = visits.is_empty();
        let noted = visits.get(current).map(|visit| visit.url.clone());
        let state = State { visits, current, ..State::default() };
        self.tabs.add(Tab { is_pinned, is_loaded, state, noted, ..Tab::new(id, screen) });
        if let Some(place) = place {
            self.tabs.move_to(id, place);
        }
        self.is_stale = true;
        id
    }

    pub fn select(&mut self, id: TabId) {
        self.close_popup();
        self.close_find();
        (self.typing, self.editing, self.menu, self.closing) = (None, None, None, None);
        (self.shows_downloads, self.login) = (false, Default::default());
        (self.naming, self.condemned) = (None, None);
        self.tabs.select(id);
        self.show();
    }

    /// Lets the page of the active tab be seen, unless something else is shown
    /// in its place.
    fn show(&mut self) {
        self.is_stale = true;
        self.pressed = 0;
        (self.page_cursor, self.link) = (MouseCursor::Default, None);
        let tab = self.tabs.active_mut();
        let id = tab.id;
        if tab.screen.is_none() && !tab.is_loaded && !tab.is_suspect {
            tab.is_loaded = true;
            self.shared.pages.send(Order::Reload(id));
        }
        self.show_page();
        if matches!(self.tabs.active().screen, Some(Screen::Settings | Screen::Sites)) {
            self.ask_for_sites();
        }
        self.start_sign_in();
    }

    fn show_page(&mut self) {
        let is_shown = self.shows_page() && !self.is_hidden;
        self.send(Order::Show(self.id, is_shown.then_some(self.tabs.active().id)));
    }

    /// Notes whether anyone can see the window. Nothing goes on in its page if
    /// not, as in a tab in the background.
    pub fn set_hidden(&mut self, is_hidden: bool) {
        if std::mem::replace(&mut self.is_hidden, is_hidden) != is_hidden {
            self.show_page();
            self.is_stale = true;
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.is_hidden
    }

    /// Whether the page itself is seen, and not something of the browser.
    fn shows_page(&self) -> bool {
        let tab = self.tabs.active();
        tab.screen.is_none() && tab.is_loaded && !tab.is_broken && tab.state.failure.is_none()
    }

    pub fn allow_fullscreen(&self) -> bool {
        self.shows_page() && self.sheet().is_none() && self.tabs.active().is_there()
    }

    /// Restore the interface even if the page has stopped answering.
    pub fn release_pointer(&mut self, id: TabId) {
        if let Some(tab) = self.any_tab_mut(id)
            && std::mem::take(&mut tab.state.pointer_lock)
        {
            self.send(Order::PointerLock(id, false));
        }
    }

    pub fn exit_fullscreen(&mut self, id: TabId) {
        if let Some(tab) = self.any_tab_mut(id)
            && tab.state.fullscreen
        {
            let order = tab.leave_fullscreen();
            self.is_stale = true;
            self.send(order);
        }
    }

    fn close_tab(&mut self, id: TabId) {
        self.close_all(Exit::Tabs(vec![id]));
    }

    fn close_tab_now(&mut self, id: TabId) {
        let Some(place) = self.tabs.position(id) else { return };
        if self.tabs.len() == 1 {
            self.effects.push(Effect::Close);
            return;
        }
        let was_active = self.tabs.active().id == id;
        if let Some(tab) = self.tabs.remove(id) {
            self.let_go(tab, place);
        }
        if was_active {
            self.select(self.tabs.active().id);
        }
        self.is_stale = true;
    }

    fn let_go(&mut self, tab: Tab, place: usize) {
        self.close_page(&tab);
        if !self.is_private && !self.is_resting {
            remember_closed(&self.space, &tab, place);
        }
    }

    /// Lets go of all tabs, as the window closes.
    pub fn close(&mut self) {
        self.rest_away();
        for (place, tab) in std::mem::take(&mut self.tabs).into_list().into_iter().enumerate() {
            self.let_go(tab, place);
        }
        self.send(Order::Show(self.id, None));
        self.send(Order::PaneClosed(self.id));
    }

    /// What is needed to open this window again.
    pub fn saved(&self) -> (Vec<Saved>, usize) {
        let active = self.tabs.position(self.tabs.active().id).unwrap_or(0);
        (self.tabs.iter().map(Tab::saved).collect(), active)
    }

    /// Takes in what a page told, if it is about this window. Gives it back if
    /// it is not.
    pub fn receive(&mut self, news: News) -> Option<News> {
        match self.receive_away(news)? {
            News::State(id, mut state) => {
                if self.tabs.get(id).is_none() {
                    return Some(News::State(id, state));
                }
                let is_active = self.tabs.active().id == id;
                let shown = self.shows_page();
                if state.pointer_lock && (!is_active || !shown) {
                    state.pointer_lock = false;
                    self.send(Order::PointerLock(id, false));
                }
                if state.fullscreen
                    && (!is_active || !shown)
                    && let Some(tab) = self.tabs.get_mut(id)
                {
                    state.fullscreen = false;
                    let order = tab.leave_fullscreen();
                    self.send(order);
                }
                let mut wants_name = false;
                if let Some(tab) = self.tabs.get_mut(id) {
                    wants_name = self.shared.take_state(tab, *state);
                    if !self.is_private {
                        note(tab, &mut self.space.history.borrow_mut());
                    }
                }
                if is_active && shown != self.shows_page() {
                    self.show();
                }
                if is_active && wants_name {
                    self.start_sign_in();
                }
                self.is_stale = true;
            }
            News::Broken(id) => {
                let Some(tab) = self.tabs.get_mut(id) else { return Some(News::Broken(id)) };
                tab.broke();
                self.take_playing(id, None);
                if self.tabs.active().id == id {
                    self.close_find();
                }
                self.show();
            }
            News::Rested(id, _) => {
                let is_shown = self.tabs.active().id == id;
                let Some(tab) = self.any_tab_mut(id) else { return Some(News::Rested(id, None)) };
                tab.rested();
                self.take_playing(id, None);
                if is_shown {
                    // Somebody just came to look at it.
                    self.tabs.active_mut().is_loaded = true;
                    self.shared.pages.send(Order::Reload(id));
                }
                self.is_stale = true;
            }
            News::SpaceForgets(id, why) if self.whose() == Whose::Space(id) => {
                self.say(format!("This space will forget what sites store: {why}"));
            }
            News::Frame(pane, frame) if pane == self.id => self.take_frame(frame),
            News::Cursor(pane, cursor) if pane == self.id => self.page_cursor = cursor,
            News::Caret(pane, [x, y, width, height]) if pane == self.id && self.typing.is_none() => {
                let [left, top, ..] = self.page_rect();
                self.effects.push(Effect::CaretAt([left + x, top + y, width, height]));
            }
            News::Copied(pane, text) if pane == self.id => self.effects.push(Effect::Copy(text)),
            News::FreeKey(pane, key) if pane == self.id => self.free_key(&key),
            News::SiteData(pane, all) if pane == self.id => {
                (self.library.stored, self.is_stale) = (Some(all), true);
            }
            News::Link(pane, link) if pane == self.id => (self.link, self.is_stale) = (link, true),
            News::Menu(pane, at, context) if pane == self.id => self.open_page_menu(at, *context),
            News::Opened { opener, tab, is_in_front } if self.tabs.get(opener).is_some() => {
                self.tabs.add(Tab { opener: Some(opener), ..Tab::new(tab, None) });
                if is_in_front && self.tabs.active().id == opener {
                    self.select(tab);
                }
                self.is_stale = true;
            }
            News::Blocked(id, url) => {
                let Some(tab) = self.tabs.get_mut(id) else { return Some(News::Blocked(id, url)) };
                tab.block(url);
                self.is_stale = true;
            }
            News::Closes(id) if self.tabs.get(id).is_some() => self.close_tab_now(id),
            News::Asks(id, question) if self.tabs.get(id).is_some() => self.take_question(id, question),
            News::Objects(id, objects) if self.tabs.get(id).is_some() => self.take_objection(id, objects),
            News::WantsFiles(id, request) if self.tabs.get(id).is_some() => {
                // Nobody would know what a file is for in a tab that is not seen.
                if self.tabs.active().id == id {
                    self.exit_fullscreen(id);
                    self.release_pointer(id);
                    self.effects.push(Effect::ChooseFiles(id, request));
                }
            }
            // Only what the user looks at can put something there.
            News::Copies(id, text) if self.tabs.active().id == id => self.effects.push(Effect::Copy(text)),
            News::CopiesItem(id, item) if self.tabs.active().id == id => {
                self.effects.push(Effect::CopyItem(item));
            }
            News::Wants(id, power, site, answer) if self.tabs.get(id).is_some() => {
                self.take_want(id, power, site, answer);
            }
            News::Seeks(id, seeker) if self.tabs.get(id).is_some() => {
                self.seekers.push(seeker);
                self.effects.push(Effect::Locate);
            }
            News::Notices(id, site, order) if self.tabs.get(id).is_some() => {
                self.take_notice(id, &site, order);
            }
            News::Records(id, records) => {
                let Some(tab) = self.any_tab_mut(id) else { return Some(News::Records(id, records)) };
                tab.state.records = records;
                self.is_stale = true;
            }
            // Music goes on while another space is shown.
            News::Plays(id, now) if self.any_tab(id).is_some() => self.take_playing(id, now),
            News::WantsValue(id, request) if self.tabs.get(id).is_some() => self.open_picker(id, &request),
            News::Problem(id, problem) if self.tabs.get(id).is_some() => self.show_problem(id, &problem),
            News::WantsChoice(id, request) if self.tabs.get(id).is_some() => self.open_choices(id, request),
            News::WantsDropped(id, dropped) if self.tabs.get(id).is_some() => {
                self.effects.push(Effect::ReadDropped(id, dropped));
            }
            News::LeavesDropped(id, paths) if self.tabs.get(id).is_some() => {
                self.effects.push(Effect::OpenFiles(paths));
            }
            News::Download(id, download) if self.tabs.get(id).is_some() => self.save_file(id, download),
            News::Found(id, finding) if self.tabs.get(id).is_some() => {
                if self.tabs.active().id == id {
                    self.take_finding(finding);
                }
            }
            News::Focuses(id) if self.tabs.get(id).is_some() => self.select(id),
            // Only what the user looks at can ask to be printed.
            News::Prints(id) if self.tabs.get(id).is_some() => self.print(id, Purpose::Print),
            News::Printed(id, purpose, file) if self.tabs.get(id).is_some() => {
                self.notice = None;
                self.is_stale = true;
                match file {
                    Ok(file) => {
                        let name = printing::file_name(self.tabs.get(id).map_or("", |tab| &tab.state.title));
                        self.effects.push(Effect::Paper(purpose, file, name));
                    }
                    Err(error) => self.say(format!("The page could not be printed: {error}")),
                }
            }
            news => return Some(news),
        }
        None
    }

    fn take_notice(&mut self, id: TabId, site: &Url, order: NoticeOrder) {
        let Some(tab) = self.tabs.get_mut(id) else { return };
        match &order {
            NoticeOrder::Show(notice) => tab.notices.push(notice.id),
            NoticeOrder::Close(notice) => tab.notices.retain(|known| known != notice),
        }
        self.effects.push(Effect::Notice(id, name_of(site).to_owned(), order));
    }

    pub(super) fn take_playing(&mut self, id: TabId, mut now: Option<Box<NowPlaying>>) {
        let is_private = self.is_private;
        let Some(tab) = self.any_tab_mut(id) else { return };
        if !std::mem::replace(&mut tab.plays, now.is_some()) && now.is_none() {
            return;
        }
        if let Some(now) = &mut now {
            if is_private {
                // The system shows this even while the screen is locked.
                (now.title, now.artist, now.album) = ("Private".to_owned(), String::new(), String::new());
                now.artwork.clear();
            } else if now.title.is_empty() {
                now.title.clone_from(&tab.state.title);
            }
        }
        self.effects.push(Effect::Plays(id, now));
    }

    /// The tabs of this window that have something to play.
    pub fn players(&self) -> impl Iterator<Item = TabId> {
        self.all_tabs().filter(|tab| tab.plays).map(|tab| tab.id)
    }

    /// Tells the pages of all windows that a camera or microphone came or went.
    pub fn devices_changed(&self) {
        self.send(Order::DevicesChanged);
    }

    /// Passes on what the user wants with what plays in a tab. Returns whether
    /// that is here.
    pub fn media(&self, id: TabId, command: MediaCommand) -> bool {
        let is_here = self.all_tabs().any(|tab| tab.id == id);
        if is_here {
            self.send(Order::Media(id, command));
        }
        is_here
    }

    /// What the pages of this window still show outside of the browser.
    pub fn notices(&self) -> impl Iterator<Item = (TabId, u64)> {
        self.all_tabs().flat_map(|tab| tab.notices.iter().map(|notice| (tab.id, *notice)))
    }

    /// Something became of what a page has shown outside of the browser. A click
    /// leads to its tab. Returns whether that is here.
    pub fn noticed(&mut self, id: TabId, notice: u64, what: Noticed) -> bool {
        let Some(tab) = self.any_tab_mut(id) else { return false };
        if matches!(what, Noticed::Closed | Noticed::Failed) {
            tab.notices.retain(|known| *known != notice);
        }
        if what == Noticed::Clicked {
            self.reveal(id);
        }
        self.send(Order::Noticed(id, notice, what));
        true
    }

    fn take_frame(&mut self, mut frame: Frame) {
        if let Some(old) = self.frame.take() {
            // One that never showed answered nothing.
            frame.asked = old.asked.or(frame.asked);
            self.spent.push(old.pixels);
        }
        self.frames += 1;
        self.changed = self.changed.take().zip(frame.changed.take()).map(|((since, mut all), new)| {
            all.extend(new);
            (since, all)
        });
        (self.frame, self.is_stale) = (Some(frame), true);
    }

    /// The first thing that the user did that shows now.
    pub fn answered(&mut self) -> Option<Asked> {
        self.frame.as_mut()?.asked.take()
    }

    fn return_spent(&mut self) {
        for buffer in std::mem::take(&mut self.spent) {
            self.shared.pages.give_back(self.id, buffer);
        }
    }

    // Commands.

    pub fn run(&mut self, command: Command) {
        self.finish_composing();
        self.menu = None;
        if !matches!(command, Command::Paste) {
            self.close_popup();
        }
        self.is_stale = true;
        let active = self.tabs.active().id;
        match command {
            Command::NewTab => self.new_tab(),
            Command::NewWindow { is_private } => self.effects.push(Effect::NewWindow { is_private }),
            Command::CloseTab(id) => self.close_tab(id.unwrap_or(active)),
            Command::CloseOtherTabs(id) => {
                let others: Vec<_> =
                    self.tabs.iter().filter(|tab| tab.id != id && !tab.is_pinned).map(|tab| tab.id).collect();
                self.close_all(Exit::Tabs(others));
            }
            Command::CloseWindow => self.close_all(Exit::Window),
            Command::ReopenTab => {
                let closed = self.space.closed.borrow_mut().pop();
                if let Some((saved, place)) = closed {
                    let id = self.restore(saved, Some(place));
                    self.select(id);
                }
            }
            Command::DuplicateTab(id) => {
                if let Some(tab) = self.tabs.get(id) {
                    let place = self.tabs.position(id).map(|place| place + 1);
                    let id = self.restore(Saved { is_pinned: false, ..tab.saved() }, place);
                    self.select(id);
                }
            }
            Command::PartTab(id) => self.effects.push(Effect::PartTab(id.unwrap_or(active))),
            Command::MergeWindows => self.effects.push(Effect::MergeWindows),
            Command::PinTab(id, is_pinned) => {
                self.tabs.set_pinned(id, is_pinned);
                self.send(Order::Keep(id, is_pinned));
            }
            Command::SelectPlace(place) => {
                if let Some(id) = self.tabs.iter().nth(place).map(|tab| tab.id) {
                    self.select(id);
                }
            }
            Command::SelectLastTab => {
                if let Some(id) = self.tabs.iter().last().map(|tab| tab.id) {
                    self.select(id);
                }
            }
            Command::NextTab => self.select(self.tabs.neighbor(1)),
            Command::PreviousTab => self.select(self.tabs.neighbor(-1)),
            Command::Back if self.tabs.active().screen.is_some() => {
                if let Some(parent) = self.tabs.active().screen.and_then(Screen::parent) {
                    self.show_screen(parent);
                } else if !self.tabs.active().state.visits.is_empty() {
                    self.tabs.active_mut().screen = None;
                    self.show();
                }
            }
            Command::Back | Command::Forward => {
                let by = if command == Command::Back { -1 } else { 1 };
                if self.tabs.active().state.can_go(by) {
                    self.revive(active);
                    self.send(Order::Go(active, by));
                }
            }
            Command::Reload => self.reload(active),
            Command::ReloadTab(id) => self.reload(id),
            Command::Stop => self.send(Order::Stop(active)),
            Command::EditAddress => self.edit_address(),
            Command::Go(url) => self.navigate(url),
            Command::SelectTab(id) => self.select(id),
            Command::Find | Command::FindNext | Command::FindPrevious | Command::CloseFind => {
                self.run_find(&command);
            }
            Command::ZoomIn | Command::ZoomOut | Command::ZoomReset => self.change_zoom(&command),
            Command::FullScreen => self.effects.push(Effect::FullScreen),
            Command::Minimize => self.effects.push(Effect::Minimize),
            Command::Undo
            | Command::Redo
            | Command::Cut
            | Command::Copy
            | Command::Paste
            | Command::SelectAll => {
                self.edit(command);
            }
            Command::Print => self.print(active, Purpose::Print),
            Command::SavePages => self.print(active, Purpose::Save),
            Command::CaretBrowsing => {
                let has_caret = !self.shared.has_caret.get();
                self.shared.has_caret.set(has_caret);
                self.send(Order::Caret(has_caret));
                let is = if has_caret {
                    "Arrow keys move a caret now. F7 ends that."
                } else {
                    "Arrow keys scroll again."
                };
                self.say(is.to_owned());
            }
            Command::ViewSource => {
                if let Some(url) = self.source() {
                    self.open(url, Some(active), true);
                }
            }
            Command::Open(url, is_in_front) => self.open(url, Some(active), is_in_front),
            Command::CopyText(text) => self.effects.push(Effect::Copy(text.into())),
            Command::ShowBlocked => self.open_blocked_menu(),
            Command::Menu => self.open_menu(),
            Command::Quit => self.effects.push(Effect::Quit),
            Command::Done => {
                (self.typing, self.editing, self.naming) = (None, None, None);
                self.shows_downloads = false;
            }
            command => self.run_library(command),
        }
    }

    /// Has a page made into a file, which comes with [`News::Printed`].
    fn print(&mut self, id: TabId, purpose: Purpose) {
        if self.tabs.active().id == id && self.shows_page() {
            self.say("Preparing the pages…".to_owned());
            self.send(Order::Print(id, purpose, printing::paper()));
        }
    }

    /// The address that shows how the page is written.
    fn source(&self) -> Option<Url> {
        self.tabs.active().url().filter(|_| self.shows_page()).and_then(source_of)
    }

    /// Makes a new page for a tab whose old one broke.
    fn revive(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get_mut(id) else { return };
        let was_loaded = std::mem::replace(&mut tab.is_loaded, true);
        tab.is_suspect = false;
        if std::mem::take(&mut tab.is_broken) {
            let history = Some((tab.state.visits.clone(), tab.state.current));
            self.open_page(id, history);
            self.show();
        } else if !was_loaded {
            self.show();
        }
    }

    fn reload(&mut self, id: TabId) {
        if self.tabs.get(id).is_some_and(|tab| tab.screen.is_none()) {
            self.revive(id);
            self.send(Order::Reload(id));
        }
    }

    /// Goes to an address in the active tab.
    pub fn navigate(&mut self, url: Url) {
        self.typing = None;
        self.forget_stops();
        let tab = self.tabs.active_mut();
        let id = tab.id;
        tab.screen = None;
        self.revive(id);
        self.go_to(id, url);
        self.show();
    }

    fn go_to(&mut self, id: TabId, url: Url) {
        let order = next_id();
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.sent = Some((url.clone(), order));
            tab.loading_since.get_or_insert_with(Instant::now);
        }
        self.send(Order::Navigate(id, url, order));
    }

    fn change_zoom(&mut self, command: &Command) {
        let old = self.zoom();
        let new = match command {
            Command::ZoomIn => ZOOMS.into_iter().find(|zoom| *zoom > old + 0.01),
            Command::ZoomOut => ZOOMS.into_iter().rev().find(|zoom| *zoom < old - 0.01),
            _ => Some(1.0),
        };
        let (Some(new), Some(url)) = (new, self.tabs.active().url()) else { return };
        let key = site_key(url).to_owned();
        let mut sites = self.space.sites.borrow_mut();
        let zooms = if self.is_private { &mut self.zooms } else { &mut sites.zooms };
        if new == 1.0 {
            zooms.remove(&key);
        } else {
            zooms.insert(key, new);
        }
        let zooms = zooms.clone();
        drop(sites);
        self.send(Order::Zooms(self.whose(), zooms));
        self.effects.push(Effect::SettingsChanged);
    }

    /// How large the page of the active tab is shown.
    fn zoom(&self) -> f32 {
        let sites = self.space.sites.borrow();
        let zooms = if self.is_private { &self.zooms } else { &sites.zooms };
        self.tabs.active().url().and_then(|url| zooms.get(site_key(url))).copied().unwrap_or(1.0)
    }

    /// Takes in that settings changed, maybe in another window.
    pub fn settings_changed(&mut self) {
        self.is_stale = true;
        self.update_theme();
        self.send(Order::Area(self.id, self.area()));
    }

    /// Tells the user something for a moment.
    pub fn say(&mut self, text: String) {
        self.notice = Some((text, Instant::now() + NOTICE));
        self.is_stale = true;
    }

    fn edit(&mut self, command: Command) {
        if self.typing.is_some() {
            return self.edit_field(&command);
        }
        if !self.shows_page() {
            return;
        }
        match command {
            Command::Copy | Command::Cut => {
                self.send(Order::Copy { pane: self.id, cut: command == Command::Cut });
            }
            Command::Paste => self.effects.push(Effect::Paste),
            Command::Undo | Command::Redo if self.is_page_in_use() => {
                self.send(Order::ReplayEdit { pane: self.id, forward: command == Command::Redo });
            }
            // The page has this as a key, but it is in the menu bar too.
            Command::SelectAll => self.send(Order::SelectAll(self.id)),
            _ => {}
        }
    }

    /// Something from the clipboard.
    pub fn paste(&mut self, clip: ClipItem) {
        if self.write_popup(clip.text.as_deref().unwrap_or_default()) {
            return;
        }
        if let Some(Typing { edit, .. }) = &mut self.typing {
            if let Some(text) = &clip.text {
                edit.insert(text.trim_matches(['\n', '\r', '\t']));
                self.text_changed(false);
            }
        } else if self.is_page_in_use() {
            self.send(Order::Paste(self.id, clip));
        }
    }

    /// An input method shows text that it still changes. `selected` are bytes of
    /// it. If it is empty, the user gave up.
    pub fn compose(&mut self, text: &str, selected: Option<(usize, usize)>) {
        if text.is_empty() && !self.is_composing {
            return;
        }
        self.is_composing = !text.is_empty();
        if let Some(Typing { edit, .. }) = &mut self.typing {
            edit.compose(text, selected);
            self.text_changed(false);
            let caret = self.caret_area();
            self.effects.extend(caret.map(Effect::CaretAt));
        } else if self.is_page_in_use() {
            self.send(Order::Compose { pane: self.id, text: text.to_owned(), selected, is_final: false });
        }
    }

    /// The text that an input method made in the end.
    pub fn commit(&mut self, text: &str) {
        self.is_composing = false;
        if self.write_popup(text) {
            return;
        }
        if let Some(Typing { edit, .. }) = &mut self.typing {
            edit.commit(text);
            self.text_changed(false);
        } else if self.is_page_in_use() {
            let text = text.to_owned();
            self.send(Order::Compose { pane: self.id, text, selected: None, is_final: true });
        }
    }

    /// Keeps what an input method was changing as it is, because the user does
    /// something else.
    fn finish_composing(&mut self) {
        if !std::mem::take(&mut self.is_composing) {
            return;
        }
        if let Some(Typing { edit, .. }) = &mut self.typing {
            edit.put_caret(edit.selection().1, false);
        } else {
            self.send(Order::FinishComposing(self.id));
        }
        self.effects.push(Effect::StopComposing);
    }

    // Keys.

    /// `text` is what the key types, if anything.
    pub fn key_pressed(&mut self, key: &Key, text: Option<&str>) {
        let tab = self.tabs.active();
        if key.key == "Escape" && (tab.state.fullscreen || tab.state.pointer_lock) {
            let id = tab.id;
            self.release_pointer(id);
            return self.exit_fullscreen(id);
        }
        if let Some((menu, _)) = &mut self.menu {
            self.is_stale = true;
            match key.key.as_str() {
                "ArrowDown" => menu.step(1),
                "ArrowUp" => menu.step(-1),
                "Enter" | " " => {
                    if let Some(command) = menu.chosen.and_then(|at| menu.command(at)) {
                        self.run(command);
                    }
                }
                "Escape" | "Tab" => self.menu = None,
                other => match other.chars().next().filter(|_| other.chars().count() == 1) {
                    Some(letter) if !key.modifiers.meta && !key.modifiers.control => menu.find(letter),
                    _ => {}
                },
            }
            return;
        }
        if self.popup_key(key) {
            return;
        }
        let command = Shortcut::command(key);
        if let Some(command) = command.clone().filter(Command::is_reserved) {
            return self.run(command);
        }
        if self.stop_key(key) {
            return;
        }
        if self.sheet().is_some() && !self.is_typing_elsewhere() {
            return self.sheet_key(key, text, command);
        }
        if self.typing.is_some() {
            return self.key_typed(key, text, command);
        }
        if key.key == "Escape" && self.shows_downloads {
            return self.run(Command::Done);
        }
        if self.is_page_in_use() {
            let action = match command {
                Some(Command::Copy) => ClipboardKey::Copy,
                Some(Command::Cut) => ClipboardKey::Cut,
                Some(Command::Paste) => ClipboardKey::Paste,
                _ => return self.send(Order::KeyPressed(self.id, key.clone())),
            };
            return self.send(Order::ClipboardKey(self.id, key.clone(), action));
        }
        self.free_key(key);
    }

    /// A key that no page wanted, or that there is no page for.
    fn free_key(&mut self, key: &Key) {
        if let Some(command) = Shortcut::command(key) {
            // The page already had its chance to undo or redo this key.
            if matches!(command, Command::Undo | Command::Redo) {
                return;
            }
            return self.run(command);
        }
        if key.key == "Escape" && self.find.is_some() {
            return self.run(Command::CloseFind);
        }
        if key.key == "Escape" && self.tabs.active().is_loading() {
            return self.run(Command::Stop);
        }
        if !self.shows_page() {
            self.scroll_screen(key);
        }
    }

    fn scroll_screen(&mut self, key: &Key) {
        self.is_stale = true;
        let most = self.screen.rect[3] * 0.9;
        match key.key.as_str() {
            "ArrowDown" => self.screen.scroll_by(LINE),
            "ArrowUp" => self.screen.scroll_by(-LINE),
            "PageDown" | " " => self.screen.scroll_by(most),
            "PageUp" => self.screen.scroll_by(-most),
            "Home" => self.screen.scroll_by(f32::MIN),
            "End" => self.screen.scroll_by(f32::MAX),
            "Enter" => self.control("retry"),
            _ => {}
        }
    }

    pub fn key_released(&mut self, key: Key) {
        if self.menu.is_none() && self.is_page_in_use() {
            self.send(Order::KeyReleased(self.id, key));
        }
    }

    // The mouse.

    fn pane_width(&self) -> f32 {
        (self.pane()[2] - 2.0 * BORDER).max(1.0)
    }

    /// The part of the window that holds the page and its controls.
    fn pane(&self) -> [f32; 4] {
        let (left, top) = match self.column() {
            Some(column) => (column.width, MARGIN),
            None => (MARGIN, self.title_bar.height),
        };
        [left, top, self.size.0 - left - MARGIN, self.size.1 - top - MARGIN]
    }

    /// Where the page is in the window.
    fn page_rect(&self) -> [f32; 4] {
        let bar = if self.shared.settings.borrow().shows_bookmarks { BAR_HEIGHT } else { 0.0 };
        let [left, top, ..] = self.pane();
        let top = top + BORDER + header::HEIGHT + bar;
        [left + BORDER, top, self.pane_width(), (self.size.1 - top - BORDER - MARGIN).max(1.0)]
    }

    /// Converts a point in the window to one in the page.
    fn to_page(&self, x: f32, y: f32) -> (f32, f32) {
        let [left, top, ..] = self.page_rect();
        (x - left, y - top)
    }

    fn is_in_page(&self, x: f32, y: f32) -> bool {
        let [_, _, width, height] = self.page_rect();
        let (x, y) = self.to_page(x, y);
        x >= 0.0 && y >= 0.0 && x < width && y < height
    }

    /// The id of the control at a point.
    fn control_at(&mut self, x: f32, y: f32) -> Option<String> {
        let panels = [&mut self.strip, &mut self.header];
        let found = panels.into_iter().find_map(|panel| panel.id_at(x, y));
        found.or_else(|| if self.shows_page() { None } else { self.screen.id_at(x, y) })
    }

    pub fn mouse_moved(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        self.mouse = (x, y);
        if self.menu.is_some() {
            let item = self.menu_item_at(x, y);
            if let Some((menu, _)) = &mut self.menu
                && let Some(item) = item
                && menu.chosen != Some(item)
            {
                menu.chosen = menu.command(item).map(|_| item);
                self.is_stale = true;
            }
            return;
        }
        if self.popup_moved() {
            return;
        }
        match &mut self.held {
            Some(Held::Tab { .. }) => return self.move_held(),
            Some(Held::Edge(grip)) => {
                let x = x - *grip;
                return self.drag_edge(x);
            }
            Some(Held::Text) => {
                let at = self.offset_at(x);
                if let Some(Typing { edit, .. }) = &mut self.typing {
                    edit.put_caret(at, true);
                }
                return self.keep_caret_in_view();
            }
            _ => {}
        }
        let is_covered = self.overlays.iter().any(|(_, panel)| panel.contains(x, y));
        let is_over_page =
            !is_covered && self.is_in_page(x, y) && self.shows_page() && self.sheet().is_none();
        // A page keeps the mouse for as long as a button is pressed.
        if is_over_page || self.pressed != 0 {
            let (x, y) = self.to_page(x, y);
            self.send(Order::Moved(self.id, x, y, modifiers, Instant::now()));
        } else if self.is_over_page {
            self.send(Order::Left(self.id));
        }
        self.is_over_page = is_over_page;
        for (_, panel) in &mut self.overlays {
            panel.point(panel.contains(x, y).then_some((x, y)));
            self.is_stale |= panel.needs_drawing();
        }
        for panel in [&mut self.strip, &mut self.header, &mut self.bar, &mut self.screen] {
            let is_over = !is_over_page && !is_covered && panel.contains(x, y);
            panel.point(is_over.then_some((x, y)));
            self.is_stale |= panel.needs_drawing();
        }
    }

    /// Whether there is a page at this place, with nothing over it.
    fn is_page_at(&self, x: f32, y: f32) -> bool {
        let is_covered = self.menu.is_some() || self.overlays.iter().any(|(_, panel)| panel.contains(x, y));
        !is_covered && self.is_in_page(x, y) && self.shows_page() && self.sheet().is_none()
    }

    /// The user holds files over the window, and may drop them.
    pub fn files_over(&mut self, paths: &[PathBuf], (x, y): (f32, f32), modifiers: Modifiers) {
        if !self.is_page_at(x, y) {
            return self.files_left();
        }
        self.has_files_over = true;
        let at = self.to_page(x, y).into();
        self.send(Order::Hovering(self.id, Some(Dropped { paths: paths.to_vec(), at, modifiers })));
    }

    /// They are elsewhere now.
    pub fn files_left(&mut self) {
        if std::mem::take(&mut self.has_files_over) {
            self.send(Order::Hovering(self.id, None));
        }
    }

    /// Files are dropped in the window. A page there may want them, and gets some
    /// time to say so.
    pub fn files_dropped(&mut self, paths: Vec<PathBuf>, (x, y): (f32, f32), modifiers: Modifiers) {
        if self.is_page_at(x, y) {
            self.has_files_over = false;
            let at = self.to_page(x, y).into();
            self.send(Order::Dropping(self.id, Dropped { paths, at, modifiers }));
        } else {
            self.files_left();
            self.effects.push(Effect::OpenFiles(paths));
        }
    }

    /// Where the mouse was last.
    pub fn mouse(&self) -> (f32, f32) {
        self.mouse
    }

    pub fn mouse_left(&mut self) {
        self.mouse = (-1.0, -1.0);
        if std::mem::take(&mut self.is_over_page) {
            self.send(Order::Left(self.id));
        }
        let overlays = self.overlays.iter_mut().map(|(_, panel)| panel);
        for panel in overlays.chain([&mut self.strip, &mut self.header, &mut self.bar, &mut self.screen]) {
            panel.point(None);
            self.is_stale |= panel.needs_drawing();
        }
    }

    /// Tells the page whether the window has the focus.
    pub fn set_focused(&self, has_focus: bool) {
        self.send(Order::Focused(self.id, has_focus));
    }

    pub fn lost_focus(&mut self, dragging_tab: bool) {
        self.send(Order::CancelKey(self.id));
        // A dragged tab keeps its pointer state as it moves between windows.
        if dragging_tab {
            return;
        }
        self.swipe = switching::Swipe::default();
        self.close_popup();
        self.is_stale |= self.menu.take().is_some();
        self.let_go_of_edge();
        self.is_stale |= self.held.take().is_some();
    }

    pub fn cursor(&mut self) -> MouseCursor {
        let (x, y) = self.mouse;
        if self.menu.is_some() || self.popup.as_ref().is_some_and(|shown| shown.is_over(x, y)) {
            return MouseCursor::Default;
        }
        if self.is_over_page || self.pressed != 0 {
            return self.page_cursor;
        }
        if self.overlay_at(x, y).is_some() {
            return MouseCursor::Default;
        }
        if self.is_at_edge(x, y) {
            return MouseCursor::ColumnResize;
        }
        match self.control_at(x, y).as_deref() {
            Some(id) if Field::from_id(id).is_some() => MouseCursor::Text,
            _ if self.held == Some(Held::Text) => MouseCursor::Text,
            _ => MouseCursor::Default,
        }
    }

    /// 0 is the main button, 1 the middle one and 2 the other.
    pub fn mouse_pressed(&mut self, button: u8, modifiers: Modifiers) {
        let (x, y) = self.mouse;
        self.is_stale = true;
        self.finish_composing();
        let count = match self.last_press {
            Some((time, a, b, count))
                if time.elapsed() < DOUBLE_CLICK && (a - x).abs() < 4.0 && (b - y).abs() < 4.0 =>
            {
                count + 1
            }
            _ => 1,
        };
        self.last_press = Some((Instant::now(), x, y, count));
        self.forget_stops();
        if let Some((_, panel)) = &self.menu {
            // Pressing anywhere else only closes it.
            if !panel.contains(x, y) {
                self.menu = None;
            }
            return;
        }
        if self.popup_pressed(button) {
            return;
        }
        if let Some(over) = self.overlay_at(x, y) {
            let (_, panel) = &mut self.overlays[over];
            let field = panel.id_at(x, y).and_then(|id| Field::from_id(&id));
            let command = panel.command_at(x, y);
            return self.press(field, command, button, x, count, modifiers);
        }
        if self.editing.take().is_some() {
            self.typing = None;
        }
        if self.naming.take().is_some() {
            self.typing = None;
        }
        if self.shows_downloads && self.control_at(x, y).as_deref() != Some("downloads") {
            self.shows_downloads = false;
        }
        if self.is_in_page(x, y) && self.sheet().is_some() {
            // The page waits for an answer.
            return;
        }
        if self.has_bar() && self.bar.contains(x, y) {
            let command = self.bar.command_at(x, y);
            return self.press(None, command, button, x, count, modifiers);
        }
        if self.is_in_page(x, y) && self.shows_page() {
            self.typing = None;
            self.pressed |= 1 << button;
            let (x, y) = self.to_page(x, y);
            return self.send(Order::Pressed(self.id, x, y, button, modifiers, Instant::now()));
        }
        if self.is_in_page(x, y) {
            let field = self.screen.id_at(x, y).and_then(|id| Field::from_id(&id));
            let command = self.screen.command_at(x, y);
            if field.is_some() || command.is_some() {
                return self.press(field, command, button, x, count, modifiers);
            }
        }
        if button == 0 && self.is_at_edge(x, y) {
            return self.press_edge(x, count);
        }
        let control = self.control_at(x, y);
        let tab = control.as_deref().and_then(|id| id.strip_prefix("tab-")?.parse::<TabId>().ok());
        match (button, control, tab) {
            (1, _, Some(id)) => self.close_tab(id),
            (2, _, Some(id)) => self.open_tab_menu(id, (x, y)),
            (0, _, Some(id)) => {
                if self.tabs.active().id != id {
                    self.select(id);
                }
                self.grip(id);
            }
            (0, Some(id), _) if id == "address" => {
                self.press_field(Field::Address, x, count, modifiers.shift);
            }
            (0, Some(id), _) if id == "menu" => self.run(Command::Menu),
            (0, Some(id), _) if id == "spaces" => self.run(Command::SpacesMenu),
            (0, Some(id), _) if id == "blocked" => self.run(Command::ShowBlocked),
            (0, Some(id), _) => self.held = Some(Held::Control(id)),
            (0, None, _) if self.moves_window(x, y) => {
                self.typing = None;
                self.effects.push(if count == 2 { Effect::Maximize } else { Effect::Drag });
            }
            (0, ..) => self.typing = None,
            _ => {}
        }
    }

    /// The topmost part at a point that is over the page.
    fn overlay_at(&self, x: f32, y: f32) -> Option<usize> {
        self.overlays.iter().rposition(|(_, panel)| panel.contains(x, y))
    }

    fn has_bar(&self) -> bool {
        self.shared.settings.borrow().shows_bookmarks
    }

    /// What the control at a point that is no part of the page does.
    fn command_at(&mut self, x: f32, y: f32) -> Option<Command> {
        match self.overlay_at(x, y) {
            Some(over) => self.overlays[over].1.command_at(x, y),
            None if self.has_bar() && self.bar.contains(x, y) => self.bar.command_at(x, y),
            None if self.shows_page() => None,
            None => self.screen.command_at(x, y),
        }
    }

    /// Takes in that the mouse was pressed on a field or a control.
    fn press(
        &mut self,
        field: Option<Field>,
        command: Option<Command>,
        button: u8,
        x: f32,
        count: u32,
        modifiers: Modifiers,
    ) {
        let is_apart = if cfg!(target_os = "macos") { modifiers.meta } else { modifiers.control };
        match (button, field, command) {
            (0, Some(field), _) => self.press_field(field, x, count, modifiers.shift),
            (0 | 1, _, Some(Command::Go(url))) if button == 1 || is_apart => {
                self.run(Command::Open(url, modifiers.shift));
            }
            (0, _, Some(command)) => self.held = Some(Held::Action(command)),
            _ => {}
        }
    }

    pub fn mouse_released(&mut self, button: u8, modifiers: Modifiers) {
        let (x, y) = self.mouse;
        if self.pressed & (1 << button) != 0 {
            self.pressed &= !(1 << button);
            let (x, y) = self.to_page(x, y);
            return self.send(Order::Released(self.id, x, y, button, modifiers, Instant::now()));
        }
        if button != 0 || self.popup_released() {
            return;
        }
        if let Some(item) = self.menu_item_at(x, y) {
            if let Some(command) = self.menu.as_ref().and_then(|(menu, _)| menu.command(item)) {
                self.run(command);
            }
            return;
        }
        self.is_stale |= self.held.is_some();
        self.let_go_of_edge();
        match self.held.take() {
            Some(Held::Control(id)) if self.control_at(x, y).as_ref() == Some(&id) => self.control(&id),
            Some(Held::Action(command)) if self.command_at(x, y).as_ref() == Some(&command) => {
                self.run(command);
            }
            _ => {}
        }
    }

    /// Does what a control of the interface is for.
    fn control(&mut self, id: &str) {
        let command = match id {
            "new-tab" => Command::NewTab,
            "column" => Command::ToggleIcons,
            "menu" => Command::Menu,
            "blocked" => Command::ShowBlocked,
            "spaces" => Command::SpacesMenu,
            "back" => Command::Back,
            "forward" => Command::Forward,
            "stop" => Command::Stop,
            "star" => Command::BookmarkPage,
            "zoom" => Command::ZoomReset,
            "downloads" => Command::ToggleDownloads,
            "reload" | "retry" => Command::Reload,
            _ => match id.strip_prefix("close-").and_then(|id| id.parse().ok()) {
                Some(id) => Command::CloseTab(Some(id)),
                None => return,
            },
        };
        self.run(command);
    }

    /// Fingers start to scroll on a trackpad.
    pub fn wheel_started(&mut self) {
        self.shared.pages.wheel(self.id, Wheel::Started, Modifiers::default());
    }

    pub fn wheel(&mut self, by: [f32; 2], modifiers: Modifiers) {
        let (x, y) = self.mouse;
        if let Some((_, panel)) = &mut self.menu {
            panel.scroll_by(by[1]);
            self.is_stale = true;
            return self.mouse_moved(x, y, modifiers);
        }
        if self.scroll_popup(by[1]) {
            return self.mouse_moved(x, y, modifiers);
        }
        // The page would move away from under it.
        self.close_popup();
        if self.strip.contains(x, y) {
            let places = self.places();
            let by = if by[0].abs() > by[1].abs() { by[0] } else { by[1] };
            self.scroll = (self.scroll + by).clamp(0.0, (places.width - places.room).max(0.0));
            self.is_stale = true;
        } else if let Some(over) = self.overlay_at(x, y) {
            self.overlays[over].1.scroll_by(by[1]);
            self.is_stale = true;
        } else if self.is_in_page(x, y) && self.sheet().is_none() {
            if self.shows_page() {
                let (x, y) = self.to_page(x, y);
                self.shared.pages.wheel(self.id, Wheel::Turned(x, y, by), modifiers);
            } else {
                self.screen.scroll_by(by[1]);
                self.is_stale = true;
            }
        }
    }

    // Drawing.

    pub fn resize(&mut self, width: f32, height: f32, scale: f32, title_bar: TitleBar) {
        (self.size, self.scale, self.title_bar) = ((width, height), scale, title_bar);
        self.menu = None;
        self.close_popup();
        self.is_stale = true;
        self.send(Order::Area(self.id, self.area()));
        self.keep_caret_in_view();
    }

    fn area(&self) -> Area {
        let [_, _, width, height] = self.page_rect();
        Area { width, height, scale: self.scale }
    }

    pub fn needs_drawing(&self) -> bool {
        self.is_stale || self.asked != self.question_id()
    }

    /// When the window has to be drawn again even if nothing happens.
    pub fn next_frame(&self) -> Option<Duration> {
        if self.shows_page() && self.tabs.active().is_loading() {
            return Some(Duration::from_millis(16));
        }
        let turning = !self.needs.less_motion && self.tabs.iter().any(Tab::is_loading);
        let notice = self.notice.as_ref().map(|(_, end)| end.saturating_duration_since(Instant::now()));
        let left = |time: Instant| time.saturating_duration_since(Instant::now());
        let progress = self.shared.downloads.borrow().seen(self.whose()).any(|item| item.is_running());
        let progress = progress.then_some(Duration::from_millis(250));
        let turning = turning.then_some(Duration::from_millis(80));
        let awaited = self.awaited.filter(|_| self.is_held).map(|(_, end)| left(end));
        [turning, notice, progress, awaited, self.closing_until().map(left)].into_iter().flatten().min()
    }

    pub fn go_on(&mut self) {
        self.check_closing();
        self.is_stale = true;
    }

    /// Whether the window shows the page of another tab until its own comes.
    pub fn is_held(&self) -> bool {
        self.is_held
    }

    /// Waits a moment for the page to be drawn at its new size, so that the window
    /// does not flicker. If it is that of another tab, the one before stays for so
    /// long, and everything else is shown at once.
    fn await_frame(&mut self) {
        let (tab, area) = (self.tabs.active().id, self.area());
        let fits = |frame: &Frame| frame.tab == tab && frame.area == area;
        self.is_held = false;
        if !self.shows_page() || self.frame.as_ref().is_some_and(fits) {
            self.awaited = None;
            return;
        }
        let now = Instant::now();
        let known = self.awaited.filter(|(awaited, _)| *awaited == tab);
        let is_other = |frame: &Frame| frame.tab != tab && frame.area == area;
        let can_hold = self.has_page && self.frame.as_ref().is_some_and(is_other);
        if known.is_some() || can_hold {
            let (_, end) = *self.awaited.insert(known.unwrap_or((tab, now + PATIENCE)));
            self.is_held = can_hold && now < end;
            return;
        }
        let end = now + PATIENCE;
        // Older ones come first, or else they would replace those that are newer later.
        let (shared, id) = (self.shared.clone(), self.id);
        let next = || {
            let left = end.saturating_duration_since(Instant::now());
            shared.early_frame(id).or_else(|| shared.pages.wait(left))
        };
        while let Some(news) = next() {
            match news {
                News::Frame(pane, frame) if pane == self.id => {
                    let is_it = fits(&frame);
                    self.take_frame(frame);
                    self.return_spent();
                    if is_it {
                        return;
                    }
                }
                news => self.shared.early.borrow_mut().push_back(news),
            }
        }
    }

    /// Draws the window, which has this many pixels.
    pub fn draw(&mut self, canvas: &mut dyn Canvas, (width, height): (u32, u32)) {
        self.return_spent();
        self.await_frame();
        self.notice.take_if(|(_, end)| *end <= Instant::now());
        self.prepare_library();
        self.mark_stop();
        self.is_stale = false;
        self.asked = self.question_id();
        let scale = self.scale;
        let top = self.pane()[1];
        let pane = self.pane().map(|n| n * scale);
        let shadow = |canvas: &mut dyn Canvas, theme: Theme, rows| {
            canvas.shadow(pane, RADIUS * scale, 7.0 * scale, theme.shadow(), rows);
        };
        let tint = self.tint();
        let basis = Some(([width, height], scale.to_bits(), self.pane(), self.theme, tint));
        if self.basis.1 != basis {
            self.basis = (self.basis.0 + 1, basis);
        }
        if canvas.begin(self.basis.0) {
            canvas.fill([0.0, 0.0, width as f32, height as f32], crate::ui::spaces::chrome(self.theme, tint));
            shadow(canvas, self.theme, 0..height as usize);
            canvas.frame(pane, RADIUS * scale, BORDER * scale, self.theme.border(), self.theme.pane());
            canvas.based();
        }

        self.draw_strip(canvas);
        if self.column().is_none() {
            shadow(canvas, self.theme, 0..(top * scale) as usize);
        }
        self.draw_header(canvas);
        self.draw_bar(canvas);
        self.draw_page(canvas);
        self.draw_overlays(canvas);
        self.draw_popup(canvas);
        if let Some((mut menu, mut panel)) = self.menu.take() {
            panel.set(menu.html(self.theme), self.menu_rect(&menu), scale);
            if let Some(place) = menu.chosen_place().filter(|_| std::mem::take(&mut menu.is_moved)) {
                panel.reveal(place);
            }
            self.draw_floating(canvas, &mut panel);
            self.menu = Some((menu, panel));
        }
    }

    /// Draws a panel that is over the others.
    fn draw_floating(&self, canvas: &mut dyn Canvas, panel: &mut Panel) {
        let (rect, scale) = (panel.rect, self.scale);
        let around = [rect[0] - 1.0, rect[1] - 1.0, rect[2] + 2.0, rect[3] + 2.0].map(|n| n * scale);
        let strength = if self.theme.is_dark() { 0.45 } else { 0.16 };
        canvas.shadow(around, 11.0 * scale, 18.0 * scale, strength, 0..usize::MAX);
        canvas.frame(around, 11.0 * scale, scale, self.theme.border(), self.theme.pane());
        panel.draw(canvas, Corners::all(10.0 * scale));
    }

    /// What is over the page now, and where. The heights are the most that each
    /// can have.
    fn wanted_overlays(&self) -> Vec<(Overlay, Html, [f32; 4])> {
        let mut wanted = Vec::new();
        let [left, top, width, height] = self.page_rect();
        if let Some(typing) = self.typing.as_ref().filter(|typing| !typing.suggestions.is_empty()) {
            let (x, wide) = header::field(self.pane_width());
            let wide = if width < 640.0 { width - 16.0 } else { wide.max(600.0).min(width - 16.0) };
            let x = left + if width < 640.0 { 8.0 } else { x + (header::field(width).1 - wide) / 2.0 };
            let mut html = self.new_html();
            suggestions::html(&mut html, self.theme, &typing.suggestions, typing.chosen, &typing.words);
            let most = suggestions::height(typing.suggestions.len()).min(height - 8.0);
            wanted.push((
                Overlay::Suggestions,
                html,
                [x, self.header.rect[1] + header::HEIGHT - 3.0, wide, most],
            ));
        }
        if let Some(id) = self.editing {
            let mut html = self.new_html();
            self.bookmark_html(&mut html, id);
            let (x, field) = header::field(self.pane_width());
            let wide = 300.0_f32.min(width - 16.0);
            wanted.push((
                Overlay::Bookmark,
                html,
                [left + x + field - wide, self.header.rect[1] + 40.0, wide, 400.0],
            ));
        }
        if let Some(naming) = &self.naming {
            let mut html = self.new_html();
            self.naming_html(&mut html, naming);
            let wide = 300.0_f32.min(width - 16.0);
            let (x, y) = self.below_space();
            wanted.push((Overlay::Space, html, [x.max(6.0), y, wide, 400.0]));
        }
        wanted.extend(self.name_of_icon());
        if self.shows_downloads {
            let mut html = self.new_html();
            downloads::few(&mut html, self.theme, &self.shared.downloads.borrow(), self.whose());
            let wide = 340.0_f32.min(width - 16.0);
            wanted.push((
                Overlay::Downloads,
                html,
                [left + width - wide - 6.0, self.header.rect[1] + 40.0, wide, height - 8.0],
            ));
        }
        if let Some(find) = &self.find {
            let mut html = self.new_html();
            find::html(&mut html, self.theme, &find.query, find.finding);
            let wide = 340.0_f32.min(width - 16.0);
            wanted.push((
                Overlay::Find,
                html,
                [left + width - wide - 14.0_f32.min((width - wide) / 2.0), top + 8.0, wide, find::HEIGHT],
            ));
        }
        if let Some(sheet) = self.sheet() {
            let mut html = self.new_html();
            self.sheet_html(&mut html, sheet);
            let wide = 400.0_f32.min(width - 24.0);
            wanted.push((
                Overlay::Sheet(sheet),
                html,
                [(left + (width - wide) / 2.0).round(), top + 10.0, wide, height - 20.0],
            ));
        }
        if let Some((text, _)) = &self.notice {
            let wide = (self.shared.text_width(text) + 36.0).min(width - 24.0).ceil();
            let mut html = Html::default();
            html.add(&self.theme.head(styles::NOTICE)).add("<div class=cut>").say(text).end();
            wanted.push((
                Overlay::Notice,
                html,
                [left + (width - wide) / 2.0, top + height - 54.0, wide, 36.0],
            ));
        }
        wanted
    }

    fn bookmark_html(&self, out: &mut Html, id: BookmarkId) {
        let bookmarks = self.space.bookmarks.borrow();
        let Some(one) = bookmarks.get(id) else { return };
        let title = match one.url() {
            None => "Folder",
            Some(_) if self.is_new_bookmark => "Bookmark added",
            Some(_) => "Bookmark",
        };
        out.add(&self.theme.head(styles::BOOKMARK))
            .add("<div class=edit role=dialog aria-labelledby=title><h1 id=title>")
            .add(title)
            .add("</h1>");
        out.field(Field::BookmarkName, &one.title, "Name");
        let folder = bookmarks.folder_of(id).map_or("No folder", |folder| folder.name());
        out.start("row in", "", Command::FoldersMenu(id)).add(&icon(icons::FOLDER));
        out.add("<div class=cut>").say(folder).end().add(&icon(icons::DOWN)).end();
        out.add("<div class='row end'>").button("Remove", "", Command::DeleteBookmark(id));
        out.button("Done", "main", Command::Done).end().end();
    }

    /// The start of a part with controls.
    fn new_html(&self) -> Html {
        let down = match &self.held {
            Some(Held::Action(command)) => Some(command.clone()),
            _ => None,
        };
        Html { down, typing: self.typed(), ..Html::default() }
    }

    fn draw_overlays(&mut self, canvas: &mut dyn Canvas) {
        let mut old = std::mem::take(&mut self.overlays);
        for (kind, html, rect) in self.wanted_overlays() {
            let known = old.iter().position(|(other, _)| *other == kind).map(|at| old.swap_remove(at).1);
            let mut panel = known.unwrap_or_else(|| Panel::new(self.shared.interface.sibling()));
            panel.show_all(html, rect, self.scale);
            self.draw_floating(canvas, &mut panel);
            self.overlays.push((kind, panel));
        }
    }

    fn draw_strip(&mut self, canvas: &mut dyn Canvas) {
        let places = self.places();
        let dragged = self.dragged();
        let now = Some(self.tabs.active().id);
        // They stay where they are under the mouse, unless another one is active.
        let is_free = !self.strip.contains(self.mouse.0, self.mouse.1) || self.revealed != now;
        if is_free && !matches!(self.held, Some(Held::Tab { .. })) {
            self.revealed = now;
            let stop = self.stop().and_then(|stop| stop.id.strip_prefix("tab-")?.parse().ok());
            let shown = stop.and_then(|id| self.tabs.position(id));
            let active = shown.or_else(|| self.tabs.position(self.tabs.active().id)).unwrap_or(0);
            self.scroll = places.reveal(active, self.scroll);
        }
        let turning = self.tabs.iter().filter(|_| !self.needs.less_motion);
        let loading = turning.filter_map(|tab| tab.loading_since).min();
        let space = self.space.look.borrow();
        // The shadow of the page's part is next to the column.
        let width = self.column().map_or(self.size.0, |column| column.width - 6.0);
        let look = strip::Look {
            theme: self.theme,
            tabs: &self.tabs,
            places: &places,
            width,
            bar: self.title_bar,
            scroll: self.scroll,
            dragged,
            down: self.down(),
            turn: loading.map_or(0, |since| (since.elapsed().as_millis() / 80 * 30 % 360) as u32),
            space: (!self.is_private).then_some(&space),
            tint: self.tint(),
            column: self.column(),
        };
        let html = strip::html(&look);
        let height = if look.column.is_some() { self.size.1 } else { self.title_bar.height };
        self.strip.set(html, [0.0, 0.0, width, height], self.scale);
        self.strip.draw(canvas, Corners::default());
    }

    fn down(&self) -> Option<&str> {
        match &self.held {
            Some(Held::Control(id)) => Some(id),
            _ => self.menu.as_ref().and_then(|(menu, _)| menu.button),
        }
    }

    /// The color that tells spaces apart, once there are some.
    fn tint(&self) -> Option<Color> {
        let is_one_of_many = !self.is_private && self.shared.spaces.borrow().len() > 1;
        is_one_of_many.then(|| self.space.look.borrow().color)
    }

    fn draw_header(&mut self, canvas: &mut dyn Canvas) {
        let width = self.pane_width();
        let is_kept =
            self.tabs.active().url().is_some_and(|url| self.space.bookmarks.borrow().of(url).is_some());
        let typing = self.typed().filter(|(field, _)| *field == Field::Address).map(|(_, typed)| typed);
        let look = header::Look {
            theme: self.theme,
            tab: self.tabs.active(),
            width,
            typing,
            down: self.down(),
            zoom: self.zoom(),
            is_kept,
            downloads: self.downloads_progress(),
            measure: &|text| self.shared.text_width(text),
        };
        let html = header::html(&look);
        let [left, top, ..] = self.pane();
        self.header.set(html, [left + BORDER, top + BORDER, width, header::HEIGHT], self.scale);
        self.header.draw(canvas, Corners { top: (RADIUS - BORDER) * self.scale, bottom: 0.0 });
    }

    /// Whether there are downloads since the start, and how far they are if any
    /// goes on.
    fn downloads_progress(&self) -> Option<Option<f32>> {
        let downloads = self.shared.downloads.borrow();
        downloads.seen(self.whose()).find(|item| !item.is_old)?;
        let running: Vec<_> = downloads.seen(self.whose()).filter(|item| item.is_running()).collect();
        // Without a size, there is only something to see.
        let progress = running.iter().map(|item| item.progress().unwrap_or(0.5)).sum::<f32>();
        Some((!running.is_empty()).then_some(progress / running.len() as f32))
    }

    fn save_file(&mut self, id: TabId, download: Result<Download, String>) {
        // A tab that was only opened for a file has nothing else to show.
        if self.tabs.get(id).is_some_and(Tab::is_for_file) {
            self.close_tab_now(id);
        }
        self.keep_file(download, self.whose());
    }

    fn keep_file(&mut self, download: Result<Download, String>, whose: Whose) {
        let download = match download {
            Ok(download) => download,
            Err(error) => return self.say(format!("The download failed: {error}")),
        };
        let chosen = self.shared.settings.borrow().downloads.clone();
        let Some(directory) = chosen.or_else(crate::store::downloads) else {
            return self.say("There is no directory for downloads".to_owned());
        };
        self.say(format!("Downloading “{}”", download.name));
        let wake = self.shared.pages.wake.clone();
        self.shared.downloads.borrow_mut().start(download, directory, whose, wake);
    }

    fn run_downloads(&mut self, command: Command) {
        let done = |id| match self.shared.downloads.borrow().get(id)?.status() {
            Status::Done(path) => Some(path),
            _ => None,
        };
        match command {
            Command::Answer(is_yes) => self.answer(is_yes),
            Command::NeverAllow => self.never_allow(),
            Command::BlockDialogs => self.shared.pages.answer(Answer::Block),
            Command::Pick(tab, option) => self.send(Order::Pick(tab, option)),
            Command::Download(url) => self.send(Order::Download(self.tabs.active().id, url)),
            Command::ToggleDownloads => self.shows_downloads = !self.shows_downloads,
            Command::OpenDownload(id) | Command::ShowDownload(id) => {
                let Some(path) = done(id) else { return };
                if !path.try_exists().unwrap_or(true) {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    return self.say(format!("“{name}” is not there anymore"));
                }
                let is_open = matches!(command, Command::OpenDownload(_));
                self.effects.push(if is_open { Effect::OpenFile(path) } else { Effect::ShowFile(path) });
            }
            Command::StopDownload(id) => self.shared.downloads.borrow().stop(id),
            Command::ClearDownloads => {
                self.shared.downloads.borrow_mut().clear_since(self.whose(), 0);
                self.shows_downloads = false;
            }
            command => self.run_choices(command),
        }
    }

    fn draw_bar(&mut self, canvas: &mut dyn Canvas) {
        if self.has_bar() {
            let mut html = self.new_html();
            crate::ui::library::bar(&mut html, self.theme, &self.space.bookmarks.borrow());
            let [left, top, width, _] = self.page_rect();
            self.bar.show(html, [left, top - BAR_HEIGHT, width, BAR_HEIGHT], self.scale);
            self.bar.draw(canvas, Corners::default());
        }
    }

    /// What is shown in place of the page, if it is not seen.
    fn screen_html(&self) -> Option<Html> {
        let tab = self.tabs.active();
        let is_down = self.down() == Some("retry");
        if let Some(screen) = &tab.screen {
            let mut html = self.new_html();
            self.library_html(&mut html, *screen);
            return Some(html);
        }
        let text = if tab.is_broken {
            Some(screens::broken(self.theme, is_down))
        } else if let Some(failure) = &tab.state.failure {
            Some(screens::failure(self.theme, failure, is_down))
        } else if !tab.is_loaded {
            Some(screens::suspect(self.theme, is_down))
        } else {
            None
        };
        text.map(|text| Html { text, ..Html::default() })
    }

    fn draw_page(&mut self, canvas: &mut dyn Canvas) {
        let rect = self.page_rect();
        let scale = self.scale;
        let corners = Corners { top: 0.0, bottom: (RADIUS - BORDER) * scale };
        self.has_page = false;
        if let Some(html) = self.screen_html() {
            self.screen.show(html, rect, scale);
            self.screen.draw(canvas, corners);
        } else if let Some(frame) = &self.frame
            && (frame.tab == self.tabs.active().id || self.is_held)
        {
            self.has_page = true;
            // One from before the window was resized may be too large.
            let (size, part) = (frame.area.pixels(), self.area().pixels());
            let changed = self.changed.as_ref().map(|(since, parts)| (*since, &parts[..]));
            let picture = Picture { id: self.id, version: self.frames, size, pixels: &frame.pixels, changed };
            canvas.put(picture, [rect[0] * scale, rect[1] * scale], part, corners);
            self.changed = Some((self.frames, Vec::new()));
        }
        if let Some(link) = self.link.as_ref().filter(|_| self.shows_page()) {
            let text = without_scheme(link);
            let width = (self.shared.text_width(&text) + 22.0).min(rect[2] * 0.6).ceil();
            let place = [rect[0] + 6.0, rect[1] + rect[3] - 32.0, width, 26.0];
            self.status.set(status(self.theme, &text), place, scale);
            let around = [place[0] - 1.0, place[1] - 1.0, place[2] + 2.0, place[3] + 2.0].map(|n| n * scale);
            canvas.frame(around, 9.0 * scale, scale, self.theme.border(), self.theme.pane());
            self.status.draw(canvas, Corners::all(8.0 * scale));
        }
        if let Some(since) = self.tabs.active().loading_since.filter(|_| self.shows_page()) {
            // How much is left is unknown, so this gets slower as it goes and
            // never reaches the end.
            let done = 1.0 - 0.9 * (-since.elapsed().as_secs_f32() / 1.5).exp();
            let line = [rect[0], rect[1], rect[2] * done, 2.0].map(|n| n * scale);
            canvas.fill(line, self.theme.accent());
        }
    }
}

/// Has the history know where a tab went.
fn note(tab: &mut Tab, history: &mut History) {
    let Some(url) = tab.state.url.as_ref().filter(|_| tab.state.failure.is_none()) else { return };
    if tab.noted.as_ref() == Some(url) {
        history.set_title(url, &tab.state.title);
    } else {
        history.visit(url, &tab.state.title, std::mem::take(&mut tab.is_typed));
        tab.noted = Some(url.clone());
    }
}

/// An address as it is shown. That it is secure goes without saying.
fn without_scheme(url: &Url) -> String {
    // Names of users are there to look like the host.
    let mut url = url.clone();
    _ = url.set_username("").and_then(|()| url.set_password(None));
    let text = url.as_str();
    let text = text.strip_prefix("https://").unwrap_or(text);
    text.strip_suffix('/').filter(|rest| !rest.contains('/')).unwrap_or(text).to_owned()
}

fn status(theme: Theme, text: &str) -> String {
    format!("{}<div class=cut>{}</div>", theme.head(styles::STATUS), escape(text))
}

#[cfg(test)]
mod tests;
