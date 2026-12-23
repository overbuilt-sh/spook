//! Which form a word takes next to a number.

use fixed_decimal::{CompactDecimal, Decimal};
use icu_plurals::{PluralCategory, PluralOperands, PluralRulesWithRanges};

use super::choices;
use super::decimal::Number;
use super::locale::{self, Locale};
use super::number::NumberFormat;

choices! {
    PluralType { Cardinal = "cardinal", Ordinal = "ordinal" }
}

/// `PluralRules`
#[derive(Debug)]
pub struct PluralRules {
    pub plural_type: PluralType,
    /// How numbers are rounded before their category is found.
    pub format: NumberFormat,
    pub plurals: Plurals,
}

impl PluralRules {
    pub fn select(&self, value: &Number) -> &'static str {
        let Number::Finite(number) = value else { return "other" };
        let (rounded, exponent) = self.format.round(number);
        self.plurals.category(&rounded.text(), exponent)
    }

    pub fn select_range(&self, start: &Number, end: &Number) -> &'static str {
        self.plurals.range_category(self.select(start), self.select(end))
    }
}

#[derive(Debug)]
pub struct Plurals(PluralRulesWithRanges<icu_plurals::PluralRules>);

impl Plurals {
    /// The rules for amounts, or those for positions such as "2nd".
    pub fn new(locale: &str, is_ordinal: bool) -> Self {
        let make = |locale: Option<Locale>| {
            let mut locale = locale?;
            // The script does not matter, and the region only does in Portugal.
            let id = &mut locale.tag.id;
            id.script = None;
            id.region = id.region.filter(|region| region.as_str() == "PT");
            let preferences = locale.tag.into();
            let rules = if is_ordinal {
                PluralRulesWithRanges::try_new_ordinal(preferences)
            } else {
                PluralRulesWithRanges::try_new_cardinal(preferences)
            };
            rules.ok()
        };
        let rules = make(locale::canonicalize(locale)).or_else(|| make(locale::canonicalize("en")));
        // Rules come with the library, and those of languages it does not know are empty.
        Self(rules.expect("there are rules for English"))
    }

    /// The category of a number in ASCII digits, which are to be multiplied
    /// by a power of ten if the notation is compact.
    pub fn category(&self, text: &str, exponent: i64) -> &'static str {
        name(self.0.rules().category_for(operands(text, exponent)))
    }

    pub fn range_category(&self, start: &'static str, end: &'static str) -> &'static str {
        let category = |name| PluralCategory::get_for_cldr_string(name).unwrap_or(PluralCategory::Other);
        name(self.0.resolve_range(category(start), category(end)))
    }

    /// The categories the language has, in the usual order.
    pub fn categories(&self) -> Vec<&'static str> {
        let has = |category: &PluralCategory| self.0.rules().categories().any(|c| c == *category);
        let order = [
            PluralCategory::Zero,
            PluralCategory::One,
            PluralCategory::Two,
            PluralCategory::Few,
            PluralCategory::Many,
            PluralCategory::Other,
        ];
        order.into_iter().filter(has).map(name).collect()
    }
}

fn operands(text: &str, exponent: i64) -> PluralOperands {
    if exponent > 0
        && let Ok(number) = format!("{text}c{exponent}").parse::<CompactDecimal>()
    {
        return (&number).into();
    }
    text.parse::<Decimal>().map_or_else(|_| 0_u32.into(), |number| (&number).into())
}

fn name(category: PluralCategory) -> &'static str {
    match category {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_follow_the_language() {
        let polish = Plurals::new("pl", false);
        assert_eq!(polish.category("1", 0), "one");
        assert_eq!(polish.category("3", 0), "few");
        assert_eq!(polish.category("5", 0), "many");
        assert_eq!(polish.category("1.0", 0), "other");
        assert_eq!(Plurals::new("fr", false).category("1", 6), "many");
        assert_eq!(Plurals::new("en-US", true).category("22", 0), "two");
        assert_eq!(Plurals::new("en", false).range_category("one", "other"), "other");
        assert_eq!(Plurals::new("ar", false).categories().len(), 6);
    }
}
