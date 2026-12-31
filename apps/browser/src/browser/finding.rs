//! Searching in a page.

use super::{Browser, Field, Screen};
use crate::commands::Command;
use crate::pages::Order;
use spook_engine::Finding;

/// The search that a window shows.
pub(super) struct Find {
    pub query: String,
    /// What the page answered last.
    pub finding: Option<Finding>,
}

impl Browser {
    /// Opens the bar for the page, or goes to the search of a screen.
    fn open_find(&mut self) {
        match self.tabs.active().screen {
            Some(Screen::History) => return self.focus_field(Field::History),
            Some(Screen::Bookmarks) => return self.focus_field(Field::Bookmarks),
            Some(Screen::Sites) if self.library.stored.as_ref().is_some_and(|all| !all.is_empty()) => {
                return self.focus_field(Field::Sites);
            }
            Some(Screen::Permissions) if !self.space.sites.borrow().permissions.is_empty() => {
                return self.focus_field(Field::Sites);
            }
            _ if !self.shows_page() => return,
            _ => {}
        }
        if self.find.is_none() {
            // The last words are there again, selected.
            self.find = Some(Find { query: self.last_find.clone(), finding: None });
            self.look();
        }
        (self.editing, self.shows_downloads) = (None, false);
        self.focus_field(Field::Find);
    }

    pub(super) fn close_find(&mut self) {
        if let Some(find) = self.find.take() {
            self.last_find = find.query;
            self.send(Order::Find(self.tabs.active().id, String::new()));
            self.typing.take_if(|typing| typing.field == Field::Find);
            self.is_stale = true;
        }
    }

    pub(super) fn change_find(&mut self, query: String) {
        if let Some(find) = &mut self.find {
            find.query = query;
            self.look();
        }
    }

    fn look(&mut self) {
        if let Some(find) = &self.find {
            self.send(Order::Find(self.tabs.active().id, find.query.clone()));
        }
    }

    /// `None` is for a page that went elsewhere.
    pub(super) fn take_finding(&mut self, finding: Option<Finding>) {
        self.is_stale = true;
        match (&mut self.find, finding) {
            (Some(find), Some(finding)) => find.finding = Some(finding),
            _ => self.close_find(),
        }
    }

    pub(super) fn run_find(&mut self, command: &Command) {
        match command {
            Command::Find => self.open_find(),
            Command::CloseFind => self.close_find(),
            _ if self.find.is_none() => self.open_find(),
            _ => {
                let forward = *command == Command::FindNext;
                self.send(Order::FindNext(self.tabs.active().id, forward));
            }
        }
    }
}
