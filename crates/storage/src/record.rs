//! Requests and responses as bytes.

use std::sync::Arc;

pub type List = Vec<(String, String)>;

/// A request that was answered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    pub method: String,
    pub url: String,
    pub headers: List,
    /// Whatever else scripts can see of it, by name. This only keeps it.
    pub others: List,
}

/// A response with everything that it has.
///
/// Scripts may only see all of it if it is not [hidden](Self::is_hidden).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    /// <https://fetch.spec.whatwg.org/#concept-response-type>
    pub kind: String,
    /// Without its fragment, or empty.
    pub url: String,
    pub redirected: bool,
    /// Whether the server answered without knowing who asks.
    pub is_anonymous: bool,
    pub status: u16,
    pub status_text: String,
    pub headers: List,
    pub body: Option<Arc<[u8]>>,
}

impl Answer {
    /// Whether scripts may know no more than that there is one.
    pub fn is_hidden(&self) -> bool {
        matches!(self.kind.as_str(), "opaque" | "opaqueredirect")
    }
}

/// Changes whenever the format does.
const VERSION: u8 = 1;

pub(crate) struct Writer(pub Vec<u8>);

impl Writer {
    pub fn number(&mut self, number: usize) {
        self.0.extend((number as u32).to_le_bytes());
    }

    pub fn bytes(&mut self, bytes: &[u8]) {
        self.number(bytes.len());
        self.0.extend(bytes);
    }

    pub fn text(&mut self, text: &str) {
        self.bytes(text.as_bytes());
    }

    pub fn list(&mut self, list: &List) {
        self.number(list.len());
        for (name, value) in list {
            self.text(name);
            self.text(value);
        }
    }

    /// Everything but the body.
    pub fn answer(&mut self, answer: &Answer) {
        self.text(&answer.kind);
        self.text(&answer.url);
        self.0.extend(answer.status.to_le_bytes());
        let flags = u8::from(answer.redirected) | u8::from(answer.is_anonymous) << 1;
        self.0.extend([flags, u8::from(answer.body.is_some())]);
        self.text(&answer.status_text);
        self.list(&answer.headers);
    }
}

pub(crate) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (bytes, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*bytes)
    }

    pub fn number(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.array()?) as usize)
    }

    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let length = self.number()?;
        let (bytes, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(bytes)
    }

    pub fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }

    pub fn list(&mut self) -> Option<List> {
        let count = self.number()?;
        (0..count).map(|_| Some((self.text()?, self.text()?))).collect()
    }

    /// What [`Writer::answer`] wrote. The body is empty if there is one.
    pub fn answer(&mut self) -> Option<Answer> {
        let (kind, url) = (self.text()?, self.text()?);
        let status = u16::from_le_bytes(self.array()?);
        let [flags, has_body] = self.array()?;
        let (status_text, headers) = (self.text()?, self.list()?);
        let body = (has_body != 0).then(Arc::default);
        let (redirected, is_anonymous) = (flags & 1 != 0, flags & 2 != 0);
        Some(Answer { kind, url, redirected, is_anonymous, status, status_text, headers, body })
    }
}

/// Everything but the body, and how much this entry counts for.
pub fn write(charge: u64, asked: &Asked, answer: &Answer) -> Vec<u8> {
    let mut out = Writer(vec![VERSION]);
    out.0.extend(charge.to_le_bytes());
    out.text(&asked.method);
    out.text(&asked.url);
    out.list(&asked.headers);
    out.list(&asked.others);
    out.answer(answer);
    out.0
}

/// What [`write()`] wrote. The body is empty if there is one.
pub fn read(bytes: &[u8]) -> Option<(u64, Asked, Answer)> {
    let mut from = Reader(bytes.strip_prefix(&[VERSION])?);
    let charge = u64::from_le_bytes(from.array()?);
    let asked =
        Asked { method: from.text()?, url: from.text()?, headers: from.list()?, others: from.list()? };
    Some((charge, asked, from.answer()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_come_back() {
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let asked = Asked {
            method: "GET".into(),
            url: "https://a.example/?é".into(),
            headers: vec![pair("X", "ÿ"), pair("X", "")],
            others: vec![pair("mode", "cors")],
        };
        let answer = Answer {
            kind: "basic".into(),
            status: 599,
            redirected: true,
            is_anonymous: true,
            ..Answer::default()
        };
        let bytes = write(7, &asked, &answer);
        assert_eq!(read(&bytes), Some((7, asked, answer)));
        // Damage is no reason to panic.
        for end in 0..bytes.len() {
            assert_eq!(read(&bytes[..end]), None);
        }
        for at in 0..bytes.len() {
            let mut bytes = bytes.clone();
            bytes[at] = 255;
            read(&bytes);
        }
    }
}
