//! What signs are like by themselves:
//! <https://w3c.github.io/mathml-core/#operator-dictionary>

/// Where a sign is among what it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Infix,
    Prefix,
    Postfix,
}

/// What a sign does if its element does not say so.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entry {
    /// The space before and after it, in ems.
    pub space: [f32; 2],
    pub stretchy: bool,
    pub symmetric: bool,
    pub large: bool,
    pub movable: bool,
}

const THIN: f32 = 1.0 / 6.0;
const MEDIUM: f32 = 2.0 / 9.0;
const THICK: f32 = 5.0 / 18.0;

/// For signs that nothing is known about.
pub const DEFAULT: Entry =
    Entry { space: [THICK; 2], stretchy: false, symmetric: false, large: false, movable: false };

/// ASCII signs of two letters.
const PAIRS: [&str; 18] = [
    "!!", "!=", "&&", "**", "*=", "++", "+=", "--", "-=", "->", "//", "/=", ":=", "<=", "<>", "==", ">=",
    "||",
];

/// The first and the last of ranges of signs. The lower 14 bits are the letter
/// and its form, and the upper 4 the kind of sign.
const SIGNS: [(u16, u16); 225] = [
    (0x8025, 0x8025),
    (0x802a, 0x802a),
    (0x402b, 0x402b),
    (0x402d, 0x402d),
    (0x802e, 0x802e),
    (0xc02f, 0xc02f),
    (0x803f, 0x8040),
    (0xc05c, 0xc05c),
    (0x805e, 0x805e),
    (0xc05f, 0xc05f),
    (0x40b1, 0x40b1),
    (0x80b7, 0x80b7),
    (0x80d7, 0x80d7),
    (0x40f7, 0x40f7),
    (0x4322, 0x4322),
    (0x8323, 0x8323),
    (0x832e, 0x832e),
    (0x8422, 0x8422),
    (0x8443, 0x8443),
    (0x4444, 0x4444),
    (0xc461, 0xc464),
    (0x590, 0x595),
    (0x59a, 0x5ae),
    (0x5b0, 0x5b5),
    (0x5b9, 0x5b9),
    (0x5bc, 0x5d5),
    (0x5da, 0x5f0),
    (0x5f3, 0x5ff),
    (0xc606, 0xc606),
    (0x4612, 0x4616),
    (0x8617, 0x8619),
    (0x4627, 0x462a),
    (0x4636, 0x4636),
    (0x4638, 0x4638),
    (0x8640, 0x8640),
    (0x468c, 0x468e),
    (0x4693, 0x4696),
    (0x8697, 0x8697),
    (0x4698, 0x4698),
    (0x8699, 0x869b),
    (0x469d, 0x469f),
    (0x86a0, 0x86a1),
    (0x86ba, 0x86ba),
    (0x46bb, 0x46bd),
    (0x86c4, 0x86c7),
    (0x86c9, 0x86cc),
    (0x46ce, 0x46cf),
    (0x46d2, 0x46d3),
    (0x8705, 0x8706),
    (0xb94, 0xb94),
    (0x4b95, 0x4b97),
    (0xb99, 0xb99),
    (0xb9b, 0xba1),
    (0xba5, 0xba6),
    (0xba8, 0xbaf),
    (0xbb1, 0xbb1),
    (0xbb3, 0xbb3),
    (0xbb5, 0xbb5),
    (0xbb8, 0xbb8),
    (0xbba, 0xbbe),
    (0x8bcb, 0x8bcb),
    (0x8bcd, 0x8bcd),
    (0xbf0, 0xbf1),
    (0xbf4, 0xbff),
    (0xd00, 0xd20),
    (0xd34, 0xd37),
    (0xd42, 0xd75),
    (0xd7c, 0xd7f),
    (0x4db8, 0x4db8),
    (0x4dbc, 0x4dbc),
    (0x4dc4, 0x4dc5),
    (0x8dc6, 0x8dc8),
    (0x8dd4, 0x8dd7),
    (0x8de2, 0x8de2),
    (0x4df5, 0x4dfb),
    (0x8e1d, 0x8e1e),
    (0x4e1f, 0x4e2e),
    (0x8e2f, 0x8e37),
    (0x4e38, 0x4e3a),
    (0x8e3b, 0x8e3d),
    (0x4e3e, 0x4e3e),
    (0x8e3f, 0x8e3f),
    (0x4e40, 0x4e4f),
    (0x8e50, 0x8e50),
    (0x4e51, 0x4e63),
    (0x8e64, 0x8e65),
    (0x4edb, 0x4edb),
    (0x8edc, 0x8edd),
    (0x4ef6, 0x4ef6),
    (0x4efb, 0x4efb),
    (0x4efd, 0x4efd),
    (0x8efe, 0x8efe),
    (0xf04, 0xf07),
    (0xf0c, 0xf11),
    (0xf30, 0xf3e),
    (0xf40, 0xf4c),
    (0xf60, 0xf65),
    (0xf6a, 0xf6d),
    (0xf70, 0xf73),
    (0xf7a, 0xf7d),
    (0xf80, 0xf87),
    (0xf95, 0xf95),
    (0xfa0, 0xfaf),
    (0xfb8, 0xfb8),
    (0x1021, 0x1021),
    (0x5028, 0x5028),
    (0x102b, 0x102b),
    (0x102d, 0x102d),
    (0x505b, 0x505b),
    (0x507b, 0x507c),
    (0x10ac, 0x10ac),
    (0x10b1, 0x10b1),
    (0x1331, 0x1331),
    (0x5416, 0x5416),
    (0x1418, 0x1418),
    (0x141c, 0x141c),
    (0x1600, 0x1601),
    (0x1603, 0x1604),
    (0x1607, 0x1607),
    (0xd60f, 0xd611),
    (0x1612, 0x1613),
    (0x161f, 0x1622),
    (0x962b, 0x9633),
    (0x1634, 0x1635),
    (0x163c, 0x163c),
    (0x16be, 0x16bf),
    (0xd6c0, 0xd6c3),
    (0x5708, 0x5708),
    (0x570a, 0x570a),
    (0x1710, 0x1710),
    (0x1719, 0x1719),
    (0x5729, 0x5729),
    (0x5b72, 0x5b72),
    (0x1b95, 0x1b96),
    (0x1bc0, 0x1bc0),
    (0x5be6, 0x5be6),
    (0x5be8, 0x5be8),
    (0x5bea, 0x5bea),
    (0x5bec, 0x5bec),
    (0x5bee, 0x5bee),
    (0x5d80, 0x5d80),
    (0x5d83, 0x5d83),
    (0x5d85, 0x5d85),
    (0x5d87, 0x5d87),
    (0x5d89, 0x5d89),
    (0x5d8b, 0x5d8b),
    (0x5d8d, 0x5d8d),
    (0x5d8f, 0x5d8f),
    (0x5d91, 0x5d91),
    (0x5d93, 0x5d93),
    (0x5d95, 0x5d95),
    (0x5d97, 0x5d97),
    (0x5d99, 0x5d99),
    (0x1d9b, 0x1daf),
    (0x5dd8, 0x5dd8),
    (0x5dda, 0x5dda),
    (0x5dfc, 0x5dfc),
    (0xde00, 0xde0a),
    (0x9e0b, 0x9e1c),
    (0xde1d, 0xde1e),
    (0x1eec, 0x1eed),
    (0xdefc, 0xdefc),
    (0xdeff, 0xdeff),
    (0x2021, 0x2022),
    (0x2025, 0x2027),
    (0x6029, 0x6029),
    (0x605d, 0x605d),
    (0xa05e, 0xa05f),
    (0x2060, 0x2060),
    (0x607c, 0x607d),
    (0xa07e, 0xa07e),
    (0x20a8, 0x20a8),
    (0xa0af, 0xa0af),
    (0x20b0, 0x20b0),
    (0x20b2, 0x20b4),
    (0x20b8, 0x20b9),
    (0xa2c6, 0xa2c7),
    (0xa2c9, 0xa2c9),
    (0x22ca, 0x22cb),
    (0xa2cd, 0xa2cd),
    (0x22d8, 0x22da),
    (0xa2dc, 0xa2dc),
    (0x22dd, 0x22dd),
    (0xa2f7, 0xa2f7),
    (0xa302, 0xa302),
    (0x2311, 0x2311),
    (0x2320, 0x2320),
    (0x2325, 0x2325),
    (0x2327, 0x2327),
    (0x2331, 0x2331),
    (0x6416, 0x6416),
    (0x2419, 0x241b),
    (0x241d, 0x241f),
    (0x2432, 0x2437),
    (0xa43e, 0xa43e),
    (0x2457, 0x2457),
    (0x24db, 0x24dc),
    (0x6709, 0x6709),
    (0x670b, 0x670b),
    (0xa722, 0xa723),
    (0x672a, 0x672a),
    (0xa7b4, 0xa7b5),
    (0x27cd, 0x27cd),
    (0xa7dc, 0xa7e1),
    (0x6b73, 0x6b73),
    (0x6be7, 0x6be7),
    (0x6be9, 0x6be9),
    (0x6beb, 0x6beb),
    (0x6bed, 0x6bed),
    (0x6bef, 0x6bef),
    (0x6d80, 0x6d80),
    (0x6d84, 0x6d84),
    (0x6d86, 0x6d86),
    (0x6d88, 0x6d88),
    (0x6d8a, 0x6d8a),
    (0x6d8c, 0x6d8c),
    (0x6d8e, 0x6d8e),
    (0x6d90, 0x6d90),
    (0x6d92, 0x6d92),
    (0x6d94, 0x6d94),
    (0x6d96, 0x6d96),
    (0x6d98, 0x6d99),
    (0x6dd9, 0x6dd9),
    (0x6ddb, 0x6ddb),
    (0x6dfd, 0x6dfd),
];

/// Signs that grow to the sides.
const HORIZONTAL: [(char, char); 92] = [
    ('\u{3d}', '\u{3d}'),
    ('\u{5e}', '\u{5f}'),
    ('\u{7e}', '\u{7e}'),
    ('\u{af}', '\u{af}'),
    ('\u{2c6}', '\u{2c7}'),
    ('\u{2c9}', '\u{2c9}'),
    ('\u{2cd}', '\u{2cd}'),
    ('\u{2dc}', '\u{2dc}'),
    ('\u{2f7}', '\u{2f7}'),
    ('\u{302}', '\u{302}'),
    ('\u{332}', '\u{332}'),
    ('\u{203e}', '\u{203e}'),
    ('\u{20d0}', '\u{20d1}'),
    ('\u{20d6}', '\u{20d7}'),
    ('\u{20e1}', '\u{20e1}'),
    ('\u{2190}', '\u{2190}'),
    ('\u{2192}', '\u{2192}'),
    ('\u{2194}', '\u{2194}'),
    ('\u{2198}', '\u{219e}'),
    ('\u{21a0}', '\u{21a0}'),
    ('\u{21a2}', '\u{21a4}'),
    ('\u{21a6}', '\u{21a6}'),
    ('\u{21a9}', '\u{21ae}'),
    ('\u{21b4}', '\u{21b4}'),
    ('\u{21b9}', '\u{21b9}'),
    ('\u{21bc}', '\u{21bd}'),
    ('\u{21c0}', '\u{21c1}'),
    ('\u{21c4}', '\u{21c4}'),
    ('\u{21c6}', '\u{21c7}'),
    ('\u{21c9}', '\u{21c9}'),
    ('\u{21cb}', '\u{21d0}'),
    ('\u{21d2}', '\u{21d2}'),
    ('\u{21d4}', '\u{21d4}'),
    ('\u{21da}', '\u{21dd}'),
    ('\u{21e0}', '\u{21e0}'),
    ('\u{21e2}', '\u{21e2}'),
    ('\u{21e4}', '\u{21e6}'),
    ('\u{21e8}', '\u{21e8}'),
    ('\u{21f0}', '\u{21f0}'),
    ('\u{21f4}', '\u{21f4}'),
    ('\u{21f6}', '\u{21ff}'),
    ('\u{2322}', '\u{2323}'),
    ('\u{23b4}', '\u{23b5}'),
    ('\u{23dc}', '\u{23e1}'),
    ('\u{2500}', '\u{2500}'),
    ('\u{2794}', '\u{2794}'),
    ('\u{2799}', '\u{2799}'),
    ('\u{279b}', '\u{27a1}'),
    ('\u{27a5}', '\u{27a6}'),
    ('\u{27a8}', '\u{27af}'),
    ('\u{27b1}', '\u{27b1}'),
    ('\u{27b3}', '\u{27b3}'),
    ('\u{27b5}', '\u{27b5}'),
    ('\u{27b8}', '\u{27b8}'),
    ('\u{27ba}', '\u{27be}'),
    ('\u{27f4}', '\u{27ff}'),
    ('\u{2900}', '\u{2907}'),
    ('\u{290c}', '\u{2911}'),
    ('\u{2914}', '\u{2920}'),
    ('\u{2942}', '\u{2948}'),
    ('\u{294a}', '\u{294b}'),
    ('\u{294e}', '\u{294e}'),
    ('\u{2950}', '\u{2950}'),
    ('\u{2952}', '\u{2953}'),
    ('\u{2956}', '\u{2957}'),
    ('\u{295a}', '\u{295b}'),
    ('\u{295e}', '\u{295f}'),
    ('\u{2962}', '\u{2962}'),
    ('\u{2964}', '\u{2964}'),
    ('\u{2966}', '\u{296d}'),
    ('\u{2970}', '\u{2975}'),
    ('\u{297c}', '\u{297d}'),
    ('\u{2b04}', '\u{2b05}'),
    ('\u{2b0c}', '\u{2b0c}'),
    ('\u{2b30}', '\u{2b3e}'),
    ('\u{2b40}', '\u{2b4c}'),
    ('\u{2b60}', '\u{2b60}'),
    ('\u{2b62}', '\u{2b62}'),
    ('\u{2b64}', '\u{2b64}'),
    ('\u{2b6a}', '\u{2b6a}'),
    ('\u{2b6c}', '\u{2b6c}'),
    ('\u{2b70}', '\u{2b70}'),
    ('\u{2b72}', '\u{2b72}'),
    ('\u{2b7a}', '\u{2b7a}'),
    ('\u{2b7c}', '\u{2b7c}'),
    ('\u{2b80}', '\u{2b80}'),
    ('\u{2b82}', '\u{2b82}'),
    ('\u{2b84}', '\u{2b84}'),
    ('\u{2b86}', '\u{2b86}'),
    ('\u{2b95}', '\u{2b95}'),
    ('\u{fe35}', '\u{fe38}'),
    ('\u{1eef0}', '\u{1eef1}'),
];

pub fn is_horizontal(c: char) -> bool {
    HORIZONTAL.iter().any(|(first, last)| (*first..=*last).contains(&c))
}

/// What is known about a sign, if anything.
pub fn find(sign: &str, form: Form) -> Option<Entry> {
    let plain = Entry { space: [0.0; 2], ..DEFAULT };
    let mut letters = sign.chars();
    let (first, second) = (letters.next()?, letters.next());
    if letters.next().is_some() {
        return None;
    }
    let code = match second {
        None => match first {
            '\u{1eef0}' | '\u{1eef1}' if form == Form::Postfix => {
                return Some(Entry { stretchy: true, ..plain });
            }
            // These stand for pairs.
            '\u{320}'..='\u{3ff}' => return None,
            _ => u32::from(first),
        },
        Some('\u{338}' | '\u{20d2}') => u32::from(first),
        Some(_) => 0x320 + PAIRS.iter().position(|pair| *pair == sign)? as u32,
    };
    match (form, code) {
        (Form::Infix, 0x7c | 0x223c) => return Some(DEFAULT),
        (Form::Infix, 0x2f) => return Some(Entry { space: [MEDIUM; 2], ..plain }),
        (Form::Infix, 0x2c | 0x3a | 0x3b) => return Some(Entry { space: [0.0, THIN], ..plain }),
        (Form::Prefix, 0x2145 | 0x2146 | 0x2202 | 0x221a..=0x221c) => {
            return Some(Entry { space: [THIN, 0.0], ..plain });
        }
        _ => {}
    }
    let letter = match code {
        0..=0x3ff => code as u16,
        0x2000..=0x2bff => (code - 0x1c00) as u16,
        _ => return None,
    };
    let key = letter + 0x1000 * form as u16;
    let index = SIGNS.partition_point(|(first, _)| first & 0x3fff <= key).checked_sub(1)?;
    let (first, last) = SIGNS[index];
    if last & 0x3fff < key {
        return None;
    }
    let fence = Entry { stretchy: true, symmetric: true, ..plain };
    let large = Entry { space: [THIN; 2], symmetric: true, large: true, ..plain };
    Some(match first >> 12 {
        0x0 => Entry { stretchy: true, ..DEFAULT },
        0x4 => Entry { space: [MEDIUM; 2], ..plain },
        0x8 => Entry { space: [THIN; 2], ..plain },
        0x5 | 0x6 => fence,
        0x9 => large,
        0xa => Entry { stretchy: true, ..plain },
        0xd => Entry { movable: true, ..large },
        _ => plain,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_signs() {
        let find = |sign, form| find(sign, form).unwrap_or(DEFAULT);
        assert_eq!(find("+", Form::Infix).space, [MEDIUM; 2]);
        assert_eq!(find("+", Form::Prefix).space, [0.0; 2]);
        assert!(find("(", Form::Prefix).stretchy && find("(", Form::Prefix).symmetric);
        assert!(find("\u{2211}", Form::Prefix).movable && !find("\u{222b}", Form::Prefix).movable);
        assert!(find("\u{2192}", Form::Infix).stretchy);
        assert_eq!(find(",", Form::Infix).space, [0.0, THIN]);
        assert_eq!(find("&&", Form::Infix).space, [MEDIUM; 2]);
        assert_eq!(find("x", Form::Infix), DEFAULT);
        assert!(is_horizontal('\u{2192}') && !is_horizontal('('));
    }
}
