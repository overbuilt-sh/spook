//! <https://w3c.github.io/webappsec-csp/>

mod checks;
mod source;

pub use checks::{Inline, Load};
pub use source::Sources;

use crate::Sandbox;
use crate::integrity::Algorithm;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use url::{Origin, Url};

/// One policy: directives, each with a list of values.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    directives: Vec<(String, Vec<String>)>,
    /// Whether it only tells what it would block.
    pub reports_only: bool,
    /// Whether a `<meta>` has it, and not the response.
    is_from_meta: bool,
    /// What `'self'` means.
    #[serde(with = "crate::wire::origin")]
    own: Origin,
    /// As it was given.
    text: String,
}

/// Something that a policy does not allow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    /// An address, or a word such as "inline".
    pub blocked: String,
    pub directive: Cow<'static, str>,
    pub policy: String,
    pub reports_only: bool,
    /// The start of the script or style, if the policy asks for it.
    pub sample: String,
    /// Where to send reports, relative to the document.
    pub report_uris: Vec<String>,
    /// The name of an endpoint, which counts instead of those.
    pub report_to: Option<String>,
    pub cause: Cause,
}

/// Where in a document something was that a policy does not allow.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cause {
    /// The node, as a number that only its document understands.
    pub element: Option<u64>,
    /// The script that did it, and the place in there.
    pub file: String,
    pub line: u32,
    pub column: u32,
}

impl Policy {
    /// <https://w3c.github.io/webappsec-csp/#parse-serialized-policy>
    pub fn parse(text: &str, own: Origin, reports_only: bool) -> Option<Self> {
        let mut directives: Vec<(String, Vec<String>)> = Vec::new();
        for part in text.split(';').filter(|part| part.is_ascii()) {
            let mut words = part.split_ascii_whitespace();
            let Some(name) = words.next().map(str::to_ascii_lowercase) else { continue };
            // Only the first of a name counts.
            if !directives.iter().any(|(known, _)| *known == name) {
                directives.push((name, words.map(str::to_owned).collect()));
            }
        }
        (!directives.is_empty()).then(|| Self {
            directives,
            reports_only,
            is_from_meta: false,
            own,
            text: text.trim().to_owned(),
        })
    }

    /// Those of a header, which may hold several.
    pub fn parse_all(value: &str, own: &Origin, reports_only: bool) -> Vec<Self> {
        value.split(',').filter_map(|text| Self::parse(text, own.clone(), reports_only)).collect()
    }

    /// That of a `<meta>`, which cannot have everything:
    /// <https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-content-security-policy>
    pub fn from_meta(content: &str, own: Origin) -> Option<Self> {
        let mut policy = Self::parse(content, own, false)?;
        policy.is_from_meta = true;
        policy
            .directives
            .retain(|(name, _)| !matches!(name.as_str(), "report-uri" | "frame-ancestors" | "sandbox"));
        Some(policy)
    }

    pub fn directive(&self, name: &str) -> Option<&[String]> {
        self.directives.iter().find(|(known, _)| known == name).map(|(_, values)| values.as_slice())
    }

    pub fn is_from_response(&self) -> bool {
        !self.is_from_meta
    }

    fn sources(&self, name: &str) -> Option<Sources> {
        Some(Sources::parse(self.directive(name)?.iter().map(String::as_str)))
    }

    /// The directive that decides about something, and its sources:
    /// <https://w3c.github.io/webappsec-csp/#directive-fallback-list>
    fn deciding(&self, name: &'static str) -> Option<(&'static str, Sources)> {
        let others: &[&'static str] = match name {
            "script-src-elem" | "script-src-attr" => &["script-src", "default-src"],
            "style-src-elem" | "style-src-attr" => &["style-src", "default-src"],
            "worker-src" => &["child-src", "script-src", "default-src"],
            "frame-src" => &["child-src", "default-src"],
            "script-src" | "style-src" | "connect-src" | "font-src" | "img-src" | "manifest-src"
            | "media-src" | "object-src" => &["default-src"],
            _ => &[],
        };
        std::iter::once(&name).chain(others).find_map(|name| Some((*name, self.sources(name)?)))
    }

    /// What a document may do that comes with this policy.
    pub fn sandbox(&self) -> Option<Sandbox> {
        let words = self.directive("sandbox").filter(|_| !self.reports_only)?;
        Some(Sandbox::parse(words.iter().map(String::as_str)))
    }

    pub fn upgrades(&self) -> bool {
        !self.reports_only && self.directive("upgrade-insecure-requests").is_some()
    }

    /// How to take the hashes of scripts from elsewhere, and the endpoint that
    /// wants to know them. This never changes what may run:
    /// <https://w3c.github.io/webappsec-csp/#grammardef-report-hash-keyword>
    pub fn wanted_hashes(&self) -> Option<(Algorithm, String)> {
        let endpoint = self.directive("report-to")?.first()?;
        let (_, sources) = self.deciding("script-src-elem")?;
        let strongest_first = [Algorithm::Sha512, Algorithm::Sha384, Algorithm::Sha256];
        let algorithm = strongest_first.into_iter().find(|a| sources.has(&format!("report-{}", a.name())))?;
        Some((algorithm, endpoint.clone()))
    }

    fn violation(&self, directive: &'static str, blocked: String, sample: &str) -> Violation {
        Violation {
            blocked,
            directive: directive.into(),
            policy: self.text.clone(),
            reports_only: self.reports_only,
            sample: self::sample(sample),
            report_uris: self.directive("report-uri").unwrap_or(&[]).to_vec(),
            report_to: self.directive("report-to").and_then(|values| values.first().cloned()),
            cause: Cause::default(),
        }
    }
}

/// The first 40 units of UTF-16 of a text, which is what scripts count in.
fn sample(text: &str) -> String {
    let mut length = 0;
    let fits = |c: &char| {
        length += c.len_utf16();
        length - c.len_utf16() < 40
    };
    text.chars().take_while(fits).collect()
}

/// An address as reports have it:
/// <https://w3c.github.io/webappsec-csp/#strip-url-for-use-in-reports>
pub fn reported(url: &Url) -> String {
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return url.scheme().to_owned();
    }
    let text = crate::without_secrets(url);
    // Sockets start as a request like any other.
    if let Some(rest) = text.strip_prefix("ws") { format!("http{rest}") } else { text }
}
