//! Pages that the user went to, and suggestions from them.

mod import;
mod sqlite;

use crate::ui::escape;
use serde_json::{Value, json};
use spook_engine::Url;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub const FILE: &str = "history.json";
const MOST: usize = 20_000;
const DAY: u64 = 24 * 60 * 60;

/// A page, with its last visit.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub url: Url,
    pub title: String,
    /// In seconds since 1970.
    pub last: u64,
    pub count: u32,
    /// How often the user typed its address.
    pub typed: u32,
    /// What searches look at, in lowercase: the address and the title.
    text: String,
}

struct Site {
    /// Of all its pages, and of the best one.
    worth: f32,
    best: f32,
    url: Url,
}

#[derive(Default)]
pub struct History {
    /// By address.
    all: HashMap<String, Seen>,
    /// Whether anything changed since it was saved.
    pub is_changed: bool,
    /// Another number for every change.
    revision: u64,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// How an address is matched and shown: without what most have in common.
pub fn short(url: &Url) -> &str {
    let text = url.as_str();
    let start = ["https://", "http://", "file://"].into_iter().find_map(|start| text.strip_prefix(start));
    let text = start.unwrap_or(text);
    let text = text.strip_prefix("www.").unwrap_or(text);
    text.strip_suffix('/').filter(|rest| !rest.contains('/')).unwrap_or(text)
}

impl Seen {
    /// What searches look at.
    pub fn text_of(url: &Url, title: &str) -> String {
        format!("{} {title}", short(url)).to_lowercase()
    }

    /// How likely it is wanted again.
    fn worth(&self, now: u64) -> f32 {
        let days = now.saturating_sub(self.last) as f32 / DAY as f32;
        (self.count as f32 + 4.0 * self.typed as f32).ln_1p() * (0.25 + 1.0 / (1.0 + days / 7.0))
    }

    fn site(&self) -> Option<Url> {
        self.url.join("/").ok().filter(|site| site.host_str().is_some_and(|host| !host.is_empty()))
    }

    pub fn matches(&self, words: &[String]) -> bool {
        words.iter().all(|word| self.text.contains(word))
    }
}

/// The words that are looked for.
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split_whitespace().map(str::to_owned).collect()
}

impl History {
    fn changed(&mut self) {
        self.is_changed = true;
        self.revision += 1;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The sites of some pages, by the name that the user knows them by.
    fn sites(&self, is_wanted: impl Fn(&Seen) -> bool) -> HashMap<String, Site> {
        let now = now();
        let mut sites: HashMap<String, Site> = HashMap::new();
        for seen in self.all.values().filter(|seen| is_wanted(seen)) {
            let Some(url) = seen.site() else { continue };
            let worth = seen.worth(now);
            let new = || Site { worth: 0.0, best: worth, url: url.clone() };
            let site = sites.entry(short(&url).to_owned()).or_insert_with(new);
            site.worth += worth;
            // The same name can be with and without `www.`.
            if worth > site.best || worth == site.best && url < site.url {
                (site.best, site.url) = (worth, url);
            }
        }
        sites
    }

    /// Where the user goes most.
    pub fn top_sites(&self, most: usize) -> Vec<Url> {
        let sites = self.sites(|_| true);
        let mut sites: Vec<_> = sites.into_values().collect();
        sites.sort_by(|a, b| b.worth.total_cmp(&a.worth).then_with(|| a.url.cmp(&b.url)));
        sites.into_iter().take(most).map(|site| site.url).collect()
    }

    pub fn visit(&mut self, url: &Url, title: &str, is_typed: bool) {
        if !matches!(url.scheme(), "http" | "https" | "file") {
            return;
        }
        self.changed();
        let new = || Seen {
            url: url.clone(),
            title: String::new(),
            last: 0,
            count: 0,
            typed: 0,
            text: Seen::text_of(url, ""),
        };
        let seen = self.all.entry(url.to_string()).or_insert_with(new);
        seen.last = now();
        seen.count = seen.count.saturating_add(1);
        seen.typed = seen.typed.saturating_add(is_typed.into());
        self.set_title(url, title);
        self.keep_latest();
    }

    pub fn set_title(&mut self, url: &Url, title: &str) {
        if let Some(seen) = self.all.get_mut(url.as_str()).filter(|s| s.title != title && !title.is_empty()) {
            title.clone_into(&mut seen.title);
            seen.text = Seen::text_of(url, title);
            self.changed();
        }
    }

    /// Forgets the oldest if there are too many, and then some more, so that this
    /// does not happen at every visit.
    fn keep_latest(&mut self) {
        if self.all.len() <= MOST {
            return;
        }
        let mut times: Vec<u64> = self.all.values().map(|seen| seen.last).collect();
        times.sort_unstable();
        let mut left = times.len() - MOST + MOST / 20;
        let oldest = times[left - 1];
        // Many can be from the same time.
        self.all.retain(|_, seen| {
            let goes = left > 0 && seen.last <= oldest;
            left -= usize::from(goes);
            !goes
        });
    }

    /// All that match, the latest first.
    pub fn find(&self, words: &[String]) -> Vec<&Seen> {
        let mut found: Vec<&Seen> = self.all.values().filter(|seen| seen.matches(words)).collect();
        found.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.url.cmp(&b.url)));
        found
    }

    /// The likeliest ones for what someone starts to type.
    pub fn suggest(&self, words: &[String], most: usize) -> Vec<&Seen> {
        let now = now();
        let score = |seen: &Seen| {
            let starts = words.first().is_some_and(|word| seen.text.starts_with(word));
            seen.worth(now) * if starts { 4.0 } else { 1.0 }
        };
        let mut found: Vec<(f32, &Seen)> =
            self.all.values().filter(|seen| seen.matches(words)).map(|seen| (score(seen), seen)).collect();
        let order = |a: &(f32, &Seen), b: &(f32, &Seen)| {
            b.0.total_cmp(&a.0).then_with(|| a.1.url.as_str().len().cmp(&b.1.url.as_str().len()))
        };
        if found.len() > most && most > 0 {
            found.select_nth_unstable_by(most - 1, order);
            found.truncate(most);
        }
        found.sort_by(order);
        found.into_iter().map(|(_, seen)| seen).collect()
    }

    /// The site that a text is the start of, as the user knows it, and where
    /// that is.
    pub fn complete(&self, text: &str) -> Option<(String, Url)> {
        let start = text.to_lowercase();
        if start.is_empty() || start.contains(['/', ' ']) {
            return None;
        }
        let sites = self.sites(|seen| seen.text.starts_with(&start));
        let order = |a: &(String, Site), b: &(String, Site)| {
            a.1.worth.total_cmp(&b.1.worth).then_with(|| b.0.cmp(&a.0))
        };
        let (name, site) = sites.into_iter().max_by(order)?;
        // Once is no habit yet.
        (site.worth > 0.6).then_some((name, site.url))
    }

    pub fn remove(&mut self, address: &str) {
        if self.all.remove(address).is_some() {
            self.changed();
        }
    }

    /// Forgets what was last seen since a time.
    pub fn clear_since(&mut self, time: u64) {
        self.changed();
        self.all.retain(|_, seen| seen.last < time);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn to_text(&self) -> String {
        let one = |seen: &Seen| json!([seen.url.as_str(), seen.title, seen.last, seen.count, seen.typed]);
        let mut all: Vec<&Seen> = self.all.values().collect();
        all.sort_by_key(|seen| seen.last);
        json!({ "version": 1, "pages": all.into_iter().map(one).collect::<Vec<_>>() }).to_string()
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let one = |value: &Value| {
            let url = Url::parse(value[0].as_str()?).ok()?;
            let title = value[1].as_str().unwrap_or("").to_owned();
            let count = |at: usize| value[at].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
            let text = Seen::text_of(&url, &title);
            Some((
                url.to_string(),
                Seen { url, title, last: value[2].as_u64()?, count: count(3), typed: count(4), text },
            ))
        };
        let all = value.get("pages")?.as_array()?.iter().filter_map(one).collect();
        Some(Self { all, ..Self::default() })
    }
}

/// Marks where words are in a text, as HTML.
pub fn marked(text: &str, words: &[String]) -> String {
    let lower = text.to_lowercase();
    // Lowercase letters can have other lengths, and then places do not fit.
    if lower.len() != text.len() || words.is_empty() {
        return escape(text);
    }
    let mut is_marked = vec![false; text.len()];
    // One letter is nearly everywhere.
    for word in words.iter().filter(|word| word.chars().count() > 1) {
        for (at, _) in lower.match_indices(word.as_str()) {
            is_marked[at..at + word.len()].fill(true);
        }
    }
    let (mut html, mut from) = (String::new(), 0);
    while from < text.len() {
        let same = is_marked[from..].iter().take_while(|m| **m == is_marked[from]).count();
        let part = text.get(from..from + same).map(escape).unwrap_or_default();
        html += &if is_marked[from] { format!("<b>{part}</b>") } else { part };
        from += same;
    }
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(address: &str) -> Url {
        Url::parse(address).unwrap()
    }

    fn history() -> History {
        let mut history = History::default();
        for _ in 0..3 {
            history.visit(&url("https://www.example.org/news/today"), "Today’s news", false);
        }
        history.visit(&url("https://example.net/"), "Another <example>", true);
        history.visit(&url("https://spook.example.com/a"), "News of ghosts", false);
        history.visit(&url("about:blank"), "", true);
        history
    }

    #[test]
    fn suggestions_start_with_the_likeliest() {
        let history = history();
        let suggest = |text: &str| -> Vec<String> {
            history.suggest(&words(text), 2).into_iter().map(|seen| short(&seen.url).to_owned()).collect()
        };
        assert_eq!(history.len(), 3);
        assert_eq!(suggest("news"), ["example.org/news/today", "spook.example.com/a"]);
        assert_eq!(suggest("GHOSTS spook"), ["spook.example.com/a"]);
        assert_eq!(suggest("ghosts today"), [""; 0]);
        // Addresses that start like this come before titles that have it.
        assert_eq!(suggest("spook"), ["spook.example.com/a"]);
    }

    #[test]
    fn sites_are_completed_after_a_few_visits() {
        let history = history();
        let complete = |text: &str| history.complete(text).map(|(name, url)| (name, url.to_string()));
        let site = ("example.net".to_owned(), "https://example.net/".to_owned());
        assert_eq!(complete("example.n"), Some(site));
        let site = ("example.org".to_owned(), "https://www.example.org/".to_owned());
        assert_eq!(complete("Example.o"), Some(site));
        assert_eq!((complete("news"), complete("")), (None, None));
        let top: Vec<String> = history.top_sites(2).iter().map(ToString::to_string).collect();
        assert_eq!(top, ["https://example.net/", "https://www.example.org/"]);
    }

    #[test]
    fn histories_survive_and_can_be_cleared() {
        let mut history = history();
        let mut back = History::from_text(&history.to_text()).unwrap();
        assert_eq!(back.all, history.all);
        assert!(history.is_changed && !back.is_changed);
        back.remove("https://example.net/");
        assert_eq!((back.len(), back.is_changed), (2, true));
        history.clear_since(0);
        assert_eq!(history.len(), 0);
        assert!(History::from_text("{}").is_none());
    }

    #[test]
    fn words_are_marked_without_letting_html_in() {
        let mark = |text: &str, looked: &str| marked(text, &words(looked));
        assert_eq!(mark("Another <example>", "amp other"), "An<b>other</b> &lt;ex<b>amp</b>le&gt;");
        assert_eq!(mark("ab", ""), "ab");
        assert_eq!(mark("İb", "b"), "İb");
    }
}
