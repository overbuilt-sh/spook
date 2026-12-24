//! `Intl`, beyond what Test262 checks: it cannot say how text should look.

mod common;

use common::{check, run, run_in};
use spook_js::{Hooks, Limits, Vm};

#[test]
fn locales_are_negotiated() {
    check(&[
        ("Intl.getCanonicalLocales(['EN-us', 'iw', 'en-US']).join()", "en-US,he"),
        ("new Intl.Locale('zh-TW').maximize().toString()", "zh-Hant-TW"),
        ("new Intl.Locale('en', { region: 'gb', hourCycle: 'h12' }).toString()", "en-GB-u-hc-h12"),
        ("new Intl.Locale('ar-EG').getTextInfo().direction", "rtl"),
        ("JSON.stringify(new Intl.Locale('fa-IR').getWeekInfo())", r#"{"firstDay":6,"weekend":[5]}"#),
        ("Intl.supportedValuesOf('timeZone').includes('Asia/Kolkata')", "true"),
        ("Intl.NumberFormat('de-ZZ-u-nu-arab-ca-roc').resolvedOptions().locale", "de-u-nu-arab"),
    ]);
}

#[test]
fn numbers_are_written_like_in_their_language() {
    check(&[
        ("(1234567.891).toLocaleString()", "1,234,567.891"),
        ("(1234567.891).toLocaleString('de')", "1.234.567,891"),
        ("(1234567.891).toLocaleString('en-IN')", "12,34,567.891"),
        ("(1234).toLocaleString('es')", "1234"),
        ("(1234.5).toLocaleString('ar-EG')", "١٬٢٣٤٫٥"),
        ("12345678901234567890n.toLocaleString('de')", "12.345.678.901.234.567.890"),
        ("[1234, 5.5].toLocaleString('de')", "1.234,5,5"),
        ("(0.256).toLocaleString('de', { style: 'percent' })", "26\u{a0}%"),
        ("(-0.0001).toLocaleString()", "-0"),
    ]);
}

#[test]
fn numbers_have_currencies_and_units() {
    let format = |locale: &str, options: &str, number: &str| {
        run(&format!("new Intl.NumberFormat('{locale}', {{ {options} }}).format({number})"))
    };
    let money = "style: 'currency', currency:";
    assert_eq!(format("en", &format!("{money} 'USD'"), "-1234.5"), "-$1,234.50");
    assert_eq!(format("en", &format!("{money} 'USD', currencySign: 'accounting'"), "-1"), "($1.00)");
    assert_eq!(format("de", &format!("{money} 'JPY'"), "1234.5"), "1.235\u{a0}¥");
    assert_eq!(format("en", &format!("{money} 'CHF'"), "5"), "CHF\u{a0}5.00");
    assert_eq!(
        format("pl", &format!("{money} 'PLN', currencyDisplay: 'name'"), "3"),
        "3,00 złotego polskiego"
    );
    assert_eq!(format("en", "style: 'unit', unit: 'liter', unitDisplay: 'long'", "1"), "1 liter");
    let scientific = "notation: 'scientific', style: 'unit', unit: 'bit', unitDisplay: 'long'";
    assert_eq!(format("en", scientific, "10000"), "1E4 bits");
    assert_eq!(format("fr", "style: 'unit', unit: 'kilobyte-per-second'", "1.5"), "1,5\u{202f}ko/s");
    assert_eq!(format("ja", "notation: 'compact'", "123456789"), "1.2億");
    assert_eq!(format("de", "notation: 'compact', compactDisplay: 'long'", "1e6"), "1 Million");
    assert_eq!(format("fr", "notation: 'compact', compactDisplay: 'long'", "1000"), "mille");
    assert_eq!(format("en", "notation: 'compact'", "999999"), "1M");
}

#[test]
fn ranges_share_what_is_the_same() {
    let range = |options: &str, start: &str, end: &str| {
        run(&format!("new Intl.NumberFormat('en', {{ {options} }}).formatRange({start}, {end})"))
    };
    assert_eq!(range("", "1", "2"), "1–2");
    assert_eq!(range("style: 'currency', currency: 'EUR'", "3", "5"), "€3.00 – €5.00");
    assert_eq!(range("style: 'unit', unit: 'mile', unitDisplay: 'long'", "0.5", "1"), "0.5–1 miles");
    assert_eq!(range("maximumFractionDigits: 0", "2.9", "3.1"), "~3");
}

/// Formats a moment in 2026: Wednesday, December 23, 17:05:09 in UTC.
fn date(locale: &str, options: &str) -> String {
    let format = format!("new Intl.DateTimeFormat('{locale}', {{ timeZone: 'UTC', {options} }})");
    run(&format!("{format}.format(Date.UTC(2026, 11, 23, 17, 5, 9))"))
}

#[test]
fn dates_are_written_like_in_their_language() {
    let long = "dateStyle: 'full', timeStyle: 'short'";
    assert_eq!(date("en", ""), "12/23/2026");
    assert_eq!(date("en", long), "Wednesday, December 23, 2026 at 5:05 PM");
    assert_eq!(date("de", long), "Mittwoch, 23. Dezember 2026 um 17:05");
    assert_eq!(date("fr", "month: 'short', day: 'numeric'"), "23 déc.");
    assert_eq!(date("ja", "dateStyle: 'long'"), "2026年12月23日");
    assert_eq!(date("en-GB", "hour: 'numeric', minute: 'numeric', hour12: true"), "5:05 pm");
    assert_eq!(date("en", "hour: 'numeric', hourCycle: 'h23', minute: '2-digit'"), "17:05");
    assert_eq!(date("en", "hour: 'numeric', dayPeriod: 'long'"), "5 in the afternoon");
    assert_eq!(date("ar-EG", ""), "٢٣\u{200f}/١٢\u{200f}/٢٠٢٦");
}

#[test]
fn calendars_have_their_own_years_and_months() {
    let long = "dateStyle: 'long'";
    assert_eq!(date("en-u-ca-hebrew", long), "13 Tevet 5787");
    assert_eq!(date("he-u-ca-hebrew", long), "י״ג בטבת תשפ״ז");
    assert_eq!(date("ja-u-ca-japanese", long), "令和8年12月23日");
    assert_eq!(date("en-u-ca-chinese", long), "Eleventh Month 15, 2026(bing-wu)");
    assert_eq!(date("fa", long), "۲ دی ۱۴۰۵");
    assert_eq!(date("th", long), "23 ธันวาคม 2569");
    assert_eq!(date("en-u-ca-iso8601", ""), "2026-12-23");
}

#[test]
fn time_zones_have_names() {
    let zone = |locale: &str, zone: &str, name: &str| {
        run(&format!(
            "new Intl.DateTimeFormat('{locale}', {{ timeZone: '{zone}', timeZoneName: '{name}' }})
                .formatToParts(Date.UTC(2026, 6, 1)).at(-1).value"
        ))
    };
    assert_eq!(zone("en", "America/New_York", "short"), "EDT");
    assert_eq!(zone("en", "America/New_York", "longGeneric"), "Eastern Time");
    assert_eq!(zone("en", "Europe/Berlin", "short"), "GMT+2");
    assert_eq!(zone("de", "Europe/Berlin", "long"), "Mitteleuropäische Sommerzeit");
    assert_eq!(zone("en", "Asia/Calcutta", "longOffset"), "GMT+05:30");
    assert_eq!(zone("en", "-03:30", "short"), "GMT-3:30");
}

#[test]
fn ranges_of_dates_are_short() {
    let range = |locale: &str, options: &str, start: &str, end: &str| {
        run(&format!(
            "new Intl.DateTimeFormat('{locale}', {{ timeZone: 'UTC', {options} }})
                .formatRange(new Date('{start}'), new Date('{end}'))"
        ))
        .replace('\u{2009}', " ")
    };
    let day = "month: 'short', day: 'numeric', year: 'numeric'";
    assert_eq!(range("en", day, "2026-01-03", "2026-01-05"), "Jan 3 – 5, 2026");
    assert_eq!(range("en", day, "2026-01-03", "2026-02-05"), "Jan 3 – Feb 5, 2026");
    assert_eq!(range("de", day, "2026-01-03", "2027-01-05"), "3. Jan. 2026 – 5. Jan. 2027");
    assert_eq!(range("en", day, "2026-01-03", "2026-01-03"), "Jan 3, 2026");
    let time = "hour: 'numeric', minute: 'numeric'";
    assert_eq!(range("en", time, "2026-01-03T09:00Z", "2026-01-03T11:30Z"), "9:00 – 11:30 AM");
    assert_eq!(range("en", time, "2026-01-03T09:00Z", "2026-01-03T13:30Z"), "9:00 AM – 1:30 PM");
}

#[test]
fn times_are_relative() {
    check(&[
        ("new Intl.RelativeTimeFormat('en').format(-1, 'day')", "1 day ago"),
        ("new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day')", "yesterday"),
        ("new Intl.RelativeTimeFormat('pl').format(3, 'months')", "za 3 miesiące"),
        ("new Intl.RelativeTimeFormat('sr-Latn').format(-2, 'second')", "pre 2 sekunde"),
        ("new Intl.DurationFormat('en').format({ hours: 1, minutes: 40 })", "1 hr, 40 min"),
        ("new Intl.DurationFormat('en', { style: 'digital' }).format({ seconds: 61 })", "0:00:61"),
        ("new Intl.DurationFormat('da', { style: 'digital' }).format({ hours: -1 })", "-1.00.00"),
    ]);
}

#[test]
fn codes_have_names() {
    let name = |kind: &str, code: &str| {
        run(&format!("new Intl.DisplayNames('en', {{ type: '{kind}' }}).of('{code}')"))
    };
    assert_eq!(name("language", "en-GB"), "British English");
    assert_eq!(name("language", "zh-Hant-HK"), "Traditional Chinese (Hong Kong SAR China)");
    assert_eq!(name("region", "de"), "Germany");
    assert_eq!(name("script", "Hans"), "Simplified Han");
    assert_eq!(name("currency", "chf"), "Swiss Franc");
    assert_eq!(name("region", "XZ"), "XZ");
}

#[test]
fn letters_change_like_in_their_language() {
    check(&[
        ("'title'.toLocaleUpperCase('tr')", "TİTLE"),
        ("'Iı'.toLocaleLowerCase('tr')", "ıı"),
        ("'title'.toLocaleUpperCase()", "TITLE"),
        ("['z', 'ä', 'a'].sort((a, b) => a.localeCompare(b, 'de')).join()", "a,ä,z"),
        ("['z', 'ä', 'a'].sort((a, b) => a.localeCompare(b, 'sv')).join()", "a,z,ä"),
        (
            "new Intl.Collator('de', { usage: 'search', sensitivity: 'base' }).compare('Bäcker', 'baecker')",
            "0",
        ),
    ]);
}

struct InVienna;

impl Hooks for InVienna {
    fn locale(&mut self) -> String {
        "de-AT".to_owned()
    }

    fn time_zone(&mut self) -> String {
        "Europe/Vienna".to_owned()
    }
}

#[test]
fn the_host_knows_where_it_is() {
    let mut vm = Vm::new(Box::new(InVienna), Limits::default());
    let mut check = |source: &str, expected: &str| assert_eq!(run_in(&mut vm, source), expected, "{source}");
    check("new Date(0).toString()", "Thu Jan 01 1970 01:00:00 GMT+0100 (Mitteleuropäische Normalzeit)");
    check("new Date(2026, 0, 5).toLocaleDateString(undefined, { month: 'long' })", "Jänner");
    check("new Date(2026, 6, 1, 12).toLocaleString()", "1.7.2026, 12:00:00");
    check("new Date(2026, 6, 1).getTimezoneOffset()", "-120");
    check("new Date(2026, 0, 1).getTimezoneOffset()", "-60");
    // The clocks skip the hour after two and repeat it later in the year.
    check("new Date(2026, 2, 29, 2, 30).getHours()", "3");
    check("new Date(2026, 9, 25, 2, 30).toISOString()", "2026-10-25T00:30:00.000Z");
    check("Intl.DateTimeFormat().resolvedOptions().timeZone", "Europe/Vienna");
}
