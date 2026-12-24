//! The menus of a window.

use super::{Browser, without_scheme};
use crate::commands::Command;
use crate::pages::TabId;
use crate::ui::menu::{Item, Menu, WIDTH};
use crate::ui::{Panel, Screen, header};
use spook_engine::{Choice, ChoiceRequest, Context, Url};

/// Nobody searches for more letters than this.
const MAX_SEARCH: usize = 500;

/// The start of a text, with at most so many letters.
fn shortened(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

impl Browser {
    pub(super) fn open_menu(&mut self) {
        let has_page = self.tabs.active().screen.is_none();
        let can_reopen = !self.space.closed.borrow().is_empty();
        let has_bar = self.shared.settings.borrow().shows_bookmarks;
        let bar = if has_bar { "Hide Bookmarks Bar" } else { "Show Bookmarks Bar" };
        let items = vec![
            Item::new("New Tab", Command::NewTab),
            Item::new("New Window", Command::NewWindow { is_private: false }),
            Item::new("New Private Window", Command::NewWindow { is_private: true }),
            Item::new("Reopen Closed Tab", Command::ReopenTab).enabled(can_reopen),
            Item::new("Spaces…", Command::SpacesMenu).enabled(!self.is_private),
            Item::Line,
            Item::new("Find in Page…", Command::Find).enabled(self.shows_page()),
            Item::new("Print…", Command::Print).enabled(self.shows_page()),
            Item::new("Save as PDF…", Command::SavePages).enabled(self.shows_page()),
            Item::new("Zoom In", Command::ZoomIn).enabled(has_page),
            Item::new("Zoom Out", Command::ZoomOut).enabled(has_page),
            Item::new("Actual Size", Command::ZoomReset).enabled(has_page && self.zoom() != 1.0),
            Item::new("Full Screen", Command::FullScreen),
            Item::Line,
            Item::new("History", Command::Screen(Screen::History)),
            Item::new("Bookmarks", Command::Screen(Screen::Bookmarks)),
            Item::new("Downloads", Command::Screen(Screen::Downloads)),
            Item::new(bar, Command::ToggleBookmarks),
            Item::Line,
            Item::new("Settings", Command::Screen(Screen::Settings)),
            Item::new("Quit Spook", Command::Quit),
        ];
        let [x, y, width, height] = self.header.rect;
        let mut menu = Menu::new((x + width - 6.0 - WIDTH, y + height - 4.0), items);
        menu.button = Some("menu");
        self.show_menu(menu);
    }

    pub(super) fn open_tab_menu(&mut self, id: TabId, at: (f32, f32)) {
        let Some(tab) = self.tabs.get(id) else { return };
        let is_page = tab.screen.is_none();
        let (label, pin) = if tab.is_pinned { ("Unpin Tab", false) } else { ("Pin Tab", true) };
        let is_column = self.column().is_some();
        let place = if is_column { "Put Tabs Along the Top" } else { "Put Tabs at the Side" };
        let has_others = self.tabs.iter().any(|tab| tab.id != id && !tab.is_pinned);
        let items = vec![
            Item::new("Reload", Command::ReloadTab(id)).enabled(is_page),
            Item::new("Duplicate", Command::DuplicateTab(id)).enabled(is_page),
            Item::new(label, Command::PinTab(id, pin)),
            Item::new(place, Command::Column(None)),
            Item::new("Move to New Window", Command::PartTab(Some(id))).enabled(self.tabs.len() > 1),
            Item::new("Merge All Windows", Command::MergeWindows),
            Item::Line,
            Item::new("Close Tab", Command::CloseTab(Some(id))),
            Item::new("Close Other Tabs", Command::CloseOtherTabs(id)).enabled(has_others),
            Item::new("Reopen Closed Tab", Command::ReopenTab)
                .enabled(!self.space.closed.borrow().is_empty()),
        ];
        self.show_menu(Menu::new(at, items));
    }

    /// The menu for what is at a place in the page.
    pub(super) fn open_page_menu(&mut self, at: (f32, f32), context: Context) {
        let Context { link, picture, is_editable, selection } = context;
        let mut items = Vec::new();
        if let Some(link) = link {
            items.extend([
                Item::new("Open Link in New Tab", Command::Open(link.clone(), false)),
                Item::new("Download Link", Command::Download(link.clone())),
                Item::new("Copy Link", Command::CopyText(link.into())),
                Item::Line,
            ]);
        }
        if let Some(picture) = picture.filter(|url| url.scheme() != "data") {
            items.extend([
                Item::new("Open Picture in New Tab", Command::Open(picture.clone(), false)),
                Item::new("Download Picture", Command::Download(picture.clone())),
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
            let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
            items.push(Item::new("Copy", Command::CopyText(text)));
            if !words.is_empty() && words.chars().count() <= MAX_SEARCH {
                let engine = self.shared.settings.borrow().engine;
                let label = format!("Search for “{}”", shortened(&words, 18));
                items.push(Item::new(&label, Command::Open(engine.search(&words), true)));
            }
            items.push(Item::Line);
        }
        let state = &self.tabs.active().state;
        items.extend([
            Item::new("Back", Command::Back).enabled(state.can_go(-1)),
            Item::new("Forward", Command::Forward).enabled(state.can_go(1)),
            Item::new("Reload", Command::Reload),
            Item::Line,
            Item::new("Print…", Command::Print).enabled(self.shows_page()),
            Item::new("View Source", Command::ViewSource).enabled(self.source().is_some()),
        ]);
        let [left, top, ..] = self.page_rect();
        self.show_menu(Menu::new((left + at.0, top + at.1), items));
    }

    /// The options of a `<select>`, below it or above it.
    pub(super) fn open_choices(&mut self, tab: TabId, request: ChoiceRequest) {
        if self.tabs.active().id != tab || !self.shows_page() || self.sheet().is_some() {
            return;
        }
        let mut chosen = None;
        let item = |(at, choice): (usize, Choice)| match choice {
            Choice::Group(name) => Item::Heading(name),
            Choice::Option { node, label, is_enabled, is_chosen } => {
                chosen = chosen.or(is_chosen.then_some(at));
                Item::new(&label, Command::Pick(tab, node)).enabled(is_enabled)
            }
        };
        let items: Vec<Item> = request.choices.into_iter().enumerate().map(item).collect();
        if items.is_empty() {
            return;
        }
        let widest = items.iter().map(|item| match item {
            Item::Entry { label, .. } => self.shared.text_width(label),
            _ => 0.0,
        });
        let widest = widest.fold(0.0, f32::max) + 34.0;
        let [left, top, _, height] = self.page_rect();
        let [x, y, wide, high] = request.area;
        let (from, to) = ((top + y).max(top), (top + y + high).min(top + height));
        let (above, below) = (from - 8.0, self.size.1 - to - 8.0);
        let mut menu = Menu::new((left + x, to + 4.0), items);
        (menu.width, menu.chosen, menu.is_moved) =
            (widest.clamp(wide.max(80.0), 420.0_f32.max(wide)), chosen, true);
        if menu.height() > below && above > below {
            menu.most = above;
            menu.at.1 = from - 4.0 - menu.height().min(above);
        } else {
            menu.most = below.max(100.0);
        }
        self.show_menu(menu);
    }

    /// The tabs that a page wanted to open on its own.
    pub(super) fn open_blocked_menu(&mut self) {
        let item =
            |url: &Url| Item::new(&format!("Open {}", without_scheme(url)), Command::Open(url.clone(), true));
        let items = self.tabs.active().blocked.iter().map(item).collect();
        let (x, wide) = header::field(self.pane_width());
        let [left, top, _, height] = self.header.rect;
        self.show_menu(Menu::new((left + x + wide - WIDTH, top + height - 4.0), items));
    }

    pub(super) fn show_menu(&mut self, menu: Menu) {
        self.is_stale = true;
        self.menu = Some((menu, Panel::new(self.shared.interface.sibling())));
    }

    /// Where a menu goes, so that all of it is in the window.
    pub(super) fn menu_rect(&self, menu: &Menu) -> [f32; 4] {
        let (width, height) =
            (menu.width.min(self.size.0 - 8.0), menu.height().min(menu.most).min(self.size.1 - 8.0));
        let x = menu.at.0.min(self.size.0 - width - 4.0).max(4.0);
        let y = menu.at.1.min(self.size.1 - height - 4.0).max(4.0);
        [x, y, width, height]
    }

    pub(super) fn menu_item_at(&mut self, x: f32, y: f32) -> Option<usize> {
        let (_, panel) = self.menu.as_mut()?;
        panel.id_at(x, y)?.strip_prefix("item-")?.parse().ok()
    }
}
