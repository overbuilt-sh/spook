//! Which installed fonts to try for a script that the fonts of the page lack:
//! <https://drafts.csswg.org/css-fonts/#installed-font-fallback>

use icu_properties::props::Script;
use icu_properties::{CodePointMapData, PropertyNamesLong};
use spook_css::Language;

/// Whether to look for letters with serifs first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Sans,
    Serif,
}

/// The ways to write Chinese characters, which have shapes of their own in each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Han {
    Simplified,
    Taiwan,
    HongKong,
    Japanese,
    Korean,
}

impl Han {
    const ALL: [Self; 5] = [Self::Simplified, Self::Taiwan, Self::HongKong, Self::Japanese, Self::Korean];

    /// Without a language that uses them, they are as in most of the web's
    /// Chinese text.
    fn of(language: Language) -> Self {
        match (language.name(), language.script(), language.region()) {
            ("ja", ..) => Self::Japanese,
            ("ko", ..) => Self::Korean,
            (_, "hans", _) => Self::Simplified,
            ("yue", ..) | (_, _, "hk" | "mo") => Self::HongKong,
            (_, "hant", _) | (_, _, "tw") => Self::Taiwan,
            _ => Self::Simplified,
        }
    }

    /// Fonts of macOS, then those of Linux.
    fn families(self, kind: Kind) -> &'static [&'static str] {
        match (self, kind) {
            (Self::Simplified, Kind::Sans) => &[
                "pingfang sc",
                "hiragino sans gb",
                "heiti sc",
                "noto sans cjk sc",
                "noto sans sc",
                "source han sans sc",
                "source han sans cn",
                "wenquanyi micro hei",
                "wenquanyi zen hei",
                "droid sans fallback",
            ],
            (Self::Simplified, Kind::Serif) => &[
                "songti sc",
                "stsong",
                "noto serif cjk sc",
                "noto serif sc",
                "source han serif sc",
                "ar pl uming cn",
            ],
            (Self::Taiwan, Kind::Sans) => {
                &["pingfang tc", "heiti tc", "noto sans cjk tc", "noto sans tc", "source han sans tc"]
            }
            (Self::Taiwan, Kind::Serif) => {
                &["songti tc", "noto serif cjk tc", "noto serif tc", "source han serif tc", "ar pl uming tw"]
            }
            (Self::HongKong, Kind::Sans) => {
                &["pingfang hk", "heiti tc", "noto sans cjk hk", "noto sans hk", "noto sans cjk tc"]
            }
            (Self::HongKong, Kind::Serif) => {
                &["songti tc", "noto serif cjk hk", "noto serif hk", "ar pl uming hk"]
            }
            (Self::Japanese, Kind::Sans) => &[
                "hiragino sans",
                "hiragino kaku gothic pron",
                "noto sans cjk jp",
                "noto sans jp",
                "source han sans jp",
                "ipaexgothic",
                "ipagothic",
                "takaopgothic",
                "vl pgothic",
            ],
            (Self::Japanese, Kind::Serif) => &[
                "hiragino mincho pron",
                "noto serif cjk jp",
                "noto serif jp",
                "source han serif jp",
                "ipaexmincho",
                "ipamincho",
                "takaopmincho",
            ],
            (Self::Korean, Kind::Sans) => &[
                "apple sd gothic neo",
                "noto sans cjk kr",
                "noto sans kr",
                "source han sans kr",
                "nanumgothic",
                "undotum",
                "baekmuk dotum",
            ],
            (Self::Korean, Kind::Serif) => &[
                "applemyungjo",
                "noto serif cjk kr",
                "noto serif kr",
                "nanummyeongjo",
                "unbatang",
                "baekmuk batang",
            ],
        }
    }
}

/// Fonts for one script that are not named after it.
fn own(script: Script, language: Language) -> &'static [&'static str] {
    match script {
        Script::Arabic if language.name() == "ur" => {
            &["noto nastaliq urdu", "geeza pro", "noto sans arabic", "noto naskh arabic"]
        }
        Script::Arabic => &["geeza pro", "noto sans arabic", "noto naskh arabic", "kacstone", "amiri"],
        Script::Armenian => &["noto sans armenian", "mshtakan"],
        Script::Bengali => &["kohinoor bangla", "bangla sangam mn", "lohit bengali", "mukti narrow"],
        Script::CanadianAboriginal => &["euphemia ucas"],
        Script::Cherokee => &["galvji", "plantagenet cherokee"],
        Script::Devanagari => &["kohinoor devanagari", "devanagari sangam mn", "lohit devanagari", "gargi"],
        Script::Ethiopian => &["kefa iii", "kefa", "abyssinica sil"],
        Script::Georgian => &["helvetica", "helvetica neue"],
        Script::Gujarati => &["kohinoor gujarati", "gujarati sangam mn", "lohit gujarati"],
        Script::Gurmukhi => &["mukta mahee", "gurmukhi mn", "lohit gurmukhi"],
        Script::Hebrew => &["lucida grande", "arial hebrew"],
        Script::Kannada => &["noto sans kannada", "kannada sangam mn", "lohit kannada"],
        Script::Khmer => &["khmer sangam mn", "khmer mn", "khmer os"],
        Script::Lao => &["lao sangam mn", "lao mn", "phetsarath ot"],
        Script::Malayalam => &["malayalam sangam mn", "lohit malayalam", "meera"],
        Script::Myanmar => &["noto sans myanmar", "myanmar sangam mn", "myanmar mn", "padauk"],
        Script::Oriya => &["noto sans oriya", "oriya sangam mn", "lohit odia"],
        Script::Sinhala => &["sinhala sangam mn", "lklug"],
        Script::Tamil => &["tamil sangam mn", "lohit tamil"],
        Script::Telugu => &["kohinoor telugu", "telugu sangam mn", "lohit telugu"],
        Script::Thai => &["thonburi", "loma", "garuda"],
        Script::Tibetan => &["kailasa", "kokonor", "tibetan machine uni"],
        _ => &[],
    }
}

/// The same for text with serifs, where others are used then.
fn own_serif(script: Script) -> &'static [&'static str] {
    match script {
        Script::Devanagari => &["itf devanagari"],
        Script::Hebrew => &["times new roman"],
        Script::Kannada => &["kannada mn"],
        Script::Khmer => &["khmer mn"],
        Script::Lao => &["lao mn"],
        Script::Malayalam => &["malayalam mn"],
        Script::Oriya => &["oriya mn"],
        Script::Sinhala => &["sinhala mn"],
        Script::Tibetan => &["kokonor"],
        _ => &[],
    }
}

/// Where macOS looks for signs that belong to no script. These orders find what
/// it does for nearly all of them.
const SIGNS: &[&str] = &[
    "lucida grande",
    "apple braille",
    "hiragino sans",
    "zapf dingbats",
    "hiragino sans gb",
    "menlo",
    "apple symbols",
];
const SERIF_SIGNS: &[&str] = &[
    "times new roman",
    "lucida grande",
    "apple braille",
    "songti sc",
    "zapf dingbats",
    "hiragino mincho pron",
    "menlo",
    "apple symbols",
];

/// Fonts with many letters and signs of all kinds.
const BROAD: &[&str] = &[
    "lucida grande",
    "helvetica neue",
    "apple symbols",
    "stix two math",
    "menlo",
    "noto sans",
    "noto sans symbols",
    "noto sans symbols 2",
    "noto sans symbols2",
    "noto sans math",
    "dejavu sans",
    // These have the letters of formulas.
    "latin modern math",
    "cambria math",
    "dejavu serif",
    "dejavu math tex gyre",
    "freesans",
    "freeserif",
    "symbola",
    "unifont",
    "arial unicode ms",
];

/// The fonts with pictures.
pub const PICTURES: &[&str] =
    &["apple color emoji", "noto color emoji", "twitter color emoji", "emojione color"];

pub fn script_of(c: char) -> Script {
    CodePointMapData::<Script>::new().get(c)
}

/// Names of families, the best one first. Not all of them are installed, nor
/// have those that are the letter in question.
pub fn families(script: Script, language: Language, kind: Kind) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let is_wide = matches!(
        script,
        Script::Han | Script::Hiragana | Script::Katakana | Script::Hangul | Script::Bopomofo
    );
    let is_shared = matches!(script, Script::Common | Script::Inherited);
    // Signs like quotes and dashes are wide in text of these languages.
    let is_east_asian = matches!(language.name(), "zh" | "yue" | "ja" | "ko");
    let add_wide = |found: &mut Vec<String>| {
        let first = match script {
            Script::Hiragana | Script::Katakana => Han::Japanese,
            Script::Hangul => Han::Korean,
            Script::Bopomofo => Han::Taiwan,
            _ => Han::of(language),
        };
        let other = if kind == Kind::Sans { Kind::Serif } else { Kind::Sans };
        for kind in [kind, other] {
            for han in std::iter::once(first).chain(Han::ALL.into_iter().filter(|han| *han != first)) {
                found.extend(han.families(kind).iter().map(|name| (*name).to_owned()));
            }
        }
    };
    if is_wide || (is_shared && is_east_asian) {
        add_wide(&mut found);
    }
    if !is_wide && !is_shared {
        let own = own(script, language).iter().map(|name| (*name).to_owned());
        let name = PropertyNamesLong::<Script>::new().get(script).unwrap_or_default();
        let name = name.replace('_', " ").to_lowercase();
        let noto = [Kind::Sans, Kind::Serif].map(|kind| match kind {
            Kind::Sans => format!("noto sans {name}"),
            Kind::Serif => format!("noto serif {name}"),
        });
        let [sans, serif] = noto;
        match kind {
            Kind::Sans => found.extend(own.chain([sans, serif])),
            Kind::Serif => {
                found.extend(own_serif(script).iter().map(|name| (*name).to_owned()));
                found.extend([serif].into_iter().chain(own).chain([sans]));
            }
        }
    }
    if is_shared {
        let signs = if kind == Kind::Serif { SERIF_SIGNS } else { SIGNS };
        found.extend(signs.iter().map(|name| (*name).to_owned()));
    }
    found.extend(BROAD.iter().map(|name| (*name).to_owned()));
    if is_shared && !is_east_asian {
        // Punctuation that only fonts for these scripts have.
        add_wide(&mut found);
    }
    found.extend(PICTURES.iter().map(|name| (*name).to_owned()));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(c: char, tag: &str, kind: Kind) -> String {
        families(script_of(c), Language::new(tag), kind).swap_remove(0)
    }

    #[test]
    fn languages_choose_between_shapes() {
        let of = |tag| first('直', tag, Kind::Sans);
        assert_eq!(of("ja"), "hiragino sans");
        assert_eq!(of("ko-KR"), "apple sd gothic neo");
        assert_eq!(of("zh-CN"), "pingfang sc");
        assert_eq!(of("zh-Hant"), "pingfang tc");
        assert_eq!(of("zh-HK"), "pingfang hk");
        assert_eq!(of("zh-Hans-HK"), "pingfang sc");
        assert_eq!(of(""), "pingfang sc");
        assert_eq!(first('直', "ja", Kind::Serif), "hiragino mincho pron");
        // These leave no choice.
        assert_eq!(first('か', "zh", Kind::Sans), "hiragino sans");
        assert_eq!(first('한', "", Kind::Sans), "apple sd gothic neo");
    }

    #[test]
    fn every_script_has_a_name() {
        let has = |c, name: &str| {
            families(script_of(c), Language::default(), Kind::Sans).iter().any(|family| family == name)
        };
        assert!(has('ހ', "noto sans thaana"));
        assert!(has('ߊ', "noto sans nko"));
        assert!(has('𐌀', "noto sans old italic"));
        assert!(has('ⴰ', "noto sans tifinagh"));
    }
}
