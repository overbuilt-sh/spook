//! What pages ask for, which another process may answer.
//!
//! Whoever answers must not believe more than what these say. So there is no
//! way to ask for cookies that scripts do not see, for example.

use crate::client::{Client, Event, Loading};
use crate::cookies::{Access, Cookies};
use crate::events::{EventStream, StreamNews};
use crate::ports::{self, Ports};
use crate::socket::{Limits, News, Socket};
use crate::{Contents, Error, Load, Place, Request, Response, Ticket, Url};
use serde::{Deserialize, Serialize};
use spook_policy::Space;

pub type Done = Box<dyn FnOnce(Result<Response, Error>) + Send>;
/// Inspect once when the accumulated body has enough bytes for its format.
/// The callback borrows the ordinary load buffer and must not block.
pub type Prefix = (fn(&[u8]) -> bool, Box<dyn FnOnce(&Response) + Send>);
pub type Tell = Box<dyn FnMut(Event) + Send>;
/// Hears of each connection of a stream once that is over.
pub type Ended = Box<dyn Fn(Load) + Send>;
pub type TellStream = Box<dyn FnMut(StreamNews) + Send>;
pub type TellSocket = Box<dyn Fn(News) + Send + Sync>;

/// Loads things for pages.
pub trait Loads: Send + Sync {
    /// See [`Client::load`].
    fn load(&self, request: Request, done: Done) -> Loading;

    /// Transports without incremental access still perform one ordinary load.
    fn load_with_prefix(&self, request: Request, _prefix: Prefix, done: Done) -> Loading {
        self.load(request, done)
    }

    /// See [`Client::start`].
    fn start(&self, request: Request, tell: Tell) -> Loading;

    /// See [`Client::preconnect`].
    fn preconnect(&self, url: &Url, place: Option<&Place>, with_credentials: bool, reach: Space);

    /// See [`Client::prepare_name`].
    fn prepare_name(&self, url: &Url, place: Option<&Place>);

    /// See [`Socket::open`].
    fn open_socket(
        &self,
        request: Request,
        origin: String,
        protocols: Vec<String>,
        limits: Limits,
        tell: TellSocket,
    ) -> Socket;

    /// See [`Ports::open`].
    fn open_ports(&self, settings: ports::Settings, tell: ports::Tell) -> Ports;

    /// See [`EventStream::open`].
    fn listen(&self, request: Request, ended: Ended, tell: TellStream) -> EventStream;

    /// A file or directory of the user that only the browser can read, for pages in
    /// another process. There is nothing in it if this is the browser.
    fn borrow(&self, _: Ticket) -> Contents {
        Contents::default()
    }

    /// Leaves a body with the browser for the process that will show this address, as
    /// files only go there by way of that. Nothing if this is the browser.
    fn leave_body(&self, _: Contents, _: &Url) -> Option<u64> {
        None
    }

    /// The storage keys that servers asked to clear, each once, of those that are
    /// wanted. Those of an answer are there before the answer.
    fn storage_to_clear(&self, is_wanted: &dyn Fn(&str) -> bool) -> Vec<String>;
}

impl Loads for Client {
    fn load_with_prefix(&self, request: Request, prefix: Prefix, done: Done) -> Loading {
        self.load_observed(request, Some(prefix), done)
    }

    fn load(&self, request: Request, done: Done) -> Loading {
        Client::load(self, request, done)
    }

    fn start(&self, request: Request, tell: Tell) -> Loading {
        Client::start(self, request, tell)
    }

    fn preconnect(&self, url: &Url, place: Option<&Place>, with_credentials: bool, reach: Space) {
        Client::preconnect(self, url, place, with_credentials, reach);
    }

    fn prepare_name(&self, url: &Url, place: Option<&Place>) {
        Client::prepare_name(self, url, place);
    }

    fn open_socket(
        &self,
        request: Request,
        origin: String,
        protocols: Vec<String>,
        limits: Limits,
        tell: TellSocket,
    ) -> Socket {
        Socket::open(request, origin, protocols, self.clone(), limits, tell)
    }

    fn open_ports(&self, settings: ports::Settings, tell: ports::Tell) -> Ports {
        Ports::open(settings, tell)
    }

    fn listen(&self, request: Request, ended: Ended, tell: TellStream) -> EventStream {
        EventStream::open(self, request, ended, tell)
    }

    fn storage_to_clear(&self, is_wanted: &dyn Fn(&str) -> bool) -> Vec<String> {
        self.cookies.storage_to_clear(is_wanted)
    }
}

/// A cookie as scripts know it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptCookie {
    pub name: String,
    pub value: String,
}

/// A cookie that is new or gone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    pub cookie: ScriptCookie,
    pub is_removal: bool,
    /// Which of those that were asked for see it, by their index.
    pub seen_by: Vec<usize>,
}

/// The cookies that scripts of a document see, given its address and place.
pub trait ScriptCookies: Send + Sync {
    /// For `document.cookie`.
    fn text(&self, url: &Url, place: &Place) -> String;

    fn list(&self, url: &Url, place: &Place) -> Vec<ScriptCookie>;

    /// Takes what a script says like a `Set-Cookie` header does. Returns whether
    /// that was allowed.
    fn set(&self, url: &Url, place: &Place, text: &str) -> bool;

    /// What changed since the last call, for whoever keeps `seen`, if a script at
    /// one of these addresses and places sees it.
    fn changes(&self, whose: &[(Url, Place)], seen: &mut u64) -> Vec<Changed>;

    /// See [`Cookies::watch`].
    fn watch(&self, watcher: Box<dyn Fn() -> bool + Send>);
}

impl ScriptCookies for Cookies {
    fn text(&self, url: &Url, place: &Place) -> String {
        self.get(url, &Access::script(url, place))
    }

    fn list(&self, url: &Url, place: &Place) -> Vec<ScriptCookie> {
        let all = Cookies::list(self, url, &Access::script(url, place)).into_iter();
        all.map(|cookie| ScriptCookie { name: cookie.name, value: cookie.value }).collect()
    }

    fn set(&self, url: &Url, place: &Place, text: &str) -> bool {
        Cookies::set(self, url, text, &Access::script(url, place))
    }

    fn changes(&self, whose: &[(Url, Place)], seen: &mut u64) -> Vec<Changed> {
        let whose: Vec<_> = whose.iter().map(|(url, place)| (url, Access::script(url, place))).collect();
        let known = Cookies::changes(self, seen).into_iter().filter_map(|change| {
            let sees = |(url, access): &(&Url, Access)| access.sees(&change.cookie, url);
            let seen_by: Vec<usize> = (0..whose.len()).filter(|index| sees(&whose[*index])).collect();
            let cookie = ScriptCookie { name: change.cookie.name, value: change.cookie.value };
            let is_removal = change.is_removal;
            (!seen_by.is_empty()).then_some(Changed { cookie, is_removal, seen_by })
        });
        known.collect()
    }

    fn watch(&self, watcher: Box<dyn Fn() -> bool + Send>) {
        Cookies::watch(self, watcher);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_see_no_changes_of_others() {
        let (jar, mut seen) = (Cookies::default(), 0);
        let url = |url: &str| Url::parse(url).unwrap();
        let (own, other) = (url("https://example.org/"), url("https://other.org/"));
        Cookies::set(&jar, &other, "a=1", &Access::user(&other));
        Cookies::set(&jar, &own, "b=1; HttpOnly", &Access::user(&own));
        let (cookies, place): (&dyn ScriptCookies, _) = (&jar, Place::top(&own));
        assert!(cookies.set(&own, &place, "c=1") && !cookies.set(&own, &place, "d=1; HttpOnly"));
        let expected = ScriptCookie { name: "c".into(), value: "1".into() };
        let whose = [(other.clone(), Place::top(&own)), (own.clone(), place.clone())];
        let changed = Changed { cookie: expected.clone(), is_removal: false, seen_by: vec![1] };
        assert_eq!(cookies.changes(&whose, &mut seen), [changed]);
        assert_eq!((cookies.list(&own, &place), cookies.text(&own, &place)), (vec![expected], "c=1".into()));
    }
}
