//! Pages that open others, in the tabs of a browser.

use super::{NavigationKind, Page};
use spook_bindings::{Errand, NewTab, Post, Tab};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// What a page knows of others, whatever document it shows.
#[derive(Default)]
pub struct Tabs {
    own: Arc<Tab>,
    opener: Option<Arc<Tab>>,
    opened: RefCell<Vec<Arc<Tab>>>,
    /// Those that the host did not open yet.
    new: RefCell<Vec<NewTab>>,
    /// Whether the host opens any.
    pub is_on: Cell<bool>,
}

impl Tabs {
    pub fn own(&self) -> Option<Arc<Tab>> {
        self.is_on.get().then(|| self.own.clone())
    }

    pub fn known(&self) -> (Option<Arc<Tab>>, Vec<Arc<Tab>>) {
        (self.opener.clone(), self.opened.borrow().clone())
    }

    pub fn open(&self, new: NewTab) {
        if new.is_wanted {
            let mut opened = self.opened.borrow_mut();
            opened.retain(|tab| !tab.is_closed());
            opened.push(new.tab.clone());
        }
        self.new.borrow_mut().push(new);
    }

    /// Says where to reach the document that is shown now.
    pub fn set_post(&self, post: Option<Arc<Post>>) {
        self.own.set_post(post);
    }
}

impl Drop for Tabs {
    fn drop(&mut self) {
        self.own.set_closed();
    }
}

/// What scripts want of the tab that a page is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wish {
    Close,
    Focus,
}

impl Page {
    /// Lets scripts and links open tabs, which the host finds in
    /// [`Page::new_tabs`]. Otherwise they use the page itself.
    pub fn set_opens_tabs(&mut self, opens_tabs: bool) {
        self.tabs.is_on.set(opens_tabs);
        let signal = self.signal.clone();
        self.tabs.own.set_wake(Arc::new(move || signal.wake()));
    }

    /// The tabs that the page wanted to open since the last call. It is up to
    /// the host whether to do so, with [`Page::open`].
    pub fn new_tabs(&mut self) -> Vec<NewTab> {
        std::mem::take(&mut self.tabs.new.borrow_mut())
    }

    /// Makes the page for a tab that this one wants. It goes where it should on
    /// its own, unless the tab was not wanted by the user.
    pub fn open(&mut self, new: &NewTab) -> Self {
        let tabs = Rc::new(Tabs {
            own: new.tab.clone(),
            opener: self.tabs.own().filter(|_| new.has_opener && new.is_wanted),
            opened: RefCell::default(),
            new: RefCell::default(),
            is_on: Cell::default(),
        });
        let storage = self.storage.open(new.has_opener);
        let mut page = Self::for_tab(self.viewport, self.fonts.clone(), self.session.clone(), storage, tabs);
        page.set_scale(self.scale);
        page.signal.set_host(self.signal.host());
        page.set_opens_tabs(true);
        page
    }

    /// Does what other pages want of this one, and returns what is left to the
    /// host.
    pub fn wishes(&mut self) -> Vec<Wish> {
        std::mem::take(&mut self.wishes)
    }

    pub(super) fn run_errands(&mut self) {
        for errand in self.tabs.own.errands() {
            match errand {
                Errand::Navigate { request, replace } => {
                    let kind = if replace { NavigationKind::Replace } else { NavigationKind::New };
                    if matches!(request.url.scheme(), "http" | "https" | "file") {
                        self.start(request, kind);
                    }
                }
                Errand::Close => self.wishes.push(Wish::Close),
                Errand::Focus => self.wishes.push(Wish::Focus),
            }
        }
    }
}
