//! Searching in a page, and in the documents inside of it.

use super::Page;
use crate::find::Search;
use crate::view::View;
use std::rc::Rc;

/// What a search in a page has found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Finding {
    /// The one that the user is at, from 1, or 0 if there is none.
    pub place: usize,
    pub count: usize,
}

fn all(view: &Rc<View>, list: &mut Vec<Rc<View>>) {
    list.push(view.clone());
    view.shown_children().iter().for_each(|(child, _)| all(child, list));
}

impl Page {
    fn views(&self) -> Vec<Rc<View>> {
        let mut views = Vec::new();
        all(&self.shown.view, &mut views);
        views
    }

    /// Marks all places in the page that have these words, and goes to the
    /// first one from what is seen. Empty text ends the search.
    pub fn find(&mut self, text: &str) -> Finding {
        let search = Search::new(text);
        let old = self.shown.view.search();
        if let (Some(old), Some(new)) = (&old, &search)
            && old.has_same_words(new)
        {
            return self.found();
        }
        let views = self.views();
        views.iter().for_each(|view| view.set_search(search.clone()));
        if search.is_none() {
            return Finding::default();
        }
        let first = views.iter().enumerate().find_map(|(at, view)| Some((at, view.first_find()?)));
        let first = first.or_else(|| Some((views.iter().position(|view| view.count_finds() > 0)?, 0)));
        self.go_to_find(&views, first);
        self.found()
    }

    /// Goes to the next find, or to the one before, and around at the ends.
    pub fn find_next(&mut self, forward: bool) -> Finding {
        let views = self.views();
        let search = self.shown.view.search().map(|search| Search { active: None, ..search });
        // Documents can have come since.
        for view in &views {
            if view.search().is_none() {
                view.set_search(search.clone());
            }
        }
        let Finding { place, count } = self.found();
        if count == 0 {
            return self.found();
        }
        let mut next = match (place, forward) {
            (0, true) => 0,
            (0, false) => count - 1,
            (place, true) => place % count,
            (place, false) => (place + count - 2) % count,
        };
        for (at, view) in views.iter().enumerate() {
            let own = view.count_finds();
            if next < own {
                self.go_to_find(&views, Some((at, next)));
                break;
            }
            next -= own;
        }
        self.found()
    }

    fn go_to_find(&mut self, views: &[Rc<View>], to: Option<(usize, usize)>) {
        self.shown.goal = None;
        for (at, view) in views.iter().enumerate() {
            let active = to.filter(|(own, _)| *own == at).map(|(_, index)| index);
            view.set_search(view.search().map(|search| Search { active, ..search }));
        }
        let Some((at, index)) = to else { return };
        let hidden = views[at].hidden_find(index);
        if let Some(node) = hidden {
            self.shown.reveal(node);
        }
        views[at].show_find(index);
        if hidden.is_some() {
            self.after_scripts();
        }
    }

    /// Whether there is a search in this document. Going elsewhere ends it.
    pub fn is_searched(&self) -> bool {
        self.shown.view.search().is_some()
    }

    /// What the search has found in the page as it is now.
    pub fn found(&self) -> Finding {
        if self.shown.view.search().is_none() {
            return Finding::default();
        }
        let mut found = Finding::default();
        for view in self.views() {
            let own = view.count_finds();
            if let Some(active) = view.search().and_then(|search| search.active).filter(|_| own > 0) {
                found.place = found.count + active.min(own - 1) + 1;
            }
            found.count += own;
        }
        found
    }
}
