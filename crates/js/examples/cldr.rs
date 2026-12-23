//! Makes `data/cldr.bin`, what `Intl` knows about languages, from the JSON
//! edition of the [Unicode CLDR](https://github.com/unicode-org/cldr-json).
//!
//! ```text
//! cargo run --release -p spook-js --example cldr -- PATH_TO_CLDR_JSON crates/js/data/cldr.bin
//! ```
//!
//! The path is an unpacked `cldr-*-json-full.zip`. Its version should be the
//! one that the `icu` crates in `Cargo.toml` follow.
//!
//! The file is a list of tables, one per section and language, compressed one
//! by one. A table has the entries of all locales of its language. Entries that
//! a locale's parent has as well are left out, and so are those that a calendar
//! shares with the one it falls back to. The names of all entries of a section
//! are in a table of their own. `src/intl/data.rs` reads all this.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

/// The units that ECMA-402 allows, and the combinations with a name of their own.
const UNITS: &[&str] = &[
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
    "kilometer-per-hour",
    "liter-per-kilometer",
    "meter-per-second",
    "mile-per-gallon",
    "mile-per-hour",
];

/// File, package and name in our tables of each calendar.
const CALENDARS: &[(&str, &str, &str)] = &[
    ("gregorian", "dates", "gregory"),
    ("generic", "dates", "generic"),
    ("buddhist", "cal-buddhist", "buddhist"),
    ("chinese", "cal-chinese", "chinese"),
    ("coptic", "cal-coptic", "coptic"),
    ("dangi", "cal-dangi", "dangi"),
    ("ethiopic", "cal-ethiopic", "ethiopic"),
    ("ethiopic-amete-alem", "cal-ethiopic", "ethioaa"),
    ("hebrew", "cal-hebrew", "hebrew"),
    ("indian", "cal-indian", "indian"),
    ("islamic", "cal-islamic", "islamic"),
    ("japanese", "cal-japanese", "japanese"),
    ("persian", "cal-persian", "persian"),
    ("roc", "cal-roc", "roc"),
];

/// Marks an entry that the fallback has and this section does not.
const ABSENT: &str = "\0";

type Entries = BTreeMap<String, String>;
/// The entries of a section by locale.
type Section = BTreeMap<String, Entries>;

/// Where a section looks for entries it does not have.
fn fallback(section: &str) -> Option<&'static str> {
    match section {
        "calendar-gregory" => None,
        "calendar-generic" => Some("calendar-gregory"),
        _ => section.starts_with("calendar-").then_some("calendar-generic"),
    }
}

struct Source(PathBuf);

impl Source {
    fn json(&self, path: &str) -> Value {
        let path = self.0.join(path);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn supplemental(&self, name: &str) -> Value {
        self.json(&format!("cldr-core/supplemental/{name}.json"))["supplemental"].take()
    }

    fn main(&self, package: &str, locale: &str, file: &str) -> Value {
        let path = format!("cldr-{package}-full/main/{locale}/{file}.json");
        if !self.0.join(&path).exists() {
            return Value::Null;
        }
        self.json(&path)["main"][locale].take()
    }
}

fn members(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// Adds every string below `value`, with the way to it as its name.
fn flatten(out: &mut Entries, name: &str, value: &Value) {
    match value {
        Value::String(text) => {
            out.insert(name.to_owned(), text.clone());
        }
        Value::Object(map) => {
            if let Some(inner) = map.get("_value") {
                return flatten(out, name, inner);
            }
            for (key, value) in map.iter().filter(|(k, _)| !k.contains("-alt-") && !k.starts_with('_')) {
                flatten(out, &format!("{name}/{key}"), value);
            }
        }
        _ => {}
    }
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let (Some(source), Some(target)) = (arguments.next(), arguments.next()) else {
        eprintln!("Usage: cldr PATH_TO_CLDR_JSON OUTPUT");
        std::process::exit(1);
    };
    let source = Source(source.into());
    let locales = Locales::read(&source);

    let mut sections: BTreeMap<String, Section> = BTreeMap::new();
    for locale in &locales.with_data {
        let mut add = |section: &str, entries: Entries| {
            sections.entry(section.to_owned()).or_default().insert(locale.clone(), entries);
        };
        add("numbers", numbers(&source, locale));
        add("currencies", currencies(&source, locale));
        add("units", units(&source, locale));
        add("lists", lists(&source, locale));
        add("fields", fields(&source, locale));
        add("zones", zones(&source, locale));
        add("names", names(&source, locale));
        for (file, package, name) in CALENDARS {
            add(&format!("calendar-{name}"), calendar(&source, locale, package, file));
        }
    }
    let supplement = BTreeMap::from([("und".to_owned(), supplement(&source, &locales))]);
    sections.insert("supplement".to_owned(), supplement);

    let mut tables: Vec<(String, Vec<u8>)> = Vec::new();
    for (section, by_locale) in &sections {
        let before = tables.iter().map(|(_, data)| data.len()).sum::<usize>();
        let fallback = fallback(section).map(|name| &sections[name]);
        write_section(&mut tables, section, by_locale, fallback, &locales);
        let after = tables.iter().map(|(_, data)| data.len()).sum::<usize>();
        println!("{section:<24} {:>8} bytes", after - before);
    }
    let bytes = pack(tables);
    println!("{} locales, {} bytes", locales.with_data.len(), bytes.len());
    std::fs::create_dir_all(Path::new(&target).parent().unwrap_or(Path::new("."))).expect("a directory");
    std::fs::write(&target, bytes).expect("the output can be written");
}

/// The index, which says where each table is, and the tables.
fn pack(mut tables: Vec<(String, Vec<u8>)>) -> Vec<u8> {
    tables.sort();
    let mut index = String::new();
    let mut offset = 0;
    for (name, data) in &tables {
        index.push_str(&format!("{name} {offset} {}\n", data.len()));
        offset += data.len();
    }
    let mut out = (index.len() as u32).to_le_bytes().to_vec();
    out.extend(index.as_bytes());
    tables.iter().for_each(|(_, data)| out.extend(data));
    out
}

fn compress(data: &[u8]) -> Vec<u8> {
    let parameters = brotli::enc::BrotliEncoderParams { quality: 11, lgwin: 22, ..Default::default() };
    let mut out = Vec::new();
    brotli::BrotliCompress(&mut &*data, &mut out, &parameters).expect("compressing in memory works");
    out
}

fn varint(out: &mut Vec<u8>, mut value: usize) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn write_section(
    tables: &mut Vec<(String, Vec<u8>)>,
    section: &str,
    by_locale: &Section,
    fallback: Option<&Section>,
    locales: &Locales,
) {
    let mut stored = Section::new();
    for locale in locales.parents_first() {
        let mut entries = by_locale.get(locale).cloned().unwrap_or_default();
        let shared = fallback.and_then(|f| f.get(locale));
        // The files have all that applies to a locale, so what only the parent has does not.
        let parent = locales.parents.get(locale).filter(|_| by_locale.contains_key(locale));
        let inherited = parent.and_then(|parent| by_locale.get(parent));
        for name in shared.into_iter().chain(inherited).flat_map(|entries| entries.keys()) {
            entries.entry(name.clone()).or_insert_with(|| ABSENT.to_owned());
        }
        // Leave out what a reader finds without it.
        entries.retain(|name, text| {
            let mut next = locales.parents.get(locale);
            while let Some(parent) = next {
                if let Some(inherited) = stored.get(parent).and_then(|e: &Entries| e.get(name)) {
                    return inherited != text;
                }
                next = locales.parents.get(parent);
            }
            shared.and_then(|entries| entries.get(name)).map_or(text != ABSENT, |shared| shared != text)
        });
        stored.insert(locale.clone(), entries);
    }

    let mut names: BTreeSet<&str> = by_locale.values().flat_map(|e| e.keys().map(String::as_str)).collect();
    names.extend(stored.values().flat_map(|e| e.keys().map(String::as_str)));
    let names: Vec<&str> = names.into_iter().collect();
    tables.push((section.to_owned(), compress(names.join("\n").as_bytes())));

    let mut by_language: BTreeMap<&str, Vec<u8>> = BTreeMap::new();
    for (locale, entries) in stored.iter().filter(|(_, entries)| !entries.is_empty()) {
        let mut data = Vec::new();
        let mut next = 0;
        for (index, name) in names.iter().enumerate() {
            let Some(text) = entries.get(*name) else { continue };
            varint(&mut data, index - next);
            varint(&mut data, text.len());
            data.extend(text.as_bytes());
            next = index + 1;
        }
        let language = locale.split('-').next().unwrap_or(locale);
        let out = by_language.entry(language).or_default();
        varint(out, locale.len());
        out.extend(locale.as_bytes());
        varint(out, data.len());
        out.extend(data);
    }
    tables.extend(by_language.into_iter().map(|(name, data)| (format!("{section}/{name}"), compress(&data))));
}

struct Locales {
    with_data: BTreeSet<String>,
    parents: BTreeMap<String, String>,
    /// Other names of locales, such as "en-US" for "en".
    aliases: BTreeMap<String, String>,
}

impl Locales {
    fn parents_first(&self) -> Vec<&String> {
        let depth = |locale: &String| {
            std::iter::successors(self.parents.get(locale), |l| self.parents.get(*l)).count()
        };
        let mut all: Vec<&String> = self.with_data.iter().collect();
        all.sort_by_key(|locale| depth(locale));
        all
    }

    /// Everything that CLDR covers at least at its basic level.
    fn read(source: &Source) -> Self {
        let levels = source.json("cldr-core/coverageLevels.json");
        let mut with_data: BTreeSet<String> = members(&levels["effectiveCoverageLevels"])
            .filter(|(_, level)| matches!(text(level), "modern" | "moderate" | "basic"))
            .map(|(locale, _)| locale.clone())
            .filter(|locale| source.0.join(format!("cldr-dates-full/main/{locale}")).exists())
            .collect();
        let explicit = source.supplemental("parentLocales");
        let explicit = &explicit["parentLocales"]["parentLocale"];
        let likely = source.supplemental("likelySubtags");
        let likely_script = |language: &str, region: Option<&str>| {
            let find = |key: &str| likely["likelySubtags"][key].as_str().and_then(|t| t.split('-').nth(1));
            let script = region.and_then(|r| find(&format!("{language}-{r}"))).or_else(|| find(language));
            script.unwrap_or_default().to_owned()
        };
        let mut parents = BTreeMap::new();
        let mut waiting: Vec<String> = with_data.iter().cloned().collect();
        while let Some(locale) = waiting.pop() {
            if locale == "und" {
                continue;
            }
            let parent = match (explicit[&locale].as_str(), locale.rsplit_once('-')) {
                (Some("root"), _) | (None, None) => "und",
                (Some(parent), _) => parent,
                // Text in another script is of no use to anyone.
                (None, Some((language, script)))
                    if script.len() == 4 && likely_script(language, None) != script =>
                {
                    "und"
                }
                (None, Some((parent, _))) => parent,
            };
            if with_data.insert(parent.to_owned()) {
                waiting.push(parent.to_owned());
            }
            let parent = parent.to_owned();
            parents.insert(locale, parent);
        }

        let mut aliases = BTreeMap::new();
        for tag in
            source.json("cldr-core/defaultContent.json")["defaultContent"].as_array().into_iter().flatten()
        {
            let tag = text(tag);
            let (parent, _) = tag.rsplit_once('-').expect("a locale with a region or script");
            if with_data.contains(parent) && !with_data.contains(tag) {
                aliases.insert(tag.to_owned(), parent.to_owned());
            }
        }
        // Scripts that go without saying: "zh-TW" is short for "zh-Hant-TW".
        let known: Vec<(String, String)> = with_data
            .iter()
            .map(|l| (l.clone(), l.clone()))
            .chain(aliases.iter().map(|(a, b)| (a.clone(), b.clone())))
            .collect();
        for (tag, target) in known {
            let parts: Vec<&str> = tag.split('-').collect();
            if let [language, script, region] = parts[..]
                && script.len() == 4
                && likely_script(language, Some(region)) == script
            {
                let short = format!("{language}-{region}");
                if !with_data.contains(&short) {
                    aliases.entry(short).or_insert(target);
                }
            }
        }
        Self { with_data, parents, aliases }
    }
}

fn numbers(source: &Source, locale: &str) -> Entries {
    let mut out = Entries::new();
    let all = source.main("numbers", locale, "numbers");
    let all = &all["numbers"];
    out.insert("default".to_owned(), text(&all["defaultNumberingSystem"]).to_owned());
    out.insert("native".to_owned(), text(&all["otherNumberingSystems"]["native"]).to_owned());
    out.insert("grouping".to_owned(), text(&all["minimumGroupingDigits"]).to_owned());
    for (key, value) in members(all) {
        let Some((kind, system)) = key.split_once("-numberSystem-") else { continue };
        let mut add = |name: &str, value: &Value| flatten(&mut out, &format!("{system}/{name}"), value);
        match kind {
            "symbols" => {
                for (name, value) in members(value) {
                    if !matches!(name.as_str(), "list" | "superscriptingExponent" | "perMille") {
                        add(name, value);
                    }
                }
            }
            "decimalFormats" => {
                add("decimal-pattern", &value["standard"]);
                add("compact-short", &value["short"]["decimalFormat"]);
                add("compact-long", &value["long"]["decimalFormat"]);
            }
            "percentFormats" => add("percent-pattern", &value["standard"]),
            "scientificFormats" => add("scientific-pattern", &value["standard"]),
            "currencyFormats" => {
                add("currency-pattern", &value["standard"]);
                add("currency-pattern-letters", &value["standard-alphaNextToNumber"]);
                add("accounting-pattern", &value["accounting"]);
                add("accounting-pattern-letters", &value["accounting-alphaNextToNumber"]);
                let short = &value["short"]["standard"];
                // Some systems have no patterns, which looks like this.
                let is_empty = system != "latn" && members(short).all(|(_, pattern)| text(pattern) == "0");
                for (name, value) in members(short).filter(|_| !is_empty) {
                    match name.strip_suffix("-alt-alphaNextToNumber") {
                        Some(name) => add(&format!("compact-currency-letters/{name}"), value),
                        None => add(&format!("compact-currency/{name}"), value),
                    }
                }
                for (name, value) in members(value) {
                    if let Some(count) = name.strip_prefix("unitPattern-count-") {
                        add(&format!("currency-unit/{count}"), value);
                    }
                }
            }
            "miscPatterns" => {
                add("range", &value["range"]);
                add("approximately", &value["approximately"]);
            }
            _ => {}
        }
    }
    out.into_iter().map(|(name, value)| (name.replace("-count-", "/"), value)).collect()
}

fn currencies(source: &Source, locale: &str) -> Entries {
    let mut out = Entries::new();
    let all = source.main("numbers", locale, "currencies");
    for (code, value) in members(&all["numbers"]["currencies"]) {
        for (name, value) in members(value) {
            let name = match name.as_str() {
                "displayName" => "name",
                "symbol" => "symbol",
                "symbol-alt-narrow" => "narrow",
                _ => match name.strip_prefix("displayName-count-") {
                    Some(count) => count,
                    None => continue,
                },
            };
            out.insert(format!("{code}/{name}"), text(value).to_owned());
        }
    }
    out
}

fn units(source: &Source, locale: &str) -> Entries {
    let mut out = Entries::new();
    let all = source.main("units", locale, "units");
    for width in ["long", "short", "narrow"] {
        let all = &all["units"][width];
        flatten(&mut out, &format!("{width}/per"), &all["per"]["compoundUnitPattern"]);
        for (key, value) in members(all) {
            let Some((_, unit)) = key.split_once('-').filter(|(_, unit)| UNITS.contains(unit)) else {
                continue;
            };
            for (name, value) in members(value) {
                let name = match name.as_str() {
                    "perUnitPattern" => "per",
                    _ => match name.strip_prefix("unitPattern-count-") {
                        Some(count) => count,
                        None => continue,
                    },
                };
                out.insert(format!("{width}/{unit}/{name}"), text(value).to_owned());
            }
        }
    }
    for kind in ["hm", "hms", "ms"] {
        let pattern = &all["units"][format!("durationUnit-type-{kind}")]["durationUnitPattern"];
        flatten(&mut out, &format!("digital/{kind}"), pattern);
    }
    out
}

fn lists(source: &Source, locale: &str) -> Entries {
    let mut out = Entries::new();
    for (key, value) in members(&source.main("misc", locale, "listPatterns")["listPatterns"]) {
        flatten(&mut out, key.trim_start_matches("listPattern-type-"), value);
    }
    out
}

fn fields(source: &Source, locale: &str) -> Entries {
    let mut out = Entries::new();
    for (key, value) in members(&source.main("dates", locale, "dateFields")["dates"]["fields"]) {
        let (field, width) = key.split_once('-').unwrap_or((key, "long"));
        let is_used = ["era", "year", "quarter", "month", "week", "weekday", "day"].contains(&field)
            || ["dayperiod", "hour", "minute", "second", "zone"].contains(&field);
        if !is_used {
            continue;
        }
        for (name, value) in members(value) {
            let name = name
                .replace("displayName", "name")
                .replace("relative-type-", "is/")
                .replace("relativeTime-type-", "");
            for (inner, value) in members(value) {
                let count = inner.trim_start_matches("relativeTimePattern-count-");
                flatten(&mut out, &format!("{field}/{width}/{name}/{count}"), value);
            }
            if value.is_string() {
                flatten(&mut out, &format!("{field}/{width}/{name}"), value);
            }
        }
    }
    out
}

fn zones(source: &Source, locale: &str) -> Entries {
    let mut out = Entries::new();
    let all = source.main("dates", locale, "timeZoneNames");
    for (key, value) in members(&all["dates"]["timeZoneNames"]) {
        match key.as_str() {
            "zone" => flatten(&mut out, "zone", value),
            "metazone" => flatten(&mut out, "metazone", value),
            _ => flatten(&mut out, &key.replace("-type-", "/"), value),
        }
    }
    out
}

fn names(source: &Source, locale: &str) -> Entries {
    let mut out = Entries::new();
    for (file, name) in [("languages", "language"), ("scripts", "script"), ("territories", "region")] {
        let all = source.main("localenames", locale, file);
        for (key, value) in members(&all["localeDisplayNames"][file]) {
            match key.split_once("-alt-") {
                None => {
                    out.insert(format!("{name}/{key}"), text(value).to_owned());
                }
                Some((code, "short")) => {
                    out.insert(format!("{name}-short/{code}"), text(value).to_owned());
                }
                Some((code, "stand-alone")) => {
                    out.insert(format!("{name}-alone/{code}"), text(value).to_owned());
                }
                _ => {}
            }
        }
    }
    let variants = source.main("localenames", locale, "variants");
    for (key, value) in
        members(&variants["localeDisplayNames"]["variants"]).filter(|(k, _)| !k.contains("-alt-"))
    {
        out.insert(format!("variant/{}", key.to_lowercase()), text(value).to_owned());
    }
    let all = source.main("localenames", locale, "localeDisplayNames");
    let all = &all["localeDisplayNames"];
    flatten(&mut out, "pattern", &all["localeDisplayPattern"]);
    for (key, value) in members(&all["types"]["calendar"]).filter(|(k, _)| !k.contains("-alt-")) {
        let code = match key.as_str() {
            "gregorian" => "gregory",
            "ethiopic-amete-alem" => "ethioaa",
            "core" => continue,
            code => code,
        };
        out.insert(format!("calendar/{code}"), text(value).to_owned());
    }
    out
}

fn calendar(source: &Source, locale: &str, package: &str, file: &str) -> Entries {
    let mut out = Entries::new();
    let all = source.main(package, locale, &format!("ca-{file}"));
    for (key, value) in members(&all["dates"]["calendars"][file]) {
        match key.as_str() {
            "months" | "days" | "dayPeriods" | "monthPatterns" => {
                for (context, value) in members(value) {
                    let context = if context == "stand-alone" { "alone" } else { context };
                    for (width, value) in members(value).filter(|(w, _)| *w != "short") {
                        flatten(&mut out, &format!("{key}/{context}/{width}"), value);
                    }
                }
            }
            "cyclicNameSets" => flatten(&mut out, "years", &value["years"]["format"]["abbreviated"]),
            "eras" => {
                for (from, to) in [("eraNames", "wide"), ("eraAbbr", "abbreviated"), ("eraNarrow", "narrow")]
                {
                    flatten(&mut out, &format!("eras/{to}"), &value[from]);
                }
            }
            "dateFormats" | "timeFormats" => patterns(&mut out, key.trim_end_matches("Formats"), value),
            "dateTimeFormats" => {
                for width in ["full", "long", "medium", "short"] {
                    flatten(&mut out, &format!("join/{width}"), &value[width]);
                }
                patterns(&mut out, "available", &value["availableFormats"]);
                flatten(&mut out, "append", &value["appendItems"]);
                flatten(&mut out, "interval", &value["intervalFormats"]);
            }
            "dateTimeFormats-atTime" => flatten(&mut out, "join-at", &value["standard"]),
            _ => {}
        }
    }
    // Scripts split dates at spaces, so browsers use ordinary ones.
    out.values_mut().for_each(|value| *value = value.replace('\u{202f}', " "));
    out
}

fn patterns(out: &mut Entries, name: &str, value: &Value) {
    for (key, value) in members(value) {
        // Some calendars write numbers in ways of their own.
        if let Some(numbers) = value["_numbers"].as_str() {
            out.insert(format!("numbers/{name}/{key}"), numbers.to_owned());
        }
        let value = value.get("_value").unwrap_or(value);
        match key.split_once("-alt-") {
            Some((key, "ascii")) => {
                out.insert(format!("{name}/{key}"), text(value).to_owned());
            }
            // Patterns with week numbers, which nothing asks for.
            None if !key.contains(['w', 'W', 'Q']) => {
                out.entry(format!("{name}/{key}")).or_insert_with(|| text(value).to_owned());
            }
            _ => {}
        }
    }
}

/// What does not depend on a language.
fn supplement(source: &Source, locales: &Locales) -> Entries {
    let mut out = Entries::new();
    let mut add = |name: String, value: &str| out.insert(name, value.to_owned());
    for (locale, parent) in &locales.parents {
        add(format!("parent/{locale}"), parent);
    }
    for (alias, locale) in &locales.aliases {
        add(format!("alias/{alias}"), locale);
    }
    for (name, value) in members(&source.supplemental("numberingSystems")["numberingSystems"]) {
        if text(&value["_type"]) == "numeric" {
            add(format!("digits/{name}"), text(&value["_digits"]));
        }
    }
    for (code, value) in members(&source.supplemental("currencyData")["currencyData"]["fractions"]) {
        add(format!("currency-digits/{code}"), text(&value["_digits"]));
    }
    let week = source.supplemental("weekData");
    for (key, name) in
        [("firstDay", "first-day"), ("weekendStart", "weekend-start"), ("weekendEnd", "weekend-end")]
    {
        for (region, day) in members(&week["weekData"][key]).filter(|(r, _)| !r.contains("-alt-")) {
            add(format!("{name}/{region}"), text(day));
        }
    }
    for (region, value) in members(&source.supplemental("timeData")["timeData"]) {
        let region = region.replace('_', "-");
        add(
            format!("hours/{region}"),
            &format!("{} {}", text(&value["_preferred"]), text(&value["_allowed"])),
        );
    }
    for (region, value) in members(&source.supplemental("calendarPreferenceData")["calendarPreferenceData"]) {
        let list: Vec<&str> = value.as_array().into_iter().flatten().map(text).collect();
        add(format!("calendars/{region}"), &list.join(" "));
    }
    for (locale, rules) in members(&source.supplemental("dayPeriods")["dayPeriodRuleSet"]) {
        let rules: Vec<String> = members(rules)
            .map(|(name, rule)| match rule["_at"].as_str() {
                Some(at) => format!("{name}={at}"),
                None => format!("{name}={}-{}", text(&rule["_from"]), text(&rule["_before"])),
            })
            .collect();
        add(format!("day-periods/{locale}"), &rules.join(" "));
    }
    for (key, code, alias) in value_aliases(source) {
        add(format!("value/{key}/{alias}"), &code);
    }
    let aliases = source.supplemental("aliases");
    for (code, value) in members(&aliases["metadata"]["alias"]["subdivisionAlias"]) {
        let first = text(&value["_replacement"]).split(' ').next().unwrap_or_default().to_lowercase();
        // A region of its own by now. As a subdivision, all of it.
        let first = if first.len() == 2 { first + "zzzz" } else { first };
        for key in ["rg", "sd"] {
            add(format!("value/{key}/{code}"), &first);
        }
    }
    time_zones(source, &mut out);
    out
}

/// Other names of values in the extensions of locales: key, value and other name.
fn value_aliases(source: &Source) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let files = std::fs::read_dir(source.0.join("cldr-bcp47/bcp47")).expect("a directory of extensions");
    for file in files.flatten() {
        let all = source.json(&format!("cldr-bcp47/bcp47/{}", file.file_name().to_string_lossy()));
        for (key, values) in members(&all["keyword"]).flat_map(|(_, keys)| members(keys)) {
            for (code, value) in members(values).filter(|(_, value)| value.is_object()) {
                let preferred = value["_preferred"].as_str().unwrap_or(code);
                let aliases = text(&value["_alias"]).split(' ').map(str::to_lowercase);
                for alias in aliases.chain([code.clone()]).filter(|alias| alias != preferred) {
                    // Others are names from before such extensions, which cannot be in one.
                    let is_value = alias.split('-').all(|part| {
                        (3..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
                    });
                    if is_value {
                        out.push((key.clone(), preferred.to_owned(), alias));
                    }
                }
            }
        }
    }
    out
}

fn time_zones(source: &Source, out: &mut Entries) {
    for (code, value) in members(&source.json("cldr-bcp47/bcp47/timezone.json")["keyword"]["u"]["tz"]) {
        let Some(aliases) = value["_alias"].as_str() else { continue };
        if value["_deprecated"].as_bool() == Some(true) || code == "unk" {
            continue;
        }
        // The first is what CLDR calls the zone, which never changes.
        let first = aliases.split(' ').next().unwrap_or_default();
        out.insert(format!("zone/{first}"), aliases.to_owned());
        if let Some(name) = value["_iana"].as_str() {
            out.insert(format!("zone-iana/{first}"), name.to_owned());
        }
        let region = value["_region"].as_str().map(str::to_owned);
        let region = region.or_else(|| (code.len() == 5).then(|| code[..2].to_uppercase()));
        if let Some(region) = region {
            out.insert(format!("zone-region/{first}"), region);
        }
    }
    let meta = source.supplemental("metaZones");
    fn visit(out: &mut Entries, name: &str, value: &Value) {
        if let Some(list) = value.as_array() {
            let uses: Vec<String> = list
                .iter()
                .map(|u| &u["usesMetazone"])
                .map(|u| {
                    let from = text(&u["_from"]).replace(' ', "T");
                    format!("{from}|{}|{}", text(&u["_to"]).replace(' ', "T"), text(&u["_mzone"]))
                })
                .collect();
            out.insert(format!("metazones/{name}"), uses.join(" "));
        }
        for (key, value) in members(value) {
            visit(out, &if name.is_empty() { key.clone() } else { format!("{name}/{key}") }, value);
        }
    }
    visit(out, "", &meta["metaZones"]["metazoneInfo"]["timezone"]);
    for zone in meta["metaZones"]["metazones"].as_array().into_iter().flatten() {
        let zone = &zone["mapZone"];
        let name = format!("metazone-in/{}/{}", text(&zone["_other"]), text(&zone["_territory"]));
        out.insert(name, text(&zone["_type"]).to_owned());
    }
    for (region, zone) in members(&source.supplemental("primaryZones")["primaryZones"]) {
        out.insert(format!("primary-zone/{region}"), text(zone).to_owned());
    }
}
