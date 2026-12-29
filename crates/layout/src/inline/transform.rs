//! Case mapping: <https://drafts.csswg.org/css-text/#text-transform>

use icu_casemap::CaseMapper;
use icu_locale_core::langid;
use icu_properties::{CodePointSetData, props::SoftDotted};
use spook_css::Language;
use spook_css::text::{Case, TextTransform};
use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;

/// An explicit script takes precedence over the language's usual writing
/// system: <https://drafts.csswg.org/css-text-3/#script-tagging>
pub fn casing_language(language: &Language) -> &str {
    match (language.name(), language.script()) {
        (name @ ("nl" | "tr" | "az" | "lt"), "" | "latn") => name,
        ("el", "" | "grek") => "el",
        _ => "",
    }
}

/// Returns the source and replacement where a letter needs language-specific
/// context. Leave whitespace, controls and word boundaries to the caller.
pub fn tailored<'a>(
    source: &'a str,
    c: char,
    case: Option<Case>,
    language: &str,
    in_word: bool,
) -> Option<(&'a str, Cow<'a, str>)> {
    let mapper = CaseMapper::new();
    let case = case?;
    let locale = match (language, case) {
        ("nl", Case::Capitalize) if !in_word && matches!(c, 'i' | 'I' | 'í' | 'Í') => {
            // Titlecase only the initial digraph, keeping the rest as written.
            let mut letters = source.graphemes(true);
            let (i, j) = (letters.next()?, letters.next()?);
            if !j.starts_with('j') {
                return None;
            }
            let pair = &source[..i.len() + j.len()];
            let mapped = mapper.titlecase_segment_with_only_case_data_to_string(
                pair,
                &langid!("nl"),
                Default::default(),
            );
            return mapped.contains('J').then_some((pair, mapped));
        }
        ("el", Case::Upper) if greek(c) => {
            // A vowel can lose its accent and give the next a diaeresis.
            // A standalone eta, on the other hand, keeps its tonos.
            let end = source.find(|c| !greek(c) && !matches!(c, '\u{300}'..='\u{36f}'));
            let word = &source[..end.unwrap_or(source.len())];
            return Some((word, mapper.uppercase_to_string(word, &langid!("el"))));
        }
        ("tr", _) => langid!("tr"),
        ("az", _) => langid!("az"),
        ("lt", _) => langid!("lt"),
        _ => return None,
    };
    // Dots above I and J may be inserted or removed depending on other
    // combining marks on the same base letter.
    if !matches!(c, 'I' | 'İ' | 'J' | 'Į' | 'Ì' | 'Í' | 'Ĩ')
        && !CodePointSetData::new::<SoftDotted>().contains(c)
    {
        return None;
    }
    let cluster = source.graphemes(true).next()?;
    let mapped = match case {
        Case::Lower => mapper.lowercase_to_string(cluster, &locale),
        Case::Upper => mapper.uppercase_to_string(cluster, &locale),
        Case::Capitalize if !in_word => {
            mapper.titlecase_segment_with_only_case_data_to_string(cluster, &locale, Default::default())
        }
        _ => return None,
    };
    Some((cluster, mapped))
}

fn greek(c: char) -> bool {
    matches!(c, '\u{370}'..='\u{3ff}' | '\u{1f00}'..='\u{1fff}') && c.is_alphabetic()
}

/// Offsets for the graphemes of a tailored mapping. Changes to accents
/// keep the same cluster, except that a Greek iota subscript becomes a
/// separate capital iota. Both letters then belong to the same source.
pub fn offsets(original: &str) -> impl Iterator<Item = usize> {
    original.grapheme_indices(true).flat_map(|(offset, cluster)| {
        let extra = cluster
            .chars()
            .filter(|&c| c == '\u{345}' || (greek(c) && c.to_uppercase().skip(1).any(|c| c == 'Ι')))
            .count();
        std::iter::repeat_n(offset, 1 + extra)
    })
}

/// Half-width katakana and its punctuation, from U+FF61 on.
const KATAKANA: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン\u{3099}\u{309a}";
const SMALL_KANA: &str = "ぁぃぅぇぉゕゖっゃゅょゎァィゥェォヵヶッャュョヮㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿ\u{1b132}\u{1b150}\u{1b151}\u{1b152}\u{1b155}\u{1b164}\u{1b165}\u{1b166}\u{1b167}";
const FULL_KANA: &str = "あいうえおかけつやゆよわアイウエオカケツヤユヨワクシストヌハヒフヘホムラリルレロ\u{3053}\u{3090}\u{3091}\u{3092}\u{30b3}\u{30f0}\u{30f1}\u{30f2}\u{30f3}";

/// Adds `c` to `text`. `in_word` is whether it follows a letter of its word.
pub fn push(text: &mut String, c: char, transform: TextTransform, in_word: bool) {
    let start = text.len();
    match transform.case {
        None => text.push(c),
        Some(Case::Upper) => text.extend(c.to_uppercase()),
        Some(Case::Lower) => {
            // Sigma has a form of its own at the end of a word.
            if in_word && text.ends_with('ς') && c.is_alphabetic() {
                text.pop();
                text.push('σ');
            }
            if in_word && c == 'Σ' { text.push('ς') } else { text.extend(c.to_lowercase()) }
        }
        Some(Case::Capitalize) if in_word => text.push(c),
        Some(Case::Capitalize) => match c {
            'Ǆ' | 'ǆ' => text.push('ǅ'),
            'Ǉ' | 'ǉ' => text.push('ǈ'),
            'Ǌ' | 'ǌ' => text.push('ǋ'),
            'Ǳ' | 'ǳ' => text.push('ǲ'),
            'ß' => text.push_str("Ss"),
            // Letters in circles are symbols.
            'ⓐ'..='ⓩ' => text.push(c),
            _ => text.extend(c.to_uppercase()),
        },
    }
    if transform.full_width || transform.full_size_kana {
        let mapped: String = text[start..].chars().map(|c| kana(c, transform)).collect();
        text.replace_range(start.., &mapped);
    }
}

fn kana(c: char, transform: TextTransform) -> char {
    let wide = if transform.full_width { full_width(c) } else { c };
    if !transform.full_size_kana {
        return wide;
    }
    let half = match wide {
        'ｧ'..='ｫ' => Some(10),
        'ｬ'..='ｮ' => Some(40),
        'ｯ' => Some(19),
        _ => None,
    };
    if let Some(distance) = half {
        return char::from_u32(u32::from(wide) + distance).unwrap_or(wide);
    }
    let small = SMALL_KANA.chars().position(|small| small == wide);
    small.and_then(|index| FULL_KANA.chars().nth(index)).unwrap_or(wide)
}

fn full_width(c: char) -> char {
    match c {
        ' ' => '\u{3000}',
        '!'..='~' => char::from_u32(u32::from(c) + 0xfee0).unwrap_or(c),
        '\u{ff61}'..='\u{ff9f}' => KATAKANA.chars().nth((u32::from(c) - 0xff61) as usize).unwrap_or(c),
        '¢' => '￠',
        '£' => '￡',
        '¬' => '￢',
        '¯' => '￣',
        '¦' => '￤',
        '¥' => '￥',
        '₩' => '￦',
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(text: &str, transform: TextTransform) -> String {
        let mut out = String::new();
        let mut in_word = false;
        for c in text.chars() {
            push(&mut out, c, transform, in_word);
            in_word = c.is_alphanumeric();
        }
        out
    }

    #[test]
    fn maps_letters() {
        let case = |case| TextTransform { case: Some(case), ..Default::default() };
        assert_eq!(map("one two", case(Case::Capitalize)), "One Two");
        assert_eq!(map("ΟΔΟΣ ΣΑΣ", case(Case::Lower)), "οδος σας");
        assert_eq!(map("ΣΣΣ", case(Case::Lower)), "σσς");
        let wide = TextTransform { full_width: true, ..Default::default() };
        assert_eq!(map("A1ｶﾝ", wide), "Ａ１カン");
        let full = TextTransform { full_size_kana: true, ..Default::default() };
        assert_eq!(map("ぁゎㇿｧｮｯ", full), "あわロｱﾖﾂ");
        assert_eq!(map("\u{1b132}\u{1b150}\u{1b151}\u{1b152}\u{1b155}", full), "こゐゑをコ");
        assert_eq!(map("\u{1b164}\u{1b165}\u{1b166}\u{1b167}", full), "ヰヱヲン");
        assert_eq!(SMALL_KANA.chars().count(), FULL_KANA.chars().count());
        assert_eq!(KATAKANA.chars().count(), 0x3f);
    }
}
