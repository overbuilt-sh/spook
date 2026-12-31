//! The marks that quotes get if a page does not say which. They follow the
//! usual ones in the locale data of Unicode: <https://cldr.unicode.org/>

use spook_css::Language;

/// Opening and closing marks of quotes, then those of quotes inside of them.
pub fn marks(language: Language) -> [[&'static str; 2]; 2] {
    let (double, single) = (["“", "”"], ["‘", "’"]);
    let (angles, angle) = (["«", "»"], ["‹", "›"]);
    let (low, low_single) = (["„", "“"], ["‚", "‘"]);
    match (language.name(), language.script(), language.region()) {
        ("ar", ..) => [["”", "“"], ["’", "‘"]],
        ("ast" | "br" | "ca" | "el" | "es" | "it" | "mg" | "sq", ..) | ("pt", _, "pt") => [angles, double],
        ("be" | "ky" | "ru" | "uk", ..) => [angles, low],
        ("bg" | "lt", ..) => [low, low],
        ("bs", ..) => [["„", "”"], single],
        ("cs" | "de" | "dsb" | "et" | "hr" | "hsb" | "is" | "ksh" | "lb" | "mk" | "sk" | "sl" | "sr", ..) => {
            [low, low_single]
        }
        ("cy", ..) => [single, double],
        ("am" | "fa" | "gsw" | "rm", ..) | ("fr", _, "ch") => [angles, angle],
        ("fi" | "he" | "iw" | "sv", ..) => [["”", "”"], ["’", "’"]],
        ("fr" | "hy", ..) => [angles, angles],
        ("hu", ..) => [["„", "”"], ["»", "«"]],
        ("ja", ..) | ("zh", "hant", _) | ("zh", "", "tw" | "hk" | "mo") | ("yue", "" | "hant", _) => {
            [["「", "」"], ["『", "』"]]
        }
        ("ka", ..) => [low, angles],
        ("nb" | "nn" | "no", ..) => [angles, single],
        ("nl", ..) => [single, single],
        ("pl" | "ro", ..) => [["„", "”"], angles],
        _ => [double, single],
    }
}
