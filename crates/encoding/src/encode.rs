use crate::Encoding;
use crate::index::{BIG5, EUC_KR, GB18030, JIS0208, KATAKANA, SHIFT_JIS, SINGLE_BYTE, range_pointer};

/// Text as bytes of an encoding, or UTF-8 if that is only for reading. `replace`
/// writes something in ASCII for characters that the encoding does not have.
pub fn encode(encoding: Encoding, text: &str, replace: &mut dyn FnMut(char, &mut Vec<u8>)) -> Vec<u8> {
    let encoding = encoding.for_output();
    if encoding == Encoding::Utf8 {
        return text.as_bytes().to_vec();
    }
    let mut out = Vec::with_capacity(text.len());
    if encoding == Encoding::Iso2022Jp {
        iso_2022_jp(text, &mut out, replace);
        return out;
    }
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c as u8);
        } else if one(encoding, c, &mut out).is_none() {
            replace(c, &mut out);
        }
    }
    out
}

/// A row and a place in it, which start at some byte. Places from `gap` on are
/// `skip` bytes later.
fn pair(pointer: usize, row: usize, start: usize, gap: (usize, usize), out: &mut Vec<u8>) -> Option<()> {
    let (lead, trail) = (pointer / row + start, pointer % row);
    let skip = if trail < 0x3F { gap.0 } else { gap.1 };
    out.extend([u8::try_from(lead).ok()?, u8::try_from(trail + skip).ok()?]);
    Some(())
}

fn one(encoding: Encoding, c: char, out: &mut Vec<u8>) -> Option<()> {
    let code = u32::from(c);
    match encoding {
        Encoding::SingleByte(table) => {
            // The index covers all of them, so this looks only at one.
            let start = usize::from(table) * 128;
            let place = (0..128).find(|place| SINGLE_BYTE.get(start + place) == Some(c))?;
            out.push(0x80 + place as u8);
        }
        Encoding::UserDefined => {
            out.push(u8::try_from(code.checked_sub(0xF700)?).ok().filter(|b| *b >= 0x80)?)
        }
        Encoding::Gbk | Encoding::Gb18030 => return gb18030(encoding == Encoding::Gbk, c, out),
        Encoding::Big5 => return pair(BIG5.find(c)?, 157, 0x81, (0x40, 0x62), out),
        Encoding::EucKr => return pair(EUC_KR.find(c)?, 190, 0x81, (0x41, 0x41), out),
        Encoding::EucJp => match c {
            '¥' => out.push(0x5C),
            '‾' => out.push(0x7E),
            '｡'..='ﾟ' => out.extend([0x8E, (code - 0xFF61) as u8 + 0xA1]),
            _ => return pair(JIS0208.find(full_width(c))?, 94, 0xA1, (0xA1, 0xA1), out),
        },
        Encoding::ShiftJis => match c {
            '\u{80}' => out.push(0x80),
            '¥' => out.push(0x5C),
            '‾' => out.push(0x7E),
            '｡'..='ﾟ' => out.push((code - 0xFF61) as u8 + 0xA1),
            _ => {
                let pointer = SHIFT_JIS.find(full_width(c))?;
                let start = if pointer / 188 < 0x1F { 0x81 } else { 0xC1 };
                return pair(pointer, 188, start, (0x40, 0x41), out);
            }
        },
        _ => return None,
    }
    Some(())
}

/// The minus sign is only there in full width.
fn full_width(c: char) -> char {
    if c == '−' { '－' } else { c }
}

/// <https://encoding.spec.whatwg.org/#gb18030-encoder>
fn gb18030(is_gbk: bool, c: char, out: &mut Vec<u8>) -> Option<()> {
    // Characters that Unicode had no place for when they were encoded.
    let old = match c {
        '\u{E5E5}' => return None,
        '€' if is_gbk => {
            out.push(0x80);
            return Some(());
        }
        '\u{E78D}'..='\u{E793}' => 0xA6D9 + (u32::from(c) - 0xE78D),
        '\u{E794}' => 0xA6EC,
        '\u{E795}' => 0xA6ED,
        '\u{E796}' => 0xA6F3,
        '\u{E81E}' => 0xFE59,
        '\u{E826}' => 0xFE61,
        '\u{E82B}' => 0xFE66,
        '\u{E82C}' => 0xFE67,
        '\u{E832}' => 0xFE6D,
        '\u{E843}' => 0xFE7E,
        '\u{E854}' => 0xFE90,
        '\u{E864}' => 0xFEA0,
        _ => 0,
    };
    if old != 0 {
        out.extend((old as u16).to_be_bytes());
    } else if let Some(pointer) = GB18030.find(c) {
        return pair(pointer, 190, 0x81, (0x40, 0x41), out);
    } else if is_gbk {
        return None;
    } else {
        let pointer = range_pointer(c);
        let digits = [
            pointer / 12600 + 0x81,
            pointer / 1260 % 10 + 0x30,
            pointer / 10 % 126 + 0x81,
            pointer % 10 + 0x30,
        ];
        out.extend(digits.map(|digit| digit as u8));
    }
    Some(())
}

/// <https://encoding.spec.whatwg.org/#iso-2022-jp-encoder>
fn iso_2022_jp(text: &str, out: &mut Vec<u8>, replace: &mut dyn FnMut(char, &mut Vec<u8>)) {
    const ASCII: &[u8] = b"\x1B(B";
    const ROMAN: &[u8] = b"\x1B(J";
    const JIS0208_SET: &[u8] = b"\x1B$B";
    let mut set = ASCII;
    let mut switch = |to: &'static [u8], out: &mut Vec<u8>| {
        if std::mem::replace(&mut set, to) != to {
            out.extend(to);
        }
    };
    let mut is_roman = false;
    for c in text.chars() {
        let as_is = c.is_ascii() && !(is_roman && matches!(c, '\\' | '~'));
        match c {
            '\x0E' | '\x0F' | '\x1B' => {
                if !is_roman {
                    switch(ASCII, out);
                }
                replace('\u{FFFD}', out);
            }
            _ if as_is => {
                switch(if is_roman { ROMAN } else { ASCII }, out);
                out.push(c as u8);
            }
            _ if c.is_ascii() => {
                is_roman = false;
                switch(ASCII, out);
                out.push(c as u8);
            }
            '¥' | '‾' => {
                is_roman = true;
                switch(ROMAN, out);
                out.push(if c == '¥' { 0x5C } else { 0x7E });
            }
            _ => {
                let wide = match c {
                    '｡'..='ﾟ' => KATAKANA.get((u32::from(c) - 0xFF61) as usize).unwrap_or(c),
                    c => full_width(c),
                };
                match JIS0208.find(wide) {
                    Some(pointer) => {
                        is_roman = false;
                        switch(JIS0208_SET, out);
                        out.extend([(pointer / 94) as u8 + 0x21, (pointer % 94) as u8 + 0x21]);
                    }
                    None => {
                        if !is_roman {
                            switch(ASCII, out);
                        }
                        replace(c, out);
                    }
                }
            }
        }
    }
    switch(ASCII, out);
}
