//! Answers that later ones can be compressed with:
//! <https://www.rfc-editor.org/rfc/rfc9842>
//!
//! Which ones someone has says something about where they were, just as cookies
//! do. So they are kept for each site alone, as the cache is, and those that
//! came without cookies are only for requests without them.

mod pattern;

use crate::cache::{Entry, Freshness, Key, all};
use crate::is_same_site;
use hyper::body::Bytes;
use pattern::Pattern;
use sha2::{Digest, Sha256};
use spook_policy::fields::{Item, dictionary};
use spook_policy::{Destination, Space};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;
use url::Url;

/// The largest one. Each answer that needs it has a copy while it arrives.
const MAX_SIZE: usize = 8 << 20;
/// How much is kept at all. They share their bytes with the cache as long as
/// both have them.
const LIMIT: usize = 32 << 20;
const MAX_COUNT: usize = 256;
/// By <https://www.rfc-editor.org/rfc/rfc9842#section-2.1.3>
const MAX_ID: usize = 1024;

/// What an answer is decompressed with.
#[derive(Clone, Debug)]
pub struct Dictionary {
    pub hash: [u8; 32],
    pub bytes: Bytes,
}

/// What a server says that a dictionary is for.
#[derive(Debug, PartialEq, Eq)]
struct Rule {
    /// As the server wrote it.
    text: String,
    pattern: Pattern,
    /// The names of destinations, or none if that does not matter.
    kinds: Vec<String>,
    id: String,
}

impl Rule {
    /// Reads `Use-As-Dictionary` of what came from an address:
    /// <https://www.rfc-editor.org/rfc/rfc9842#section-2.1>
    fn parse(header: &str, url: &Url) -> Option<Self> {
        let (mut text, mut kinds, mut id) = (None, Vec::new(), String::new());
        for (name, field) in dictionary(header)? {
            match (name.as_str(), field.item) {
                ("match", Item::String(value)) => text = Some(value),
                ("match-dest", Item::List(items)) => {
                    let name = |item| if let Item::String(name) = item { Some(name) } else { None };
                    kinds = items.into_iter().map(name).collect::<Option<_>>()?;
                }
                ("id", Item::String(value)) if value.len() <= MAX_ID => id = value,
                ("type", Item::Token(kind)) if kind == "raw" => {}
                ("match" | "match-dest" | "id" | "type", _) => return None,
                _ => {}
            }
        }
        let text = text?;
        Some(Self { pattern: Pattern::parse(&text, url)?, text, kinds, id })
    }
}

/// Text as it is written in a header.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

struct Known {
    key: Key,
    url: Url,
    rule: Rule,
    entry: Entry,
    hash: [u8; 32],
    /// When it was last used, counted in uses of any.
    used: u64,
}

/// One for a request, and what its server calls it, as that goes into a header.
#[derive(Clone, Debug)]
pub struct Offered {
    pub dictionary: Dictionary,
    pub id: Option<String>,
}

#[derive(Default)]
struct All {
    known: Vec<Known>,
    uses: u64,
}

#[derive(Default)]
pub struct Dictionaries(Mutex<All>);

impl Dictionaries {
    fn lock(&self) -> MutexGuard<'_, All> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps a complete answer if its server wants to use it like this.
    pub fn add(&self, key: &Key, entry: &Entry) {
        let Some(header) = all(&entry.headers, "use-as-dictionary") else { return };
        let is_usable = entry.status == 200
            && !entry.body.is_empty()
            && entry.body.len() <= MAX_SIZE
            && entry.freshness(SystemTime::now()) != Freshness::Stale;
        let is_known = |known: &Known| known.key == *key && known.entry.answered == entry.answered;
        if !is_usable || self.lock().known.iter().any(is_known) {
            return;
        }
        let Ok(url) = Url::parse(&key.url) else { return };
        let Some(rule) = Rule::parse(&header, &url) else { return };
        // This takes a while, so others may go on.
        let hash = Sha256::digest(&entry.body).into();
        let mut all = self.lock();
        let is_replaced = |known: &Known| {
            let is_near = known.key.partition == key.partition
                && known.key.with_credentials == key.with_credentials
                && known.url.origin() == url.origin();
            let is_like_this = known.rule.text == rule.text && known.rule.kinds == rule.kinds;
            is_near && (known.key.url == key.url || is_like_this)
        };
        // One from the cache may be older than what took its place.
        if all.known.iter().any(|known| is_replaced(known) && known.entry.answered > entry.answered) {
            return;
        }
        all.known.retain(|known| !is_replaced(known));
        all.uses += 1;
        let used = all.uses;
        all.known.push(Known { key: key.clone(), url, rule, entry: entry.clone(), hash, used });
        all.shrink();
    }

    /// The best one for a request, whose key says who asks:
    /// <https://www.rfc-editor.org/rfc/rfc9842#section-2.2.3>
    pub fn find(&self, key: &Key, url: &Url, kind: Destination, reach: Space) -> Option<Offered> {
        let (mut all, now) = (self.lock(), SystemTime::now());
        if all.known.is_empty() {
            return None;
        }
        all.known.retain(|known| known.entry.freshness(now) != Freshness::Stale);
        all.uses += 1;
        let uses = all.uses;
        let fits = |known: &&mut Known| {
            known.key.partition == key.partition
                && known.key.with_credentials == key.with_credentials
                && known.entry.space <= reach
                && (known.rule.kinds.is_empty() || known.rule.kinds.iter().any(|name| name == kind.name()))
                && known.url.origin() == url.origin()
                && known.rule.pattern.fits(url)
        };
        let best = all.known.iter_mut().filter(fits).max_by_key(|known| {
            (!known.rule.kinds.is_empty(), known.rule.text.len(), known.entry.answered)
        })?;
        best.used = uses;
        Some(Offered {
            dictionary: Dictionary { hash: best.hash, bytes: best.entry.body.clone() },
            id: (!best.rule.id.is_empty()).then(|| quoted(&best.rule.id)),
        })
    }

    /// Forgets some by who they were for and where they came from.
    pub fn clear(&self, is_unwanted: impl Fn(&str, &Url) -> bool) {
        self.lock().known.retain(|known| !is_unwanted(&known.key.partition, &known.url));
    }

    /// Forgets those of a site, which wants to be rid of its cookies.
    pub fn clear_site(&self, partition: &str, url: &Url) {
        self.clear(|own, other| own == partition && is_same_site(other, url));
    }
}

impl All {
    fn shrink(&mut self) {
        let mut size: usize = self.known.iter().map(|known| known.entry.size()).sum();
        while size > LIMIT || self.known.len() > MAX_COUNT {
            let oldest = self.known.iter().enumerate().min_by_key(|(_, known)| known.used);
            let Some((index, _)) = oldest else { return };
            size -= self.known.swap_remove(index).entry.size();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const SITE: &str = "https://a.org";

    fn key(path: &str) -> Key {
        Key::new(SITE.to_owned(), true, &url(path))
    }

    fn url(path: &str) -> Url {
        Url::parse(SITE).unwrap().join(path).unwrap()
    }

    /// An answer that came some seconds ago.
    fn entry(header: &str, control: &str, body: &str, ago: u64) -> Entry {
        let answered = SystemTime::now() - Duration::from_secs(ago);
        let headers = [("use-as-dictionary", header), ("cache-control", control)];
        Entry {
            url: String::new(),
            status: 200,
            status_text: String::new(),
            headers: headers.map(|(name, value)| (name.to_owned(), value.to_owned())).to_vec(),
            varied: Vec::new(),
            body: body.to_owned().into(),
            arrived: 0,
            asked: answered,
            answered,
            space: Space::Public,
        }
    }

    fn found(all: &Dictionaries, path: &str, kind: Destination) -> Option<String> {
        let offered = all.find(&key(path), &url(path), kind, Space::Public)?;
        assert_eq!(offered.dictionary.hash, <[u8; 32]>::from(Sha256::digest(&offered.dictionary.bytes)));
        Some(String::from_utf8(offered.dictionary.bytes.to_vec()).unwrap())
    }

    #[test]
    fn the_best_dictionary_is_found() {
        let all = Dictionaries::default();
        let add =
            |path: &str, header: &str, ago| all.add(&key(path), &entry(header, "max-age=99", path, ago));
        let empty = |path: &str| found(&all, path, Destination::Empty);
        add("/1", r#"match="/js/*""#, 9);
        add("/2", r#"match="/js/app*""#, 8);
        add("/3", r#"match="/js/*pp""#, 7);
        assert_eq!(empty("/js/app").as_deref(), Some("/2"));
        assert_eq!(empty("/js/").as_deref(), Some("/1"));
        assert_eq!(empty("/css/"), None);
        // Of those that are as long, the newest counts.
        add("/4", r#"match="/js/a*p""#, 6);
        add("/5", r#"match="/js/*p*""#, 7);
        assert_eq!(empty("/js/app").as_deref(), Some("/2"));
        add("/6", r#"match="/js/ap*p""#, 5);
        assert_eq!(empty("/js/app").as_deref(), Some("/6"));
        // What says what it is for comes first.
        add("/7", r#"match="/*", match-dest=("script" "x")"#, 9);
        assert_eq!(found(&all, "/js/app", Destination::Script).as_deref(), Some("/7"));
        assert_eq!(empty("/js/app").as_deref(), Some("/6"));
        // The same one again takes the place of the old one, but not the other way around.
        add("/8", r#"match="/js/ap*p""#, 1);
        add("/6", r#"match="/js/ap*p""#, 5);
        assert_eq!(empty("/js/app").as_deref(), Some("/8"));
    }

    #[test]
    fn some_answers_are_no_dictionaries() {
        let is_used = |header: &str, control: &str| {
            let all = Dictionaries::default();
            all.add(&key("/1"), &entry(header, control, "text", 10));
            found(&all, "/a", Destination::Empty).is_some()
        };
        let id = |length| format!(r#"match="/*", id="{}""#, "a".repeat(length));
        for header in [r#"match="/*""#, r#"match="/*", type=raw, match-dest=(), new=?1"#, &id(MAX_ID)] {
            assert!(is_used(header, "max-age=99"), "{header}");
        }
        for header in [
            "",
            "?0",
            "match=/a",
            r#"id="1""#,
            r#"match="{""#,
            r#"match="https://b.org/*""#,
            r#"match="/*", type=other"#,
            r#"match="/*", match-dest=("x")"#,
            r#"match="/*", match-dest=(x)"#,
            &id(MAX_ID + 1),
        ] {
            assert!(!is_used(header, "max-age=99"), "{header}");
        }
        let after = |control: &str| is_used(r#"match="/*""#, control);
        assert!(after("max-age=0, stale-while-revalidate=99") && after("max-age=99, must-revalidate"));
        assert!(!after("max-age=5") && !after("max-age=99, no-cache"));
        assert!(!after("max-age=0, stale-while-revalidate=5"));
        assert!(!after("max-age=0, stale-while-revalidate=99, must-revalidate"));
    }

    #[test]
    fn dictionaries_are_only_for_who_got_them() {
        let all = Dictionaries::default();
        all.add(&key("/1"), &entry(r#"match="/*", id="a\"b""#, "max-age=99", "text", 0));
        let find = |key: &Key, at: &str, reach| {
            all.find(key, &Url::parse(at).unwrap(), Destination::Empty, reach).map(|offered| offered.id)
        };
        let at = "https://a.org/b";
        assert_eq!(find(&key("/b"), at, Space::Public), Some(Some(r#""a\"b""#.to_owned())));
        assert_eq!(find(&Key { with_credentials: false, ..key("/b") }, at, Space::Public), None);
        assert_eq!(find(&Key { partition: "https://b.org".into(), ..key("/b") }, at, Space::Public), None);
        assert_eq!(find(&key("/b"), "https://x.a.org/b", Space::Public), None);
        all.clear_site("https://b.org", &url("/"));
        assert!(find(&key("/b"), at, Space::Public).is_some());
        all.clear_site(SITE, &Url::parse("https://x.a.org/").unwrap());
        assert!(find(&key("/b"), at, Space::Public).is_none());
    }

    #[test]
    fn only_so_much_is_kept() {
        let all = Dictionaries::default();
        let large = "a".repeat(MAX_SIZE);
        for index in 0..5 {
            let header = format!(r#"match="/{index}""#);
            all.add(&key(&format!("/from/{index}")), &entry(&header, "max-age=99", &large, 0));
            // This one is in use.
            assert!(all.find(&key("/0"), &url("/0"), Destination::Empty, Space::Public).is_some());
        }
        assert!(all.lock().known.iter().map(|known| known.entry.size()).sum::<usize>() <= LIMIT);
        assert!(all.find(&key("/4"), &url("/4"), Destination::Empty, Space::Public).is_some());
        assert!(all.find(&key("/1"), &url("/1"), Destination::Empty, Space::Public).is_none());
        all.add(&key("/x"), &entry(r#"match="/x""#, "max-age=99", &(large + "a"), 0));
        assert!(all.find(&key("/x"), &url("/x"), Destination::Empty, Space::Public).is_none());
    }
}
