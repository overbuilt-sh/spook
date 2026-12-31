//! Text encodings: <https://encoding.spec.whatwg.org/>

mod decode;
mod encode;
mod guess;
mod index;

pub use decode::Decoder;
pub use encode::encode;
pub use guess::guess;

/// <https://encoding.spec.whatwg.org/#names-and-labels>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf16Le,
    Utf16Be,
    Gbk,
    Gb18030,
    Big5,
    EucJp,
    Iso2022Jp,
    ShiftJis,
    EucKr,
    Replacement,
    UserDefined,
    /// One of [`SINGLE`].
    SingleByte(u8),
}

/// The encodings with a byte for every character, in the order of their table.
const SINGLE: [&str; 28] = [
    "IBM866",
    "ISO-8859-2",
    "ISO-8859-3",
    "ISO-8859-4",
    "ISO-8859-5",
    "ISO-8859-6",
    "ISO-8859-7",
    "ISO-8859-8",
    "ISO-8859-8-I",
    "ISO-8859-10",
    "ISO-8859-13",
    "ISO-8859-14",
    "ISO-8859-15",
    "ISO-8859-16",
    "KOI8-R",
    "KOI8-U",
    "macintosh",
    "windows-874",
    "windows-1250",
    "windows-1251",
    "windows-1252",
    "windows-1253",
    "windows-1254",
    "windows-1255",
    "windows-1256",
    "windows-1257",
    "windows-1258",
    "x-mac-cyrillic",
];

/// Each line has the name of an encoding and then its labels.
const LABELS: &str = include_str!("../data/labels.txt");

impl Encoding {
    pub const WINDOWS_1252: Self = Self::SingleByte(20);

    const MULTI: [Self; 12] = [
        Self::Utf8,
        Self::Utf16Le,
        Self::Utf16Be,
        Self::Gbk,
        Self::Gb18030,
        Self::Big5,
        Self::EucJp,
        Self::Iso2022Jp,
        Self::ShiftJis,
        Self::EucKr,
        Self::Replacement,
        Self::UserDefined,
    ];

    /// <https://encoding.spec.whatwg.org/#concept-encoding-get>
    pub fn from_label(label: &str) -> Option<Self> {
        let label = label.trim_matches(|c: char| c.is_ascii_whitespace()).to_ascii_lowercase();
        let name = LABELS.lines().find_map(|line| {
            let mut words = line.split(' ');
            let name = words.next()?;
            words.any(|known| known == label).then_some(name)
        })?;
        let single = || SINGLE.iter().position(|known| *known == name).map(|at| Self::SingleByte(at as u8));
        Self::MULTI.into_iter().find(|encoding| encoding.name() == name).or_else(single)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf16Le => "UTF-16LE",
            Self::Utf16Be => "UTF-16BE",
            Self::Gbk => "GBK",
            Self::Gb18030 => "gb18030",
            Self::Big5 => "Big5",
            Self::EucJp => "EUC-JP",
            Self::Iso2022Jp => "ISO-2022-JP",
            Self::ShiftJis => "Shift_JIS",
            Self::EucKr => "EUC-KR",
            Self::Replacement => "replacement",
            Self::UserDefined => "x-user-defined",
            Self::SingleByte(at) => SINGLE.get(usize::from(at)).copied().unwrap_or("windows-1252"),
        }
    }

    /// The encoding of what is sent back:
    /// <https://encoding.spec.whatwg.org/#get-an-output-encoding>
    #[must_use]
    pub fn for_output(self) -> Self {
        match self {
            Self::Utf16Le | Self::Utf16Be | Self::Replacement => Self::Utf8,
            encoding => encoding,
        }
    }

    /// All of a text, with U+FFFD for what is not valid.
    pub fn decode(self, bytes: &[u8]) -> String {
        Decoder::new(self, false).decode(bytes, true).unwrap_or_default()
    }
}

/// The encoding that a byte order mark at the start tells, and its length.
/// <https://encoding.spec.whatwg.org/#bom-sniff>
pub fn sniff(bytes: &[u8]) -> Option<(Encoding, usize)> {
    match bytes {
        [0xEF, 0xBB, 0xBF, ..] => Some((Encoding::Utf8, 3)),
        [0xFE, 0xFF, ..] => Some((Encoding::Utf16Be, 2)),
        [0xFF, 0xFE, ..] => Some((Encoding::Utf16Le, 2)),
        _ => None,
    }
}

/// Decodes a text whose byte order mark, if any, says more than anyone else.
/// <https://encoding.spec.whatwg.org/#decode>
pub fn decode(bytes: &[u8], fallback: Encoding) -> String {
    let (encoding, start) = sniff(bytes).unwrap_or((fallback, 0));
    encoding.decode(&bytes[start..])
}

/// The query of an address in the encoding of a document. Characters that it
/// does not have become references, which are in percent signs already:
/// <https://url.spec.whatwg.org/#string-percent-encode-after-encoding>
pub fn encode_query(encoding: Encoding, query: &str) -> Vec<u8> {
    encode(encoding, query, &mut |c, out| out.extend(format!("%26%23{}%3B", u32::from(c)).bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_have_encodings() {
        for line in LABELS.lines() {
            let mut words = line.split(' ');
            let name = words.next().unwrap();
            for label in words {
                assert_eq!(Encoding::from_label(label).unwrap().name(), name);
            }
        }
        assert_eq!(Encoding::from_label(" Latin1\n"), Some(Encoding::WINDOWS_1252));
        assert_eq!(Encoding::from_label("utf-7"), None);
    }

    #[test]
    fn texts_are_decoded() {
        for (label, bytes, text) in [
            ("shift_jis", &b"\x93\xFA\x96{\xB1"[..], "日本ｱ"),
            ("euc-jp", b"\xC6\xFC\xCB\xDC\x8E\xB1\x8F\xB0\xA1", "日本ｱ丂"),
            ("iso-2022-jp", b"a\x1B$BF|K\\\x1B(Bb", "a日本b"),
            ("gbk", b"\xC4\xE3\x80", "你€"),
            ("gb18030", b"\x81\x30\x81\x30\x90\x30\x81\x30", "\u{80}\u{10000}"),
            ("big5", b"\xA7A\x88\x62\x87\x45", "你Ê\u{304}𧉧"),
            ("euc-kr", b"\xC7\xD1a", "한a"),
            ("koi8-r", b"\xF2", "Р"),
            ("utf-16be", b"\xD8\x3D\xDE\x00\xD8\x00\0a\0", "😀\u{FFFD}a\u{FFFD}"),
            ("utf-8", b"\xF0\x9F\x98a\xE2\x82", "\u{FFFD}a\u{FFFD}"),
            ("x-user-defined", b"a\xFF", "a\u{F7FF}"),
            ("hz-gb-2312", b"abc", "\u{FFFD}"),
            // The second byte is not taken with the first if it is ASCII.
            ("shift_jis", b"\x81<", "\u{FFFD}<"),
            ("gb18030", b"\x81\x30<\x84", "\u{FFFD}0<\u{FFFD}"),
            ("iso-2022-jp", b"\x1B$", "\u{FFFD}$"),
        ] {
            let encoding = Encoding::from_label(label).unwrap();
            assert_eq!(encoding.decode(bytes), text, "{label}");
            // One byte at a time it is the same.
            let mut decoder = Decoder::new(encoding, false);
            let mut all = String::new();
            for byte in bytes {
                all += &decoder.decode(&[*byte], false).unwrap();
            }
            all += &decoder.decode(&[], true).unwrap();
            assert_eq!(all, text, "{label} in pieces");
        }
        assert_eq!(Decoder::new(Encoding::ShiftJis, true).decode(b"a\x81", true), None);
    }

    #[test]
    fn any_bytes_are_fine() {
        let mut seed = 1u32;
        let mut bytes = Vec::new();
        for _ in 0..60_000 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let byte = (seed >> 16) as u8;
            bytes.push(if seed >> 28 == 0 { b"\x1B$B(J"[usize::from(byte % 5)] } else { byte });
        }
        let singles = (0..=SINGLE.len() as u8).map(Encoding::SingleByte);
        for encoding in Encoding::MULTI.into_iter().chain(singles) {
            encoding.decode(&bytes);
        }
    }

    #[test]
    fn texts_are_encoded() {
        let text = "a日本ｱ你한¥−𧉧Р";
        for encoding in Encoding::MULTI {
            let bytes =
                encode(encoding, text, &mut |c, out| out.extend(format!("[{:x}]", u32::from(c)).bytes()));
            let back = encoding.for_output().decode(&bytes);
            assert!(back.starts_with('a') && !back.contains('\u{FFFD}'), "{encoding:?} {back}");
        }
        let html = |encoding, text: &str| {
            encode(encoding, text, &mut |c, out| out.extend(format!("&#{};", u32::from(c)).bytes()))
        };
        assert_eq!(html(Encoding::Iso2022Jp, "日a¥é"), b"\x1B$BF|\x1B(Ba\x1B(J\\&#233;\x1B(B");
        assert_eq!(html(Encoding::ShiftJis, "日−~"), b"\x93\xFA\x81|~");
        assert_eq!(html(Encoding::Gb18030, "\u{10000}\u{E5E5}\u{E78D}"), b"\x90\x30\x81\x30&#58853;\xA6\xD9");
        assert_eq!(html(Encoding::Gbk, "€\u{10000}"), b"\x80&#65536;");
        assert_eq!(html(Encoding::WINDOWS_1252, "é€日"), b"\xE9\x80&#26085;");
    }
}
