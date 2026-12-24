//! Going through the interface with the Tab key, for those who have no mouse.

use super::{Browser, Field, Overlay};
use crate::accessible::SurfaceId;
use crate::commands::{Command, Shortcut};
use crate::ui::Panel;
use spook_engine::Key;

/// A control that has the keys: its part of the window and its id there.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub surface: SurfaceId,
    pub id: String,
}

/// Where the keys go if not to a field. What is in front of the rest has its
/// own place, so that the other one is there again afterwards.
#[derive(Default)]
pub struct Stops {
    window: Option<Stop>,
    front: Option<Stop>,
}

/// Something that the Tab key can go to.
struct Control {
    stop: Stop,
    role: String,
    /// One of several that arrows go between, but not the one that is chosen.
    is_passed: bool,
}

/// The controls of a panel, in their order.
fn controls(panel: &Panel) -> Vec<Control> {
    let is = |value: &Option<String>| value.as_deref() == Some("true");
    let mut found = Vec::new();
    for [id, role, is_off, checked, selected] in
        panel.elements(["id", "role", "aria-disabled", "aria-checked", "aria-selected"])
    {
        let (Some(id), Some(role)) = (id, role) else { continue };
        let is_passed = match role.as_str() {
            "radio" => !is(&checked),
            "tab" => !is(&selected),
            "button" | "link" | "switch" | "textbox" => false,
            _ => continue,
        };
        // Tabs close with Delete.
        if !is(&is_off) && !id.starts_with("close-") {
            found.push(Control { stop: Stop { surface: panel.surface, id }, role, is_passed });
        }
    }
    found
}

impl Field {
    /// Whether it is in something that is in front of the rest.
    fn is_in_front(self) -> bool {
        use Field::{Answer, BookmarkName, Password, SpaceName, UserName};
        matches!(self, Answer | BookmarkName | Password | SpaceName | UserName)
    }
}

impl Browser {
    /// Whether something is in front of the rest that the user has to be done
    /// with first.
    fn has_front(&self) -> bool {
        self.sheet().is_some() || self.naming.is_some() || self.editing.is_some()
    }

    fn front(&self) -> Option<SurfaceId> {
        let is_front =
            |kind: &Overlay| matches!(kind, Overlay::Sheet(_) | Overlay::Space | Overlay::Bookmark);
        let mut overlays = self.overlays.iter().rev();
        overlays.find(|(kind, _)| is_front(kind)).map(|(_, panel)| panel.surface).filter(|_| self.has_front())
    }

    /// The control that has the keys.
    pub(super) fn stop(&self) -> Option<&Stop> {
        if self.typing.is_some() {
            None
        } else if self.has_front() {
            self.stops.front.as_ref().filter(|stop| Some(stop.surface) == self.front())
        } else {
            self.stops.window.as_ref()
        }
    }

    /// Whether the page gets the keys.
    pub(super) fn is_page_in_use(&self) -> bool {
        self.shows_page() && self.typing.is_none() && !self.has_front() && self.stop().is_none()
    }

    /// Forgets places that something else took over.
    pub(super) fn settle_stops(&mut self) {
        match self.typing.as_ref().map(|typing| typing.field.is_in_front()) {
            Some(true) => self.stops.front = None,
            Some(false) => self.stops.window = None,
            None => {}
        }
        if !self.has_front() {
            self.stops.front = None;
        }
    }

    pub(super) fn stop_at(&mut self, stop: Stop) {
        self.finish_composing();
        self.is_stale = true;
        self.typing = None;
        match Field::from_id(&stop.id) {
            Some(Field::Address) => self.edit_address(),
            Some(field) => self.focus_field(field),
            None => {
                let area = self.panel(stop.surface).and_then(|panel| panel.rect_of(&stop.id));
                if let (Some([_, y, _, height]), Some(panel)) = (area, self.panel(stop.surface)) {
                    let top = y - panel.rect[1] + panel.scroll();
                    panel.reveal([top, top + height]);
                }
                let place = if self.has_front() { &mut self.stops.front } else { &mut self.stops.window };
                *place = Some(stop);
            }
        }
        self.settle_stops();
    }

    fn panel(&mut self, surface: SurfaceId) -> Option<&mut Panel> {
        self.panels().into_iter().find(|panel| panel.surface == surface)
    }

    /// Goes to the next control, or to the one before. After the last one comes
    /// the page.
    fn step(&mut self, is_back: bool) {
        let front = self.front();
        if front.is_none() && self.has_front() {
            // It was not drawn yet.
            return;
        }
        let field = self.typing.as_ref().map(|typing| typing.field.id());
        let stop = self.stop().cloned();
        let screen = self.screen.surface;
        let all: Vec<Control> = self
            .panels()
            .into_iter()
            .filter(|panel| front.is_none_or(|front| panel.surface == front))
            .flat_map(|panel| controls(panel))
            .collect();
        let now = all.iter().position(|control| match field {
            Some(field) => control.stop.id == field,
            None => Some(&control.stop) == stop.as_ref(),
        });
        // Without a place yet, it starts with the browser's own screen.
        let first = all.iter().position(|control| control.stop.surface == screen).unwrap_or(0);
        let mut next = if is_back {
            all[..now.unwrap_or(first)].iter().rev().find(|control| !control.is_passed)
        } else {
            let from = now.map_or(first, |now| now + 1);
            all[from..].iter().find(|control| !control.is_passed)
        };
        if next.is_none() && (front.is_some() || !self.shows_page()) {
            let mut around = all.iter().filter(|control| !control.is_passed);
            next = if is_back { around.next_back() } else { around.next() };
        }
        match next {
            Some(control) => self.stop_at(control.stop.clone()),
            None => self.leave_interface(),
        }
    }

    /// Goes to the one beside among those that belong together.
    fn step_among(&mut self, stop: &Stop, is_back: bool) -> bool {
        let Some(panel) = self.panel(stop.surface) else { return false };
        let mut all = controls(panel);
        let Some(role) = all.iter().find(|control| control.stop == *stop).map(|one| one.role.clone()) else {
            return false;
        };
        if role != "radio" && role != "tab" {
            return false;
        }
        all.retain(|control| control.role == role);
        let at = all.iter().position(|control| control.stop == *stop).unwrap_or(0);
        let by = if is_back { all.len() - 1 } else { 1 };
        let next = all.swap_remove((at + by) % all.len()).stop;
        self.stop_at(next.clone());
        if role == "radio" {
            self.activate(&next);
        }
        true
    }

    /// Gives the keys back to the page.
    fn leave_interface(&mut self) {
        self.finish_composing();
        (self.typing, self.stops.window, self.is_stale) = (None, None, true);
    }

    /// Does what a click on a control does.
    fn activate(&mut self, stop: &Stop) {
        let command = self.panel(stop.surface).and_then(|panel| panel.command_of(&stop.id));
        match (command, stop.id.strip_prefix("tab-").and_then(|id| id.parse().ok())) {
            (Some(command), _) => self.run(command),
            (_, Some(tab)) => self.run(Command::SelectTab(tab)),
            _ => self.control(&stop.id),
        }
    }

    /// Takes a key that is for going through the interface, or for the control
    /// that has the keys. Returns whether it was one.
    pub(super) fn stop_key(&mut self, key: &Key) -> bool {
        self.settle_stops();
        let held = key.modifiers;
        let is_plain = !held.control && !held.alt && !held.meta;
        if key.key == "F6" && is_plain && !self.has_front() && !self.is_page_in_use() {
            self.leave_interface();
            return true;
        }
        if key.key == "Tab" && is_plain && !self.is_page_in_use() {
            self.step(held.shift);
            return true;
        }
        let Some(stop) = self.stop().cloned() else {
            // The page behind does not get what is typed.
            let is_open = self.has_front() && self.sheet().is_none() && self.typing.is_none();
            if is_open && key.key == "Escape" {
                self.run(Command::Done);
            }
            return is_open && Shortcut::command(key).is_none();
        };
        if !self.panel(stop.surface).is_some_and(|panel| panel.has(&stop.id)) {
            // What it did took it away.
            let place = if self.has_front() { &mut self.stops.front } else { &mut self.stops.window };
            *place = None;
            return false;
        }
        match key.key.as_str() {
            _ if !is_plain => return false,
            // Whoever holds a key down does not want it again and again.
            "Enter" | " " if key.repeat => {}
            "Enter" | " " => self.activate(&stop),
            "ArrowRight" | "ArrowDown" => return self.step_among(&stop, false) || self.has_front(),
            "ArrowLeft" | "ArrowUp" => return self.step_among(&stop, true) || self.has_front(),
            "Delete" | "Backspace" => {
                if let Some(tab) = stop.id.strip_prefix("tab-").and_then(|id| id.parse().ok()) {
                    self.run(Command::CloseTab(Some(tab)));
                    let id = format!("tab-{}", self.tabs.active().id);
                    self.stops.window = Some(Stop { id, ..stop });
                }
            }
            "Escape" if self.sheet().is_some() => return false,
            "Escape" if self.has_front() || self.shows_downloads => self.run(Command::Done),
            "Escape" if self.find.is_some() => self.run(Command::CloseFind),
            "Escape" => self.leave_interface(),
            "PageUp" | "PageDown" | "Home" | "End" if !self.shows_page() => return false,
            _ => return Shortcut::command(key).is_none(),
        }
        true
    }

    pub(super) fn forget_stops(&mut self) {
        self.stops = Stops::default();
    }

    /// Has the panels show which control has the keys.
    pub(super) fn mark_stop(&mut self) {
        self.settle_stops();
        let stop = self.stop().cloned();
        for panel in self.panels() {
            panel.stop =
                stop.as_ref().filter(|stop| stop.surface == panel.surface).map(|stop| stop.id.clone());
        }
    }
}
