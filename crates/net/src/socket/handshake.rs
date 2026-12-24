//! How a connection becomes one for messages:
//! <https://websockets.spec.whatwg.org/#websocket-opening-handshake>

use super::frame::Deflate;
use sha1::{Digest, Sha1};
use spook_policy::base64;
use url::Url;

/// What a server agreed to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Accepted {
    pub protocol: String,
    pub extensions: String,
    pub deflate: Option<Deflate>,
}

pub fn new_key() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("a system without random numbers has no encryption either");
    base64::encode(&bytes)
}

/// What a server makes of a key.
pub fn accept(key: &str) -> String {
    base64::encode(&Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11")))
}

/// What every request has, whatever it goes over.
pub const COMMON: [(&str, &str); 4] = [
    ("Pragma", "no-cache"),
    ("Cache-Control", "no-cache"),
    ("Sec-WebSocket-Version", "13"),
    ("Sec-WebSocket-Extensions", "permessage-deflate"),
];

/// What to send. `url` is one for HTTP.
pub fn request(url: &Url, headers: &[(&str, &str)]) -> Vec<u8> {
    let mut out = format!("GET {}", url.path());
    if let Some(query) = url.query() {
        out.extend(["?", query]);
    }
    out.extend([" HTTP/1.1\r\nHost: ", url.host_str().unwrap_or_default()]);
    if let Some(port) = url.port() {
        out.push_str(&format!(":{port}"));
    }
    for (name, value) in [("Connection", "Upgrade"), ("Upgrade", "websocket")].iter().chain(headers) {
        out.extend(["\r\n", name, ": ", value]);
    }
    out.push_str("\r\n\r\n");
    out.into_bytes()
}

/// The end of the headers in what a server sent, if it is there.
pub fn end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|end| end == b"\r\n\r\n").map(|at| at + 4)
}

/// The status and headers of an answer.
pub fn parse(bytes: &[u8]) -> Result<(u16, Vec<(String, String)>), String> {
    let mut headers = [httparse::EMPTY_HEADER; 128];
    let mut response = httparse::Response::new(&mut headers);
    match response.parse(bytes) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) => return Err("the server stopped".to_owned()),
        Err(error) => return Err(error.to_string()),
    }
    let text = |value: &[u8]| String::from_utf8_lossy(value).trim().to_owned();
    let headers =
        response.headers.iter().map(|header| (header.name.to_ascii_lowercase(), text(header.value)));
    Ok((response.code.unwrap_or_default(), headers.collect()))
}

/// Whether a server understood what we want, and what it chose.
pub fn check(
    status: u16,
    headers: &[(String, String)],
    key: &str,
    protocols: &[String],
) -> Result<Accepted, String> {
    let all = |name| values(headers, name);
    let has = |name, wanted: &str| {
        all(name).flat_map(|v| v.split(',')).any(|v| v.trim().eq_ignore_ascii_case(wanted))
    };
    if status != 101 {
        return Err(format!("the server answered with status {status}"));
    }
    if !has("upgrade", "websocket") || !has("connection", "upgrade") {
        return Err("the server does not change the protocol".to_owned());
    }
    if !all("sec-websocket-accept").eq([accept(key)]) {
        return Err("the server answered another request".to_owned());
    }
    choices(headers, protocols)
}

/// The same for a stream within a connection:
/// <https://www.rfc-editor.org/rfc/rfc8441#section-5>
pub fn check_tunnel(
    status: u16,
    headers: &[(String, String)],
    protocols: &[String],
) -> Result<Accepted, String> {
    if !(200..300).contains(&status) {
        return Err(format!("the server answered with status {status}"));
    }
    choices(headers, protocols)
}

fn values<'a>(headers: &'a [(String, String)], name: &'static str) -> impl Iterator<Item = &'a str> {
    headers.iter().filter(move |(known, _)| known == name).map(|(_, value)| value.as_str())
}

fn choices(headers: &[(String, String)], protocols: &[String]) -> Result<Accepted, String> {
    let all = |name| values(headers, name);
    let chosen: Vec<&str> = all("sec-websocket-protocol").collect();
    let protocol = match chosen.as_slice() {
        [] if protocols.is_empty() => "",
        [protocol] if protocols.iter().any(|known| known == protocol) => protocol,
        _ => return Err("the server chose none of the protocols".to_owned()),
    };
    let extensions = all("sec-websocket-extensions").collect::<Vec<_>>().join(", ");
    let deflate = deflate(&extensions)?;
    Ok(Accepted { protocol: protocol.to_owned(), extensions, deflate })
}

/// <https://www.rfc-editor.org/rfc/rfc7692#section-7.1>
fn deflate(extensions: &str) -> Result<Option<Deflate>, String> {
    let mut parts = extensions.split(';').map(str::trim);
    match parts.next() {
        None | Some("") => return Ok(None),
        Some("permessage-deflate") => {}
        Some(_) => return Err("the server has extensions that nobody asked for".to_owned()),
    }
    let mut deflate = Deflate { server_forgets: false, client_forgets: false };
    let mut seen = Vec::new();
    for part in parts {
        let (name, value) = part.split_once('=').map_or((part, None), |(name, value)| (name, Some(value)));
        let size = value.map(|value| value.trim_matches('"').parse::<u8>());
        match (name, size) {
            _ if seen.contains(&name) => return Err("the server repeats itself".to_owned()),
            ("server_no_context_takeover", None) => deflate.server_forgets = true,
            ("client_no_context_takeover", None) => deflate.client_forgets = true,
            // Our window has the largest size, which reads the smaller ones too.
            ("server_max_window_bits", Some(Ok(8..=15))) => {}
            _ => return Err("the server compresses in an unknown way".to_owned()),
        }
        seen.push(name);
    }
    Ok(Some(deflate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_have_to_agree() {
        // The example of the specification.
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let check = |more: &str, protocols: &[&str]| {
            let head = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\n\
                Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n";
            let answer = format!("{head}{more}\r\n");
            assert_eq!(end(answer.as_bytes()), Some(answer.len()));
            let (status, headers) = parse(answer.as_bytes()).unwrap();
            let protocols: Vec<String> = protocols.iter().map(|p| (*p).to_owned()).collect();
            super::check(status, &headers, key, &protocols)
        };
        assert_eq!(check("", &[]), Ok(Accepted::default()));
        assert_eq!(check("Sec-WebSocket-Protocol: b\r\n", &["a", "b"]).unwrap().protocol, "b");
        for more in ["Sec-WebSocket-Protocol: c\r\n", "", "Sec-WebSocket-Protocol: a, b\r\n"] {
            assert!(check(more, &["a", "b"]).is_err());
        }
        assert!(check("Sec-WebSocket-Protocol: a\r\n", &[]).is_err());
        assert!(check("Sec-WebSocket-Accept: other\r\n", &[]).is_err());
        let deflate = "permessage-deflate; server_no_context_takeover; server_max_window_bits=10";
        let accepted = check(&format!("Sec-WebSocket-Extensions: {deflate}\r\n"), &[]).unwrap();
        assert_eq!(accepted.extensions, deflate);
        assert_eq!(accepted.deflate, Some(Deflate { server_forgets: true, client_forgets: false }));
        for wrong in ["other", "permessage-deflate; client_max_window_bits=9", "permessage-deflate, other"] {
            assert!(check(&format!("Sec-WebSocket-Extensions: {wrong}\r\n"), &[]).is_err(), "{wrong}");
        }
    }

    #[test]
    fn requests_name_the_server() {
        let url = Url::parse("http://example.org:8080/a?b").unwrap();
        let text = String::from_utf8(request(&url, &[("Origin", "null")])).unwrap();
        assert!(text.starts_with("GET /a?b HTTP/1.1\r\nHost: example.org:8080\r\nConnection: Upgrade\r\n"));
        assert!(text.ends_with("\r\nOrigin: null\r\n\r\n"));
    }
}
