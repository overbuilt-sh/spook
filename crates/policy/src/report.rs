//! What policies other than CSP have to say about what they did not allow:
//! <https://w3c.github.io/reporting/>

/// One part of what a report says.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Text(String),
    Number(f64),
    Flag(bool),
    Nothing,
    /// The address of the document, which policies do not know.
    Document,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub kind: &'static str,
    /// The names of places to send it to.
    pub endpoints: Vec<String>,
    pub entries: Vec<(&'static str, Entry)>,
}
