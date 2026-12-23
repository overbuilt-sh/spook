//! `NumberFormat`: numbers with their currencies, units and signs.
//!
//! A pattern such as `¤#,##0.00;(¤#,##0.00)` has the text around positive and
//! negative numbers. What is around a number is in two layers. The inner one
//! has the sign, a symbol and what stands for the zeros of a compact number;
//! the outer one has the names of units. A range of numbers shows a layer once
//! if it is the same for both.

use std::rc::Rc;

use icu_properties::{CodePointMapData, props::GeneralCategory};

use super::data::{self, Section};
use super::decimal::{Decimal, DigitOptions, Number, Rounded};
use super::plural::Plurals;
use super::{Choice, choices};

choices! {
    Style { Decimal = "decimal", Percent = "percent", Currency = "currency", Unit = "unit" }
    CurrencyDisplay { Code = "code", Symbol = "symbol", NarrowSymbol = "narrowSymbol", Name = "name" }
    CurrencySign { Standard = "standard", Accounting = "accounting" }
    Width { Short = "short", Narrow = "narrow", Long = "long" }
    Notation {
        Standard = "standard", Scientific = "scientific", Engineering = "engineering", Compact = "compact",
    }
    CompactDisplay { Short = "short", Long = "long" }
    SignDisplay {
        Auto = "auto", Never = "never", Always = "always", ExceptZero = "exceptZero", Negative = "negative",
    }
    /// When to separate thousands. The last is for `false`.
    Grouping { Min2 = "min2", Auto = "auto", Always = "always", Never = "" }
}

/// A piece of formatted text and what `formatToParts` calls it.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub kind: &'static str,
    pub text: String,
}

impl Part {
    pub fn new(kind: &'static str, text: impl Into<String>) -> Self {
        Self { kind, text: text.into() }
    }
}

/// Joins the text of parts.
pub fn text_of<'a>(parts: impl IntoIterator<Item = &'a Part>) -> String {
    parts.into_iter().map(|part| part.text.as_str()).collect()
}

/// Whether a part belongs to one end of a range or to both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Shared,
    Start,
    End,
}

/// The symbols and patterns of a numbering system in a locale.
#[derive(Debug)]
pub struct Symbols {
    pub section: Rc<Section>,
    system: String,
    digits: Vec<char>,
    /// Where to look first for symbols that are not letters.
    signs: Option<(Rc<Section>, String)>,
}

impl Symbols {
    pub fn new(locale: &str, system: &str) -> Self {
        let supplement = data::supplement();
        let digits = supplement.get(&format!("digits/{system}")).unwrap_or("0123456789").chars();
        let section = Section::open("numbers", locale);
        // Locales have the symbols of the systems they use. Others look like
        // "latn", except that Arabic digits have their own signs everywhere.
        let known = section.get(&format!("{system}/decimal")).is_some();
        let arabic = match system {
            "arab" => Some("ar"),
            "arabext" => Some("ur-IN"),
            _ => None,
        };
        let signs =
            arabic.filter(|_| !known).map(|locale| (Section::open("numbers", locale), system.to_owned()));
        let system = if known { system } else { "latn" }.to_owned();
        Self { digits: digits.collect(), system, section, signs }
    }

    pub fn find(&self, name: &str) -> Option<&str> {
        if let Some((section, system)) = &self.signs
            && matches!(name, "decimal" | "group" | "minusSign" | "plusSign" | "percentSign" | "exponential")
        {
            return section.get(&format!("{system}/{name}"));
        }
        self.section.get(&format!("{}/{name}", self.system))
    }

    pub fn get(&self, name: &str) -> &str {
        self.find(name).unwrap_or_default()
    }

    /// Replaces ASCII digits.
    pub fn localize(&self, text: &str) -> String {
        let localize =
            |c: char| c.to_digit(10).and_then(|d| self.digits.get(d as usize)).copied().unwrap_or(c);
        text.chars().map(localize).collect()
    }
}

#[derive(Debug)]
pub struct NumberFormat {
    pub locale: String,
    pub data: String,
    pub numbering_system: String,
    pub style: Style,
    /// The code of the currency if that is the style. The same goes for the unit.
    pub currency: Option<String>,
    pub currency_display: CurrencyDisplay,
    pub currency_sign: CurrencySign,
    pub unit: Option<String>,
    pub unit_display: Width,
    pub digits: DigitOptions,
    pub notation: Notation,
    pub compact_display: CompactDisplay,
    pub grouping: Grouping,
    pub sign_display: SignDisplay,
    pub symbols: Symbols,
    pub plurals: Plurals,
}

/// What stands before and after a number.
#[derive(Clone, Debug, Default, PartialEq)]
struct Around {
    before: Vec<Part>,
    after: Vec<Part>,
    /// Nothing else is needed.
    replaces_number: bool,
}

impl Around {
    fn len(&self) -> usize {
        self.before.iter().chain(&self.after).map(|part| part.text.chars().count()).sum()
    }
}

#[derive(Debug)]
struct Formatted {
    outer: Around,
    inner: Around,
    number: Vec<Part>,
    /// The plural category of the number.
    category: &'static str,
}

impl Formatted {
    fn parts(self) -> Vec<Part> {
        let Self { outer, inner, number, .. } = self;
        if outer.replaces_number {
            return outer.before;
        }
        let parts = [outer.before, inner.before, number, inner.after, outer.after];
        join_literals(parts.into_iter().flatten().map(|part| (part, ())))
            .into_iter()
            .map(|(part, ())| part)
            .collect()
    }
}

/// Makes one part of literal text that is next to each other.
fn join_literals<S: PartialEq>(parts: impl IntoIterator<Item = (Part, S)>) -> Vec<(Part, S)> {
    let mut out: Vec<(Part, S)> = Vec::new();
    for (part, source) in parts {
        match out.last_mut() {
            Some((last, s)) if last.kind == "literal" && part.kind == "literal" && *s == source => {
                last.text.push_str(&part.text);
            }
            _ => out.push((part, source)),
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sign {
    None,
    Minus,
    Plus,
}

/// The number of digits after the point that a currency has.
pub fn currency_digits(currency: &str) -> usize {
    let supplement = data::supplement();
    supplement.get(&format!("currency-digits/{currency}")).and_then(|d| d.parse().ok()).unwrap_or(2)
}

impl NumberFormat {
    /// The format of plain numbers.
    pub fn new(locale: String, data: String, numbering_system: &str, digits: DigitOptions) -> Self {
        Self {
            symbols: Symbols::new(&data, numbering_system),
            plurals: Plurals::new(&data, false),
            locale,
            data,
            numbering_system: numbering_system.to_owned(),
            style: Style::Decimal,
            currency: None,
            currency_display: CurrencyDisplay::Symbol,
            currency_sign: CurrencySign::Standard,
            unit: None,
            unit_display: Width::Short,
            digits,
            notation: Notation::Standard,
            compact_display: CompactDisplay::Short,
            grouping: Grouping::Auto,
            sign_display: SignDisplay::Auto,
        }
    }

    /// Divides by a power of ten as the notation wants, and rounds.
    pub fn round(&self, number: &Decimal) -> (Rounded, i64) {
        let exponent = self.exponent(number);
        (number.clone().shifted(-exponent).format(&self.digits), exponent)
    }

    /// The plural category of a number as this format writes it.
    pub fn category(&self, value: &Number) -> &'static str {
        self.partition(value, false).category
    }

    pub fn format(&self, value: &Number) -> Vec<Part> {
        self.partition(value, false).parts()
    }

    /// `PartitionNumberPattern`
    fn partition(&self, value: &Number, is_approximate: bool) -> Formatted {
        let mut exponent = 0;
        let mut rounded = None;
        let (negative, is_zero) = match value {
            Number::NaN => (false, true),
            Number::Infinity { negative } => (*negative, false),
            Number::Finite(number) => {
                let mut number = number.clone();
                if self.style == Style::Percent {
                    number = number.shifted(2);
                }
                let result;
                (result, exponent) = self.round(&number);
                let number = &result.number;
                let sign = (number.negative, number.is_zero());
                rounded = Some(result);
                sign
            }
        };
        let sign = match self.sign_display {
            SignDisplay::Never => Sign::None,
            SignDisplay::ExceptZero | SignDisplay::Negative if is_zero => Sign::None,
            _ if negative => Sign::Minus,
            SignDisplay::Always | SignDisplay::ExceptZero => Sign::Plus,
            _ => Sign::None,
        };
        let is_compact = self.notation == Notation::Compact;
        let plural = |rounded: &Rounded| self.plurals.category(&rounded.text(), 0);
        let category = rounded.as_ref().map_or("other", plural);
        let compact = rounded
            .as_ref()
            .filter(|_| is_compact && exponent > 0)
            .and_then(|rounded| self.compact_pattern(rounded, exponent, category));
        let rounded_text = rounded.as_ref().filter(|_| is_compact && exponent > 0).map(Rounded::text);
        let base = self.base_pattern(rounded.is_some());
        let pattern = compact.as_deref().unwrap_or(base);
        let has_number = split_pattern(positive(pattern)).1;
        let number = match (value, rounded) {
            (Number::NaN, _) => vec![Part::new("nan", self.symbols.get("nan"))],
            // Such as "mille" for a thousand.
            (_, Some(_)) if !has_number => Vec::new(),
            (_, Some(rounded)) => self.digit_parts(&rounded, base, exponent),
            (_, None) => vec![Part::new("infinity", self.symbols.get("infinity"))],
        };
        let inner = self.around(pattern, compact.is_some(), sign, is_approximate);
        // Names see all of a compact number, as in "1M euros".
        let category = rounded_text.map_or(category, |text| self.plurals.category(&text, exponent));
        Formatted { outer: self.names(category), inner, number, category }
    }

    /// `ComputeExponent`
    fn exponent(&self, number: &Decimal) -> i64 {
        if number.is_zero() || self.notation == Notation::Standard {
            return 0;
        }
        let magnitude = number.magnitude();
        let exponent = self.exponent_for(magnitude);
        let rounded = number.clone().shifted(-exponent).format(&self.digits).number;
        if rounded.is_zero() || rounded.magnitude() == magnitude - exponent {
            return exponent;
        }
        self.exponent_for(magnitude + 1)
    }

    fn exponent_for(&self, magnitude: i64) -> i64 {
        match self.notation {
            Notation::Standard => 0,
            Notation::Scientific => magnitude,
            Notation::Engineering => magnitude.div_euclid(3) * 3,
            Notation::Compact => {
                let magnitude = magnitude.min(14);
                let pattern = if magnitude < 3 { None } else { self.compact_entry(magnitude, &["other"]) };
                let zeros = pattern.map_or(0, |pattern| unquoted(pattern).filter(|c| *c == '0').count());
                // A single zero without anything else means that the number is written in full.
                if zeros == 0 || pattern == Some("0") { 0 } else { magnitude - zeros as i64 + 1 }
            }
        }
    }

    /// The pattern for a power of ten and the first of some plural categories.
    fn compact_entry(&self, magnitude: i64, categories: &[&str]) -> Option<&str> {
        let has_symbol = self.style == Style::Currency && self.currency_display != CurrencyDisplay::Name;
        let display = self.compact_display.name();
        let display = format!("compact-{display}");
        let kinds = match (has_symbol, has_symbol && self.is_symbol_first() && self.has_letters()) {
            (true, true) => ["compact-currency-letters", "compact-currency"],
            (true, false) => ["compact-currency", "compact-short"],
            (false, _) => [display.as_str(), "compact-short"],
        };
        kinds.iter().find_map(|kind| {
            let key = |category: &str| format!("{kind}/1{:0>1$}/{category}", "", magnitude as usize);
            let find = |category: &&str| self.symbols.find(&key(category));
            let latin = |category: &&str| self.symbols.section.get(&format!("latn/{}", key(category)));
            categories.iter().find_map(find).or_else(|| categories.iter().find_map(latin))
        })
    }

    fn compact_pattern(&self, rounded: &Rounded, exponent: i64, category: &str) -> Option<String> {
        let magnitude = (rounded.number.magnitude().max(0) + exponent).min(14);
        let text = rounded.text();
        let exact = if text == "1" { "1" } else { category };
        self.compact_entry(magnitude, &[exact, category, "other"]).map(str::to_owned)
    }

    /// The pattern of an ordinary number in this style.
    fn base_pattern(&self, has_digits: bool) -> &str {
        match self.style {
            _ if self.is_percent_unit() => self.symbols.get("percent-pattern"),
            Style::Percent => self.symbols.get("percent-pattern"),
            Style::Currency if self.currency_display != CurrencyDisplay::Name => {
                let kind =
                    if self.currency_sign == CurrencySign::Accounting { "accounting" } else { "currency" };
                let letters = if has_digits && self.has_letters() { "-letters" } else { "" };
                let pattern = self.symbols.find(&format!("{kind}-pattern{letters}"));
                pattern.unwrap_or_else(|| self.symbols.get(&format!("{kind}-pattern")))
            }
            _ => self.symbols.get("decimal-pattern"),
        }
    }

    /// Whether a currency's symbol is before the number.
    fn is_symbol_first(&self) -> bool {
        let pattern = self.symbols.get("currency-pattern");
        pattern.find('¤') < pattern.find('0')
    }

    /// Whether the side of the currency's symbol next to the number is not a
    /// symbol, so that there should be a space.
    fn has_letters(&self) -> bool {
        let symbol = self.currency_symbol();
        let next = if self.is_symbol_first() { symbol.chars().next_back() } else { symbol.chars().next() };
        let is_symbol = |c: char| {
            let category = CodePointMapData::<GeneralCategory>::new().get(c);
            matches!(
                category,
                GeneralCategory::CurrencySymbol
                    | GeneralCategory::MathSymbol
                    | GeneralCategory::ModifierSymbol
                    | GeneralCategory::OtherSymbol
                    | GeneralCategory::SpaceSeparator
            )
        };
        next.is_some_and(|c| !is_symbol(c))
    }

    /// Percent as a unit is a sign like that of the style, unless it is spelled out.
    fn is_percent_unit(&self) -> bool {
        self.unit.as_deref() == Some("percent")
            && self.unit_display != Width::Long
            && self.notation != Notation::Compact
    }

    fn currency_symbol(&self) -> String {
        let Some(code) = &self.currency else { return String::new() };
        let section = Section::open("currencies", &self.data);
        let find = |kind: &str| section.get(&format!("{code}/{kind}")).map(str::to_owned);
        let symbol = match self.currency_display {
            CurrencyDisplay::NarrowSymbol => find("narrow").or_else(|| find("symbol")),
            CurrencyDisplay::Symbol => find("symbol"),
            CurrencyDisplay::Code | CurrencyDisplay::Name => None,
        };
        symbol.unwrap_or_else(|| code.clone())
    }

    /// Digits with separators, and the exponent.
    fn digit_parts(&self, rounded: &Rounded, pattern: &str, exponent: i64) -> Vec<Part> {
        let is_currency = self.style == Style::Currency;
        let symbol = |name: &str, currency_name: &str| {
            let special = if is_currency { self.symbols.find(currency_name) } else { None };
            special.unwrap_or_else(|| self.symbols.get(name)).to_owned()
        };
        let mut parts = Vec::new();
        let integer = &rounded.integer;
        let (primary, secondary) = group_sizes(pattern);
        let min_digits = match self.grouping {
            Grouping::Never => None,
            Grouping::Always => Some(1),
            Grouping::Auto | Grouping::Min2 => {
                let usual = self.symbols.section.text("grouping").parse().unwrap_or(1);
                Some(if self.grouping == Grouping::Min2 { usual.max(2) } else { usual })
            }
        };
        let is_grouped = primary > 0 && min_digits.is_some_and(|min| integer.len() >= primary + min);
        let mut rest = integer.as_str();
        if is_grouped {
            let separator = symbol("group", "currencyGroup");
            while rest.len() > primary {
                let first = (rest.len() - primary - 1) % secondary + 1;
                let (group, others) = rest.split_at(first);
                parts.push(Part::new("integer", self.symbols.localize(group)));
                parts.push(Part::new("group", separator.clone()));
                rest = others;
            }
        }
        parts.push(Part::new("integer", self.symbols.localize(rest)));
        if !rounded.fraction.is_empty() {
            parts.push(Part::new("decimal", symbol("decimal", "currencyDecimal")));
            parts.push(Part::new("fraction", self.symbols.localize(&rounded.fraction)));
        }
        if matches!(self.notation, Notation::Scientific | Notation::Engineering) {
            parts.push(Part::new("exponentSeparator", self.symbols.get("exponential")));
            if exponent < 0 {
                parts.extend(split_spaces(self.symbols.get("minusSign"), "exponentMinusSign"));
            }
            parts.push(Part::new("exponentInteger", self.symbols.localize(&exponent.abs().to_string())));
        }
        parts
    }

    /// Fills in what a pattern has before and after its number.
    fn around(&self, pattern: &str, is_compact: bool, sign: Sign, is_approximate: bool) -> Around {
        let wants_sign = sign != Sign::None || is_approximate;
        let negative = pattern.split_once(';').map(|(_, negative)| negative);
        // A pattern without a minus sign, such as one with parentheses, has no place for others.
        let negative =
            negative.filter(|n| wants_sign && (sign == Sign::Minus || unquoted(n).any(|c| c == '-')));
        let (before, _, after) = split_pattern(negative.unwrap_or_else(|| positive(pattern)));
        let mut signs = Vec::new();
        if is_approximate {
            signs.extend(self.symbol_parts("approximatelySign"));
        }
        match sign {
            Sign::None => {}
            Sign::Minus => signs.extend(self.symbol_parts("minusSign")),
            Sign::Plus => signs.extend(self.symbol_parts("plusSign")),
        }
        let kind = if is_compact { "compact" } else { "literal" };
        let mut around = Around {
            before: self.affix(before, kind, &signs),
            after: self.affix(after, kind, &signs),
            replaces_number: false,
        };
        if negative.is_none() {
            around.before.splice(0..0, signs);
        }
        around
    }

    /// A symbol, without the marks for the direction of text that are part of some.
    fn symbol_parts(&self, name: &'static str) -> Vec<Part> {
        split_spaces(self.symbols.get(name), name)
    }

    fn affix(&self, pattern: &str, kind: &'static str, signs: &[Part]) -> Vec<Part> {
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut is_quoted = false;
        for c in pattern.chars() {
            let special = match c {
                '\'' => {
                    is_quoted = !is_quoted;
                    continue;
                }
                _ if is_quoted => None,
                '¤' => Some(vec![Part::new("currency", self.currency_symbol())]),
                '%' if self.style == Style::Unit => {
                    Some(split_spaces(self.symbols.get("percentSign"), "unit"))
                }
                '%' => Some(self.symbol_parts("percentSign")),
                '-' => Some(signs.to_vec()),
                _ => None,
            };
            match special {
                Some(special) => {
                    parts.extend(split_spaces(&std::mem::take(&mut literal), kind));
                    parts.extend(special);
                }
                None => literal.push(c),
            }
        }
        parts.extend(split_spaces(&literal, kind));
        parts
    }

    /// The names of a unit or currency.
    fn names(&self, category: &str) -> Around {
        if self.is_percent_unit() {
            return Around::default();
        }
        if let Some(unit) = &self.unit {
            return self.unit_names(unit, category);
        }
        match &self.currency {
            Some(code) if self.currency_display == CurrencyDisplay::Name => {
                let section = Section::open("currencies", &self.data);
                let name =
                    [category, "other", "name"].iter().find_map(|k| section.get(&format!("{code}/{k}")));
                let pattern = self.symbols.find(&format!("currency-unit/{category}"));
                let pattern =
                    pattern.or_else(|| self.symbols.find("currency-unit/other")).unwrap_or("{0} {1}");
                let (before, after) = pattern.split_once("{0}").unwrap_or(("", " {1}"));
                let side = |pattern: &str| {
                    let Some((before, after)) = pattern.split_once("{1}") else {
                        return split_spaces(pattern, "literal");
                    };
                    let mut parts = split_spaces(before, "literal");
                    parts.push(Part::new("currency", name.unwrap_or(code)));
                    parts.extend(split_spaces(after, "literal"));
                    parts
                };
                Around { before: side(before), after: side(after), replaces_number: false }
            }
            _ => Around::default(),
        }
    }

    fn unit_names(&self, unit: &str, category: &str) -> Around {
        let section = Section::open("units", &self.data);
        let width = self.unit_display.name();
        let find = |unit: &str, category: &str| {
            let entry = section.get(&format!("{width}/{unit}/{category}"));
            entry.or_else(|| section.get(&format!("{width}/{unit}/other"))).map(str::to_owned)
        };
        let pattern = find(unit, category).or_else(|| {
            let (numerator, denominator) = unit.split_once("-per-")?;
            let pattern = find(numerator, category)?;
            if let Some(per) = section.get(&format!("{width}/{denominator}/per")) {
                return Some(per.replace("{0}", &pattern));
            }
            let name = find(denominator, "one")?.replace("{0}", "");
            let per = section.get(&format!("{width}/per")).unwrap_or("{0}/{1}");
            Some(per.replace("{1}", trim(&name)).replace("{0}", &pattern))
        });
        let pattern = pattern.unwrap_or_else(|| format!("{{0}} {unit}"));
        let Some((before, after)) = pattern.split_once("{0}") else {
            // Some languages have a word for one of something.
            return Around {
                before: split_spaces(&pattern, "unit"),
                replaces_number: true,
                ..Around::default()
            };
        };
        Around {
            before: split_spaces(before, "unit"),
            after: split_spaces(after, "unit"),
            replaces_number: false,
        }
    }

    /// `PartitionNumberRangePattern`, for numbers that are not `NaN`.
    pub fn format_range(&self, start: &Number, end: &Number) -> Vec<(Part, Source)> {
        let (a, b) = (self.partition(start, false), self.partition(end, false));
        let is_same = (&a.outer, &a.inner, &a.number) == (&b.outer, &b.inner, &b.number);
        let with = |source: Source, parts: Vec<Part>| parts.into_iter().map(move |part| (part, source));
        if is_same {
            return with(Source::Shared, self.partition(start, true).parts()).collect();
        }
        let outer = self.names(self.plurals.range_category(a.category, b.category));
        let outer = if outer.replaces_number { self.names("other") } else { outer };
        // A sign or symbol alone is short enough to be repeated.
        let shares_inner = a.inner == b.inner && a.inner.len() > 1;
        let has_exponent = matches!(self.notation, Notation::Scientific | Notation::Engineering);
        let repeats = has_exponent || (!shares_inner && a.inner.len() + b.inner.len() > 0);
        let separator = self.range_separator(repeats);
        let mut out = Vec::new();
        out.extend(with(Source::Shared, outer.before));
        if shares_inner {
            out.extend(with(Source::Shared, a.inner.before));
            out.extend(with(Source::Start, a.number));
            out.push((separator, Source::Shared));
            out.extend(with(Source::End, b.number));
            out.extend(with(Source::Shared, a.inner.after));
        } else {
            out.extend(with(Source::Start, [a.inner.before, a.number, a.inner.after].concat()));
            out.push((separator, Source::Shared));
            out.extend(with(Source::End, [b.inner.before, b.number, b.inner.after].concat()));
        }
        out.extend(with(Source::Shared, outer.after));
        join_literals(out)
    }

    fn range_separator(&self, needs_spaces: bool) -> Part {
        let pattern = self.symbols.find("range").unwrap_or("{0}–{1}");
        let mut text = pattern.replace("{0}", "").replace("{1}", "");
        if needs_spaces {
            if !text.starts_with(char::is_whitespace) {
                text.insert(0, ' ');
            }
            if !text.ends_with(char::is_whitespace) {
                text.push(' ');
            }
        }
        Part::new("literal", text)
    }
}

fn positive(pattern: &str) -> &str {
    pattern.split_once(';').map_or(pattern, |(positive, _)| positive)
}

fn unquoted(pattern: &str) -> impl Iterator<Item = char> {
    let mut is_quoted = false;
    pattern.chars().filter(move |c| {
        is_quoted ^= *c == '\'';
        !is_quoted && *c != '\''
    })
}

/// Splits a pattern at its number. Returns whether there is one.
fn split_pattern(pattern: &str) -> (&str, bool, &str) {
    let mut is_quoted = false;
    let mut start = None;
    for (at, c) in pattern.char_indices() {
        is_quoted ^= c == '\'';
        let is_number = !is_quoted && matches!(c, '#' | '0' | ',' | '.');
        match start {
            None if is_number && c != ',' && c != '.' => start = Some(at),
            Some(start) if !is_number => return (&pattern[..start], true, &pattern[at..]),
            _ => {}
        }
    }
    match start {
        Some(start) => (&pattern[..start], true, ""),
        None => (pattern, false, ""),
    }
}

/// The digits in the last group, and in the others.
fn group_sizes(pattern: &str) -> (usize, usize) {
    let integer = positive(pattern).split('.').next().unwrap_or_default();
    let mut groups = integer.rsplit(',');
    let count = |group: &str| group.chars().filter(|c| matches!(c, '#' | '0')).count();
    let last = groups.next().map_or(0, count);
    match (groups.next(), groups.next()) {
        (None, _) => (0, 0),
        (Some(_), None) => (last, last),
        (Some(other), Some(_)) => (last, count(other)),
    }
}

/// Spaces, and marks that say in which direction to write.
fn is_blank(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}')
}

fn trim(text: &str) -> &str {
    text.trim_matches(is_blank)
}

/// Makes a part of text, with separate ones for spaces around it.
pub fn split_spaces(text: &str, kind: &'static str) -> Vec<Part> {
    let core = trim(text);
    if core.is_empty() || kind == "literal" {
        return if text.is_empty() { Vec::new() } else { vec![Part::new("literal", text)] };
    }
    let start = text.len() - text.trim_start_matches(is_blank).len();
    let parts = [("literal", &text[..start]), (kind, core), ("literal", &text[start + core.len()..])];
    parts.into_iter().filter(|(_, text)| !text.is_empty()).map(|(kind, text)| Part::new(kind, text)).collect()
}
