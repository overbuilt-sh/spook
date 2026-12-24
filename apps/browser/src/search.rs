//! What is meant by the text in the address field.

use spook_engine::Url;
use std::path::PathBuf;

/// Where to search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Engine {
    name: &'static str,
    /// The address, up to what is searched for.
    address: &'static str,
}

impl Engine {
    pub const ALL: [Self; 7] = [
        Self { name: "DuckDuckGo", address: "https://duckduckgo.com/?q=" },
        Self { name: "Google", address: "https://www.google.com/search?q=" },
        Self { name: "Bing", address: "https://www.bing.com/search?q=" },
        Self { name: "Brave", address: "https://search.brave.com/search?q=" },
        Self { name: "Ecosia", address: "https://www.ecosia.org/search?q=" },
        Self { name: "Startpage", address: "https://www.startpage.com/sp/search?query=" },
        Self { name: "Wikipedia", address: "https://en.wikipedia.org/w/index.php?search=" },
    ];

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|engine| engine.name == name)
    }

    pub fn search(&self, text: &str) -> Url {
        let (base, name) = self.address.split_once('?').expect("all have a query");
        let mut url = Url::parse(base).expect("these are valid addresses");
        url.query_pairs_mut().append_pair(name.trim_end_matches('='), text);
        url
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::ALL[0]
    }
}

/// What to go to for a text, unless it is empty.
pub fn target(text: &str, engine: Engine) -> Option<Url> {
    let text = text.trim();
    let search = |text: &str| (!text.is_empty()).then(|| engine.search(text));
    match text.strip_prefix('?') {
        Some(words) => search(words.trim()),
        None => address(text).or_else(|| search(text)),
    }
}

/// The address that a text is, if it looks like one.
pub fn address(text: &str) -> Option<Url> {
    let text = text.trim();
    if text.starts_with(['/', '~']) || cfg!(windows) && text.get(1..3) == Some(":\\") {
        return file(text);
    }
    if let Ok(url) = Url::parse(text)
        && (text.contains("://") || matches!(url.scheme(), "about" | "data"))
    {
        return (!text.contains(char::is_whitespace) || url.scheme() == "data").then_some(url);
    }
    let host = text.split(['/', '?', '#']).next()?;
    let (name, port) = host.rsplit_once(':').map_or((host, None), |(name, port)| (name, Some(port)));
    let has_port = port.is_some_and(|port| port.parse::<u16>().is_ok());
    if (port.is_some() && !has_port) || text.contains(char::is_whitespace) || text.contains('@') {
        return None;
    }
    let is_number = name.parse::<std::net::Ipv4Addr>().is_ok();
    let is_local = name == "localhost" || name.ends_with(".localhost") || is_number;
    // Names end in letters, which keeps numbers and sentences apart from them.
    let ending = name
        .trim_end_matches('.')
        .rsplit_once('.')
        .map_or("", |(start, end)| if start.split('.').any(str::is_empty) { "" } else { end });
    let is_name =
        ending.starts_with("xn--") || ending.chars().count() > 1 && ending.chars().all(char::is_alphabetic);
    if !is_local && !is_name && !(has_port && !name.is_empty()) {
        return None;
    }
    let scheme = if is_local { "http" } else { "https" };
    Url::parse(&format!("{scheme}://{text}")).ok()
}

/// A file or directory that is there.
fn file(text: &str) -> Option<Url> {
    let path = match text.strip_prefix("~/") {
        Some(rest) => std::env::home_dir()?.join(rest),
        None => PathBuf::from(text),
    };
    Url::from_file_path(std::fs::canonicalize(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_told_from_words() {
        let is = |text: &str| address(text).map(|url| url.to_string());
        for (text, url) in [
            ("example.org", "https://example.org/"),
            ("example.org/a b", ""),
            (" example.org/a?b=c#d ", "https://example.org/a?b=c#d"),
            ("https://example.org", "https://example.org/"),
            ("localhost:8080/x", "http://localhost:8080/x"),
            ("127.0.0.1", "http://127.0.0.1/"),
            ("printer:631", "https://printer:631/"),
            ("bücher.example", "https://xn--bcher-kva.example/"),
            ("about:blank", "about:blank"),
            ("3.14", ""),
            ("1.2.3", ""),
            ("wait...what", ""),
            ("node: what", ""),
            ("someone@example.org", ""),
            ("spook", ""),
            ("javascript:alert(1)", ""),
            ("/this/is/not/here", ""),
            ("", ""),
        ] {
            assert_eq!(is(text).unwrap_or_default(), url, "{text}");
        }
    }

    #[test]
    fn everything_else_is_searched() {
        let engine = Engine::from_name("DuckDuckGo").unwrap();
        let goes = |text: &str| target(text, engine).map(|url| url.to_string());
        assert_eq!(goes("fish & chips").unwrap(), "https://duckduckgo.com/?q=fish+%26+chips");
        assert_eq!(goes("?example.org").unwrap(), "https://duckduckgo.com/?q=example.org");
        assert_eq!(goes("example.org").unwrap(), "https://example.org/");
        assert_eq!((goes("  "), goes("? ")), (None, None));
        for engine in Engine::ALL {
            assert!(engine.search("a").as_str().ends_with("=a"), "{}", engine.name());
        }
    }
}
