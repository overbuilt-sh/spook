//! <https://encoding.spec.whatwg.org/#indexes>

use std::collections::HashMap;
use std::sync::OnceLock;

/// Characters by their number in a legacy encoding, called pointer. Each has as
/// many bytes in the file as it needs; 0 stands for none.
pub struct Index {
    data: &'static [u8],
    width: usize,
    pointers: OnceLock<HashMap<char, u16>>,
    /// Whether a character can be encoded with this pointer.
    is_used: fn(char, usize) -> bool,
}

const fn index(data: &'static [u8], width: usize, is_used: fn(char, usize) -> bool) -> Index {
    Index { data, width, pointers: OnceLock::new(), is_used }
}

pub static BIG5: Index = index(include_bytes!("../data/big5.bin"), 3, |c, pointer| {
    // Not Hong Kong's additions. Of these, the second ones count.
    let is_first = pointer < 5500 && matches!(c, '═' | '╞' | '╡' | '╪' | '十' | '卅');
    pointer >= (0xA1 - 0x81) * 157 && !is_first
});
pub static EUC_KR: Index = index(include_bytes!("../data/euc-kr.bin"), 2, |_, _| true);
pub static GB18030: Index = index(include_bytes!("../data/gb18030.bin"), 2, |_, _| true);
pub static JIS0208: Index = index(include_bytes!("../data/jis0208.bin"), 2, |_, _| true);
pub static JIS0212: Index = index(include_bytes!("../data/jis0212.bin"), 2, |_, _| true);
pub static KATAKANA: Index = index(include_bytes!("../data/iso-2022-jp-katakana.bin"), 2, |_, _| true);
/// `JIS0208` as Shift_JIS writes it.
pub static SHIFT_JIS: Index =
    index(include_bytes!("../data/jis0208.bin"), 2, |_, pointer| !(8272..=8835).contains(&pointer));
/// 128 for each encoding.
pub static SINGLE_BYTE: Index = index(include_bytes!("../data/single-byte.bin"), 2, |_, _| true);

static RANGES: &[u8] = include_bytes!("../data/gb18030-ranges.bin");

impl Index {
    pub fn get(&self, pointer: usize) -> Option<char> {
        let start = pointer.checked_mul(self.width)?;
        let bytes = self.data.get(start..start + self.width)?;
        let code = bytes.iter().rev().fold(0, |code, byte| code << 8 | u32::from(*byte));
        char::from_u32(code).filter(|_| code != 0)
    }

    pub fn find(&self, c: char) -> Option<usize> {
        let pointers = self.pointers.get_or_init(|| {
            let mut pointers = HashMap::new();
            for pointer in 0..self.data.len() / self.width {
                if let Some(c) = self.get(pointer).filter(|c| (self.is_used)(*c, pointer)) {
                    pointers.entry(c).or_insert(pointer as u16);
                }
            }
            pointers
        });
        pointers.get(&c).map(|pointer| usize::from(*pointer))
    }
}

/// Where the ranges start: pointers and characters.
fn ranges() -> impl DoubleEndedIterator<Item = (u32, u32)> {
    let number = |bytes: &[u8]| bytes.iter().rev().fold(0, |number, byte| number << 8 | u32::from(*byte));
    RANGES.as_chunks::<8>().0.iter().map(move |pair| (number(&pair[..4]), number(&pair[4..])))
}

/// <https://encoding.spec.whatwg.org/#index-gb18030-ranges-code-point>
pub fn range_char(pointer: u32) -> Option<char> {
    if (39420..189_000).contains(&pointer) || pointer > 1_237_575 {
        return None;
    }
    if pointer == 7457 {
        return Some('\u{E7C7}');
    }
    let (start, code) = ranges().rfind(|(start, _)| *start <= pointer)?;
    char::from_u32(code + pointer - start)
}

/// <https://encoding.spec.whatwg.org/#index-gb18030-ranges-pointer>
pub fn range_pointer(c: char) -> u32 {
    if c == '\u{E7C7}' {
        return 7457;
    }
    let code = u32::from(c);
    ranges().rfind(|(_, start)| *start <= code).map_or(0, |(pointer, start)| pointer + code - start)
}
