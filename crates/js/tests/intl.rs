//! `Intl`, beyond what Test262 checks: it cannot say how text should look.

mod common;

use common::run;

/// Checks scripts against the text of their results.
fn check(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(run(source), *expected, "{source}");
    }
}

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
