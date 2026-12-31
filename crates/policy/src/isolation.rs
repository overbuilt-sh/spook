//! What keeps documents of different origins apart.

use crate::Destination;
use crate::fields::{self, Field, Item};
use serde::{Deserialize, Serialize};
use url::Url;

/// <https://html.spec.whatwg.org/multipage/browsers.html#embedder-policy-value>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Embedder {
    #[default]
    UnsafeNone,
    RequireCorp,
    Credentialless,
}

impl Embedder {
    pub fn name(self) -> &'static str {
        match self {
            Self::UnsafeNone => "unsafe-none",
            Self::RequireCorp => "require-corp",
            Self::Credentialless => "credentialless",
        }
    }

    /// Whether everything inside has to agree to being there.
    pub fn is_strict(self) -> bool {
        self != Self::UnsafeNone
    }
}

/// Of `Cross-Origin-Embedder-Policy`: what counts, and where to report to.
pub fn embedder(header: Option<&str>) -> (Embedder, Option<String>) {
    let Some(field) = header.and_then(fields::item) else { return Default::default() };
    let policy = match field.item.token() {
        Some("require-corp") => Embedder::RequireCorp,
        Some("credentialless") => Embedder::Credentialless,
        _ => return Default::default(),
    };
    (policy, reports_to(&field))
}

/// The name of a place to send reports to.
fn reports_to(field: &Field) -> Option<String> {
    field.parameter("report-to").and_then(Item::string).map(str::to_owned)
}

/// <https://html.spec.whatwg.org/multipage/browsers.html#cross-origin-opener-policy-value>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Opener {
    #[default]
    UnsafeNone,
    SameOriginAllowPopups,
    SameOrigin,
    NoopenerAllowPopups,
    /// Together with a strict embedder policy, which isolates a page.
    SameOriginPlusCoep,
}

impl Opener {
    pub fn name(self) -> &'static str {
        match self {
            Self::UnsafeNone => "unsafe-none",
            Self::SameOriginAllowPopups => "same-origin-allow-popups",
            Self::SameOrigin => "same-origin",
            Self::NoopenerAllowPopups => "noopener-allow-popups",
            Self::SameOriginPlusCoep => "same-origin-plus-coep",
        }
    }
}

/// All that a page says about windows that know each other, each with the name
/// of a place to send reports to:
/// <https://html.spec.whatwg.org/multipage/browsers.html#cross-origin-opener-policy>
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Openers {
    /// What counts.
    pub enforced: (Opener, Option<String>),
    /// What it would only like to hear about.
    pub reported: (Opener, Option<String>),
}

impl Openers {
    /// Of `Cross-Origin-Opener-Policy`, the one for reports only, and both
    /// embedder policies: <https://html.spec.whatwg.org/multipage/browsers.html#obtain-coop>
    pub fn from_headers(headers: [Option<&str>; 2], [embedder, reported]: [Embedder; 2]) -> Self {
        let read = |header: Option<&str>, embedder| {
            let endpoint = header.and_then(fields::item).and_then(|field| reports_to(&field));
            (opener(header, embedder), endpoint)
        };
        let either = if embedder.is_strict() { embedder } else { reported };
        Self { enforced: read(headers[0], embedder), reported: read(headers[1], either) }
    }
}

pub fn opener(header: Option<&str>, embedder: Embedder) -> Opener {
    let field = header.and_then(fields::item);
    match field.as_ref().and_then(|field| field.item.token()) {
        Some("same-origin") if embedder.is_strict() => Opener::SameOriginPlusCoep,
        Some("same-origin") => Opener::SameOrigin,
        Some("same-origin-allow-popups") => Opener::SameOriginAllowPopups,
        Some("noopener-allow-popups") => Opener::NoopenerAllowPopups,
        _ => Opener::UnsafeNone,
    }
}

/// Whether two documents after each other may be in the same group of
/// windows:
/// <https://html.spec.whatwg.org/multipage/browsers.html#matching-coop>
fn matches(a: (Opener, &url::Origin), b: (Opener, &url::Origin)) -> bool {
    match (a.0, b.0) {
        (Opener::UnsafeNone, Opener::UnsafeNone) => true,
        (Opener::UnsafeNone, _) | (_, Opener::UnsafeNone) => false,
        (one, other) => one == other && a.1 == b.1,
    }
}

/// Whether the new document of a window must not know the others of the old
/// one: <https://html.spec.whatwg.org/multipage/browsers.html#check-bcg-switch-navigation-coop>
pub fn separates(old: (Opener, &url::Origin), new: (Opener, &url::Origin), is_initial: bool) -> bool {
    if matches(old, new) {
        return new.0 == Opener::NoopenerAllowPopups;
    }
    // Who opens a window may let it have another policy.
    !(is_initial
        && matches!(old.0, Opener::SameOriginAllowPopups | Opener::NoopenerAllowPopups)
        && new.0 == Opener::UnsafeNone)
}

/// The same if what is only for reports counted. Pages that all ask for the same
/// in that way hear nothing of each other:
/// <https://html.spec.whatwg.org/multipage/browsers.html#check-bcg-switch-navigation-report-only>
pub fn would_separate(
    old: (&Openers, &url::Origin),
    new: (&Openers, &url::Origin),
    is_initial: bool,
) -> bool {
    let check = |a: &(Opener, _), b: &(Opener, _)| separates((a.0, old.1), (b.0, new.1), is_initial);
    check(&old.0.reported, &new.0.reported)
        && (check(&old.0.reported, &new.0.enforced) || check(&old.0.enforced, &new.0.reported))
}

/// An answer that a page may use without being able to read it.
#[derive(Clone, Copy, Debug)]
pub struct Resource<'a> {
    /// What was asked for first, for reports.
    pub url: &'a Url,
    /// Its `Cross-Origin-Resource-Policy`.
    pub says: Option<&'a str>,
    pub destination: Destination,
    /// Whether this is a document that would be inside of the page.
    pub is_document: bool,
    pub has_credentials: bool,
    pub is_same_origin: bool,
    /// Whether it is as good as that for who shares with its own site.
    pub is_same_site: bool,
}

impl Resource<'_> {
    /// Whether another origin may use this:
    /// <https://fetch.spec.whatwg.org/#cross-origin-resource-policy-internal-check>
    pub fn is_for(&self, embedder: Embedder) -> bool {
        if self.is_same_origin || (self.is_document && embedder == Embedder::UnsafeNone) {
            return true;
        }
        match self.says.map(str::trim) {
            Some("same-origin") => false,
            Some("same-site") => self.is_same_site,
            Some("cross-origin") => true,
            _ => match embedder {
                Embedder::UnsafeNone => true,
                Embedder::RequireCorp => false,
                Embedder::Credentialless => !self.has_credentials && !self.is_document,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers() {
        assert_eq!(
            embedder(Some("require-corp; report-to=\"x\"")),
            (Embedder::RequireCorp, Some("x".into()))
        );
        assert_eq!(embedder(Some("\"require-corp\"")).0, Embedder::UnsafeNone);
        assert_eq!(embedder(Some("require-corp, require-corp")).0, Embedder::UnsafeNone);
        assert_eq!(opener(Some("same-origin"), Embedder::RequireCorp), Opener::SameOriginPlusCoep);
        assert_eq!(opener(Some("same-origin"), Embedder::UnsafeNone), Opener::SameOrigin);
    }

    #[test]
    fn windows_are_separated() {
        let [a, b] = ["https://a.example", "https://b.example"].map(|u| Url::parse(u).unwrap().origin());
        let none = Opener::UnsafeNone;
        assert!(!separates((none, &a), (none, &b), false));
        assert!(separates((none, &a), (Opener::SameOrigin, &a), true));
        assert!(!separates((Opener::SameOrigin, &a), (Opener::SameOrigin, &a), false));
        assert!(separates((Opener::SameOrigin, &a), (Opener::SameOrigin, &b), false));
        assert!(!separates((Opener::SameOriginAllowPopups, &a), (none, &b), true));
        assert!(separates((Opener::SameOriginAllowPopups, &a), (none, &b), false));
    }

    #[test]
    fn pages_can_ask_what_a_policy_would_do() {
        let [a, b] = ["https://a.example", "https://b.example"].map(|u| Url::parse(u).unwrap().origin());
        let none = [Embedder::UnsafeNone; 2];
        let says = |enforced, reported| Openers::from_headers([enforced, reported], none);
        let asked = says(Some("unsafe-none; report-to=\"x\""), Some("same-origin; report-to=y"));
        // Only text is a name.
        assert_eq!(asked.enforced, (Opener::UnsafeNone, Some("x".into())));
        assert_eq!(asked.reported, (Opener::SameOrigin, None));
        let strict = [Embedder::UnsafeNone, Embedder::RequireCorp];
        let both = Openers::from_headers([Some("same-origin"); 2], strict);
        assert_eq!((both.enforced.0, both.reported.0), (Opener::SameOrigin, Opener::SameOriginPlusCoep));
        let (plain, alone) = (Openers::default(), says(Some("same-origin"), None));
        assert!(would_separate((&plain, &a), (&asked, &a), true));
        assert!(!would_separate((&asked, &a), (&asked, &a), true));
        assert!(would_separate((&asked, &a), (&asked, &b), true));
        // It is what the other one has already.
        assert!(!would_separate((&alone, &a), (&asked, &a), true));
        assert!(!would_separate((&plain, &a), (&alone, &a), true));
    }

    #[test]
    fn resources_say_who_may_have_them() {
        let url = Url::parse("https://a.example").unwrap();
        let resource = |says, has_credentials, is_document| Resource {
            url: &url,
            says,
            destination: Destination::Empty,
            is_document,
            has_credentials,
            is_same_origin: false,
            is_same_site: true,
        };
        let check = |says, embedder, credentials| resource(says, credentials, false).is_for(embedder);
        assert!(check(None, Embedder::UnsafeNone, true) && !check(None, Embedder::RequireCorp, false));
        assert!(!check(None, Embedder::Credentialless, true) && check(None, Embedder::Credentialless, false));
        assert!(check(Some("same-site"), Embedder::RequireCorp, true));
        assert!(!check(Some("same-origin"), Embedder::UnsafeNone, true));
        assert!(check(Some("Same-Origin"), Embedder::UnsafeNone, true));
        // Pages that ask for nothing may show others that are not for them.
        let document = |says, embedder| resource(says, false, true).is_for(embedder);
        assert!(document(Some("same-origin"), Embedder::UnsafeNone));
        assert!(!document(None, Embedder::Credentialless));
    }
}
