use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

/// An immutable sequence of UTF-16 code units.
///
/// Stored one byte per unit when every unit fits in Latin-1. That form is
/// canonical: `Utf16` always has at least one unit above 0xFF, so equal strings
/// have equal representations.
#[derive(Clone, PartialEq, Eq)]
pub enum JsString {
    Latin1(Rc<[u8]>),
    Utf16(Rc<[u16]>),
}

/// Where the first unit is that fits. This looks at many of them at once.
fn position<T: Copy>(units: &[T], fits: impl Fn(T) -> bool) -> Option<usize> {
    let chunks = units.chunks_exact(16);
    let clear = chunks.take_while(|chunk| !chunk.iter().fold(false, |any, unit| any | fits(*unit))).count();
    let start = 16 * clear;
    units[start..].iter().position(|unit| fits(*unit)).map(|offset| start + offset)
}

impl JsString {
    pub fn empty() -> Self {
        Self::Latin1(Rc::from([]))
    }

    pub fn from_latin1(bytes: &[u8]) -> Self {
        Self::Latin1(Rc::from(bytes))
    }

    /// Lets `write` fill a one-byte string of a known length, which needs no copy
    /// after that. `None` if it finds out that it cannot.
    pub fn write_latin1(len: usize, write: impl FnOnce(&mut [u8]) -> Option<()>) -> Option<Self> {
        let mut text: Rc<[u8]> = std::iter::repeat_n(0, len).collect();
        write(Rc::get_mut(&mut text)?)?;
        Some(Self::Latin1(text))
    }

    pub fn from_units(units: &[u16]) -> Self {
        if units.iter().all(|u| *u <= 0xFF) {
            Self::Latin1(units.iter().map(|u| *u as u8).collect())
        } else {
            Self::Utf16(Rc::from(units))
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Latin1(s) => s.len(),
            Self::Utf16(s) => s.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_latin1(&self) -> bool {
        matches!(self, Self::Latin1(_))
    }

    /// The code unit at `index`, if in range.
    pub fn at(&self, index: usize) -> Option<u16> {
        match self {
            Self::Latin1(s) => s.get(index).map(|b| u16::from(*b)),
            Self::Utf16(s) => s.get(index).copied(),
        }
    }

    pub fn units(&self) -> impl DoubleEndedIterator<Item = u16> + '_ {
        (0..self.len()).map(|i| self.at(i).unwrap_or(0))
    }

    pub fn to_units(&self) -> Vec<u16> {
        match self {
            Self::Latin1(s) => s.iter().map(|b| u16::from(*b)).collect(),
            Self::Utf16(s) => s.to_vec(),
        }
    }

    /// The code point starting at `index` and how many units it takes.
    /// A lone surrogate is returned as itself.
    pub fn code_point_at(&self, index: usize) -> Option<(u32, usize)> {
        let first = self.at(index)?;
        if (0xD800..0xDC00).contains(&first)
            && let Some(second @ 0xDC00..=0xDFFF) = self.at(index + 1)
        {
            let high = u32::from(first) - 0xD800;
            return Some((0x10000 + (high << 10) + (u32::from(second) - 0xDC00), 2));
        }
        Some((u32::from(first), 1))
    }

    pub fn code_points(&self) -> impl Iterator<Item = u32> + '_ {
        let mut index = 0;
        std::iter::from_fn(move || {
            let (point, size) = self.code_point_at(index)?;
            index += size;
            Some(point)
        })
    }

    /// The units in `start..end`, clamped to the string.
    pub fn slice(&self, start: usize, end: usize) -> Self {
        let end = end.min(self.len());
        let start = start.min(end);
        if start == 0 && end == self.len() {
            return self.clone();
        }
        match self {
            Self::Latin1(s) => Self::Latin1(Rc::from(&s[start..end])),
            Self::Utf16(s) => Self::from_units(&s[start..end]),
        }
    }

    pub fn starts_with_at(&self, needle: &Self, at: usize) -> bool {
        if at + needle.len() > self.len() {
            return false;
        }
        match (self, needle) {
            (Self::Latin1(s), Self::Latin1(n)) => s[at..at + n.len()] == n[..],
            (Self::Utf16(s), Self::Utf16(n)) => s[at..at + n.len()] == n[..],
            _ => needle.units().enumerate().all(|(i, u)| self.at(at + i) == Some(u)),
        }
    }

    pub fn index_of(&self, needle: &Self, from: usize) -> Option<usize> {
        if needle.is_empty() {
            return (from <= self.len()).then_some(from);
        }
        let last = self.len().checked_sub(needle.len())?;
        if self.is_latin1() && !needle.is_latin1() {
            return None;
        }
        let first = needle.at(0)?;
        let mut at = from;
        while at <= last {
            // Skip quickly to the next place the first unit occurs.
            let offset = match self {
                Self::Latin1(s) => s[at..=last].iter().position(|b| u16::from(*b) == first),
                Self::Utf16(s) => s[at..=last].iter().position(|u| *u == first),
            }?;
            at += offset;
            if self.starts_with_at(needle, at) {
                return Some(at);
            }
            at += 1;
        }
        None
    }

    pub fn last_index_of(&self, needle: &Self, from: usize) -> Option<usize> {
        let last = self.len().checked_sub(needle.len())?.min(from);
        (0..=last).rev().find(|at| self.starts_with_at(needle, *at))
    }

    pub fn is_well_formed(&self) -> bool {
        self.code_points().all(|c| char::from_u32(c).is_some())
    }

    /// Where the next unit from `start` on is that JSON escapes in a string:
    /// a control character, a quote or a backslash. Its length if there is none.
    pub fn next_escaped(&self, start: usize) -> usize {
        let next = match self {
            Self::Latin1(s) => position(&s[start..], |b| b < 0x20 || b == b'"' || b == b'\\'),
            Self::Utf16(s) => position(&s[start..], |u| u < 0x20 || u == 0x22 || u == 0x5C),
        };
        next.map_or(self.len(), |offset| start + offset)
    }

    /// Whether `other` is what is in a range of this.
    pub fn is_at(&self, range: Range<usize>, other: &Self) -> bool {
        match (self, other) {
            (Self::Latin1(all), Self::Latin1(other)) => all.get(range) == Some(&**other),
            (Self::Utf16(all), Self::Utf16(other)) => all.get(range) == Some(&**other),
            (Self::Utf16(all), Self::Latin1(other)) => all.get(range).is_some_and(|part| {
                part.len() == other.len() && part.iter().zip(&**other).all(|(a, b)| *a == u16::from(*b))
            }),
            (Self::Latin1(_), Self::Utf16(_)) => false,
        }
    }

    /// Compares against ASCII text without allocating.
    pub fn is(&self, ascii: &str) -> bool {
        matches!(self, Self::Latin1(s) if **s == *ascii.as_bytes())
    }

    /// The value as an array index: a canonical decimal below 2^32 - 1.
    pub fn as_index(&self) -> Option<u32> {
        let Self::Latin1(s) = self else { return None };
        if s.is_empty() || s.len() > 10 || (s[0] == b'0' && s.len() > 1) {
            return None;
        }
        let mut value = 0u64;
        for b in s.iter() {
            if !b.is_ascii_digit() {
                return None;
            }
            value = value * 10 + u64::from(b - b'0');
        }
        u32::try_from(value).ok().filter(|v| *v != u32::MAX)
    }
}

impl From<&str> for JsString {
    fn from(s: &str) -> Self {
        if s.is_ascii() {
            return Self::from_latin1(s.as_bytes());
        }
        Self::from_units(&s.encode_utf16().collect::<Vec<_>>())
    }
}

/// Source text has to be a `str`, so lone surrogates in it are replaced by the
/// characters from here on.
const SURROGATE_STAND_INS: u32 = 0x10_F800;

/// The string as source text, and whether it has stand-ins for lone surrogates.
pub fn encode_source(text: &JsString) -> (String, bool) {
    if let JsString::Latin1(bytes) = text
        && let Ok(ascii) = str::from_utf8(bytes)
        && ascii.is_ascii()
    {
        return (ascii.to_owned(), false);
    }
    let has_surrogates = !text.is_well_formed();
    let stand_in = |surrogate: u32| surrogate - 0xD800 + SURROGATE_STAND_INS;
    let chars = text.code_points().map(|p| char::from_u32(p).or_else(|| char::from_u32(stand_in(p))));
    (chars.map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect(), has_surrogates)
}

/// Puts lone surrogates back into a piece of source text.
pub fn decode_source(text: &JsString) -> JsString {
    let mut out = StringBuilder::new();
    for point in text.code_points() {
        match point.checked_sub(SURROGATE_STAND_INS) {
            Some(offset) => out.push_code_point(0xD800 + offset),
            None => out.push_code_point(point),
        }
    }
    out.finish()
}

/// Lone surrogates become U+FFFD.
impl From<&JsString> for String {
    fn from(text: &JsString) -> Self {
        match text {
            // Nearly all are ASCII, which only has to be copied.
            JsString::Latin1(bytes) => match str::from_utf8(bytes) {
                Ok(ascii) if ascii.is_ascii() => ascii.to_owned(),
                _ => bytes.iter().map(|byte| char::from(*byte)).collect(),
            },
            JsString::Utf16(units) => Self::from_utf16_lossy(units),
        }
    }
}

impl fmt::Display for JsString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from(self))
    }
}

impl fmt::Debug for JsString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

impl Hash for JsString {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Latin1(s) => state.write(s),
            Self::Utf16(s) => s.iter().for_each(|u| state.write_u16(*u)),
        }
    }
}

/// Compares by code unit.
impl Ord for JsString {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Latin1(a), Self::Latin1(b)) => a.cmp(b),
            _ => self.units().cmp(other.units()),
        }
    }
}

impl PartialOrd for JsString {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Builds a [`JsString`], staying in the one-byte form as long as it can.
#[derive(Clone, Debug)]
pub enum StringBuilder {
    Latin1(Vec<u8>),
    Utf16(Vec<u16>),
}

impl Default for StringBuilder {
    fn default() -> Self {
        Self::Latin1(Vec::new())
    }
}

impl StringBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Latin1(s) => s.len(),
            Self::Utf16(s) => s.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn widen(&mut self) -> &mut Vec<u16> {
        if let Self::Latin1(s) = self {
            *self = Self::Utf16(s.iter().map(|b| u16::from(*b)).collect());
        }
        match self {
            Self::Utf16(s) => s,
            Self::Latin1(_) => unreachable!("just widened"),
        }
    }

    pub fn push_unit(&mut self, unit: u16) {
        match self {
            Self::Latin1(s) if unit <= 0xFF => s.push(unit as u8),
            _ => self.widen().push(unit),
        }
    }

    pub fn push_code_point(&mut self, point: u32) {
        match u16::try_from(point) {
            Ok(unit) => self.push_unit(unit),
            Err(_) => {
                let offset = point - 0x10000;
                self.push_unit(0xD800 + (offset >> 10) as u16);
                self.push_unit(0xDC00 + (offset & 0x3FF) as u16);
            }
        }
    }

    pub fn push_str(&mut self, s: &str) {
        match self {
            Self::Latin1(out) if s.is_ascii() => out.extend_from_slice(s.as_bytes()),
            _ => s.chars().for_each(|c| self.push_code_point(u32::from(c))),
        }
    }

    pub fn push(&mut self, s: &JsString) {
        self.push_range(s, 0, s.len());
    }

    /// Appends the units of `s` in `start..end`, which must be in range.
    pub fn push_range(&mut self, s: &JsString, start: usize, end: usize) {
        match (&mut *self, s) {
            (Self::Latin1(out), JsString::Latin1(s)) => out.extend_from_slice(&s[start..end]),
            (Self::Utf16(out), JsString::Latin1(s)) => {
                out.extend(s[start..end].iter().map(|b| u16::from(*b)));
            }
            (_, JsString::Utf16(s)) => self.widen().extend_from_slice(&s[start..end]),
        }
    }

    pub fn finish(self) -> JsString {
        match self {
            Self::Latin1(s) => JsString::Latin1(Rc::from(s)),
            Self::Utf16(s) => JsString::from_units(&s),
        }
    }
}
