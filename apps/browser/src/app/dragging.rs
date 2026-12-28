//! Tabs that are dragged out of a window, and into another one.
//!
//! What is pulled out gets a window at once, which follows the mouse. Over the
//! tabs of another window it goes in there, and that window goes on with it as
//! if it always had it. The window that was pressed hears of the mouse all the
//! time, so it stays until the button is let go, and the one that follows the
//! mouse only cannot be seen in the meantime.

use super::{App, Start};
use crate::browser::Grip;
use crate::pages::Whose;
use crate::platform;
use winit::dpi::LogicalPosition;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

/// A tab on its way.
#[derive(Clone, Copy, Debug)]
pub struct Drag {
    grip: Grip,
    /// The window that follows the mouse.
    own: WindowId,
    /// How large the system's frame is above and next to what windows show.
    frame: (f64, f64),
    /// Whether that is the one that was pressed.
    is_pressed: bool,
    /// The one that has the tab for now, unless it is in its own.
    inside: Option<WindowId>,
}

impl App {
    /// The window that nobody sees, as its tab is in another one.
    pub(super) fn ghost(&self) -> Option<WindowId> {
        self.drag.filter(|drag| drag.inside.is_some()).map(|drag| drag.own)
    }

    /// Where a window's content starts on the screen. Some systems do not tell.
    fn corner(&self, id: WindowId) -> Option<(f64, f64)> {
        let window = &self.windows[self.window(id)?].window;
        let corner = window.inner_position().ok()?.to_logical::<f64>(window.scale_factor());
        Some((corner.x, corner.y))
    }

    fn frame(&self, id: WindowId) -> (f64, f64) {
        let frame = || {
            let window = &self.windows[self.window(id)?].window;
            let outer = window.outer_position().ok()?.to_logical::<f64>(window.scale_factor());
            let inner = self.corner(id)?;
            Some((inner.0 - outer.x, inner.1 - outer.y))
        };
        frame().unwrap_or_default()
    }

    /// The place of a point of a window on the screen.
    fn on_screen(&self, id: WindowId, (x, y): (f32, f32)) -> Option<(f64, f64)> {
        platform::pointer().or_else(|| {
            let corner = self.corner(id)?;
            Some((corner.0 + f64::from(x), corner.1 + f64::from(y)))
        })
    }

    /// Takes in that a tab leaves the tabs of a window.
    pub(super) fn pull(&mut self, index: usize, grip: Grip, event_loop: &ActiveEventLoop) {
        let window = &self.windows[index];
        let id = window.window.id();
        if let Some(drag) = self.drag.filter(|drag| drag.inside == Some(id)) {
            return self.pull_again(index, drag);
        }
        // There are no other windows next to one that fills the screen.
        if window.window.fullscreen().is_some() {
            return;
        }
        let is_only = window.browser.tabs.len() == 1;
        let Some(at) = self.on_screen(id, window.browser.mouse()) else {
            // It still can be moved by the system, or from its menu.
            if is_only && let Err(error) = window.window.drag_window() {
                eprintln!("could not move the window: {error}");
            }
            return;
        };
        let frame = self.frame(id);
        let own = if is_only { Some(id) } else { self.part(index, grip, event_loop) };
        self.drag = own.map(|own| Drag { grip, own, frame, is_pressed: is_only, inside: None });
        self.follow(at);
    }

    /// Gives a tab a window of its own, as large as the one that it was in.
    fn part(&mut self, index: usize, grip: Grip, event_loop: &ActiveEventLoop) -> Option<WindowId> {
        let window = &mut self.windows[index];
        let tab = window.browser.take_tab(grip.tab)?;
        window.refresh();
        let start = Start::Tab(tab.into(), window.place);
        let (space, is_private) = (window.browser.space.id, window.browser.is_private);
        // This only fails if the system has no windows left. The tab is closed
        // then, and can be opened again.
        if let Err(error) = self.open(event_loop, space, is_private, start) {
            eprintln!("could not open a window: {error}");
            return None;
        }
        self.windows.last().map(|window| window.window.id())
    }

    /// Moves a tab to a window of its own, next to the one it was in.
    pub(super) fn part_from_menu(&mut self, index: usize, grip: Grip, event_loop: &ActiveEventLoop) {
        if self.windows[index].browser.tabs.len() < 2 {
            return;
        }
        let at = self.corner(self.windows[index].window.id());
        let Some(own) = self.part(index, grip, event_loop) else { return };
        let Some(window) = self.window(own).map(|index| &self.windows[index].window) else { return };
        if let Some((x, y)) = at {
            window.set_outer_position(LogicalPosition::new(x + 28.0, y + 28.0));
        }
        window.focus_window();
    }

    /// Puts the tabs of all windows with the same data into this one.
    pub(super) fn merge(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        let front = &self.windows[index];
        let (id, whose) = (front.window.id(), front.browser.whose());
        let is_other = |app: &Self, at: usize| {
            let window = &app.windows[at];
            window.window.id() != id && window.browser.whose() == whose
        };
        while let Some(at) = (0..self.windows.len()).find(|at| is_other(self, *at)) {
            let tabs = self.windows[at].browser.take_all();
            if let Some(front) = self.window(id) {
                self.windows[front].browser.put_all(tabs);
            }
            self.close(at, event_loop);
        }
    }

    /// Takes in what happens while a tab is on its way. Returns whether nobody
    /// else has to know.
    pub(super) fn dragging(&mut self, id: WindowId, event: &WindowEvent, on: &ActiveEventLoop) -> bool {
        let Some(drag) = self.drag else { return false };
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let Some(window) = self.window(id).map(|index| &self.windows[index].window) else {
                    return true;
                };
                let position = position.to_logical::<f32>(window.scale_factor());
                if let Some(at) = self.on_screen(id, (position.x, position.y)) {
                    self.drag_to(drag, at, on);
                }
                true
            }
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left, .. } => {
                self.drop_tab(drag, on);
                true
            }
            WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::KeyboardInput { .. }
            | WindowEvent::CursorLeft { .. } => true,
            _ => false,
        }
    }

    fn drag_to(&mut self, drag: Drag, at: (f64, f64), event_loop: &ActiveEventLoop) {
        let Some(own) = self.window(drag.own) else {
            // Its page closed it.
            self.drag = None;
            return;
        };
        if let Some(inside) = drag.inside {
            let Some((index, corner)) = self.window(inside).zip(self.corner(inside)) else { return };
            let ((x, y), modifiers) = (local(at, corner), self.held_modifiers());
            self.windows[index].browser.mouse_moved(x, y, modifiers);
            return self.act(index, event_loop);
        }
        let whose = self.windows[own].browser.whose();
        let Some((index, place, point)) = self.tabs_at(at, drag.own, whose) else { return self.follow(at) };
        let Some(tab) = self.windows[own].browser.take_tab(drag.grip.tab) else {
            self.drag = None;
            return;
        };
        // Elsewhere, the button would count as let go once its window is hidden.
        if cfg!(target_os = "macos") || !drag.is_pressed {
            platform::set_seen(&self.windows[own].window, false);
        }
        let window = &mut self.windows[index];
        window.browser.put_tab(tab, place);
        window.browser.hold(drag.grip, point.0, point.1);
        self.drag = Some(Drag { inside: Some(window.window.id()), ..drag });
        self.settle(index);
    }

    /// The topmost window at a point, if its tabs are there and others may go
    /// in between them, with the place among them.
    fn tabs_at(&self, at: (f64, f64), own: WindowId, whose: Whose) -> Option<(usize, usize, (f32, f32))> {
        let under = |index: usize| {
            let window = &self.windows[index];
            let id = window.window.id();
            let (x, y) = local(at, self.corner(id)?);
            let size = window.window.inner_size().to_logical::<f32>(window.window.scale_factor());
            let is_there = id != own && window.window.is_minimized() != Some(true);
            let is_in = (0.0..size.width).contains(&x) && (0.0..size.height).contains(&y);
            (is_there && is_in).then_some((index, (x, y)))
        };
        // What had the focus last is above the others.
        let all = (0..self.windows.len()).filter_map(under);
        let (index, (x, y)) = all.max_by_key(|(index, _)| self.windows[*index].seen)?;
        let browser = &self.windows[index].browser;
        let place = browser.place_at(x, y).filter(|_| browser.whose() == whose)?;
        Some((index, place, (x, y)))
    }

    /// Moves the window of the tab so that the tab is under the mouse.
    fn follow(&self, at: (f64, f64)) {
        let Some(drag) = self.drag else { return };
        let Some(window) = self.window(drag.own).map(|index| &self.windows[index]) else { return };
        let (x, y) = window.browser.point_of(drag.grip);
        let corner =
            LogicalPosition::new(at.0 - f64::from(x) - drag.frame.0, at.1 - f64::from(y) - drag.frame.1);
        window.window.set_outer_position(corner);
    }

    /// Takes a tab out of the window that it was dragged into.
    fn pull_again(&mut self, index: usize, drag: Drag) {
        let id = self.windows[index].window.id();
        let at = self.on_screen(id, self.windows[index].browser.mouse());
        let Some(own) = self.window(drag.own) else { return };
        let Some(tab) = self.windows[index].browser.take_tab(drag.grip.tab) else { return };
        self.windows[own].browser.have_only(tab);
        platform::set_seen(&self.windows[own].window, true);
        self.drag = Some(Drag { inside: None, ..drag });
        if let Some(at) = at {
            self.follow(at);
        }
        self.settle(own);
        self.settle(index);
    }

    fn drop_tab(&mut self, drag: Drag, event_loop: &ActiveEventLoop) {
        self.drag = None;
        if let Some(inside) = drag.inside {
            if let Some(own) = self.window(drag.own) {
                self.close(own, event_loop);
            }
            if let Some(index) = self.window(inside) {
                let modifiers = self.held_modifiers();
                self.windows[index].browser.mouse_released(0, modifiers);
                self.windows[index].window.focus_window();
                self.act(index, event_loop);
            }
        } else if let Some(own) = self.window(drag.own) {
            self.windows[own].note_place();
            self.windows[own].window.focus_window();
            self.settle(own);
        }
    }
}

fn local(at: (f64, f64), corner: (f64, f64)) -> (f32, f32) {
    ((at.0 - corner.0) as f32, (at.1 - corner.1) as f32)
}
