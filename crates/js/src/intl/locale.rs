//! Language tags and how requests for a locale are met.

use std::cell::OnceCell;
use std::fmt;

use icu_locale::{Direction, LocaleCanonicalizer, LocaleDirectionality, LocaleExpander};
use icu_locale_core::extensions::{transform, unicode};
use icu_locale_core::subtags::{Language, Region};

use super::data::{self, Section};

pub const FALLBACK: &str = "en-US";

/// A canonical language tag.
#[derive(Clone, Debug, PartialEq)]
pub struct Locale {
    /// The language if it has more than three letters. No language has, but
    /// tags may. The library does not know that, so `tag` has "und" instead.
    long_language: Option<String>,
    pub tag: icu_locale_core::Locale,
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(&self.tag.to_string(), f)
    }
}

impl Locale {
    fn write(&self, text: &str, out: &mut impl fmt::Write) -> fmt::Result {
        match &self.long_language {
            Some(language) => write!(out, "{language}{}", text.strip_prefix("und").unwrap_or(text)),
            None => out.write_str(text),
        }
    }

    /// Everything before the extensions.
    pub fn base_name(&self) -> String {
        let mut name = String::new();
        // Strings take everything that is written to them.
        let _ = self.write(&self.tag.id.to_string(), &mut name);
        name
    }

    pub fn language(&self) -> String {
        self.long_language.clone().unwrap_or_else(|| self.tag.id.language.to_string())
    }

    /// Changes the language. Returns whether the text can be one.
    pub fn set_language(&mut self, language: &str) -> bool {
        if is_long_language(language) {
            self.long_language = Some(language.to_ascii_lowercase());
            self.tag.id.language = Language::UNKNOWN;
            return true;
        }
        let Ok(language) = Language::try_from_str(language) else { return false };
        self.long_language = None;
        self.tag.id.language = language;
        true
    }
}

fn is_long_language(text: &str) -> bool {
    (5..=8).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphabetic())
}

/// `CanonicalizeUnicodeLocaleId`, or `None` if the tag is not well-formed.
pub fn canonicalize(text: &str) -> Option<Locale> {
    if text.contains('_') {
        return None;
    }
    let (first, rest) = text.split_at(text.find('-').unwrap_or(text.len()));
    let long_language = is_long_language(first).then(|| first.to_ascii_lowercase());
    let text = if long_language.is_some() { format!("und{rest}") } else { text.to_owned() };
    let mut tag = icu_locale_core::Locale::try_from_str(&text).ok()?;
    LocaleCanonicalizer::new_extended().canonicalize(&mut tag);
    canonicalize_values(&mut tag);
    Some(Locale { long_language, tag })
}

/// Replaces other names of values in extensions.
fn canonicalize_values(locale: &mut icu_locale_core::Locale) {
    let keywords = &mut locale.extensions.unicode.keywords;
    let changed: Vec<_> = keywords
        .iter()
        .filter_map(|(key, value)| {
            let value = alias(key.as_str(), &value.to_string())?;
            Some((*key, unicode::Value::try_from_str(&value).ok()?))
        })
        .collect();
    for (key, value) in changed {
        keywords.set(key, value);
    }
    let fields = locale.extensions.transform.fields.to_string();
    let mut parts = fields.split('-').peekable();
    while let Some(key) = parts.next().filter(|key| key.len() == 2) {
        let mut value = Vec::new();
        while let Some(part) = parts.next_if(|part| part.len() > 2) {
            value.push(part);
        }
        if let Some(value) = alias(key, &value.join("-"))
            && let (Ok(key), Ok(value)) =
                (transform::Key::try_from_str(key), transform::Value::try_from_str(&value))
        {
            locale.extensions.transform.fields.set(key, value);
        }
    }
}

fn alias(key: &str, value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    data::supplement().get(&format!("value/{key}/{value}")).map(str::to_owned)
}

/// `CanonicalizeUValue`
pub fn canonicalize_value(key: &str, value: &str) -> String {
    let value = value.to_ascii_lowercase();
    alias(key, &value).unwrap_or(value)
}

/// Whether text has the form of a value in a Unicode extension.
pub fn is_value(text: &str) -> bool {
    text.split('-')
        .all(|part| (3..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// The value of a key in the Unicode extension. Empty if there is only the key.
pub fn keyword(locale: &Locale, key: &str) -> Option<String> {
    let key = unicode::Key::try_from_str(key).ok()?;
    locale.tag.extensions.unicode.keywords.get(&key).map(ToString::to_string)
}

pub fn remove_keyword(locale: &mut Locale, key: &str) {
    if let Ok(key) = unicode::Key::try_from_str(key) {
        locale.tag.extensions.unicode.keywords.remove(key);
    }
}

pub fn set_keyword(locale: &mut Locale, key: &str, value: &str) {
    let value = if value == "true" { "" } else { value };
    if let (Ok(key), Ok(value)) = (unicode::Key::try_from_str(key), unicode::Value::try_from_str(value)) {
        locale.tag.extensions.unicode.keywords.set(key, value);
    }
}

/// Whether we know the locale by this name.
fn is_available(tag: &str) -> bool {
    let supplement = data::supplement();
    let has = |kind: &str| supplement.get(&format!("{kind}/{tag}")).is_some();
    has("parent") || has("alias")
}

/// The name of an available locale in our tables.
pub fn data_locale(tag: &str) -> String {
    data::supplement().get(&format!("alias/{tag}")).unwrap_or(tag).to_owned()
}

/// Finds the longest available prefix of a locale.
pub fn lookup(locale: &Locale) -> Option<String> {
    let mut plain = locale.clone();
    plain.tag.extensions.unicode.clear();
    let mut prefix = plain.to_string();
    loop {
        if is_available(&prefix) {
            return Some(prefix);
        }
        let mut end = prefix.rfind('-')?;
        if end >= 2 && prefix.as_bytes()[end - 2] == b'-' {
            end -= 2;
        }
        prefix.truncate(end);
    }
}

/// The available locale that is closest to what the host asked for.
pub fn default_locale(wanted: &str) -> String {
    canonicalize(wanted).and_then(|locale| lookup(&locale)).unwrap_or_else(|| FALLBACK.to_owned())
}

/// The result of `ResolveLocale`.
#[derive(Debug)]
pub struct Resolved {
    /// What `resolvedOptions` says.
    pub locale: String,
    /// The name of the locale in our tables.
    pub data: String,
    /// The value of each key. A locale's default can be `None`.
    pub values: Vec<Option<String>>,
}

/// A key that matters to a service, and what an option says about it.
pub struct Request<'a> {
    pub key: &'static str,
    pub option: Option<String>,
    /// The values a locale supports, the default first.
    pub supported: &'a dyn Fn(&str) -> Vec<Option<String>>,
}

pub fn resolve(requested: &[Locale], default: &str, keys: &[Request]) -> Resolved {
    let found = requested.iter().find_map(|locale| Some((lookup(locale)?, Some(locale))));
    let (name, requested) = found.unwrap_or_else(|| (default.to_owned(), None));
    let data = data_locale(&name);
    let mut kept: Vec<(&str, String)> = Vec::new();
    let mut values = Vec::new();
    // A calendar that depends on who saw the moon is replaced by one that can be calculated.
    let similar = |key: &str, value: String| {
        let is_seen = key == "ca" && value == "islamic";
        if is_seen { "islamic-tbla".to_owned() } else { value }
    };
    for Request { key, option, supported } in keys {
        let supported = supported(&data);
        let has = |value: &str| supported.iter().any(|s| s.as_deref() == Some(value));
        let or_true = |value: String| if value.is_empty() { "true".to_owned() } else { value };
        let mut value = supported.first().cloned().flatten();
        let mut keep = false;
        if let Some(wanted) =
            requested.and_then(|locale| keyword(locale, key)).map(|value| similar(key, or_true(value)))
            && has(&wanted)
        {
            value = Some(wanted);
            keep = true;
        }
        if let Some(option) = option {
            let option = similar(key, or_true(canonicalize_value(key, option)));
            if value.as_deref() != Some(&option) && has(&option) {
                value = Some(option);
                keep = false;
            }
        }
        if keep {
            kept.push((key, value.clone().unwrap_or_default()));
        }
        values.push(value);
    }
    let mut locale = name;
    if !kept.is_empty()
        && let Some(mut extended) = canonicalize(&locale)
    {
        kept.iter().for_each(|(key, value)| set_keyword(&mut extended, key, value));
        locale = extended.to_string();
    }
    Resolved { locale, data, values }
}

/// Applies the Add Likely Subtags algorithm.
pub fn maximize(locale: &mut Locale) {
    if locale.long_language.is_none() {
        LocaleExpander::new_extended().maximize(&mut locale.tag.id);
    }
}

/// Applies the Remove Likely Subtags algorithm.
pub fn minimize(locale: &mut Locale) {
    if locale.long_language.is_none() {
        LocaleExpander::new_extended().minimize(&mut locale.tag.id);
    }
}

/// "rtl" or "ltr", if known.
pub fn direction(locale: &Locale) -> Option<&'static str> {
    let mut maximal = locale.clone();
    maximize(&mut maximal);
    match LocaleDirectionality::new_extended()
        .get(&maximal.tag.id)
        .filter(|_| maximal.tag.id.script.is_some())?
    {
        Direction::RightToLeft => Some("rtl"),
        Direction::LeftToRight => Some("ltr"),
        _ => None,
    }
}

/// The region of a subdivision in the "rg" or "sd" key.
fn subdivision_region(locale: &Locale, key: &str) -> Option<String> {
    let value = keyword(locale, key)?;
    let size = if value.starts_with(|c: char| c.is_ascii_digit()) { 3 } else { 2 };
    let region = Region::try_from_str(value.get(..size)?).ok()?;
    (value.len() > size && value.len() <= size + 4).then_some(())?;
    canonicalize(&format!("und-{region}"))?.tag.id.region.map(|region| region.to_string())
}

/// The regions whose customs a locale follows, the most important first.
pub fn preferred_regions(locale: &Locale) -> Vec<String> {
    let likely = || {
        let mut maximal = locale.clone();
        maximize(&mut maximal);
        maximal.tag.id.region.map(|region| region.to_string())
    };
    let region = locale.tag.id.region.map(|region| region.to_string());
    let region = region.or_else(|| subdivision_region(locale, "sd")).or_else(likely);
    let region = region.unwrap_or_else(|| "001".to_owned());
    subdivision_region(locale, "rg").into_iter().chain([region]).collect()
}

/// Finds an entry for the locale's language and region, or for its region.
fn regional(kind: &str, locale: &Locale) -> Option<String> {
    let supplement = data::supplement();
    preferred_regions(locale).iter().find_map(|region| {
        let specific = supplement.get(&format!("{kind}/{}-{region}", locale.language()));
        specific.or_else(|| supplement.get(&format!("{kind}/{region}"))).map(str::to_owned)
    })
}

/// The calendars in use where a locale is, the most common first.
pub fn calendars(locale: &Locale) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for calendar in regional("calendars", locale).unwrap_or_default().split(' ') {
        let calendar = canonicalize_value("ca", if calendar == "gregorian" { "gregory" } else { calendar });
        if CALENDARS.contains(&&*calendar) && !out.contains(&calendar) {
            out.push(calendar);
        }
    }
    if out.is_empty() {
        out.push("gregory".to_owned());
    }
    out
}

/// The letters that stand for hours in the patterns a locale's region
/// prefers, the best first.
pub fn hour_letters(locale: &Locale) -> Vec<char> {
    let letters = regional("hours", locale).or_else(|| Some(data::supplement().get("hours/001")?.to_owned()));
    let mut out = Vec::new();
    for letter in letters.unwrap_or_default().split(' ').filter_map(|item| item.chars().next()) {
        if !out.contains(&letter) {
            out.push(letter);
        }
    }
    out
}

pub fn hour_cycles(locale: &Locale) -> Vec<&'static str> {
    let cycle = |letter: &char| match letter {
        'h' => "h12",
        'K' => "h11",
        'k' => "h24",
        _ => "h23",
    };
    hour_letters(locale).iter().map(cycle).collect()
}

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// The number of a day, with 1 for Monday.
pub fn week_day_number(name: &str) -> Option<usize> {
    DAYS.iter().position(|day| *day == name).map(|index| index + 1)
}

/// The first day of the week, and the days of the weekend in ascending order.
pub fn week(locale: &Locale) -> (usize, Vec<usize>) {
    let supplement = data::supplement();
    let has_data = |region: &&String| {
        ["first-day", "weekend-start", "weekend-end"]
            .iter()
            .any(|kind| supplement.get(&format!("{kind}/{region}")).is_some())
    };
    let regions = preferred_regions(locale);
    let region = regions.iter().find(has_data).map_or("001", |region| region);
    let day = |kind: &str| {
        let day =
            supplement.get(&format!("{kind}/{region}")).or_else(|| supplement.get(&format!("{kind}/001")));
        day.and_then(week_day_number).unwrap_or(1)
    };
    let first = keyword(locale, "fw").and_then(|day| week_day_number(&day));
    let (start, end) = (day("weekend-start"), day("weekend-end"));
    let is_weekend =
        |day: &usize| if start <= end { (start..=end).contains(day) } else { *day >= start || *day <= end };
    (first.unwrap_or_else(|| day("first-day")), (1..=7).filter(is_weekend).collect())
}

/// The day that weeks start with in a locale, with 1 for Monday, and whether its
/// clocks go up to 12.
pub fn habits(locale: &str) -> (usize, bool) {
    let Some(locale) = canonicalize(locale) else { return (1, false) };
    let has_half_days = matches!(hour_letters(&locale).first(), Some('h' | 'K'));
    (week(&locale).0, has_half_days)
}

/// Those that `DateTimeFormat` supports.
pub const CALENDARS: &[&str] = &[
    "buddhist",
    "chinese",
    "coptic",
    "dangi",
    "ethioaa",
    "ethiopic",
    "gregory",
    "hebrew",
    "indian",
    "islamic-civil",
    "islamic-tbla",
    "islamic-umalqura",
    "iso8601",
    "japanese",
    "persian",
    "roc",
];

/// Ways to sort that only some languages have.
const COLLATIONS: &[(&str, &[&str])] = &[
    ("ar", &["compat"]),
    ("bn", &["trad"]),
    ("de", &["phonebk"]),
    ("es", &["trad"]),
    ("fi", &["trad"]),
    ("ja", &["unihan"]),
    ("kn", &["trad"]),
    ("ko", &["unihan"]),
    ("si", &["dict"]),
    ("sv", &["trad"]),
    ("vi", &["trad"]),
    ("zh", &["pinyin", "stroke", "unihan", "zhuyin"]),
];

/// The collations of a locale besides its usual one, in order.
pub fn collations(locale: &str) -> Vec<&'static str> {
    let language = locale.split('-').next().unwrap_or(locale);
    COLLATIONS.iter().find(|(l, _)| *l == language).map_or(Vec::new(), |(_, own)| own.to_vec())
}

pub fn all_collations() -> Vec<&'static str> {
    let mut all: Vec<&str> = COLLATIONS.iter().flat_map(|(_, own)| *own).copied().collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// The numbering systems that write numbers with ten digits.
pub fn numbering_systems() -> Vec<String> {
    let supplement = data::supplement();
    supplement.with_prefix("digits/").map(|(name, _)| name.to_owned()).collect()
}

/// All numbering systems, with the one that a locale uses first.
pub fn numbering_systems_of(locale: &str) -> Vec<Option<String>> {
    let numbers = Section::open("numbers", locale);
    let default = numbers.text("default").to_owned();
    let others: Vec<_> = numbering_systems().into_iter().filter(|name| *name != default).map(Some).collect();
    [Some(default)].into_iter().chain(others).collect()
}

/// The numbering systems in common use, the default first.
pub fn common_numbering_systems(locale: &str) -> Vec<String> {
    let numbers = Section::open("numbers", locale);
    let (default, native) = (numbers.text("default"), numbers.text("native"));
    let native = Some(native).filter(|native| !native.is_empty() && *native != default);
    [default].into_iter().chain(native).map(str::to_owned).collect()
}

thread_local! {
    static CURRENCIES: OnceCell<Vec<String>> = const { OnceCell::new() };
}

/// The currencies that have a name.
pub fn currencies() -> Vec<String> {
    CURRENCIES.with(|currencies| {
        let list = || {
            let names = Section::open("currencies", "en");
            let codes = names.with_prefix("").filter_map(|(name, _)| name.strip_suffix("/name"));
            codes.map(str::to_owned).collect()
        };
        currencies.get_or_init(list).clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_canonicalized() {
        let text = |tag: &str| canonicalize(tag).map(|locale| locale.to_string());
        assert_eq!(text("EN-us").as_deref(), Some("en-US"));
        assert_eq!(text("iw-u-ca-islamicc").as_deref(), Some("he-u-ca-islamic-civil"));
        assert_eq!(text("en-t-en-m0-names").as_deref(), Some("en-t-en-m0-prprname"));
        assert_eq!(text("en_US"), None);
        assert_eq!(text("i-klingon"), None);
    }

    #[test]
    fn requests_find_the_closest_locale() {
        let found = |tag: &str| canonicalize(tag).and_then(|locale| lookup(&locale));
        assert_eq!(found("de-ZZ-u-nu-arab").as_deref(), Some("de"));
        assert_eq!(found("zh-TW").as_deref(), Some("zh-TW"));
        assert_eq!(found("tlh"), None);
        assert_eq!(data_locale("zh-TW"), "zh-Hant");
        assert_eq!(default_locale("tlh"), "en-US");
    }

    #[test]
    fn regions_have_customs() {
        let locale = |tag: &str| canonicalize(tag).unwrap();
        assert_eq!(week(&locale("en-US")), (7, vec![6, 7]));
        assert_eq!(week(&locale("en-US-u-rg-dezzzz")).0, 1);
        assert_eq!(week(&locale("fa")), (6, vec![5]));
        assert_eq!(hour_cycles(&locale("de"))[0], "h23");
        assert_eq!(calendars(&locale("th"))[0], "buddhist");
    }

    #[test]
    fn weeks_and_clocks_are_those_of_the_region() {
        assert_eq!(habits("en-US"), (7, true));
        assert_eq!(habits("de"), (1, false));
        assert_eq!(habits("en-GB"), (1, false));
        assert_eq!(habits("ar-EG"), (6, true));
        assert_eq!(habits("?"), (1, false));
    }
}
