//! What opens next to controls of pages.

use super::Browser;
use crate::pages::{Order, TabId};
use crate::ui::calendar::Calendar;
use crate::ui::colors::Colors;
use crate::ui::offers::Offers;
use crate::ui::popup::{Outcome, Popup};
use crate::ui::{Html, Panel};
use spook_compositor::Canvas;
use spook_engine::{Key, PickerKind, PickerRequest, Problem};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct Shown {
    popup: Popup,
    tab: TabId,
    /// The control in the window.
    beside: [f32; 4],
    pub panel: Panel,
    /// The element that the mouse holds.
    held: Option<String>,
    /// What the page has to hear a last time.
    given: Option<String>,
}

impl Shown {
    pub fn is_over(&self, x: f32, y: f32) -> bool {
        self.popup.is_modal() || self.panel.contains(x, y)
    }
}

/// The longest message that a page can show, in letters.
const MOST_TEXT: usize = 400;

impl Browser {
    /// Opens a calendar or colors for a control.
    pub(super) fn open_picker(&mut self, tab: TabId, request: &PickerRequest) {
        let picker = &request.picker;
        let popup = match picker.kind {
            PickerKind::Color => {
                let offers = picker.offers.iter().map(|offer| offer.value.clone());
                Popup::Colors(Colors::new(&picker.value, offers))
            }
            PickerKind::Text if picker.offers.is_empty() => {
                if matches!(self.popup, Some(Shown { popup: Popup::Offers(_), .. })) {
                    self.close_popup();
                }
                return;
            }
            PickerKind::Text => Popup::Offers(Offers::new(picker.offers.clone(), request.area[2] as f32)),
            _ => {
                let now =
                    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64);
                Popup::Calendar(Calendar::new(&request.picker, now + self.shared.offset()))
            }
        };
        self.open_popup(tab, popup, request.area);
    }

    /// Says what is wrong with a control.
    pub(super) fn show_problem(&mut self, tab: TabId, problem: &Problem) {
        let mut message: String = problem.message.chars().take(MOST_TEXT).collect();
        if message.len() < problem.message.len() {
            message.push('…');
        }
        self.open_popup(tab, Popup::Problem(message), problem.area);
    }

    fn open_popup(&mut self, tab: TabId, popup: Popup, area: [i32; 4]) {
        if self.tabs.active().id != tab || !self.shows_page() || self.sheet().is_some() {
            return;
        }
        self.close_popup();
        let [left, top, _, height] = self.page_rect();
        let [x, y, wide, high] = area.map(|length| length as f32);
        let from = (top + y).clamp(top, top + height);
        let to = (top + y + high).clamp(top, top + height);
        self.popup = Some(Shown {
            popup,
            tab,
            beside: [left + x, from, wide, to - from],
            panel: Panel::new(self.shared.interface.sibling()),
            held: None,
            given: None,
        });
        self.is_stale = true;
    }

    /// Closes what is open. The page hears what was chosen last.
    pub(super) fn close_popup(&mut self) {
        let Some(shown) = self.popup.take() else { return };
        self.is_stale = true;
        if let Some(value) = shown.given {
            self.send(Order::Give(shown.tab, value, true));
        }
    }

    fn follow_popup(&mut self, outcome: Outcome) {
        self.is_stale = true;
        let Some(shown) = &mut self.popup else { return };
        if let Some(value) = outcome.value
            && shown.given.as_ref() != Some(&value)
        {
            shown.given = Some(value.clone());
            let tab = shown.tab;
            if !outcome.closes {
                self.send(Order::Give(tab, value, false));
            }
        }
        if outcome.closes {
            self.close_popup();
        }
    }

    /// Returns whether the key was for what is open.
    pub(super) fn popup_key(&mut self, key: &Key) -> bool {
        let Some(shown) = &mut self.popup else { return false };
        let is_command = key.modifiers.meta || key.modifiers.control;
        if is_command || !shown.popup.takes(&key.key) {
            if !shown.popup.is_modal() && !(shown.popup.stays(&key.key) && !is_command) {
                self.close_popup();
            }
            return false;
        }
        let outcome = shown.popup.key(&key.key, key.modifiers.shift);
        self.follow_popup(outcome);
        true
    }

    /// Returns whether text that was pasted or dictated was for what is open.
    pub(super) fn write_popup(&mut self, text: &str) -> bool {
        let Some(shown) = self.popup.as_mut().filter(|shown| shown.popup.is_modal()) else { return false };
        let outcome = shown.popup.write(text);
        self.follow_popup(outcome);
        true
    }

    /// Returns whether the wheel was over a list that moves with it.
    pub(super) fn scroll_popup(&mut self, by: f32) -> bool {
        let (x, y) = self.mouse;
        let Some(shown) = self.popup.as_mut().filter(|shown| shown.panel.contains(x, y)) else {
            return false;
        };
        let Popup::Offers(offers) = &mut shown.popup else { return false };
        offers.scroll(by);
        self.is_stale = true;
        true
    }

    fn point_popup(&mut self, id: &str) {
        let (x, y) = self.mouse;
        let Some(shown) = &mut self.popup else { return };
        let Some([left, top, width, height]) = shown.panel.rect_of(id) else { return };
        let part = |at: f32, length: f32| (at / length.max(1.0)).clamp(0.0, 1.0);
        let outcome = shown.popup.press(id, [part(x - left, width), part(y - top, height)]);
        self.follow_popup(outcome);
    }

    /// Returns whether the mouse is only for what is open.
    pub(super) fn popup_moved(&mut self) -> bool {
        let (x, y) = self.mouse;
        let Some(shown) = &mut self.popup else { return false };
        let is_over = shown.panel.contains(x, y);
        if let Some(id) = shown.held.clone().filter(|id| shown.popup.is_dragged(id)) {
            self.point_popup(&id);
            return true;
        }
        shown.panel.point(is_over.then_some((x, y)));
        self.is_stale |= shown.panel.needs_drawing();
        is_over || shown.popup.is_modal()
    }

    pub(super) fn popup_pressed(&mut self, button: u8) -> bool {
        let (x, y) = self.mouse;
        let Some(shown) = &mut self.popup else { return false };
        if !shown.panel.contains(x, y) {
            // The page gets what is pressed next to a message.
            let is_modal = shown.popup.is_modal();
            self.close_popup();
            return is_modal;
        }
        if button == 0 {
            shown.held = shown.panel.id_at(x, y);
            if let Some(id) = shown.held.clone().filter(|id| shown.popup.is_dragged(id)) {
                self.point_popup(&id);
            }
        }
        true
    }

    pub(super) fn popup_released(&mut self) -> bool {
        let (x, y) = self.mouse;
        let Some(shown) = &mut self.popup else { return false };
        let Some(held) = shown.held.take() else { return shown.panel.contains(x, y) };
        if !shown.popup.is_dragged(&held) && shown.panel.id_at(x, y).as_ref() == Some(&held) {
            self.point_popup(&held);
        }
        true
    }

    /// The element of the interface that the keys are on.
    pub(super) fn focus_in_popup(&self) -> Option<(crate::accessible::SurfaceId, Option<String>)> {
        let shown = self.popup.as_ref()?;
        let focused = shown.popup.focused();
        (shown.popup.is_modal() || focused.is_some()).then_some((shown.panel.surface, focused))
    }

    pub(super) fn draw_popup(&mut self, canvas: &mut dyn Canvas) {
        const SPACE: f32 = 6.0;
        const EDGE: f32 = 8.0;
        let Some(mut shown) = self.popup.take() else { return };
        let mut width = shown.popup.width().min(self.size.0 - 2.0 * EDGE);
        if let Popup::Problem(message) = &shown.popup {
            // As wide as its words are, if they fit into one line.
            let widest = message.lines().map(|line| self.shared.text_width(line)).fold(0.0, f32::max);
            width = width.min(widest + 52.0);
        }
        let [x, y, _, high] = shown.beside;
        let left = x.min(self.size.0 - EDGE - width).max(EDGE);
        let html = shown.popup.html(self.theme);
        let most = (self.size.1 - 2.0 * EDGE).max(1.0);
        let html = Html { text: html, ..Html::default() };
        shown.panel.show_all(html, [left, y + high + SPACE, width, most], self.scale);
        let height = shown.panel.rect[3];
        let below = y + high + SPACE;
        if below + height > self.size.1 - EDGE {
            // Above it, or as far down as there is room.
            let above = y - SPACE - height;
            shown.panel.rect[1] = if above >= EDGE { above } else { (self.size.1 - EDGE - height).max(EDGE) };
        }
        self.draw_floating(canvas, &mut shown.panel);
        self.popup = Some(shown);
    }
}
