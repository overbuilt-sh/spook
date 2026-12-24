//! A window of the browser, independent of the system's window that shows it.

use crate::commands::{Command, Shortcut};
use crate::draw::{Canvas, Corners};
use crate::edit::{Edit, Step};
use crate::pages::{Area, Frame, LINE, News, Order, Pages, PaneId, State, TabId, next_id};
use crate::platform::title_bar::TitleBar;
use crate::tabs::{Saved, Tab, Tabs};
use crate::ui::menu::{Item, Menu};
use crate::ui::{Panel, Screen, Theme, escape, header, screens, strip};
use spook_engine::{Context, Key, Modifiers, MouseCursor, Page, Url, parse_address};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Space around the pane that holds the page, and the radius of its corners.
const MARGIN: f32 = 8.0;
const RADIUS: f32 = 11.0;
const BORDER: f32 = 1.0;
const MENU_WIDTH: f32 = 248.0;
/// Closed tabs that can be opened again.
const MAX_CLOSED: usize = 50;
/// Pop-ups of a page that can be opened after all.
const MAX_BLOCKED: usize = 10;
/// How far the mouse has to go before a tab follows it.
const DRAG: f32 = 5.0;
/// How long the window waits for a page before it is drawn without.
const PATIENCE: Duration = Duration::from_millis(60);
const DOUBLE_CLICK: Duration = Duration::from_millis(450);
const ZOOMS: [f32; 15] = [0.3, 0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];

/// What all windows have in common.
pub struct Shared {
    pub pages: Pages,
    /// The parent of all pages of the interface, which are no web pages.
    interface: Page,
    /// Closed tabs, the last one at the end, with where they were.
    closed: RefCell<Vec<(Saved, usize)>>,
    /// News that came while waiting for something else.
    early: RefCell<VecDeque<News>>,
}

impl Shared {
    pub fn new(pages: Pages) -> Rc<Self> {
        Rc::new(Self {
            pages,
            interface: Page::new(800.0, 600.0),
            closed: RefCell::default(),
            early: RefCell::default(),
        })
    }

    pub fn next_news(&self) -> Option<News> {
        let early = self.early.borrow_mut().pop_front();
        early.or_else(|| self.pages.next())
    }

    pub fn has_early_news(&self) -> bool {
        !self.early.borrow().is_empty()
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
    Minimize,
    FullScreen,
    Copy(String),
    Paste,
    /// The window follows the mouse, or fills the screen after a double click.
    Drag,
    Maximize,
}

/// The address while someone edits it.
struct Typing {
    edit: Edit,
    scroll: f32,
}

/// What the main button of the mouse was pressed on.
#[derive(Clone, Debug, PartialEq)]
enum Held {
    /// A control, which acts once the button is let go over it.
    Control(String),
    /// A tab, where in it, and whether it moves already.
    Tab { id: TabId, grip: f32, from: f32, is_moving: bool },
    /// The text of the address, which is being selected.
    Text,
}

pub struct Browser {
    shared: Rc<Shared>,
    pub id: PaneId,
    pub is_private: bool,
    pub tabs: Tabs,
    pub theme: Theme,
    title_bar: TitleBar,
    size: (f32, f32),
    scale: f32,

    strip: Panel,
    header: Panel,
    /// One of the browser's own screens, in place of the page.
    screen: Panel,
    menu: Option<(Menu, Panel)>,
    typing: Option<Typing>,
    /// The page as it was drawn last.
    frame: Option<Frame>,
    /// Memory of frames before it. The pages get it back once the window is
    /// drawn, so they stop drawing while nobody sees it.
    spent: Vec<Vec<u8>>,
    /// What is behind it all, and what it was drawn for.
    base: Vec<u8>,
    based_on: Option<([u32; 2], u32, TitleBar, Theme)>,

    mouse: (f32, f32),
    is_over_page: bool,
    page_cursor: MouseCursor,
    /// Where the link goes that the mouse is over.
    link: Option<Url>,
    status: Panel,
    /// Buttons that are pressed over the page.
    pressed: u8,
    held: Option<Held>,
    last_press: Option<(Instant, f32, f32, u32)>,
    /// How far the tabs are scrolled.
    scroll: f32,
    zoom: f32,
    /// Whether the user asked for less movement.
    pub reduces_motion: bool,
    is_stale: bool,
    pub effects: Vec<Effect>,
}

impl Browser {
    pub fn new(shared: Rc<Shared>, is_private: bool) -> Self {
        let panel = || Panel::new(shared.interface.sibling());
        Self {
            id: next_id(),
            is_private,
            tabs: Tabs::default(),
            theme: Theme::default(),
            title_bar: TitleBar::default(),
            size: (800.0, 600.0),
            scale: 1.0,
            strip: panel(),
            header: panel(),
            screen: panel(),
            menu: None,
            typing: None,
            frame: None,
            spent: Vec::new(),
            base: Vec::new(),
            based_on: None,
            mouse: (0.0, 0.0),
            is_over_page: false,
            page_cursor: MouseCursor::Default,
            link: None,
            status: panel(),
            pressed: 0,
            held: None,
            last_press: None,
            scroll: 0.0,
            zoom: 1.0,
            reduces_motion: false,
            is_stale: true,
            effects: Vec::new(),
            shared,
        }
    }

    // Tabs.

    fn send(&self, order: Order) {
        self.shared.pages.send(order);
    }

    /// Opens an empty tab, and starts typing its address.
    pub fn new_tab(&mut self) {
        let id = self.add_tab(Some(Screen::Start), None);
        self.select(id);
        self.typing = Some(Typing { edit: Edit::default(), scroll: 0.0 });
    }

    /// Opens an address in a tab of its own.
    pub fn open(&mut self, url: Url, opener: Option<TabId>, is_in_front: bool) {
        let id = self.add_tab(None, opener);
        self.send(Order::Navigate(id, url));
        if is_in_front {
            self.select(id);
        }
    }

    fn add_tab(&mut self, screen: Option<Screen>, opener: Option<TabId>) -> TabId {
        let id = next_id();
        self.send(Order::Open { tab: id, is_private: self.is_private, history: None });
        self.tabs.add(Tab { opener, ..Tab::new(id, screen) });
        self.is_stale = true;
        id
    }

    /// Opens a tab as it was. It loads once it is looked at.
    pub fn restore(&mut self, saved: Saved, place: Option<usize>) -> TabId {
        let id = next_id();
        let Saved { visits, current, is_pinned, screen } = saved;
        let history = Some((visits.clone(), current));
        self.send(Order::Open { tab: id, is_private: self.is_private, history });
        let screen = screen.as_deref().and_then(Screen::from_name);
        let screen = screen.or(visits.is_empty().then_some(Screen::Start));
        let is_loaded = visits.is_empty();
        let state = State { visits, current, ..State::default() };
        self.tabs.add(Tab { is_pinned, is_loaded, state, ..Tab::new(id, screen) });
        if let Some(place) = place {
            self.tabs.move_to(id, place);
        }
        self.is_stale = true;
        id
    }

    pub fn select(&mut self, id: TabId) {
        self.typing = None;
        self.menu = None;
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
        let shown = self.shows_page().then_some(id);
        self.send(Order::Show(self.id, shown));
    }

    /// Whether the page itself is seen, and not something of the browser.
    fn shows_page(&self) -> bool {
        let tab = self.tabs.active();
        tab.screen.is_none() && tab.is_loaded && !tab.is_broken && tab.state.failure.is_none()
    }

    fn close_tab(&mut self, id: TabId) {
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
        self.send(Order::Close(tab.id));
        if let Some(name) = &tab.icon_name {
            self.shared.interface.set_picture(name, None);
        }
        if !self.is_private && !tab.state.visits.is_empty() {
            let mut closed = self.shared.closed.borrow_mut();
            if closed.len() == MAX_CLOSED {
                closed.remove(0);
            }
            closed.push((tab.saved(), place));
        }
    }

    /// Lets go of all tabs, as the window closes.
    pub fn close(&mut self) {
        for (place, tab) in std::mem::take(&mut self.tabs).into_list().into_iter().enumerate() {
            self.let_go(tab, place);
        }
        self.send(Order::Show(self.id, None));
    }

    /// What is needed to open this window again.
    pub fn saved(&self) -> (Vec<Saved>, usize) {
        let active = self.tabs.position(self.tabs.active().id).unwrap_or(0);
        (self.tabs.iter().map(Tab::saved).collect(), active)
    }

    /// Takes in what a page told, if it is about this window. Gives it back if
    /// it is not.
    pub fn receive(&mut self, news: News) -> Option<News> {
        match news {
            News::State(id, state) => {
                if self.tabs.get(id).is_none() {
                    return Some(News::State(id, state));
                }
                let is_active = self.tabs.active().id == id;
                let shown = self.shows_page();
                if let Some(tab) = self.tabs.get_mut(id) {
                    if state.icon != tab.state.icon {
                        let name = state.icon.as_ref().map(|_| format!("icon-{}", next_id()));
                        if let Some(old) = &tab.icon_name {
                            self.shared.interface.set_picture(old, None);
                        }
                        if let Some(name) = &name {
                            self.shared.interface.set_picture(name, state.icon.clone());
                        }
                        tab.icon_name = name;
                    }
                    if state.url != tab.state.url {
                        tab.blocked.clear();
                    }
                    let since = tab.loading_since.or_else(|| Some(Instant::now()));
                    tab.loading_since = since.filter(|_| state.is_loading);
                    tab.state = *state;
                }
                if is_active && shown != self.shows_page() {
                    self.show();
                }
                self.is_stale = true;
            }
            News::Broken(id) => {
                let Some(tab) = self.tabs.get_mut(id) else { return Some(News::Broken(id)) };
                (tab.is_broken, tab.loading_since, tab.state.is_loading) = (true, None, false);
                tab.state.target = None;
                self.show();
            }
            News::Frame(pane, frame) if pane == self.id => self.take_frame(frame),
            News::Cursor(pane, cursor) if pane == self.id => self.page_cursor = cursor,
            News::Copied(pane, text) if pane == self.id => self.effects.push(Effect::Copy(text)),
            News::FreeKey(pane, key) if pane == self.id => self.free_key(&key),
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
                if tab.blocked.len() < MAX_BLOCKED && !tab.blocked.contains(&url) {
                    tab.blocked.push(url);
                }
                self.is_stale = true;
            }
            News::Closes(id) if self.tabs.get(id).is_some() => self.close_tab(id),
            News::Focuses(id) if self.tabs.get(id).is_some() => self.select(id),
            news => return Some(news),
        }
        None
    }

    fn take_frame(&mut self, frame: Frame) {
        if let Some(old) = self.frame.replace(frame) {
            self.spent.push(old.pixels);
        }
        self.is_stale = true;
    }

    fn return_spent(&mut self) {
        for buffer in std::mem::take(&mut self.spent) {
            self.send(Order::Return(self.id, buffer));
        }
    }

    // Commands.

    pub fn run(&mut self, command: Command) {
        self.menu = None;
        self.is_stale = true;
        let active = self.tabs.active().id;
        match command {
            Command::NewTab => self.new_tab(),
            Command::NewWindow { is_private } => self.effects.push(Effect::NewWindow { is_private }),
            Command::CloseTab(id) => self.close_tab(id.unwrap_or(active)),
            Command::CloseOtherTabs(id) => {
                let others: Vec<_> =
                    self.tabs.iter().filter(|tab| tab.id != id && !tab.is_pinned).map(|tab| tab.id).collect();
                others.into_iter().for_each(|id| self.close_tab(id));
            }
            Command::CloseWindow => self.effects.push(Effect::Close),
            Command::ReopenTab => {
                let closed = self.shared.closed.borrow_mut().pop();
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
            Command::PinTab(id, is_pinned) => self.tabs.set_pinned(id, is_pinned),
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
                if !self.tabs.active().state.visits.is_empty() {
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
            Command::Open(url, is_in_front) => self.open(url, Some(active), is_in_front),
            Command::CopyText(text) => self.effects.push(Effect::Copy(text)),
            Command::ShowBlocked => self.open_blocked_menu(),
            Command::Menu => self.open_menu(),
            Command::Quit => self.effects.push(Effect::Quit),
        }
    }

    /// Makes a new page for a tab whose old one broke.
    fn revive(&mut self, id: TabId) {
        let is_private = self.is_private;
        let Some(tab) = self.tabs.get_mut(id) else { return };
        let was_loaded = std::mem::replace(&mut tab.is_loaded, true);
        tab.is_suspect = false;
        if std::mem::take(&mut tab.is_broken) {
            let history = Some((tab.state.visits.clone(), tab.state.current));
            self.send(Order::Open { tab: id, is_private, history });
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
        let tab = self.tabs.active_mut();
        let id = tab.id;
        tab.screen = None;
        self.revive(id);
        self.send(Order::Navigate(id, url));
        self.show();
    }

    fn change_zoom(&mut self, command: &Command) {
        self.zoom = match command {
            Command::ZoomIn => ZOOMS.into_iter().find(|zoom| *zoom > self.zoom + 0.01),
            Command::ZoomOut => ZOOMS.into_iter().rev().find(|zoom| *zoom < self.zoom - 0.01),
            _ => Some(1.0),
        }
        .unwrap_or(self.zoom);
        self.send(Order::Zoom(self.tabs.active().id, self.zoom));
    }

    fn edit(&mut self, command: Command) {
        if let Some(Typing { edit, .. }) = &mut self.typing {
            match command {
                Command::Undo => edit.undo(),
                Command::Redo => edit.redo(),
                Command::SelectAll => edit.select_all(),
                Command::Paste => self.effects.push(Effect::Paste),
                _ if !edit.has_selection() => {}
                command => {
                    self.effects.push(Effect::Copy(edit.selected_text().to_owned()));
                    if command == Command::Cut {
                        edit.delete(Step::Left);
                    }
                }
            }
            return self.typed();
        }
        if !self.shows_page() {
            return;
        }
        match command {
            Command::Copy | Command::Cut => {
                self.send(Order::Copy { pane: self.id, cut: command == Command::Cut });
            }
            Command::Paste => self.effects.push(Effect::Paste),
            // The page has this as a key.
            _ => {}
        }
    }

    /// Text from the clipboard, or from an input method.
    pub fn insert(&mut self, text: &str) {
        if let Some(Typing { edit, .. }) = &mut self.typing {
            edit.insert(text.trim_matches(['\n', '\r', '\t']));
            self.typed();
        } else if self.shows_page() {
            self.send(Order::Insert(self.id, text.to_owned()));
        }
    }

    // The address.

    pub fn edit_address(&mut self) {
        let text = self.tabs.active().url().map(ToString::to_string).unwrap_or_default();
        self.typing = Some(Typing { edit: Edit::selected(&text), scroll: 0.0 });
        self.typed();
    }

    /// Keeps the caret in view after the text or the caret changed.
    fn typed(&mut self) {
        self.is_stale = true;
        let (_, room) = header::text_area(self.pane_width());
        let Some(Typing { edit, scroll }) = &mut self.typing else { return };
        let caret = self.shared.text_width(&edit.text()[..edit.caret()]);
        let whole = self.shared.text_width(edit.text());
        *scroll = scroll.min(caret - 2.0).max(caret + 2.0 - room).min((whole + 2.0 - room).max(0.0)).max(0.0);
    }

    fn submit_address(&mut self) {
        let Some(Typing { edit, .. }) = &self.typing else { return };
        if let Some(url) = parse_address(edit.text()) {
            self.navigate(url);
        }
    }

    /// The place in the text of the address that is closest to the mouse.
    fn offset_at(&self, x: f32) -> usize {
        let Some(Typing { edit, scroll }) = &self.typing else { return 0 };
        let (start, _) = header::text_area(self.pane_width());
        let x = x - self.header.rect[0] - start + scroll;
        let ends = edit.text().char_indices().map(|(at, _)| at).chain([edit.text().len()]);
        let places: Vec<usize> = ends.collect();
        // Widths grow along with the text.
        let width = |at: usize| self.shared.text_width(&edit.text()[..at]);
        let after = places.partition_point(|at| width(*at) < x).min(places.len() - 1);
        let before = after.saturating_sub(1);
        if x - width(places[before]) < width(places[after]) - x { places[before] } else { places[after] }
    }

    // Menus.

    fn open_menu(&mut self) {
        let has_page = self.tabs.active().screen.is_none();
        let can_reopen = !self.shared.closed.borrow().is_empty();
        let items = vec![
            Item::new("New Tab", Command::NewTab),
            Item::new("New Window", Command::NewWindow { is_private: false }),
            Item::new("New Private Window", Command::NewWindow { is_private: true }),
            Item::new("Reopen Closed Tab", Command::ReopenTab).enabled(can_reopen),
            Item::Line,
            Item::new("Zoom In", Command::ZoomIn).enabled(has_page),
            Item::new("Zoom Out", Command::ZoomOut).enabled(has_page),
            Item::new("Actual Size", Command::ZoomReset).enabled(has_page && self.zoom != 1.0),
            Item::new("Full Screen", Command::FullScreen),
            Item::Line,
            Item::new("Quit Spook", Command::Quit),
        ];
        let [x, y, width, height] = self.header.rect;
        self.show_menu(Menu::new((x + width - 6.0 - MENU_WIDTH, y + height - 4.0), items));
    }

    fn open_tab_menu(&mut self, id: TabId, at: (f32, f32)) {
        let Some(tab) = self.tabs.get(id) else { return };
        let is_page = tab.screen.is_none();
        let (label, pin) = if tab.is_pinned { ("Unpin Tab", false) } else { ("Pin Tab", true) };
        let has_others = self.tabs.iter().any(|tab| tab.id != id && !tab.is_pinned);
        let items = vec![
            Item::new("Reload", Command::ReloadTab(id)).enabled(is_page),
            Item::new("Duplicate", Command::DuplicateTab(id)).enabled(is_page),
            Item::new(label, Command::PinTab(id, pin)),
            Item::Line,
            Item::new("Close Tab", Command::CloseTab(Some(id))),
            Item::new("Close Other Tabs", Command::CloseOtherTabs(id)).enabled(has_others),
            Item::new("Reopen Closed Tab", Command::ReopenTab)
                .enabled(!self.shared.closed.borrow().is_empty()),
        ];
        self.show_menu(Menu::new(at, items));
    }

    /// The menu for what is at a place in the page.
    fn open_page_menu(&mut self, at: (f32, f32), context: Context) {
        let Context { link, picture, is_editable, selection } = context;
        let mut items = Vec::new();
        if let Some(link) = link {
            items.extend([
                Item::new("Open Link in New Tab", Command::Open(link.clone(), false)),
                Item::new("Copy Link", Command::CopyText(link.into())),
                Item::Line,
            ]);
        }
        if let Some(picture) = picture.filter(|url| url.scheme() != "data") {
            items.extend([
                Item::new("Open Picture in New Tab", Command::Open(picture.clone(), false)),
                Item::new("Copy Address of Picture", Command::CopyText(picture.into())),
                Item::Line,
            ]);
        }
        if is_editable {
            items.extend([
                Item::new("Cut", Command::Cut).enabled(selection.is_some()),
                Item::new("Copy", Command::Copy).enabled(selection.is_some()),
                Item::new("Paste", Command::Paste),
                Item::Line,
            ]);
        } else if let Some(text) = selection {
            items.extend([Item::new("Copy", Command::CopyText(text)), Item::Line]);
        }
        let state = &self.tabs.active().state;
        items.extend([
            Item::new("Back", Command::Back).enabled(state.can_go(-1)),
            Item::new("Forward", Command::Forward).enabled(state.can_go(1)),
            Item::new("Reload", Command::Reload),
        ]);
        let [left, top, ..] = self.page_rect();
        self.show_menu(Menu::new((left + at.0, top + at.1), items));
    }

    /// The tabs that a page wanted to open on its own.
    fn open_blocked_menu(&mut self) {
        let item =
            |url: &Url| Item::new(&format!("Open {}", without_scheme(url)), Command::Open(url.clone(), true));
        let items = self.tabs.active().blocked.iter().map(item).collect();
        let (x, wide) = header::field(self.pane_width());
        let [left, top, _, height] = self.header.rect;
        self.show_menu(Menu::new((left + x + wide - MENU_WIDTH, top + height - 4.0), items));
    }

    fn show_menu(&mut self, menu: Menu) {
        self.is_stale = true;
        self.menu = Some((menu, Panel::new(self.shared.interface.sibling())));
    }

    /// Where a menu goes, so that all of it is in the window.
    fn menu_rect(&self, menu: &Menu) -> [f32; 4] {
        let (width, height) = (MENU_WIDTH.min(self.size.0 - 8.0), menu.height().min(self.size.1 - 8.0));
        let x = menu.at.0.min(self.size.0 - width - 4.0).max(4.0);
        let y = menu.at.1.min(self.size.1 - height - 4.0).max(4.0);
        [x, y, width, height]
    }

    fn menu_item_at(&mut self, x: f32, y: f32) -> Option<usize> {
        let (_, panel) = self.menu.as_mut()?;
        panel.id_at(x, y)?.strip_prefix("item-")?.parse().ok()
    }

    // Keys.

    /// `text` is what the key types, if anything.
    pub fn key_pressed(&mut self, key: &Key, text: Option<&str>) {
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
        let command = Shortcut::command(key);
        if let Some(command) = command.clone().filter(Command::is_reserved) {
            return self.run(command);
        }
        if self.typing.is_some() {
            return self.key_typed(key, text, command);
        }
        if self.shows_page() {
            return self.send(Order::KeyPressed(self.id, key.clone()));
        }
        self.free_key(key);
    }

    /// A key that no page wanted, or that there is no page for.
    fn free_key(&mut self, key: &Key) {
        if let Some(command) = Shortcut::command(key) {
            return self.run(command);
        }
        if key.key == "Escape" && self.tabs.active().is_loading() {
            return self.run(Command::Stop);
        }
        if !self.shows_page() {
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
    }

    pub fn key_released(&mut self, key: Key) {
        if self.typing.is_none() && self.menu.is_none() && self.shows_page() {
            self.send(Order::KeyReleased(self.id, key));
        }
    }

    fn key_typed(&mut self, key: &Key, text: Option<&str>, command: Option<Command>) {
        let Some(Typing { edit, .. }) = &mut self.typing else { return };
        let Modifiers { shift, control, alt, meta } = key.modifiers;
        let is_mac = cfg!(target_os = "macos");
        // On macOS, Alt goes by words and Cmd to the ends. Elsewhere, Ctrl goes
        // by words.
        let (by_word, to_end) = if is_mac { (alt, meta) } else { (control, false) };
        let step = |left: bool| match (left, by_word, to_end) {
            (true, _, true) => Step::Start,
            (false, _, true) => Step::End,
            (true, true, _) => Step::WordLeft,
            (false, true, _) => Step::WordRight,
            (true, ..) => Step::Left,
            (false, ..) => Step::Right,
        };
        match key.key.as_str() {
            "ArrowLeft" => edit.go(step(true), shift),
            "ArrowRight" => edit.go(step(false), shift),
            "Home" | "ArrowUp" => edit.go(Step::Start, shift),
            "End" | "ArrowDown" => edit.go(Step::End, shift),
            "Backspace" => edit.delete(step(true)),
            "Delete" => edit.delete(step(false)),
            "Enter" => return self.submit_address(),
            "Escape" | "Tab" => {
                self.typing = None;
                self.is_stale = true;
                return;
            }
            // The keys that Emacs had, which macOS has everywhere.
            "a" if is_mac && control => edit.go(Step::Start, shift),
            "e" if is_mac && control => edit.go(Step::End, shift),
            _ => {
                if let Some(command) = command {
                    return self.run(command);
                }
                match text.filter(|text| !meta && (!control || alt) && !text.chars().all(char::is_control)) {
                    Some(text) => edit.insert(text),
                    None => return,
                }
            }
        }
        self.typed();
    }

    // The mouse.

    fn pane_width(&self) -> f32 {
        (self.size.0 - 2.0 * (MARGIN + BORDER)).max(1.0)
    }

    /// Where the page is in the window.
    fn page_rect(&self) -> [f32; 4] {
        let top = self.title_bar.height + BORDER + header::HEIGHT;
        [MARGIN + BORDER, top, self.pane_width(), (self.size.1 - top - BORDER - MARGIN).max(1.0)]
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
        match &mut self.held {
            Some(Held::Tab { from, is_moving, .. }) => {
                *is_moving |= (x - *from).abs() > DRAG;
                if *is_moving {
                    self.drag_tab();
                }
                return;
            }
            Some(Held::Text) => {
                let at = self.offset_at(x);
                if let Some(Typing { edit, .. }) = &mut self.typing {
                    edit.put_caret(at, true);
                }
                return self.typed();
            }
            _ => {}
        }
        let is_over_page = self.is_in_page(x, y) && self.shows_page();
        // A page keeps the mouse for as long as a button is pressed.
        if is_over_page || self.pressed != 0 {
            let (x, y) = self.to_page(x, y);
            self.send(Order::Moved(self.id, x, y, modifiers));
        } else if self.is_over_page {
            self.send(Order::Left(self.id));
        }
        self.is_over_page = is_over_page;
        for panel in [&mut self.strip, &mut self.header, &mut self.screen] {
            let is_over = !is_over_page && panel.contains(x, y);
            panel.point(is_over.then_some((x, y)));
            self.is_stale |= panel.needs_drawing();
        }
    }

    pub fn mouse_left(&mut self) {
        self.mouse = (-1.0, -1.0);
        if std::mem::take(&mut self.is_over_page) {
            self.send(Order::Left(self.id));
        }
        for panel in [&mut self.strip, &mut self.header, &mut self.screen] {
            panel.point(None);
            self.is_stale |= panel.needs_drawing();
        }
    }

    pub fn lost_focus(&mut self) {
        self.is_stale |= self.menu.take().is_some() || self.held.take().is_some();
    }

    pub fn cursor(&mut self) -> MouseCursor {
        let (x, y) = self.mouse;
        if self.menu.is_some() {
            return MouseCursor::Default;
        }
        if self.is_over_page || self.pressed != 0 {
            return self.page_cursor;
        }
        match self.control_at(x, y).as_deref() {
            Some("address") => MouseCursor::Text,
            _ if self.held == Some(Held::Text) => MouseCursor::Text,
            _ => MouseCursor::Default,
        }
    }

    /// 0 is the main button, 1 the middle one and 2 the other.
    pub fn mouse_pressed(&mut self, button: u8, modifiers: Modifiers) {
        let (x, y) = self.mouse;
        self.is_stale = true;
        let count = match self.last_press {
            Some((time, a, b, count))
                if time.elapsed() < DOUBLE_CLICK && (a - x).abs() < 4.0 && (b - y).abs() < 4.0 =>
            {
                count + 1
            }
            _ => 1,
        };
        self.last_press = Some((Instant::now(), x, y, count));
        if let Some((_, panel)) = &self.menu {
            // Pressing anywhere else only closes it.
            if !panel.contains(x, y) {
                self.menu = None;
            }
            return;
        }
        if self.is_in_page(x, y) && self.shows_page() {
            self.typing = None;
            self.pressed |= 1 << button;
            let (x, y) = self.to_page(x, y);
            return self.send(Order::Pressed(self.id, x, y, button, modifiers));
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
                let places = self.places();
                let place = self.tabs.position(id).map_or(0.0, |at| places.tabs[at].0);
                let grip = x - places.left + self.scroll - place;
                self.held = Some(Held::Tab { id, grip, from: x, is_moving: false });
            }
            (0, Some(id), _) if id == "address" => self.press_address(x, count, modifiers.shift),
            (0, Some(id), _) if id == "menu" => self.run(Command::Menu),
            (0, Some(id), _) if id == "blocked" => self.run(Command::ShowBlocked),
            (0, Some(id), _) => self.held = Some(Held::Control(id)),
            (0, None, _) if y < self.title_bar.height => {
                self.typing = None;
                self.effects.push(if count == 2 { Effect::Maximize } else { Effect::Drag });
            }
            (0, ..) => self.typing = None,
            _ => {}
        }
    }

    fn press_address(&mut self, x: f32, count: u32, extends: bool) {
        if self.typing.is_none() {
            // The first click selects all, as most want to type a new one.
            return self.edit_address();
        }
        let at = self.offset_at(x);
        if let Some(Typing { edit, .. }) = &mut self.typing {
            match count {
                1 => edit.put_caret(at, extends),
                2 => edit.select_word(at),
                _ => edit.select_all(),
            }
        }
        self.held = Some(Held::Text);
        self.typed();
    }

    pub fn mouse_released(&mut self, button: u8, modifiers: Modifiers) {
        let (x, y) = self.mouse;
        if self.pressed & (1 << button) != 0 {
            self.pressed &= !(1 << button);
            let (x, y) = self.to_page(x, y);
            return self.send(Order::Released(self.id, x, y, button, modifiers));
        }
        if button != 0 {
            return;
        }
        if let Some(item) = self.menu_item_at(x, y) {
            if let Some(command) = self.menu.as_ref().and_then(|(menu, _)| menu.command(item)) {
                self.run(command);
            }
            return;
        }
        self.is_stale |= self.held.is_some();
        if let Some(Held::Control(id)) = self.held.take()
            && self.control_at(x, y).as_ref() == Some(&id)
        {
            self.control(&id);
        }
    }

    /// Does what a control of the interface is for.
    fn control(&mut self, id: &str) {
        let command = match id {
            "new-tab" => Command::NewTab,
            "back" => Command::Back,
            "forward" => Command::Forward,
            "stop" => Command::Stop,
            "reload" | "retry" => Command::Reload,
            _ => match id.strip_prefix("close-").and_then(|id| id.parse().ok()) {
                Some(id) => Command::CloseTab(Some(id)),
                None => return,
            },
        };
        self.run(command);
    }

    pub fn wheel(&mut self, by: [f32; 2], modifiers: Modifiers) {
        let (x, y) = self.mouse;
        if self.menu.is_some() {
            return;
        }
        if self.strip.contains(x, y) {
            let places = self.places();
            let by = if by[0].abs() > by[1].abs() { by[0] } else { by[1] };
            self.scroll = (self.scroll + by).clamp(0.0, (places.width - places.room).max(0.0));
            self.is_stale = true;
        } else if self.is_in_page(x, y) {
            if self.shows_page() {
                let (x, y) = self.to_page(x, y);
                self.send(Order::Wheel(self.id, x, y, by, modifiers));
            } else {
                self.screen.scroll_by(by[1]);
                self.is_stale = true;
            }
        }
    }

    // Tabs in the strip.

    fn places(&self) -> strip::Places {
        strip::Places::new(&self.tabs, self.size.0, self.title_bar)
    }

    /// Where the tab that is dragged is.
    fn dragged(&self) -> Option<(TabId, f32)> {
        let Some(Held::Tab { id, grip, is_moving: true, .. }) = &self.held else { return None };
        let places = self.places();
        let (_, width) = places.tabs[self.tabs.position(*id)?];
        let x = self.mouse.0 - places.left + self.scroll - grip;
        Some((*id, x.clamp(self.scroll, (self.scroll + places.room.min(places.width) - width).max(0.0))))
    }

    fn drag_tab(&mut self) {
        self.is_stale = true;
        let Some((id, x)) = self.dragged() else { return };
        let places = self.places();
        let Some(at) = self.tabs.position(id) else { return };
        // It takes the place of a neighbor once it covers half of it.
        let width = places.tabs[at].1;
        let is_over = |to: usize| {
            let (left, wide) = places.tabs[to];
            if to < at { x < left + wide / 2.0 } else { x + width > left + wide / 2.0 }
        };
        let left = (0..at).find(|to| is_over(*to));
        let right = (at + 1..places.tabs.len()).rev().find(|to| is_over(*to));
        if let Some(to) = left.or(right) {
            self.tabs.move_to(id, to);
        }
    }

    // Drawing.

    pub fn resize(&mut self, width: f32, height: f32, scale: f32, title_bar: TitleBar) {
        (self.size, self.scale, self.title_bar) = ((width, height), scale, title_bar);
        self.menu = None;
        self.is_stale = true;
        self.send(Order::Area(self.id, self.area()));
        self.typed();
    }

    fn area(&self) -> Area {
        let [_, _, width, height] = self.page_rect();
        Area { width, height, scale: self.scale }
    }

    pub fn needs_drawing(&self) -> bool {
        self.is_stale
    }

    /// When the window has to be drawn again even if nothing happens.
    pub fn next_frame(&self) -> Option<Duration> {
        if self.shows_page() && self.tabs.active().is_loading() {
            return Some(Duration::from_millis(16));
        }
        (!self.reduces_motion && self.tabs.iter().any(Tab::is_loading)).then_some(Duration::from_millis(80))
    }

    pub fn go_on(&mut self) {
        self.is_stale = true;
    }

    /// Waits a moment for the page to be drawn at its new size, or for that of
    /// another tab, so that the window does not flicker.
    fn await_frame(&mut self) {
        let (tab, area) = (self.tabs.active().id, self.area());
        let fits = |frame: &Frame| frame.tab == tab && frame.area == area;
        if !self.shows_page() || self.frame.as_ref().is_some_and(fits) {
            return;
        }
        let end = Instant::now() + PATIENCE;
        while let Some(news) = self.shared.pages.wait(end.saturating_duration_since(Instant::now())) {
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

    /// Draws the window as tightly packed RGBA.
    pub fn draw(&mut self, pixels: &mut [u8], width: u32, height: u32) {
        self.return_spent();
        self.await_frame();
        self.is_stale = false;
        let scale = self.scale;
        let mut canvas = Canvas { pixels, width: width as usize, height: height as usize };
        let top = self.title_bar.height;
        let pane = [MARGIN, top, self.size.0 - 2.0 * MARGIN, self.size.1 - top - MARGIN].map(|n| n * scale);
        let shadow = |canvas: &mut Canvas, theme: Theme, rows| {
            canvas.shadow(pane, RADIUS * scale, 7.0 * scale, theme.shadow(), rows);
        };
        let basis = ([width, height], scale.to_bits(), self.title_bar, self.theme);
        if self.based_on != Some(basis) {
            self.based_on = Some(basis);
            self.base.resize(canvas.pixels.len(), 0);
            let mut base = Canvas { pixels: &mut self.base, ..canvas };
            let [red, green, blue] = self.theme.chrome();
            base.pixels.as_chunks_mut::<4>().0.fill([red, green, blue, 255]);
            shadow(&mut base, self.theme, 0..height as usize);
            base.frame(pane, RADIUS * scale, BORDER * scale, self.theme.border(), self.theme.pane());
            canvas = Canvas { pixels: canvas.pixels, ..base };
        }
        canvas.pixels.copy_from_slice(&self.base);

        self.draw_strip(&mut canvas);
        shadow(&mut canvas, self.theme, 0..(top * scale) as usize);
        self.draw_header(&mut canvas);
        self.draw_page(&mut canvas);
        if let Some((menu, mut panel)) = self.menu.take() {
            let rect = self.menu_rect(&menu);
            panel.set(menu.html(self.theme), rect, scale);
            let around = [rect[0] - 1.0, rect[1] - 1.0, rect[2] + 2.0, rect[3] + 2.0].map(|n| n * scale);
            let strength = if self.theme.is_dark() { 0.45 } else { 0.16 };
            canvas.shadow(around, 11.0 * scale, 18.0 * scale, strength, 0..height as usize);
            canvas.frame(around, 11.0 * scale, scale, self.theme.border(), self.theme.pane());
            panel.draw(&mut canvas, Corners::all(10.0 * scale));
            self.menu = Some((menu, panel));
        }
    }

    fn draw_strip(&mut self, canvas: &mut Canvas) {
        let places = self.places();
        let dragged = self.dragged();
        if dragged.is_none() && !self.strip.contains(self.mouse.0, self.mouse.1) {
            let active = self.tabs.position(self.tabs.active().id).unwrap_or(0);
            self.scroll = places.reveal(active, self.scroll);
        }
        let turning = self.tabs.iter().filter(|_| !self.reduces_motion);
        let loading = turning.filter_map(|tab| tab.loading_since).min();
        let look = strip::Look {
            theme: self.theme,
            tabs: &self.tabs,
            places: &places,
            width: self.size.0,
            bar: self.title_bar,
            scroll: self.scroll,
            dragged,
            down: self.down(),
            turn: loading.map_or(0, |since| (since.elapsed().as_millis() / 80 * 30 % 360) as u32),
            is_private: self.is_private,
        };
        let html = strip::html(&look);
        self.strip.set(html, [0.0, 0.0, self.size.0, self.title_bar.height], self.scale);
        self.strip.draw(canvas, Corners::default());
    }

    fn down(&self) -> Option<&str> {
        match &self.held {
            Some(Held::Control(id)) => Some(id),
            _ => self.menu.as_ref().map(|_| "menu"),
        }
    }

    fn draw_header(&mut self, canvas: &mut Canvas) {
        let width = self.pane_width();
        let typing = self.typing.as_ref().map(|Typing { edit, scroll }| header::Typing {
            edit,
            scroll: *scroll,
            caret: self.shared.text_width(&edit.text()[..edit.caret()]),
        });
        let look =
            header::Look { theme: self.theme, tab: self.tabs.active(), width, typing, down: self.down() };
        let html = header::html(&look);
        let top = self.title_bar.height + BORDER;
        self.header.set(html, [MARGIN + BORDER, top, width, header::HEIGHT], self.scale);
        self.header.draw(canvas, Corners { top: (RADIUS - BORDER) * self.scale, bottom: 0.0 });
    }

    /// What is shown in place of the page, if it is not seen.
    fn screen_html(&self) -> Option<String> {
        let tab = self.tabs.active();
        let is_down = self.down() == Some("retry");
        if let Some(screen) = &tab.screen {
            Some(screen.html(self.theme, self.is_private))
        } else if tab.is_broken {
            Some(screens::broken(self.theme, is_down))
        } else if let Some(failure) = &tab.state.failure {
            Some(screens::failure(self.theme, failure, is_down))
        } else if !tab.is_loaded {
            Some(screens::suspect(self.theme, is_down))
        } else {
            None
        }
    }

    fn draw_page(&mut self, canvas: &mut Canvas) {
        let rect = self.page_rect();
        let scale = self.scale;
        let corners = Corners { top: 0.0, bottom: (RADIUS - BORDER) * scale };
        if let Some(html) = self.screen_html() {
            self.screen.set(html, rect, scale);
            self.screen.draw(canvas, corners);
        } else if let Some(frame) = &self.frame
            && frame.tab == self.tabs.active().id
        {
            // One from before the window was resized may be too large.
            let (size, part) = (frame.area.pixels(), self.area().pixels());
            canvas.put(&frame.pixels, size, [rect[0] * scale, rect[1] * scale], part, corners);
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

/// An address as it is shown. That it is secure goes without saying.
fn without_scheme(url: &Url) -> String {
    let text = url.as_str();
    let text = text.strip_prefix("https://").unwrap_or(text);
    text.strip_suffix('/').filter(|rest| !rest.contains('/')).unwrap_or(text).to_owned()
}

fn status(theme: Theme, text: &str) -> String {
    const STYLE: &str = "body{background:var(--pane);color:var(--soft)} .cut{padding:4px 10px}";
    format!("{}<div class=cut>{}</div>", theme.head(STYLE), escape(text))
}

#[cfg(test)]
mod tests;
