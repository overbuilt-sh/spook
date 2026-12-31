//! `font-variant-alternates` and the `@font-feature-values` rules that say what
//! its names stand for:
//! <https://drafts.csswg.org/css-fonts/#font-variant-alternates-prop>

use super::{Setting, family_name, index};
use crate::syntax::{Cursor, Token};
use crate::values::WIDE_KEYWORDS;
use crate::values::counter_style::custom_ident;
use std::rc::Rc;

/// Kinds of alternates, in the order they are written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AlternateKind {
    Stylistic,
    HistoricalForms,
    Styleset,
    CharacterVariant,
    Swash,
    Ornaments,
    Annotation,
}

impl AlternateKind {
    /// Those that have names.
    const NAMED: [Self; 6] = [
        Self::Stylistic,
        Self::Styleset,
        Self::CharacterVariant,
        Self::Swash,
        Self::Ornaments,
        Self::Annotation,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Self::Stylistic => "stylistic",
            Self::HistoricalForms => "historical-forms",
            Self::Styleset => "styleset",
            Self::CharacterVariant => "character-variant",
            Self::Swash => "swash",
            Self::Ornaments => "ornaments",
            Self::Annotation => "annotation",
        }
    }

    fn named(word: &str) -> Option<Self> {
        Self::NAMED.into_iter().find(|kind| word.eq_ignore_ascii_case(kind.word()))
    }

    /// How many numbers a name can stand for.
    fn most_values(self) -> usize {
        match self {
            Self::Styleset => usize::MAX,
            Self::CharacterVariant => 2,
            _ => 1,
        }
    }
}

/// One kind of alternates that text asks for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Alternate {
    pub kind: AlternateKind,
    pub names: Vec<Rc<str>>,
}

/// Reads one of them, if it is next.
pub(super) fn alternate(cursor: &mut Cursor) -> Option<Alternate> {
    let mut ahead = *cursor;
    let found = match ahead.next()? {
        Token::Ident(word) if word.eq_ignore_ascii_case(AlternateKind::HistoricalForms.word()) => {
            Alternate { kind: AlternateKind::HistoricalForms, names: Vec::new() }
        }
        Token::Function(word) => {
            let kind = AlternateKind::named(word)?;
            let name = |mut part: Cursor| {
                part.trim();
                custom_ident(&mut part).filter(|_| part.is_empty())
            };
            let names = ahead.block(&Token::CloseParen).split_commas().into_iter().map(name);
            let names = names.collect::<Option<Vec<_>>>()?;
            let takes_many = matches!(kind, AlternateKind::Styleset | AlternateKind::CharacterVariant);
            if names.is_empty() || !takes_many && names.len() > 1 {
                return None;
            }
            Alternate { kind, names }
        }
        _ => return None,
    };
    *cursor = ahead;
    Some(found)
}

/// Adds one of them where it belongs, unless there is one of its kind.
pub(super) fn add(all: &mut Vec<Alternate>, new: Alternate) -> Option<()> {
    let at = all.binary_search_by_key(&new.kind, |known| known.kind).err()?;
    all.insert(at, new);
    Some(())
}

/// A `@font-feature-values` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFeatureValues {
    /// The fonts it is for.
    pub families: Vec<String>,
    /// What names stand for, by their kind. None of these is empty.
    pub blocks: Vec<(AlternateKind, Vec<NamedValues>)>,
}

/// A name and its numbers, of which there is at least one.
pub type NamedValues = (Rc<str>, Vec<u32>);

/// Reads a whole `@font-feature-values` rule.
pub fn font_feature_values(names: Cursor, mut body: Cursor) -> Option<FontFeatureValues> {
    let mut found = FontFeatureValues { families: families(names)?, blocks: Vec::new() };
    loop {
        while body.skip_whitespace() || body.eat(&Token::Semicolon) {}
        let word = match body.peek() {
            None => return Some(found),
            Some(Token::AtKeyword(word)) => {
                body.next();
                Some(word)
            }
            Some(_) => None,
        };
        let mut prelude = body.take_until(|token| matches!(token, Token::Semicolon | Token::OpenCurly));
        if body.next() != Some(&Token::OpenCurly) {
            continue;
        }
        let mut block = body.block(&Token::CloseCurly);
        prelude.trim();
        let kind = word.filter(|_| prelude.is_empty()).and_then(|word| AlternateKind::named(word));
        while let Some(kind) = kind.filter(|_| !block.is_empty()) {
            let item = block.take_until(|token| *token == Token::Semicolon);
            block.next();
            if let Some((name, values)) = named_values(item, kind) {
                found.set(kind, name, values);
            }
        }
    }
}

/// The fonts that a rule is for. Words for any font of a kind are not allowed.
pub(crate) fn families(names: Cursor) -> Option<Vec<String>> {
    let name = |mut part: Cursor| {
        part.trim();
        if let [Token::Ident(word)] = part.tokens() {
            let word = word.to_ascii_lowercase();
            let generic = ["serif", "sans-serif", "monospace", "cursive", "fantasy", "math", "system-ui"];
            let ui = ["ui-serif", "ui-sans-serif", "ui-monospace", "ui-rounded", "default"];
            if generic.iter().chain(&ui).chain(&WIDE_KEYWORDS).any(|known| *known == word) {
                return None;
            }
        }
        family_name(part)
    };
    let names = names.split_commas().into_iter().map(name).collect::<Option<Vec<_>>>()?;
    (!names.is_empty()).then_some(names)
}

fn named_values(mut item: Cursor, kind: AlternateKind) -> Option<NamedValues> {
    item.trim();
    // Names of features tell large letters from small ones.
    let Some(Token::Ident(name)) = item.next() else { return None };
    item.skip_whitespace();
    if !item.eat(&Token::Colon) {
        return None;
    }
    let mut values = Vec::new();
    loop {
        item.skip_whitespace();
        if item.is_empty() {
            break;
        }
        values.push(index(&mut item)?);
    }
    (1..=kind.most_values()).contains(&values.len()).then(|| (name.as_str().into(), values))
}

impl FontFeatureValues {
    fn set(&mut self, kind: AlternateKind, name: Rc<str>, values: Vec<u32>) {
        let at = self.blocks.iter().position(|(known, _)| *known == kind).unwrap_or_else(|| {
            self.blocks.push((kind, Vec::new()));
            self.blocks.len() - 1
        });
        let block = &mut self.blocks[at].1;
        match block.iter_mut().find(|(known, _)| *known == name) {
            Some((_, old)) => *old = values,
            None => block.push((name, values)),
        }
    }

    fn get(&self, kind: AlternateKind, name: &str) -> Option<&[u32]> {
        let (_, block) = self.blocks.iter().find(|(known, _)| *known == kind)?;
        block.iter().find(|(known, _)| **known == *name).map(|(_, values)| values.as_slice())
    }

    /// Whether it is for a font with one of these names, which are in lower case.
    fn is_for(&self, families: &[String]) -> bool {
        self.families.iter().any(|name| families.contains(&name.to_lowercase()))
    }
}

/// The features that names stand for in a font with these names, which are in
/// lower case. The strongest rules come last.
pub fn alternate_features(
    asked: &[Alternate],
    rules: &[Rc<FontFeatureValues>],
    families: &[String],
) -> Vec<Setting<u32>> {
    let mut features = Vec::new();
    let own: Vec<_> = rules.iter().rev().filter(|rule| rule.is_for(families)).collect();
    for Alternate { kind, names } in asked {
        if *kind == AlternateKind::HistoricalForms {
            features.push((*b"hist", 1));
        }
        for values in names.iter().filter_map(|name| own.iter().find_map(|rule| rule.get(*kind, name))) {
            let first = values[0];
            match kind {
                AlternateKind::HistoricalForms => {}
                AlternateKind::Stylistic => features.push((*b"salt", first)),
                AlternateKind::Styleset => {
                    let known = values.iter().filter(|n| (1..=20).contains(*n));
                    features.extend(known.map(|n| (numbered(*b"ss", *n), 1)));
                }
                AlternateKind::CharacterVariant if (1..=99).contains(&first) => {
                    features.push((numbered(*b"cv", first), values.get(1).copied().unwrap_or(1)));
                }
                AlternateKind::CharacterVariant => {}
                AlternateKind::Swash => features.extend([(*b"swsh", first), (*b"cswh", first)]),
                AlternateKind::Ornaments => features.push((*b"ornm", first)),
                AlternateKind::Annotation => features.push((*b"nalt", first)),
            }
        }
    }
    features
}

/// The name of one of up to 99 features.
fn numbered([a, b]: [u8; 2], n: u32) -> [u8; 4] {
    let digit = |n: u32| b'0' + (n % 10) as u8;
    [a, b, digit(n / 10), digit(n)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize;

    fn rule(families: &str, body: &str) -> Option<Rc<FontFeatureValues>> {
        font_feature_values(Cursor::new(&tokenize(families)), Cursor::new(&tokenize(body))).map(Rc::new)
    }

    #[test]
    fn names_stand_for_features() {
        let rules = [
            rule("'Own Font', b", "@styleset { a: 1 3 21 0; b: 2 } @swash { a: 4 }"),
            rule("own font", "@styleset { b: 5; B: 6 } @character-variant { a: 7 2; b: 12; c: 100 }"),
        ]
        .map(Option::unwrap);
        let features = |family: &str, asked: &str| {
            let tokens = tokenize(asked);
            let mut cursor = Cursor::new(&tokens);
            let mut all = Vec::new();
            while !cursor.is_empty() {
                add(&mut all, alternate(&mut cursor).unwrap()).unwrap();
                cursor.skip_whitespace();
            }
            let found = alternate_features(&all, &rules, &[family.to_owned()]);
            let text = |(name, value): &Setting<u32>| format!("{}={value}", String::from_utf8_lossy(name));
            found.iter().map(text).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(features("own font", "styleset(a, none-such, b)"), "ss01=1 ss03=1 ss05=1");
        assert_eq!(features("b", "styleset(b)"), "ss02=1");
        assert_eq!(features("other", "styleset(a) historical-forms"), "hist=1");
        assert_eq!(features("own font", "styleset(B) character-variant(a, b, c)"), "ss06=1 cv07=2 cv12=1");
        assert_eq!(features("own font", "swash(a) stylistic(a)"), "swsh=4 cswh=4");
    }

    #[test]
    fn mistakes_only_cost_what_they_are_in() {
        for families in ["", "a,", "serif", "a, Sans-Serif", "\"a\" b", "a, *"] {
            assert!(rule(families, "").is_none(), "{families}");
        }
        assert!(rule("'serif', a b", "").is_some());
        for wrong in [
            "@styleset;",
            "@styleset a { b: 1 }",
            "styleset { a: 1 }",
            "@bongo { a: 1 }",
            "@styleset { a: -1; b: 1.5; c: 1px; d: 1,; e; f:; 1g: 1; h i: 1 }",
            "@swash { a: 1 2 }",
            "@character-variant { a: 1 2 3 }",
        ] {
            let text = format!("{wrong} @ornaments {{ z: 9 }} {wrong}");
            let blocks = &rule("a", &text).unwrap().blocks;
            assert_eq!(*blocks, [(AlternateKind::Ornaments, vec![("z".into(), vec![9])])], "{wrong}");
        }
    }
}
