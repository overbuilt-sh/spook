//! Cookies: <https://httpwg.org/http-extensions/draft-ietf-httpbis-rfc6265bis.html>
//!
//! This decides alone which cookies are seen and set, given who asks and from
//! where. Sites get those of theirs that say `SameSite=None` inside of other
//! sites too, as many logins need them, or a separate set for every site around
//! them with `Partitioned`.

mod date;
mod parse;
mod saved;

pub use parse::default_path;

use crate::site::{self, Place};
use crate::{Mode, Request, StrictHosts};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
use url::Url;

const MAX_COOKIES: usize = 3000;
/// Subdomains count together, or a site could push out the cookies of others.
const MAX_PER_SITE: usize = 180;
/// How long a cookie that does not say `SameSite` also goes with forms that other
/// sites send, as those of payments and logins that return to a shop:
/// <https://httpwg.org/http-extensions/draft-ietf-httpbis-rfc6265bis.html#name-lax-allowing-unsafe-enforce>
const NEW: Duration = Duration::from_secs(120);
/// Changes that are kept for those who look at them later.
const MAX_CHANGES: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SameSite {
    None,
    Lax,
    Strict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    /// Whether only the host that set it gets it.
    pub host_only: bool,
    pub path: String,
    pub expires: Option<SystemTime>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    /// See [`Place::partition`].
    pub partition: Option<String>,
}

impl Cookie {
    /// Whether one would replace the other.
    fn is_same(&self, other: &Self) -> bool {
        self.name == other.name
            && self.domain == other.domain
            && self.host_only == other.host_only
            && self.path == other.path
            && self.partition == other.partition
    }

    fn is_over(&self, now: SystemTime) -> bool {
        self.expires.is_some_and(|time| time <= now)
    }

    /// Whether requests to an address have it, if they may.
    fn is_for(&self, host: &str, url: &Url) -> bool {
        (if self.host_only { self.domain == host } else { is_inside(host, &self.domain) })
            && path_matches(url.path(), &self.path)
            && (!self.secure || is_secure(url))
    }
}

/// Something that happened to a cookie, for scripts that want to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub cookie: Cookie,
    /// Whether it is gone now.
    pub is_removal: bool,
}

struct Known {
    cookie: Cookie,
    /// When it was last sent or read, by the count of the jar.
    used: u64,
    /// Until when it also goes with forms that other sites send.
    open_until: Option<SystemTime>,
}

#[derive(Default)]
struct Jar {
    /// The oldest first. Replacing one does not make it newer.
    list: Vec<Known>,
    /// How often cookies were asked for.
    uses: u64,
    changes: VecDeque<Change>,
    /// How many changes there ever were.
    total: u64,
    watchers: Vec<Watcher>,
}

/// Called after a change, on any thread. It goes once this returns false.
type Watcher = Box<dyn Fn() -> bool + Send>;

/// The cookies of a session. All pages of a browser share them.
#[derive(Default)]
pub struct Cookies {
    jar: Mutex<Jar>,
    version: AtomicU64,
    /// Storage keys whose data has to go, as [`Place::storage_key`] has them.
    cleared: Mutex<Vec<String>>,
    /// What hosts said that is not a cookie, but kept in the same way.
    pub strict: StrictHosts,
    /// What to send to servers that asked who the user is, by origin.
    logins: Mutex<HashMap<url::Origin, String>>,
}

/// Who wants to see or set cookies, and from where.
#[derive(Clone, Debug)]
pub struct Access {
    is_script: bool,
    /// The strictest that can be seen.
    strictest: SameSite,
    /// Whether this is for a page at the top, however it is asked for.
    is_page: bool,
    /// Whether others than `SameSite=None` can be set.
    sets_same_site: bool,
    partition: Option<String>,
}

impl Access {
    /// A script of a document or worker at an address.
    pub fn script(url: &Url, place: &Place) -> Self {
        let is_same = place.is_same_site(url);
        Self {
            is_script: true,
            strictest: if is_same { SameSite::Strict } else { SameSite::None },
            is_page: false,
            sets_same_site: is_same,
            partition: place.partition(url),
        }
    }

    /// A request. `was_foreign` says that another site redirected it.
    pub(crate) fn request(request: &Request, was_foreign: bool) -> Self {
        let url = &request.url;
        let is_own =
            !was_foreign && request.client.as_ref().is_none_or(|client| site::is_same_site(client, url));
        let is_page = request.place.is_none() && request.mode == Mode::Navigate;
        let place = match &request.place {
            Some(place) => place.clone(),
            None if is_page => Place::top(url),
            // Whoever does not say where it is gets as much as a page.
            None => Place::top(request.client.as_ref().unwrap_or(url)),
        };
        let is_same = is_own && place.is_same_site(url);
        let is_safe = is_page && matches!(request.method.as_str(), "GET" | "HEAD");
        Self {
            is_script: false,
            strictest: match () {
                () if is_same => SameSite::Strict,
                () if is_safe => SameSite::Lax,
                () => SameSite::None,
            },
            is_page,
            sets_same_site: is_same || is_page,
            partition: place.partition(url),
        }
    }

    /// The user, who sees everything that a page has.
    pub fn user(url: &Url) -> Self {
        let partition = Place::top(url).partition(url);
        Self { is_script: false, strictest: SameSite::Strict, is_page: true, sets_same_site: true, partition }
    }

    /// Whether a cookie is one of those for an address.
    pub fn sees(&self, cookie: &Cookie, url: &Url) -> bool {
        self.allows(cookie, None) && host(url).is_some_and(|host| cookie.is_for(&host, url))
    }

    fn allows(&self, cookie: &Cookie, open_until: Option<SystemTime>) -> bool {
        let is_open = || self.is_page && open_until.is_some_and(|end| SystemTime::now() < end);
        !(self.is_script && cookie.http_only)
            && (cookie.same_site <= self.strictest || is_open())
            && cookie.partition.as_ref().is_none_or(|of| Some(of) == self.partition.as_ref())
    }
}

impl Jar {
    fn add(&mut self, cookie: Cookie, open_until: Option<SystemTime>) {
        let of = |cookie: &Cookie| registrable(&cookie.domain).to_owned();
        let site = of(&cookie);
        let is_own = |known: &Known| of(&known.cookie) == site;
        if self.list.iter().filter(|known| is_own(known)).count() >= MAX_PER_SITE {
            self.make_room(is_own);
        }
        if self.list.len() >= MAX_COOKIES {
            self.make_room(|_| true);
        }
        self.uses += 1;
        self.list.push(Known { cookie, used: self.uses, open_until });
    }

    /// Lets go of one cookie: rather one that is not `Secure`, and of those the
    /// one that was not used for longest.
    fn make_room(&mut self, is_candidate: impl Fn(&Known) -> bool) {
        let candidates = self.list.iter().enumerate().filter(|(_, known)| is_candidate(known));
        if let Some((at, _)) = candidates.min_by_key(|(_, known)| (known.cookie.secure, known.used)) {
            let gone = self.list.remove(at);
            self.note(gone.cookie, true);
        }
    }

    fn note(&mut self, cookie: Cookie, is_removal: bool) {
        if self.changes.len() == MAX_CHANGES {
            self.changes.pop_front();
        }
        self.changes.push_back(Change { cookie, is_removal });
        self.total += 1;
    }

    fn forget_old(&mut self) {
        let now = SystemTime::now();
        let over: Vec<Cookie> =
            self.list.extract_if(.., |known| known.cookie.is_over(now)).map(|known| known.cookie).collect();
        over.into_iter().for_each(|cookie| self.note(cookie, true));
    }

    /// A secure page's cookie may not be hidden or replaced by one from a page
    /// that anyone on the network could have changed.
    fn hides_secure(&self, cookie: &Cookie) -> bool {
        self.list.iter().map(|known| &known.cookie).any(|known| {
            known.secure
                && known.name == cookie.name
                && (is_inside(&known.domain, &cookie.domain) || is_inside(&cookie.domain, &known.domain))
                && path_matches(&cookie.path, &known.path)
        })
    }
}

impl Cookies {
    fn lock(&self) -> MutexGuard<'_, Jar> {
        self.jar.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Goes up with every change.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    /// Changes the cookies, and tells whoever watches if that did anything.
    fn change(&self, change: impl FnOnce(&mut Jar)) {
        let mut jar = self.lock();
        let before = jar.total;
        change(&mut jar);
        if jar.total != before {
            self.version.fetch_add(1, Ordering::Relaxed);
            jar.watchers.retain(|watcher| watcher());
        }
    }

    pub fn clear_storage(&self, key: String) {
        self.cleared.lock().unwrap_or_else(PoisonError::into_inner).push(key);
    }

    fn logins(&self) -> MutexGuard<'_, HashMap<url::Origin, String>> {
        self.logins.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells a server from now on who the user is, for as long as the browser
    /// runs: <https://www.rfc-editor.org/rfc/rfc7617>
    pub fn set_login(&self, url: &Url, name: &str, password: &str) {
        let login =
            format!("Basic {}", spook_policy::base64::encode(format!("{name}:{password}").as_bytes()));
        self.logins().insert(url.origin(), login);
    }

    /// Remembers what a server took from an address with a password. Only its own
    /// site can do that, as others could mark visitors with it.
    pub(crate) fn keep_login(&self, url: &Url, login: &str, access: &Access) {
        if access.sets_same_site {
            self.logins().insert(url.origin(), login.to_owned());
        }
    }

    pub fn forget_login(&self, url: &Url) {
        self.logins().remove(&url.origin());
    }

    pub fn login(&self, url: &Url) -> Option<String> {
        self.logins().get(&url.origin()).cloned()
    }

    /// The origins that asked to clear what they stored besides cookies, for
    /// whoever keeps that. Each is only returned once.
    pub fn storage_to_clear(&self) -> Vec<String> {
        std::mem::take(&mut *self.cleared.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Calls something after every change, on any thread, until it returns
    /// false. It must not use the cookies itself.
    pub fn watch(&self, watcher: impl Fn() -> bool + Send + 'static) {
        self.lock().watchers.push(Box::new(watcher));
    }

    /// What changed since the last call, for whoever keeps `seen`.
    pub fn changes(&self, seen: &mut u64) -> Vec<Change> {
        self.change(Jar::forget_old);
        let jar = self.lock();
        let count = jar.total.saturating_sub(std::mem::replace(seen, jar.total));
        let skipped = jar.changes.len().saturating_sub(usize::try_from(count).unwrap_or(usize::MAX));
        jar.changes.iter().skip(skipped).cloned().collect()
    }

    /// The cookies for an address, in the order in which they are sent.
    pub fn list(&self, url: &Url, access: &Access) -> Vec<Cookie> {
        let Some(host) = host(url) else { return Vec::new() };
        self.change(Jar::forget_old);
        let mut jar = self.lock();
        jar.uses += 1;
        let now = jar.uses;
        let mut found: Vec<Cookie> = jar
            .list
            .iter_mut()
            .filter(|known| known.cookie.is_for(&host, url) && access.allows(&known.cookie, known.open_until))
            .map(|known| {
                known.used = now;
                known.cookie.clone()
            })
            .collect();
        // Longer paths come first, then older cookies.
        found.sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
        found
    }

    /// The same as text, for `document.cookie` or a header.
    pub fn get(&self, url: &Url, access: &Access) -> String {
        let pairs = self.list(url, access).into_iter().map(|cookie| match cookie.name.as_str() {
            "" => cookie.value,
            name => format!("{name}={}", cookie.value),
        });
        pairs.collect::<Vec<_>>().join("; ")
    }

    /// Takes what a `Set-Cookie` header or a script says. Returns whether that
    /// was allowed.
    pub fn set(&self, url: &Url, text: &str, access: &Access) -> bool {
        parse::parse(url, text, access).is_some_and(|(cookie, says_same_site)| {
            let open_until = (!says_same_site).then(|| SystemTime::now() + NEW);
            self.put(url, cookie, open_until, access)
        })
    }

    /// <https://httpwg.org/http-extensions/draft-ietf-httpbis-rfc6265bis.html#name-storage-model>
    fn put(&self, url: &Url, cookie: Cookie, open_until: Option<SystemTime>, access: &Access) -> bool {
        let mut is_done = true;
        self.change(|jar| {
            jar.forget_old();
            let same = jar.list.iter().position(|known| known.cookie.is_same(&cookie));
            let is_protected = same.is_some_and(|at| access.is_script && jar.list[at].cookie.http_only);
            if is_protected || (!cookie.secure && !is_secure(url) && jar.hides_secure(&cookie)) {
                is_done = false;
                return;
            }
            let is_gone = cookie.is_over(SystemTime::now());
            match same {
                Some(at) if is_gone => {
                    jar.list.remove(at);
                    jar.note(cookie, true);
                }
                Some(at) if jar.list[at].cookie == cookie => {}
                Some(at) => {
                    (jar.list[at].cookie, jar.list[at].open_until) = (cookie.clone(), open_until);
                    jar.note(cookie, false);
                }
                None if is_gone => {}
                None => {
                    jar.add(cookie.clone(), open_until);
                    jar.note(cookie, false);
                }
            }
        });
        is_done
    }

    /// Every cookie there is, for a list of what sites store.
    pub fn all(&self) -> Vec<Cookie> {
        self.change(Jar::forget_old);
        self.lock().list.iter().map(|known| known.cookie.clone()).collect()
    }

    /// Removes the cookies that `is_unwanted` finds.
    pub fn remove(&self, is_unwanted: impl Fn(&Cookie) -> bool) {
        self.change(|jar| {
            let gone: Vec<Known> = jar.list.extract_if(.., |known| is_unwanted(&known.cookie)).collect();
            gone.into_iter().for_each(|known| jar.note(known.cookie, true));
        });
    }
}

fn host(url: &Url) -> Option<String> {
    url.host_str().filter(|h| !h.is_empty()).map(str::to_ascii_lowercase)
}

/// The part of a name that someone registered. Numbers are not names.
pub fn registrable(domain: &str) -> &str {
    if domain.starts_with('[') || domain.parse::<std::net::IpAddr>().is_ok() {
        return domain;
    }
    psl::domain_str(domain).unwrap_or(domain)
}

pub fn is_secure(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "wss") || spook_policy::is_local(url)
}

fn is_inside(host: &str, domain: &str) -> bool {
    host == domain
        || (host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))
            && host.parse::<std::net::IpAddr>().is_err())
}

/// Whether many unrelated sites are below this name.
fn is_public(domain: &str) -> bool {
    psl::domain_str(domain).is_none() && domain != "localhost" && domain.parse::<std::net::IpAddr>().is_err()
}

fn path_matches(path: &str, allowed: &str) -> bool {
    path.strip_prefix(allowed)
        .is_some_and(|rest| rest.is_empty() || allowed.ends_with('/') || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_belong_to_nobody_else() {
        assert_eq!(registrable("a.b.example.co.uk"), "example.co.uk");
        for name in ["127.0.0.1", "10.0.0.1", "[::1]", "localhost"] {
            assert_eq!(registrable(name), name);
        }
    }

    fn url(address: &str) -> Url {
        Url::parse(address).unwrap()
    }

    fn script(url: &Url) -> Access {
        Access::script(url, &Place::top(url))
    }

    /// Lets a server set cookies, as if the user went there.
    fn serve(jar: &Cookies, page: &Url, cookies: &[&str]) {
        cookies.iter().for_each(|cookie| _ = jar.set(page, cookie, &Access::user(page)));
    }

    fn seen(jar: &Cookies, page: &Url) -> String {
        jar.get(page, &Access::user(page))
    }

    #[test]
    fn cookies_go_where_they_belong() {
        let jar = Cookies::default();
        let page = url("https://a.example.org/dir/page");
        let cookies = [
            "a=1; Path=/",
            "b=2; HttpOnly",
            "c=3; Domain=example.org; Path=/",
            "d=4; Domain=org; Path=/",
            "e=5; Domain=other.org",
        ];
        serve(&jar, &page, &cookies);
        assert_eq!(jar.get(&page, &script(&page)), "a=1; c=3");
        assert_eq!(seen(&jar, &page), "b=2; a=1; c=3");
        assert_eq!(seen(&jar, &url("https://b.example.org/")), "c=3");
        assert_eq!(seen(&jar, &url("https://evil-example.org/")), "");
        jar.set(&page, "a=; Max-Age=0; Path=/", &script(&page));
        assert!(!jar.set(&page, "b=x", &script(&page)));
        assert_eq!(seen(&jar, &page), "b=2; c=3");
    }

    #[test]
    fn other_sites_need_permission() {
        let jar = Cookies::default();
        let (page, other) = (url("https://example.org/"), url("https://other.org/"));
        let cookies =
            ["lax=1", "strict=1; SameSite=Strict", "none=1; SameSite=None; Secure", "bad=1; SameSite=None"];
        serve(&jar, &page, &cookies);
        let ask = |request: Request| jar.get(&page, &Access::request(&request, false));
        let from = |client: &Url| Request::get(page.clone(), client.clone());
        let place = |url: &Url| Some(Place::top(url));
        assert_eq!(ask(Request { place: place(&other), ..from(&other) }), "none=1");
        // Links lead to a page of its own, unlike those in frames.
        let link = Request { mode: Mode::Navigate, ..from(&other) };
        assert_eq!(ask(link.clone()), "lax=1; none=1");
        assert_eq!(ask(Request { place: place(&other), ..link.clone() }), "none=1");
        jar.lock().list.iter_mut().for_each(|known| known.open_until = None);
        assert_eq!(ask(Request { method: "POST".to_owned(), ..link }), "none=1");
        let own = url("https://a.example.org/");
        assert_eq!(ask(Request { place: place(&own), ..from(&own) }), "lax=1; strict=1; none=1");
        let around = Place::top(&other).inside(&own);
        assert_eq!(ask(Request { place: Some(around), ..from(&own) }), "none=1");
    }

    #[test]
    fn new_cookies_go_with_forms_that_other_sites_send() {
        let jar = Cookies::default();
        let (page, other) = (url("https://example.org/"), url("https://bank.org/"));
        serve(
            &jar,
            &page,
            &["open=1", "odd=1; SameSite=maybe", "lax=1; SameSite=Lax", "strict=1; SameSite=Strict"],
        );
        let form = Request {
            mode: Mode::Navigate,
            method: "POST".to_owned(),
            ..Request::get(page.clone(), other.clone())
        };
        let ask = |request: &Request| jar.get(&page, &Access::request(request, false));
        assert_eq!(ask(&form), "open=1; odd=1");
        // Not in a frame, nor with what scripts ask for.
        assert_eq!(ask(&Request { place: Some(Place::top(&other)), ..form.clone() }), "");
        assert_eq!(ask(&Request { mode: Mode::Cors, ..form.clone() }), "");
        // Only for some time, which begins again with another value.
        jar.lock().list[0].open_until = Some(SystemTime::now());
        assert_eq!(ask(&form), "odd=1");
        serve(&jar, &page, &["open=1"]);
        assert_eq!(ask(&form), "odd=1");
        serve(&jar, &page, &["open=2"]);
        assert_eq!(ask(&form), "open=2; odd=1");
    }

    #[test]
    fn partitions_are_apart() {
        let jar = Cookies::default();
        let widget = url("https://widget.org/");
        let inside = |page: &str| Access::script(&widget, &Place::top(&url(page)).inside(&widget));
        assert!(jar.set(&widget, "a=1; Secure; SameSite=None; Partitioned", &inside("https://a.org/")));
        assert!(!jar.set(&widget, "b=1; SameSite=None; Partitioned", &inside("https://a.org/")));
        assert_eq!(jar.get(&widget, &inside("https://a.org/")), "a=1");
        assert_eq!(jar.get(&widget, &inside("https://b.org/")), "");
        assert_eq!(seen(&jar, &widget), "");
    }

    #[test]
    fn names_keep_their_promises() {
        let jar = Cookies::default();
        let page = url("https://example.org/");
        let cookies = [
            "__Secure-a=1",
            "__secure-b=1; Secure",
            "__Host-c=1; Secure",
            "__Host-d=1; Secure; Path=/",
            "__Host-e=1; Secure; Path=/; Domain=example.org",
            "__Http-f=1; Secure",
            "__Http-g=1; Secure; HttpOnly",
            "=__Host-h=1; Secure; Path=/",
        ];
        serve(&jar, &page, &cookies);
        assert_eq!(seen(&jar, &page), "__secure-b=1; __Host-d=1; __Http-g=1");
    }

    #[test]
    fn insecure_pages_cannot_hide_secure_cookies() {
        let jar = Cookies::default();
        serve(&jar, &url("https://example.org/"), &["a=1; Secure; Domain=example.org; Path=/login"]);
        let page = url("http://www.example.org/login/x");
        serve(&jar, &page, &["a=2; Path=/login/en", "a=3; Path=/"]);
        assert_eq!(seen(&jar, &page), "a=3");
    }

    #[test]
    fn one_site_cannot_push_out_others() {
        let jar = Cookies::default();
        serve(&jar, &url("https://other.org/"), &["a=1"]);
        for index in 0..5000 {
            let page = url(&format!("https://h{}.example.org/", index % 50));
            serve(&jar, &page, &[&format!("c{index}=1")]);
        }
        assert_eq!(jar.all().len(), MAX_PER_SITE + 1);
        assert_eq!(seen(&jar, &url("https://other.org/")), "a=1");
    }

    #[test]
    fn changes_are_told() {
        let (jar, mut seen) = (Cookies::default(), 0);
        let page = url("https://example.org/");
        serve(&jar, &page, &["a=1", "a=2", "a=; Max-Age=0", "b=; Max-Age=0"]);
        let changes = jar.changes(&mut seen);
        assert_eq!(changes.iter().map(|c| c.is_removal).collect::<Vec<_>>(), [false, false, true]);
        assert!(jar.changes(&mut seen).is_empty());
    }

    #[test]
    fn lasting_cookies_can_be_saved() {
        let jar = Cookies::default();
        let page = url("https://a.example.org/dir/page");
        let cookies = [
            "session=1",
            "a=1\t%0A; Max-Age=1000; HttpOnly; SameSite=Strict",
            "b=2; Max-Age=1000; Domain=example.org; Path=/; Secure",
            "c=3; Max-Age=1000; Path=/; Secure; Partitioned",
        ];
        serve(&jar, &page, &cookies);
        let text = jar.to_text();
        let restored = Cookies::default();
        restored.restore(&format!(
            "{text}nonsense\nx\ty\tz\n{}",
            text.replace("a\t", "old\t").replace(text.split('\t').nth(4).unwrap(), "1000")
        ));
        assert_eq!(seen(&restored, &page), "a=1\t%0A; b=2; c=3");
        assert_eq!(restored.get(&page, &script(&page)), "b=2; c=3");
        assert_eq!(seen(&restored, &url("https://b.example.org/")), "b=2");
        assert_eq!(restored.to_text(), text);
    }
}
