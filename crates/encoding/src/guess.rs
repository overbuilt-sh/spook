//! What a page is written in that does not say so. Old pages rely on this:
//! <https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding>
//! says that browsers may look at how often characters come.
//!
//! Every encoding that could be meant gets a cost, which is about how many bits
//! it takes to tell the characters that come out of it from others in the
//! languages that use it. The least one wins.

use crate::Encoding::{self, Big5, EucJp, EucKr, Gbk, ShiftJis, SingleByte};
use crate::decode;
use crate::index::SINGLE_BYTE;

/// After so many bytes that are not ASCII, more do not change anything.
const ENOUGH: usize = 2048;
/// Nothing useful is this expensive.
const WRONG: f32 = 24.0;
/// What any other encoding has to be better by than the usual one.
const UNUSUAL: f32 = 8.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Most letters are ASCII.
    Latin,
    /// None is.
    Other,
    Hebrew,
    /// Hebrew from left to right, as it shows.
    Visual,
    Thai,
}

struct Model {
    encoding: Encoding,
    kind: Kind,
    /// The letters of a language that are not ASCII, the usual ones first.
    letters: &'static str,
}

const fn model(encoding: u8, kind: Kind, letters: &'static str) -> Model {
    Model { encoding: SingleByte(encoding), kind, letters }
}

/// The letters of several languages, for pages with names or lists of these.
const MIXED: &str = "éüöäáóíèàñçßãåøêæúâôõîïëùòìðœûýþ";

const CZECH: &str = "íáěéčřžšýůúťďňó";
const POLISH: &str = "ąęłśżóćńź";
const HUNGARIAN: &str = "éáőöüóíúű";
const SLAVIC: &str = "čšžćđ";
const SLOVAK: &str = "áíéžšýčúľťňôäď";
const ROMANIAN: &str = "ăâîşţ";
const RUSSIAN: &str = "оеаинтсрвлкмдпуяыьгзбчйхжшюцщэфъё";
const UKRAINIAN: &str = "оанітвеирслкдмупязьбгчйхжїєюшцщфґ";
const BULGARIAN: &str = "аеиотнрсвлкдпмзгуъчбцяжшщйхюфь";
const GREEK: &str = "αοιετσνηυρπκμλςήωίάγόδέχύθφβώξζψϊϋΐ";
const HEBREW: &str = "יוהלארתבשמנםדעחקפכןגסטצזךףץ";
const ARABIC: &str = "اليمنرتبةعدسفهكقأحجشطصخإىذضءغئزثظآؤ";

/// Those with a table, by their place in it. Of two that cost the same, the
/// first one is meant.
const MODELS: [Model; 40] = [
    model(20, Kind::Latin, MIXED),
    model(20, Kind::Latin, "éàèêçôîûùâïëœæ"),
    model(20, Kind::Latin, "äöüß"),
    model(20, Kind::Latin, "åäö"),
    model(20, Kind::Latin, "æøå"),
    model(20, Kind::Latin, "óáíéñúü"),
    model(20, Kind::Latin, "ãçáéíóõâêàú"),
    model(20, Kind::Latin, "àèéìòù"),
    model(20, Kind::Latin, "ðáíþéöúóæý"),
    // windows-1250 and ISO-8859-2
    model(18, Kind::Latin, POLISH),
    model(18, Kind::Latin, CZECH),
    model(18, Kind::Latin, HUNGARIAN),
    model(18, Kind::Latin, SLAVIC),
    model(18, Kind::Latin, SLOVAK),
    model(18, Kind::Latin, ROMANIAN),
    model(1, Kind::Latin, POLISH),
    model(1, Kind::Latin, CZECH),
    model(1, Kind::Latin, HUNGARIAN),
    model(1, Kind::Latin, SLAVIC),
    model(1, Kind::Latin, SLOVAK),
    model(1, Kind::Latin, ROMANIAN),
    // windows-1257
    model(25, Kind::Latin, "ėšįųžčąęū"),
    model(25, Kind::Latin, "āīēšņļķģūžč"),
    model(25, Kind::Latin, "äõüö"),
    // windows-1254
    model(22, Kind::Latin, "ıüşöçğİ"),
    // windows-1258
    model(26, Kind::Latin, "áàôêâưđơăéúóíùòèãýõ\u{301}\u{300}\u{309}\u{303}\u{323}"),
    // windows-1251, KOI8-U and ISO-8859-5
    model(19, Kind::Other, RUSSIAN),
    model(19, Kind::Other, UKRAINIAN),
    model(19, Kind::Other, BULGARIAN),
    model(15, Kind::Other, RUSSIAN),
    model(15, Kind::Other, UKRAINIAN),
    model(4, Kind::Other, RUSSIAN),
    // windows-1253 and ISO-8859-7
    model(21, Kind::Other, GREEK),
    model(6, Kind::Other, GREEK),
    // windows-1255 and ISO-8859-8
    model(23, Kind::Hebrew, HEBREW),
    model(23, Kind::Hebrew, "יאעןרוטדװסלנםבקגײפהמכשזצחךױףץת"),
    model(7, Kind::Visual, HEBREW),
    // windows-1256 and ISO-8859-6
    model(24, Kind::Other, ARABIC),
    model(24, Kind::Other, "ايندهرمتسوبشكلزگقخعجپحفطچصضآغثژظءذ"),
    model(5, Kind::Other, ARABIC),
];

const MORE_MODELS: [Model; 2] = [
    // IBM866
    model(0, Kind::Other, RUSSIAN),
    // windows-874
    model(17, Kind::Thai, "านรอกเง่มยลวดท้สตะปบคหแจพชขใไผโธซถศภฉฐณญษ"),
];

const JAPANESE: [Encoding; 2] = [ShiftJis, EucJp];

const SIMPLIFIED: &str = "的一是不了在人有我他这个们中来上大为和国地到以说时要就出会可也你对生能而子那得于着下自之年过发后作里用道行所然家种事成方多经么去法学如都同现当没动面起看定天分还进好小部其些主样理心她本前开但因只从想实日文字新网页首关";
const TRADITIONAL: &str = "的一是不了在人有我他這個們中來上大為和國地到以說時要就出會可也你對生能而子那得於著下自之年過發後作裡用道行所然家種事成方多經麼去法學如都同現當沒動面起看定天分還進好小部其些主樣理心她本前開但因只從想實日文字新網頁首關";
const KOREAN: &str = "이다는을의에가고하지은한를로기사니서그리인도어자나대해일아정시수스보있게과으습것들안장전원부제구문만음상주국면소트신여동공";

/// The encoding of a text in some language that is not known, or
/// [`Encoding::WINDOWS_1252`] if nothing speaks against that.
pub fn guess(bytes: &[u8]) -> Encoding {
    let mut highs = 0;
    let end = bytes.iter().position(|byte| {
        highs += usize::from(!byte.is_ascii());
        highs > ENOUGH
    });
    let bytes = &bytes[..end.unwrap_or(bytes.len())];
    // Pages have to say that they are UTF-8, or their authors would only test
    // them in browsers that find out. This includes those of ASCII.
    let is_new = std::str::from_utf8(bytes).err().is_none_or(|error| error.error_len().is_none());
    if is_new {
        return Encoding::WINDOWS_1252;
    }
    let mut best = (f32::INFINITY, Encoding::WINDOWS_1252);
    let mut consider = |cost: f32, encoding| {
        if cost < best.0 {
            best = (cost, encoding);
        }
    };
    for model in MODELS.iter().chain(&MORE_MODELS) {
        let handicap = if model.encoding != Encoding::WINDOWS_1252 {
            UNUSUAL
        } else if model.letters == MIXED {
            6.0
        } else {
            0.0
        };
        consider(handicap + model.cost(bytes), model.encoding);
    }
    for encoding in JAPANESE.into_iter().chain([EucKr, Big5, Gbk]) {
        consider(UNUSUAL + pairs(encoding, bytes), encoding);
    }
    best.1
}

fn low(c: char) -> char {
    // Its small letter is two characters.
    if c == 'İ' { c } else { c.to_lowercase().next().unwrap_or(c) }
}

fn is_final(c: char) -> bool {
    matches!(c, 'ם' | 'ן' | 'ך' | 'ף' | 'ץ')
}

fn has_final(c: char) -> bool {
    matches!(c, 'מ' | 'נ' | 'כ' | 'פ' | 'צ')
}

impl Model {
    fn cost(&self, bytes: &[u8]) -> f32 {
        let SingleByte(table) = self.encoding else { return f32::INFINITY };
        // Each character with its place among the letters.
        let table: Vec<(char, Option<usize>)> = (0..128)
            .map(|at| {
                let c = SINGLE_BYTE.get(usize::from(table) * 128 + at).unwrap_or('\u{FFFD}');
                let small = low(c);
                (c, self.letters.chars().position(|letter| letter == small))
            })
            .collect();
        let count = self.letters.chars().count() as f32;
        let read = |byte: Option<&u8>| match byte {
            None => ' ',
            Some(byte) if byte.is_ascii() => char::from(*byte),
            Some(byte) => table[usize::from(byte - 0x80)].0,
        };
        let highs = bytes.iter().enumerate().filter(|(_, byte)| !byte.is_ascii());
        highs
            .map(|(at, byte)| {
                let before = read(at.checked_sub(1).and_then(|at| bytes.get(at)));
                let after = read(bytes.get(at + 1));
                let (c, place) = table[usize::from(byte - 0x80)];
                match place {
                    Some(place) => self.letter(c, place as f32 / count, before, after),
                    None => self.sign(c, before, after),
                }
            })
            .sum()
    }

    /// The cost of a letter, with how unusual it is, from 0 to 1.
    fn letter(&self, c: char, place: f32, before: char, after: char) -> f32 {
        let near = [before, after].into_iter().filter(|c| c.is_alphabetic());
        let mut bits = if self.kind == Kind::Latin {
            // Such letters have others around them, and most of these are ASCII.
            let alone = if near.clone().next().is_none() { 3.0 } else { 0.0 };
            2.5 + place * 5.0 + alone + 2.0 * near.filter(|c| !c.is_ascii()).count() as f32
        } else {
            let is_among_others = near.clone().any(|c| c.is_ascii());
            3.0 + place * 4.5 + if is_among_others { 6.0 } else { 0.0 }
        };
        if c != low(c) {
            bits += if !before.is_alphabetic() {
                1.5
            } else if before == low(before) {
                // Capitals do not come after small letters.
                8.0
            } else {
                0.5
            };
        }
        let next = match self.kind {
            Kind::Hebrew => after,
            Kind::Visual => before,
            _ => return bits,
        };
        if is_final(c) && next.is_alphabetic() {
            bits += 7.0;
        }
        if has_final(c) && !next.is_alphabetic() {
            bits += 3.0;
        }
        bits
    }

    /// The cost of anything else.
    fn sign(&self, c: char, before: char, after: char) -> f32 {
        let is_between = before.is_alphabetic() && after.is_alphabetic();
        match c {
            '\u{591}'..='\u{5C7}' if self.kind == Kind::Hebrew => 6.0,
            '\u{E00}'..='\u{E5B}' if self.kind == Kind::Thai => 8.0,
            '\u{FFFD}' | '\0'..='\u{9F}' => WRONG,
            'ª' | 'º' | '\u{A0}' | '«' | '»' | '“' | '”' | '‘' | '„' | '–' | '—' | '…' | '•' | '·' | '©'
            | '®' | '°' | '€' | '£' | '§' | '№' | '’' => match c {
                // These have accents in front, not quotes.
                '’' if self.kind == Kind::Other && after.is_alphabetic() && !before.is_alphabetic() => 9.0,
                '’' | '\u{A0}' => 5.0,
                _ if is_between => 9.0,
                _ => 5.0,
            },
            c if c.is_alphabetic() => 11.0,
            '\u{2500}'..='\u{25FF}' => 12.0,
            _ if before.is_alphabetic() || after.is_alphabetic() => 12.0,
            _ => 9.0,
        }
    }
}

/// The cost of a text in which most characters have two bytes.
fn pairs(encoding: Encoding, bytes: &[u8]) -> f32 {
    let mut cost = 0.0;
    let mut was_half = false;
    let mut at = 0;
    while let Some(first) = bytes.get(at).copied() {
        if first.is_ascii() {
            was_half = false;
            at += 1;
            continue;
        }
        // The rest of the last one may still come.
        if at + 1 == bytes.len() && !matches!((encoding, first), (ShiftJis, 0xA1..=0xDF)) {
            break;
        }
        let (length, bits) = match decode::first(encoding, &bytes[at..]) {
            // Narrow Katakana come in groups.
            Some((1, '\u{FF61}'..='\u{FF9F}')) => (1, if was_half { 6.0 } else { 11.0 }),
            None | Some((1, _)) => (1, WRONG),
            Some((length, c)) => (length, wide(encoding, c, first, bytes[at + 1])),
        };
        was_half = length == 1 && bits < WRONG;
        cost += bits;
        at += length;
    }
    cost
}

/// The cost of a character of two bytes.
fn wide(encoding: Encoding, c: char, first: u8, second: u8) -> f32 {
    let is_japanese = JAPANESE.contains(&encoding);
    let known = |usual: &str, is_level_one: bool| {
        if usual.contains(c) {
            7.5
        } else if is_level_one {
            11.5
        } else {
            17.0
        }
    };
    match c {
        '\u{3040}'..='\u{309F}' if is_japanese => 7.0,
        '\u{30A0}'..='\u{30FF}' if is_japanese => 8.0,
        '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}' => 8.0,
        '\u{AC00}'..='\u{D7A3}' => {
            if KOREAN.contains(c) {
                7.0
            } else {
                10.0
            }
        }
        // The first part of each table has what everybody uses.
        '\u{4E00}'..='\u{9FFF}' => match encoding {
            Gbk => known(SIMPLIFIED, matches!(first, 0xB0..=0xD7) && second >= 0xA1),
            Big5 => known(TRADITIONAL, matches!(first, 0xA4..=0xC6)),
            ShiftJis => known("", matches!(first, 0x88..=0x97)),
            EucJp => known("", matches!(first, 0xB0..=0xCF)),
            _ => 18.0,
        },
        _ => 18.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode;

    #[test]
    fn languages_tell_the_encoding() {
        let languages: &[(&str, &[&str])] = &[
            (
                "windows-1252",
                &[
                    "plain",
                    "Größe",
                    "¿Qué pasa? ¡Hola!",
                    "L’été dernier, j’ai mangé",
                    "Der Preis: 100 € – günstig",
                    "Copyright © 1998 – all rights reserved",
                    "Blåbærgrød på øen",
                    "Þetta er íslenska og það er gott mál",
                    "Español | Français | Português | Türkçe",
                    "René Müller, Søren Kierkegård, José Núñez",
                    "N° 5",
                    "ÜBER UNS",
                    "20°C ± 2",
                ],
            ),
            ("windows-1250", &["Vítejte na našich stránkách, příklad češtiny", "Zażółć gęślą jaźń"]),
            ("ISO-8859-2", &["Strona główna, wszystkie prawa zastrzeżone, świat, źródło"]),
            ("windows-1254", &["Ana sayfa, İletişim, Hakkımızda, ürünlerimiz, şarkı"]),
            ("windows-1257", &["Laipni lūdzam mūsu mājas lapā, šeit jūs atradīsiet"]),
            ("windows-1251", &["Главная страница", "НОВОСТИ", "Все права защищены © 2003"]),
            ("KOI8-U", &["Главная страница", "Добро пожаловать на наш сайт!"]),
            ("ISO-8859-5", &["Добро пожаловать на наш сайт!"]),
            ("IBM866", &["Файл не найден"]),
            ("windows-1253", &["Άρθρα και νέα"]),
            ("windows-1255", &["ברוכים הבאים לאתר שלנו"]),
            ("ISO-8859-8", &["ונלש רתאל םיאבה םיכורב"]),
            ("windows-1256", &["مرحبا بكم في موقعنا"]),
            ("windows-874", &["ยินดีต้อนรับสู่เว็บไซต์ของเรา"]),
            ("Shift_JIS", &["ようこそ、私のホームページへ", "会社概要", "今日の天気"]),
            ("EUC-JP", &["日本語のページ", "お問い合わせ"]),
            ("EUC-KR", &["대한민국 서울", "공지사항"]),
            ("GBK", &["欢迎光临我们的网站", "版权所有"]),
            ("Big5", &["歡迎光臨我們的網站", "公司簡介"]),
        ];
        for &(name, texts) in languages {
            let encoding = Encoding::from_label(name).unwrap();
            assert_eq!(encoding.name(), name);
            for text in texts {
                let bytes = encode(encoding, text, &mut |c, _| panic!("{name} has no {c}"));
                assert_eq!(guess(&bytes).name(), name, "{text}");
                let page = [b"<title>", &bytes[..], b"</title><p>abc"].concat();
                assert_eq!(guess(&page).name(), name, "{text} in a page");
            }
        }
    }

    #[test]
    fn new_and_broken_texts_are_left_alone() {
        assert_eq!(guess("これは文字実験です。".as_bytes()), Encoding::WINDOWS_1252);
        // Also if the last character is not complete yet.
        assert_eq!(guess(&"été".as_bytes()[..4]), Encoding::WINDOWS_1252);
        assert_eq!(guess(&[]), Encoding::WINDOWS_1252);
        let any: Vec<u8> = (0..60_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        guess(&any);
        (0..=255).for_each(|byte| _ = guess(&[byte]));
    }
}
