//! What a server or script says about a cookie:
//! <https://httpwg.org/http-extensions/draft-ietf-httpbis-rfc6265bis.html#name-the-set-cookie-header-field-2>

use super::{Access, Cookie, SameSite, date, host, is_inside, is_public, is_secure};
use std::time::{Duration, SystemTime};
use url::Url;

/// How long a name and value may be together, in bytes.
const MAX_LENGTH: usize = 4096;
const MAX_ATTRIBUTE: usize = 1024;
pub const MAX_AGE: Duration = Duration::from_secs(400 * 24 * 60 * 60);

/// Names that say how a cookie was set.
const PREFIXES: [&str; 4] = ["__Host-Http-", "__Host-", "__Http-", "__Secure-"];

/// What a cookie's name promises, if it has one of the prefixes.
fn prefix(name: &str) -> Option<&'static str> {
    let bytes = name.as_bytes();
    let has = |p: &&str| bytes.len() >= p.len() && bytes[..p.len()].eq_ignore_ascii_case(p.as_bytes());
    PREFIXES.into_iter().find(has)
}

fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t'])
}

/// The path of an address up to its last slash.
pub fn default_path(path: &str) -> String {
    match path.rfind('/') {
        None | Some(0) => "/".to_owned(),
        Some(end) => path[..end].to_owned(),
    }
}

/// Reads a cookie that comes from `url`, and whether that says for whom it is
/// with `SameSite`. Nothing if it may not be set.
pub fn parse(url: &Url, text: &str, access: &Access) -> Option<(Cookie, bool)> {
    if text.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7F) {
        return None;
    }
    let mut parts = text.split(';');
    let pair = parts.next()?;
    let (name, value) = pair.split_once('=').unwrap_or(("", pair));
    let (name, value) = (trim(name), trim(value));
    if (name.is_empty() && value.is_empty()) || name.len() + value.len() > MAX_LENGTH {
        return None;
    }
    let mut draft = Cookie {
        name: name.to_owned(),
        value: value.to_owned(),
        domain: host(url)?,
        host_only: true,
        path: default_path(url.path()),
        expires: None,
        secure: false,
        http_only: false,
        same_site: SameSite::Lax,
        partition: None,
    };
    let (mut max_age, mut domain, mut path, mut partitioned) = (None, None, None, false);
    let mut says_same_site = false;
    for part in parts {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let value = trim(value);
        if value.len() > MAX_ATTRIBUTE {
            continue;
        }
        match trim(name).to_ascii_lowercase().as_str() {
            "expires" => draft.expires = date::parse(value).or(draft.expires),
            "max-age" => max_age = age(value).or(max_age),
            // This names nothing at all.
            "domain" if value == "." => return None,
            "domain" => domain = Some(value.strip_prefix('.').unwrap_or(value).to_ascii_lowercase()),
            "path" => path = Some(value).filter(|value| value.starts_with('/')),
            "secure" => draft.secure = true,
            "httponly" => draft.http_only = true,
            "samesite" => {
                (draft.same_site, says_same_site) = match value.to_ascii_lowercase().as_str() {
                    "none" => (SameSite::None, true),
                    "strict" => (SameSite::Strict, true),
                    "lax" => (SameSite::Lax, true),
                    _ => (SameSite::Lax, false),
                }
            }
            "partitioned" => partitioned = true,
            _ => {}
        }
    }
    let has_domain = domain.as_ref().is_some_and(|domain| !domain.is_empty());
    if let Some(domain) = domain.filter(|domain| !domain.is_empty()) {
        if is_public(&domain) {
            if domain != draft.domain {
                return None;
            }
        } else if is_inside(&draft.domain, &domain) {
            draft.host_only = false;
            draft.domain = domain;
        } else {
            return None;
        }
    }
    let is_whole = path == Some("/");
    if let Some(path) = path {
        path.clone_into(&mut draft.path);
    }
    let now = SystemTime::now();
    let expires =
        max_age.map(|age| if age.is_zero() { SystemTime::UNIX_EPOCH } else { now + age }).or(draft.expires);
    draft.expires = expires.map(|time| time.min(now + MAX_AGE));
    if partitioned {
        draft.partition = Some(access.partition.clone()?);
    }
    let is_from_server = draft.http_only && !access.is_script;
    let is_for_host = draft.secure && is_whole && !has_domain;
    let keeps_promise = match prefix(name) {
        None => true,
        Some("__Secure-") => draft.secure,
        Some("__Http-") => draft.secure && is_from_server,
        Some("__Host-") => is_for_host,
        Some(_) => is_for_host && is_from_server,
    };
    let is_refused = (draft.secure && !is_secure(url))
        || (draft.http_only && access.is_script)
        || ((draft.same_site == SameSite::None || partitioned) && !draft.secure)
        || (draft.same_site != SameSite::None && !access.sets_same_site)
        || !keeps_promise
        // A server could not tell it from one with that name.
        || (name.is_empty() && prefix(value).is_some());
    (!is_refused).then_some((draft, says_same_site))
}

fn age(value: &str) -> Option<Duration> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = if digits.len() < value.len() { 0 } else { digits.parse().unwrap_or(u64::MAX) };
    Some(Duration::from_secs(seconds).min(MAX_AGE))
}
