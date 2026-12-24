//! Histories of other browsers, from the files that they have or write.

use super::sqlite::{Database, Value as Cell};
use super::{History, Seen};
use serde_json::Value;
use spook_engine::Url;
use std::collections::HashMap;

/// From 1601, where Chromium starts to count, to 1970, in seconds.
const CHROMIUM: i64 = 11_644_473_600;

/// Pages by address, as they come out of a file.
#[derive(Default)]
struct Found(HashMap<String, Seen>);

impl Found {
    /// Takes in visits of a page, the last at a time in millionths of a second.
    fn add(&mut self, address: &str, title: &str, last: i64, count: i64, typed: i64) {
        let Ok(url) = Url::parse(address) else { return };
        let last = u64::try_from(last / 1_000_000).unwrap_or(0);
        if !matches!(url.scheme(), "http" | "https" | "file") || last == 0 {
            return;
        }
        let number = |count: i64| u32::try_from(count.max(0)).unwrap_or(u32::MAX);
        let new =
            |url: Url| Seen { url, title: String::new(), last: 0, count: 0, typed: 0, text: String::new() };
        let seen = self.0.entry(url.to_string()).or_insert_with(|| new(url));
        if !title.is_empty() && (last >= seen.last || seen.title.is_empty()) {
            title.trim().clone_into(&mut seen.title);
        }
        seen.last = seen.last.max(last);
        seen.count = seen.count.saturating_add(number(count).max(1));
        seen.typed = seen.typed.saturating_add(number(typed));
    }
}

/// The pages in a file: one that Safari exported, one of Google Takeout, the
/// database of Firefox or of a browser that is made from Chromium, or our own.
pub fn read(bytes: &[u8]) -> Vec<Seen> {
    let mut found = Found::default();
    if let Some(database) = Database::new(bytes) {
        read_database(&database, &mut found);
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        let text = text.trim_start_matches('\u{feff}');
        if let Some(own) = History::from_text(text) {
            return own.all.into_values().collect();
        }
        read_json(&serde_json::from_str(text).unwrap_or_default(), &mut found);
    }
    found.0.into_values().collect()
}

fn read_database(database: &Database, found: &mut Found) {
    let mut add = |row: &[Cell], last: Option<i64>| {
        let number = |at: usize| row[at].number().unwrap_or(0);
        // Frames, and where pages only led on from, are hidden.
        if let (Some(url), Some(last), 0) = (row[0].text(), last, number(5)) {
            found.add(url, row[1].text().unwrap_or(""), last, number(3), number(4));
        }
    };
    let chromium = ["url", "title", "last_visit_time", "visit_count", "typed_count", "hidden"];
    let is_there = database.read("urls", &chromium, |row| {
        add(row, row[2].number().and_then(|time| time.checked_sub(CHROMIUM * 1_000_000)));
    });
    if is_there.is_none() {
        let firefox = ["url", "title", "last_visit_date", "visit_count", "typed", "hidden"];
        _ = database.read("moz_places", &firefox, |row| add(row, row[2].number()));
    }
}

fn read_json(all: &Value, found: &mut Found) {
    let list = |name: &str| all[name].as_array().into_iter().flatten();
    for page in list("history") {
        // What only led on to another page, or never came.
        if page["destination_url"].is_string() || page["latest_visit_was_load_failure"] == true {
            continue;
        }
        let count = page["visits_count"].as_i64().or(page["visit_count"].as_i64()).unwrap_or(1);
        add_json(page, count, 0, found);
    }
    // Here, every visit is on its own.
    for visit in list("Browser History") {
        add_json(visit, 1, i64::from(visit["page_transition"] == "TYPED"), found);
    }
}

fn add_json(page: &Value, count: i64, typed: i64, found: &mut Found) {
    if let (Some(url), Some(last)) = (page["url"].as_str(), page["time_usec"].as_i64()) {
        found.add(url, page["title"].as_str().unwrap_or(""), last, count, typed);
    }
}

impl History {
    /// Adds the pages of a file from another browser. The same file can come
    /// twice. Returns how many pages there were.
    pub fn import(&mut self, bytes: &[u8]) -> usize {
        let pages = read(bytes);
        let count = pages.len();
        for page in pages {
            let text = Seen::text_of(&page.url, &page.title);
            let address = page.url.to_string();
            let Some(seen) = self.all.get_mut(&address) else {
                self.all.insert(address, Seen { text, ..page });
                continue;
            };
            if !page.title.is_empty() && (seen.title.is_empty() || page.last > seen.last) {
                (seen.title, seen.text) = (page.title, text);
            }
            seen.last = seen.last.max(page.last);
            seen.count = seen.count.max(page.count);
            seen.typed = seen.typed.max(page.typed);
        }
        if count > 0 {
            self.keep_latest();
            self.changed();
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(bytes: &[u8]) -> Vec<(String, String, u64, u32, u32)> {
        let mut history = History::default();
        history.import(bytes);
        let one =
            |seen: &&Seen| (seen.url.to_string(), seen.title.clone(), seen.last, seen.count, seen.typed);
        history.find(&[]).iter().map(one).collect()
    }

    fn page(url: &str, title: &str, last: u64, count: u32, typed: u32) -> (String, String, u64, u32, u32) {
        (url.to_owned(), title.to_owned(), last, count, typed)
    }

    #[test]
    fn exports_are_read() {
        let safari = r#"{"metadata": {"data_type": "history"}, "history": [
            {"url": "https://a.example/", "title": "A", "time_usec": 1788220700000097, "visits_count": 3},
            {"url": "http://a.example/", "time_usec": 1788220700000000, "destination_url": "https://a.example/"},
            {"url": "https://b.example/", "time_usec": 1788220800000000, "latest_visit_was_load_failure": true},
            {"url": "javascript:x", "time_usec": 1788220800000000}, 5]}"#;
        assert_eq!(outline(safari.as_bytes()), [page("https://a.example/", "A", 1_788_220_700, 3, 0)]);
        let takeout = r#"{"Browser History": [
            {"page_transition": "TYPED", "title": "New", "url": "https://c.example/x", "time_usec": 1640927119070785},
            {"page_transition": "LINK", "title": "Old", "url": "https://c.example/x", "time_usec": 1640926766569034},
            {"page_transition": "TYPED", "title": "New Tab", "url": "chrome://newtab/", "time_usec": 1640926766569034},
            "Your data is encrypted and cannot be exported"]}"#;
        assert_eq!(outline(takeout.as_bytes()), [page("https://c.example/x", "New", 1_640_927_119, 2, 1)]);
        assert_eq!(outline(b"<html>"), []);
        assert_eq!(outline(b"[1]"), []);
    }

    #[test]
    fn databases_are_read() {
        // Made with small pages, so that there are many, and rows in several.
        let chrome = outline(include_bytes!("files/chrome.sqlite"));
        assert_eq!(chrome.len(), 41);
        assert_eq!(chrome[0], page("https://site-39.example/", "Page 39 – ö", 1_700_000_039, 40, 1));
        let long = chrome.iter().find(|seen| seen.0 == "https://long.example/").unwrap();
        assert_eq!((long.1.len(), long.2), (3000, 1_600_000_000));
        assert!(long.1.bytes().enumerate().all(|(at, byte)| byte == b'a' + (at % 26) as u8));
        let firefox = outline(include_bytes!("files/firefox.sqlite"));
        assert_eq!(firefox, [page("https://fox.example/", "Fox", 1_700_000_000, 7, 1)]);
    }

    #[test]
    fn what_is_there_already_stays() {
        let mut history = History::default();
        let url = Url::parse("https://fox.example/").unwrap();
        history.visit(&url, "Newer", true);
        for _ in 0..2 {
            assert_eq!(history.import(include_bytes!("files/firefox.sqlite")), 1);
        }
        let seen = &history.find(&[])[0];
        assert_eq!((seen.title.as_str(), seen.count, seen.typed), ("Newer", 7, 1));
        assert!(seen.last > 1_700_000_000);
        let mut other = History::default();
        assert_eq!(other.import(history.to_text().as_bytes()), 1);
        assert_eq!(other.all, history.all);
    }

    #[test]
    fn only_the_latest_are_kept() {
        let one = |at: usize| {
            format!(r#"{{"url": "https://x.example/{at}", "time_usec": {}}}"#, (at + 1) * 1_000_000)
        };
        let all: Vec<String> = (0..super::super::MOST + 5000).map(one).collect();
        let mut history = History::default();
        history.import(format!(r#"{{"history": [{}]}}"#, all.join(",")).as_bytes());
        assert!(history.len() <= super::super::MOST);
        assert!(history.find(&[]).last().unwrap().last > 5000);
    }
}
