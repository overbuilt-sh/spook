//! `spook-browser [address or file]`

mod browser;
mod data;
mod frames;
mod keys;
mod title_bar;
mod toolbar;

use browser::{Browser, Command, Edit};
use frames::{Frames, Next};
use spook_engine::{Modifiers, MouseCursor, parse_address};
use std::error::Error;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

/// How far one arrow key press or wheel notch scrolls.
const LINE: f32 = 40.0;
/// Time between frames of an animation.
const FRAME: Duration = Duration::from_millis(16);

struct App {
    context: softbuffer::Context<OwnedDisplayHandle>,
    view: Option<View>,
    browser: Browser,
    frames: Frames,
    modifiers: ModifiersState,
    cursor: (f32, f32),
    /// When the title bar was last pressed.
    grabbed: Option<Instant>,
    /// When to draw the next frame of an animation.
    next_frame: Option<Instant>,
    pixels: Vec<u8>,
    error: Option<Box<dyn Error>>,
}

struct View {
    window: Rc<Window>,
    surface: softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>,
}

fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(feature = "replay")]
    if let Some(path) = std::env::var_os("SPOOK_TRUST_ONLY") {
        spook_engine::trust_only(&std::fs::read(path)?, Vec::new());
    }
    let event_loop = EventLoop::new()?;
    let proxy = event_loop.create_proxy();
    let is_woken = Arc::new(AtomicBool::new(true));
    let frames = Frames::new(is_woken.clone());
    let mut browser = Browser::new(
        Arc::new(move || {
            is_woken.store(true, Ordering::Release);
            // This only fails once the event loop is gone.
            let _ = proxy.send_event(());
        }),
        data::profile().as_deref(),
    );
    if !browser.page().keeps_data() {
        eprintln!("cookies and site data of this window will be forgotten");
    }
    match std::env::args().nth(1) {
        Some(address) => {
            let url = parse_address(&address).ok_or("that is not an address or a file")?;
            browser.page().navigate(url);
        }
        None => browser.editing = Some(Edit::default()),
    }
    let mut app = App {
        context: softbuffer::Context::new(event_loop.owned_display_handle())?,
        view: None,
        browser,
        frames,
        modifiers: ModifiersState::empty(),
        cursor: (0.0, 0.0),
        grabbed: None,
        next_frame: None,
        pixels: Vec::new(),
        error: None,
    };
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

impl App {
    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
        let attributes = title_bar::attributes(Window::default_attributes())
            .with_title("Spook")
            .with_inner_size(LogicalSize::new(1100.0, 780.0));
        let window = Rc::new(event_loop.create_window(attributes)?);
        title_bar::install(&window);
        let surface = softbuffer::Surface::new(&self.context, window.clone())?;
        self.view = Some(View { window, surface });
        self.resize();
        Ok(())
    }

    fn resize(&mut self) {
        if let Some(view) = &self.view {
            let size = view.window.inner_size().to_logical::<f32>(view.window.scale_factor());
            self.browser.set_scale(view.window.scale_factor() as f32);
            self.browser.resize(size.width, size.height, title_bar::measure(&view.window));
        }
        self.redraw();
    }

    fn redraw(&mut self) {
        if let Some(view) = &self.view {
            let title = self.browser.page().title();
            view.window.set_title(if title.is_empty() { "Spook" } else { title });
            view.window.request_redraw();
        }
    }

    fn draw(&mut self) -> Result<(), Box<dyn Error>> {
        let Some(view) = &mut self.view else { return Ok(()) };
        let size = view.window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            self.frames.drawn(Instant::now());
            return Ok(());
        };
        self.pixels.resize(size.width as usize * size.height as usize * 4, 0);
        let scale = view.window.scale_factor() as f32;
        let start = Instant::now();
        self.browser.draw(&mut self.pixels, size.width, size.height, scale);

        view.surface.resize(width, height)?;
        let mut buffer = view.surface.buffer_mut()?;
        for (to, [r, g, b, _]) in buffer.iter_mut().zip(self.pixels.as_chunks::<4>().0) {
            *to = u32::from_be_bytes([0, *r, *g, *b]);
        }
        view.window.pre_present_notify();
        buffer.present()?;
        self.frames.drawn(start);
        Ok(())
    }

    /// Moves the window, or zooms it on a double click.
    fn grab(&mut self) {
        let Some(view) = &self.view else { return };
        let now = Instant::now();
        let double = self.grabbed.is_some_and(|before| now - before < Duration::from_millis(400));
        self.grabbed = (!double).then_some(now);
        if double {
            view.window.set_maximized(!view.window.is_maximized());
        } else if let Err(error) = view.window.drag_window() {
            eprintln!("could not move the window: {error}");
        }
    }

    fn run(&mut self, command: Command, event_loop: &ActiveEventLoop) {
        if self.browser.run(command) {
            event_loop.exit();
        }
        self.redraw();
    }

    fn modifiers(&self) -> Modifiers {
        Modifiers {
            shift: self.modifiers.shift_key(),
            control: self.modifiers.control_key(),
            alt: self.modifiers.alt_key(),
            meta: self.modifiers.super_key(),
        }
    }

    /// Copies, cuts or pastes in the page. Returns whether the key was for that.
    fn edit_page(&mut self, key: &str) -> bool {
        let clipboard = arboard::Clipboard::new();
        let page = self.browser.page();
        let result = match (key, page.selected_text()) {
            ("c" | "x", None) => return true,
            ("c" | "x", Some(text)) => clipboard.and_then(|mut c| c.set_text(text)).map(|()| {
                if key == "x" {
                    page.insert_text("");
                }
            }),
            ("v", _) => clipboard.and_then(|mut c| c.get_text()).map(|text| page.insert_text(&text)),
            _ => return false,
        };
        if let Err(error) = result {
            eprintln!("could not use the clipboard: {error}");
        }
        self.redraw();
        true
    }

    fn scroll(&mut self, delta: f32) {
        if self.browser.page().scroll_by(delta) {
            self.redraw();
        }
    }

    fn key(&mut self, event: &KeyEvent, event_loop: &ActiveEventLoop) {
        let (key, text) = (&event.logical_key, event.text.as_deref());
        let shortcut =
            if cfg!(target_os = "macos") { self.modifiers.super_key() } else { self.modifiers.control_key() };
        if shortcut {
            let Key::Character(key) = key else { return };
            if let Some(edit) = &mut self.browser.editing {
                match key.as_str() {
                    "v" => match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                        Ok(text) => edit.insert(text.trim()),
                        Err(error) => eprintln!("could not paste: {error}"),
                    },
                    "c" if edit.selected => {
                        let copied =
                            arboard::Clipboard::new().and_then(|mut c| c.set_text(edit.text.as_str()));
                        if let Err(error) = copied {
                            eprintln!("could not copy: {error}");
                        }
                    }
                    "a" => edit.selected = !edit.text.is_empty(),
                    _ => {}
                }
                self.redraw();
            }
            let is_editing = self.browser.editing.is_some();
            let command = match key.as_str() {
                "t" => Command::NewTab,
                "w" => Command::CloseTab(self.browser.active),
                "l" => Command::EditAddress,
                "r" => Command::Reload,
                "[" => Command::Back,
                "]" => Command::Forward,
                digit => match digit.parse::<usize>() {
                    Ok(number @ 1..=9) => Command::SelectTab(number - 1),
                    _ if !is_editing => return self.page_key(event),
                    _ => return,
                },
            };
            return self.run(command, event_loop);
        }
        if let Some(address) = &mut self.browser.editing {
            match key {
                Key::Named(NamedKey::Enter) => self.browser.submit_address(),
                Key::Named(NamedKey::Escape) => self.browser.editing = None,
                Key::Named(NamedKey::Backspace) => address.backspace(),
                Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::End) => {
                    address.selected = false
                }
                _ => {
                    if let Some(text) = text.filter(|t| !t.chars().all(char::is_control)) {
                        address.insert(text);
                    }
                }
            }
            return self.redraw();
        }
        let pressed = keys::pressed(event, self.modifiers());
        if pressed.is_some_and(|key| !self.browser.page().key_pressed(&key)) {
            return self.redraw();
        }
        let page = self.browser.page().viewport_height() * 0.9;
        match key {
            Key::Named(NamedKey::ArrowDown) => self.scroll(LINE),
            Key::Named(NamedKey::ArrowUp) => self.scroll(-LINE),
            Key::Named(NamedKey::Space) if self.modifiers.shift_key() => self.scroll(-page),
            Key::Named(NamedKey::PageDown | NamedKey::Space) => self.scroll(page),
            Key::Named(NamedKey::PageUp) => self.scroll(-page),
            Key::Named(NamedKey::Escape) => self.run(Command::Stop, event_loop),
            Key::Named(NamedKey::Home) => self.scroll(f32::MIN),
            Key::Named(NamedKey::End) => self.scroll(f32::MAX),
            _ => {}
        }
    }
}

impl App {
    /// A shortcut that is not one of the browser's.
    fn page_key(&mut self, event: &KeyEvent) {
        let Some(key) = keys::pressed(event, self.modifiers()) else { return };
        if self.browser.page().key_pressed(&key) {
            self.edit_page(&key.key);
        }
        self.redraw();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.view.is_none()
            && let Err(error) = self.open(event_loop)
        {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    /// Only ends the wait. What there is to do comes at the end of the round,
    /// as systems draw nothing before the last message.
    fn user_event(&mut self, _: &ActiveEventLoop, (): ()) {}

    /// Some systems end the process right after this.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.browser.save();
    }

    /// Lets pages go on, keeps the progress line moving, and otherwise sleeps.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if self.browser.page().is_loading() && self.next_frame.is_none_or(|next| next <= now) {
            self.frames.changed();
            self.next_frame = Some(now + FRAME);
        }
        let due = match self.frames.turn(|| self.browser.poll()) {
            Next::Draw => {
                self.redraw();
                None
            }
            Next::Wait(due) => due,
        };
        if !self.browser.page().is_loading() {
            self.next_frame = None;
        }
        let next = due.into_iter().chain(self.next_frame).min();
        event_loop.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.resize(),
            WindowEvent::RedrawRequested => {
                if let Err(error) = self.draw() {
                    self.error = Some(error);
                    event_loop.exit();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let Some(view) = &self.view else { return };
                let position = position.to_logical::<f32>(view.window.scale_factor());
                self.cursor = (position.x, position.y);
                let modifiers = self.modifiers();
                let (changed, cursor) = self.browser.hover(position.x, position.y, modifiers);
                view.window.set_cursor_visible(cursor != MouseCursor::None);
                view.window.set_cursor(icon(cursor));
                if changed {
                    self.redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.browser.mouse_left() {
                    self.redraw();
                }
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                let (x, y) = self.cursor;
                if self.browser.is_handle(x, y) {
                    return self.grab();
                }
                match self.browser.click(x, y) {
                    Some(command) => self.run(command, event_loop),
                    None => self.redraw(),
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                let ((x, y), modifiers) = (self.cursor, self.modifiers());
                match state {
                    ElementState::Pressed => self.browser.press(x, y, button, modifiers),
                    ElementState::Released => self.browser.release(x, y, button, modifiers),
                }
                self.redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let scale = self.view.as_ref().map_or(1.0, |v| v.window.scale_factor());
                let by = match delta {
                    MouseScrollDelta::LineDelta(columns, lines) => [-columns * LINE, -lines * LINE],
                    MouseScrollDelta::PixelDelta(position) => {
                        let position = position.to_logical::<f32>(scale);
                        [-position.x, -position.y]
                    }
                };
                let ((x, y), modifiers) = (self.cursor, self.modifiers());
                self.browser.wheel(x, y, by, modifiers);
                if self.browser.page().needs_drawing() {
                    self.redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event, event_loop);
            }
            WindowEvent::KeyboardInput { event, .. } if self.browser.editing.is_none() => {
                if let Some(key) = keys::pressed(&event, self.modifiers()) {
                    self.browser.page().key_released(&key);
                    if self.browser.page().needs_drawing() {
                        self.redraw();
                    }
                }
            }
            _ => {}
        }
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
