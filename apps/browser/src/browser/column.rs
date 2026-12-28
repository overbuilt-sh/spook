//! The column at the side that has the tabs, if the user chose that.

use super::{Browser, Effect, Held, MARGIN, NOTICE_STYLE, Overlay};
use crate::pages::{Order, TabId};
use crate::ui::Html;
use crate::ui::column::{self, Column};

impl Browser {
    pub(super) fn column(&self) -> Option<Column> {
        let settings = self.shared.settings.borrow();
        let width = settings.column.unwrap_or(column::USUAL);
        settings.has_column.then(|| Column::new(width, settings.has_icons_only, self.size, self.title_bar))
    }

    /// Where the mouse is in the direction that the tabs go.
    pub(super) fn along(&self) -> f32 {
        if self.column().is_some() { self.mouse.1 } else { self.mouse.0 }
    }

    /// Where what belongs to the space opens.
    pub(super) fn below_space(&self) -> (f32, f32) {
        match self.column() {
            Some(column) => column.below_space(),
            None => (self.title_bar.inset - 6.0, self.title_bar.height - 3.0),
        }
    }

    /// Whether the window goes along with the mouse from a point without a
    /// control.
    pub(super) fn moves_window(&self, x: f32, y: f32) -> bool {
        match self.column() {
            Some(_) => y < MARGIN || self.strip.contains(x, y) || self.header.contains(x, y),
            None => y < self.title_bar.height,
        }
    }

    pub(super) fn is_at_edge(&self, x: f32, _: f32) -> bool {
        matches!(self.held, Some(Held::Edge(_))) || self.column().is_some_and(|column| column.is_edge(x))
    }

    pub(super) fn press_edge(&mut self, x: f32, count: u32) {
        let Some(column) = self.column() else { return };
        self.typing = None;
        if count == 2 {
            self.run(crate::commands::Command::ToggleIcons);
        } else {
            self.held = Some(Held::Edge(x - column.width));
        }
    }

    pub(super) fn drag_edge(&mut self, x: f32) {
        let before = self.column();
        {
            let mut settings = self.shared.settings.borrow_mut();
            let width = column::width_at(x);
            settings.has_icons_only = width.is_none();
            settings.column = width.or(settings.column);
        }
        if self.column() != before {
            self.is_stale = true;
            self.send(Order::Area(self.id, self.area()));
        }
    }

    /// Has the other windows know how wide the column is now, and the disk.
    pub(super) fn let_go_of_edge(&mut self) {
        if matches!(self.held, Some(Held::Edge(_))) {
            self.held = None;
            self.effects.push(Effect::SettingsChanged);
        }
    }

    /// The tab whose icon the mouse is at.
    fn tab_at_mouse(&self) -> Option<TabId> {
        let (x, y) = self.mouse;
        let places = self.places();
        let y = y - places.left;
        if self.held.is_some() || self.menu.is_some() || !self.strip.contains(x, y) {
            return None;
        }
        let is_in = |(top, high): &(f32, f32)| (*top..top + high).contains(&(y + self.scroll));
        let index = places.tabs.iter().position(is_in).filter(|_| (0.0..places.room).contains(&y))?;
        self.tabs.iter().nth(index).map(|tab| tab.id)
    }

    /// The name of a tab, next to its icon.
    pub(super) fn name_of_icon(&self) -> Option<(Overlay, Html, [f32; 4])> {
        let column = self.column().filter(|column| column.is_small)?;
        let id = self.tab_at_mouse()?;
        let places = self.places();
        let top = places.left + places.tabs[self.tabs.position(id)?].0 - self.scroll;
        let title = self.tabs.get(id)?.title();
        let room = self.size.0 - column.width - 2.0 * MARGIN;
        let wide = (self.shared.text_width(title) + 36.0).min(320.0).min(room).ceil();
        let mut html = Html::default();
        html.add(&self.theme.head(NOTICE_STYLE)).add("<div class=cut aria-hidden=true>").say(title).end();
        Some((Overlay::Name, html, [column.width + 2.0, top - 2.0, wide, 36.0]))
    }
}
