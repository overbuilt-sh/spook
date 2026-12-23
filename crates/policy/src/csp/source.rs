//! Lists of sources and what they match:
//! <https://w3c.github.io/webappsec-csp/#framework-directive-source-list>

use crate::integrity::Hash;
use url::{Origin, Url};

/// One expression of a list.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// Such as `'unsafe-inline'`, without the quotes and in lowercase.
    Keyword(String),
    Nonce(String),
    Hash(Hash),
    Scheme(String),
    Host {
        scheme: Option<String>,
        host: String,
        port: Option<String>,
        path: String,
    },
}

/// The sources of a directive.
#[derive(Clone, Debug, Default)]
pub struct Sources(Vec<Source>);

fn is_scheme(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
}

fn is_host(text: &str) -> bool {
    let name = text.strip_prefix("*.").unwrap_or(text);
    let is_label = |label: &str| {
        !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    text == "*" || name.strip_suffix('.').unwrap_or(name).split('.').all(is_label)
}

impl Source {
    fn parse(text: &str) -> Option<Self> {
        if let Some(quoted) = text.strip_prefix('\'') {
            let word = quoted.strip_suffix('\'')?;
            if let Some(nonce) = word.get(..6).filter(|w| w.eq_ignore_ascii_case("nonce-")) {
                let nonce = &word[nonce.len()..];
                let fits = |b: u8| b.is_ascii_alphanumeric() || b"+/-_=".contains(&b);
                return (!nonce.is_empty() && nonce.bytes().all(fits)).then(|| Self::Nonce(nonce.to_owned()));
            }
            return Some(match Hash::parse(word) {
                Some(hash) => Self::Hash(hash),
                None => Self::Keyword(word.to_ascii_lowercase()),
            });
        }
        if let Some(scheme) = text.strip_suffix(':').filter(|scheme| is_scheme(scheme)) {
            return Some(Self::Scheme(scheme.to_ascii_lowercase()));
        }
        let (scheme, rest) = match text.split_once("://") {
            Some((scheme, rest)) => (Some(scheme).filter(|scheme| is_scheme(scheme)).map(Some)?, rest),
            None => (None, text),
        };
        let (place, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match place.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (place, None),
        };
        if port.is_some_and(|p| p != "*" && (p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())))
            || !is_host(host)
            || path.contains(['?', '#'])
        {
            return None;
        }
        Some(Self::Host {
            scheme: scheme.map(str::to_ascii_lowercase),
            host: host.to_ascii_lowercase(),
            port: port.map(str::to_owned),
            path: path.to_owned(),
        })
    }

    /// <https://w3c.github.io/webappsec-csp/#match-url-to-source-expression>
    fn has(&self, url: &Url, own: &Origin, was_redirected: bool) -> bool {
        let own_scheme = match own {
            Origin::Tuple(scheme, ..) => Some(scheme.as_str()),
            Origin::Opaque(_) => None,
        };
        match self {
            Self::Scheme(scheme) => fits_scheme(scheme, url.scheme()),
            Self::Host { scheme: None, host, port: None, path } if host == "*" && path.is_empty() => {
                matches!(url.scheme(), "http" | "https" | "ws" | "wss")
                    || own_scheme.is_some_and(|own| fits_scheme(own, url.scheme()))
            }
            Self::Host { scheme, host, port, path } => {
                let scheme = scheme.as_deref().or(own_scheme);
                scheme.is_some_and(|scheme| fits_scheme(scheme, url.scheme()))
                    && url.host_str().is_some_and(|found| fits_host(host, found))
                    && fits_port(port.as_deref(), scheme, url)
                    && (was_redirected || fits_path(path, url.path()))
            }
            Self::Keyword(word) if word == "self" => is_own(url, own),
            _ => false,
        }
    }
}

/// Whether an address belongs to a page, which may also use the safer of two
/// protocols.
fn is_own(url: &Url, own: &Origin) -> bool {
    // What scripts made has an origin, but did not come from it.
    if url.scheme() == "blob" {
        return false;
    }
    let Origin::Tuple(scheme, host, port) = own else { return false };
    if url.origin() == *own {
        return true;
    }
    let default = |scheme: &str| match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    };
    let is_default = Some(*port) == default(scheme) && url.port_or_known_default() == default(url.scheme());
    url.host().is_some_and(|found| found.to_owned() == *host)
        && (url.port_or_known_default() == Some(*port) || is_default)
        && (matches!(url.scheme(), "https" | "wss") || (scheme == "http" && url.scheme() == "ws"))
}

/// <https://w3c.github.io/webappsec-csp/#scheme-part-match>
fn fits_scheme(allowed: &str, found: &str) -> bool {
    allowed == found
        || match allowed {
            "http" => found == "https",
            "ws" => matches!(found, "wss" | "http" | "https"),
            "wss" => found == "https",
            _ => false,
        }
}

fn fits_host(allowed: &str, found: &str) -> bool {
    match allowed.strip_prefix('*') {
        Some(end) => end.is_empty() || (found.len() > end.len() && found.ends_with(end)),
        None => allowed == found,
    }
}

/// <https://w3c.github.io/webappsec-csp/#port-part-matches>
fn fits_port(allowed: Option<&str>, scheme: Option<&str>, url: &Url) -> bool {
    let found = url.port_or_known_default();
    match allowed {
        None => url.port().is_none(),
        Some("*") => true,
        Some(port) => {
            let port = port.parse::<u16>().ok();
            // Whoever allows a page without encryption allows it with that.
            let is_upgrade = port == Some(80)
                && found == Some(443)
                && scheme.is_some_and(|scheme| matches!(scheme, "http" | "ws"));
            port.is_some() && (port == found || is_upgrade)
        }
    }
}

/// <https://w3c.github.io/webappsec-csp/#path-part-match>
fn fits_path(allowed: &str, found: &str) -> bool {
    if allowed.is_empty() || (allowed == "/" && found.is_empty()) {
        return true;
    }
    let (allowed, found) = (decode(allowed), decode(found));
    if allowed.ends_with(b"/") { found.starts_with(&allowed) } else { allowed == found }
}

fn decode(path: &str) -> Vec<u8> {
    let (bytes, mut out, mut at) = (path.as_bytes(), Vec::new(), 0);
    let digit = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
    while at < bytes.len() {
        match (bytes[at], digit(at + 1), digit(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

impl Sources {
    pub fn parse<'a>(items: impl IntoIterator<Item = &'a str>) -> Self {
        Self(items.into_iter().filter_map(Source::parse).collect())
    }

    /// Whether the list has a keyword, given without its quotes.
    pub fn has(&self, keyword: &str) -> bool {
        self.0.iter().any(|source| matches!(source, Source::Keyword(word) if word == keyword))
    }

    pub fn has_nonce(&self, nonce: &str) -> bool {
        let nonce = nonce.trim_ascii();
        !nonce.is_empty() && self.0.iter().any(|source| matches!(source, Source::Nonce(n) if n == nonce))
    }

    pub fn hashes(&self) -> impl Iterator<Item = &Hash> {
        self.0.iter().filter_map(|source| match source {
            Source::Hash(hash) => Some(hash),
            _ => None,
        })
    }

    pub fn matches(&self, url: &Url, own: &Origin, was_redirected: bool) -> bool {
        self.0.iter().any(|source| source.has(url, own, was_redirected))
    }

    /// <https://w3c.github.io/webappsec-csp/#allow-all-inline>
    pub fn allows_all_inline(&self, is_script: bool) -> bool {
        let is_narrow = self.0.iter().any(|source| match source {
            Source::Nonce(_) | Source::Hash(_) => true,
            Source::Keyword(word) => is_script && word == "strict-dynamic",
            _ => false,
        });
        self.has("unsafe-inline") && !is_narrow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(source: &str, own: &str, url: &str) -> bool {
        let origin = Url::parse(own).unwrap().origin();
        Sources::parse(source.split(' ')).matches(&Url::parse(url).unwrap(), &origin, false)
    }

    #[test]
    fn hosts_ports_and_schemes() {
        let own = "https://own.example/";
        for (source, url) in [
            ("*", "http://a.example/"),
            ("https:", "https://a.example:8/"),
            ("a.example", "https://a.example/x"),
            ("http://a.example", "https://a.example/"),
            ("http://a.example:80", "https://a.example/"),
            ("*.a.example", "https://b.c.a.example/"),
            ("a.example:*", "https://a.example:99/"),
            ("a.example:443", "https://a.example/"),
            ("A.example/x/", "https://a.example/x/y"),
            ("a.example/%78", "https://a.example/x"),
            ("'self'", "https://own.example/y"),
            ("'SELF'", "wss://own.example/"),
            ("data:", "data:,a"),
            ("127.0.0.1", "https://127.0.0.1/"),
        ] {
            assert!(matches(source, own, url), "{source} has {url}");
        }
        for (source, url) in [
            ("'none'", "https://own.example/"),
            ("*", "data:,a"),
            ("*", "blob:https://own.example/1"),
            ("https:", "http://a.example/"),
            ("a.example", "http://a.example/"),
            ("a.example", "https://a.example:8/"),
            ("*.a.example", "https://a.example/"),
            ("*.a.example", "https://xa.example/"),
            ("a.example/x", "https://a.example/x/y"),
            ("a.example/x", "https://a.example/X"),
            ("'self'", "blob:https://own.example/1"),
            ("'self'", "http://own.example/"),
            ("'self'", "https://own.example:8/"),
            ("https://a.example/?q", "https://a.example/?q"),
        ] {
            assert!(!matches(source, own, url), "{source} has not {url}");
        }
        assert!(matches("'self'", "http://own.example/", "https://own.example/"));
        assert!(matches("'self'", "http://own.example/", "ws://own.example/"));
        assert!(matches("a.example", "http://own.example/", "https://a.example/"));
        assert!(!matches("'self' a.example", "data:,", "data:,"));
    }

    #[test]
    fn redirects_do_not_tell_paths() {
        let own = Url::parse("https://own.example/").unwrap().origin();
        let sources = Sources::parse(["https://a.example/x"]);
        let url = Url::parse("https://a.example/secret").unwrap();
        assert!(sources.matches(&url, &own, true) && !sources.matches(&url, &own, false));
    }

    #[test]
    fn nonces_and_hashes_make_the_rest_strict() {
        assert!(Sources::parse(["'unsafe-inline'"]).allows_all_inline(true));
        assert!(!Sources::parse(["'unsafe-inline'", "'nonce-a'"]).allows_all_inline(false));
        let dynamic = Sources::parse(["'unsafe-inline'", "'strict-dynamic'"]);
        assert!(!dynamic.allows_all_inline(true) && dynamic.allows_all_inline(false));
        let sources = Sources::parse(["'Nonce-Ab'", "'nonce-'", "'nonce-a b'", "'sha256-YWI='"]);
        assert!(sources.has_nonce("Ab") && !sources.has_nonce("ab") && !sources.has_nonce(""));
        assert_eq!(sources.hashes().count(), 1);
    }
}
