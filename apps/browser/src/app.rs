//! The event loop, and the system's windows.

use crate::browser::{Browser, Effect, Shared};
use crate::commands::Command;
use crate::frames::{Frames, Next};
use crate::pages::{LINE, News, Order};
use crate::platform::{self, Request, title_bar};
use crate::session::{Place, SavedWindow, Session};
use crate::store::Store;
use crate::ui::Theme;
use crate::{keys, tabs};
use spook_engine::{Modifiers, MouseCursor, parse_address};
use std::error::Error;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, OwnedDisplayHandle};
use winit::keyboard::ModifiersState;
use winit::window::{self, CursorIcon, Fullscreen, WindowId};

const SESSION: &str = "session.json";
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
}

pub struct App {
    context: softbuffer::Context<OwnedDisplayHandle>,
    shared: Rc<Shared>,
    has_news: Arc<AtomicBool>,
    store: Store,
    windows: Vec<Window>,
    /// Addresses to open once there is a window.
    waiting: Vec<String>,
    modifiers: ModifiersState,
    started: Instant,
    crashes: u64,
    /// What was written last, and when.
    saved: String,
    save_at: Option<Instant>,
    /// The windows as they were when the last one closed.
    last: Option<Vec<SavedWindow>>,
    pub error: Option<Box<dyn Error>>,
}

struct Window {
    window: Rc<window::Window>,
    surface: softbuffer::Surface<OwnedDisplayHandle, Rc<window::Window>>,
    browser: Browser,
    pixels: Vec<u8>,
    cursor: Option<MouseCursor>,
    title: String,
    frames: Frames,
    /// When to draw again even if nothing happens.
    next_frame: Option<Instant>,
    /// Where it was before it filled the screen.
    place: Place,
    is_focused: bool,
}

impl App {
    pub fn new(
        display: OwnedDisplayHandle,
        shared: Rc<Shared>,
        has_news: Arc<AtomicBool>,
        store: Store,
        waiting: Vec<String>,
    ) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            context: softbuffer::Context::new(display)?,
            shared,
            has_news,
            store,
            windows: Vec::new(),
            waiting,
            modifiers: ModifiersState::empty(),
            started: Instant::now(),
            crashes: 0,
            saved: String::new(),
            save_at: None,
            last: None,
            error: None,
        })
    }

    /// Opens what was open the last time.
    fn restore(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
        let session = self.store.read(SESSION).map(|text| {
            Session::from_text(&text).unwrap_or_else(|| {
                eprintln!("could not read which tabs were open");
                self.store.set_aside(SESSION);
                Session::default()
            })
        });
        let Session { windows, is_running, crashes } = session.unwrap_or_default();
        self.crashes = if is_running { crashes + 1 } else { 0 };
        for saved in windows {
            self.open(event_loop, false, Some(saved))?;
        }
        if self.windows.is_empty() {
            self.open(event_loop, false, None)?;
        }
        self.open_waiting();
        Ok(())
    }

    fn open(
        &mut self,
        event_loop: &ActiveEventLoop,
        is_private: bool,
        saved: Option<SavedWindow>,
    ) -> Result<(), Box<dyn Error>> {
        let mut attributes = title_bar::attributes(window::Window::default_attributes())
            .with_title("Spook")
            .with_min_inner_size(LogicalSize::new(420.0, 320.0))
            .with_inner_size(LogicalSize::new(1180.0, 800.0));
        if let Some(Place { position, size }) = saved.as_ref().and_then(|saved| saved.place) {
            attributes = attributes.with_inner_size(LogicalSize::new(size.0.max(420.0), size.1.max(320.0)));
            if let Some((x, y)) = position.filter(|position| is_on_screen(event_loop, *position)) {
                attributes = attributes.with_position(LogicalPosition::new(x, y));
            }
        }
        let window = Rc::new(event_loop.create_window(attributes)?);
        title_bar::install(&window);
        window.set_ime_allowed(true);
        let mut browser = Browser::new(self.shared.clone(), is_private);
        browser.theme = theme(window.theme());
        browser.reduces_motion = platform::reduces_motion();
        match saved {
            Some(SavedWindow { tabs, active, .. }) => {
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
            None => browser.new_tab(),
        }
        let surface = softbuffer::Surface::new(&self.context, window.clone())?;
        let mut window = Window {
            window,
            surface,
            browser,
            pixels: Vec::new(),
            cursor: None,
            title: String::new(),
            frames: Frames::new(Arc::default()),
            next_frame: None,
            place: Place::default(),
            is_focused: true,
        };
        window.resize();
        self.windows.iter_mut().for_each(|window| window.is_focused = false);
        self.windows.push(window);
        Ok(())
    }

    /// The window that has the focus, or had it last.
    fn front(&mut self) -> Option<usize> {
        let focused = self.windows.iter().position(|window| window.is_focused);
        focused.or_else(|| self.windows.len().checked_sub(1))
    }

    fn open_waiting(&mut self) {
        let Some(front) = self.front() else { return };
        for address in std::mem::take(&mut self.waiting) {
            let Some(url) = parse_address(&address) else {
                eprintln!("this is not an address or a file: {address}");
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
                Effect::Quit => return event_loop.exit(),
                Effect::Close => return self.close(index, event_loop),
                Effect::NewWindow { is_private } => {
                    if let Err(error) = self.open(event_loop, is_private, None) {
                        eprintln!("could not open a window: {error}");
                    }
                }
                Effect::Minimize => window.set_minimized(true),
                Effect::FullScreen => {
                    let is_full = window.fullscreen().is_some();
                    window.set_fullscreen((!is_full).then_some(Fullscreen::Borderless(None)));
                }
                Effect::Copy(text) => {
                    if let Err(error) = arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
                        eprintln!("could not copy: {error}");
                    }
                }
                Effect::Paste => match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                    Ok(text) => browser.insert(&text),
                    // There may be something else in it.
                    Err(arboard::Error::ContentNotAvailable) => {}
                    Err(error) => eprintln!("could not paste: {error}"),
                },
                Effect::Drag => {
                    if let Err(error) = window.drag_window() {
                        eprintln!("could not move the window: {error}");
                    }
                }
                Effect::Maximize => window.set_maximized(!window.is_maximized()),
            }
        }
        self.settle(index);
    }

    fn close(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        // Whoever closes the last window wants to find it again.
        if self.windows.iter().filter(|window| !window.browser.is_private).count() == 1
            && !self.windows[index].browser.is_private
        {
            self.last = Some(self.session());
        }
        let mut window = self.windows.remove(index);
        window.browser.close();
        if self.windows.is_empty() {
            event_loop.exit();
        } else {
            self.save_at.get_or_insert_with(Instant::now);
        }
    }

    // Saving.

    fn session(&self) -> Vec<SavedWindow> {
        let kept = self.windows.iter().filter(|window| !window.browser.is_private);
        kept.map(|window| {
            let (tabs, active) = window.browser.saved();
            SavedWindow { tabs, active, place: Some(window.place) }
        })
        .collect()
    }

    fn save(&mut self, is_running: bool) {
        self.save_at = None;
        let mut windows = self.session();
        if windows.is_empty() {
            windows = self.last.clone().unwrap_or_default();
        }
        let crashes = if is_running && self.started.elapsed() < SETTLED { self.crashes } else { 0 };
        let text = Session { windows, is_running, crashes }.to_text();
        if text != self.saved {
            self.store.write(SESSION, text.clone());
            self.saved = text;
        }
    }

    fn take_news(&mut self) {
        while let Some(news) = self.shared.next_news() {
            let mut news = Some(news);
            for window in &mut self.windows {
                news = news.and_then(|news| window.browser.receive(news));
            }
            // Its window was closed in the meantime.
            if let Some(News::Opened { tab, .. }) = news {
                self.shared.pages.send(Order::Close(tab));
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

    /// Has the system show what is not part of the picture.
    fn refresh(&mut self) {
        let title = tabs::Tab::title(self.browser.tabs.active());
        if title != self.title {
            title.clone_into(&mut self.title);
            self.window.set_title(&self.title);
        }
        let cursor = self.browser.cursor();
        if self.cursor != Some(cursor) {
            self.cursor = Some(cursor);
            self.window.set_cursor_visible(cursor != MouseCursor::None);
            self.window.set_cursor(icon(cursor));
        }
    }

    fn draw(&mut self) -> Result<(), Box<dyn Error>> {
        let size = self.window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            self.frames.drawn(Instant::now());
            return Ok(());
        };
        let start = Instant::now();
        self.pixels.resize(size.width as usize * size.height as usize * 4, 0);
        self.browser.draw(&mut self.pixels, size.width, size.height);
        self.surface.resize(width, height)?;
        let mut buffer = self.surface.buffer_mut()?;
        for (to, [r, g, b, _]) in buffer.iter_mut().zip(self.pixels.as_chunks::<4>().0) {
            *to = u32::from_be_bytes([0, *r, *g, *b]);
        }
        self.window.pre_present_notify();
        buffer.present()?;
        self.frames.drawn(start);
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
            Wake::Request(Request::Open(addresses)) => {
                self.waiting.extend(addresses);
                self.open_waiting();
            }
            Wake::Request(Request::Run(Command::Quit)) => event_loop.exit(),
            Wake::Request(request) => {
                let Some(front) = self.front() else { return };
                let browser = &mut self.windows[front].browser;
                match request {
                    Request::Run(command) => browser.run(command),
                    Request::Key(key) => browser.key_pressed(&key, None),
                    Request::Open(_) => {}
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
        if self.save_at.is_some_and(|time| time <= now) {
            self.save(true);
        }
    }

    /// Some systems end the process right after this.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.shared.pages.save();
        self.take_news();
        self.save(false);
        // Dropping this waits until everything is written.
        self.store = Store::default();
    }

    /// Takes in what pages did, draws what changed, keeps what moves going, and
    /// otherwise sleeps.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.has_news.swap(false, Ordering::AcqRel) | self.shared.has_early_news() {
            self.take_news();
            for index in (0..self.windows.len()).rev() {
                self.act(index, event_loop);
            }
        }
        let mut next = self.save_at;
        for window in &mut self.windows {
            match window.browser.next_frame() {
                // Other events in the meantime must not put the frame off.
                Some(delay) => _ = window.next_frame.get_or_insert_with(|| Instant::now() + delay),
                None => window.next_frame = None,
            }
            if window.browser.needs_drawing() {
                window.frames.changed();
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

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(index) = self.window(id) else { return };
        let modifiers = self.held_modifiers();
        let window = &mut self.windows[index];
        let browser = &mut window.browser;
        match event {
            WindowEvent::CloseRequested => return self.close(index, event_loop),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => window.resize(),
            WindowEvent::Moved(_) => window.note_place(),
            WindowEvent::Focused(is_focused) => {
                window.is_focused = is_focused;
                if !is_focused {
                    browser.lost_focus();
                }
            }
            WindowEvent::ThemeChanged(new) => {
                browser.theme = theme(Some(new));
                browser.go_on();
            }
            WindowEvent::RedrawRequested => {
                if let Err(error) = window.draw() {
                    self.error = Some(error);
                    event_loop.exit();
                }
                return;
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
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
            WindowEvent::MouseWheel { delta, .. } => {
                let by = match delta {
                    MouseScrollDelta::LineDelta(columns, lines) => [-columns * LINE, -lines * LINE],
                    MouseScrollDelta::PixelDelta(position) => {
                        let position = position.to_logical::<f32>(window.window.scale_factor());
                        [-position.x, -position.y]
                    }
                };
                browser.wheel(by, modifiers);
                return window.refresh();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let Some(key) = keys::pressed(&event, modifiers) else { return };
                match event.state {
                    ElementState::Pressed => browser.key_pressed(&key, event.text.as_deref()),
                    ElementState::Released => browser.key_released(key),
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => browser.insert(&text),
            WindowEvent::DroppedFile(path) => {
                self.waiting.push(path.to_string_lossy().into_owned());
                return self.open_waiting();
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
        MouseCursor::ZoomIn => CursorIcon::ZoomIn,
        MouseCursor::ZoomOut => CursorIcon::ZoomOut,
    }
}
