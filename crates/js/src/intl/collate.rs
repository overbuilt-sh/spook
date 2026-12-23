//! `Collator`: the order of text.

use std::cmp::Ordering;

use icu_collator::options::{AlternateHandling, CaseLevel, CollatorOptions, Strength};
use icu_collator::preferences::{CollationCaseFirst, CollationNumericOrdering};
use icu_collator::{CollatorBorrowed, CollatorPreferences};
use icu_locale_core::preferences::extensions::unicode::keywords::CollationType;

use super::choices;
use super::locale;
use crate::string::JsString;

choices! {
    Usage { Sort = "sort", Search = "search" }
    Sensitivity { Base = "base", Accent = "accent", Case = "case", Variant = "variant" }
    CaseFirst { Upper = "upper", Lower = "lower", False = "false" }
}

pub struct Collator {
    pub locale: String,
    pub usage: Usage,
    pub sensitivity: Sensitivity,
    pub ignore_punctuation: bool,
    /// The name of a special order, if it is not the usual one.
    pub collation: Option<String>,
    pub numeric: bool,
    pub case_first: CaseFirst,
    order: Option<CollatorBorrowed<'static>>,
}

impl std::fmt::Debug for Collator {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_struct("Collator").field("locale", &self.locale).finish_non_exhaustive()
    }
}

impl Collator {
    /// The order of `data`, a locale with data, without any options.
    pub fn new(locale: String, data: &str) -> Self {
        let mut collator = Self {
            locale,
            usage: Usage::Sort,
            sensitivity: Sensitivity::Variant,
            // Thai has no spaces, and marks that say how to read what is before them.
            ignore_punctuation: data == "th" || data.starts_with("th-"),
            collation: None,
            numeric: false,
            case_first: usual_case_first(data),
            order: None,
        };
        collator.prepare(data);
        collator
    }

    /// Applies options that changed.
    pub fn prepare(&mut self, data: &str) {
        let mut preferences =
            locale::canonicalize(data).map_or_else(CollatorPreferences::default, |l| (&l.tag).into());
        // Searching in German finds "ae" for "ä", as phone books do.
        let is_german = data == "de" || data.starts_with("de-");
        let searching = (self.usage == Usage::Search && is_german).then_some("phonebk");
        preferences.collation_type = searching.or(self.collation.as_deref()).and_then(|name| {
            let value = icu_locale_core::extensions::unicode::Value::try_from_str(name).ok()?;
            CollationType::try_from(&value).ok()
        });
        preferences.case_first = Some(match self.case_first {
            CaseFirst::Upper => CollationCaseFirst::Upper,
            CaseFirst::Lower => CollationCaseFirst::Lower,
            CaseFirst::False => CollationCaseFirst::False,
        });
        preferences.numeric_ordering =
            Some(if self.numeric { CollationNumericOrdering::True } else { CollationNumericOrdering::False });
        let mut options = CollatorOptions::default();
        let (strength, case_level) = match self.sensitivity {
            Sensitivity::Base => (Strength::Primary, CaseLevel::Off),
            Sensitivity::Accent => (Strength::Secondary, CaseLevel::Off),
            Sensitivity::Case => (Strength::Primary, CaseLevel::On),
            Sensitivity::Variant => (Strength::Tertiary, CaseLevel::Off),
        };
        options.strength = Some(strength);
        options.case_level = Some(case_level);
        options.alternate_handling = Some(if self.ignore_punctuation {
            AlternateHandling::Shifted
        } else {
            AlternateHandling::NonIgnorable
        });
        self.order = CollatorBorrowed::try_new(preferences, options).ok();
    }

    /// `CompareStrings`
    pub fn compare(&self, a: &JsString, b: &JsString) -> Ordering {
        let Some(order) = &self.order else { return a.cmp(b) };
        match (a, b) {
            (JsString::Latin1(a), JsString::Latin1(b)) => order.compare_latin1(a, b),
            _ => order.compare_utf16(&a.to_units(), &b.to_units()),
        }
    }
}

/// Which case comes first in a locale if a word is written in both.
pub fn usual_case_first(locale: &str) -> CaseFirst {
    match locale.split('-').next() {
        Some("da" | "mt") => CaseFirst::Upper,
        _ => CaseFirst::False,
    }
}
