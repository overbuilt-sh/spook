//! Reads `data/cldr.bin`, which `examples/cldr.rs` makes and describes.
//!
//! Nothing is read before it is needed. Whatever was read stays, for each
//! thread, since pages that format one date or number tend to format more.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;

static FILE: &[u8] = include_bytes!("../../data/cldr.bin");

/// Marks an entry that the fallback has and this section does not.
const ABSENT: &str = "\0";

/// What to call the locale that all others inherit from.
pub const ROOT: &str = "und";

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

#[derive(Default)]
struct Cache {
    names: HashMap<String, Rc<Names>>,
    /// Entries by section and locale. All locales of a language are read at once.
    layers: HashMap<(String, String), Rc<Layer>>,
    languages: Vec<String>,
    sections: HashMap<(String, String), Rc<Section>>,
}

/// The names of a section's entries, in order.
#[derive(Debug, Default)]
struct Names {
    text: String,
    ranges: Vec<Range<usize>>,
}

impl Names {
    fn at(&self, index: usize) -> &str {
        &self.text[self.ranges[index].clone()]
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.ranges.binary_search_by(|r| self.text[r.clone()].cmp(name)).ok()
    }
}

/// What one locale has that its parent does not.
#[derive(Debug, Default)]
struct Layer {
    text: Rc<Vec<u8>>,
    /// Numbers of names, and where the values are.
    entries: Vec<(usize, Range<usize>)>,
}

impl Layer {
    fn get(&self, name: usize) -> Option<&str> {
        let index = self.entries.binary_search_by_key(&name, |(name, _)| *name).ok()?;
        std::str::from_utf8(&self.text[self.entries[index].1.clone()]).ok()
    }
}

/// One kind of information about one locale.
#[derive(Debug)]
pub struct Section {
    names: Rc<Names>,
    /// The locale's own entries, then those of its parents.
    layers: Vec<Rc<Layer>>,
    fallback: Option<Rc<Section>>,
}

impl Section {
    /// Finds a section for a locale from [`super::locale::data_locale`].
    pub fn open(section: &str, locale: &str) -> Rc<Self> {
        let key = (section.to_owned(), locale.to_owned());
        if let Some(found) = CACHE.with_borrow(|cache| cache.sections.get(&key).cloned()) {
            return found;
        }
        let fallback = match section {
            "calendar-gregory" => None,
            "calendar-generic" => Some("calendar-gregory"),
            _ => section.starts_with("calendar-").then_some("calendar-generic"),
        };
        let fallback = fallback.map(|section| Self::open(section, locale));
        // The parents of locales are in a section themselves, which has no locales.
        let mut chain = vec![locale.to_owned()];
        while let Some(parent) = chain.last().filter(|l| *l != ROOT).map(|l| parent(l)) {
            chain.push(parent);
        }
        let layers = chain.iter().filter_map(|locale| layer(section, locale)).collect();
        let opened = Rc::new(Self { names: names(section), layers, fallback });
        CACHE.with_borrow_mut(|cache| cache.sections.insert(key, Rc::clone(&opened)));
        opened
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        match self.names.find(name).and_then(|index| self.layers.iter().find_map(|l| l.get(index))) {
            Some(ABSENT) => None,
            Some(text) => Some(text),
            None => self.fallback.as_ref()?.get(name),
        }
    }

    /// The text of an entry that every locale has.
    pub fn text(&self, name: &str) -> &str {
        self.get(name).unwrap_or_default()
    }

    /// All entries whose names start with `prefix`, without it.
    pub fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        let start = self.names.ranges.partition_point(|r| &self.names.text[r.clone()] < prefix);
        (start..self.names.ranges.len())
            .map(|index| self.names.at(index))
            .map_while(move |name| name.strip_prefix(prefix).map(|rest| (name, rest)))
            .filter_map(|(name, rest)| Some((rest, self.get(name)?)))
    }

    /// The same, with those of the section that this one falls back to.
    pub fn all<'a>(&'a self, prefix: &'a str) -> BTreeMap<&'a str, &'a str> {
        let mut all = self.fallback.as_ref().map(|section| section.all(prefix)).unwrap_or_default();
        let start = self.names.ranges.partition_point(|r| &self.names.text[r.clone()] < prefix);
        let names = (start..self.names.ranges.len()).map(|index| self.names.at(index));
        for (name, rest) in names.map_while(|name| Some((name, name.strip_prefix(prefix)?))) {
            match self.get(name) {
                Some(text) => all.insert(rest, text),
                None => all.remove(rest),
            };
        }
        all
    }
}

/// Information that does not depend on a locale.
pub fn supplement() -> Rc<Section> {
    Section::open("supplement", ROOT)
}

fn parent(locale: &str) -> String {
    supplement().get(&format!("parent/{locale}")).unwrap_or(ROOT).to_owned()
}

/// Finds and unpacks a table.
fn table(name: &str) -> Option<Vec<u8>> {
    let (size, rest) = FILE.split_first_chunk::<4>()?;
    let (index, tables) = rest.split_at_checked(u32::from_le_bytes(*size) as usize)?;
    let line = std::str::from_utf8(index).ok()?.lines().find_map(|line| {
        let (offset, size) = line.strip_prefix(name)?.strip_prefix(' ')?.split_once(' ')?;
        Some((offset.parse::<usize>().ok()?, size.parse::<usize>().ok()?))
    });
    let (offset, size) = line?;
    let mut out = Vec::new();
    brotli_decompressor::BrotliDecompress(&mut tables.get(offset..offset + size)?, &mut out).ok()?;
    Some(out)
}

fn names(section: &str) -> Rc<Names> {
    if let Some(found) = CACHE.with_borrow(|cache| cache.names.get(section).cloned()) {
        return found;
    }
    let text = table(section).and_then(|t| String::from_utf8(t).ok()).unwrap_or_default();
    let mut start = 0;
    let ranges = text
        .split('\n')
        .map(|name| {
            let range = start..start + name.len();
            start = range.end + 1;
            range
        })
        .collect();
    let names = Rc::new(Names { ranges, text });
    CACHE.with_borrow_mut(|cache| cache.names.insert(section.to_owned(), Rc::clone(&names)));
    names
}

fn layer(section: &str, locale: &str) -> Option<Rc<Layer>> {
    let language = locale.split('-').next().unwrap_or(locale);
    let name = format!("{section}/{language}");
    if !CACHE.with_borrow(|cache| cache.languages.contains(&name)) {
        let layers = table(&name).map(read_layers).unwrap_or_default();
        CACHE.with_borrow_mut(|cache| {
            let keyed = layers.into_iter().map(|(locale, layer)| ((section.to_owned(), locale), layer));
            cache.layers.extend(keyed);
            cache.languages.push(name);
        });
    }
    CACHE.with_borrow(|cache| cache.layers.get(&(section.to_owned(), locale.to_owned())).cloned())
}

fn read_layers(table: Vec<u8>) -> Vec<(String, Rc<Layer>)> {
    let table = Rc::new(table);
    let mut layers = Vec::new();
    let mut at = 0;
    while at < table.len() {
        let locale = read_range(&table, &mut at);
        let locale = String::from_utf8_lossy(&table[locale]).into_owned();
        let data = read_range(&table, &mut at);
        let mut entries = Vec::new();
        let (mut at, mut next) = (data.start, 0);
        while at < data.end {
            let name = next + read_number(&table, &mut at);
            entries.push((name, read_range(&table, &mut at)));
            next = name + 1;
        }
        layers.push((locale, Rc::new(Layer { text: Rc::clone(&table), entries })));
    }
    layers
}

/// A length and that many bytes.
fn read_range(data: &[u8], at: &mut usize) -> Range<usize> {
    let length = read_number(data, at);
    let range = *at..*at + length;
    *at = range.end;
    range
}

/// Seven bits per byte, the lowest first. The last byte is below 128.
fn read_number(data: &[u8], at: &mut usize) -> usize {
    let mut number = 0;
    for shift in (0..).step_by(7) {
        let byte = data[*at];
        *at += 1;
        number |= usize::from(byte & 0x7F) << shift;
        if byte < 0x80 {
            break;
        }
    }
    number
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_inherit_from_their_parents() {
        let decimal = |locale: &str| Section::open("numbers", locale).text("latn/decimal").to_owned();
        assert_eq!(decimal("de"), ",");
        assert_eq!(decimal("de-CH"), ".");
        assert_eq!(decimal("en-GB"), ".");
        assert_eq!(parent("en-GB"), "en-001");
        assert_eq!(parent("zh-Hant"), ROOT);
    }

    #[test]
    fn calendars_fall_back() {
        let islamic = Section::open("calendar-islamic", "en");
        assert_eq!(islamic.text("months/format/wide/9"), "Ramadan");
        assert_eq!(islamic.text("days/format/wide/mon"), "Monday");
        assert_eq!(islamic.text("available/Hms"), "HH:mm:ss");
        let days = islamic.with_prefix("days/format/wide/");
        assert_eq!(days.count(), 7);
    }
}
