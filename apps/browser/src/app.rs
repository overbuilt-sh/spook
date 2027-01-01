//! The event loop, and the system's windows.

mod dragging;

use crate::accessible::{self, Ask, Link, SurfaceId, Tell};
use crate::browser::{Browser, Effect, Exit, Grip, Shared};
use crate::commands::Command;
use crate::downloads::Status;
use crate::files::Dropped;
use crate::frames::{Frames, Next};
use crate::instance::HandOver;
use crate::output::{Output, Outputs};
use crate::pages::{LINE, News, Order, PasteRequest, SpaceId, TabId, Whose};
use crate::platform::{self, Request, title_bar};
use crate::playing::Playing;
use crate::printing;
use crate::session::{Place, SavedWindow};
use crate::settings::Appearance;
use crate::spaces::Space;
use crate::tabs::Tab;
use crate::ui::Theme;
use crate::{files, keys, settings, tabs};
use dragging::Drag;
use rfd::{AsyncFileDialog, FileHandle};
use spook_engine::{
    ChosenFile, Clip, ClipItem, FileRequest, Modifiers, MouseCursor, NoticeOrder, Noticed, parse_address,
};
use std::error::Error;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy, OwnedDisplayHandle};
use winit::keyboard::ModifiersState;
use winit::window::{self, CursorIcon, Fullscreen, WindowId};

/// How often to look where the user holds files, which nothing else tells.
const LOOK: Duration = Duration::from_millis(50);
/// What changed about the tabs is written at most this often.
const SAVE_INTERVAL: Duration = Duration::from_secs(2);
/// Who runs for this long did not crash because of the tabs that were restored.
const SETTLED: Duration = Duration::from_secs(60);

/// What wakes the event loop.
#[derive(Clone, Debug)]
pub enum Wake {
    /// Pages have news. This only ends the wait, as [`App::has_news`] says so
    /// too, and systems draw nothing before the last message.
    News,
    Request(Request),
    HandOver(HandOver),
    /// The user chose a file for something.
    Chosen(Purpose, PathBuf),
    /// The same for a page, which gets what is in them.
    Files(TabId, Result<Vec<ChosenFile>, String>),
    /// What is in files that the user dropped on a page.
    Dropped(TabId, Dropped, Result<Vec<ChosenFile>, String>),
    /// A screen reader wants something.
    Ask(Ask),
    /// A style sheet of the interface was changed.
    #[cfg(feature = "live-styles")]
    Restyled,
}

/// What a file is for.
#[derive(Clone, Debug)]
pub enum Purpose {
    ImportBookmarks,
    ImportHistory,
    /// This is what goes into it.
    Write(Vec<u8>),
    /// Where downloads go.
    Directory,
}

pub struct App {
    outputs: Outputs,
    proxy: EventLoopProxy<Wake>,
    shared: Rc<Shared>,
    has_news: Arc<AtomicBool>,
    windows: Vec<Window>,
    /// X11 serves the selection from its owner until another program takes it.
    /// Keep the owner even when the window that copied the text closes.
    clipboard_owner: Option<arboard::Clipboard>,
    /// Addresses to open once there is a window.
    waiting: Vec<String>,
    modifiers: ModifiersState,
    started: Instant,
    crashes: u64,
    /// What was written last, and when.
    saved_settings: String,
    save_at: Option<Instant>,
    /// The way to screen readers, and whether there are any.
    link: Link,
    is_heard: bool,
    /// The tab that is dragged out of its window.
    drag: Option<Drag>,
    playing: Playing,
    pub error: Option<Box<dyn Error>>,
}

/// What a new window shows.
enum Start {
    /// Tabs that were put aside, or an empty one.
    Usual,
    Saved(SavedWindow),
    /// A tab of another window, which has this place.
    Tab(Box<Tab>, Place),
}

struct Window {
    window: Arc<window::Window>,
    output: Output,
    browser: Browser,
    cursor: Option<MouseCursor>,
    title: String,
    frames: Frames,
    /// When to draw again even if nothing happens.
    next_frame: Option<Instant>,
    /// Where it was before it filled the screen.
    place: Place,
    is_focused: bool,
    page_fullscreen: Option<PageFullscreen>,
    pointer_lock: Option<TabId>,
    gamepads: Option<Box<crate::gamepads::Devices>>,
    /// When it had the focus last.
    seen: Instant,
    /// The input method has no text any more, unless its final text comes next.
    gives_up: bool,
    /// Files that were just dropped, of which the system tells one after the other.
    dropped: Vec<PathBuf>,
    /// The same for those that the user still holds over it.
    hovering: Vec<PathBuf>,
    /// When to look next where those are.
    look_at: Option<Instant>,
    /// What screen readers know of it.
    told: Option<accessible::Window>,
}

/// A page that fills the screen along with its window.
struct PageFullscreen {
    tab: TabId,
    /// Whether the user had the window in full screen before.
    was_full: bool,
    /// Whether the window got there. Systems take a while.
    is_full: bool,
}

impl PageFullscreen {
    /// Whether the window is out of full screen again, as the user can take it
    /// out in ways that no page and no key of ours has a part in.
    fn is_over(&mut self, is_full: bool) -> bool {
        self.is_full |= is_full;
        self.is_full && !is_full
    }
}

impl App {
    pub fn new(
        display: OwnedDisplayHandle,
        proxy: EventLoopProxy<Wake>,
        shared: Rc<Shared>,
        has_news: Arc<AtomicBool>,
        waiting: Vec<String>,
    ) -> Result<Self, Box<dyn Error>> {
        let saved_settings = shared.settings_text();
        let asks = proxy.clone();
        // This only fails once the event loop is gone.
        let link = Link::new(move |ask| _ = asks.send_event(Wake::Ask(ask)));
        Ok(Self {
            outputs: Outputs::new(display)?,
            proxy,
            shared,
            has_news,
            windows: Vec::new(),
            clipboard_owner: None,
            waiting,
            modifiers: ModifiersState::empty(),
            started: Instant::now(),
            crashes: 0,
            saved_settings,
            save_at: None,
            link,
            is_heard: false,
            drag: None,
            playing: Playing::default(),
            error: None,
        })
    }

    /// Opens what was open the last time.
    fn restore(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
        let (is_running, crashes) = self.shared.ended;
        self.crashes = if is_running { crashes + 1 } else { 0 };
        let current = self.shared.current();
        // Those of the space that was used last come last, to be in front.
        let mut spaces = self.shared.spaces();
        spaces.sort_by_key(|space| space.id == current);
        for space in spaces {
            let all = space.resting.take();
            let (resting, open): (Vec<_>, Vec<_>) = all.into_iter().partition(|window| window.is_resting);
            space.resting.replace(resting);
            for saved in open {
                self.open(event_loop, space.id, false, Start::Saved(saved))?;
            }
        }
        if self.windows.is_empty() {
            self.open(event_loop, current, false, Start::Usual)?;
        }
        self.open_waiting(self.windows.len() - 1);
        Ok(())
    }

    fn open(
        &mut self,
        event_loop: &ActiveEventLoop,
        space: SpaceId,
        is_private: bool,
        start: Start,
    ) -> Result<(), Box<dyn Error>> {
        let space = self.shared.space(space);
        // Whoever closed the last window wants to find it again.
        let start = match start {
            Start::Usual if !is_private => space.take_resting().map_or(Start::Usual, Start::Saved),
            start => start,
        };
        let mut attributes = title_bar::attributes(window::Window::default_attributes())
            .with_title("Spook")
            .with_min_inner_size(LogicalSize::new(420.0, 320.0))
            .with_inner_size(LogicalSize::new(1180.0, 800.0));
        let place = match &start {
            Start::Usual => None,
            Start::Saved(saved) => saved.place,
            // The mouse is still pressed in the other window, which goes on.
            Start::Tab(_, place) => {
                attributes = attributes.with_active(false);
                Some(*place)
            }
        };
        if let Some(Place { position, size }) = place {
            attributes = attributes.with_inner_size(LogicalSize::new(size.0.max(420.0), size.1.max(320.0)));
            if let Some((x, y)) = position.filter(|position| is_on_screen(event_loop, *position)) {
                attributes = attributes.with_position(LogicalPosition::new(x, y));
            }
        }
        let window = Arc::new(event_loop.create_window(attributes)?);
        title_bar::install(&window);
        window.set_ime_allowed(true);
        let mut browser = Browser::new(self.shared.clone(), space, is_private);
        // The system only tells when this changes, which it never does for
        // windows that open behind others.
        browser.set_focused(window.has_focus());
        window.set_theme(chosen_theme(&self.shared));
        browser.set_system_theme(theme(window.theme()));
        browser.set_needs(platform::needs());
        match start {
            Start::Tab(tab, _) => browser.have_only(*tab),
            Start::Saved(SavedWindow { tabs, active, .. }) => {
                let ids: Vec<_> = tabs.into_iter().map(|tab| browser.restore(tab, None)).collect();
                if let Some(id) = ids.get(active).copied() {
                    if self.crashes > 1
                        && let Some(tab) = browser.tabs.get_mut(id)
                    {
                        tab.is_suspect = true;
                    }
                    browser.select(id);
                }
            }
            Start::Usual => browser.new_tab(),
        }
        let output = self.outputs.open(&window, &self.shared.settings.borrow())?;
        let mut window = Window {
            window,
            output,
            browser,
            cursor: None,
            title: String::new(),
            frames: Frames::new(Arc::default()),
            next_frame: None,
            place: Place::default(),
            is_focused: true,
            page_fullscreen: None,
            pointer_lock: None,
            gamepads: None,
            seen: Instant::now(),
            gives_up: false,
            dropped: Vec::new(),
            hovering: Vec::new(),
            look_at: None,
            told: None,
        };
        window.resize();
        self.link.attach(window.browser.id, &window.window);
        self.windows.iter_mut().for_each(|window| window.is_focused = false);
        self.windows.push(window);
        Ok(())
    }

    /// The window that has the focus, or had it last.
    fn front(&mut self) -> Option<usize> {
        let focused = self.windows.iter().position(|window| window.is_focused);
        focused.or_else(|| self.windows.len().checked_sub(1))
    }

    /// Opens addresses from outside, and saves that they are open.
    fn take_addresses(&mut self, addresses: Vec<String>, event_loop: &ActiveEventLoop) {
        self.waiting.extend(addresses);
        let kinds = |window: &Window| (window.is_focused, window.browser.is_private);
        let mut index = for_links(self.windows.iter().map(kinds));
        if index.is_none() && !self.windows.is_empty() {
            match self.open(event_loop, self.shared.current(), false, Start::Usual) {
                Ok(()) => index = Some(self.windows.len() - 1),
                Err(error) => eprintln!("could not open a window: {error}"),
            }
        }
        if let Some(index) = index {
            self.open_waiting(index);
            self.act(index, event_loop);
            self.save(true);
        }
    }

    fn open_waiting(&mut self, front: usize) {
        for address in std::mem::take(&mut self.waiting) {
            let Some(url) = parse_address(&address) else {
                self.windows[front].browser.say(format!("“{address}” is not an address or a file"));
                continue;
            };
            let Window { browser, window, .. } = &mut self.windows[front];
            // An empty tab is there to be used.
            if browser.tabs.active().screen.is_some() && browser.tabs.active().state.visits.is_empty() {
                browser.navigate(url);
            } else {
                browser.open(url, None, true);
            }
            window.focus_window();
        }
        self.settle(front);
    }

    /// Does what a window wants after something happened in it.
    fn settle(&mut self, index: usize) {
        let Some(window) = self.windows.get_mut(index) else { return };
        window.refresh();
        self.save_at.get_or_insert_with(|| Instant::now() + SAVE_INTERVAL);
    }

    /// Returns whether the browser goes on.
    fn act(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        let effects = std::mem::take(&mut self.windows[index].browser.effects);
        for effect in effects {
            let Some(Window { window, browser, .. }) = self.windows.get_mut(index) else { return };
            match effect {
                Effect::Quit => return self.quit(event_loop),
                Effect::Close => return self.close(index, event_loop),
                Effect::NewWindow { is_private } => {
                    let space = browser.space.id;
                    if let Err(error) = self.open(event_loop, space, is_private, Start::Usual) {
                        eprintln!("could not open a window: {error}");
                    }
                }
                Effect::SpacesMenu => {
                    let count = |space: &Rc<Space>| {
                        let tabs = self.windows.iter().map(|window| window.browser.tabs_in(space.id)).sum();
                        (space.id, tabs)
                    };
                    let counts = self.shared.spaces().iter().map(count).collect();
                    self.windows[index].browser.open_spaces_menu(&counts);
                }
                Effect::DeleteSpace(id) => self.delete_space(id),
                Effect::PullTab(grip) => self.pull(index, grip, event_loop),
                Effect::PartTab(tab) => self.part_from_menu(index, Grip { tab, at: (0.0, 0.0) }, event_loop),
                Effect::MergeWindows => return self.merge(index, event_loop),
                Effect::Minimize => window.set_minimized(true),
                Effect::FullScreen => {
                    let is_full = window.fullscreen().is_some();
                    window.set_fullscreen((!is_full).then_some(Fullscreen::Borderless(None)));
                }
                Effect::Copy(clip) => match copy(clip) {
                    Ok(owner) => self.clipboard_owner = Some(owner),
                    Err(error) => eprintln!("could not copy: {error}"),
                },
                Effect::CopyItem(item) => {
                    if !platform::put_clip_item(&item) {
                        eprintln!("could not copy all of a picture and its text");
                    }
                }
                Effect::CaretAt([x, y, width, height]) => {
                    window.set_ime_cursor_area(LogicalPosition::new(x, y), LogicalSize::new(width, height));
                }
                Effect::StopComposing => {
                    window.set_ime_allowed(false);
                    window.set_ime_allowed(true);
                }
                Effect::Paste => match clipboard() {
                    Ok(clip) => browser.paste(clip),
                    // There may be something else in it.
                    Err(arboard::Error::ContentNotAvailable) => {}
                    Err(error) => eprintln!("could not paste: {error}"),
                },
                Effect::GiveClipboard(tab) => {
                    let text = arboard::Clipboard::new().and_then(|mut c| c.get_text());
                    // Anything else in it is no text.
                    browser.give_clipboard(tab, Some(text.unwrap_or_default()));
                }
                Effect::GiveClipItem(tab) => browser.give_clip_item(tab, &platform::clip_item()),
                Effect::Drag => {
                    if let Err(error) = window.drag_window() {
                        eprintln!("could not move the window: {error}");
                    }
                }
                Effect::Maximize => window.set_maximized(!window.is_maximized()),
                Effect::SettingsChanged => {
                    let chosen = chosen_theme(&self.shared);
                    for Window { window, browser, .. } in &mut self.windows {
                        // This also changes what belongs to the system.
                        window.set_theme(chosen);
                        if chosen.is_none() {
                            browser.set_system_theme(theme(window.theme()));
                        }
                        browser.settings_changed();
                    }
                }
                Effect::ImportBookmarks => {
                    let dialog = AsyncFileDialog::new()
                        .set_parent(&**window)
                        .add_filter("Bookmarks", &["html", "htm"]);
                    self.choose(Purpose::ImportBookmarks, dialog.pick_file());
                }
                Effect::ImportHistory => {
                    // Some of these files have no ending.
                    let dialog = AsyncFileDialog::new().set_parent(&**window);
                    self.choose(Purpose::ImportHistory, dialog.pick_file());
                }
                Effect::ChooseFiles(tab, request) => {
                    let dialog = AsyncFileDialog::new().set_parent(&**window);
                    self.choose_files(tab, &request, dialog);
                }
                Effect::ChooseDirectory => {
                    let dialog = AsyncFileDialog::new().set_parent(&**window);
                    self.choose(Purpose::Directory, dialog.pick_folder());
                }
                Effect::ReadDropped(tab, dropped) => self.read_dropped(tab, dropped),
                Effect::OpenFiles(paths) => {
                    self.waiting.extend(paths.iter().map(|path| path.to_string_lossy().into_owned()));
                    self.open_waiting(index);
                }
                Effect::OpenFile(path) => {
                    if let Err(error) = platform::open(&path) {
                        browser.say(format!("This could not be opened: {error}"));
                    }
                }
                Effect::ShowFile(path) => {
                    if let Err(error) = platform::reveal(&path) {
                        browser.say(format!("This could not be shown: {error}"));
                    }
                }
                Effect::ExportBookmarks(html) => {
                    let dialog = AsyncFileDialog::new().set_parent(&**window).set_file_name("Bookmarks.html");
                    self.choose(Purpose::Write(html.into_bytes()), dialog.save_file());
                }
                Effect::Locate => {
                    std::mem::take(&mut browser.seekers).into_iter().for_each(platform::locate);
                }
                Effect::Notice(tab, site, NoticeOrder::Show(notice)) => {
                    platform::show_notice(tab, site, notice);
                }
                Effect::Notice(tab, _, NoticeOrder::Close(id)) => platform::close_notice(tab, id),
                Effect::Plays(tab, now) => {
                    self.playing.set(tab, now.map(|now| *now));
                    platform::show_playing(self.playing.now());
                }
                Effect::Paper(purpose, file, name) => {
                    if purpose == printing::Purpose::Print && platform::CAN_PRINT {
                        if !platform::print(window, &file) {
                            browser.say("The page could not be printed".to_owned());
                        }
                        continue;
                    }
                    let dialog = AsyncFileDialog::new()
                        .set_parent(&**window)
                        .add_filter("PDF", &["pdf"])
                        .set_file_name(name);
                    self.choose(Purpose::Write(file), dialog.save_file());
                }
            }
        }
        self.settle(index);
    }

    /// Waits for the user to choose a file, while everything else goes on.
    fn choose(&self, purpose: Purpose, file: impl Future<Output = Option<FileHandle>> + Send + 'static) {
        let proxy = self.proxy.clone();
        let wait = move || {
            if let Some(file) = platform::block_on(file) {
                // This only fails once the event loop is gone.
                let _ = proxy.send_event(Wake::Chosen(purpose, file.path().to_owned()));
            }
        };
        if let Err(error) = std::thread::Builder::new().name("choose".into()).spawn(wait) {
            eprintln!("could not ask for a file: {error}");
        }
    }

    fn choose_files(&self, tab: TabId, request: &FileRequest, dialog: AsyncFileDialog) {
        let endings = files::endings(&request.accept);
        let endings: Vec<&str> = endings.iter().map(String::as_str).collect();
        let dialog = if endings.is_empty() { dialog } else { dialog.add_filter("Files", &endings) };
        let (proxy, is_multiple) = (self.proxy.clone(), request.is_multiple);
        type Chosen = std::pin::Pin<Box<dyn Future<Output = Option<Vec<FileHandle>>> + Send>>;
        let chosen: Chosen = if is_multiple {
            Box::pin(dialog.pick_files())
        } else {
            let file = dialog.pick_file();
            Box::pin(async { file.await.map(|file| vec![file]) })
        };
        let wait = move || {
            // Pages also hear that nothing was chosen.
            let list = platform::block_on(chosen).unwrap_or_default();
            let paths: Vec<PathBuf> = list.iter().map(|file| file.path().to_owned()).collect();
            // This only fails once the event loop is gone.
            let _ = proxy.send_event(Wake::Files(tab, files::read(&paths)));
        };
        if let Err(error) = std::thread::Builder::new().name("choose".into()).spawn(wait) {
            eprintln!("could not ask for files: {error}");
        }
    }

    fn read_dropped(&self, tab: TabId, dropped: Dropped) {
        let proxy = self.proxy.clone();
        let read = move || {
            let files = files::read(&dropped.paths);
            // This only fails once the event loop is gone.
            let _ = proxy.send_event(Wake::Dropped(tab, dropped, files));
        };
        if let Err(error) = std::thread::Builder::new().name("drop".into()).spawn(read) {
            eprintln!("could not read files: {error}");
        }
    }

    fn delete_space(&mut self, id: SpaceId) {
        let spaces = self.shared.spaces();
        let at = spaces.iter().position(|space| space.id == id).unwrap_or(0);
        // The one before it, or the one after the first.
        let Some(next) = spaces.get(if at == 0 { 1 } else { at - 1 }) else { return };
        self.windows.iter_mut().for_each(|window| window.browser.leave(id, next.id));
        let result = self.shared.delete_space(id);
        self.windows.iter_mut().for_each(|window| window.browser.settings_changed());
        if let Err(error) = result
            && let Some(front) = self.front()
        {
            self.windows[front].browser.say(format!("The space could not be deleted: {error}"));
        }
        self.save(true);
    }

    /// Ends the browser, unless a page or a download is in the way and the user
    /// wants to go on then. Windows are asked one after the other.
    fn quit(&mut self, event_loop: &ActiveEventLoop) {
        let may_quit = self.shared.may_quit.borrow().clone();
        if let Some(index) = self.windows.iter().position(|window| !may_quit.contains(&window.browser.id)) {
            self.windows[index].browser.close_all(Exit::Quit);
            return self.act(index, event_loop);
        }
        if self.shared.downloads.borrow().running() > 0
            && !self.shared.may_lose_downloads.get()
            && let Some(front) = self.front()
        {
            let Window { browser, window, .. } = &mut self.windows[front];
            browser.warn_of_downloads();
            window.focus_window();
            return self.settle(front);
        }
        event_loop.exit();
    }

    fn chosen(&mut self, purpose: Purpose, path: &Path) {
        let Some(front) = self.front() else { return };
        let browser = &mut self.windows[front].browser;
        let result = match purpose {
            Purpose::ImportBookmarks => {
                std::fs::read(path).map(|bytes| browser.import_bookmarks(&String::from_utf8_lossy(&bytes)))
            }
            Purpose::ImportHistory => std::fs::read(path).map(|bytes| browser.import_history(&bytes)),
            Purpose::Directory => {
                browser.set_directory(path.to_owned());
                Ok(())
            }
            Purpose::Write(bytes) => std::fs::write(path, bytes),
        };
        if let Err(error) = result {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            browser.say(format!("“{name}” did not work: {error}"));
        }
        self.settle(front);
    }

    fn close(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        let mut window = self.windows.remove(index);
        let whose = window.browser.whose();
        if whose != Whose::Private && self.windows.iter().all(|other| other.browser.whose() != whose) {
            let saved = SavedWindow { is_resting: true, ..window.saved() };
            window.browser.space.resting.borrow_mut().push(saved);
            // They are not closed, so there is nothing to open again.
            window.browser.is_resting = true;
        }
        window.browser.notices().for_each(|(tab, id)| platform::close_notice(tab, id));
        window.browser.players().for_each(|tab| self.playing.set(tab, None));
        platform::show_playing(self.playing.now());
        if let Some(told) = window.told.take() {
            self.link.tell(Tell::WindowClosed(told.id));
            self.close_surfaces(&told, None);
        }
        window.browser.close();
        // Another window may show a space that this one had tabs of.
        self.windows.iter_mut().for_each(|window| _ = window.browser.adopt());
        if self.windows.iter().all(|window| !window.browser.is_private) {
            self.shared.forget_private();
        }
        if self.windows.is_empty() {
            event_loop.exit();
        } else {
            self.save_at.get_or_insert_with(Instant::now);
        }
    }

    // Screen readers.

    fn asked(&mut self, ask: Ask, event_loop: &ActiveEventLoop) {
        match ask {
            Ask::Listen(is_heard) => {
                self.is_heard = is_heard;
                self.shared.pages.send(Order::Listen(is_heard));
                for window in &mut self.windows {
                    window.told = None;
                    window.browser.forget_accessible();
                    window.browser.go_on();
                }
            }
            Ask::Do(surface, id, act) => {
                let is_there = |window: &mut Window| window.browser.assist(surface, id, &act);
                if let Some(index) = self.windows.iter_mut().position(is_there) {
                    self.act(index, event_loop);
                }
            }
        }
    }

    /// Tells screen readers what changed about a window.
    fn tell_readers(&mut self, index: usize) {
        let window = &mut self.windows[index];
        let Some((mut now, updates)) = window.browser.accessible() else { return };
        let scale = window.window.scale_factor();
        let corner = window.window.inner_position().ok().map(|at| at.to_logical::<f32>(scale));
        now.corner = corner.map_or([0.0; 2], |at| [at.x, at.y]);
        now.title.clone_from(&window.title);
        now.has_focus = window.is_focused;
        if window.told.as_ref() != Some(&now) || !updates.is_empty() {
            let told = window.told.replace(now.clone());
            self.link.tell(Tell::Window(now.clone(), updates));
            if let Some(told) = told {
                self.close_surfaces(&told, Some(&now));
            }
        }
    }

    /// Lets go of what a window does not show any more.
    fn close_surfaces(&self, before: &accessible::Window, now: Option<&accessible::Window>) {
        let is_shown = |surface: SurfaceId| {
            now.is_some_and(|now| now.surfaces.iter().any(|place| place.surface == surface))
        };
        let gone = before.surfaces.iter().map(|place| place.surface).filter(|surface| !is_shown(*surface));
        gone.for_each(|surface| self.link.tell(Tell::SurfaceClosed(surface)));
    }

    // Saving.

    fn save(&mut self, is_running: bool) {
        self.save_at = None;
        let crashes = if self.started.elapsed() < SETTLED { self.crashes } else { 0 };
        let store = self.shared.store.borrow();
        let ghost = self.ghost();
        for space in self.shared.spaces() {
            let own = |window: &&Window| {
                window.browser.whose() == Whose::Space(space.id) && Some(window.window.id()) != ghost
            };
            let shown = self.windows.iter().filter(own).map(Window::saved);
            let away = self.windows.iter().filter_map(|window| window.browser.away_in(space.id));
            let windows = shown.chain(away).collect();
            space.save(&store, windows, is_running.then_some(crashes));
            space.write_downloads(&store, &mut self.shared.downloads.borrow_mut());
        }
        if let Some(front) =
            self.windows.iter().find(|window| window.is_focused && !window.browser.is_private)
        {
            self.shared.note_current(front.browser.space.id);
        }
        let settings = self.shared.settings_text();
        if settings != self.saved_settings {
            store.write(settings::FILE, settings.clone());
            self.saved_settings = settings;
        }
    }

    fn take_news(&mut self) -> Option<PasteRequest> {
        self.take_downloads();
        let mut paste = None;
        while let Some(news) = self.shared.next_news() {
            if let News::PasteRequested(request) = news {
                paste = Some(request);
                continue;
            }
            if let News::Accessible(tab, updates) = news {
                self.link.tell(Tell::Updates(tab, updates));
                continue;
            }
            let mut news = self.shared.receive(news);
            for window in &mut self.windows {
                news = news.and_then(|news| window.browser.receive(news));
            }
            // Its window was closed in the meantime.
            if let Some(News::Opened { tab, .. }) = news {
                self.shared.pages.send(Order::Close(tab));
            }
        }
        paste
    }

    /// Tells the user which files are there now.
    fn take_downloads(&mut self) {
        let mut downloads = self.shared.downloads.borrow_mut();
        for item in downloads.ended() {
            self.save_at.get_or_insert_with(|| Instant::now() + SAVE_INTERVAL);
            let text = match item.status() {
                Status::Done(path) => {
                    format!("“{}” is downloaded", path.file_name().unwrap_or_default().to_string_lossy())
                }
                Status::Failed(error) => format!("“{}” failed: {error}", item.name),
                _ => continue,
            };
            let is_its = |window: &&mut Window| window.browser.whose() == item.whose;
            // The one in front, or any other of its kind.
            let mut windows: Vec<_> = self.windows.iter_mut().filter(is_its).collect();
            windows.sort_by_key(|window| !window.is_focused);
            if let Some(window) = windows.first_mut() {
                window.browser.say(text);
            }
        }
    }

    fn window(&self, id: WindowId) -> Option<usize> {
        self.windows.iter().position(|window| window.window.id() == id)
    }

    fn held_modifiers(&self) -> Modifiers {
        Modifiers {
            shift: self.modifiers.shift_key(),
            control: self.modifiers.control_key(),
            alt: self.modifiers.alt_key(),
            meta: self.modifiers.super_key(),
        }
    }
}

/// The window for links from other applications, of which each may have the focus
/// and be private: the one in front, or the last one. Never a private one, as the
/// link can tell its site who the user is.
fn for_links(windows: impl Iterator<Item = (bool, bool)>) -> Option<usize> {
    let usual: Vec<_> = windows.enumerate().filter(|(_, (_, is_private))| !is_private).collect();
    let focused = usual.iter().find(|(_, (is_focused, _))| *is_focused);
    focused.or(usual.last()).map(|(index, _)| *index)
}

/// Screens come and go, and a window nobody can see is lost.
fn is_on_screen(event_loop: &ActiveEventLoop, (x, y): (f64, f64)) -> bool {
    event_loop.available_monitors().any(|monitor| {
        let corner = monitor.position().to_logical::<f64>(monitor.scale_factor());
        let size = monitor.size().to_logical::<f64>(monitor.scale_factor());
        x > corner.x - 200.0
            && y >= corner.y
            && x < corner.x + size.width - 100.0
            && y < corner.y + size.height - 60.0
    })
}

/// What the user wants all windows to look like, unless that is up to the system.
fn chosen_theme(shared: &Shared) -> Option<window::Theme> {
    match shared.settings.borrow().appearance {
        Appearance::System => None,
        Appearance::Light => Some(window::Theme::Light),
        Appearance::Dark => Some(window::Theme::Dark),
    }
}

fn theme(theme: Option<window::Theme>) -> Theme {
    if theme == Some(window::Theme::Dark) { Theme::Dark } else { Theme::Light }
}

impl Window {
    fn resize(&mut self) {
        let scale = self.window.scale_factor();
        let size = self.window.inner_size().to_logical::<f32>(scale);
        if size.width < 1.0 || size.height < 1.0 {
            return;
        }
        title_bar::update(&self.window);
        self.browser.resize(size.width, size.height, scale as f32, title_bar::measure(&self.window));
        self.note_place();
        self.window.request_redraw();
    }

    fn note_place(&mut self) {
        if self.window.fullscreen().is_some() || self.window.is_minimized() == Some(true) {
            return;
        }
        let scale = self.window.scale_factor();
        let size = self.window.inner_size().to_logical::<f64>(scale);
        let position = self.window.outer_position().ok().map(|at| at.to_logical::<f64>(scale));
        self.place = Place { position: position.map(|at| (at.x, at.y)), size: (size.width, size.height) };
    }

    /// What is needed to open it again.
    fn saved(&self) -> SavedWindow {
        let (tabs, active) = self.browser.saved();
        SavedWindow { tabs, active, place: Some(self.place), is_resting: false }
    }

    /// Has the system show what is not part of the picture.
    fn refresh(&mut self) {
        let tab = self.browser.tabs.active();
        let requested =
            (tab.state.fullscreen && self.is_focused && self.browser.allow_fullscreen()).then_some(tab.id);
        if tab.state.fullscreen && requested.is_none() {
            self.browser.exit_fullscreen(tab.id);
        }
        if self.page_fullscreen.as_ref().map(|page| page.tab) != requested {
            if let Some(old) = self.page_fullscreen.take() {
                self.browser.exit_fullscreen(old.tab);
                if !old.was_full {
                    self.window.set_fullscreen(None);
                }
            }
            if let Some(id) = requested {
                let was_full = self.window.fullscreen().is_some();
                let tab = self.browser.tabs.active();
                let origin = tab.state.url.as_ref().map(|url| url.origin().ascii_serialization());
                let origin = origin.filter(|s| s != "null").unwrap_or_else(|| "This page".into());
                self.browser.say(format!("{origin} is fullscreen. Press Esc to exit."));
                self.page_fullscreen = Some(PageFullscreen { tab: id, was_full, is_full: was_full });
                if !was_full {
                    self.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                }
            }
        }
        self.update_pointer_lock();
        let title = tabs::Tab::title(self.browser.tabs.active());
        if title != self.title {
            title.clone_into(&mut self.title);
            self.window.set_title(&self.title);
        }
        let cursor = if self.pointer_lock.is_some() { MouseCursor::None } else { self.browser.cursor() };
        if self.cursor != Some(cursor) {
            self.cursor = Some(cursor);
            self.window.set_cursor_visible(cursor != MouseCursor::None);
            self.window.set_cursor(icon(cursor));
        }
    }

    /// Takes the page out of fullscreen if the window left it. No event says so.
    fn follow_fullscreen(&mut self) {
        let is_full = self.window.fullscreen().is_some();
        if let Some(page) = self.page_fullscreen.take_if(|page| page.is_over(is_full)) {
            self.browser.exit_fullscreen(page.tab);
            self.refresh();
        }
    }

    fn update_pointer_lock(&mut self) {
        use window::CursorGrabMode;
        let tab = self.browser.tabs.active();
        let id = tab.id;
        let asked = tab.state.pointer_lock;
        let request = (asked && self.is_focused && self.browser.allow_fullscreen()).then_some(id);
        if asked && request.is_none() {
            self.browser.release_pointer(id);
        }
        if request == self.pointer_lock {
            return;
        }
        if let Some(old) = self.pointer_lock.take() {
            let _ = self.window.set_cursor_grab(CursorGrabMode::None);
            self.browser.release_pointer(old);
        }
        if let Some(id) = request {
            if self
                .window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| self.window.set_cursor_grab(CursorGrabMode::Confined))
                .is_err()
            {
                self.browser.release_pointer(id);
                return;
            }
            self.pointer_lock = Some(id);
            let origin =
                self.browser.tabs.active().state.url.as_ref().map(|u| u.origin().ascii_serialization());
            let origin = origin.filter(|s| s != "null").unwrap_or_else(|| "This page".into());
            self.browser.say(format!("{origin} controls the pointer. Press Esc to exit."));
            self.browser.send(Order::PointerLock(id, true));
        }
    }

    fn draw(&mut self) -> Result<(), Box<dyn Error>> {
        let size = self.window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            self.frames.drawn(Instant::now());
            return Ok(());
        };
        let start = Instant::now();
        let browser = &mut self.browser;
        let mut asked = None;
        self.output.draw(&self.window, (width, height), self.frames.is_asked(), |canvas| {
            browser.draw(canvas, (size.width, size.height));
            // This can be called twice, but tells that only once.
            asked = asked.or(browser.answered());
            move || crate::trace::shown(asked)
        })?;
        crate::trace::put_together(start);
        self.frames.drawn(start);
        if self.browser.is_held() {
            // The page itself is still to come.
            self.frames.hurry();
        }
        Ok(())
    }
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }
        platform::menu_bar();
        if let Err(error) = self.restore(event_loop) {
            self.error = Some(error);
            event_loop.exit();
        }
        self.save(true);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, wake: Wake) {
        match wake {
            Wake::News => {}
            #[cfg(feature = "live-styles")]
            Wake::Restyled => self.windows.iter().for_each(|window| window.window.request_redraw()),
            Wake::Chosen(purpose, path) => self.chosen(purpose, &path),
            Wake::Request(Request::Open(addresses)) if !addresses.is_empty() => {
                self.take_addresses(addresses, event_loop);
            }
            Wake::HandOver(HandOver { addresses, taken }) => {
                match addresses {
                    Some(addresses) if addresses.is_empty() => {
                        self.user_event(event_loop, Wake::Request(Request::Open(addresses)));
                    }
                    Some(addresses) => self.take_addresses(addresses, event_loop),
                    None => {}
                }
                // Whoever has them must not end before they are safe.
                if self.waiting.is_empty() && !self.windows.is_empty() {
                    self.shared.store.borrow().tell(taken);
                }
            }
            Wake::Files(tab, Ok(files)) => self.shared.pages.send(Order::Files(tab, files)),
            Wake::Dropped(tab, dropped, files) => {
                let files = files.unwrap_or_else(|error| {
                    if let Some(front) = self.front() {
                        self.windows[front].browser.say(error);
                    }
                    Vec::new()
                });
                self.shared.pages.send(Order::Drop(tab, dropped, files));
            }
            Wake::Files(_, Err(error)) => {
                if let Some(front) = self.front() {
                    self.windows[front].browser.say(error);
                }
            }
            Wake::Ask(ask) => self.asked(ask, event_loop),
            Wake::Request(Request::Noticed(tab, id, what)) => {
                let is_there = |window: &mut Window| window.browser.noticed(tab, id, what);
                let Some(index) = self.windows.iter_mut().position(is_there) else { return };
                if what == Noticed::Clicked {
                    self.windows[index].window.set_minimized(false);
                    self.windows[index].window.focus_window();
                    self.act(index, event_loop);
                }
            }
            Wake::Request(Request::Media(command)) => {
                if let Some((tab, _)) = self.playing.now() {
                    self.windows.iter().any(|window| window.browser.media(*tab, command));
                }
            }
            Wake::Request(Request::Devices) => {
                if let Some(window) = self.windows.first() {
                    window.browser.devices_changed();
                }
            }
            Wake::Request(Request::Needs) => {
                for window in &mut self.windows {
                    window.browser.set_needs(platform::needs());
                    window.browser.go_on();
                }
            }
            Wake::Request(request) => {
                let Some(front) = self.front() else { return };
                let Window { browser, window, .. } = &mut self.windows[front];
                match request {
                    Request::Run(command) => browser.run(command),
                    Request::Key(key) => browser.key_pressed(&key, None),
                    // These were taken above.
                    Request::Noticed(..) | Request::Media(_) | Request::Devices | Request::Needs => {}
                    Request::Open(_) => {
                        window.focus_window();
                        browser.run(Command::NewWindow { is_private: false });
                    }
                }
                self.act(front, event_loop);
            }
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if !matches!(cause, StartCause::ResumeTimeReached { .. }) {
            return;
        }
        let now = Instant::now();
        for window in &mut self.windows {
            if window.next_frame.is_some_and(|time| time <= now) {
                window.next_frame = None;
                window.browser.go_on();
            }
        }
    }

    /// Some systems end the process right after this.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.shared.downloads.borrow().stop_all();
        let notices = self.windows.iter().flat_map(|window| window.browser.notices());
        notices.for_each(|(tab, id)| platform::close_notice(tab, id));
        platform::show_playing(None);
        self.shared.pages.save();
        drop(self.take_news());
        self.save(false);
        // Dropping this waits until everything is written.
        self.shared.store.take();
    }

    /// Takes in what pages did, draws what changed, keeps what moves going, and
    /// otherwise sleeps.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let modifiers = self.held_modifiers();
        for index in (0..self.windows.len()).rev() {
            let Window { window, browser, dropped, hovering, look_at, .. } = &mut self.windows[index];
            if !hovering.is_empty() && look_at.is_none_or(|time| time <= Instant::now()) {
                *look_at = Some(Instant::now() + LOOK);
                // Without a place, pages hear of them once they are dropped.
                if let Some(at) = title_bar::pointer_in(window) {
                    browser.files_over(hovering, at, modifiers);
                }
            }
            if !dropped.is_empty() {
                let at = title_bar::pointer_in(window).unwrap_or_else(|| browser.mouse());
                browser.files_dropped(std::mem::take(dropped), at, modifiers);
                self.act(index, event_loop);
            }
        }
        if self.has_news.swap(false, Ordering::AcqRel) | self.shared.has_early_news() {
            let paste = self.take_news();
            for index in (0..self.windows.len()).rev() {
                self.act(index, event_loop);
            }
            // Earlier copy effects have reached the system clipboard by now.
            if let Some(request) = paste
                && self.windows.iter().any(|w| {
                    w.is_focused && w.browser.tabs.active().id == request.tab && w.browser.is_page_in_use()
                })
                && let Ok(clip) = clipboard()
            {
                request.reply.send(clip);
            }
        }
        if self.is_heard {
            (0..self.windows.len()).for_each(|index| self.tell_readers(index));
        }
        // Not when the time was waited for, as there can always be something else.
        if self.save_at.is_some_and(|time| time <= Instant::now()) {
            self.save(true);
        }
        let mut next = self.save_at;
        for window in &mut self.windows {
            next = next.into_iter().chain(window.look_at).min();
            if window.page_fullscreen.is_some() {
                window.follow_fullscreen();
            }
            let tab = window.browser.tabs.active();
            let wants = tab.state.gamepads && window.is_focused && window.browser.allow_fullscreen();
            if window.gamepads.as_ref().is_some_and(|devices| !wants || devices.tab != tab.id)
                && let Some(devices) = window.gamepads.take()
            {
                for index in 0..4 {
                    self.shared.pages.send(Order::Gamepad(devices.tab, index, None));
                }
            }
            if wants {
                let devices =
                    window.gamepads.get_or_insert_with(|| Box::new(crate::gamepads::Devices::new(tab.id)));
                let deadline =
                    devices.read(|index, pad| self.shared.pages.send(Order::Gamepad(tab.id, index, pad)));
                next = next.into_iter().chain(deadline).min();
            }
            if std::mem::take(&mut window.gives_up) {
                window.browser.compose("", None);
            }
            match window.browser.next_frame() {
                // Other events in the meantime must not put the frame off.
                Some(delay) => _ = window.next_frame.get_or_insert_with(|| Instant::now() + delay),
                None => window.next_frame = None,
            }
            if window.browser.needs_drawing() {
                window.frames.changed();
            }
            if window.browser.is_hidden() {
                window.next_frame = None;
                continue;
            }
            let due = match window.frames.turn(|| false) {
                Next::Draw => {
                    window.window.request_redraw();
                    None
                }
                Next::Wait(due) => due,
            };
            next = next.into_iter().chain(window.next_frame).chain(due).min();
        }
        event_loop.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn device_event(
        &mut self,
        _: &ActiveEventLoop,
        _: winit::event::DeviceId,
        event: winit::event::DeviceEvent,
    ) {
        if let winit::event::DeviceEvent::MouseMotion { delta } = event
            && let Some(id) = self.windows.iter().find_map(|w| w.pointer_lock)
        {
            self.shared.pages.send(Order::RelativeMotion(id, delta, self.held_modifiers()));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.dragging(id, &event, event_loop) {
            return;
        }
        let Some(index) = self.window(id) else { return };
        let modifiers = self.held_modifiers();
        let window = &mut self.windows[index];
        let browser = &mut window.browser;
        if !matches!(event, WindowEvent::Ime(_)) && std::mem::take(&mut window.gives_up) {
            browser.compose("", None);
        }
        match event {
            WindowEvent::CloseRequested => browser.close_all(Exit::Window),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => window.resize(),
            WindowEvent::Moved(_) => window.note_place(),
            WindowEvent::Focused(is_focused) => {
                window.is_focused = is_focused;
                browser.set_focused(is_focused);
                if is_focused {
                    window.seen = Instant::now();
                    // Nothing tells when this changes, but that happens elsewhere.
                    browser.set_needs(platform::needs());
                } else {
                    browser.lost_focus(self.drag.is_some());
                }
            }
            WindowEvent::ThemeChanged(new) => {
                browser.set_system_theme(theme(Some(new)));
                browser.go_on();
            }
            WindowEvent::RedrawRequested => {
                let checked = self.outputs.check(&mut window.output, &window.window);
                if let Err(error) = checked.and_then(|()| window.draw()) {
                    self.error = Some(error);
                    event_loop.exit();
                }
                return;
            }
            // What was drawn while nobody could see it was not kept.
            WindowEvent::Occluded(is_hidden) => {
                browser.set_hidden(is_hidden);
                window.frames.again();
                window.output.renew(is_hidden);
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
                return;
            }
            WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. }
                if window.pointer_lock.is_some() =>
            {
                return;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let position = position.to_logical::<f32>(window.window.scale_factor());
                browser.mouse_moved(position.x, position.y, modifiers);
                // Saving waits for something that matters.
                return window.refresh();
            }
            WindowEvent::CursorLeft { .. } => browser.mouse_left(),
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    MouseButton::Back if state == ElementState::Pressed => {
                        browser.run(Command::Back);
                        return self.act(index, event_loop);
                    }
                    MouseButton::Forward if state == ElementState::Pressed => {
                        browser.run(Command::Forward);
                        return self.act(index, event_loop);
                    }
                    _ => return,
                };
                match state {
                    ElementState::Pressed => browser.mouse_pressed(button, modifiers),
                    ElementState::Released => browser.mouse_released(button, modifiers),
                }
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                if phase == TouchPhase::Started {
                    browser.wheel_started();
                }
                let by = match delta {
                    MouseScrollDelta::LineDelta(columns, lines) => [-columns * LINE, -lines * LINE],
                    MouseScrollDelta::PixelDelta(position) => {
                        let position = position.to_logical::<f32>(window.window.scale_factor());
                        let by = [-position.x, -position.y];
                        let previous = browser.space.id;
                        if browser.swipe_space(
                            by,
                            phase == TouchPhase::Started,
                            matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled),
                        ) {
                            if browser.space.id != previous {
                                return self.act(index, event_loop);
                            }
                            return window.refresh();
                        }
                        by
                    }
                };
                browser.wheel(by, modifiers);
                return window.refresh();
            }
            WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                // On a focus change winit sends a snapshot of keys held down.
                // Replaying it can type in the new window or click a button
                // in the old one. Real key events, including repeats, follow.
                if is_synthetic {
                    return;
                }
                let Some(key) = keys::pressed(&event, modifiers) else { return };
                match event.state {
                    ElementState::Pressed => browser.key_pressed(&key, event.text.as_deref()),
                    ElementState::Released => browser.key_released(key),
                }
            }
            // This also comes just before the final text.
            WindowEvent::Ime(Ime::Preedit(text, _)) if text.is_empty() => window.gives_up = true,
            WindowEvent::Ime(Ime::Preedit(text, selected)) => browser.compose(&text, selected),
            WindowEvent::Ime(Ime::Commit(text)) => {
                window.gives_up = false;
                browser.commit(&text);
            }
            WindowEvent::DroppedFile(path) => {
                window.dropped.push(path);
                window.hovering.clear();
                window.look_at = None;
                return;
            }
            WindowEvent::HoveredFile(path) => {
                window.hovering.push(path);
                return;
            }
            WindowEvent::HoveredFileCancelled => {
                window.hovering.clear();
                window.look_at = None;
                browser.files_left();
                return;
            }
            _ => return,
        }
        self.act(index, event_loop);
    }
}

fn icon(cursor: MouseCursor) -> CursorIcon {
    match cursor {
        MouseCursor::Auto | MouseCursor::Default | MouseCursor::None => CursorIcon::Default,
        MouseCursor::ContextMenu => CursorIcon::ContextMenu,
        MouseCursor::Help => CursorIcon::Help,
        MouseCursor::Pointer => CursorIcon::Pointer,
        MouseCursor::Progress => CursorIcon::Progress,
        MouseCursor::Wait => CursorIcon::Wait,
        MouseCursor::Cell => CursorIcon::Cell,
        MouseCursor::Crosshair => CursorIcon::Crosshair,
        MouseCursor::Text => CursorIcon::Text,
        MouseCursor::VerticalText => CursorIcon::VerticalText,
        MouseCursor::Alias => CursorIcon::Alias,
        MouseCursor::Copy => CursorIcon::Copy,
        MouseCursor::Move => CursorIcon::Move,
        MouseCursor::NoDrop => CursorIcon::NoDrop,
        MouseCursor::NotAllowed => CursorIcon::NotAllowed,
        MouseCursor::Grab => CursorIcon::Grab,
        MouseCursor::Grabbing => CursorIcon::Grabbing,
        MouseCursor::ColumnResize => CursorIcon::ColResize,
        MouseCursor::RowResize => CursorIcon::RowResize,
        MouseCursor::EastWestResize => CursorIcon::EwResize,
        MouseCursor::NorthSouthResize => CursorIcon::NsResize,
        MouseCursor::NorthEastSouthWestResize => CursorIcon::NeswResize,
        MouseCursor::NorthWestSouthEastResize => CursorIcon::NwseResize,
        MouseCursor::EastResize => CursorIcon::EResize,
        MouseCursor::NorthResize => CursorIcon::NResize,
        MouseCursor::NorthEastResize => CursorIcon::NeResize,
        MouseCursor::NorthWestResize => CursorIcon::NwResize,
        MouseCursor::SouthResize => CursorIcon::SResize,
        MouseCursor::SouthEastResize => CursorIcon::SeResize,
        MouseCursor::SouthWestResize => CursorIcon::SwResize,
        MouseCursor::WestResize => CursorIcon::WResize,
        MouseCursor::AllScroll => CursorIcon::AllScroll,
        MouseCursor::ZoomIn => CursorIcon::ZoomIn,
        MouseCursor::ZoomOut => CursorIcon::ZoomOut,
    }
}

fn copy(Clip { text, html }: Clip) -> Result<arboard::Clipboard, arboard::Error> {
    let mut clipboard = arboard::Clipboard::new()?;
    match html {
        Some(html) => clipboard.set_html(html, Some(text))?,
        None => clipboard.set_text(text)?,
    }
    Ok(clipboard)
}

/// What is in the clipboard of the system, if that is some text or a picture.
fn clipboard() -> Result<ClipItem, arboard::Error> {
    let mut clipboard = arboard::Clipboard::new()?;
    let html = clipboard.get().html().ok();
    let png = platform::clip_item().png;
    let text = match clipboard.get_text() {
        Ok(text) => Some(text),
        // Some programs only put markup or a picture there.
        Err(arboard::Error::ContentNotAvailable) if html.is_some() || png.is_some() => None,
        Err(error) => return Err(error),
    };
    Ok(ClipItem { text, html, png })
}

#[cfg(test)]
mod tests {
    use super::{PageFullscreen, for_links};

    #[test]
    fn pages_leave_fullscreen_with_their_window() {
        let mut page = PageFullscreen { tab: 1, was_full: false, is_full: false };
        // The system did not get to it yet.
        assert!(!page.is_over(false));
        assert!(!page.is_over(true));
        assert!(page.is_over(false));
        let mut page = PageFullscreen { tab: 1, was_full: true, is_full: true };
        assert!(page.is_over(false));
    }

    #[test]
    fn links_from_elsewhere_stay_out_of_private_windows() {
        let (usual, focused) = ((false, false), (true, false));
        let (private, focused_private) = ((false, true), (true, true));
        assert_eq!(for_links([usual, focused, usual].into_iter()), Some(1));
        assert_eq!(for_links([usual, usual, focused_private].into_iter()), Some(1));
        assert_eq!(for_links([usual, private].into_iter()), Some(0));
        assert_eq!(for_links([focused_private].into_iter()), None);
        assert_eq!(for_links([].into_iter()), None);
    }
}
