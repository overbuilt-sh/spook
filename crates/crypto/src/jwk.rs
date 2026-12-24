//! Keys as JSON: <https://www.rfc-editor.org/rfc/rfc7517>

use crate::{Result, Usages, data};
use base64ct::{Base64UrlUnpadded, Encoding};
use serde_json::Value;
use zeroize::Zeroizing;

/// <https://w3c.github.io/webcrypto/#dfn-JsonWebKey>
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Jwk {
    pub kty: Option<String>,
    pub purpose: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub alg: Option<String>,
    pub ext: Option<bool>,
    pub crv: Option<String>,
    pub x: Option<String>,
    pub y: Option<String>,
    pub d: Option<String>,
    pub n: Option<String>,
    pub e: Option<String>,
    pub p: Option<String>,
    pub q: Option<String>,
    pub dp: Option<String>,
    pub dq: Option<String>,
    pub qi: Option<String>,
    pub k: Option<String>,
    /// `pub`, of the algorithms that need only one text for each key.
    pub public: Option<String>,
    /// `priv`.
    pub private: Option<String>,
    /// Whether there is `oth`.
    pub has_other_primes: bool,
}

impl std::fmt::Debug for Jwk {
    /// Without its secrets.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Jwk").field("kty", &self.kty).field("alg", &self.alg).finish_non_exhaustive()
    }
}

/// A member of the dictionary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Member {
    Text(String),
    Flag(bool),
    List(Vec<String>),
}

impl Jwk {
    /// The names of members with text, in alphabetical order.
    pub const TEXTS: [&'static str; 17] =
        ["alg", "crv", "d", "dp", "dq", "e", "k", "kty", "n", "p", "priv", "pub", "q", "qi", "use", "x", "y"];

    /// A member with text.
    pub fn text(&mut self, name: &str) -> Option<&mut Option<String>> {
        Some(match name {
            "alg" => &mut self.alg,
            "crv" => &mut self.crv,
            "d" => &mut self.d,
            "dp" => &mut self.dp,
            "dq" => &mut self.dq,
            "e" => &mut self.e,
            "k" => &mut self.k,
            "kty" => &mut self.kty,
            "n" => &mut self.n,
            "p" => &mut self.p,
            "priv" => &mut self.private,
            "pub" => &mut self.public,
            "q" => &mut self.q,
            "qi" => &mut self.qi,
            "use" => &mut self.purpose,
            "x" => &mut self.x,
            "y" => &mut self.y,
            _ => return None,
        })
    }

    /// All members that are there, in alphabetical order.
    pub fn members(mut self) -> Vec<(&'static str, Member)> {
        let mut all: Vec<_> = Self::TEXTS
            .iter()
            .filter_map(|name| Some((*name, Member::Text(self.text(name)?.take()?))))
            .collect();
        all.extend(self.ext.map(|ext| ("ext", Member::Flag(ext))));
        all.extend(self.key_ops.map(|names| ("key_ops", Member::List(names))));
        all.sort_unstable_by_key(|(name, _)| *name);
        all
    }

    /// Reads what was wrapped. Scripts must not see it, as the key may be one that
    /// they cannot extract, so none of this may go through them.
    /// <https://w3c.github.io/webcrypto/#concept-parse-a-jwk>
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        const INVALID: crate::Fault = data("This is no key in JSON");
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let Ok(Value::Object(members)) = serde_json::from_slice(bytes) else { return Err(INVALID) };
        let mut jwk = Self::default();
        for (name, value) in members {
            match (name.as_str(), value) {
                ("ext", Value::Bool(ext)) => jwk.ext = Some(ext),
                ("key_ops", Value::Array(names)) => {
                    let names = names.into_iter().map(|name| match name {
                        Value::String(name) => Ok(name),
                        _ => Err(INVALID),
                    });
                    jwk.key_ops = Some(names.collect::<Result<_>>()?);
                }
                ("oth", _) => jwk.has_other_primes = true,
                ("ext" | "key_ops", _) => return Err(INVALID),
                (name, value) => {
                    if let Some(member) = jwk.text(name) {
                        let Value::String(text) = value else { return Err(INVALID) };
                        *member = Some(text);
                    }
                }
            }
        }
        if jwk.kty.is_none() {
            return Err(INVALID);
        }
        Ok(jwk)
    }

    /// None of the text needs to be escaped, as we made all of it.
    pub fn to_json(self) -> String {
        let quote = |text: &String| format!("\"{text}\"");
        let members = self.members().into_iter().map(|(name, member)| {
            let value = match member {
                Member::Text(text) => quote(&text),
                Member::Flag(flag) => flag.to_string(),
                Member::List(names) => format!("[{}]", names.iter().map(quote).collect::<Vec<_>>().join(",")),
            };
            format!("\"{name}\":{value}")
        });
        format!("{{{}}}", members.collect::<Vec<_>>().join(","))
    }

    pub(crate) fn encode(bytes: &[u8]) -> String {
        Base64UrlUnpadded::encode_string(bytes)
    }

    pub(crate) fn decode(text: &Option<String>) -> Result<Zeroizing<Vec<u8>>> {
        let text = text.as_ref().ok_or(data("The key lacks a member"))?;
        Base64UrlUnpadded::decode_vec(text).map(Zeroizing::new).map_err(|_| data("This is not base64url"))
    }

    /// A number, which must have no zeros in front.
    pub(crate) fn decode_number(text: &Option<String>) -> Result<Zeroizing<Vec<u8>>> {
        let bytes = Self::decode(text)?;
        if bytes.first().is_none_or(|first| *first == 0) {
            return Err(data("Numbers must be as short as they can be"));
        }
        Ok(bytes)
    }

    /// Checks what all kinds of keys have in common.
    pub(crate) fn check(
        &self,
        kind: &str,
        purpose: &str,
        usages: Usages,
        is_extractable: bool,
    ) -> Result<()> {
        if self.kty.as_deref() != Some(kind) {
            return Err(data("The key has another type"));
        }
        if !usages.is_empty() && self.purpose.as_deref().is_some_and(|given| given != purpose) {
            return Err(data("The key is for another use"));
        }
        if let Some(names) = &self.key_ops {
            let is_twice = |at: usize| names[..at].contains(&names[at]);
            if (0..names.len()).any(is_twice) {
                return Err(data("The key says an operation twice"));
            }
            if usages.names().any(|usage| !names.iter().any(|name| name == usage)) {
                return Err(data("The key does not allow all of these operations"));
            }
        }
        if self.ext == Some(false) && is_extractable {
            return Err(data("The key says that it may not be extracted"));
        }
        Ok(())
    }

    /// Whether the key has no algorithm, or one of these.
    pub(crate) fn check_alg(&self, names: &[&str]) -> Result<()> {
        match &self.alg {
            Some(alg) if !names.contains(&alg.as_str()) => Err(data("The key is for another algorithm")),
            _ => Ok(()),
        }
    }
}
