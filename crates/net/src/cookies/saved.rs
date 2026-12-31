//! Cookies as text, for the profile.

use super::parse::MAX_AGE;
use super::{Cookie, Cookies, MAX_COOKIES, SameSite};
use crate::record;
use std::time::{Duration, SystemTime};

impl SameSite {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Lax => "lax",
            Self::Strict => "strict",
        }
    }
}

fn write(cookie: &Cookie, now: SystemTime) -> Option<String> {
    let expires = cookie.expires.filter(|time| *time > now)?;
    let seconds = expires.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs().to_string();
    let flag = |on: bool, name: &'static str| if on { name } else { "" };
    Some(record::write(&[
        &cookie.name,
        &cookie.value,
        &cookie.domain,
        &cookie.path,
        &seconds,
        cookie.same_site.name(),
        flag(cookie.host_only, "host-only"),
        flag(cookie.secure, "secure"),
        flag(cookie.http_only, "http-only"),
        cookie.partition.as_deref().unwrap_or(""),
    ]))
}

fn read(line: &str, now: SystemTime) -> Option<Cookie> {
    let fields = record::read(line);
    let [name, value, domain, path, seconds, same_site, host_only, secure, http_only, rest @ ..] =
        &fields[..]
    else {
        return None;
    };
    let expires = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds.parse().ok()?))?;
    (expires > now).then(|| Cookie {
        name: name.clone(),
        value: value.clone(),
        domain: domain.clone(),
        host_only: !host_only.is_empty(),
        path: path.clone(),
        expires: Some(expires.min(now + MAX_AGE)),
        secure: !secure.is_empty(),
        http_only: !http_only.is_empty(),
        same_site: match same_site.as_str() {
            "none" => SameSite::None,
            "lax" => SameSite::Lax,
            _ => SameSite::Strict,
        },
        // Earlier versions had none.
        partition: rest.first().filter(|partition| !partition.is_empty()).cloned(),
    })
}

impl Cookies {
    /// The cookies that outlive the session, as text for [`Cookies::restore`].
    pub fn to_text(&self) -> String {
        let now = SystemTime::now();
        self.lock().list.iter().filter_map(|known| write(&known.cookie, now)).collect()
    }

    /// Adds saved cookies, except for those that expired since. Lines that
    /// make no sense are left out.
    pub fn restore(&self, text: &str) {
        let now = SystemTime::now();
        let mut jar = self.lock();
        for cookie in text.lines().filter_map(|line| read(line, now)).take(MAX_COOKIES) {
            jar.add(cookie, None);
        }
    }
}
