//! What policies allow.

use super::{Cause, Policy, Sources, Violation, reported};
use crate::integrity::Hash;
use crate::{Destination, integrity};
use url::{Origin, Url};

/// A request, or the address that a response came from.
#[derive(Clone, Copy, Debug)]
pub struct Load<'a> {
    pub url: &'a Url,
    /// Before anything redirected it.
    pub first_url: &'a Url,
    pub was_redirected: bool,
    pub destination: Destination,
    pub nonce: &'a str,
    pub integrity: &'a str,
    /// Whether the markup itself asks for this, and not a script.
    pub is_from_parser: bool,
    /// Whether it is only kept for later, so nobody knows yet what it is for.
    pub is_prefetch: bool,
    pub cause: Option<&'a Cause>,
}

/// Code or style that is in the document itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inline {
    Script,
    /// A script that another one put into the document.
    InsertedScript,
    ScriptAttribute,
    Style,
    StyleAttribute,
    /// The code of a `javascript:` address.
    Navigation,
}

impl Inline {
    fn directive(self) -> &'static str {
        match self {
            Self::Script | Self::InsertedScript | Self::Navigation => "script-src-elem",
            Self::ScriptAttribute => "script-src-attr",
            Self::Style => "style-src-elem",
            Self::StyleAttribute => "style-src-attr",
        }
    }
}

/// All that say where something may be loaded from.
const FETCHES: [&str; 14] = [
    "default-src",
    "child-src",
    "connect-src",
    "font-src",
    "frame-src",
    "img-src",
    "manifest-src",
    "media-src",
    "object-src",
    "script-src",
    "script-src-elem",
    "style-src",
    "style-src-elem",
    "worker-src",
];

/// <https://w3c.github.io/webappsec-csp/#effective-directive-for-a-request>
fn directive(destination: Destination) -> Option<&'static str> {
    Some(match destination {
        Destination::Manifest => "manifest-src",
        Destination::Object | Destination::Embed => "object-src",
        Destination::Frame | Destination::Iframe => "frame-src",
        Destination::Audio | Destination::Track | Destination::Video => "media-src",
        Destination::Font => "font-src",
        Destination::Image => "img-src",
        Destination::Style => "style-src-elem",
        Destination::Script | Destination::AudioWorklet => "script-src-elem",
        Destination::ServiceWorker | Destination::SharedWorker | Destination::Worker => "worker-src",
        Destination::CompressionDictionary | Destination::Empty | Destination::Json | Destination::Text => {
            "connect-src"
        }
        // Only the server itself can ask for rules.
        Destination::Document | Destination::Report | Destination::SpeculationRules => return None,
    })
}

/// Whether the content that a script has to have is listed.
fn has_all_hashes(sources: &Sources, metadata: &str) -> bool {
    let hashes = integrity::parse(metadata);
    !hashes.is_empty() && hashes.iter().all(|hash: &Hash| sources.hashes().any(|known| known == hash))
}

impl Policy {
    /// Whether something may be loaded:
    /// <https://w3c.github.io/webappsec-csp/#does-request-violate-policy>
    pub fn check_load(&self, load: &Load) -> Option<Violation> {
        if load.is_prefetch {
            return self.check_prefetch(load);
        }
        let name = directive(load.destination)?;
        let (from, sources) = self.deciding(name)?;
        let matches = || sources.matches(load.url, &self.own, load.was_redirected);
        let is_allowed = match name {
            "script-src-elem" => {
                sources.has_nonce(load.nonce)
                    || has_all_hashes(&sources, load.integrity)
                    || if sources.has("strict-dynamic") { !load.is_from_parser } else { matches() }
            }
            // For these, lists of scripts are only a stand-in.
            "worker-src" if from == "script-src" => {
                sources.has_nonce(load.nonce) || sources.has("strict-dynamic") || matches()
            }
            "style-src-elem" => sources.has_nonce(load.nonce) || matches(),
            _ => matches(),
        };
        // Where a frame of another origin is, the page may only know roughly.
        let origin = load.first_url.origin();
        let blocked = if load.destination.is_inside() && origin.is_tuple() && origin != self.own {
            origin.ascii_serialization()
        } else {
            reported(load.first_url)
        };
        (!is_allowed).then(|| self.violation(name, blocked, ""))
    }

    /// What is kept for later may come from wherever anything may:
    /// <https://w3c.github.io/webappsec-csp/#does-resource-hint-violate-policy>
    fn check_prefetch(&self, load: &Load) -> Option<Violation> {
        self.sources("default-src")?;
        let is_allowed = FETCHES.iter().filter_map(|name| self.sources(name)).any(|sources| {
            // Lists next to this are for browsers that do not know it.
            !sources.has("strict-dynamic") && sources.matches(load.url, &self.own, load.was_redirected)
        });
        (!is_allowed).then(|| self.violation("default-src", reported(load.first_url), ""))
    }

    /// <https://w3c.github.io/webappsec-csp/#should-block-inline>
    pub fn check_inline(&self, kind: Inline, nonce: &str, text: &str) -> Option<Violation> {
        let (from, sources) = self.deciding(kind.directive())?;
        let is_script = !matches!(kind, Inline::Style | Inline::StyleAttribute);
        let is_element = matches!(kind, Inline::Script | Inline::InsertedScript | Inline::Style);
        let is_allowed = sources.allows_all_inline(is_script)
            || (kind == Inline::InsertedScript && sources.has("strict-dynamic"))
            || (is_element && sources.has_nonce(nonce))
            || ((is_element || sources.has("unsafe-hashes"))
                && sources.hashes().any(|hash| hash.fits(text.as_bytes())));
        (!is_allowed).then(|| {
            let sample = if self.wants_sample(from) { text } else { "" };
            self.violation(kind.directive(), "inline".to_owned(), sample)
        })
    }

    fn wants_sample(&self, directive: &str) -> bool {
        self.sources(directive).is_some_and(|sources| sources.has("report-sample"))
    }

    /// Whether text may become code:
    /// <https://w3c.github.io/webappsec-csp/#can-compile-strings>
    pub fn check_eval(&self, text: &str, is_trusted: bool) -> Option<Violation> {
        let (from, sources) = self.deciding("script-src")?;
        if sources.has("unsafe-eval") || (is_trusted && sources.has("trusted-types-eval")) {
            return None;
        }
        let sample = if self.wants_sample(from) { text } else { "" };
        Some(self.violation("script-src", "eval".to_owned(), sample))
    }

    /// <https://w3c.github.io/webappsec-csp/#can-compile-wasm-bytes>
    pub fn check_wasm(&self) -> Option<Violation> {
        let (_, sources) = self.deciding("script-src")?;
        let is_allowed = sources.has("unsafe-eval") || sources.has("wasm-unsafe-eval");
        (!is_allowed).then(|| self.violation("script-src", "wasm-eval".to_owned(), ""))
    }

    /// Whether pages may be called. Words that nobody knows do not allow it:
    /// <https://w3c.github.io/webappsec-csp/#directive-webrtc>
    pub fn check_webrtc(&self) -> Option<Violation> {
        let words = self.directive("webrtc")?;
        let is_allowed = matches!(words, [word] if word.eq_ignore_ascii_case("'allow'"));
        (!is_allowed).then(|| self.violation("webrtc", String::new(), ""))
    }

    /// Whether an element may show something of a kind without saying where it
    /// is. That counts as if it was the document itself:
    /// <https://w3c.github.io/webappsec-csp/#directive-object-src>
    pub fn check_object(&self, document: &Url) -> Option<Violation> {
        let (_, sources) = self.deciding("object-src")?;
        let is_allowed = sources.matches(document, &self.own, false);
        (!is_allowed).then(|| self.violation("object-src", reported(document), ""))
    }

    /// Whether addresses in the document may be relative to another one:
    /// <https://w3c.github.io/webappsec-csp/#allow-base-for-document>
    pub fn check_base(&self, base: &Url) -> Option<Violation> {
        let sources = self.sources("base-uri")?;
        let is_allowed = sources.matches(base, &self.own, false);
        (!is_allowed).then(|| self.violation("base-uri", "inline".to_owned(), ""))
    }

    /// Whether a form may be sent somewhere:
    /// <https://w3c.github.io/webappsec-csp/#directive-form-action>
    pub fn check_form(&self, first_url: &Url, url: &Url, was_redirected: bool) -> Option<Violation> {
        let sources = self.sources("form-action")?;
        let is_allowed = sources.matches(url, &self.own, was_redirected);
        (!is_allowed).then(|| self.violation("form-action", reported(first_url), ""))
    }

    /// Whether the document that has this policy may be inside of others,
    /// whose origins these are:
    /// <https://w3c.github.io/webappsec-csp/#directive-frame-ancestors>
    pub fn check_ancestors(&self, url: &Url, ancestors: &[Origin]) -> Option<Violation> {
        let sources = self.sources("frame-ancestors")?;
        let is_allowed = |origin: &Origin| {
            let address = Url::parse(&origin.ascii_serialization());
            address.is_ok_and(|address| sources.matches(&address, &self.own, false))
        };
        (!ancestors.iter().all(is_allowed)).then(|| self.violation("frame-ancestors", reported(url), ""))
    }

    pub fn has_ancestors(&self) -> bool {
        !self.reports_only && self.directive("frame-ancestors").is_some()
    }

    // Trusted Types.

    /// Whether plain text may not go where it could become code:
    /// <https://w3c.github.io/trusted-types/dist/spec/#require-trusted-types-for-csp-directive>
    pub fn requires_trusted_types(&self) -> bool {
        self.directive("require-trusted-types-for")
            .is_some_and(|groups| groups.iter().any(|group| group.eq_ignore_ascii_case("'script'")))
    }

    /// `sink` names the place, such as "Element innerHTML".
    pub fn check_sink(&self, sink: &str, text: &str) -> Option<Violation> {
        self.requires_trusted_types().then(|| {
            // What the arguments of `Function` are put into says nothing.
            let made = ["async function*", "async function", "function*", "function"].iter();
            let start = made.filter(|_| sink == "Function").find_map(|start| text.strip_prefix(start));
            let text = start.and_then(|text| text.strip_prefix(" anonymous")).unwrap_or(text);
            let start: String = super::sample(text);
            let blocked = "trusted-types-sink".to_owned();
            let mut violation = self.violation("require-trusted-types-for", blocked, "");
            violation.sample = format!("{sink}|{start}");
            violation
        })
    }

    /// Whether a script may make a policy for trusted types:
    /// <https://w3c.github.io/trusted-types/dist/spec/#should-block-create-policy>
    pub fn check_policy_name(&self, name: &str, is_known: bool) -> Option<Violation> {
        let words = self.directive("trusted-types")?;
        let has = |word: &str| words.iter().any(|known| known.eq_ignore_ascii_case(word));
        let is_none = words.iter().all(|word| word.eq_ignore_ascii_case("'none'"));
        let is_name = |c: char| c.is_ascii_alphanumeric() || "-#=_/@.%".contains(c);
        let is_allowed = !is_none
            && (!is_known || has("'allow-duplicates'"))
            && words.iter().any(|known| known == "*" || (known == name && name.chars().all(is_name)));
        (!is_allowed).then(|| self.violation("trusted-types", "trusted-types-policy".to_owned(), name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(text: &str) -> Policy {
        Policy::parse(text, Url::parse("https://own.example/").unwrap().origin(), false).unwrap()
    }

    fn blocks(text: &str, destination: Destination, url: &str, change: impl Fn(&mut Load)) -> bool {
        let url = Url::parse(url).unwrap();
        let mut load = Load {
            url: &url,
            first_url: &url,
            was_redirected: false,
            destination,
            nonce: "",
            integrity: "",
            is_from_parser: true,
            is_prefetch: false,
            cause: None,
        };
        change(&mut load);
        policy(text).check_load(&load).is_some()
    }

    #[test]
    fn what_is_kept_for_later_may_come_from_wherever_anything_may() {
        let is_blocked =
            |text| blocks(text, Destination::Empty, "https://a.example/", |load| load.is_prefetch = true);
        assert!(!is_blocked("img-src 'none'"));
        assert!(is_blocked("default-src 'self'; base-uri *"));
        assert!(!is_blocked("default-src 'none'; img-src a.example"));
        assert!(!is_blocked("default-src 'none'; script-src 'none'; script-src-elem *"));
        assert!(is_blocked("default-src 'none'; script-src 'strict-dynamic' https:"));
    }

    #[test]
    fn directives_stand_in_for_others() {
        let own = "https://own.example/a";
        let same = |_: &mut Load| {};
        assert!(blocks("default-src 'none'", Destination::Image, own, same));
        assert!(!blocks("default-src 'none'; img-src 'self'", Destination::Image, own, same));
        assert!(blocks("script-src 'self'; script-src-elem 'none'", Destination::Script, own, same));
        assert!(blocks("child-src 'none'; script-src 'self'", Destination::Worker, own, same));
        assert!(blocks("child-src 'none'", Destination::Iframe, own, same));
        assert!(!blocks("child-src 'none'", Destination::Document, own, same));
        assert!(!blocks("default-src 'none'", Destination::SpeculationRules, own, same));
        assert!(blocks("img-src 'none'; img-src *", Destination::Image, own, same));
        assert!(blocks("connect-src 'none'", Destination::Empty, own, same));
        assert!(blocks("connect-src 'none'", Destination::CompressionDictionary, own, same));
        assert!(!blocks("script-src 'none'", Destination::Empty, own, same));
    }

    #[test]
    fn scripts_can_be_allowed_by_who_asks() {
        let far = "https://far.example/a.js";
        let list = "script-src 'nonce-a' 'strict-dynamic' https://far.example";
        assert!(blocks(list, Destination::Script, far, |_| {}));
        assert!(!blocks(list, Destination::Script, far, |load| load.nonce = "a"));
        assert!(!blocks(list, Destination::Script, far, |load| load.is_from_parser = false));
        let hash = "script-src 'sha256-ypeBEsobvcr6wjGzmiPcTaeG7/gUfE5yuYB3ha/uSLs='";
        let same = "sha256-ypeBEsobvcr6wjGzmiPcTaeG7/gUfE5yuYB3ha/uSLs=";
        assert!(!blocks(hash, Destination::Script, far, |load| load.integrity = same));
        assert!(blocks(hash, Destination::Script, far, |load| load.integrity = "sha256-YWI="));
    }

    #[test]
    fn inline_code_needs_permission() {
        let hash = "'sha256-ypeBEsobvcr6wjGzmiPcTaeG7/gUfE5yuYB3ha/uSLs='";
        let blocks = |text: &str, kind, nonce| policy(text).check_inline(kind, nonce, "a").is_some();
        assert!(blocks("default-src *", Inline::Script, ""));
        assert!(!blocks("img-src *", Inline::Script, ""));
        assert!(!blocks("script-src 'unsafe-inline'", Inline::ScriptAttribute, ""));
        assert!(!blocks("script-src 'nonce-n'", Inline::Script, "n"));
        assert!(blocks("script-src 'nonce-n'", Inline::ScriptAttribute, "n"));
        assert!(!blocks(&format!("style-src {hash}"), Inline::Style, ""));
        assert!(blocks(&format!("style-src {hash}"), Inline::StyleAttribute, ""));
        assert!(!blocks(&format!("style-src {hash} 'unsafe-hashes'"), Inline::StyleAttribute, ""));
        let violation = policy("script-src 'report-sample'").check_inline(Inline::Script, "", "abc").unwrap();
        assert_eq!((violation.sample.as_str(), &*violation.directive), ("abc", "script-src-elem"));
    }

    #[test]
    fn code_from_text() {
        assert!(policy("script-src *").check_eval("1", false).is_some());
        assert!(policy("script-src 'unsafe-eval'").check_eval("1", false).is_none());
        assert!(policy("script-src 'trusted-types-eval'").check_eval("1", true).is_none());
        assert!(policy("img-src *").check_eval("1", false).is_none());
        assert!(policy("script-src 'wasm-unsafe-eval'").check_wasm().is_none());
        assert!(policy("script-src 'wasm-unsafe-eval'").check_eval("1", false).is_some());
    }

    #[test]
    fn ancestors_and_types() {
        let own = Url::parse("https://own.example/").unwrap();
        let far = Url::parse("https://far.example/").unwrap();
        let check = |text: &str, all: &[Origin]| policy(text).check_ancestors(&own, all).is_none();
        assert!(check("frame-ancestors 'self'", &[own.origin()]));
        assert!(!check("frame-ancestors 'self'", &[own.origin(), far.origin()]));
        assert!(!check("frame-ancestors *", &[Origin::new_opaque()]));
        assert!(!check("frame-ancestors 'none'", &[own.origin()]) && check("frame-ancestors 'none'", &[]));
        let types = policy("trusted-types a b; require-trusted-types-for 'script'");
        assert!(
            types.check_policy_name("a", false).is_none() && types.check_policy_name("a", true).is_some()
        );
        assert!(types.check_policy_name("c", false).is_some());
        assert_eq!(types.check_sink("Element innerHTML", "x").unwrap().sample, "Element innerHTML|x");
    }

    #[test]
    fn metas_cannot_have_everything() {
        let own = Url::parse("https://own.example/").unwrap().origin();
        let policy =
            Policy::from_meta("sandbox; frame-ancestors 'none'; img-src 'none'", own.clone()).unwrap();
        assert!(policy.sandbox().is_none() && policy.directive("img-src").is_some());
        assert_eq!(Policy::parse_all("img-src *, , font-src *", &own, false).len(), 2);
    }
}
