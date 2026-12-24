//! Which addresses belong together, and where a document is:
//! <https://html.spec.whatwg.org/multipage/browsers.html#sites>

use serde::{Deserialize, Serialize};
use url::{Host, Origin, Url};

/// The site of an origin, such as `https://example.org` for all hosts below
/// that name. Origins that stand for themselves have none.
pub fn site_of(origin: &Origin) -> Option<String> {
    let Origin::Tuple(scheme, host, _) = origin else { return None };
    // WebSockets belong to the pages that open them.
    let scheme = match scheme.as_str() {
        "ws" => "http",
        "wss" => "https",
        scheme => scheme,
    };
    let host = match host {
        Host::Domain(name) => {
            let name = name.to_ascii_lowercase();
            let own = psl::domain_str(&name).unwrap_or(&name);
            // With a dot at the end, it is another name for the same.
            if name.ends_with('.') { format!("{}.", own.trim_end_matches('.')) } else { own.to_owned() }
        }
        address => address.to_string(),
    };
    Some(format!("{scheme}://{host}"))
}

pub fn site(url: &Url) -> Option<String> {
    site_of(&url.origin())
}

/// <https://html.spec.whatwg.org/multipage/browsers.html#same-site>
pub fn is_same_site(a: &Url, b: &Url) -> bool {
    site(a).is_some_and(|a| Some(a) == site(b))
}

/// Where a document is: alone, or inside of others. This decides which cookies
/// and stored data it has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Place {
    /// The site of the page at the top.
    pub top: Option<String>,
    /// Whether this document or one around it is of another site.
    pub is_foreign: bool,
}

impl Place {
    /// That of a page.
    pub fn top(url: &Url) -> Self {
        // Files belong to nobody, but what sites store in frames there is apart from
        // what they store elsewhere.
        let file = || (url.scheme() == "file").then(|| "file://".to_owned());
        Self { top: site(url).or_else(file), is_foreign: false }
    }

    /// That of a document inside of the one that is here.
    pub fn inside(&self, url: &Url) -> Self {
        // Those without an address belong to who made them.
        if url.scheme() == "about" {
            return self.clone();
        }
        Self { top: self.top.clone(), is_foreign: self.is_foreign || !self.has(&url.origin()) }
    }

    /// Whether everything around is of the same site as an address:
    /// <https://httpwg.org/http-extensions/draft-ietf-httpbis-rfc6265bis.html#name-same-site-and-cross-site-re>
    pub fn is_same_site(&self, url: &Url) -> bool {
        !self.is_foreign && self.has(&url.origin())
    }

    fn has(&self, origin: &Origin) -> bool {
        self.top.is_some() && self.top == site_of(origin)
    }

    /// Names what an origin stores here:
    /// <https://storage.spec.whatwg.org/#obtain-a-storage-key>
    pub fn storage_key(&self, origin: &Origin) -> Option<String> {
        if !origin.is_tuple() {
            return None;
        }
        let own = origin.ascii_serialization();
        Some(match &self.top {
            Some(top) if self.is_foreign || !self.has(origin) => format!("{own} {top}"),
            _ => own,
        })
    }

    /// Names the set of cookies that a site has here with `Partitioned`.
    pub fn partition(&self, url: &Url) -> Option<String> {
        let top = self.top.as_ref()?;
        Some(if self.is_same_site(url) { top.clone() } else { format!("{top} foreign") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_a_place_of_their_own() {
        let url = |text: &str| Url::parse(text).unwrap();
        let file = Place::top(&url("file:///home/a.html"));
        assert!(!file.is_same_site(&url("file:///home/a.html")));
        let frame = file.inside(&url("https://a.org/"));
        assert_eq!(frame.storage_key(&url("https://a.org/").origin()).unwrap(), "https://a.org file://");
        assert_eq!(frame.partition(&url("https://a.org/")).unwrap(), "file:// foreign");
    }

    #[test]
    fn sites_are_above_hosts() {
        let url = |text: &str| Url::parse(text).unwrap();
        assert!(is_same_site(&url("https://a.example.co.uk/"), &url("wss://b.example.co.uk:8443/")));
        assert!(!is_same_site(&url("https://a.co.uk/"), &url("https://b.co.uk/")));
        assert!(!is_same_site(&url("https://example.org/"), &url("http://example.org/")));
        assert!(!is_same_site(&url("https://a.org./"), &url("https://a.org/")));
        assert!(!is_same_site(&url("data:,"), &url("data:,")));
        let page = Place::top(&url("https://a.org/"));
        let other = page.inside(&url("https://b.org/"));
        assert!(page.inside(&url("https://x.a.org/")).is_same_site(&url("https://a.org/")));
        assert!(!other.inside(&url("https://a.org/")).is_same_site(&url("https://a.org/")));
        assert_ne!(
            page.partition(&url("https://a.org/")),
            other.inside(&url("https://a.org/")).partition(&url("https://a.org/"))
        );
    }
}
