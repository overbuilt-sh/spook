//! What the pages of a process may do. The browser says so when it starts the
//! process. Whatever that says about itself can only make it less.

use crate::handover::Handover;
use crate::lock;
use spook_engine::realm;
use spook_net::{
    Lent, Mode, Origin, Place, Request, Response, Url, allows_around, registrable, site, site_of,
};
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};

/// Whose pages a process has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Home {
    /// Files of the user. They may load others, and what they have of the web is
    /// always inside of a file.
    Files,
    /// Those of a site, by its name in [`spook_net::site`]. What they have of other
    /// sites is always inside of one of these.
    Site(String),
    /// One that belongs to nobody, such as that of a `data:` address.
    #[default]
    Nobody,
}

impl Home {
    /// Where the page of an address belongs, or `None` if that goes by who made it.
    pub fn of(url: &Url) -> Option<Self> {
        match url.scheme() {
            "file" => Some(Self::Files),
            "data" => Some(Self::Nobody),
            _ => site(url).map(Self::Site),
        }
    }

    /// The site at the top of all documents.
    fn top(&self) -> Option<&str> {
        match self {
            Self::Files => Some(FILES),
            Self::Site(site) => Some(site),
            Self::Nobody => None,
        }
    }

    /// Whether what is stored with this key is for these pages.
    pub fn has_key(&self, key: &str) -> bool {
        let Some(top) = self.top() else { return false };
        match key.split_once(' ') {
            Some((_, around)) => around == top,
            None => Url::parse(key).is_ok_and(|origin| site(&origin).as_deref() == Some(top)),
        }
    }

    /// Whether a page here can have this host. Without one, it is the scheme.
    pub fn has_host(&self, host: &str) -> bool {
        match self {
            Self::Files => host == "file",
            Self::Nobody => host == "data",
            Self::Site(own) => Url::parse(own)
                .is_ok_and(|own| own.host_str().is_some_and(|own| registrable(own) == registrable(host))),
        }
    }

    /// Whether a page at the top of an address can be here.
    pub fn has(&self, url: &Url) -> bool {
        Self::of(url).is_none_or(|home| home == *self)
    }
}

/// The site at the top of files, see [`Place::top`].
const FILES: &str = "file://";

/// What the pages of a process may do. By default that is nothing.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub home: Home,
    /// Which servers asked who the user is.
    pub challenges: Challenges,
    /// Whether they may know addresses in the network of the user.
    pub addresses: Addresses,
    /// The files and directories that the user gave to them.
    pub lent: Lent,
    /// Takes answers that are for pages of other processes.
    pub handover: Handover,
    /// Where documents came from.
    seen: Arc<Mutex<Seen>>,
}

#[derive(Debug, Default)]
struct Seen {
    /// The origins of pages.
    tops: HashSet<Origin>,
    /// The sites of documents inside of them.
    inside: HashSet<String>,
}

impl Rules {
    pub fn of(home: Home) -> Self {
        Self { home, ..Self::default() }
    }

    pub fn has_files(&self) -> bool {
        self.home == Home::Files
    }

    /// Where a document is that says it is at `place`.
    pub(crate) fn place(&self, place: Option<Place>) -> Place {
        let top = self.home.top();
        match place {
            Some(place) if top.is_some() && place.top.as_deref() == top => place,
            // Who does not say so is the page itself, except for files: these only
            // ask for something of the web from inside.
            None if matches!(self.home, Home::Site(_)) => {
                Place { top: top.map(str::to_owned), is_foreign: false }
            }
            _ => Place { top: top.map(str::to_owned), is_foreign: true },
        }
    }

    /// Whether what is stored with this key is for these pages.
    pub(crate) fn has_key(&self, key: &str) -> bool {
        self.home.has_key(key)
    }

    /// Whether a document of this address can be here, at the top or inside.
    pub(crate) fn knows(&self, url: &Url) -> bool {
        match (&self.home, site(url)) {
            (Home::Files, _) => true,
            (_, None) => url.scheme() != "file",
            (Home::Site(own), Some(site)) if *own == site => true,
            (_, Some(site)) => lock(&self.seen).inside.contains(&site),
        }
    }

    /// Who asks, as far as that can be true. Those who ask for the user do so for
    /// the page, as what nobody asks for could be read by everyone.
    pub(crate) fn client(&self, client: Option<Url>, to: &Url) -> Option<Url> {
        if self.has_files() {
            return client;
        }
        let nobody = || Url::parse("data:,").ok();
        match client {
            Some(client) if self.knows(&client) => Some(client),
            Some(_) => nobody(),
            None => match &self.home {
                Home::Site(_) if site(to).is_some_and(|site| self.home.top() == Some(&site)) => {
                    Some(to.clone())
                }
                Home::Site(site) => Url::parse(site).ok(),
                _ => nobody(),
            },
        }
    }

    /// The request of a page that goes to another process, as far as it can be true. Who
    /// sent the user there is this site or nobody.
    pub fn check_departing(&self, request: &mut Request) {
        let is_own = |url: &Url| !matches!(Home::of(url), None | Some(Home::Nobody)) && self.home.has(url);
        if request.client.as_ref().is_some_and(|client| !is_own(client)) {
            request.client = Url::parse("data:,").ok();
        }
        request.referrer.take_if(|url| !is_own(url));
        request.headers.retain(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        (request.mode, request.place) = (Mode::Navigate, None);
    }

    /// A page is there.
    pub(crate) fn note_page(&self, url: &Url) {
        lock(&self.seen).tops.insert(url.origin());
    }

    /// An answer is for a document inside of a page. Returns whether that is fine with
    /// whoever sent it. Documents in between are left to the page, as everything there
    /// is in its process.
    pub(crate) fn lets_in(&self, response: &Response) -> bool {
        let Some(site) = site(&response.url).filter(|site| self.home.top() != Some(site)) else {
            return true;
        };
        if self.has_files() {
            return true;
        }
        let mut seen = lock(&self.seen);
        let policies = response.policies();
        let may = |top: &Origin| allows_around(response, &policies, std::slice::from_ref(top));
        let is_fine = match seen.tops.is_empty() {
            true => may(&Origin::new_opaque()),
            false => seen.tops.iter().any(may),
        };
        if is_fine {
            seen.inside.insert(site);
        }
        is_fine
    }

    /// Service workers of other sites answer for documents that were here before.
    pub(crate) fn note_inside(&self, origin: &Origin) {
        if let Some(site) = site_of(origin) {
            lock(&self.seen).inside.insert(site);
        }
    }
}

/// Says whether some page of a process may use a camera or microphone. Whoever wants to
/// be seen may know where the user is in the network. Nobody may by default.
#[derive(Clone, Default)]
pub struct Addresses(Option<Arc<dyn Fn() -> bool + Send + Sync>>);

impl Addresses {
    pub fn new(may_know: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(may_know)))
    }

    pub(crate) fn may_know(&self) -> bool {
        self.0.as_ref().is_some_and(|may_know| may_know())
    }
}

impl fmt::Debug for Addresses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Addresses")
    }
}

/// The servers that asked lately who the user is, with the name of what that is
/// about.
#[derive(Clone, Debug, Default)]
pub struct Challenges(Arc<Mutex<VecDeque<(String, String)>>>);

impl Challenges {
    /// More than anyone has open at once.
    const MAX: usize = 200;

    pub(crate) fn note(&self, response: &Response) {
        let Some(realm) = realm(response) else { return };
        let new = (response.url.origin().ascii_serialization(), realm);
        let mut all = lock(&self.0);
        all.retain(|known| *known != new);
        if all.len() == Self::MAX {
            all.pop_front();
        }
        all.push_back(new);
    }

    /// Whether the server of an address asked, and with this name if there is one.
    pub fn has(&self, url: &Url, name: Option<&str>) -> bool {
        let origin = url.origin().ascii_serialization();
        lock(&self.0).iter().any(|(own, realm)| *own == origin && name.is_none_or(|name| name == realm))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn rules(site: &str) -> Rules {
        Rules::of(Home::of(&url(site)).unwrap())
    }

    #[test]
    fn pages_are_where_their_process_is() {
        let rules = rules("https://www.a.org:8443/x");
        assert_eq!(rules.home, Home::Site("https://a.org".into()));
        let own = Place { top: Some("https://a.org".into()), is_foreign: false };
        assert_eq!(rules.place(Some(own.clone())), own);
        assert_eq!(rules.place(None), own);
        // Somewhere else is a frame in here.
        let lie = Place::top(&url("https://bank.org/"));
        assert_eq!(rules.place(Some(lie)), Place { is_foreign: true, ..own });
        assert_eq!(Rules::default().place(None), Place { top: None, is_foreign: true });
    }

    #[test]
    fn keys_go_by_the_page_at_the_top() {
        let own = rules("https://a.org/");
        for key in ["https://a.org", "https://x.a.org:8443", "https://bank.org https://a.org"] {
            assert!(own.has_key(key), "{key}");
        }
        for key in ["https://bank.org", "http://a.org", "https://a.org https://bank.org", "null", ""] {
            assert!(!own.has_key(key), "{key}");
            assert!(!Rules::default().has_key(key), "{key}");
        }
        assert!(Rules::of(Home::Files).has_key("https://a.org file://"));
        assert!(!Rules::of(Home::Files).has_key("https://a.org"));
    }

    #[test]
    fn others_are_only_here_once_they_were_let_in() {
        let rules = rules("https://a.org/");
        let other = url("https://b.org/frame");
        let client = |who: &str| rules.client(Some(url(who)), &other).unwrap();
        assert_eq!(client("https://x.a.org/"), url("https://x.a.org/"));
        assert_eq!(client("https://b.org/"), url("data:,"));
        assert_eq!(client("file:///etc/passwd"), url("data:,"));
        assert_eq!(rules.client(None, &other), Some(url("https://a.org/")));
        rules.note_page(&url("https://a.org/"));
        let answer = |name: &str, value: &str| {
            let mut answer = Response::found(other.clone(), "text/html", Vec::new());
            answer.headers.push((name.to_owned(), value.to_owned()));
            answer
        };
        let csp = "content-security-policy";
        for (name, value) in [
            ("x-frame-options", "DENY"),
            ("X-Frame-Options", "sameorigin"),
            (csp, "frame-ancestors https://c.org"),
        ] {
            assert!(!rules.lets_in(&answer(name, value)), "{value}");
            assert!(!rules.knows(&other));
        }
        assert!(rules.lets_in(&answer(csp, "frame-ancestors https://a.org")));
        assert_eq!(client("https://b.org/"), url("https://b.org/"));
        assert_eq!(client("https://c.org/"), url("data:,"));
    }
}
