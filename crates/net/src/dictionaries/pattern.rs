//! Which addresses a dictionary is for.
//!
//! These are patterns by <https://urlpattern.spec.whatwg.org/>, of which servers
//! may not use everything. What is left is simple enough to never take long,
//! whatever a server comes up with. Groups in braces and optional parts are not
//! known here, and a dictionary with them is not used.

use std::fmt::Write;
use url::Url;

/// How long an address can be. Longer ones do without a dictionary.
const MAX_ADDRESS: usize = 8 << 10;
const MAX_PATTERN: usize = 2 << 10;
/// Each of these needs another look at the whole address.
const MAX_WILDCARDS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    /// `*`
    Anything,
    /// `:name`, which is at least one character, and in a path no slash.
    Segment,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    path: Vec<Piece>,
    /// Without one, it does not matter.
    query: Option<Vec<Piece>>,
}

/// Adds a character as it is in addresses.
fn push(pieces: &mut Vec<Piece>, c: char, is_path: bool) {
    let is_escaped = matches!(c, ' ' | '"' | '#' | '<' | '>')
        || if is_path { matches!(c, '?' | '`' | '{' | '}') } else { c == '\'' }
        || !matches!(c, ' '..='~');
    if !matches!(pieces.last(), Some(Piece::Text(_))) {
        pieces.push(Piece::Text(String::new()));
    }
    let Some(Piece::Text(text)) = pieces.last_mut() else { return };
    if is_escaped {
        for byte in c.encode_utf8(&mut [0; 4]).bytes() {
            let _ = write!(text, "%{byte:02X}");
        }
    } else {
        text.push(c);
    }
}

impl Pattern {
    /// Reads a pattern of the server that sent `base`. It can only be about
    /// addresses of that server.
    pub fn parse(text: &str, base: &Url) -> Option<Self> {
        let own = base.origin().ascii_serialization();
        let text = text.strip_prefix(&*own).filter(|rest| rest.starts_with('/')).unwrap_or(text);
        if text.is_empty() || text.len() > MAX_PATTERN {
            return None;
        }
        let (mut path, mut query): (Vec<Piece>, Option<Vec<Piece>>) = (Vec::new(), None);
        let (mut names, mut wildcards) = (Vec::new(), 0);
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let is_path = query.is_none();
            let pieces = query.as_mut().unwrap_or(&mut path);
            let is_behind_wildcard = matches!(pieces.last(), Some(Piece::Anything | Piece::Segment));
            match c {
                '*' | '?' if is_behind_wildcard => return None,
                '*' => {
                    pieces.push(Piece::Anything);
                    wildcards += 1;
                }
                ':' => {
                    let is_start = |c: &char| c.is_ascii_alphabetic() || matches!(c, '_' | '$');
                    let mut name = String::from(chars.next_if(is_start)?);
                    while let Some(c) = chars.next_if(|c| is_start(c) || c.is_ascii_digit()) {
                        name.push(c);
                    }
                    if names.contains(&name) {
                        return None;
                    }
                    names.push(name);
                    pieces.push(Piece::Segment);
                    wildcards += 1;
                }
                '?' if is_path => query = Some(Vec::new()),
                // Those are for more than this knows, or never reach a server.
                '?' | '+' | '{' | '}' | '(' | ')' | '#' => return None,
                '\\' => push(pieces, chars.next()?, is_path),
                c => push(pieces, c, is_path),
            }
        }
        if wildcards > MAX_WILDCARDS {
            return None;
        }
        let is_absolute = matches!(path.first(), Some(Piece::Text(text)) if text.starts_with('/'));
        if path.is_empty() {
            path.push(Piece::Text(base.path().to_owned()));
        } else if !is_absolute {
            let directory = base.path().rfind('/').map_or("/", |end| &base.path()[..=end]);
            path.insert(0, Piece::Text(directory.to_owned()));
        }
        Some(Self { path, query })
    }

    /// Whether an address of the same server is meant.
    pub fn fits(&self, url: &Url) -> bool {
        let query = url.query().unwrap_or("");
        url.path().len() + query.len() <= MAX_ADDRESS
            && fits(&self.path, url.path().as_bytes(), true)
            && self.query.as_ref().is_none_or(|pieces| fits(pieces, query.as_bytes(), false))
    }
}

/// Goes through the pieces once, and keeps all places where each could end.
fn fits(pieces: &[Piece], text: &[u8], is_path: bool) -> bool {
    let mut ends = vec![false; text.len() + 1];
    ends[0] = true;
    for piece in pieces {
        let mut next = vec![false; text.len() + 1];
        match piece {
            Piece::Text(part) => {
                for (at, _) in ends.iter().enumerate().filter(|(_, is_end)| **is_end) {
                    if text[at..].starts_with(part.as_bytes()) {
                        next[at + part.len()] = true;
                    }
                }
            }
            Piece::Anything => {
                if let Some(first) = ends.iter().position(|is_end| *is_end) {
                    next[first..].fill(true);
                }
            }
            Piece::Segment => {
                for (at, byte) in text.iter().enumerate() {
                    next[at + 1] = (ends[at] || next[at]) && !(is_path && *byte == b'/');
                }
            }
        }
        ends = next;
    }
    ends[text.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_for(pattern: &str, address: &str) -> Option<bool> {
        let url = |text: &str| Url::parse(text).unwrap();
        let pattern = Pattern::parse(pattern, &url("https://a.org/js/app.1.js?x"))?;
        Some(pattern.fits(&url(&format!("https://a.org{address}"))))
    }

    #[test]
    fn patterns_name_addresses_of_one_server() {
        for (pattern, address, fits) in [
            ("/js/app.*.js", "/js/app.2.js", true),
            ("/js/app.*.js", "/js/app.2.js?any", true),
            ("/js/app.*.js", "/js/app.2.css", false),
            ("/*/b/*", "/a/b/b/c", true),
            ("/a*a", "/a", false),
            ("https://a.org/js/*", "/js/", true),
            ("app.*.js", "/js/app.2.js", true),
            ("*", "/js/", true),
            ("*", "/css/", false),
            ("/:kind/x", "/js/x", true),
            ("/:kind/x", "//x", false),
            ("/:kind", "/js/x", false),
            ("/a?v=*", "/a?v=1", true),
            ("/a?v=*", "/a", false),
            ("?v=:v", "/js/app.1.js?v=1/2", true),
            ("/a b", "/a b", true),
            ("/a\\*", "/a*", true),
            ("/a\\*", "/ab", false),
        ] {
            assert_eq!(is_for(pattern, address), Some(fits), "{pattern} for {address}");
        }
    }

    #[test]
    fn others_are_not_used() {
        let many = "*a".repeat(MAX_WILDCARDS + 1);
        let long = format!("/{}", "a".repeat(MAX_PATTERN));
        for pattern in [
            "",
            "{",
            "/(a)",
            "/{a}?",
            "/a*?b",
            "/:a/:a",
            "/:",
            "/a\\",
            "/#a",
            "/a+",
            "https://b.org/js/*",
            "https://a.org.b/",
            "http://a.org/",
            &many,
            &long,
        ] {
            assert_eq!(is_for(pattern, "/"), None, "{pattern}");
        }
    }

    #[test]
    fn no_pattern_takes_long() {
        let start = std::time::Instant::now();
        let pattern = format!("/{}b", "*a".repeat(MAX_WILDCARDS));
        assert_eq!(is_for(&pattern, &format!("/{}", "a".repeat(MAX_ADDRESS - 1))), Some(false));
        assert_eq!(is_for("/*", &format!("/{}", "a".repeat(MAX_ADDRESS))), Some(false));
        assert!(start.elapsed().as_secs() < 5);
    }
}
