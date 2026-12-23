//! Cookies: <https://httpwg.org/http-extensions/draft-ietf-httpbis-rfc6265bis.html>

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
use url::{Host, Url};

const MAX_COOKIES: usize = 3000;
const MAX_PER_DOMAIN: usize = 180;
const MAX_LENGTH: usize = 4096;
const MAX_AGE: Duration = Duration::from_secs(400 * 24 * 60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SameSite {
    None,
    Lax,
    Strict,
}

#[derive(Clone, Debug)]
struct Cookie {
    name: String,
    value: String,
    domain: String,
    /// Whether only the host that set it gets it.
    host_only: bool,
    path: String,
    expires: Option<SystemTime>,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
}

/// The cookies of a session. All pages of a browser share them.
#[derive(Default)]
pub struct Cookies {
    list: Mutex<Vec<Cookie>>,
    version: AtomicU64,
}

/// Who wants to see or set cookies.
#[derive(Clone, Copy)]
pub enum Access<'a> {
    Script,
    /// A request by this document, if it was not the user. Navigations with
    /// harmless methods get more.
    Request {
        client: Option<&'a Url>,
        is_safe_navigation: bool,
    },
}

impl Cookies {
    fn lock(&self) -> MutexGuard<'_, Vec<Cookie>> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Goes up with every change.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    /// The cookies that outlive the session, as text for [`Cookies::restore`].
    pub fn to_text(&self) -> String {
        let now = SystemTime::now();
        let mut text = String::new();
        for cookie in self.lock().iter() {
            let Some(expires) = cookie.expires.filter(|time| *time > now) else { continue };
            let seconds = expires.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |time| time.as_secs());
            let same_site = match cookie.same_site {
                SameSite::None => "none",
                SameSite::Lax => "lax",
                SameSite::Strict => "strict",
            };
            let flag = |on: bool, name: &'static str| if on { name } else { "" };
            text += &crate::record::write(&[
                &cookie.name,
                &cookie.value,
                &cookie.domain,
                &cookie.path,
                &seconds.to_string(),
                same_site,
                flag(cookie.host_only, "host-only"),
                flag(cookie.secure, "secure"),
                flag(cookie.http_only, "http-only"),
            ]);
        }
        text
    }

    /// Adds saved cookies, except for those that expired since. Lines that
    /// make no sense are left out.
    pub fn restore(&self, text: &str) {
        let now = SystemTime::now();
        let read = |line: &str| {
            let fields = crate::record::read(line);
            let [name, value, domain, path, seconds, same_site, host_only, secure, http_only] = &fields[..]
            else {
                return None;
            };
            let expires = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds.parse().ok()?))?;
            Some(Cookie {
                name: name.clone(),
                value: value.clone(),
                domain: domain.clone(),
                host_only: !host_only.is_empty(),
                path: path.clone(),
                expires: Some(expires.min(now + MAX_AGE)).filter(|time| *time > now),
                secure: !secure.is_empty(),
                http_only: !http_only.is_empty(),
                same_site: match same_site.as_str() {
                    "none" => SameSite::None,
                    "lax" => SameSite::Lax,
                    _ => SameSite::Strict,
                },
            })
            .filter(|cookie| cookie.expires.is_some())
        };
        self.lock().extend(text.lines().filter_map(read).take(MAX_COOKIES));
    }

    /// What `document.cookie` is.
    pub fn for_script(&self, url: &Url) -> String {
        self.get(url, Access::Script)
    }

    pub fn set_by_script(&self, url: &Url, cookie: &str) {
        self.set(url, cookie, Access::Script);
    }

    pub(crate) fn get(&self, url: &Url, access: Access) -> String {
        let Some(host) = host(url) else { return String::new() };
        let now = SystemTime::now();
        let mut cookies = self.lock();
        cookies.retain(|c| c.expires.is_none_or(|time| time > now));
        let mut found: Vec<&Cookie> = cookies
            .iter()
            .filter(|c| if c.host_only { c.domain == host } else { is_inside(&host, &c.domain) })
            .filter(|c| path_matches(url.path(), &c.path) && (!c.secure || is_secure(url)))
            .filter(|c| match access {
                Access::Script => !c.http_only,
                Access::Request { client, is_safe_navigation } => {
                    client.is_none_or(|client| is_same_site(client, url))
                        || c.same_site == SameSite::None
                        || (c.same_site == SameSite::Lax && is_safe_navigation)
                }
            })
            .collect();
        // Longer paths come first, then older cookies.
        found.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let pairs = found
            .iter()
            .map(|c| if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) });
        pairs.collect::<Vec<_>>().join("; ")
    }

    pub(crate) fn set(&self, url: &Url, text: &str, access: Access) {
        let Some(cookie) = parse(url, text, access) else { return };
        let mut cookies = self.lock();
        self.version.fetch_add(1, Ordering::Relaxed);
        let same = cookies
            .iter()
            .position(|c| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path);
        let is_gone = cookie.expires.is_some_and(|time| time <= SystemTime::now());
        match same {
            Some(at) if matches!(access, Access::Script) && cookies[at].http_only => {}
            Some(at) if is_gone => _ = cookies.remove(at),
            Some(at) => cookies[at] = cookie,
            None if is_gone => {}
            None => {
                let of_domain = |c: &Cookie| c.domain == cookie.domain;
                if cookies.iter().filter(|c| of_domain(c)).count() >= MAX_PER_DOMAIN
                    && let Some(oldest) = cookies.iter().position(of_domain)
                {
                    cookies.remove(oldest);
                }
                if cookies.len() >= MAX_COOKIES {
                    cookies.remove(0);
                }
                cookies.push(cookie);
            }
        }
    }
}

fn parse(url: &Url, text: &str, access: Access) -> Option<Cookie> {
    if text.chars().any(|c| c.is_control() && c != '\t') {
        return None;
    }
    let mut parts = text.split(';');
    let pair = parts.next()?;
    let (name, value) = pair.split_once('=').unwrap_or(("", pair));
    let (name, value) = (name.trim(), value.trim());
    if (name.is_empty() && value.is_empty()) || name.len() + value.len() > MAX_LENGTH {
        return None;
    }
    let host = host(url)?;
    let mut cookie = Cookie {
        name: name.to_owned(),
        value: value.to_owned(),
        domain: host.clone(),
        host_only: true,
        path: default_path(url.path()),
        expires: None,
        secure: false,
        http_only: false,
        same_site: SameSite::Lax,
    };
    let mut max_age = None;
    for part in parts {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "expires" => cookie.expires = parse_date(value).or(cookie.expires),
            "max-age" => {
                let is_number = value.trim_start_matches('-').bytes().all(|b| b.is_ascii_digit());
                if is_number && !value.is_empty() {
                    let past = value.starts_with('-');
                    let seconds = if past { 0 } else { value.parse().unwrap_or(u64::MAX) };
                    max_age = Some(Duration::from_secs(seconds).min(MAX_AGE));
                }
            }
            "domain" if !value.is_empty() => {
                let domain = value.strip_prefix('.').unwrap_or(value).to_ascii_lowercase();
                if domain == host {
                    cookie.host_only = is_public(&host);
                } else if is_inside(&host, &domain) && !is_public(&domain) {
                    cookie.host_only = false;
                } else {
                    return None;
                }
                cookie.domain = domain;
            }
            "path" => {
                cookie.path = if value.starts_with('/') { value.to_owned() } else { default_path(url.path()) }
            }
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            "samesite" => {
                cookie.same_site = match value.to_ascii_lowercase().as_str() {
                    "none" => SameSite::None,
                    "strict" => SameSite::Strict,
                    _ => SameSite::Lax,
                }
            }
            _ => {}
        }
    }
    let now = SystemTime::now();
    cookie.expires =
        max_age.map(|age| if age.is_zero() { SystemTime::UNIX_EPOCH } else { now + age }).or(cookie.expires);
    cookie.expires = cookie.expires.map(|time| time.min(now + MAX_AGE));
    let is_foreign = match access {
        Access::Script => false,
        Access::Request { client, is_safe_navigation } => {
            !is_safe_navigation && client.is_some_and(|client| !is_same_site(client, url))
        }
    };
    let prefix = |prefix: &str| {
        name.len() >= prefix.len() && name.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    };
    let is_refused = (cookie.secure && !is_secure(url))
        || (cookie.http_only && matches!(access, Access::Script))
        || (cookie.same_site == SameSite::None && !cookie.secure)
        || (cookie.same_site != SameSite::None && is_foreign)
        || (prefix("__Secure-") && !cookie.secure)
        || (prefix("__Host-") && !(cookie.secure && cookie.host_only && cookie.path == "/"));
    (!is_refused).then_some(cookie)
}

fn host(url: &Url) -> Option<String> {
    url.host_str().filter(|h| !h.is_empty()).map(str::to_ascii_lowercase)
}

fn is_secure(url: &Url) -> bool {
    url.scheme() == "https" || spook_policy::is_local(url)
}

fn is_inside(host: &str, domain: &str) -> bool {
    host == domain
        || (host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))
            && host.parse::<std::net::IpAddr>().is_err())
}

/// Whether many unrelated sites are below this name.
fn is_public(domain: &str) -> bool {
    psl::domain_str(domain).is_none() && domain != "localhost"
}

/// The site of an address that has a host: its scheme and registrable domain.
/// <https://html.spec.whatwg.org/multipage/browsers.html#obtain-a-site>
pub fn site(url: &Url) -> Option<String> {
    let host = match url.host()? {
        Host::Domain(name) => {
            let name = name.to_ascii_lowercase();
            psl::domain_str(&name).unwrap_or(&name).to_owned()
        }
        address => address.to_string(),
    };
    Some(format!("{}://{host}", url.scheme()))
}

/// <https://html.spec.whatwg.org/multipage/browsers.html#same-site>
fn is_same_site(a: &Url, b: &Url) -> bool {
    site(a).is_some_and(|a| Some(a) == site(b))
}

fn default_path(path: &str) -> String {
    match path.rfind('/') {
        None | Some(0) => "/".to_owned(),
        Some(end) => path[..end].to_owned(),
    }
}

fn path_matches(path: &str, allowed: &str) -> bool {
    path.strip_prefix(allowed)
        .is_some_and(|rest| rest.is_empty() || allowed.ends_with('/') || rest.starts_with('/'))
}

/// <https://httpwg.org/http-extensions/draft-ietf-httpbis-rfc6265bis.html#name-dates>
fn parse_date(text: &str) -> Option<SystemTime> {
    let is_delimiter = |c: char| !c.is_ascii_alphanumeric() && c != ':';
    let number = |text: &str, most: usize| {
        let end = text.bytes().take_while(u8::is_ascii_digit).count();
        (1..=most).contains(&end).then(|| text[..end].parse::<i64>().ok())?
    };
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for token in text.split(is_delimiter).filter(|t| !t.is_empty()) {
        if time.is_none() && token.contains(':') {
            let parts: Vec<_> = token.splitn(3, ':').filter_map(|p| number(p, 2)).collect();
            if let [hour, minute, second] = parts[..] {
                time = Some((hour, minute, second));
                continue;
            }
        }
        if day.is_none() && number(token, 2).is_some() {
            day = number(token, 2);
            continue;
        }
        if month.is_none() && token.len() >= 3 {
            const NAMES: &str = "janfebmaraprmayjunjulaugsepoctnovdec";
            let name = token.get(..3).map(str::to_ascii_lowercase);
            let at = name.and_then(|name| NAMES.find(&name)).filter(|at| at % 3 == 0);
            if let Some(at) = at {
                month = Some(at as i64 / 3 + 1);
                continue;
            }
        }
        if year.is_none() && token.len() >= 2 {
            year = number(token, 4);
        }
    }
    let ((hour, minute, second), day, month, year) = (time?, day?, month?, year?);
    let year = match year {
        70..=99 => year + 1900,
        0..=69 => year + 2000,
        _ => year,
    };
    if !(1..=31).contains(&day) || year < 1601 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Days since 1970, with years that start in March.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + day - 1 - 719_468;
    let seconds = days * 86400 + hour * 3600 + minute * 60 + second;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds.max(0) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(address: &str) -> Url {
        Url::parse(address).unwrap()
    }

    const USER: Access = Access::Request { client: None, is_safe_navigation: true };

    #[test]
    fn cookies_go_where_they_belong() {
        let jar = Cookies::default();
        let page = url("https://a.example.org/dir/page");
        jar.set(&page, "a=1; Path=/", USER);
        jar.set(&page, "b=2; HttpOnly", USER);
        jar.set(&page, "c=3; Domain=example.org; Path=/", USER);
        jar.set(&page, "d=4; Domain=org; Path=/", USER);
        jar.set(&page, "e=5; Domain=other.org", USER);
        assert_eq!(jar.for_script(&page), "a=1; c=3");
        assert_eq!(jar.get(&page, USER), "b=2; a=1; c=3");
        assert_eq!(jar.get(&url("https://b.example.org/"), USER), "c=3");
        assert_eq!(jar.get(&url("https://evil-example.org/"), USER), "");
        jar.set_by_script(&page, "a=; Max-Age=0; Path=/");
        jar.set_by_script(&page, "b=x");
        assert_eq!(jar.get(&page, USER), "b=2; c=3");
    }

    #[test]
    fn other_sites_need_permission() {
        let jar = Cookies::default();
        let page = url("https://example.org/");
        jar.set(&page, "lax=1", USER);
        jar.set(&page, "strict=1; SameSite=Strict", USER);
        jar.set(&page, "none=1; SameSite=None; Secure", USER);
        jar.set(&page, "bad=1; SameSite=None", USER);
        let other = url("https://other.org/");
        let from = |client, is_safe_navigation| {
            jar.get(&page, Access::Request { client: Some(client), is_safe_navigation })
        };
        assert_eq!(from(&other, false), "none=1");
        assert_eq!(from(&other, true), "lax=1; none=1");
        assert_eq!(from(&url("https://a.example.org/"), false), "lax=1; strict=1; none=1");
    }

    #[test]
    fn lasting_cookies_can_be_saved() {
        let jar = Cookies::default();
        let page = url("https://a.example.org/dir/page");
        jar.set(&page, "session=1", USER);
        jar.set(&page, "a=1\t%0A; Max-Age=1000; HttpOnly; SameSite=Strict", USER);
        jar.set(&page, "b=2; Max-Age=1000; Domain=example.org; Path=/; Secure", USER);
        let text = jar.to_text();
        let restored = Cookies::default();
        restored.restore(&format!(
            "{text}nonsense\nx\ty\tz\n{}",
            text.replace("a\t", "old\t").replace(text.split('\t').nth(4).unwrap(), "1000")
        ));
        assert_eq!(restored.get(&page, USER), "a=1\t%0A; b=2");
        assert_eq!(restored.for_script(&page), "b=2");
        assert_eq!(restored.get(&url("https://b.example.org/"), USER), "b=2");
        assert_eq!(restored.to_text(), text);
    }

    #[test]
    fn dates_are_read() {
        let seconds =
            |text| parse_date(text).map(|t| t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs());
        assert_eq!(seconds("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1_445_412_480));
        assert_eq!(seconds("Wednesday, 21-Oct-15 07:28:00 GMT"), Some(1_445_412_480));
        assert_eq!(seconds("Thu, 29 Feb 2024 00:00:00 GMT"), Some(1_709_164_800));
        assert_eq!(seconds("nonsense"), None);
    }
}
