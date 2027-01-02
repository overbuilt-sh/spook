//! Pages that open others, in the tabs of a browser.

use super::asks::Asks;
use super::{NavigationKind, Page};
use crate::network::Signal;
use spook_bindings::{Carrier, Errand, Mail, NewTab, Post, Tab, TabFrame, take_in};
use spook_net::policies::isolation::{Opener, separates};
use spook_net::policies::{Policies, Sandbox};
use spook_net::{Origin, Url};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// What a page knows of others, whatever document it shows.
#[derive(Default)]
pub struct Tabs {
    /// Another one once the page does not want to be known to those that knew
    /// the one before.
    own: RefCell<Arc<Tab>>,
    opener: RefCell<Option<TabFrame>>,
    /// The page that is shown, or at first the one that opened this.
    last: RefCell<Option<(Opener, Origin)>>,
    is_used: Cell<bool>,
    /// What the host calls the tab.
    number: Cell<u64>,
    /// Whether those that knew the page do not any more, see [`Page::was_cut`].
    was_cut: Cell<bool>,
    signal: RefCell<Option<Arc<Signal>>>,
    opened: RefCell<Vec<Arc<Tab>>>,
    /// Those of them that know this one too.
    knowing: RefCell<Vec<Arc<Tab>>>,
    /// Those that the host did not open yet.
    new: RefCell<Vec<NewTab>>,
    /// Whether the host opens any.
    pub is_on: Cell<bool>,
    /// Whether nobody can see the page, so that films need no pictures.
    pub is_hidden: Cell<bool>,
    /// Whether the user is in another window.
    pub is_unfocused: Cell<bool>,
    pub asks: Asks,
}

impl Tabs {
    pub fn own(&self) -> Option<Arc<Tab>> {
        self.is_on.get().then(|| self.own.borrow().clone())
    }

    pub fn known(&self) -> (Option<TabFrame>, Vec<Arc<Tab>>) {
        (self.opener.borrow().clone(), self.opened.borrow().clone())
    }

    /// Whether no other page can reach this one, or tell what it does.
    pub fn is_alone(&self) -> bool {
        self.opener.borrow().as_ref().is_none_or(|spot| spot.tab.is_closed())
            && self.knowing.borrow().iter().all(|tab| tab.is_closed())
    }

    pub fn open(&self, new: NewTab) {
        if new.is_wanted {
            let mut opened = self.opened.borrow_mut();
            opened.retain(|tab| !tab.is_closed());
            opened.push(new.tab.clone());
            if new.opener.is_some() {
                let mut knowing = self.knowing.borrow_mut();
                knowing.retain(|tab| !tab.is_closed());
                knowing.push(new.tab.clone());
            }
        }
        self.new.borrow_mut().push(new);
    }

    /// Says where to reach the document that is shown now.
    pub fn set_post(&self, post: Option<Arc<Post>>) {
        self.own.borrow().set_post(post);
    }

    fn listen(&self, signal: Arc<Signal>) {
        *self.signal.borrow_mut() = Some(signal.clone());
        self.own.borrow().set_wake(Arc::new(move || signal.wake()));
    }

    /// Takes in what a page, or an answer that led there, says about being
    /// known to others. If it does not want that, those only see a closed tab:
    /// <https://html.spec.whatwg.org/multipage/browsers.html#coop-enforce>
    pub fn enter(&self, policies: &Policies, url: Option<&Url>) {
        let is_open = policies.sandbox().allows(Sandbox::SAME_ORIGIN);
        let origin = url.filter(|_| is_open).map_or_else(Origin::new_opaque, Url::origin);
        let new = (policies.opener(), origin);
        let old = self.last.replace(Some(new.clone()));
        let is_initial = !self.is_used.replace(true);
        let Some(old) = old else { return };
        // Sites could tell each other who the user is with it:
        // <https://html.spec.whatwg.org/multipage/browsing-the-web.html#resetBCName>
        if old.1 != new.1 && self.opener.borrow().is_none() {
            self.own.borrow().set_name("");
        }
        if !separates((old.0, &old.1), (new.0, &new.1), is_initial) {
            return;
        }
        self.was_cut.set(true);
        self.renew();
        self.opener.take();
        self.opened.take();
        self.knowing.take();
    }

    /// Has the page be unknown to those that knew it.
    fn renew(&self) {
        self.own.replace(Arc::default()).set_closed();
        self.own.borrow().set_number(self.number.get());
        let signal = self.signal.borrow().clone();
        if let Some(signal) = signal {
            self.listen(signal);
        }
    }

    /// What the next process has to know of the page that is left.
    pub(super) fn traits(&self) -> Traits {
        let last = self.last.borrow();
        let last = last.as_ref().map(|(opener, origin)| (*opener, origin.ascii_serialization()));
        let is_known = self.opener.borrow().is_some();
        let name = if is_known { self.own.borrow().name() } else { String::new() };
        Traits { last, is_used: self.is_used.get(), name }
    }

    pub(super) fn take_on(&self, traits: Traits) {
        let read =
            |origin: String| Url::parse(&origin).map_or_else(|_| Origin::new_opaque(), |url| url.origin());
        self.last.replace(traits.last.map(|(opener, origin)| (opener, read(origin))));
        self.is_used.set(traits.is_used);
        self.own.borrow().set_name(&traits.name);
    }
}

/// What a page that leaves for another process says about its tab.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Traits {
    last: Option<(Opener, String)>,
    is_used: bool,
    name: String,
}

impl Drop for Tabs {
    fn drop(&mut self) {
        self.own.borrow().set_closed();
    }
}

/// What scripts want of the tab that a page is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wish {
    Close,
    Focus,
    /// See [`Page::print`].
    Print,
}

impl Page {
    /// Lets scripts and links open tabs, which the host finds in
    /// [`Page::new_tabs`]. Otherwise they use the page itself.
    pub fn set_opens_tabs(&mut self, opens_tabs: bool) {
        self.tabs.is_on.set(opens_tabs);
        self.tabs.listen(self.signal.clone());
    }

    /// The tabs that the page wanted to open since the last call. It is up to
    /// the host whether to do so, with [`Page::open`].
    pub fn new_tabs(&mut self) -> Vec<NewTab> {
        std::mem::take(&mut self.tabs.new.borrow_mut())
    }

    /// Makes the page for a tab that this one wants. It goes where it should on
    /// its own, unless the tab was not wanted by the user.
    pub fn open(&mut self, new: &NewTab) -> Self {
        let opener = new.opener.clone().filter(|_| new.is_wanted);
        let tabs = Rc::new(Tabs {
            own: RefCell::new(new.tab.clone()),
            last: RefCell::new(self.tabs.last.borrow().clone().filter(|_| opener.is_some())),
            opener: RefCell::new(opener),
            is_used: Cell::default(),
            number: Cell::default(),
            was_cut: Cell::default(),
            signal: RefCell::default(),
            opened: RefCell::default(),
            knowing: RefCell::default(),
            new: RefCell::default(),
            is_hidden: Cell::default(),
            is_unfocused: Cell::default(),
            is_on: Cell::default(),
            asks: self.tabs.asks.inherit(),
        });
        let storage = self.storage.open(new.opener.is_some());
        let mut page = Self::for_tab(
            self.viewport,
            self.fonts.clone(),
            self.session.clone(),
            storage,
            tabs,
            &self.kept.shelf(),
        );
        page.inherit(self);
        page.set_opens_tabs(true);
        page
    }

    /// Says what the host calls the tab. Others get to know it by that.
    pub fn set_tab_number(&mut self, number: u64) {
        self.tabs.number.set(number);
        self.tabs.own.borrow().set_number(number);
    }

    /// What others know of the tab.
    pub fn tab(&self) -> Arc<Tab> {
        self.tabs.own.borrow().clone()
    }

    /// Says who takes what others want of the page, while another process shows the tab.
    pub fn set_carrier(&mut self, carrier: Option<Carrier>) {
        self.tabs.own.borrow().set_carrier(carrier);
    }

    /// Says who opened the tab, before anything is there.
    pub fn set_opener(&mut self, opener: Option<TabFrame>, is_from_script: bool) {
        self.tabs.opener.replace(opener);
        if is_from_script && !self.tabs.own.borrow().is_from_script() {
            let name = self.tabs.own.borrow().name();
            self.tabs.own.replace(Tab::from_script(name));
            self.tabs.own.borrow().set_number(self.tabs.number.get());
            self.tabs.listen(self.signal.clone());
        }
    }

    /// Gives a message of a page in another process to this one.
    pub fn take_in(&mut self, mail: Mail, source: Arc<Tab>, carrier: &Carrier) {
        take_in(&self.tabs.own.borrow(), mail, source, carrier);
    }

    /// The `sessionStorage` of the tab, by key.
    pub fn session_data(&self) -> Vec<(String, String)> {
        self.storage.saved()
    }

    /// Gives back what the tab had of that in another process.
    pub fn remember(&mut self, session: Vec<(String, String)>) {
        self.storage.fill(session);
    }

    /// Whether the page does not want to be known to who knew the one before, since the
    /// last call.
    pub fn was_cut(&mut self) -> bool {
        self.tabs.was_cut.take()
    }

    /// The page that another process shows now does not want to be known.
    pub fn cut(&mut self) {
        self.tabs.renew();
        self.tabs.opener.take();
        self.tabs.opened.take();
        self.tabs.knowing.take();
    }

    /// Does what other pages want of this one, and returns what is left to the
    /// host.
    pub fn wishes(&mut self) -> Vec<Wish> {
        // What is not there yet cannot be printed.
        if !self.is_loading() && self.tabs.asks.wants_print.take() {
            self.wishes.push(Wish::Print);
        }
        std::mem::take(&mut self.wishes)
    }

    pub(super) fn run_errands(&mut self) {
        let errands = self.tabs.own.borrow().errands();
        for errand in errands {
            match errand {
                Errand::Navigate { request, replace, text } => {
                    let kind = match replace {
                        true => NavigationKind::Replace(None),
                        false => NavigationKind::New(None),
                    };
                    if matches!(request.url.scheme(), "http" | "https" | "file") {
                        self.start_with_text(request, kind, text);
                    }
                }
                Errand::Close => self.wishes.push(Wish::Close),
                Errand::Focus => self.wishes.push(Wish::Focus),
            }
        }
    }
}
