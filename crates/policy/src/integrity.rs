//! <https://w3c.github.io/webappsec-subresource-integrity/>

use crate::base64;
use crate::fields::{Item, dictionary};
use crate::{Destination, Entry, Report, reported};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha384, Sha512};
use url::Url;

/// The ways to take a hash, the weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Algorithm {
    Sha256,
    Sha384,
    Sha512,
}

impl Algorithm {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "sha256" => Some(Self::Sha256),
            "sha384" => Some(Self::Sha384),
            "sha512" => Some(Self::Sha512),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
        }
    }

    pub fn hash(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha256 => Sha256::digest(data).to_vec(),
            Self::Sha384 => Sha384::digest(data).to_vec(),
            Self::Sha512 => Sha512::digest(data).to_vec(),
        }
    }
}

/// A hash that content should have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hash {
    pub algorithm: Algorithm,
    pub value: Vec<u8>,
}

impl Hash {
    /// Reads one such as `sha256-YWI=`.
    pub fn parse(text: &str) -> Option<Self> {
        let (name, value) = text.split_once('-').filter(|(_, value)| !value.is_empty())?;
        Some(Self { algorithm: Algorithm::from_name(name)?, value: base64::decode(value)? })
    }

    pub fn fits(&self, data: &[u8]) -> bool {
        self.algorithm.hash(data) == self.value
    }
}

/// The hashes of an `integrity` attribute.
/// <https://w3c.github.io/webappsec-subresource-integrity/#parse-metadata>
pub fn parse(metadata: &str) -> Vec<Hash> {
    let items = metadata.split_ascii_whitespace().map(|item| item.split('?').next().unwrap_or(""));
    items.filter_map(Hash::parse).collect()
}

/// Whether content is what the metadata says. Of several hashes, only the
/// strongest kind counts, and metadata that says nothing fits everything.
/// <https://w3c.github.io/webappsec-subresource-integrity/#does-response-match-metadatalist>
pub fn fits(metadata: &str, data: &[u8]) -> bool {
    let hashes = parse(metadata);
    let Some(strongest) = hashes.iter().map(|hash| hash.algorithm).max() else { return true };
    let found = strongest.hash(data);
    hashes.iter().any(|hash| hash.algorithm == strongest && hash.value == found)
}

/// That everything of some kind needs a hash:
/// <https://w3c.github.io/webappsec-subresource-integrity/#integrity-policy-section>
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IntegrityPolicy {
    destinations: Vec<Destination>,
    endpoints: Vec<String>,
    reports_only: bool,
}

impl IntegrityPolicy {
    pub fn parse(header: &str, reports_only: bool) -> Option<Self> {
        let fields = dictionary(header)?;
        let list = |name: &str| -> Option<Vec<&str>> {
            let (_, field) = fields.iter().find(|(known, _)| known == name)?;
            let Item::List(items) = &field.item else { return Some(Vec::new()) };
            Some(items.iter().filter_map(Item::token).collect())
        };
        if list("sources").is_some_and(|sources| !sources.contains(&"inline")) {
            return None;
        }
        let known = [("script", Destination::Script), ("style", Destination::Style)];
        let named = list("blocked-destinations")?;
        let destinations = known.into_iter().filter(|(name, _)| named.contains(name)).map(|(_, d)| d);
        let endpoints = list("endpoints").unwrap_or_default().into_iter().map(str::to_owned).collect();
        Some(Self { destinations: destinations.collect(), endpoints, reports_only })
    }

    /// Whether a request without a hash is fine, and what to report if not.
    pub fn check(&self, url: &Url, destination: Destination) -> (bool, Option<Report>) {
        if !self.destinations.contains(&destination) {
            return (true, None);
        }
        let entries = vec![
            ("documentURL", Entry::Document),
            ("blockedURL", Entry::Text(reported(url))),
            ("destination", Entry::Text(destination.name().to_owned())),
            ("reportOnly", Entry::Flag(self.reports_only)),
        ];
        let report = Report::new("integrity-violation", self.endpoints.clone(), entries);
        (self.reports_only, Some(report))
    }
}

/// Whether what a request asks for cannot be anything unexpected.
pub fn is_certain(url: &Url, metadata: &str, with_cors: bool) -> bool {
    matches!(url.scheme(), "data" | "blob" | "about") || (with_cors && !parse(metadata).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strongest_hash_counts() {
        let of = |algorithm: Algorithm, data: &[u8]| {
            format!("{}-{}", algorithm.name(), base64::encode(&algorithm.hash(data)))
        };
        let (weak, strong) = (of(Algorithm::Sha256, b"a"), of(Algorithm::Sha512, b"b"));
        assert!(fits("", b"a") && fits("md5-abc", b"a"));
        assert!(fits(&weak, b"a") && !fits(&weak, b"b"));
        assert!(fits(&format!("{weak} {strong}"), b"b") && !fits(&format!("{weak} {strong}"), b"a"));
        assert!(fits(&format!("{strong}?option {}", of(Algorithm::Sha512, b"c")), b"b"));
        let known = "sha256-ypeBEsobvcr6wjGzmiPcTaeG7/gUfE5yuYB3ha/uSLs=";
        assert_eq!(of(Algorithm::Sha256, b"a"), known);
    }

    #[test]
    fn everything_may_need_a_hash() {
        let url = Url::parse("https://a.example/a.js").unwrap();
        let blocks = |header: &str| {
            let policy = IntegrityPolicy::parse(header, false);
            policy.is_some_and(|policy| !policy.check(&url, Destination::Script).0)
        };
        assert!(blocks("blocked-destinations=(style script)"));
        assert!(blocks("blocked-destinations=(script), sources=(inline)"));
        for header in ["", "blocked-destinations=script", "blocked-destinations=(style)", "sources=(inline)"]
        {
            assert!(!blocks(header), "{header}");
        }
        assert!(!blocks("blocked-destinations=(script), sources=(other)"));
        let policy = IntegrityPolicy::parse("blocked-destinations=(script), endpoints=(a)", true).unwrap();
        let (is_allowed, report) = policy.check(&url, Destination::Script);
        assert!(is_allowed && report.unwrap().endpoints == ["a"]);
        assert!(
            !is_certain(&url, &of(Algorithm::Sha256), false)
                && is_certain(&url, &of(Algorithm::Sha256), true)
        );
        assert!(!is_certain(&url, "", true));
    }

    fn of(algorithm: Algorithm) -> String {
        format!("{}-{}", algorithm.name(), base64::encode(&algorithm.hash(b"a")))
    }
}
