//! Policies as another process gets them, which loads for a document.

use crate::Policies;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use url::{Host, Origin};

/// What counts for loading. What is not allowed is noted in the copy, so whoever
/// has that sends it back.
impl Serialize for Policies {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.state().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Policies {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Deserialize::deserialize(deserializer).map(Self::with)
    }
}

/// Origins, of which those without a name are new ones on the other side. They are
/// only compared with those of addresses there, and no address has one of these.
pub mod origin {
    use super::{Deserialize, Deserializer, Origin, Serialize, Serializer, origin_or_none};

    pub fn serialize<S: Serializer>(origin: &Origin, serializer: S) -> Result<S::Ok, S::Error> {
        origin_or_none::parts(origin).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Origin, D::Error> {
        origin_or_none::whole(Deserialize::deserialize(deserializer)?)
    }
}

pub mod document {
    use super::{Deserializer, Serializer, origin};
    use crate::permissions::Permissions;

    pub fn serialize<S: Serializer>(permissions: &Permissions, serializer: S) -> Result<S::Ok, S::Error> {
        origin::serialize(permissions.origin(), serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Permissions, D::Error> {
        let mut permissions = Permissions::default();
        permissions.enter(origin::deserialize(deserializer)?, None);
        Ok(permissions)
    }
}

pub mod origin_or_none {
    use super::{Deserialize, Deserializer, Host, Origin, Serialize, Serializer};
    use serde::de::Error;

    /// The scheme, host and port, if it has a name.
    pub type Parts = Option<(String, String, u16)>;

    pub(super) fn parts(origin: &Origin) -> Parts {
        match origin {
            Origin::Tuple(scheme, host, port) => Some((scheme.clone(), host.to_string(), *port)),
            Origin::Opaque(_) => None,
        }
    }

    pub(super) fn whole<E: Error>(parts: Parts) -> Result<Origin, E> {
        let Some((scheme, host, port)) = parts else { return Ok(Origin::new_opaque()) };
        let host = Host::parse(&host).map_err(|_| E::custom("a host makes no sense"))?;
        Ok(Origin::Tuple(scheme, host, port))
    }

    pub fn serialize<S: Serializer>(origin: &Option<Origin>, serializer: S) -> Result<S::Ok, S::Error> {
        origin.as_ref().map(parts).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Origin>, D::Error> {
        Option::<Parts>::deserialize(deserializer)?.map(whole).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Destination, Load, ReferrerPolicy, Space};
    use url::Url;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn elsewhere(policies: &Policies) -> Policies {
        postcard::from_bytes(&postcard::to_stdvec(policies).unwrap()).unwrap()
    }

    #[test]
    fn copies_decide_the_same() {
        let headers = [
            (
                "Content-Security-Policy",
                "img-src 'self' https://b.example:8443; report-uri /r; report-to there",
            ),
            ("Referrer-Policy", "origin"),
            ("Cross-Origin-Embedder-Policy", "require-corp"),
            ("Reporting-Endpoints", "there=\"https://example.org/r\""),
        ];
        let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let own = Policies::from_response(&url("https://example.org/a"), 203, &headers);
        own.set_space(Space::Local);
        let copy = elsewhere(&own);
        assert_eq!(
            (copy.referrer(), copy.status(), copy.space()),
            (ReferrerPolicy::Origin, 203, Space::Local)
        );
        assert_eq!((copy.embedder(), copy.opener()), (own.embedder(), own.opener()));
        assert_eq!(copy.endpoint("there"), own.endpoint("there"));
        assert!(copy.is_encrypted() && copy.has_header_csp());
        for (address, is_allowed) in [
            ("https://example.org/b.png", true),
            ("https://b.example:8443/b.png", true),
            ("https://example.com/b.png", false),
        ] {
            let address = url(address);
            for policies in [&own, &copy] {
                let load = Load {
                    url: &address,
                    first_url: &address,
                    destination: Destination::Image,
                    cause: None,
                    is_prefetch: false,
                    nonce: "",
                    integrity: "",
                    is_from_parser: false,
                    was_redirected: false,
                };
                assert_eq!(policies.allows_load(&load), is_allowed, "{address}");
            }
        }
        // What went wrong there is the same, and not known here by itself.
        assert_eq!(own.violations().len(), 1);
        let found = copy.violations();
        assert_eq!(found.len(), 1);
        let bytes = postcard::to_stdvec(&found).unwrap();
        assert_eq!(postcard::from_bytes::<Vec<crate::Violation>>(&bytes).unwrap(), found);
    }

    #[test]
    fn copies_keep_the_origin_of_the_document() {
        let own = Policies::from_response(&url("https://example.org/"), 200, &[]);
        assert_eq!(elsewhere(&own).origin(), own.origin());

        let inherited = own.inherit();
        let document = url("https://example.net:8443/").origin();
        inherited.enter(&document, None);
        assert_eq!(elsewhere(&inherited).origin(), document);

        let opaque = Origin::new_opaque();
        inherited.enter(&opaque, None);
        let copy = elsewhere(&inherited).origin();
        assert!(matches!(copy, Origin::Opaque(_)));
        assert_ne!(copy, opaque);
    }

    #[test]
    fn origins_without_a_name_are_nobody_elses() {
        let own = Policies::from_response(
            &url("data:text/html,"),
            200,
            &[("Content-Security-Policy".to_owned(), "img-src 'self'".to_owned())],
        );
        let copy = elsewhere(&own);
        assert!(copy.has_csp());
        let broken = postcard::to_stdvec(&Some(("https", "a b", 443_u16))).unwrap();
        let mut reader = postcard::Deserializer::from_bytes(&broken);
        assert!(origin::deserialize(&mut reader).is_err());
    }
}
