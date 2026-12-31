//! What screen readers get to know of a window, and do in it.

use super::stepping::Stop;
use super::{Browser, Overlay};
use crate::accessible::{Act, Place, SurfaceId, Updates, Window};
use crate::pages::Order;
use crate::ui::Panel;
use spook_engine::Modifiers;
use spook_engine::accessibility::Id;

impl Browser {
    /// The panels that show now, in the order that they are read.
    pub(super) fn panels(&mut self) -> Vec<&mut Panel> {
        let (has_bar, shows_page) = (self.has_bar(), self.shows_page());
        let mut panels = vec![&mut self.strip, &mut self.header];
        if has_bar {
            panels.push(&mut self.bar);
        }
        if !shows_page {
            panels.push(&mut self.screen);
        }
        panels.extend(self.overlays.iter_mut().map(|(_, panel)| panel));
        panels.extend(self.popup.as_mut().map(|shown| &mut shown.panel));
        panels.extend(self.menu.as_mut().map(|(_, panel)| panel));
        panels
    }

    /// Where what the user types goes: a panel and an element in it. `None` if
    /// that is the page.
    fn focus_in_panels(&mut self) -> Option<(SurfaceId, Option<String>)> {
        if let Some((menu, panel)) = &self.menu {
            let place = menu.chosen.map_or_else(|| "items".to_owned(), |index| format!("item-{index}"));
            return Some((panel.surface, Some(place)));
        }
        if let Some(focus) = self.focus_in_popup() {
            return Some(focus);
        }
        if let Some(typing) = &self.typing {
            // The suggestion that was gone to is what Enter opens.
            if let Some((_, panel)) = self.overlays.iter().find(|(kind, _)| *kind == Overlay::Suggestions)
                && typing.chosen > 0
            {
                return Some((panel.surface, Some(format!("do-{}", typing.chosen))));
            }
            let field = typing.field.id();
            let has_field = |panel: &mut &mut Panel| panel.has(field);
            let surface = self
                .panels()
                .into_iter()
                .find_map(|mut panel| has_field(&mut panel).then_some(panel.surface));
            return Some((surface?, Some(field.to_owned())));
        }
        if let Some(Stop { surface, id }) = self.stop().cloned() {
            return Some((surface, Some(id)));
        }
        let is_sheet = |kind: &Overlay| matches!(kind, Overlay::Sheet(_));
        if let Some((_, panel)) = self.overlays.iter().find(|(kind, _)| is_sheet(kind)) {
            return Some((panel.surface, None));
        }
        (!self.shows_page()).then_some((self.screen.surface, None))
    }

    /// How the window is now, but for what only the system knows, and what
    /// changed in the interface since the last time. `None` if that is about to
    /// be drawn first.
    pub fn accessible(&mut self) -> Option<(Window, Updates)> {
        if self.is_stale {
            return None;
        }
        let focus = self.focus_in_panels();
        let page = self.shows_page().then_some(self.tabs.active().id);
        let [left, top, ..] = self.page_rect();
        let id = self.id;
        let size = [self.size.0, self.size.1];
        let page =
            page.map(|surface| Place { surface, corner: [left, top], zoom: self.zoom(), is_page: true });
        let mut updates = Vec::new();
        let mut surfaces = Vec::new();
        for panel in self.panels() {
            let focus = focus.as_ref().filter(|(surface, _)| *surface == panel.surface);
            let update = panel.read(focus.and_then(|(_, name)| name.as_deref()));
            updates.extend(update.map(|update| (panel.surface, vec![update])));
            let [x, y, ..] = panel.rect;
            surfaces.push(Place { surface: panel.surface, corner: [x, y], zoom: 1.0, is_page: false });
        }
        // What is over the page is read after it.
        let before = surfaces.len()
            - self.overlays.len()
            - usize::from(self.menu.is_some())
            - usize::from(self.popup.is_some());
        let focus = focus.map(|(surface, _)| surface).or(page.map(|page| page.surface));
        surfaces.splice(before..before, page);
        Some((Window { id, size, surfaces, focus, ..Window::default() }, updates))
    }

    /// Has the panels say everything again.
    pub fn forget_accessible(&mut self) {
        self.panels().into_iter().for_each(Panel::forget_read);
    }

    /// Does something for the user in the interface or in the page. Returns
    /// whether it is in this window.
    pub fn assist(&mut self, surface: SurfaceId, id: Id, act: &Act) -> bool {
        if self.tabs.get(surface).is_some() {
            self.send(Order::Assist(surface, id, act.clone()));
            return true;
        }
        let Some(panel) = self.panels().into_iter().find(|panel| panel.surface == surface) else {
            return false;
        };
        let place = panel.center_of(id);
        let control = place.and_then(|(x, y)| panel.id_at(x, y));
        match act {
            Act::Focus => {
                if let Some(id) = control.filter(|id| !id.starts_with("item-")) {
                    self.stop_at(Stop { surface, id });
                }
            }
            Act::Press => {
                let Some((x, y)) = place else { return true };
                let (mouse, modifiers) = (self.mouse, Modifiers::default());
                self.mouse_moved(x, y, modifiers);
                self.mouse_pressed(0, modifiers);
                self.mouse_released(0, modifiers);
                self.mouse_moved(mouse.0, mouse.1, modifiers);
            }
            Act::Write(text) => {
                self.assist(surface, id, &Act::Focus);
                self.replace_typed(text);
            }
            #[cfg(any(target_os = "macos", test))]
            Act::StepRange { .. } => {}
            Act::Reveal | Act::SetValue(_) | Act::Select(_) => {}
        }
        true
    }
}
