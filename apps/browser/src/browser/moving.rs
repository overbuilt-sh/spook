//! Tabs that are dragged, also from one window to another.

use super::{Browser, Effect, Held};
use crate::pages::TabId;
use crate::tabs::{Tab, Tabs};
use crate::ui::{Screen, strip};

/// How far the mouse has to go before a tab follows it.
const DRAG: f32 = 5.0;
/// How far above or below the strip a tab leaves it.
const PULL: f32 = 22.0;

/// A tab under the mouse, and where in it the mouse is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grip {
    pub tab: TabId,
    /// From the start of the tab, and from the edge of the window that the tabs
    /// are at.
    pub at: (f32, f32),
}

impl Browser {
    /// Takes hold of a tab at the mouse.
    pub(super) fn grip(&mut self, id: TabId) {
        let (x, y) = self.mouse;
        let places = self.places();
        let place = self.tabs.position(id).map_or(0.0, |at| places.tabs[at].0);
        let along = self.along() - places.left + self.scroll - place;
        let at = if self.column().is_some() { (x, along) } else { (along, y) };
        self.held = Some(Held::Tab { grip: Grip { tab: id, at }, from: self.along(), is_moving: false });
    }

    /// Has a tab that is held follow the mouse. It leaves the window with
    /// [`Effect::PullTab`].
    pub(super) fn move_held(&mut self) {
        let ((x, y), along) = (self.mouse, self.along());
        let (width, height) = match self.column() {
            Some(column) => (column.width, self.size.1),
            None => (self.size.0, self.title_bar.height),
        };
        let Some(Held::Tab { grip, from, is_moving }) = &mut self.held else { return };
        let is_out = y < -PULL || y > height + PULL || x < -PULL || x > width + PULL;
        *is_moving |= is_out || (along - *from).abs() > DRAG;
        if !*is_moving {
            return;
        }
        // The only tab has nowhere to go here, so the window goes along.
        if is_out || self.tabs.len() == 1 {
            let grip = *grip;
            (self.held, self.is_stale) = (None, true);
            self.effects.push(Effect::PullTab(grip));
        } else {
            self.drag_tab();
        }
    }

    pub(super) fn places(&self) -> strip::Places {
        match self.column() {
            Some(column) => column.places(&self.tabs),
            None => strip::Places::new(&self.tabs, self.size.0, self.title_bar),
        }
    }

    /// Where the tab that is dragged is.
    pub(super) fn dragged(&self) -> Option<(TabId, f32)> {
        let Some(Held::Tab { grip, is_moving: true, .. }) = &self.held else { return None };
        let places = self.places();
        let (_, width) = places.tabs[self.tabs.position(grip.tab)?];
        let at = if self.column().is_some() { grip.at.1 } else { grip.at.0 };
        // It may have been wider in another window.
        let x = self.along() - places.left + self.scroll - at.min(width);
        let most = self.scroll + places.room.min(places.width) - width;
        Some((grip.tab, x.clamp(self.scroll, most.max(self.scroll))))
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

    /// Where the mouse has to be in the window to be as it was in a tab, now that
    /// this is the first one.
    pub fn point_of(&self, grip: Grip) -> (f32, f32) {
        let (left, (x, y)) = (self.places().left, grip.at);
        if self.column().is_some() { (x, left + y) } else { (left + x, y) }
    }

    /// The place among the tabs that a point is at, if it is over them.
    pub fn place_at(&self, x: f32, y: f32) -> Option<usize> {
        let places = self.places();
        let (along, across, wide) = match self.column() {
            Some(column) => (y, x, column.width),
            None => (x, y, self.title_bar.height),
        };
        let is_over = (0.0..wide).contains(&across)
            && along >= places.left - PULL
            && along < places.left + places.room + PULL;
        let along = along - places.left + self.scroll;
        is_over.then(|| places.tabs.iter().filter(|(left, wide)| left + wide / 2.0 < along).count())
    }

    /// Takes a tab out of the window, and leaves its page as it is. A window
    /// always has one, so an empty one takes the place of the last.
    pub fn take_tab(&mut self, id: TabId) -> Option<Tab> {
        self.tabs.position(id)?;
        if self.tabs.len() == 1 {
            self.add_tab(Some(Screen::Start), None);
        }
        let was_active = self.tabs.active().id == id;
        let mut tab = self.tabs.remove(id)?;
        tab.opener = None;
        if was_active {
            self.select(self.tabs.active().id);
        }
        (self.held, self.is_stale) = (None, true);
        Some(tab)
    }

    /// Takes in a tab of another window with the same data, and shows it.
    pub fn put_tab(&mut self, tab: Tab, place: usize) {
        let id = tab.id;
        self.tabs.add(tab);
        self.tabs.move_to(id, place);
        self.select(id);
    }

    /// Makes a tab the only one, instead of those that nobody used.
    pub fn have_only(&mut self, mut tab: Tab) {
        let id = tab.id;
        tab.is_pinned = false;
        self.shared.pages.send(crate::pages::Order::Keep(id, false));
        let empty = std::mem::take(&mut self.tabs);
        self.tabs.add(tab);
        self.select(id);
        empty.into_list().iter().for_each(|tab| self.close_page(tab));
    }

    /// Goes on with a tab that was pulled out of another window.
    pub fn hold(&mut self, grip: Grip, x: f32, y: f32) {
        self.mouse = (x, y);
        self.held = Some(Held::Tab { grip, from: x, is_moving: true });
        self.drag_tab();
    }

    /// Takes all tabs out, as the window goes away.
    pub fn take_all(&mut self) -> Tabs {
        self.close_find();
        self.send(crate::pages::Order::Show(self.id, None));
        std::mem::take(&mut self.tabs)
    }

    /// Takes in all tabs of another window, after its own.
    pub fn put_all(&mut self, tabs: Tabs) {
        for mut tab in tabs.into_list() {
            tab.opener = None;
            self.tabs.add(tab);
        }
        self.is_stale = true;
    }
}
