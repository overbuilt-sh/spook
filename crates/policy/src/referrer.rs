//! <https://w3c.github.io/webappsec-referrer-policy/>

use crate::is_trustworthy;
use serde::{Deserialize, Serialize};
use url::Url;

/// What a request says about where it comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReferrerPolicy {
    /// That of the document, or else the default.
    #[default]
    Unset,
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

const NAMES: [(&str, ReferrerPolicy); 8] = [
    ("no-referrer", ReferrerPolicy::NoReferrer),
    ("no-referrer-when-downgrade", ReferrerPolicy::NoReferrerWhenDowngrade),
    ("same-origin", ReferrerPolicy::SameOrigin),
    ("origin", ReferrerPolicy::Origin),
    ("strict-origin", ReferrerPolicy::StrictOrigin),
    ("origin-when-cross-origin", ReferrerPolicy::OriginWhenCrossOrigin),
    ("strict-origin-when-cross-origin", ReferrerPolicy::StrictOriginWhenCrossOrigin),
    ("unsafe-url", ReferrerPolicy::UnsafeUrl),
];

/// Addresses longer than this only tell their origin.
const MAX_LENGTH: usize = 4096;

impl ReferrerPolicy {
    /// That of an attribute or option.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim_matches([' ', '\t', '\n', '\r', '\x0c']);
        NAMES.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, policy)| *policy)
    }

    /// The last one of a header that is known. One part that could not be a
    /// name spoils all of it.
    pub fn from_header(value: &str) -> Option<Self> {
        let is_name = |name: &str| name.trim().chars().all(|c| c.is_ascii_alphabetic() || c == '-');
        if !value.split(',').all(is_name) {
            return None;
        }
        value.split(',').rev().find_map(Self::from_name)
    }

    /// That of a `<meta>`, where old names still count:
    /// <https://html.spec.whatwg.org/multipage/semantics.html#meta-referrer>
    pub fn from_meta(content: &str) -> Option<Self> {
        match content.trim().to_ascii_lowercase().as_str() {
            "never" => Some(Self::NoReferrer),
            "default" => Some(Self::StrictOriginWhenCrossOrigin),
            "always" => Some(Self::UnsafeUrl),
            "origin-when-crossorigin" => Some(Self::OriginWhenCrossOrigin),
            name => Self::from_name(name),
        }
    }

    pub fn name(self) -> &'static str {
        NAMES.iter().find(|(_, policy)| *policy == self).map_or("", |(name, _)| name)
    }

    pub fn or(self, other: Self) -> Self {
        if self == Self::Unset { other } else { self }
    }

    /// The `Referer` of a request to `target`:
    /// <https://w3c.github.io/webappsec-referrer-policy/#determine-requests-referrer>
    pub fn referrer(self, source: &Url, target: &Url) -> Option<Url> {
        let full = strip(source)?;
        let mut origin = full.clone();
        origin.set_path("");
        origin.set_query(None);
        let full = if full.as_str().len() > MAX_LENGTH { origin.clone() } else { full };
        let is_same = source.origin() == target.origin();
        let is_downgrade = is_trustworthy(source) && !is_trustworthy(target);
        match self {
            Self::NoReferrer => None,
            Self::NoReferrerWhenDowngrade => (!is_downgrade).then_some(full),
            Self::SameOrigin => is_same.then_some(full),
            Self::Origin => Some(origin),
            Self::StrictOrigin => (!is_downgrade).then_some(origin),
            Self::OriginWhenCrossOrigin => Some(if is_same { full } else { origin }),
            Self::StrictOriginWhenCrossOrigin | Self::Unset => {
                if is_same {
                    Some(full)
                } else {
                    (!is_downgrade).then_some(origin)
                }
            }
            Self::UnsafeUrl => Some(full),
        }
    }
}

/// <https://w3c.github.io/webappsec-referrer-policy/#strip-url>
fn strip(url: &Url) -> Option<Url> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let mut url = url.clone();
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies_tell_as_much_as_they_say() {
        let url = |text: &str| Url::parse(text).unwrap();
        let from = url("https://u:p@a.example/b?c#d");
        let tell = |policy: ReferrerPolicy, to: &str| policy.referrer(&from, &url(to)).map(String::from);
        let (full, origin) =
            (Some("https://a.example/b?c".to_owned()), Some("https://a.example/".to_owned()));
        let (same, other, plain) = ("https://a.example/", "https://b.example/", "http://a.example/");
        let expected = [
            (ReferrerPolicy::NoReferrer, [None, None, None]),
            (ReferrerPolicy::NoReferrerWhenDowngrade, [full.clone(), full.clone(), None]),
            (ReferrerPolicy::SameOrigin, [full.clone(), None, None]),
            (ReferrerPolicy::Origin, [origin.clone(), origin.clone(), origin.clone()]),
            (ReferrerPolicy::StrictOrigin, [origin.clone(), origin.clone(), None]),
            (ReferrerPolicy::OriginWhenCrossOrigin, [full.clone(), origin.clone(), origin.clone()]),
            (ReferrerPolicy::Unset, [full.clone(), origin.clone(), None]),
            (ReferrerPolicy::UnsafeUrl, [full.clone(), full.clone(), full.clone()]),
        ];
        for (policy, results) in expected {
            assert_eq!([same, other, plain].map(|to| tell(policy, to)), results, "{policy:?}");
        }
        assert_eq!(ReferrerPolicy::UnsafeUrl.referrer(&url("file:///a"), &url(same)), None);
        let long = url(&format!("https://a.example/{}", "x".repeat(5000)));
        assert_eq!(ReferrerPolicy::UnsafeUrl.referrer(&long, &url(same)).map(String::from), origin);
    }

    #[test]
    fn the_last_known_policy_counts() {
        assert_eq!(ReferrerPolicy::from_header("origin, new-one"), Some(ReferrerPolicy::Origin));
        assert_eq!(ReferrerPolicy::from_header("origin, NO-referrer"), Some(ReferrerPolicy::NoReferrer));
        assert_eq!(ReferrerPolicy::from_header("\"origin\""), None);
        assert_eq!(ReferrerPolicy::from_name("never"), None);
        assert_eq!(ReferrerPolicy::from_meta("never"), Some(ReferrerPolicy::NoReferrer));
    }
}
