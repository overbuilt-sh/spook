//! <https://html.spec.whatwg.org/multipage/parsing.html#character-reference-state>

use std::sync::OnceLock;

/// Every name with its code points, sorted by name:
/// <https://html.spec.whatwg.org/entities.json>
const NAMES: &str = include_str!("entities.txt");
const LONGEST_NAME: usize = 32;

fn names() -> &'static [(&'static str, String)] {
    static TABLE: OnceLock<Vec<(&'static str, String)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let line = |line: &'static str| {
            let mut parts = line.split(' ');
            let name = parts.next()?;
            let text = parts.filter_map(|p| char::from_u32(u32::from_str_radix(p, 16).ok()?)).collect();
            Some((name, text))
        };
        NAMES.lines().filter_map(line).collect()
    })
}

/// Windows-1252 meanings of the C1 range, indexed from 0x80.
pub const C1: [u32; 32] = [
    0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152,
    0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161,
    0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
];

/// The text of a name such as "amp;".
pub fn named(name: &str) -> Option<&'static str> {
    let index = names().binary_search_by(|(known, _)| (*known).cmp(name)).ok()?;
    Some(&names()[index].1)
}

pub fn decode(input: &str, in_attribute: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        match reference(rest, in_attribute) {
            Some((text, used)) => {
                out.push_str(&text);
                rest = &rest[used..];
            }
            None => out.push('&'),
        }
    }
    out.push_str(rest);
    out
}

/// Decodes the reference at the start of `rest` (just past the ampersand),
/// returning its text and how many bytes it used.
fn reference(rest: &str, in_attribute: bool) -> Option<(String, usize)> {
    if let Some(number) = rest.strip_prefix('#') {
        return numeric(number).map(|(c, used)| (c.to_string(), used + 1));
    }
    let bytes = rest.as_bytes();
    let length = bytes.iter().take(LONGEST_NAME).take_while(|b| b.is_ascii_alphanumeric()).count();
    let longest = length + usize::from(bytes.get(length) == Some(&b';'));
    // Some names also work without a semicolon.
    let (text, used) = (2..=longest).rev().find_map(|end| Some((named(&rest[..end])?, end)))?;
    let next = bytes.get(used);
    let is_complete = bytes[used - 1] == b';';
    if in_attribute && !is_complete && next.is_some_and(|b| *b == b'=' || b.is_ascii_alphanumeric()) {
        return None;
    }
    Some((text.to_owned(), used))
}

fn numeric(rest: &str) -> Option<(char, usize)> {
    let hex = rest.starts_with(['x', 'X']);
    let (radix, prefix) = if hex { (16, 1) } else { (10, 0) };
    let digits = rest[prefix..].bytes().take_while(|b| (*b as char).is_digit(radix)).count();
    if digits == 0 {
        return None;
    }
    let mut end = prefix + digits;
    let code = rest[prefix..end]
        .chars()
        .fold(0u32, |code, c| code.saturating_mul(radix).saturating_add(c.to_digit(radix).unwrap_or(0)));
    if rest[end..].starts_with(';') {
        end += 1;
    }
    let code = match code {
        0 => 0xFFFD,
        0x80..=0x9F => C1[(code - 0x80) as usize],
        _ => code,
    };
    Some((char::from_u32(code).unwrap_or('\u{FFFD}'), end))
}
