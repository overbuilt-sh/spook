//! What policies other than CSP have to say about what they did not allow:
//! <https://w3c.github.io/reporting/>

use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// One part of what a report says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Entry {
    Text(String),
    Number(f64),
    Flag(bool),
    Nothing,
    /// The address of the document, which policies do not know.
    Document,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub kind: Cow<'static, str>,
    /// The names of places to send it to.
    pub endpoints: Vec<String>,
    pub entries: Vec<(Cow<'static, str>, Entry)>,
}

impl Report {
    pub fn new(kind: &'static str, endpoints: Vec<String>, entries: Vec<(&'static str, Entry)>) -> Self {
        let entries = entries.into_iter().map(|(name, entry)| (name.into(), entry)).collect();
        Self { kind: kind.into(), endpoints, entries }
    }
}
