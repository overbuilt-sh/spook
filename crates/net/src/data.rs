//! `data:` addresses.

use crate::mime::MimeType;
use crate::{Error, Response};
use url::Url;

/// <https://fetch.spec.whatwg.org/#data-urls>
pub fn fetch(url: &Url) -> Result<Response, Error> {
    let invalid = || Error::Network("this data is broken".to_owned());
    let whole = url.as_str().split('#').next().unwrap_or("");
    let (kind, body) =
        whole.strip_prefix("data:").and_then(|rest| rest.split_once(',')).ok_or_else(invalid)?;
    let body = percent_decode(body.bytes());
    let mut kind = kind.trim_matches(|c: char| c.is_ascii_whitespace());
    let coded = |kind: &str| {
        let end = kind.len().checked_sub("base64".len())?;
        let before = kind.get(..end).filter(|_| kind[end..].eq_ignore_ascii_case("base64"))?;
        Some(before.trim_end_matches(' ').strip_suffix(';')?.len())
    };
    let body = match coded(kind) {
        Some(end) => {
            kind = &kind[..end];
            base64(&body).ok_or_else(invalid)?
        }
        None => body,
    };
    let start = if kind.starts_with(';') { "text/plain" } else { "" };
    let kind = MimeType::parse(&format!("{start}{kind}")).map(|kind| kind.to_string());
    let kind = kind.unwrap_or_else(|| "text/plain;charset=US-ASCII".to_owned());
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

/// <https://infra.spec.whatwg.org/#forgiving-base64-decode>
pub fn base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 2);
    let (mut buffer, mut count, mut padding) = (0u32, 0usize, 0);
    for byte in text.iter().filter(|b| !b.is_ascii_whitespace()) {
        let value = match byte {
            b'=' => {
                padding += 1;
                continue;
            }
            _ if padding > 0 => return None,
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = buffer << 6 | u32::from(value);
        count += 1;
        if count.is_multiple_of(4) {
            out.extend(&buffer.to_be_bytes()[1..]);
        }
    }
    let is_complete = padding == 0 || (padding <= 2 && (count + padding).is_multiple_of(4));
    match count % 4 {
        _ if !is_complete => return None,
        0 => {}
        1 => return None,
        rest => out.extend(&(buffer << (6 * (4 - rest))).to_be_bytes()[1..rest]),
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
        check("data://a/,X#Y", "text/plain;charset=US-ASCII", "X");
        check("data:X/Y%0C;,", "x/y%0c", "");
        check("data:; BASE64 ,W%0CA", "text/plain;charset=US-ASCII", "X");
        check("data:;base64;x,WA", "text/plain", "WA");
        for broken in ["*", "WA=", "W", "WA==WA==", "WA===", "ABCD=", "-_"] {
            assert!(fetch(&Url::parse(&format!("data:;base64,{broken}")).unwrap()).is_err(), "{broken}");
        }
    }
}
