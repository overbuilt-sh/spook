use crate::Encoding;
use crate::index::{BIG5, EUC_KR, GB18030, Index, JIS0208, JIS0212, SINGLE_BYTE, range_char};

/// Turns bytes into text, which can come in pieces.
#[derive(Clone, Debug)]
pub struct Decoder {
    encoding: Encoding,
    fatal: bool,
    /// Bytes of a character that is not complete yet.
    rest: Vec<u8>,
    japanese: Japanese,
    /// Whether the replacement encoding had its only error.
    failed: bool,
}

/// What the next bytes are.
enum Step {
    Char(usize, char),
    /// Two characters for two bytes.
    Two(char, char),
    /// Takes a number of bytes without a character.
    Skip(usize),
    /// Not valid, along with so many bytes.
    Error(usize),
    /// The start of something.
    Incomplete,
}

use Step::{Char, Error, Incomplete, Skip, Two};

/// <https://encoding.spec.whatwg.org/#iso-2022-jp-decoder>
#[derive(Clone, Copy, Debug, Default)]
struct Japanese {
    set: Set,
    /// Whether anything came since the last escape sequence.
    is_new: bool,
}

#[derive(Clone, Copy, Debug, Default)]
enum Set {
    #[default]
    Ascii,
    Roman,
    Katakana,
    Jis0208,
}

impl Decoder {
    /// Errors end a `fatal` decoder. Others put U+FFFD in their place.
    pub fn new(encoding: Encoding, fatal: bool) -> Self {
        Self { encoding, fatal, rest: Vec::new(), japanese: Japanese::default(), failed: false }
    }

    /// Decodes a piece, or `None` if it is not valid and that is fatal. After
    /// the last piece, this can start with another text.
    pub fn decode(&mut self, bytes: &[u8], is_last: bool) -> Option<String> {
        let mut joined = std::mem::take(&mut self.rest);
        let bytes = if joined.is_empty() {
            bytes
        } else {
            joined.extend(bytes);
            &joined
        };
        let mut text = String::with_capacity(bytes.len());
        let result = match self.encoding {
            Encoding::Utf8 => self.utf8(bytes, is_last, &mut text),
            Encoding::Replacement => self.replacement(bytes, &mut text),
            _ => self.legacy(bytes, is_last, &mut text),
        };
        if is_last || result.is_none() {
            *self = Self::new(self.encoding, self.fatal);
        }
        result.map(|()| text)
    }

    fn error(&self, text: &mut String) -> Option<()> {
        text.push('\u{FFFD}');
        (!self.fatal).then_some(())
    }

    fn utf8(&mut self, bytes: &[u8], is_last: bool, text: &mut String) -> Option<()> {
        for chunk in bytes.utf8_chunks() {
            text.push_str(chunk.valid());
            let invalid = chunk.invalid();
            if invalid.is_empty() {
                continue;
            }
            let is_end = invalid.as_ptr_range().end == bytes.as_ptr_range().end;
            let is_incomplete = std::str::from_utf8(invalid).is_err_and(|error| error.error_len().is_none());
            if is_end && is_incomplete && !is_last {
                self.rest = invalid.to_vec();
            } else {
                self.error(text)?;
            }
        }
        Some(())
    }

    fn replacement(&mut self, bytes: &[u8], text: &mut String) -> Option<()> {
        if bytes.is_empty() || std::mem::replace(&mut self.failed, true) {
            Some(())
        } else {
            self.error(text)
        }
    }

    fn legacy(&mut self, bytes: &[u8], is_last: bool, text: &mut String) -> Option<()> {
        let mut at = 0;
        while at < bytes.len() {
            match self.step(&bytes[at..], is_last) {
                Char(length, c) => {
                    text.push(c);
                    at += length;
                }
                Two(first, second) => {
                    text.extend([first, second]);
                    at += 2;
                }
                Skip(length) => at += length,
                Error(length) => {
                    self.error(text)?;
                    at += length;
                }
                Incomplete if is_last => {
                    self.error(text)?;
                    break;
                }
                Incomplete => {
                    self.rest = bytes[at..].to_vec();
                    break;
                }
            }
        }
        Some(())
    }

    /// Looks at the next bytes, of which there is at least one.
    fn step(&mut self, bytes: &[u8], is_last: bool) -> Step {
        let first = bytes[0];
        let is_japanese = matches!(self.encoding, Encoding::Iso2022Jp);
        let is_wide = matches!(self.encoding, Encoding::Utf16Le | Encoding::Utf16Be);
        if first < 0x80 && !is_japanese && !is_wide {
            return Char(1, first.into());
        }
        match self.encoding {
            Encoding::Utf16Le => utf16(bytes, u16::from_le_bytes),
            Encoding::Utf16Be => utf16(bytes, u16::from_be_bytes),
            Encoding::Gbk | Encoding::Gb18030 => gb18030(bytes),
            Encoding::Big5 => big5(bytes),
            Encoding::EucJp => euc_jp(bytes),
            Encoding::Iso2022Jp => self.japanese.step(bytes, is_last),
            Encoding::ShiftJis => shift_jis(bytes),
            Encoding::EucKr => match (first, bytes.get(1)) {
                (0x81..=0xFE, None) => Incomplete,
                (0x81..=0xFE, Some(second @ 0x41..=0xFE)) => {
                    pair(&EUC_KR, number(first, 0x81, 190, *second, 0x41), *second)
                }
                (0x81..=0xFE, Some(second)) => wrong_pair(*second),
                _ => Error(1),
            },
            Encoding::UserDefined => Char(1, char::from_u32(0xF700 + u32::from(first)).unwrap_or('\u{FFFD}')),
            Encoding::SingleByte(table) => {
                let found = SINGLE_BYTE.get(usize::from(table) * 128 + usize::from(first - 0x80));
                found.map_or(Error(1), |c| Char(1, c))
            }
            Encoding::Utf8 | Encoding::Replacement => Error(1),
        }
    }
}

/// The first character and its length, if it is one.
pub fn first(encoding: Encoding, bytes: &[u8]) -> Option<(usize, char)> {
    match Decoder::new(encoding, false).step(bytes, true) {
        Char(length, c) => Some((length, c)),
        _ => None,
    }
}

/// The pointer for two bytes.
fn number(lead: u8, first: usize, row: usize, trail: u8, offset: usize) -> usize {
    (usize::from(lead) - first) * row + usize::from(trail) - offset
}

/// The second byte only belongs to an error if it is not ASCII.
fn wrong_pair(second: u8) -> Step {
    Error(if second.is_ascii() { 1 } else { 2 })
}

fn pair(index: &Index, pointer: usize, second: u8) -> Step {
    index.get(pointer).map_or_else(|| wrong_pair(second), |c| Char(2, c))
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Step {
    let read = |at: usize| Some(unit([*bytes.get(at)?, *bytes.get(at + 1)?]));
    let Some(first) = read(0) else { return Incomplete };
    match first {
        0xD800..=0xDBFF => match read(2) {
            None => Incomplete,
            Some(second @ 0xDC00..=0xDFFF) => {
                let code = 0x10000 + (u32::from(first - 0xD800) << 10) + u32::from(second - 0xDC00);
                char::from_u32(code).map_or(Error(4), |c| Char(4, c))
            }
            Some(_) => Error(2),
        },
        first => char::from_u32(first.into()).map_or(Error(2), |c| Char(2, c)),
    }
}

/// <https://encoding.spec.whatwg.org/#gb18030-decoder>
fn gb18030(bytes: &[u8]) -> Step {
    let first = match bytes[0] {
        0x80 => return Char(1, '€'),
        0xFF => return Error(1),
        first => first,
    };
    let second = match bytes.get(1) {
        None => return Incomplete,
        Some(second @ 0x30..=0x39) => *second,
        Some(second @ (0x40..=0x7E | 0x80..=0xFE)) => {
            let offset = if *second < 0x7F { 0x40 } else { 0x41 };
            return pair(&GB18030, number(first, 0x81, 190, *second, offset), *second);
        }
        Some(second) => return wrong_pair(*second),
    };
    match (bytes.get(2), bytes.get(3)) {
        (None, _) | (Some(0x81..=0xFE), None) => Incomplete,
        (Some(third @ 0x81..=0xFE), Some(fourth @ 0x30..=0x39)) => {
            let digit = |byte: u8, start: u8| u32::from(byte - start);
            let pointer = ((digit(first, 0x81) * 10 + digit(second, 0x30)) * 126 + digit(*third, 0x81)) * 10
                + digit(*fourth, 0x30);
            range_char(pointer).map_or(Error(4), |c| Char(4, c))
        }
        _ => Error(1),
    }
}

/// <https://encoding.spec.whatwg.org/#big5-decoder>
fn big5(bytes: &[u8]) -> Step {
    let first = bytes[0];
    if !(0x81..=0xFE).contains(&first) {
        return Error(1);
    }
    match bytes.get(1) {
        None => Incomplete,
        Some(second @ (0x40..=0x7E | 0xA1..=0xFE)) => {
            let offset = if *second < 0x7F { 0x40 } else { 0x62 };
            match number(first, 0x81, 157, *second, offset) {
                1133 => Two('Ê', '\u{304}'),
                1135 => Two('Ê', '\u{30C}'),
                1164 => Two('ê', '\u{304}'),
                1166 => Two('ê', '\u{30C}'),
                pointer => pair(&BIG5, pointer, *second),
            }
        }
        Some(second) => wrong_pair(*second),
    }
}

/// <https://encoding.spec.whatwg.org/#euc-jp-decoder>
fn euc_jp(bytes: &[u8]) -> Step {
    let first = bytes[0];
    if !matches!(first, 0x8E | 0x8F | 0xA1..=0xFE) {
        return Error(1);
    }
    let Some(second) = bytes.get(1).copied() else { return Incomplete };
    match (first, second) {
        (0x8E, 0xA1..=0xDF) => Char(2, katakana(second - 0xA1)),
        (0x8F, 0xA1..=0xFE) => match bytes.get(2).copied() {
            None => Incomplete,
            Some(third) => {
                let is_valid = (0xA1..=0xFE).contains(&third);
                let found = is_valid.then(|| JIS0212.get(number(second, 0xA1, 94, third, 0xA1))).flatten();
                found.map_or(Error(if third.is_ascii() { 2 } else { 3 }), |c| Char(3, c))
            }
        },
        (0xA1..=0xFE, 0xA1..=0xFE) => pair(&JIS0208, number(first, 0xA1, 94, second, 0xA1), second),
        _ => wrong_pair(second),
    }
}

/// Half as wide as others.
fn katakana(number: u8) -> char {
    char::from_u32(0xFF61 + u32::from(number)).unwrap_or('\u{FFFD}')
}

/// <https://encoding.spec.whatwg.org/#shift_jis-decoder>
fn shift_jis(bytes: &[u8]) -> Step {
    let first = bytes[0];
    let start = match first {
        0x80 => return Char(1, '\u{80}'),
        0xA1..=0xDF => return Char(1, katakana(first - 0xA1)),
        0x81..=0x9F => 0x81,
        0xE0..=0xFC => 0xC1,
        _ => return Error(1),
    };
    match bytes.get(1).copied() {
        None => Incomplete,
        Some(second @ (0x40..=0x7E | 0x80..=0xFC)) => {
            let offset = if second < 0x7F { 0x40 } else { 0x41 };
            match number(first, start, 188, second, offset) {
                // For characters that users make up.
                pointer @ 8836..=10715 => {
                    Char(2, char::from_u32(0xE000 - 8836 + pointer as u32).unwrap_or('\u{FFFD}'))
                }
                pointer => pair(&JIS0208, pointer, second),
            }
        }
        Some(second) => wrong_pair(second),
    }
}

impl Japanese {
    fn step(&mut self, bytes: &[u8], is_last: bool) -> Step {
        let first = bytes[0];
        if first == 0x1B {
            return self.escape(bytes, is_last);
        }
        self.is_new = false;
        match (self.set, first) {
            (Set::Roman, 0x5C) => Char(1, '¥'),
            (Set::Roman, 0x7E) => Char(1, '‾'),
            (Set::Ascii | Set::Roman, 0x0E | 0x0F) => Error(1),
            (Set::Ascii | Set::Roman, 0x00..=0x7F) => Char(1, first.into()),
            (Set::Katakana, 0x21..=0x5F) => Char(1, katakana(first - 0x21)),
            (Set::Jis0208, 0x21..=0x7E) => match bytes.get(1).copied() {
                None => Incomplete,
                Some(0x1B) => Error(1),
                Some(second @ 0x21..=0x7E) => {
                    let found = JIS0208.get(number(first, 0x21, 94, second, 0x21));
                    found.map_or(Error(2), |c| Char(2, c))
                }
                Some(_) => Error(2),
            },
            _ => Error(1),
        }
    }

    fn escape(&mut self, bytes: &[u8], is_last: bool) -> Step {
        let set = match bytes {
            [_, b'(', b'B', ..] => Set::Ascii,
            [_, b'(', b'J', ..] => Set::Roman,
            [_, b'(', b'I', ..] => Set::Katakana,
            [_, b'$', b'@' | b'B', ..] => Set::Jis0208,
            [_] | [_, b'(' | b'$'] if !is_last => return Incomplete,
            _ => {
                self.is_new = false;
                return Error(1);
            }
        };
        self.set = set;
        // Two in a row could hide something.
        if std::mem::replace(&mut self.is_new, true) { Error(3) } else { Skip(3) }
    }
}
