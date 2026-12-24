//! Pages that show files of the user, and pages of the web, which the host can
//! keep apart: neither goes where the other is.

use super::{NavigationKind, Page};
use crate::source::page_of;
use spook_net::{Request, Url};

/// Where a page goes itself. Everywhere else, the host has to take it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Borders {
    #[default]
    None,
    /// The web. Links to files lead nowhere, but the history of a tab may have
    /// some.
    Web,
    /// Files of the user.
    Files,
}

impl Borders {
    pub(super) fn at(self, request: &Request, kind: NavigationKind) -> Way {
        match (self, kind) {
            (Self::Web, NavigationKind::Traverse(_)) if is_file(&request.url) => Way::Out,
            (Self::Web, _) if is_file(&request.url) => Way::Closed,
            (Self::Files, _) if is_web(&request.url) => Way::Out,
            _ => Way::Inside,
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
    pub(super) request: Box<Request>,
    pub(super) kind: NavigationKind,
}

impl Departure {
    pub fn url(&self) -> &Url {
        &self.request.url
    }

    /// The entry of the history that this goes to, if that is there already.
    pub fn entry(&self) -> Option<usize> {
        match self.kind {
            NavigationKind::Traverse(index) => Some(index),
            _ => None,
        }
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
    pub fn arrive(&mut self, Departure { request, kind }: Departure) {
        let is_there = !matches!(kind, NavigationKind::Traverse(index) if index >= self.history.len());
        if is_there && self.borders.at(&request, kind) == Way::Inside {
            self.start(*request, kind);
        }
    }

    /// Whether nothing was ever shown here and nothing will be, as what the page
    /// went to was a file to save, or nothing at all.
    pub fn is_stranded(&self) -> bool {
        self.shown.url.is_none() && self.shown.failure.is_none() && !self.is_loading()
    }
}
