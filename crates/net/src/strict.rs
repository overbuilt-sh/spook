//! Hosts that only want to be asked with encryption:
//! <https://www.rfc-editor.org/rfc/rfc6797>
//!
//! Pages that are inside of others, or what they load from elsewhere, are not
//! changed by this. Otherwise others could write something into this list, a
//! host for every bit, and read it again on any page.

use crate::{Request, record};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
use url::{Host, Url};

const MAX_HOSTS: usize = 10_000;
/// Hosts say this again with every answer.
const MAX_AGE: u64 = 2 * 365 * 24 * 60 * 60;

#[derive(Clone, Copy, Debug)]
struct Wish {
    end: SystemTime,
    /// Whether all hosts below want the same.
    with_others: bool,
}

/// The hosts that said so. All pages of a browser share them.
#[derive(Default)]
pub struct StrictHosts {
    known: Mutex<HashMap<String, Wish>>,
    version: AtomicU64,
}

fn host(url: &Url) -> Option<&str> {
    match url.host()? {
        Host::Domain(name) => Some(name.trim_end_matches('.')),
        _ => None,
    }
}

/// How many seconds a header asks for, and whether also for hosts below:
/// <https://www.rfc-editor.org/rfc/rfc6797#section-6.1>
fn parse(header: &str) -> Option<(u64, bool)> {
    let (mut age, mut with_others) = (None, false);
    for part in header.split(';').map(str::trim).filter(|part| !part.is_empty()) {
        let (name, value) =
            part.split_once('=').map_or((part, None), |(n, v)| (n.trim_end(), Some(v.trim())));
        if name.eq_ignore_ascii_case("max-age") {
            let digits = value?.trim_matches('"');
            if age.is_some() || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            age = Some(digits.parse().unwrap_or(MAX_AGE).min(MAX_AGE));
        } else if name.eq_ignore_ascii_case("includesubdomains") {
            if with_others || value.is_some() {
                return None;
            }
            with_others = true;
        }
    }
    Some((age?, with_others))
}

impl StrictHosts {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Wish>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Goes up with every change.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    /// Takes note of what an answer says.
    pub(crate) fn hear(&self, url: &Url, header: &str) {
        let Some(host) = host(url).filter(|_| url.scheme() == "https") else { return };
        let Some((age, with_others)) = parse(header) else { return };
        let mut known = self.lock();
        if age == 0 {
            if known.remove(host).is_some() {
                self.version.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        let now = SystemTime::now();
        if known.len() >= MAX_HOSTS && !known.contains_key(host) {
            known.retain(|_, wish| wish.end > now);
            let first = known.iter().min_by_key(|(_, wish)| wish.end).map(|(host, _)| host.clone());
            if let Some(first) = first.filter(|_| known.len() >= MAX_HOSTS) {
                known.remove(&first);
            }
        }
        let end = now + Duration::from_secs(age);
        let old = known.insert(host.to_owned(), Wish { end, with_others });
        // Most answers only move the end by a little.
        let is_same = old.is_some_and(|old| {
            old.with_others == with_others
                && end.duration_since(old.end).is_ok_and(|more| more < Duration::from_secs(24 * 60 * 60))
        });
        if !is_same {
            self.version.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn has(&self, url: &Url) -> bool {
        let Some(host) = host(url) else { return false };
        let (known, now) = (self.lock(), SystemTime::now());
        let mut names = std::iter::successors(Some(host), |name| name.split_once('.').map(|(_, rest)| rest));
        names.any(|name| {
            known
                .get(name)
                .is_some_and(|wish| wish.end > now && (wish.with_others || name.len() == host.len()))
        })
    }

    /// Lets a request go to the safe address of a host that wants this.
    pub(crate) fn upgrade(&self, request: &mut Request) {
        let is_own = request.place.as_ref().is_none_or(|place| {
            let mut safe = request.url.clone();
            _ = safe.set_scheme("https");
            place.is_same_site(&request.url) || place.is_same_site(&safe)
        });
        if is_own && request.url.scheme() == "http" && self.has(&request.url) {
            _ = request.url.set_scheme("https");
        }
    }

    /// These as text for [`Self::restore`].
    pub fn to_text(&self) -> String {
        let (known, now) = (self.lock(), SystemTime::now());
        let write = |(host, wish): (&String, &Wish)| {
            let end = wish.end.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs().to_string();
            let others = if wish.with_others { "with-others" } else { "" };
            (wish.end > now).then(|| record::write(&[host, &end, others]))
        };
        known.iter().filter_map(write).collect()
    }

    pub fn restore(&self, text: &str) {
        let now = SystemTime::now();
        let latest = now + Duration::from_secs(MAX_AGE);
        let read = |line| {
            let [host, end, others] = &record::read(line)[..] else { return None };
            let end = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(end.parse().ok()?))?;
            let wish = Wish { end: end.min(latest), with_others: !others.is_empty() };
            (end > now).then(|| (host.clone(), wish))
        };
        self.lock().extend(text.lines().filter_map(read).take(MAX_HOSTS));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Place;

    #[test]
    fn hosts_ask_for_encryption() {
        let url = |url: &str| Url::parse(url).unwrap();
        let hosts = StrictHosts::default();
        let ask = |hosts: &StrictHosts, to: &str, place: Option<Place>| {
            let mut request = Request { place, ..Request::get(url(to), None) };
            hosts.upgrade(&mut request);
            String::from(request.url)
        };
        // Only safe answers count.
        hosts.hear(&url("http://a.example/"), "max-age=100");
        assert_eq!(ask(&hosts, "http://a.example/", None), "http://a.example/");
        hosts.hear(&url("https://a.example/"), "max-age=\"100\"; unknown");
        assert_eq!(ask(&hosts, "http://a.example:80/x", None), "https://a.example/x");
        assert_eq!(ask(&hosts, "http://a.example:81/", None), "https://a.example:81/");
        assert_eq!(ask(&hosts, "http://b.a.example/", None), "http://b.a.example/");
        hosts.hear(&url("https://a.example/"), "includeSubDomains; max-age=100");
        assert_eq!(ask(&hosts, "http://b.a.example/", None), "https://b.a.example/");
        // Others cannot find out whether this was visited.
        let elsewhere = Place::top(&url("https://other.example/"));
        assert_eq!(ask(&hosts, "http://a.example/", Some(elsewhere)), "http://a.example/");
        let copy = StrictHosts::default();
        copy.restore(&hosts.to_text());
        assert_eq!(ask(&copy, "http://b.a.example/", None), "https://b.a.example/");
        hosts.hear(&url("https://a.example/"), "max-age=0");
        assert_eq!(ask(&hosts, "http://a.example/", None), "http://a.example/");
        assert_eq!(parse("max-age=1; max-age=2"), None);
        assert_eq!(parse("includeSubDomains"), None);
    }
}
