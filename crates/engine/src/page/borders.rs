//! Pages that the host keeps apart from others in processes of their own: none
//! goes where another one is, and the host takes the tab there.

use super::tabs::Traits;
use super::{Coming, Entry, NavigationKind, Page, Place, Shown, Visit};
use crate::loader::take_directives;
use crate::network::Network;
use crate::page::kept::Remains;
use crate::source::page_of;
use crate::view::{Setup, View};
use spook_bindings::TextRequest;
use spook_encoding::Encoding;
use spook_net::{Origin, Request, Url, site};

/// Where a page goes itself. Everywhere else, the host has to take it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Borders {
    #[default]
    None,
    /// Pages of this site, by its name in [`spook_net::site`]. Links to files lead
    /// nowhere.
    Site(String),
    /// Files of the user.
    Files,
    /// A page that belongs to nobody, as one of a `data:` address.
    Nobody,
}

/// What a page has in its history in place of an address that only the host knows by
/// this number, as it is not for this process.
pub fn elsewhere(number: u64) -> Url {
    Url::parse(&format!("{ELSEWHERE}{number}")).expect("this is an address")
}

/// The number of what is not for this process.
pub fn number_elsewhere(url: &Url) -> Option<u64> {
    url.as_str().strip_prefix(ELSEWHERE)?.parse().ok()
}

const ELSEWHERE: &str = "about:elsewhere?";

impl Borders {
    pub(super) fn at(&self, request: &Request, kind: &NavigationKind) -> Way {
        let url = &request.url;
        // What answers it was brought here.
        if *self == Self::None || request.answer.is_some() {
            return Way::Inside;
        }
        let leads_back = matches!(kind, NavigationKind::Traverse(_));
        if number_elsewhere(url).is_some() {
            return if leads_back { Way::Out } else { Way::Closed };
        }
        let page = page_of(url);
        let page = page.as_ref().unwrap_or(url);
        let is_own = match (self, page.scheme()) {
            (Self::Files, "file") | (Self::Nobody, "data") => true,
            (_, "file" | "data") => false,
            (Self::Site(own), "http" | "https") => site(page).as_ref() == Some(own),
            (_, "http" | "https") => false,
            _ => true,
        };
        match page.scheme() {
            _ if is_own => Way::Inside,
            "file" | "data" if !leads_back => Way::Closed,
            _ => Way::Out,
        }
    }
}

/// Where a navigation leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    Inside,
    Out,
    Closed,
}

/// The page that an address is about, which is another one if it shows the source
/// of that.
pub fn about(url: &Url) -> Url {
    page_of(url).unwrap_or_else(|| url.clone())
}

/// Whether an address shows a file of the user, or how that is written.
pub fn is_file(url: &Url) -> bool {
    page_of(url).as_ref().unwrap_or(url).scheme() == "file"
}

/// Whether an address shows something that a server sent.
pub fn is_web(url: &Url) -> bool {
    matches!(page_of(url).as_ref().unwrap_or(url).scheme(), "http" | "https")
}

/// A page on its way to somewhere beyond its [`Borders`], with all that the
/// server has to know of where it comes from.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Departure {
    pub request: Box<Request>,
    kind: Crossing,
    /// See [`TextRequest`].
    directives: Option<String>,
    is_by_user: bool,
    has_asker: bool,
    traits: Traits,
}

// Script state belongs to the originating document and stays in its process.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
enum Crossing {
    New,
    Replace,
    Traverse(usize),
}

impl Departure {
    pub(super) fn new(request: Request, kind: NavigationKind, text: TextRequest, traits: Traits) -> Self {
        let kind = match kind {
            NavigationKind::New(_) => Crossing::New,
            NavigationKind::Replace(_) => Crossing::Replace,
            NavigationKind::Traverse(index) => Crossing::Traverse(index),
        };
        let TextRequest { directives, is_by_user, asker } = text;
        Self { request: Box::new(request), kind, directives, is_by_user, has_asker: asker.is_some(), traits }
    }

    /// For where the user goes.
    pub fn to(mut url: Url) -> Self {
        let directives = take_directives(&mut url);
        let text = TextRequest { directives, is_by_user: true, asker: None };
        Self::new(super::navigation_to(url), NavigationKind::New(None), text, Traits::default())
    }

    /// For where the page of another tab sends this one.
    pub fn sent(request: Box<Request>, replace: bool, directives: Option<String>) -> Self {
        let kind = if replace { Crossing::Replace } else { Crossing::New };
        Self { request, kind, directives, is_by_user: false, has_asker: true, traits: Traits::default() }
    }

    /// Says what the entry of the history is that it goes to, and where that is.
    pub fn return_to(&mut self, url: Url, index: usize) {
        self.request.url = url;
        self.kind = Crossing::Traverse(index);
    }

    /// Where it goes as far as the page knows. If there is an answer already, that
    /// may be from somewhere else.
    pub fn url(&self) -> &Url {
        &self.request.url
    }

    /// The entry of the history that this goes to, if that is there already.
    pub fn entry(&self) -> Option<usize> {
        match self.kind {
            Crossing::Traverse(index) => Some(index),
            _ => None,
        }
    }

    /// Says where the answer is from, if there is one.
    pub fn lead_to(&mut self, url: Url) {
        let shows_source = page_of(&self.request.url).is_some();
        let source = || Url::parse(&format!("{}{url}", crate::source::SCHEME)).ok();
        self.request.url = shows_source.then(source).flatten().unwrap_or(url);
    }
}

impl Page {
    pub fn set_borders(&mut self, borders: Borders) {
        self.borders = borders;
    }

    /// Where the page wants to go that the host has to take it to.
    pub fn departure(&mut self) -> Option<Departure> {
        self.departure.take()
    }

    /// Goes on with what another page began. This one should have its history,
    /// see [`Page::restore`].
    pub fn arrive(&mut self, departure: Departure) {
        let Departure { request, kind, directives, is_by_user, has_asker, traits } = departure;
        if self.is_blank() {
            self.tabs.take_on(traits);
        }
        let kind = match kind {
            Crossing::New => NavigationKind::New(None),
            Crossing::Replace => NavigationKind::Replace(None),
            Crossing::Traverse(index) if index >= self.history.len() => return,
            // It may still be here as the user left it.
            Crossing::Traverse(index) if request.answer.is_none() => return self.traverse(index),
            Crossing::Traverse(index) => NavigationKind::Traverse(index),
        };
        if self.borders.at(&request, &kind) == Way::Inside {
            // The page that asked is of another origin.
            let asker = has_asker.then(Origin::new_opaque);
            self.start_with_text(*request, kind, TextRequest { directives, is_by_user, asker });
        }
    }

    /// Whether nothing was ever shown here and nothing will be, as what the page
    /// went to was a file to save, or nothing at all.
    pub fn is_stranded(&self) -> bool {
        self.is_blank() && !self.is_loading()
    }

    /// Whether there is nothing to see here.
    pub fn is_blank(&self) -> bool {
        self.shown.url.is_none() && self.shown.failure.is_none()
    }

    /// Another process shows the tab from now on. What is here stays for going back,
    /// as it does for other pages that the user leaves.
    pub fn sleep(&mut self) {
        self.loading = None;
        self.departure = None;
        self.pointed = None;
        if self.is_blank() {
            return;
        }
        self.save_scroll();
        let setup = Setup {
            tabs: self.tabs.clone(),
            fonts: self.fonts.clone(),
            session: self.session.clone(),
            storage: self.storage.clone(),
            signal: self.signal.clone(),
            viewport: self.viewport,
            scale: self.scale,
            encoding: Encoding::Utf8,
        };
        let network = Network::new(&self.session);
        let view = View::new(setup, spook_html::parse(""), Vec::new(), None, network);
        self.replace(Shown::new(super::next_serial(), view, None, Coming::default()), None, false);
        (self.previous, self.drawn) = (None, None);
    }

    /// The tab is here again. The history may have changed from the entry at `same`
    /// on, and the page that is shown until now is at `current`.
    pub fn rouse(&mut self, visits: Vec<Visit>, current: usize, same: usize) {
        let is_same = |(entry, visit): &(&Entry, &Visit)| entry.place.url == visit.url;
        let count = self.history.iter().zip(&visits).take(same).take_while(is_same).count();
        self.history.truncate(count);
        for Visit { url, title, scroll } in visits.into_iter().skip(count) {
            let step = self.history.last().map_or(0, |last| last.step + 1);
            let place = Place { step, ..Place::new(url, super::next_serial()) };
            self.history.push(Entry { place, step, scroll: [0.0, scroll], remains: Remains::titled(title) });
        }
        self.current = current.min(self.history.len().saturating_sub(1));
        self.forget_unused();
        self.update_history();
    }

    /// Goes this many entries forward, or back if negative.
    pub fn go(&mut self, by: isize) {
        let target = self.current.checked_add_signed(by);
        if let Some(target) = target.filter(|target| *target < self.history.len()) {
            self.traverse(target);
        }
    }
}
