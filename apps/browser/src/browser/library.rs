//! The history, the bookmarks and the start page of a window.

use super::{Browser, Effect, Field, Typing};
use crate::bookmarks::{BookmarkId, Kind};
use crate::commands::Command;
use crate::edit::Edit;
use crate::history::{self, Seen};
use crate::pages::{TabId, Whose};
use crate::tabs::Tab;
use crate::ui::menu::{Item, Menu};
use crate::ui::{Html, Screen, downloads, library, start};
use spook_engine::{SiteData, Url};

/// How many rows the history shows at first, and with each "Show more".
const ROWS: usize = 150;
const SITES: usize = 8;
const HOUR: u64 = 60 * 60;

/// What the screens show, as finding it takes a moment.
#[derive(Default)]
pub struct Library {
    pub history_query: String,
    pub bookmarks_query: String,
    /// Which sites are looked for in the views of the settings.
    pub sites_query: String,
    /// What sites have stored, once that is known.
    pub stored: Option<Vec<SiteData>>,
    rows: usize,
    /// What was found, and for what.
    found: Vec<Seen>,
    found_for: Option<(String, u64, usize)>,
    sites: Vec<Url>,
    sites_for: Option<u64>,
}

impl Browser {
    pub(super) fn prepare_library(&mut self) {
        let history = self.space.history.borrow();
        let library = &mut self.library;
        match self.tabs.active().screen {
            Some(Screen::History) => {
                let rows = library.rows.max(ROWS);
                let wanted = (library.history_query.clone(), history.revision(), rows);
                if library.found_for.as_ref() != Some(&wanted) {
                    let words = history::words(&wanted.0);
                    library.found = history.find(&words).into_iter().take(rows + 1).cloned().collect();
                    library.found_for = Some(wanted);
                }
            }
            Some(Screen::Start) if !self.is_private && library.sites_for != Some(history.revision()) => {
                library.sites = history.top_sites(SITES);
                library.sites_for = Some(history.revision());
            }
            _ => {}
        }
    }

    pub(super) fn library_html(&self, out: &mut Html, screen: Screen) {
        let library = &self.library;
        match screen {
            Screen::Start => {
                let look = start::Look {
                    is_private: self.is_private,
                    sites: &library.sites,
                    knows_risks: self.shared.settings.borrow().knows_risks,
                };
                start::html(out, self.theme, &look);
            }
            Screen::History => {
                let rows = library.rows.max(ROWS);
                let look = library::HistoryLook {
                    query: &library.history_query,
                    words: &history::words(&library.history_query),
                    found: &library.found[..library.found.len().min(rows)],
                    has_more: library.found.len() > rows,
                    now: history::now(),
                    offset: self.shared.offset(),
                };
                library::history(out, self.theme, &look);
            }
            Screen::Settings | Screen::Sites | Screen::Permissions => self.settings_html(out, screen),
            Screen::Downloads => {
                downloads::page(out, self.theme, &self.shared.downloads.borrow(), self.whose());
            }
            Screen::Bookmarks => {
                let words = history::words(&library.bookmarks_query);
                let all = self.space.bookmarks.borrow();
                library::bookmarks(out, self.theme, &all, &library.bookmarks_query, &words);
            }
        }
    }

    pub(super) fn show_screen(&mut self, screen: Screen) {
        // The settings are in one tab with the views that they lead to.
        let whole = |screen: Screen| screen.parent().unwrap_or(screen);
        let shows = |tab: &&Tab| tab.screen.is_some_and(|open| whole(open) == whole(screen));
        let known = Some(self.tabs.active()).filter(shows).or_else(|| self.tabs.iter().find(shows));
        if let Some((id, open)) = known.map(|tab| (tab.id, tab.screen)) {
            if open != Some(screen) {
                self.change_view(id, screen);
            }
            return self.select(id);
        }
        // An empty tab is there to be used.
        let tab = self.tabs.active_mut();
        if tab.screen == Some(Screen::Start) && tab.state.visits.is_empty() {
            tab.screen = Some(screen);
            self.typing = None;
            self.show();
        } else {
            let opener = tab.id;
            let id = self.add_tab(Some(screen), Some(opener));
            self.select(id);
        }
    }

    /// Goes to another part of the settings, which starts at its top.
    fn change_view(&mut self, id: TabId, screen: Screen) {
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.screen = Some(screen);
        }
        self.library.sites_query.clear();
        self.screen.scroll_by(f32::MIN);
        self.forget_stops();
    }

    // History.

    pub(super) fn show_more_history(&mut self) {
        self.library.rows = self.library.rows.max(ROWS) + ROWS;
    }

    pub(super) fn open_clear_menu(&mut self) {
        let since = |time: u64| Command::ClearHistory(history::now().saturating_sub(time));
        let items = vec![
            Item::new("The Last Hour", since(HOUR)),
            Item::new("The Last Day", since(24 * HOUR)),
            Item::new("The Last Week", since(7 * 24 * HOUR)),
            Item::Line,
            Item::new("All History", Command::ClearHistory(0)),
        ];
        self.show_menu(Menu::new(self.mouse, items));
    }

    // Bookmarks.

    /// Keeps the page of the active tab, or changes how it is kept.
    pub(super) fn bookmark_page(&mut self) {
        let tab = self.tabs.active();
        let Some(url) = tab.url().cloned() else { return };
        let title = tab.title().to_owned();
        let known = self.space.bookmarks.borrow().of(&url).map(|one| one.id);
        let id = known.unwrap_or_else(|| self.space.bookmarks.borrow_mut().add(&title, Kind::Page(url)));
        self.edit_bookmark(id);
        self.is_new_bookmark = known.is_none();
    }

    pub(super) fn edit_bookmark(&mut self, id: BookmarkId) {
        let title = self.space.bookmarks.borrow().get(id).map(|one| one.title.clone());
        if let Some(title) = title {
            (self.editing, self.is_new_bookmark) = (Some(id), false);
            self.typing = Some(Typing::new(Field::BookmarkName, Edit::selected(&title)));
        }
    }

    pub(super) fn new_folder(&mut self) {
        let id = self.space.bookmarks.borrow_mut().add("New folder", Kind::Folder(Vec::new()));
        self.edit_bookmark(id);
    }

    pub(super) fn open_bookmark_menu(&mut self, id: BookmarkId) {
        let bookmarks = self.space.bookmarks.borrow();
        let Some(one) = bookmarks.get(id) else { return };
        let mut items = Vec::new();
        if let Some(url) = one.url() {
            items.push(Item::new("Open in New Tab", Command::Open(url.clone(), false)));
            items.push(Item::new("Copy Address", Command::CopyText(url.to_string())));
            items.push(Item::Line);
        }
        items.extend([
            Item::new("Edit…", Command::EditBookmark(id)),
            Item::new("Put in Folder…", Command::FoldersMenu(id)),
            Item::new("Move Up", Command::MoveBookmark(id, -1)),
            Item::new("Move Down", Command::MoveBookmark(id, 1)),
            Item::Line,
            Item::new("Delete", Command::DeleteBookmark(id)),
        ]);
        drop(bookmarks);
        self.show_menu(Menu::new(self.mouse, items));
    }

    /// The folders that a bookmark can be in.
    pub(super) fn open_folders_menu(&mut self, id: BookmarkId) {
        let bookmarks = self.space.bookmarks.borrow();
        let mut items = vec![Item::new("No Folder", Command::PutBookmark(id, None))];
        for (depth, one) in bookmarks.walk() {
            if one.url().is_none() && bookmarks.can_be_in(id, one.id) {
                let name = format!("{}{}", "\u{2003}".repeat(depth), one.name());
                items.push(Item::new(&name, Command::PutBookmark(id, Some(one.id))));
            }
        }
        drop(bookmarks);
        self.show_menu(Menu::new(self.mouse, items));
    }

    /// What is in a folder of the bar.
    pub(super) fn open_folder_menu(&mut self, id: BookmarkId) {
        let bookmarks = self.space.bookmarks.borrow();
        let Some(Kind::Folder(inside)) = bookmarks.get(id).map(|one| &one.kind) else { return };
        let item = |one: &crate::bookmarks::Bookmark| match one.url() {
            Some(url) => Item::new(one.name(), Command::Go(url.clone())),
            None => Item::new(&format!("{} ›", one.name()), Command::FolderMenu(one.id)),
        };
        let mut items: Vec<Item> = inside.iter().map(item).collect();
        if items.is_empty() {
            items.push(Item::new("Nothing in here", Command::Menu).enabled(false));
        }
        drop(bookmarks);
        self.show_menu(Menu::new(self.mouse, items));
    }

    /// Takes in a file with bookmarks from another browser.
    pub fn import_history(&mut self, bytes: &[u8]) {
        let count = self.space.history.borrow_mut().import(bytes);
        self.say(match count {
            0 => "There is no history in this file".to_owned(),
            1 => "One page was imported".to_owned(),
            _ => format!("{count} pages were imported"),
        });
    }

    pub fn import_bookmarks(&mut self, html: &str) {
        let count = self.space.bookmarks.borrow_mut().import(html);
        self.say(match count {
            0 => "There are no bookmarks in this file".to_owned(),
            1 => "One bookmark was imported".to_owned(),
            _ => format!("{count} bookmarks were imported"),
        });
    }

    pub(super) fn run_library(&mut self, command: Command) {
        match command {
            Command::Screen(screen) => self.show_screen(screen),
            Command::Forget(address) => self.space.history.borrow_mut().remove(&address),
            Command::ClearMenu => self.open_clear_menu(),
            Command::ClearHistory(since) => {
                self.space.history.borrow_mut().clear_since(since);
                // They tell where the user was, too.
                let whose = Whose::Space(self.space.id);
                self.shared.downloads.borrow_mut().clear_since(whose, since);
            }
            Command::ImportHistory => self.effects.push(Effect::ImportHistory),
            Command::MoreHistory => self.show_more_history(),
            Command::BookmarkPage => self.bookmark_page(),
            Command::EditBookmark(id) => self.edit_bookmark(id),
            Command::BookmarkMenu(id) => self.open_bookmark_menu(id),
            Command::FolderMenu(id) => self.open_folder_menu(id),
            Command::FoldersMenu(id) => self.open_folders_menu(id),
            Command::MoveBookmark(id, by) => self.space.bookmarks.borrow_mut().shift(id, by),
            Command::PutBookmark(id, folder) => self.space.bookmarks.borrow_mut().put_in(id, folder),
            Command::DeleteBookmark(id) => {
                self.space.bookmarks.borrow_mut().remove(id);
                if self.editing == Some(id) {
                    (self.editing, self.typing) = (None, None);
                }
            }
            Command::NewFolder => self.new_folder(),
            Command::ImportBookmarks => self.effects.push(Effect::ImportBookmarks),
            Command::ExportBookmarks => {
                self.effects.push(Effect::ExportBookmarks(self.space.bookmarks.borrow().to_html()));
            }
            Command::ToggleBookmarks => {
                self.choose(|settings| settings.shows_bookmarks = !settings.shows_bookmarks);
            }
            Command::KnowRisks => self.choose(|settings| settings.knows_risks = true),
            command => self.run_downloads(command),
        }
    }
}
