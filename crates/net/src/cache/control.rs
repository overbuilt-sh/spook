//! How long answers may be used again:
//! <https://www.rfc-editor.org/rfc/rfc9111#section-4.2>

use super::{Entry, all};
use std::time::{Duration, SystemTime};

/// What is not said is guessed, but never for longer.
const LONGEST_GUESS: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// More is treated as this: <https://www.rfc-editor.org/rfc/rfc9111#section-1.2.2>
const LONGEST: u64 = 1 << 31;

/// The first value of a directive of `Cache-Control`. It is empty if the
/// directive has none.
fn directive(headers: &[(String, String)], name: &str) -> Option<String> {
    let text = all(headers, "cache-control")?;
    let (mut start, mut is_quoted) = (0, false);
    let mut parts = Vec::new();
    for (at, c) in text.char_indices() {
        match c {
            '"' => is_quoted = !is_quoted,
            ',' if !is_quoted => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts.iter().find_map(|part| {
        let (own, value) = part.split_once('=').unwrap_or((part, ""));
        own.trim().eq_ignore_ascii_case(name).then(|| value.trim().trim_matches('"').to_owned())
    })
}

/// What is no number counts as none at all, so that nothing stays by mistake.
fn seconds(text: &str) -> Duration {
    let is_number = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    Duration::from_secs(if is_number { text.parse().unwrap_or(LONGEST).min(LONGEST) } else { 0 })
}

fn date(headers: &[(String, String)], name: &str) -> Option<SystemTime> {
    let value = headers.iter().find(|(known, _)| known.eq_ignore_ascii_case(name));
    httpdate::parse_http_date(value?.1.trim()).ok()
}

/// Whether an answer may be kept:
/// <https://www.rfc-editor.org/rfc/rfc9111#section-3>
pub fn may_be_kept(status: u16, headers: &[(String, String)]) -> bool {
    // Parts are not put together here, and changes belong to another answer.
    if !(200..600).contains(&status)
        || matches!(status, 206 | 304)
        || directive(headers, "no-store").is_some()
    {
        return false;
    }
    // Every request would have to be the same.
    if all(headers, "vary").is_some_and(|names| names.split(',').any(|name| name.trim() == "*")) {
        return false;
    }
    is_guessable(status, headers)
        || directive(headers, "max-age").is_some()
        || headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("expires"))
}

/// <https://www.rfc-editor.org/rfc/rfc9110#section-15.1>
fn is_guessable(status: u16, headers: &[(String, String)]) -> bool {
    matches!(status, 200 | 203 | 204 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501)
        || directive(headers, "public").is_some()
}

impl Entry {
    /// How long this can be used without asking, counted from when it was made.
    fn lifetime(&self) -> Duration {
        if let Some(value) = directive(&self.headers, "max-age") {
            return seconds(&value);
        }
        let made = date(&self.headers, "date").unwrap_or(self.answered);
        if self.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("expires")) {
            let end = date(&self.headers, "expires");
            return end.and_then(|end| end.duration_since(made).ok()).unwrap_or_default();
        }
        if !is_guessable(self.status, &self.headers) {
            return Duration::ZERO;
        }
        // These say themselves that they are for good.
        if matches!(self.status, 301 | 308) {
            return LONGEST_GUESS;
        }
        let changed = date(&self.headers, "last-modified");
        let unchanged = changed.and_then(|changed| made.duration_since(changed).ok());
        (unchanged.unwrap_or_default() / 10).min(LONGEST_GUESS)
    }

    /// <https://www.rfc-editor.org/rfc/rfc9111#section-4.2.3>
    fn age(&self, now: SystemTime) -> Duration {
        let since = |from: SystemTime, to: SystemTime| to.duration_since(from).unwrap_or_default();
        let apparent = date(&self.headers, "date").map(|made| since(made, self.answered)).unwrap_or_default();
        let told = all(&self.headers, "age").unwrap_or_default();
        let told = seconds(told.split(',').next().unwrap_or("").trim());
        // If the clock was turned back, nobody knows.
        let kept = now.duration_since(self.answered).unwrap_or(Duration::MAX);
        apparent.max(told + since(self.asked, self.answered)).saturating_add(kept)
    }

    /// Whether this can be used without asking, or as long as someone asks
    /// afterwards: <https://www.rfc-editor.org/rfc/rfc5861#section-3>
    pub fn freshness(&self, now: SystemTime) -> Freshness {
        let (age, lifetime) = (self.age(now), self.lifetime());
        if directive(&self.headers, "no-cache").is_some() {
            return Freshness::Stale;
        }
        if age < lifetime {
            return Freshness::Fresh;
        }
        let extra = directive(&self.headers, "stale-while-revalidate").map(|value| seconds(&value));
        let is_strict = directive(&self.headers, "must-revalidate").is_some();
        match extra {
            Some(extra) if !is_strict && age < lifetime + extra => Freshness::Usable,
            _ => Freshness::Stale,
        }
    }

    /// Whether this was made less than some time ago.
    pub fn is_younger(&self, limit: Duration, now: SystemTime) -> bool {
        self.age(now) < limit
    }

    /// Whether this can ever save anything.
    pub fn is_useful(&self) -> bool {
        self.has_validator() || self.freshness(self.answered) != Freshness::Stale
    }

    pub fn has_validator(&self) -> bool {
        self.headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("etag") || name.eq_ignore_ascii_case("last-modified"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    /// Too old, but still good while a newer one is on its way.
    Usable,
    Stale,
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::body::Bytes;

    /// What an answer with these headers is some seconds after it came.
    fn after(status: u16, headers: &[(&str, &str)], later: u64) -> Freshness {
        let answered = httpdate::parse_http_date("Wed, 21 Oct 2015 07:28:00 GMT").unwrap();
        let entry = Entry {
            url: "https://a.org/".to_owned(),
            status,
            status_text: String::new(),
            headers: headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect(),
            varied: Vec::new(),
            body: Bytes::new(),
            arrived: 0,
            asked: answered,
            answered,
            space: spook_policy::Space::Public,
        };
        entry.freshness(answered + Duration::from_secs(later))
    }

    #[test]
    fn answers_say_how_long_they_last() {
        use Freshness::{Fresh, Stale, Usable};
        let control = |value, later| after(200, &[("Cache-Control", value)], later);
        assert_eq!((control("max-age=10", 9), control("max-age=10", 10)), (Fresh, Stale));
        assert_eq!(control("private, MAX-AGE=\"10\"", 9), Fresh);
        assert_eq!(control("a=\"max-age=10, \", b", 0), Stale);
        assert_eq!((control("max-age=-1", 0), control("max-age=1x", 0)), (Stale, Stale));
        assert_eq!(control("max-age=99999999999999999999", 1 << 30), Fresh);
        assert_eq!(control("max-age=10, no-cache", 0), Stale);
        assert_eq!(control("max-age=10, stale-while-revalidate=5", 14), Usable);
        assert_eq!(control("max-age=10, stale-while-revalidate=5", 15), Stale);
        assert_eq!(control("max-age=10, stale-while-revalidate=5, must-revalidate", 12), Stale);
        assert_eq!(after(200, &[("cache-control", "max-age=10"), ("age", "8")], 2), Stale);
        let expires = |value| after(200, &[("Expires", value)], 5);
        assert_eq!(expires("Wed, 21 Oct 2015 07:28:10 GMT"), Fresh);
        assert_eq!((expires("Wed, 21 Oct 2015 07:28:01 GMT"), expires("0")), (Stale, Stale));
        let expired = [("Expires", "0"), ("Cache-Control", "max-age=10")];
        assert_eq!(after(200, &expired, 5), Fresh);
    }

    #[test]
    fn the_rest_is_guessed() {
        use Freshness::{Fresh, Stale};
        // A hundred seconds before.
        let changed = [("Last-Modified", "Wed, 21 Oct 2015 07:26:20 GMT")];
        assert_eq!((after(200, &changed, 9), after(200, &changed, 10)), (Fresh, Stale));
        assert_eq!((after(500, &changed, 0), after(200, &[], 0)), (Stale, Stale));
        assert_eq!((after(301, &[], 1000), after(302, &[], 0)), (Fresh, Stale));
    }

    #[test]
    fn some_answers_are_not_kept() {
        let keeps = |status, name: &str, value: &str| may_be_kept(status, &[(name.into(), value.into())]);
        assert!(keeps(200, "a", "b") && keeps(302, "cache-control", "max-age=1") && !keeps(302, "a", "b"));
        assert!(!keeps(200, "cache-control", "max-age=10, No-Store") && !keeps(200, "vary", "a, *"));
        assert!(!keeps(206, "cache-control", "max-age=1"));
    }
}
