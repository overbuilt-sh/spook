//! Files that are saved instead of shown.

use spook_net::{Response, Url};
use std::fmt;
use std::io::{Cursor, Read};

/// Longer names do not fit into most file systems.
const MAX_NAME: usize = 180;

/// A file on its way. It can go to another thread, and stops when it is let go.
pub struct Download {
    pub url: Url,
    /// What to call it, without anything that could lead elsewhere or that
    /// some system does not allow in names.
    pub name: String,
    /// In bytes, if that is known.
    pub size: Option<u64>,
    /// After an error that is a [`crate::StartsAgain`], it goes on with its first
    /// byte, and what was read before does not count.
    pub body: Box<dyn Read + Send>,
}

impl fmt::Debug for Download {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Download({}, {:?})", self.name, self.size)
    }
}

impl Download {
    /// `name` is what the page calls it, which counts less than what the
    /// server does.
    pub(crate) fn new(response: Response, name: Option<&str>) -> Self {
        let disposition = response.header("content-disposition").unwrap_or("");
        let given = named(disposition).or_else(|| name.map(str::to_owned));
        let name = safe_name(&given.unwrap_or_else(|| last_part(&response.url)), &response.mime_type());
        // The size is that of what was sent, which may be packed.
        let is_packed = response.header("content-encoding").is_some_and(|coding| coding != "identity");
        let told = response.header("content-length").filter(|_| !is_packed).and_then(|n| n.parse().ok());
        let (url, body) = (response.url, response.body);
        match response.rest.and_then(|rest| rest.take()) {
            Some(body) => Self { url, name, size: told, body },
            None => Self { url, name, size: Some(body.len() as u64), body: Box::new(Cursor::new(body)) },
        }
    }
}

impl Download {
    /// One that another process tells of, which may say anything.
    pub fn arriving(url: Url, name: &str, size: Option<u64>, body: impl Read + Send + 'static) -> Self {
        Self { url, name: safe_name(name, ""), size, body: Box::new(body) }
    }
}

/// The file name in a header: <https://www.rfc-editor.org/rfc/rfc6266>
fn named(disposition: &str) -> Option<String> {
    let mut is_quoted = false;
    let mut last = ' ';
    let parts = disposition.split(|c| {
        is_quoted ^= c == '"' && last != '\\';
        last = c;
        c == ';' && !is_quoted
    });
    let mut plain = None;
    for part in parts.skip(1) {
        let Some((name, value)) = part.split_once('=') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                // Quotes are not allowed around this, but some send them.
                let value = value.strip_prefix('"').map_or(value, |v| v.strip_suffix('"').unwrap_or(v));
                let mut parts = value.splitn(3, '\'');
                let (charset, _, text) = (parts.next()?, parts.next(), parts.next());
                let Some(text) = text else { continue };
                let bytes = percent_decoded(&raw(text));
                return Some(match charset.to_ascii_lowercase().as_str() {
                    "iso-8859-1" => bytes.into_iter().map(char::from).collect(),
                    _ => String::from_utf8_lossy(&bytes).into_owned(),
                });
            }
            "filename" => {
                let inside = value.strip_prefix('"').map(|v| v.strip_suffix('"').unwrap_or(v));
                let text = inside.map_or_else(|| value.to_owned(), |v| v.replace("\\\"", "\""));
                // Many send this in a way that is not allowed, but is clear: as
                // UTF-8, escaped or as it is.
                plain = Some(String::from_utf8(percent_decoded(&raw(&text))).unwrap_or(text));
            }
            _ => {}
        }
    }
    plain.filter(|name| !name.is_empty())
}

/// What a server sent, as characters stand for bytes in headers.
fn raw(text: &str) -> Vec<u8> {
    let bytes: Result<_, _> = text.chars().map(u8::try_from).collect();
    bytes.unwrap_or_else(|_| text.as_bytes().to_vec())
}

fn last_part(url: &Url) -> String {
    let part = match url.scheme() {
        "data" | "blob" => "",
        _ => url.path_segments().and_then(|mut parts| parts.next_back()).unwrap_or(""),
    };
    String::from_utf8_lossy(&percent_decoded(part.as_bytes())).into_owned()
}

fn percent_decoded(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let digits = bytes.get(at + 1..at + 3).filter(|_| bytes[at] == b'%');
        let digits = digits.filter(|digits| digits.iter().all(u8::is_ascii_hexdigit));
        let digits = digits.and_then(|digits| std::str::from_utf8(digits).ok());
        match digits.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    out
}

fn safe_name(name: &str, kind: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or("");
    let is_hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
    };
    let clean = |c: char| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c };
    let name: String = name.chars().filter(|c| !is_hidden(*c)).map(clean).collect();
    // One that starts with a dot is hidden, and Windows drops those at the end.
    let name = name.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let mut name = if name.is_empty() { "download".to_owned() } else { name.to_owned() };
    let stem = name.split('.').next().unwrap_or("").to_ascii_lowercase();
    let is_numbered = |of: &str| stem.strip_prefix(of).is_some_and(|n| n.len() == 1 && n != "0");
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul") || is_numbered("com") || is_numbered("lpt") {
        name.insert(0, '_');
    }
    let has_ending = |name: &str| {
        name.rsplit_once('.').is_some_and(|(_, end)| {
            (1..=8).contains(&end.len()) && end.bytes().all(|b| b.is_ascii_alphanumeric())
        })
    };
    if let Some(ending) = ending(kind).filter(|_| !has_ending(&name)) {
        name = format!("{name}.{ending}");
    }
    if name.len() > MAX_NAME {
        let end = name.rsplit_once('.').map(|(_, end)| format!(".{end}")).filter(|end| end.len() < 20);
        let end = end.unwrap_or_default();
        let most = (0..=MAX_NAME - end.len()).rev().find(|at| name.is_char_boundary(*at)).unwrap_or(0);
        name = format!("{}{end}", &name[..most]);
    }
    name
}

fn ending(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "application/gzip" => "gz",
        "application/json" => "json",
        "text/html" => "html",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "audio/mpeg" => "mp3",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_name_files() {
        let check = |header: &str, name: Option<&str>| assert_eq!(named(header).as_deref(), name, "{header}");
        check("attachment", None);
        check("attachment; filename=a.txt", Some("a.txt"));
        check("attachment; filename=\"a; \\\"b\\\".txt\"; size=3", Some("a; \"b\".txt"));
        check("attachment; filename=\"x.txt\"; filename*=UTF-8''%e2%82%ac%20rates.txt", Some("€ rates.txt"));
        check("attachment; filename*=iso-8859-1'en'%A3.txt", Some("£.txt"));
        check("inline; filename=\"100%.txt\"", Some("100%.txt"));
        check("attachment; filename*=\"UTF-8''%C3%BC.txt\"", Some("ü.txt"));
        // Characters stand for the bytes that were sent.
        let sent = |name: &str| name.bytes().map(char::from).collect::<String>();
        check(&format!("attachment; filename=\"{}\"", sent("r\u{E9}sum\u{E9} €.pdf")), Some("résumé €.pdf"));
        check("attachment; filename=\"r\u{E9}sum\u{E9}.pdf\"", Some("résumé.pdf"));
    }

    #[test]
    fn names_lead_nowhere_else() {
        let check = |name: &str, kind: &str, safe: &str| assert_eq!(safe_name(name, kind), safe, "{name}");
        check("../../.ssh/config", "", "config");
        check("C:\\windows\\.bashrc", "", "bashrc");
        check("..", "application/pdf", "download.pdf");
        check("", "", "download");
        check("a\u{202E}gnp.exe", "", "agnp.exe");
        check("con.txt", "", "_con.txt");
        check("COM1", "", "_COM1");
        check("what?.txt ", "", "what_.txt");
        check("report v1.2 final", "application/pdf", "report v1.2 final.pdf");
        check("a.tar.gz", "application/zip", "a.tar.gz");
        let long = safe_name(&format!("{}.pdf", "ü".repeat(300)), "");
        assert!(long.len() <= MAX_NAME && long.ends_with("ü.pdf"));
        assert_eq!(last_part(&Url::parse("https://a.example/b/c%20d.zip?x=/e").unwrap()), "c d.zip");
    }
}
