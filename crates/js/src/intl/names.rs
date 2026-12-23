//! `DisplayNames`: what languages, regions, scripts and other things are called.

use std::rc::Rc;

use super::data::Section;
use super::locale::Locale;
use super::{Choice, choices};

choices! {
    NameStyle { Narrow = "narrow", Short = "short", Long = "long" }
    NameType {
        Language = "language", Region = "region", Script = "script", Currency = "currency",
        Calendar = "calendar", DateTimeField = "dateTimeField",
    }
    Fallback { Code = "code", None = "none" }
    LanguageDisplay { Dialect = "dialect", Standard = "standard" }
}

/// The codes for fields, and what they are called in the data.
pub const FIELDS: [(&str, &str); 12] = [
    ("era", "era"),
    ("year", "year"),
    ("quarter", "quarter"),
    ("month", "month"),
    ("weekOfYear", "week"),
    ("weekday", "weekday"),
    ("day", "day"),
    ("dayPeriod", "dayperiod"),
    ("hour", "hour"),
    ("minute", "minute"),
    ("second", "second"),
    ("timeZoneName", "zone"),
];

#[derive(Debug)]
pub struct DisplayNames {
    pub locale: String,
    pub style: NameStyle,
    pub name_type: NameType,
    pub fallback: Fallback,
    pub language_display: LanguageDisplay,
    section: Rc<Section>,
}

impl DisplayNames {
    pub fn new(
        locale: String,
        data: &str,
        style: NameStyle,
        name_type: NameType,
        fallback: Fallback,
        language_display: LanguageDisplay,
    ) -> Self {
        let section = match name_type {
            NameType::Currency => "currencies",
            NameType::DateTimeField => "fields",
            _ => "names",
        };
        Self { locale, style, name_type, fallback, language_display, section: Section::open(section, data) }
    }

    /// The name for a code in its canonical form, apart from those of languages.
    pub fn get(&self, code: &str) -> Option<String> {
        let name = match self.name_type {
            NameType::Language => None,
            NameType::Region => self.styled("region", code),
            NameType::Script => {
                let alone = self.section.get(&format!("script-alone/{code}"));
                alone.or_else(|| self.styled("script", code))
            }
            NameType::Calendar => self.section.get(&format!("calendar/{code}")),
            NameType::Currency => {
                let get = |kind: &str| self.section.get(&format!("{code}/{kind}"));
                match self.style {
                    NameStyle::Long => get("name"),
                    NameStyle::Short => get("symbol"),
                    NameStyle::Narrow => get("narrow").or_else(|| get("symbol")),
                }
            }
            NameType::DateTimeField => {
                let (_, field) = FIELDS.iter().find(|(name, _)| *name == code)?;
                self.section.get(&format!("{field}/{}/name", self.style.name()))
            }
        };
        name.map(str::to_owned)
    }

    fn styled(&self, kind: &str, code: &str) -> Option<&str> {
        let short =
            self.section.get(&format!("{kind}-short/{code}")).filter(|_| self.style != NameStyle::Long);
        short.or_else(|| self.section.get(&format!("{kind}/{code}")))
    }

    /// The name of a language with its script, region and variants, such as
    /// "Chinese (Traditional, Taiwan)".
    pub fn language(&self, locale: &Locale) -> Option<String> {
        let id = &locale.tag.id;
        let language = id.language.to_string();
        let mut script = id.script.map(|script| script.to_string());
        let mut region = id.region.map(|region| region.to_string());
        let mut name = None;
        if self.language_display == LanguageDisplay::Dialect {
            // Some combinations have names of their own, such as "British English".
            let codes = |parts: &[&Option<String>]| -> Option<String> {
                let mut code = language.clone();
                for part in parts {
                    code = format!("{code}-{}", part.as_deref()?);
                }
                Some(code)
            };
            let get = |code: Option<String>| self.styled("language", &code?);
            if let Some(found) = get(codes(&[&script, &region])) {
                (name, script, region) = (Some(found), None, None);
            } else if let Some(found) = get(codes(&[&script])) {
                (name, script) = (Some(found), None);
            } else if let Some(found) = get(codes(&[&region])) {
                (name, region) = (Some(found), None);
            }
        }
        let name = name.or_else(|| self.styled("language", &language))?;
        let script = script.map(|code| self.styled("script", &code).map_or(code.clone(), str::to_owned));
        let region = region.map(|code| self.styled("region", &code).map_or(code.clone(), str::to_owned));
        let variants = id.variants.iter().map(|variant| {
            let code = variant.to_string();
            self.section.get(&format!("variant/{code}")).map_or(code.to_uppercase(), str::to_owned)
        });
        let details = script.into_iter().chain(region).chain(variants);
        let pattern = |name: &str| self.section.get(&format!("pattern/{name}"));
        let separator = pattern("localeSeparator").unwrap_or("{0}, {1}");
        let details = details.reduce(|all, next| separator.replace("{0}", &all).replace("{1}", &next));
        let Some(details) = details else { return Some(name.to_owned()) };
        let whole = pattern("localePattern").unwrap_or("{0} ({1})");
        // Parentheses do not go into others.
        let is_wide = whole.contains('（');
        let brackets = if is_wide { [('（', '［'), ('）', '］')] } else { [('(', '['), (')', ']')] };
        let nested = |text: &str| -> String {
            let inner = |c: char| brackets.iter().find(|(from, _)| *from == c).map_or(c, |(_, to)| *to);
            text.chars().map(inner).collect()
        };
        let (name, details) = (nested(name), nested(&details));
        Some(whole.replace("{0}", &name).replace("{1}", &details))
    }
}
