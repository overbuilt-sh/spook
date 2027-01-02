//! Which powerful things documents may do:
//! <https://w3c.github.io/webappsec-permissions-policy/>

use crate::csp::Sources;
use crate::fields::{self, Field, Item};
use std::sync::OnceLock;
use url::{Origin, Url};

/// What policies decide about, out of what Spook can do, and whether documents
/// of other origins may do it unless something says otherwise.
const FEATURES: [(&str, bool); 12] = [
    ("cross-origin-isolated", false),
    ("sync-xhr", true),
    ("clipboard-read", false),
    ("clipboard-write", false),
    ("storage-access", true),
    ("geolocation", false),
    ("gamepad", false),
    ("media-playback-while-not-visible", true),
    ("fullscreen", false),
    ("camera", false),
    ("microphone", false),
    ("display-capture", false),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Feature(usize);

impl Feature {
    pub const ISOLATION: Self = Self(0);
    pub const SYNC_XHR: Self = Self(1);
    pub const CLIPBOARD_READ: Self = Self(2);
    pub const CLIPBOARD_WRITE: Self = Self(3);
    pub const STORAGE_ACCESS: Self = Self(4);
    pub const GEOLOCATION: Self = Self(5);
    pub const GAMEPAD: Self = Self(6);
    /// <https://wicg.github.io/iframe-media-pausing/>
    pub const HIDDEN_MEDIA: Self = Self(7);
    /// <https://fullscreen.spec.whatwg.org/#permissions-policy-integration>
    pub const FULLSCREEN: Self = Self(8);
    pub const CAMERA: Self = Self(9);
    pub const MICROPHONE: Self = Self(10);
    pub const DISPLAY_CAPTURE: Self = Self(11);

    pub fn all() -> impl Iterator<Item = Self> {
        (0..FEATURES.len()).map(Self)
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::all().find(|feature| feature.name() == name)
    }

    pub fn name(self) -> &'static str {
        FEATURES[self.0].0
    }

    fn is_for_all(self) -> bool {
        FEATURES[self.0].1
    }
}

/// Those who may use something.
#[derive(Clone, Debug, Default)]
struct Allowlist {
    all: bool,
    /// The origins that the words `self` and `src` stand for.
    origins: Vec<Origin>,
    /// Whether this names the origin of the document that has it.
    own: bool,
    sources: Sources,
    texts: Vec<String>,
}

impl Allowlist {
    /// The value of a feature in a header.
    fn from_field(field: &Field) -> Option<Self> {
        let items = match &field.item {
            Item::List(items) => items.as_slice(),
            item @ (Item::Token(_) | Item::String(_)) => std::slice::from_ref(item),
            _ => return None,
        };
        let has = |word: &str| items.iter().any(|item| item.token() == Some(word));
        let texts: Vec<String> = items.iter().filter_map(|item| item.string().map(str::to_owned)).collect();
        // Words in quotes and the like mean nothing here.
        let is_place = |text: &&String| !text.starts_with('\'') && text.as_str() != "*";
        let texts: Vec<String> = texts.iter().filter(is_place).cloned().collect();
        let sources = Sources::parse(texts.iter().map(String::as_str));
        Some(Self { all: has("*"), own: has("self"), origins: Vec::new(), sources, texts })
    }

    /// The words after a feature in an `allow` attribute.
    fn from_words(words: &[&str], own: &Origin, target: Option<&Origin>) -> Self {
        let has = |name: &str| words.iter().any(|word| word.eq_ignore_ascii_case(name));
        let mut origins = Vec::new();
        if has("'self'") {
            origins.push(own.clone());
        }
        if words.is_empty() || has("'src'") {
            origins.extend(target.cloned());
        }
        let named = words.iter().filter_map(|word| Url::parse(word).ok());
        let named = named
            .filter(|url| url.scheme() != "blob" && url.username().is_empty() && url.password().is_none());
        origins.extend(named.map(|url| url.origin()).filter(Origin::is_tuple));
        Self { all: words.contains(&"*"), origins, ..Self::default() }
    }

    fn has(&self, origin: &Origin, own: &Origin) -> bool {
        self.all
            || (self.own && origin == own)
            || self.origins.contains(origin)
            || (origin.is_tuple()
                && Url::parse(&origin.ascii_serialization())
                    .is_ok_and(|url| self.sources.matches(&url, origin, false)))
    }
}

/// What the element around a document says about it.
pub struct Container<'a> {
    pub around: &'a Permissions,
    /// The `allow` attribute, if it can have one.
    pub allow: &'a str,
    /// Where it leads.
    pub target: Option<Origin>,
}

#[derive(Clone, Debug)]
pub struct Permissions {
    own: Origin,
    inherited: [bool; FEATURES.len()],
    declared: Vec<(Feature, Allowlist)>,
    /// The names of places to send reports to.
    endpoints: Vec<(Feature, String)>,
}

impl Default for Permissions {
    fn default() -> Self {
        // All of these are the same, but nobody else has that origin.
        static NOBODY: OnceLock<Origin> = OnceLock::new();
        let own = NOBODY.get_or_init(Origin::new_opaque).clone();
        Self { own, inherited: [true; FEATURES.len()], declared: Vec::new(), endpoints: Vec::new() }
    }
}

impl Permissions {
    /// Reads the header of a response.
    pub fn from_header(header: Option<&str>, own: Origin) -> Self {
        let members = header.and_then(fields::dictionary).unwrap_or_default();
        let known = || members.iter().filter_map(|(name, field)| Some((Feature::from_name(name)?, field)));
        let endpoint = |field: &Field| field.parameter("report-to").and_then(Item::token).map(str::to_owned);
        Self {
            own,
            declared: known().filter_map(|(f, field)| Some((f, Allowlist::from_field(field)?))).collect(),
            endpoints: known().filter_map(|(feature, field)| Some((feature, endpoint(field)?))).collect(),
            ..Self::default()
        }
    }

    /// Puts the document, of the given origin, into an element or at the top.
    pub fn enter(&mut self, own: Origin, container: Option<&Container>) {
        self.own = own;
        for feature in Feature::all() {
            let is_enabled = container.is_none_or(|container| container.allows(feature, &self.own));
            self.inherited[feature.0] = is_enabled;
        }
    }

    pub fn origin(&self) -> &Origin {
        &self.own
    }

    fn declared(&self, feature: Feature) -> Option<&Allowlist> {
        self.declared.iter().find(|(known, _)| *known == feature).map(|(_, list)| list)
    }

    /// <https://w3c.github.io/webappsec-permissions-policy/#algo-get-feature-value>
    fn hands_on(&self, feature: Feature, origin: &Origin) -> bool {
        self.inherited[feature.0] && self.declared(feature).is_none_or(|list| list.has(origin, &self.own))
    }

    /// Whether a document of some origin may use a feature here:
    /// <https://w3c.github.io/webappsec-permissions-policy/#algo-check-permissions-policy>
    pub fn allows(&self, feature: Feature, origin: &Origin) -> bool {
        self.hands_on(feature, origin)
            && (self.declared(feature).is_some() || feature.is_for_all() || *origin == self.own)
    }

    pub fn allows_own(&self, feature: Feature) -> bool {
        self.allows(feature, &self.own)
    }

    pub fn endpoint(&self, feature: Feature) -> Option<&str> {
        self.endpoints.iter().find(|(known, _)| *known == feature).map(|(_, name)| name.as_str())
    }

    /// Who may use a feature, as scripts see it.
    pub fn allowlist(&self, feature: Feature) -> Vec<String> {
        if !self.inherited[feature.0] {
            return Vec::new();
        }
        let own = self.own.ascii_serialization();
        match self.declared(feature) {
            Some(list) if list.all => vec!["*".to_owned()],
            Some(list) => list.own.then_some(own).into_iter().chain(list.texts.iter().cloned()).collect(),
            None if feature.is_for_all() => vec!["*".to_owned()],
            None => vec![own],
        }
    }
}

impl Container<'_> {
    /// Whether a document of some origin in this element may use a feature:
    /// <https://w3c.github.io/webappsec-permissions-policy/#algo-define-inherited-policy-in-container>
    pub fn allows(&self, feature: Feature, origin: &Origin) -> bool {
        let own = &self.around.own;
        if !self.around.hands_on(feature, own) || !self.around.hands_on(feature, origin) {
            return false;
        }
        let says = self.allow.split(';').find_map(|part| {
            let words: Vec<&str> = part.split_ascii_whitespace().collect();
            let (name, words) = words.split_first()?;
            (*name == feature.name()).then(|| Allowlist::from_words(words, own, self.target.as_ref()))
        });
        match says {
            Some(list) => list.has(origin, own),
            None => feature.is_for_all() || origin == own,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(url: &str) -> Origin {
        Url::parse(url).unwrap().origin()
    }

    fn page(header: &str) -> Permissions {
        Permissions::from_header(Some(header), origin("https://own.example"))
    }

    #[test]
    fn headers_name_origins() {
        let [own, other, sub] =
            ["https://own.example", "https://other.example", "https://a.other.example"].map(origin);
        let allowed = |header: &str| {
            let page = page(header);
            [&own, &other, &sub].map(|origin| page.allows(Feature::SYNC_XHR, origin))
        };
        assert_eq!(allowed(""), [true, true, true]);
        assert_eq!(allowed("sync-xhr=()"), [false, false, false]);
        assert_eq!(allowed("sync-xhr=self"), [true, false, false]);
        assert_eq!(allowed("sync-xhr=*"), [true, true, true]);
        assert_eq!(allowed("sync-xhr=(self \"https://other.example\")"), [true, true, false]);
        assert_eq!(allowed("sync-xhr=(\"https://*.other.example\")"), [false, false, true]);
        assert_eq!(allowed("sync-xhr=(\"*\" \"'self'\")"), [false, false, false]);
        // Nothing counts if any of it is wrong.
        assert_eq!(allowed("sync-xhr=(), ="), [true, true, true]);
        let page = page("sync-xhr=(self \"https://x.example\");report-to=there");
        assert_eq!(page.allowlist(Feature::SYNC_XHR), ["https://own.example", "https://x.example"]);
        assert_eq!(page.endpoint(Feature::SYNC_XHR), Some("there"));
    }

    #[test]
    fn frames_get_what_is_handed_on() {
        let other = origin("https://other.example");
        let inside = |header: &str, allow: &str, feature: Feature, origin: &Origin| {
            let around = page(header);
            let target = Some(other.clone());
            Container { around: &around, allow, target }.allows(feature, origin)
        };
        let isolation = Feature::ISOLATION;
        assert!(!inside("", "", isolation, &other));
        assert!(inside("", "cross-origin-isolated", isolation, &other));
        assert!(inside("", "x; cross-origin-isolated 'SRC'", isolation, &other));
        assert!(inside("", "cross-origin-isolated https://other.example/path", isolation, &other));
        assert!(!inside("", "cross-origin-isolated 'none'", isolation, &other));
        assert!(!inside("", "cross-origin-isolated 'self'", isolation, &other));
        // The first one counts, and the header is asked before.
        assert!(!inside("", "sync-xhr 'none'; sync-xhr *", Feature::SYNC_XHR, &other));
        assert!(!inside("cross-origin-isolated=self", "cross-origin-isolated *", isolation, &other));
        // Origins that nobody else has only match if everything does.
        let nobody = Origin::new_opaque();
        assert!(!inside("", "cross-origin-isolated", isolation, &nobody));
        assert!(inside("", "cross-origin-isolated *", isolation, &nobody));
        // Films in hidden frames play unless somebody says otherwise.
        let media = Feature::HIDDEN_MEDIA;
        assert!(inside("", "autoplay *", media, &other));
        assert!(!inside("", "media-playback-while-not-visible 'none'; autoplay *", media, &other));
        assert!(!inside("media-playback-while-not-visible=()", "", media, &other));
    }

    #[test]
    fn what_is_missing_does_not_come_back() {
        let around = page("sync-xhr=()");
        let own = origin("https://own.example");
        let mut child = page("sync-xhr=*");
        child.enter(own, Some(&Container { around: &around, allow: "sync-xhr *", target: None }));
        assert!(!child.allows_own(Feature::SYNC_XHR));
        assert!(child.allowlist(Feature::SYNC_XHR).is_empty());
    }
}
