//! `data:` addresses.

use crate::{Error, Response};
use url::Url;

/// <https://fetch.spec.whatwg.org/#data-urls>
pub fn fetch(url: &Url) -> Result<Response, Error> {
    let invalid = || Error::Network("this data is broken".to_owned());
    let (kind, body) = url.path().split_once(',').ok_or_else(invalid)?;
    let query = url.query().map(|query| format!("?{query}")).unwrap_or_default();
    let body = percent_decode(body.as_bytes().iter().chain(query.as_bytes()).copied());
    let kind = percent_decode(kind.bytes());
    let mut kind = String::from_utf8_lossy(&kind).trim().to_owned();
    let encoded = kind.rsplit_once(';').is_some_and(|(_, end)| end.trim().eq_ignore_ascii_case("base64"));
    if encoded {
        kind.truncate(kind.rfind(';').unwrap_or(0));
    }
    if kind.starts_with(';') {
        kind.insert_str(0, "text/plain");
    }
    if !kind.contains('/') {
        kind = "text/plain;charset=US-ASCII".to_owned();
    }
    let body = if encoded { base64(&body).ok_or_else(invalid)? } else { body };
    Ok(Response::found(url.clone(), &kind, body))
}

pub fn percent_decode(mut bytes: impl Iterator<Item = u8> + Clone) -> Vec<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let mut out = Vec::new();
    while let Some(byte) = bytes.next() {
        let mut ahead = bytes.clone();
        if byte == b'%'
            && let (Some(high), Some(low)) = (ahead.next().and_then(digit), ahead.next().and_then(digit))
        {
            out.push((high * 16 + low) as u8);
            bytes = ahead;
        } else {
            out.push(byte);
        }
    }
    out
}

fn base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in text.iter().filter(|b| !b.is_ascii_whitespace() && **b != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = buffer << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_encodings() {
        let load = |address: &str| {
            let response = fetch(&Url::parse(address).unwrap()).unwrap();
            (response.header("content-type").unwrap().to_owned(), String::from_utf8(response.body).unwrap())
        };
        let check = |address: &str, kind: &str, body: &str| {
            assert_eq!(load(address), (kind.to_owned(), body.to_owned()), "for {address}");
        };
        check("data:,a%20b?c", "text/plain;charset=US-ASCII", "a b?c");
        check("data:text/html;charset=utf-8;base64,PGI+", "text/html;charset=utf-8", "<b>");
        check("data:;charset=x,1", "text/plain;charset=x", "1");
        assert!(fetch(&Url::parse("data:;base64,*").unwrap()).is_err());
    }
}
