//! Fonts from the web and the features of fonts:
//! <https://drafts.csswg.org/css-fonts/>
//!
//! Known gaps: `font-variant-alternates` with names, `font-size-adjust`,
//! `font-palette` and `font-language-override`.

use super::FontStyle;
use super::property::{keyword, number};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// The name of a feature or an axis, and its value.
pub type Setting<T> = ([u8; 4], T);

/// Where features come from, from the weakest to the strongest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FeatureGroup {
    Kerning,
    Ligatures,
    Caps,
    Alternates,
    Numeric,
    EastAsian,
    Position,
    /// `font-feature-settings`.
    Settings,
}

impl FeatureGroup {
    /// The parts of the `font-variant` shorthand.
    pub const VARIANTS: [Self; 6] =
        [Self::Ligatures, Self::Caps, Self::Alternates, Self::Numeric, Self::EastAsian, Self::Position];

    pub const ALL: [Self; 8] = [
        Self::Kerning,
        Self::Ligatures,
        Self::Caps,
        Self::Alternates,
        Self::Numeric,
        Self::EastAsian,
        Self::Position,
        Self::Settings,
    ];
}

/// What browsers may make up when a font does not have it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Synthesis {
    Weight,
    Style,
    SmallCaps,
}

/// How the glyphs of a font are picked and changed. This rarely differs from
/// the default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontOptions {
    /// By [`FeatureGroup`].
    pub features: [Vec<Setting<u32>>; 8],
    /// Axes of variable fonts, with the bits of an `f32`.
    pub variations: Vec<Setting<u32>>,
    /// Which kinds of [`Synthesis`] are off.
    pub plain: [bool; 3],
}

type Words = &'static [(&'static str, &'static [Setting<u32>])];

/// Words that exclude each other, for every property, by [`FeatureGroup`].
const WORDS: [&[Words]; 8] = [
    &[&[("auto", &[]), ("normal", &[(*b"kern", 1)]), ("none", &[(*b"kern", 0)])]],
    &[
        &[
            ("common-ligatures", &[(*b"liga", 1), (*b"clig", 1)]),
            ("no-common-ligatures", &[(*b"liga", 0), (*b"clig", 0)]),
        ],
        &[("discretionary-ligatures", &[(*b"dlig", 1)]), ("no-discretionary-ligatures", &[(*b"dlig", 0)])],
        &[("historical-ligatures", &[(*b"hlig", 1)]), ("no-historical-ligatures", &[(*b"hlig", 0)])],
        &[("contextual", &[(*b"calt", 1)]), ("no-contextual", &[(*b"calt", 0)])],
    ],
    &[&[
        ("small-caps", &[(*b"smcp", 1)]),
        ("all-small-caps", &[(*b"smcp", 1), (*b"c2sc", 1)]),
        ("petite-caps", &[(*b"pcap", 1)]),
        ("all-petite-caps", &[(*b"pcap", 1), (*b"c2pc", 1)]),
        ("unicase", &[(*b"unic", 1)]),
        ("titling-caps", &[(*b"titl", 1)]),
    ]],
    &[&[("historical-forms", &[(*b"hist", 1)])]],
    &[
        &[("lining-nums", &[(*b"lnum", 1)]), ("oldstyle-nums", &[(*b"onum", 1)])],
        &[("proportional-nums", &[(*b"pnum", 1)]), ("tabular-nums", &[(*b"tnum", 1)])],
        &[("diagonal-fractions", &[(*b"frac", 1)]), ("stacked-fractions", &[(*b"afrc", 1)])],
        &[("ordinal", &[(*b"ordn", 1)])],
        &[("slashed-zero", &[(*b"zero", 1)])],
    ],
    &[
        &[
            ("jis78", &[(*b"jp78", 1)]),
            ("jis83", &[(*b"jp83", 1)]),
            ("jis90", &[(*b"jp90", 1)]),
            ("jis04", &[(*b"jp04", 1)]),
            ("simplified", &[(*b"smpl", 1)]),
            ("traditional", &[(*b"trad", 1)]),
        ],
        &[("full-width", &[(*b"fwid", 1)]), ("proportional-width", &[(*b"pwid", 1)])],
        &[("ruby", &[(*b"ruby", 1)])],
    ],
    &[&[("sub", &[(*b"subs", 1)]), ("super", &[(*b"sups", 1)])]],
    &[],
];

/// Collects words in any order, each kind once.
#[derive(Default)]
struct Variants {
    found: Vec<(FeatureGroup, usize)>,
    features: [Vec<Setting<u32>>; 8],
}

impl Variants {
    fn eat(&mut self, cursor: &mut Cursor, groups: &[FeatureGroup]) -> Option<()> {
        for group in groups {
            for (index, choices) in WORDS[*group as usize].iter().enumerate() {
                if let Some(features) = keyword(cursor, choices) {
                    let is_new = !self.found.contains(&(*group, index));
                    self.found.push((*group, index));
                    self.features[*group as usize].extend_from_slice(features);
                    return is_new.then_some(());
                }
            }
        }
        None
    }
}

const NO_LIGATURES: [Setting<u32>; 5] =
    [(*b"liga", 0), (*b"clig", 0), (*b"dlig", 0), (*b"hlig", 0), (*b"calt", 0)];

/// One of the longhands of `font-variant`, `font-kerning` or
/// `font-feature-settings`.
pub fn features(cursor: &mut Cursor, group: FeatureGroup) -> Option<Vec<Setting<u32>>> {
    if group == FeatureGroup::Settings {
        return settings(cursor, &|cursor| {
            let value = keyword(cursor, &[("on", 1.0), ("off", 0.0)]).or_else(|| number(cursor));
            match value {
                Some(n) if n >= 0.0 && n.fract() == 0.0 => Some(n as u32),
                Some(_) => None,
                None => Some(1),
            }
        });
    }
    if group != FeatureGroup::Kerning && keyword(cursor, &[("normal", ())]).is_some() {
        return Some(Vec::new());
    }
    if group == FeatureGroup::Ligatures && keyword(cursor, &[("none", ())]).is_some() {
        return Some(NO_LIGATURES.to_vec());
    }
    let mut variants = Variants::default();
    loop {
        variants.eat(cursor, &[group])?;
        cursor.skip_whitespace();
        if cursor.is_empty() {
            return Some(std::mem::take(&mut variants.features[group as usize]));
        }
    }
}

/// The whole `font-variant` shorthand, by [`FeatureGroup`].
pub fn variant(cursor: &mut Cursor) -> Option<[Vec<Setting<u32>>; 8]> {
    let mut variants = Variants::default();
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some(variants.features);
    }
    if keyword(cursor, &[("none", ())]).is_some() {
        variants.features[FeatureGroup::Ligatures as usize] = NO_LIGATURES.to_vec();
        return Some(variants.features);
    }
    loop {
        variants.eat(cursor, &FeatureGroup::VARIANTS)?;
        cursor.skip_whitespace();
        if cursor.is_empty() {
            return Some(variants.features);
        }
    }
}

/// `normal`, or a list of names with values.
fn settings<T>(cursor: &mut Cursor, value: &dyn Fn(&mut Cursor) -> Option<T>) -> Option<Vec<Setting<T>>> {
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some(Vec::new());
    }
    let mut settings = Vec::new();
    for mut part in cursor.take_until(|_| false).split_commas() {
        part.trim();
        let Some(Token::String(name)) = part.next() else { return None };
        let tag: [u8; 4] = name.as_bytes().try_into().ok()?;
        if tag.iter().any(|byte| !(0x20..0x7f).contains(byte)) {
            return None;
        }
        part.skip_whitespace();
        let value = value(&mut part)?;
        if !part.is_empty() {
            return None;
        }
        settings.push((tag, value));
    }
    Some(settings)
}

/// `font-variation-settings`.
pub fn variations(cursor: &mut Cursor) -> Option<Vec<Setting<u32>>> {
    settings(cursor, &|cursor| number(cursor).map(f32::to_bits))
}

/// `font-synthesis`, by [`Synthesis`]. True is off.
pub fn synthesis(cursor: &mut Cursor) -> Option<[bool; 3]> {
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some([true; 3]);
    }
    let kinds = [
        ("weight", Synthesis::Weight as usize),
        ("style", Synthesis::Style as usize),
        ("small-caps", Synthesis::SmallCaps as usize),
        // Never made up here.
        ("position", 3),
    ];
    let mut off = [true; 4];
    loop {
        let kind = keyword(cursor, &kinds)?;
        if !std::mem::take(&mut off[kind]) {
            return None;
        }
        cursor.skip_whitespace();
        if cursor.is_empty() {
            return Some([off[0], off[1], off[2]]);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FontSource {
    /// The full name of an installed font.
    Local(String),
    Url(String),
}

/// A `@font-face` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFace {
    /// In lower case.
    pub family: String,
    pub sources: Vec<FontSource>,
    /// The lightest and the heaviest that it is for. `None` leaves it to the
    /// font.
    pub weight: Option<[u16; 2]>,
    pub style: FontStyle,
    /// The narrowest and the widest that it is for, in percent.
    pub stretch: Option<[u16; 2]>,
    /// The characters it is for, or all of them if this is empty.
    pub ranges: Vec<[u32; 2]>,
    /// Multiplies the size of everything.
    pub size_adjust: f32,
    /// These replace what the font says, in ems.
    pub ascent: Option<f32>,
    pub descent: Option<f32>,
    pub line_gap: Option<f32>,
    pub features: Vec<Setting<u32>>,
    pub variations: Vec<Setting<u32>>,
}

impl FontFace {
    pub fn is_for(&self, c: char) -> bool {
        let c = u32::from(c);
        self.ranges.is_empty() || self.ranges.iter().any(|[start, end]| (*start..=*end).contains(&c))
    }

    fn set(&mut self, descriptor: &str, mut value: Cursor) -> Option<()> {
        let whole = |cursor: Cursor| cursor.is_empty().then_some(());
        match descriptor {
            "font-family" => {
                let mut name = String::new();
                while let Some(token) = value.next() {
                    match token {
                        Token::String(text) if name.is_empty() => {
                            whole(value)?;
                            name.clone_from(text);
                        }
                        Token::Ident(word) => {
                            if !name.is_empty() {
                                name.push(' ');
                            }
                            name.push_str(word);
                        }
                        Token::Whitespace => {}
                        _ => return None,
                    }
                }
                self.family = name.to_lowercase();
            }
            "src" => self.sources = value.split_commas().into_iter().filter_map(source).collect(),
            "font-weight" => {
                self.weight = range(&mut value, weight)?;
                whole(value)?;
            }
            "font-stretch" | "font-width" => {
                self.stretch = range(&mut value, stretch)?;
                whole(value)?;
            }
            "font-style" => {
                let (normal, italic) = (FontStyle::Normal, FontStyle::Italic);
                self.style = keyword(
                    &mut value,
                    &[("auto", normal), ("normal", normal), ("italic", italic), ("oblique", italic)],
                )?;
            }
            "unicode-range" => {
                let mut ranges = Vec::new();
                for mut part in value.split_commas() {
                    part.trim();
                    let Some(Token::UnicodeRange(start, end)) = part.next() else { return None };
                    whole(part)?;
                    if start > end || *end > 0x0010_ffff {
                        return None;
                    }
                    ranges.push([*start, *end]);
                }
                self.ranges = ranges;
            }
            "size-adjust" => self.size_adjust = percentage(&mut value)?,
            "ascent-override" => self.ascent = metric(&mut value)?,
            "descent-override" => self.descent = metric(&mut value)?,
            "line-gap-override" => self.line_gap = metric(&mut value)?,
            "font-feature-settings" => self.features = features(&mut value, FeatureGroup::Settings)?,
            "font-variation-settings" => self.variations = variations(&mut value)?,
            _ => {}
        }
        Some(())
    }
}

/// `auto`, or one or two values.
fn range(cursor: &mut Cursor, one: fn(&mut Cursor) -> Option<u16>) -> Option<Option<[u16; 2]>> {
    if keyword(cursor, &[("auto", ())]).is_some() {
        return Some(None);
    }
    let start = one(cursor)?;
    cursor.skip_whitespace();
    let end = if cursor.is_empty() { start } else { one(cursor)? };
    Some(Some([start.min(end), start.max(end)]))
}

pub const STRETCHES: [(&str, u16); 8] = [
    ("ultra-condensed", 50),
    ("extra-condensed", 62),
    ("condensed", 75),
    ("semi-condensed", 87),
    ("semi-expanded", 112),
    ("expanded", 125),
    ("extra-expanded", 150),
    ("ultra-expanded", 200),
];

/// How wide letters are, in percent.
pub fn stretch(cursor: &mut Cursor) -> Option<u16> {
    if let Some(Token::Percentage(n)) = cursor.peek() {
        cursor.next();
        return (*n >= 0.0).then_some(n.min(1000.0) as u16);
    }
    keyword(cursor, &[("normal", 100)]).or_else(|| keyword(cursor, &STRETCHES))
}

fn weight(cursor: &mut Cursor) -> Option<u16> {
    let word = keyword(cursor, &[("normal", 400.0), ("bold", 700.0)]);
    word.or_else(|| number(cursor)).filter(|n| (1.0..=1000.0).contains(n)).map(|n| n as u16)
}

fn percentage(cursor: &mut Cursor) -> Option<f32> {
    match cursor.next()? {
        Token::Percentage(n) if *n >= 0.0 && cursor.is_empty() => Some(n / 100.0),
        _ => None,
    }
}

fn metric(cursor: &mut Cursor) -> Option<Option<f32>> {
    keyword(cursor, &[("normal", None)]).or_else(|| percentage(cursor).map(Some))
}

/// One place to get a font from, if that could work.
fn source(mut cursor: Cursor) -> Option<FontSource> {
    cursor.trim();
    let source = match cursor.next()? {
        Token::Url(address) => FontSource::Url(address.clone()),
        Token::Function(name) => {
            let mut body = cursor.block(&Token::CloseParen);
            body.trim();
            if name.eq_ignore_ascii_case("url") {
                let Some(Token::String(address)) = body.next() else { return None };
                FontSource::Url(address.clone())
            } else if name.eq_ignore_ascii_case("local") {
                let mut words = Vec::new();
                while let Some(token) = body.next() {
                    match token {
                        Token::String(word) | Token::Ident(word) => words.push(word.as_str()),
                        Token::Whitespace => {}
                        _ => return None,
                    }
                }
                FontSource::Local(words.join(" "))
            } else {
                return None;
            }
        }
        _ => return None,
    };
    cursor.skip_whitespace();
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else { return None };
        let body = cursor.block(&Token::CloseParen);
        let known = match name.to_ascii_lowercase().as_str() {
            "format" => is_known_format,
            "tech" => is_known_tech,
            _ => return None,
        };
        if !known(body) {
            return None;
        }
        cursor.skip_whitespace();
    }
    Some(source)
}

/// Whether fonts of this format can be read.
pub fn is_known_format(mut cursor: Cursor) -> bool {
    cursor.trim();
    let Some(Token::String(name) | Token::Ident(name)) = cursor.next() else { return false };
    let known = ["woff", "woff2", "truetype", "opentype", "collection"];
    let old = ["woff-variations", "woff2-variations", "truetype-variations", "opentype-variations"];
    cursor.is_empty() && known.iter().chain(&old).any(|format| name.eq_ignore_ascii_case(format))
}

/// Whether what all of these fonts need is there.
pub fn is_known_tech(cursor: Cursor) -> bool {
    cursor.split_commas().into_iter().all(|mut part| {
        part.trim();
        let known = [("features-opentype", ()), ("variations", ())];
        keyword(&mut part, &known).is_some() && part.is_empty()
    })
}

/// Reads the block of a `@font-face` rule.
pub fn font_face(mut body: Cursor) -> Option<FontFace> {
    let mut face = FontFace {
        family: String::new(),
        sources: Vec::new(),
        weight: None,
        style: FontStyle::Normal,
        stretch: None,
        ranges: Vec::new(),
        size_adjust: 1.0,
        ascent: None,
        descent: None,
        line_gap: None,
        features: Vec::new(),
        variations: Vec::new(),
    };
    while !body.is_empty() {
        let mut value = body.take_until(|t| *t == Token::Semicolon);
        body.next();
        value.trim();
        let Some(Token::Ident(descriptor)) = value.next() else { continue };
        value.skip_whitespace();
        if value.eat(&Token::Colon) {
            value.trim();
            // One that is not valid is as good as absent.
            let _ = face.set(&descriptor.to_ascii_lowercase(), value);
        }
    }
    (!face.family.is_empty() && !face.sources.is_empty()).then_some(face)
}

/// Shares options, unless they are the default.
pub fn change(options: &mut Option<Rc<FontOptions>>, change: impl FnOnce(&mut FontOptions)) {
    let own = Rc::make_mut(options.get_or_insert_default());
    change(own);
    if *own == FontOptions::default() {
        *options = None;
    }
}
