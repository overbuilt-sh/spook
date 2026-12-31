//! How text is written and wrapped: <https://drafts.csswg.org/css-text/>

use super::decoration::{UnderlinePosition, UnderlineSide};
use super::emphasis;
use super::inline::TextEdge;
use super::ruby::RubyStyle;
use super::writing::{Combine, Orientation};
use super::{Color, Language, LengthPercentage, TextAlign};
use std::rc::Rc;

/// Text properties that rarely change.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// What the document says, not a property.
    pub language: Language,
    /// Added after every letter and after every space. Percentages are of the
    /// font size.
    pub letter_spacing: LengthPercentage,
    pub word_spacing: LengthPercentage,
    pub transform: TextTransform,
    pub tab_size: TabSize,
    pub overflow_wrap: OverflowWrap,
    pub word_break: WordBreak,
    pub line_break: LineBreak,
    pub autospace: TextAutospace,
    /// Whether words may be cut with a hyphen.
    pub hyphens: Hyphens,
    /// What shows where a word is broken, if not a hyphen.
    pub hyphen: Option<Rc<str>>,
    /// `None` is `auto`.
    pub align_last: Option<TextAlign>,
    /// Where `text-align: justify` stretches lines, if it may.
    pub justifies: Justify,
    /// How lines are chosen: `auto`, `balance` and the rest.
    pub wrap_style: TextWrapStyle,
    /// How far underlines are below the baseline. `None` is `auto`.
    pub underline_offset: Option<LengthPercentage>,
    pub underline_position: UnderlinePosition,
    /// The side of vertical text that underlines are asked for.
    pub underline_side: Option<UnderlineSide>,
    /// Whether underlines stop around letters that they would cross.
    pub skips_ink: bool,
    pub emphasis_style: emphasis::Style,
    /// `None` is `currentcolor`, which follows the text even after inheritance.
    pub emphasis_color: Option<Color>,
    pub emphasis_position: emphasis::Position,
    pub ruby: RubyStyle,
    pub orientation: Orientation,
    pub combines: Combine,
    /// Where the text of a line starts and ends for `text-box-trim`. `None` is
    /// `auto`.
    pub box_edges: Option<[TextEdge; 2]>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            language: Language::default(),
            letter_spacing: LengthPercentage::ZERO,
            word_spacing: LengthPercentage::ZERO,
            transform: TextTransform::default(),
            tab_size: TabSize::Spaces(8.0),
            overflow_wrap: OverflowWrap::Normal,
            word_break: WordBreak::Normal,
            line_break: LineBreak::Auto,
            autospace: TextAutospace::NONE,
            hyphens: Hyphens::Manual,
            hyphen: None,
            align_last: None,
            justifies: Justify::Auto,
            wrap_style: TextWrapStyle::Auto,
            underline_offset: None,
            underline_position: UnderlinePosition::Auto,
            underline_side: None,
            skips_ink: true,
            emphasis_style: emphasis::Style::None,
            emphasis_color: None,
            emphasis_position: emphasis::Position::Auto,
            ruby: RubyStyle::default(),
            orientation: Orientation::Mixed,
            combines: Combine::None,
            box_edges: None,
        }
    }
}

/// <https://drafts.csswg.org/css-text/#hyphens-property>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hyphens {
    /// Soft hyphens do not count either.
    None,
    /// Only soft hyphens allow breaks.
    Manual,
    /// The same, as nothing here knows where else words can be cut.
    Auto,
}

impl Hyphens {
    pub(crate) const NAMES: [(&'static str, Self); 3] =
        [("none", Self::None), ("manual", Self::Manual), ("auto", Self::Auto)];

    pub(crate) fn name(self) -> &'static str {
        Self::NAMES[self as usize].0
    }
}

/// <https://drafts.csswg.org/css-text/#text-justify-property>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Auto,
    None,
    InterWord,
    InterCharacter,
}

impl Justify {
    pub(crate) const NAMES: [(&'static str, Self); 5] = [
        ("auto", Self::Auto),
        ("none", Self::None),
        ("inter-word", Self::InterWord),
        ("inter-character", Self::InterCharacter),
        // An old name of the one before.
        ("distribute", Self::InterCharacter),
    ];

    pub(crate) fn name(self) -> &'static str {
        Self::NAMES[self as usize].0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextTransform {
    pub case: Option<Case>,
    pub full_width: bool,
    pub full_size_kana: bool,
    /// Whether text of a single letter is slanted as variables are.
    pub is_math: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Upper,
    Lower,
    Capitalize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabSize {
    Spaces(f32),
    Px(f32),
}

/// Whether words that do not fit on a line may be cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverflowWrap {
    Normal,
    BreakWord,
    /// The same, and it also counts for the smallest width of a box.
    Anywhere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordBreak {
    Normal,
    BreakAll,
    KeepAll,
    /// Words that have no spaces between them are not told apart.
    Manual,
    /// Like `overflow-wrap: anywhere`.
    BreakWord,
}

/// How strictly lines may be broken: <https://drafts.csswg.org/css-text/#line-break-property>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineBreak {
    #[default]
    Auto,
    Loose,
    Normal,
    Strict,
    Anywhere,
}

impl LineBreak {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Loose => "loose",
            Self::Normal => "normal",
            Self::Strict => "strict",
            Self::Anywhere => "anywhere",
        }
    }
}

/// What happens to spaces and line breaks in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spaces {
    Collapse,
    /// All white space is removed.
    Discard,
    PreserveBreaks,
    Preserve,
    /// Spaces are kept, and tabs and line feeds become spaces.
    PreserveSpaces,
    /// Preserved spaces take up room at the end of lines, and can go on in the
    /// next one.
    BreakSpaces,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WhiteSpace {
    pub spaces: Spaces,
    pub wraps: bool,
}

impl WhiteSpace {
    pub const NORMAL: Self = Self { spaces: Spaces::Collapse, wraps: true };
    pub const PRE: Self = Self { spaces: Spaces::Preserve, wraps: false };

    pub fn collapses_spaces(self) -> bool {
        matches!(self.spaces, Spaces::Collapse | Spaces::PreserveBreaks)
    }

    pub fn preserves_newlines(self) -> bool {
        matches!(self.spaces, Spaces::PreserveBreaks | Spaces::Preserve | Spaces::BreakSpaces)
    }

    /// Whether spaces at the end of a line may stick out of it.
    pub fn hangs(self) -> bool {
        match self.spaces {
            Spaces::Collapse | Spaces::PreserveBreaks => true,
            Spaces::Preserve | Spaces::PreserveSpaces => self.wraps,
            Spaces::BreakSpaces | Spaces::Discard => false,
        }
    }
}

/// How lines are wrapped when there is a choice.
/// <https://drafts.csswg.org/css-text-4/#text-wrap-style-property>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextWrapStyle {
    #[default]
    Auto,
    Balance,
    Stable,
    Pretty,
    AvoidShortLastLine,
}

impl TextWrapStyle {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Balance => "balance",
            Self::Stable => "stable",
            Self::Pretty => "pretty",
            Self::AvoidShortLastLine => "avoid-short-last-line",
        }
    }
}

/// Space before lines: <https://drafts.csswg.org/css-text/#text-indent-property>
#[derive(Clone, Debug, PartialEq)]
pub struct TextIndent<L = LengthPercentage> {
    pub length: L,
    /// Whether it goes before all the other lines instead.
    pub hanging: bool,
    /// Whether lines after a forced break count as first lines too.
    pub each_line: bool,
    /// Whether this is for text that follows other blocks of the same
    /// container, so that the first line of that is elsewhere. Not a property.
    pub continues: bool,
}

impl Default for TextIndent {
    fn default() -> Self {
        Self { length: LengthPercentage::ZERO, hanging: false, each_line: false, continues: false }
    }
}

impl TextIndent {
    /// The space before the first line, before lines after a forced break, and
    /// before all others, for a block of some width.
    pub fn starts(&self, width: f32) -> [f32; 3] {
        let length = self.length.resolve(width);
        [!self.continues || self.each_line, self.each_line, false]
            .map(|is_first| if is_first != self.hanging { length } else { 0.0 })
    }
}

/// Where a little space is added between scripts:
/// <https://drafts.csswg.org/css-text-4/#text-autospace-property>
///
/// Bits are in the order the keywords are written. Nothing is added at first, as
/// in other browsers, although the specification starts with `normal`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextAutospace(u8);

impl TextAutospace {
    pub const NONE: Self = Self(0);
    pub const ALPHA: Self = Self(1);
    pub const NUMERIC: Self = Self(2);
    pub const PUNCTUATION: Self = Self(4);
    pub const INSERT: Self = Self(8);
    pub const REPLACE: Self = Self(16);
    pub const NORMAL: Self = Self(32);
    pub const AUTO: Self = Self(64);

    /// Between ideographs and letters of other scripts.
    pub fn spaces_letters(self) -> bool {
        self.0 & (Self::ALPHA.0 | Self::NORMAL.0 | Self::AUTO.0) != 0
    }

    /// Between ideographs and digits.
    pub fn spaces_digits(self) -> bool {
        self.0 & (Self::NUMERIC.0 | Self::NORMAL.0 | Self::AUTO.0) != 0
    }

    /// Adds a keyword, unless it does not go with those before.
    pub fn insert(&mut self, part: Self) -> bool {
        let modes = Self::INSERT.0 | Self::REPLACE.0;
        let is_free = self.0 & part.0 == 0 && (part.0 & modes == 0 || self.0 & modes == 0);
        self.0 |= part.0;
        is_free
    }

    /// The keywords, in canonical order.
    pub fn text(self) -> String {
        let words = [
            (Self::ALPHA, "ideograph-alpha"),
            (Self::NUMERIC, "ideograph-numeric"),
            (Self::PUNCTUATION, "punctuation"),
            (Self::INSERT, "insert"),
            (Self::REPLACE, "replace"),
            (Self::NORMAL, "normal"),
            (Self::AUTO, "auto"),
        ];
        let words = words.into_iter().filter(|(part, _)| self.0 & part.0 != 0);
        let words: Vec<&str> = words.map(|(_, name)| name).collect();
        if words.is_empty() { "no-autospace".to_owned() } else { words.join(" ") }
    }
}

/// Where white space is trimmed: <https://drafts.csswg.org/css-text-4/#white-space-trim>
///
/// Bits are in the order the keywords are written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WhiteSpaceTrim(u8);

impl WhiteSpaceTrim {
    pub const NONE: Self = Self(0);
    pub const BEFORE: Self = Self(1);
    pub const AFTER: Self = Self(2);
    pub const INNER: Self = Self(4);

    pub fn is_none(self) -> bool {
        self.0 == 0
    }

    pub fn contains(self, part: Self) -> bool {
        self.0 & part.0 != 0
    }

    /// Adds a keyword, returning whether it was not there before.
    pub fn insert(&mut self, part: Self) -> bool {
        let had = self.contains(part);
        self.0 |= part.0;
        !had
    }

    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The keywords, in canonical order.
    pub fn words(self) -> impl Iterator<Item = &'static str> {
        [(Self::BEFORE, "discard-before"), (Self::AFTER, "discard-after"), (Self::INNER, "discard-inner")]
            .into_iter()
            .filter(move |(part, _)| self.contains(*part))
            .map(|(_, name)| name)
    }
}
