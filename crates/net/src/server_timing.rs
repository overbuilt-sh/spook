//! What servers say about how long they took:
//! <https://w3c.github.io/server-timing/>

use crate::mime::{is_token, split_unquoted, unquote};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metric {
    pub name: String,
    /// As the server wrote it, or empty.
    pub duration: String,
    pub description: String,
}

/// All metrics in the headers of a response.
pub fn read(headers: &[(String, String)]) -> Vec<Metric> {
    let own = headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("server-timing"));
    own.flat_map(|(_, value)| split_unquoted(value)).filter_map(Metric::parse).collect()
}

/// What the text begins with, up to something that does not belong into names.
fn token(text: &str) -> String {
    trim(text).chars().take_while(|c| is_token(&c.to_string())).collect()
}

fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_ascii_whitespace())
}

impl Metric {
    /// <https://w3c.github.io/server-timing/#parse-a-server-timing-header-field>
    fn parse(text: &str) -> Option<Self> {
        let (name, mut rest) = text.split_once(';').unwrap_or((text, ""));
        let name = token(name);
        if name.is_empty() {
            return None;
        }
        // Whatever comes first counts, even if it has no value.
        let (mut duration, mut description) = (None, None);
        while !rest.is_empty() {
            let (key, after) = rest.split_once('=').unwrap_or((rest, ""));
            let after = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let value;
            if let Some(quoted) = after.strip_prefix('"') {
                let (inside, after) = unquote(quoted);
                // Nothing is known if the end is missing.
                value = if after.is_some() { inside } else { String::new() };
                rest = after.and_then(|after| after.split_once(';')).map_or("", |(_, rest)| rest);
            } else {
                let (plain, after) = after.split_once(';').unwrap_or((after, ""));
                value = token(plain);
                rest = after;
            }
            match trim(key) {
                key if key.eq_ignore_ascii_case("dur") => _ = duration.get_or_insert(value),
                key if key.eq_ignore_ascii_case("desc") => _ = description.get_or_insert(value),
                _ => {}
            }
        }
        let (duration, description) = (duration.unwrap_or_default(), description.unwrap_or_default());
        Some(Self { name, duration, description })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_are_read_however_they_are_written() {
        let read = |value: &str| {
            let all = read(&[("Server-Timing".to_owned(), value.to_owned())]);
            let texts = all.iter().map(|m| format!("{}|{}|{}", m.name, m.duration, m.description));
            texts.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(read("miss, db;dur=53, app;dur=47.2"), "miss|| db|53| app|47.2|");
        assert_eq!(read("a; desc = \"b, \\\"c\\\"\" junk ; dur = 1 ,, d"), "a|1|b, \"c\" d||");
        assert_eq!(read("a;dur=1;dur=2;desc=;desc=x"), "a|1|");
        assert_eq!(read(" ;dur=1, =, [, a==\"\"b;dur=2"), "a|2|");
        assert_eq!(read("a;desc=\"never closed;dur=1"), "a||");
        assert_eq!(read("a;desc=b c;dur=\\1, b;desc=\"\\\""), "a||b b||");
    }
}
