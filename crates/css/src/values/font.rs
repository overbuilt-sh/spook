//! Fonts from the web and the features of fonts:
//! <https://drafts.csswg.org/css-fonts/>
//!
//! Known gaps: `palette-mix()` and `font-language-override`.

mod alternates;

pub(crate) use alternates::families;
pub use alternates::{
    Alternate, AlternateKind, FontFeatureValues, NamedValues, alternate_features, font_feature_values,
};

use super::calc;
use super::property::{keyword, non_negative_number, number};
use super::{Color, FontFamily, FontStyle, Length, WIDE_KEYWORDS, link};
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

/// `-webkit-font-smoothing`, which decides on macOS whether letters are drawn a
/// little thicker than the font has them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Smoothing {
    #[default]
    Auto,
    None,
    Antialiased,
    Subpixel,
}

/// Which of its sets of colors a font uses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Palette {
    #[default]
    Normal,
    Light,
    Dark,
    /// The name of a `@font-palette-values` rule.
    Named(Rc<str>),
}

/// What `font-size-adjust` makes the same in all fonts:
/// <https://drafts.csswg.org/css-fonts-5/#font-size-adjust-prop>
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Basis {
    ExHeight,
    CapHeight,
    ChWidth,
    IcWidth,
    IcHeight,
}

impl Basis {
    const NAMES: [(&'static str, Self); 5] = [
        ("ex-height", Self::ExHeight),
        ("cap-height", Self::CapHeight),
        ("ch-width", Self::ChWidth),
        ("ic-width", Self::IcWidth),
        ("ic-height", Self::IcHeight),
    ];

    /// What comes before the number, which is nothing for the usual one.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::ExHeight => "",
            Self::CapHeight => "cap-height ",
            Self::ChWidth => "ch-width ",
            Self::IcWidth => "ic-width ",
            Self::IcHeight => "ic-height ",
        }
    }
}

/// The number is `None` if it is that of the first font.
pub fn size_adjust(cursor: &mut Cursor) -> Option<Option<(Basis, Option<f32>)>> {
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some(None);
    }
    let basis = keyword(cursor, &Basis::NAMES).unwrap_or(Basis::ExHeight);
    cursor.skip_whitespace();
    if keyword(cursor, &[("from-font", ())]).is_some() {
        return Some(Some((basis, None)));
    }
    Some(Some((basis, Some(non_negative_number(cursor)?))))
}

/// How the glyphs of a font are picked and changed. This rarely differs from
/// the default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontOptions {
    /// By [`FeatureGroup`].
    pub features: [Vec<Setting<u32>>; 8],
    /// Those of [`FeatureGroup::Alternates`] depend on the font.
    pub alternates: Vec<Alternate>,
    /// Axes of variable fonts, with the bits of an `f32`.
    pub variations: Vec<Setting<u32>>,
    /// Which kinds of [`Synthesis`] are off.
    pub plain: [bool; 3],
    /// Whether the shapes stay the same at all sizes, even if the font has
    /// others: <https://drafts.csswg.org/css-fonts/#font-optical-sizing-def>
    pub same_at_sizes: bool,
    /// How large something is in all fonts, in ems with the bits of an `f32`.
    pub adjust: Option<(Basis, u32)>,
    pub smoothing: Smoothing,
    pub palette: Palette,
    /// The language that fonts are told, as OpenType calls it, instead of that
    /// of the text.
    pub language: Option<[u8; 4]>,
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
    // Those are more than words.
    &[],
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
    alternates: Vec<Alternate>,
}

impl Variants {
    fn eat(&mut self, cursor: &mut Cursor, groups: &[FeatureGroup]) -> Option<()> {
        for group in groups {
            if *group == FeatureGroup::Alternates
                && let Some(found) = alternates::alternate(cursor)
            {
                return alternates::add(&mut self.alternates, found);
            }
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

/// Writes one of the longhands of `font-variant`.
pub fn features_text(group: FeatureGroup, features: &[Setting<u32>]) -> String {
    if group == FeatureGroup::Ligatures && features == NO_LIGATURES {
        return "none".to_owned();
    }
    let all = |wanted: &&(&str, &[Setting<u32>])| wanted.1.iter().all(|one| features.contains(one));
    // Some words say all that others do, and more.
    let words = WORDS[group as usize].iter().filter_map(|choices| {
        choices.iter().filter(all).max_by_key(|(_, features)| features.len()).map(|(word, _)| *word)
    });
    let words: Vec<&str> = words.collect();
    if words.is_empty() { "normal".to_owned() } else { words.join(" ") }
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

/// `font-variant-alternates`.
pub fn alternates(cursor: &mut Cursor) -> Option<Vec<Alternate>> {
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some(Vec::new());
    }
    let mut variants = Variants::default();
    loop {
        variants.eat(cursor, &[FeatureGroup::Alternates])?;
        cursor.skip_whitespace();
        if cursor.is_empty() {
            return Some(variants.alternates);
        }
    }
}

/// The features of each group of `font-variant`, and its alternates.
pub type Variant = ([Vec<Setting<u32>>; 8], Vec<Alternate>);

/// The whole `font-variant` shorthand, by [`FeatureGroup`], and its alternates.
pub fn variant(cursor: &mut Cursor) -> Option<Variant> {
    let mut variants = Variants::default();
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some((variants.features, variants.alternates));
    }
    if keyword(cursor, &[("none", ())]).is_some() {
        variants.features[FeatureGroup::Ligatures as usize] = NO_LIGATURES.to_vec();
        return Some((variants.features, variants.alternates));
    }
    loop {
        variants.eat(cursor, &FeatureGroup::VARIANTS)?;
        cursor.skip_whitespace();
        if cursor.is_empty() {
            return Some((variants.features, variants.alternates));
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

/// `font-language-override`. Tags are as long as if spaces were at their end.
pub fn language_override(cursor: &mut Cursor) -> Option<Option<[u8; 4]>> {
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some(None);
    }
    let Some(Token::String(name)) = cursor.next() else { return None };
    let is_tag = (1..=4).contains(&name.len()) && name.bytes().all(|byte| (0x20..0x7f).contains(&byte));
    let mut tag = [b' '; 4];
    tag.get_mut(..name.len()).filter(|_| is_tag)?.copy_from_slice(name.as_bytes());
    Some(Some(tag))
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

/// `font-palette`.
pub fn palette(cursor: &mut Cursor) -> Option<Palette> {
    let known = [("normal", Palette::Normal), ("light", Palette::Light), ("dark", Palette::Dark)];
    keyword(cursor, &known).or_else(|| dashed(cursor).map(Palette::Named))
}

fn dashed(cursor: &mut Cursor) -> Option<Rc<str>> {
    let Some(Token::Ident(name)) = cursor.peek() else { return None };
    let name = name.starts_with("--").then(|| name.as_str().into())?;
    cursor.next();
    Some(name)
}

/// A set of colors that a font comes with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BasePalette {
    Light,
    Dark,
    Index(u32),
}

/// A `@font-palette-values` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct FontPalette {
    pub name: Rc<str>,
    /// The fonts it is for, in lower case.
    pub families: Vec<String>,
    pub base: BasePalette,
    pub colors: Vec<(u32, Color)>,
}

/// Reads a whole `@font-palette-values` rule.
pub fn font_palette(mut name: Cursor, body: Cursor) -> Option<FontPalette> {
    name.trim();
    let name = dashed(&mut name).filter(|_| name.is_empty())?;
    let mut palette =
        FontPalette { name, families: Vec::new(), base: BasePalette::Index(0), colors: Vec::new() };
    descriptors(body, |descriptor, value| palette.set(descriptor, value));
    Some(palette)
}

impl FontPalette {
    fn set(&mut self, descriptor: &str, mut value: Cursor) -> Option<()> {
        match descriptor {
            "font-family" => {
                self.families = value.split_commas().into_iter().map(family).collect::<Option<_>>()?;
            }
            "base-palette" => {
                let known = [("light", BasePalette::Light), ("dark", BasePalette::Dark)];
                let base = keyword(&mut value, &known).or_else(|| index(&mut value).map(BasePalette::Index));
                self.base = base.filter(|_| value.is_empty())?;
            }
            "override-colors" => {
                let mut colors = Vec::new();
                for mut part in value.split_commas() {
                    part.trim();
                    let index = index(&mut part)?;
                    part.skip_whitespace();
                    colors.push((index, Color::parse(&mut part).filter(|_| part.is_empty())?));
                }
                self.colors = colors;
            }
            _ => {}
        }
        Some(())
    }
}

fn index(cursor: &mut Cursor) -> Option<u32> {
    number(cursor).filter(|n| *n >= 0.0 && n.fract() == 0.0).map(|n| n as u32)
}

/// The family that a word stands for in any language.
pub(crate) fn generic(word: &str) -> Option<FontFamily> {
    Some(match word.to_ascii_lowercase().as_str() {
        "serif" => FontFamily::Serif,
        "sans-serif" => FontFamily::SansSerif,
        "monospace" => FontFamily::Monospace,
        "ui-serif" => FontFamily::UiSerif,
        "ui-sans-serif" => FontFamily::UiSansSerif,
        "ui-monospace" => FontFamily::UiMonospace,
        "ui-rounded" => FontFamily::UiRounded,
        "cursive" => FontFamily::Cursive,
        "fantasy" => FontFamily::Fantasy,
        "math" => FontFamily::Math,
        "system-ui" | "-apple-system" | "blinkmacsystemfont" => FontFamily::SystemUi,
        _ => return None,
    })
}

/// Whether a name has to be in quotes to be read as the same again.
pub(crate) fn needs_quotes(name: &str) -> bool {
    let is_word = |word: &str| {
        let is_start = |c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii();
        word.trim_start_matches('-').starts_with(is_start)
            && word.chars().all(|c| is_start(c) || c.is_ascii_digit() || c == '-')
    };
    let first = name.split(' ').next().unwrap_or_default();
    !name.split(' ').all(is_word) || is_reserved(name) || generic(first).is_some()
}

/// Whether a word is no name, as it means something for every property.
pub(crate) fn is_reserved(word: &str) -> bool {
    let word = word.to_ascii_lowercase();
    word == "default" || WIDE_KEYWORDS.contains(&&*word)
}

/// The name of a font, in lower case.
fn family(cursor: Cursor) -> Option<String> {
    family_name(cursor).map(|name| name.to_lowercase())
}

fn family_name(mut cursor: Cursor) -> Option<String> {
    cursor.trim();
    if let Some(Token::String(name)) = cursor.peek() {
        cursor.next();
        return cursor.is_empty().then(|| name.clone());
    }
    let mut words = Vec::new();
    while let Some(token) = cursor.next() {
        match token {
            Token::Ident(word) => words.push(word.as_str()),
            Token::Whitespace => {}
            _ => return None,
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// Reads what is in a block. Those that are not valid are as good as absent.
fn descriptors(mut body: Cursor, mut set: impl FnMut(&str, Cursor) -> Option<()>) {
    while !body.is_empty() {
        let mut value = body.take_until(|t| *t == Token::Semicolon);
        body.next();
        value.trim();
        let Some(Token::Ident(descriptor)) = value.next() else { continue };
        value.skip_whitespace();
        if value.eat(&Token::Colon) {
            value.trim();
            let _ = set(&descriptor.to_ascii_lowercase(), value);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FontSource {
    /// The full name of an installed font.
    Local(String),
    Url(String),
}

/// What `font-style` says in a `@font-face` rule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FaceStyle {
    Normal,
    Italic,
    /// From the least to the most that it can lean to the right, in degrees.
    Oblique([f32; 2]),
}

/// `font-style`, for text.
pub fn style(cursor: &mut Cursor) -> Option<FontStyle> {
    let known = [("normal", FontStyle::Normal), ("italic", FontStyle::Italic)];
    if let Some(style) = keyword(cursor, &known) {
        return Some(style);
    }
    let mut ahead = *cursor;
    keyword(&mut ahead, &[("oblique", ())])?;
    let style = oblique_angle(&mut ahead)?.map_or(FontStyle::Oblique(None), FontStyle::leaning);
    *cursor = ahead;
    Some(style)
}

/// The angle after `oblique` in degrees, if there is one.
fn oblique_angle(cursor: &mut Cursor) -> Option<Option<f32>> {
    let mut ahead = *cursor;
    ahead.skip_whitespace();
    let angle = match ahead.peek() {
        Some(Token::Dimension(n, unit)) => {
            ahead.next();
            calc::angle(*n, unit).map(f32::to_degrees)
        }
        // Math functions get to the nearest that is allowed.
        _ => calc::parse_angle(&mut ahead).map(|angle| angle.to_degrees().clamp(-90.0, 90.0)),
    };
    // Something else can follow in `font`.
    let Some(angle) = angle else { return Some(None) };
    if angle.abs() > 90.001 {
        return None;
    }
    *cursor = ahead;
    Some(Some(angle))
}

/// `font-style` of a `@font-face` rule. The outer `None` is a mistake.
fn face_style(cursor: &mut Cursor) -> Option<Option<FaceStyle>> {
    let known = [("auto", None), ("normal", Some(FaceStyle::Normal)), ("italic", Some(FaceStyle::Italic))];
    if let Some(style) = keyword(cursor, &known) {
        return Some(style);
    }
    keyword(cursor, &[("oblique", ())])?;
    let start = oblique_angle(cursor)?;
    let end = if start.is_some() { oblique_angle(cursor)? } else { None };
    let start = start.unwrap_or(FontStyle::USUAL_ANGLE);
    let end = end.unwrap_or(start);
    Some(Some(match [start.min(end), start.max(end)] {
        [0.0, 0.0] => FaceStyle::Normal,
        range => FaceStyle::Oblique(range),
    }))
}

/// How text looks until its font is there:
/// <https://drafts.csswg.org/css-fonts/#font-display-desc>
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FontDisplay {
    #[default]
    Auto,
    Block,
    Swap,
    Fallback,
    Optional,
}

/// A `@font-face` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFace {
    /// In lower case.
    pub family: String,
    pub name: String,
    pub sources: Vec<FontSource>,
    /// The lightest and the heaviest that it is for. `None` leaves it to the
    /// font.
    pub weight: Option<[u16; 2]>,
    /// `None` leaves it to the font.
    pub style: Option<FaceStyle>,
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
    pub display: FontDisplay,
    pub features: Vec<Setting<u32>>,
    pub variations: Vec<Setting<u32>>,
    /// The descriptors that are valid, as text.
    pub written: Vec<(String, String)>,
}

impl FontFace {
    fn empty() -> Self {
        Self {
            family: String::new(),
            name: String::new(),
            sources: Vec::new(),
            weight: None,
            style: None,
            stretch: None,
            ranges: Vec::new(),
            size_adjust: 1.0,
            ascent: None,
            descent: None,
            line_gap: None,
            display: FontDisplay::Auto,
            features: Vec::new(),
            variations: Vec::new(),
            written: Vec::new(),
        }
    }

    pub fn is_for(&self, c: char) -> bool {
        let c = u32::from(c);
        self.ranges.is_empty() || self.ranges.iter().any(|[start, end]| (*start..=*end).contains(&c))
    }

    /// How badly it suits text of a style. Less is better.
    /// <https://drafts.csswg.org/css-fonts/#font-style-matching>
    pub fn style_distance(&self, wanted: FontStyle) -> impl Ord + use<> {
        let from = |[low, high]: [f32; 2], angle: f32| {
            ((angle.clamp(low, high) - angle).abs() * 1000.0).round() as i32
        };
        match (self.style.unwrap_or(FaceStyle::Normal), wanted) {
            (FaceStyle::Normal, FontStyle::Normal) | (FaceStyle::Italic, FontStyle::Italic) => (0, 0),
            (FaceStyle::Oblique(range), FontStyle::Oblique(_)) => (0, from(range, wanted.angle())),
            (FaceStyle::Oblique(range), _) => (1, from(range, wanted.angle())),
            (FaceStyle::Italic, FontStyle::Oblique(_)) => (1, 0),
            (FaceStyle::Normal, _) | (FaceStyle::Italic, FontStyle::Normal) => (2, 0),
        }
    }

    fn set(&mut self, descriptor: &str, mut value: Cursor) -> Option<()> {
        let whole = |cursor: Cursor| cursor.is_empty().then_some(());
        match descriptor {
            "font-family" => {
                self.name = family_name(value)?;
                self.family = self.name.to_lowercase();
            }
            // It is only wrong if nothing in there can be used.
            "src" => {
                let sources: Vec<_> = value.split_commas().into_iter().filter_map(source).collect();
                self.sources = Some(sources).filter(|sources| !sources.is_empty())?;
            }
            "font-weight" => {
                self.weight = range(&mut value, weight)?;
                whole(value)?;
            }
            "font-stretch" | "font-width" => {
                self.stretch = range(&mut value, |value| stretch(value).map(|percent| percent as u16))?;
                whole(value)?;
            }
            "font-style" => {
                let style = face_style(&mut value)?;
                whole(value)?;
                self.style = style;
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
            "font-display" => {
                let known = [
                    ("auto", FontDisplay::Auto),
                    ("block", FontDisplay::Block),
                    ("swap", FontDisplay::Swap),
                    ("fallback", FontDisplay::Fallback),
                    ("optional", FontDisplay::Optional),
                ];
                let display = keyword(&mut value, &known)?;
                whole(value)?;
                self.display = display;
            }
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

pub const STRETCHES: [(&str, f32); 8] = [
    ("ultra-condensed", 50.0),
    ("extra-condensed", 62.5),
    ("condensed", 75.0),
    ("semi-condensed", 87.5),
    ("semi-expanded", 112.5),
    ("expanded", 125.0),
    ("extra-expanded", 150.0),
    ("ultra-expanded", 200.0),
];

/// Nobody has fonts that are wider, in percent.
const MAX_STRETCH: f32 = 1000.0;

/// How wide letters are, in percent.
pub fn stretch(cursor: &mut Cursor) -> Option<f32> {
    if let Some(Token::Percentage(n)) = cursor.peek() {
        cursor.next();
        return (*n >= 0.0).then_some(n.min(MAX_STRETCH));
    }
    if let Some(Token::Function(_)) = cursor.peek() {
        let percent = |leaf: &Length| if let Length::Percent(percent) = leaf { *percent } else { 0.0 };
        let percent = match calc::parse_length(cursor)? {
            Length::Percent(percent) => percent,
            Length::Calc(calc) if calc.is_percentage() => calc.evaluate(&percent),
            _ => return None,
        };
        return Some(percent.clamp(0.0, MAX_STRETCH));
    }
    keyword(cursor, &[("normal", 100.0)]).or_else(|| keyword(cursor, &STRETCHES))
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
                link::of_url(body)?;
                FontSource::Url(address.clone())
            } else if name.eq_ignore_ascii_case("local") {
                if matches!(body.tokens(), [Token::Ident(word)] if is_reserved(word)) {
                    return None;
                }
                let name = family_name(body)?;
                cursor.trim();
                // What it is like is up to the system.
                return cursor.is_empty().then_some(FontSource::Local(name));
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
        let known = [
            ("features-opentype", ()),
            ("variations", ()),
            ("color-colrv0", ()),
            ("color-colrv1", ()),
            ("palettes", ()),
        ];
        keyword(&mut part, &known).is_some() && part.is_empty()
    })
}

/// What scripts can set in a `@font-face` rule.
pub(crate) const DESCRIPTORS: [&str; 16] = [
    "ascent-override",
    "descent-override",
    "font-display",
    "font-family",
    "font-feature-settings",
    "font-language-override",
    "font-named-instance",
    "font-stretch",
    "font-style",
    "font-variation-settings",
    "font-weight",
    "font-width",
    "line-gap-override",
    "size-adjust",
    "src",
    "unicode-range",
];

/// Whether a `@font-face` rule can have a descriptor with this value. Those
/// that nobody knows count, too.
pub(crate) fn is_descriptor(name: &str, value: Cursor) -> bool {
    FontFace::empty().set(name, value).is_some()
}

/// Reads the block of a `@font-face` rule.
pub fn font_face(body: Cursor) -> Option<FontFace> {
    let mut face = FontFace::empty();
    descriptors(body, |descriptor, value| {
        face.set(descriptor, value)?;
        let text = match descriptor {
            // Also if it was written as an angle of zero.
            "font-style" if face.style == Some(FaceStyle::Normal) => "normal".to_owned(),
            _ => crate::cssom::write_tokens(value.tokens()),
        };
        face.written.retain(|(known, _)| known != descriptor);
        face.written.push((descriptor.to_owned(), text));
        Some(())
    });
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
