//! How text is written and wrapped: <https://drafts.csswg.org/css-text/>

use super::decoration::UnderlinePosition;
use super::inline::TextEdge;
use super::writing::{Combine, Orientation};
use super::{LengthPercentage, TextAlign};
use std::rc::Rc;

/// Text properties that rarely change.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// Added after every letter and after every space. Percentages are of the
    /// font size.
    pub letter_spacing: LengthPercentage,
    pub word_spacing: LengthPercentage,
    pub transform: TextTransform,
    pub tab_size: TabSize,
    pub word_space: WordSpace,
    pub overflow_wrap: OverflowWrap,
    pub word_break: WordBreak,
    pub line_break: LineBreak,
    /// Whether soft hyphens allow breaks.
    pub hyphens: bool,
    /// What shows where a word is broken, if not a hyphen.
    pub hyphen: Option<Rc<str>>,
    /// `None` is `auto`.
    pub align_last: Option<TextAlign>,
    /// Whether `text-align-last` was `match-parent`.
    pub align_last_match_parent: bool,
    /// How `text-align: justify` stretches lines.
    pub justify: TextJustify,
    /// How lines are chosen: `auto`, `balance` and the rest.
    pub wrap_style: TextWrapStyle,
    /// How far underlines are below the baseline. `None` is `auto`.
    pub underline_offset: Option<LengthPercentage>,
    pub underline_position: UnderlinePosition,
    /// Whether underlines stop around letters that they would cross.
    pub skips_ink: bool,
    pub orientation: Orientation,
    pub combines: Combine,
    /// Where the text of a line starts and ends for `text-box-trim`. `None` is
    /// `auto`.
    pub box_edges: Option<[TextEdge; 2]>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            letter_spacing: LengthPercentage::ZERO,
            word_spacing: LengthPercentage::ZERO,
            transform: TextTransform::default(),
            tab_size: TabSize::Spaces(8.0),
            word_space: WordSpace::default(),
            overflow_wrap: OverflowWrap::Normal,
            word_break: WordBreak::Normal,
            line_break: LineBreak::Auto,
            hyphens: true,
            hyphen: None,
            align_last: None,
            align_last_match_parent: false,
            justify: TextJustify::Auto,
            wrap_style: TextWrapStyle::Auto,
            underline_offset: None,
            underline_position: UnderlinePosition::Auto,
            skips_ink: true,
            orientation: Orientation::Mixed,
            combines: Combine::None,
            box_edges: None,
        }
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
    /// Like `overflow-wrap: anywhere`.
    BreakWord,
}

/// How justification stretches a line:
/// <https://drafts.csswg.org/css-text-4/#text-justify-property>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextJustify {
    #[default]
    Auto,
    None,
    InterWord,
    InterCharacter,
}

impl TextJustify {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::InterWord => "inter-word",
            Self::InterCharacter => "inter-character",
        }
    }

    pub fn justifies(self) -> bool {
        self != Self::None
    }
}

/// How word boundaries are turned into visible space:
/// <https://drafts.csswg.org/css-text-4/#word-space-transform>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WordSpace {
    pub separator: Option<WordSpaceSeparator>,
    pub auto_phrase: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordSpaceSeparator {
    Space,
    IdeographicSpace,
}

impl WordSpaceSeparator {
    pub fn character(self) -> char {
        match self {
            Self::Space => ' ',
            Self::IdeographicSpace => '\u{3000}',
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Space => "space",
            Self::IdeographicSpace => "ideographic-space",
        }
    }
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

/// A content language, as far as typography depends on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    Unknown,
    Other,
    Japanese,
    Chinese,
    Korean,
    Turkish,
    Dutch,
    Greek,
    Lithuanian,
}

impl Language {
    pub fn from_tag(tag: &str) -> Self {
        let mut subtags = tag.split(['-', '_']);
        let primary = subtags.next().unwrap_or_default().to_ascii_lowercase();
        // A script subtag says which writing system a language is written
        // in: <https://drafts.csswg.org/css-text/#script-tagging>
        let script = subtags
            .find(|part| part.len() == 4 && part.chars().all(|c| c.is_ascii_alphabetic()))
            .map(str::to_ascii_lowercase);
        if let Some(script) = &script {
            match script.as_str() {
                "hrkt" | "hira" | "kana" | "jpan" => return Self::Japanese,
                "hang" | "kore" => return Self::Korean,
                "hani" | "hanb" | "hans" | "hant" | "bopo" => {
                    return match primary.as_str() {
                        "ja" => Self::Japanese,
                        "zh" => Self::Chinese,
                        _ => Self::Other,
                    };
                }
                _ => return Self::Other,
            }
        }
        match primary.as_str() {
            "" => Self::Unknown,
            "ja" => Self::Japanese,
            "zh" => Self::Chinese,
            "ko" => Self::Korean,
            "tr" => Self::Turkish,
            "nl" => Self::Dutch,
            "el" => Self::Greek,
            "lt" => Self::Lithuanian,
            _ => Self::Other,
        }
    }

    pub fn is_cjk(self) -> bool {
        matches!(self, Self::Japanese | Self::Chinese)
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
