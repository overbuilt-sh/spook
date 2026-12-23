//! Offsets in text. Scripts count UTF-16 units, but documents store UTF-8.

pub fn length(text: &str) -> u32 {
    if text.is_ascii() { text.len() as u32 } else { text.encode_utf16().count() as u32 }
}

/// The byte that a unit starts at, or that of its character if the unit is the
/// second half of one.
pub fn byte(text: &str, offset: u32) -> usize {
    if text.is_ascii() {
        return (offset as usize).min(text.len());
    }
    let mut units = 0;
    for (at, c) in text.char_indices() {
        if units + c.len_utf16() as u32 > offset {
            return at;
        }
        units += c.len_utf16() as u32;
    }
    text.len()
}

/// `count` units from `offset` on. Half characters become U+FFFD.
pub fn slice(text: &str, offset: u32, count: u32) -> String {
    if text.is_ascii() {
        let start = byte(text, offset);
        return text[start..(start + count as usize).min(text.len())].to_owned();
    }
    let units: Vec<u16> = text.encode_utf16().skip(offset as usize).take(count as usize).collect();
    String::from_utf16_lossy(&units)
}

/// Puts `data` in place of `count` units.
pub fn replace(text: &str, offset: u32, count: u32, data: &str) -> String {
    let after = offset.saturating_add(count);
    [&slice(text, 0, offset), data, &slice(text, after, u32::MAX - after)].concat()
}
