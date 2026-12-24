//! How text is written and wrapped: <https://drafts.csswg.org/css-text/>

use super::decoration::{Emphasis, SkipSpaces, UnderlinePosition};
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
    pub overflow_wrap: OverflowWrap,
    pub word_break: WordBreak,
    /// `line-break: anywhere`.
    pub breaks_anywhere: bool,
    /// Whether text decorations and marks skip spaces, and where.
    pub skips_spaces: SkipSpaces,
    /// How emphasis marks look and where they go.
    pub emphasis: Option<Rc<Emphasis>>,
    /// Whether soft hyphens allow breaks.
    pub hyphens: bool,
    /// What shows where a word is broken, if not a hyphen.
    pub hyphen: Option<Rc<str>>,
    /// `None` is `auto`.
    pub align_last: Option<TextAlign>,
    /// Whether `text-align: justify` may stretch lines.
    pub justifies: bool,
    /// Whether lines should be about equally long.
    pub balance: bool,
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
            overflow_wrap: OverflowWrap::Normal,
            word_break: WordBreak::Normal,
            breaks_anywhere: false,
            skips_spaces: SkipSpaces::default(),
            emphasis: None,
            hyphens: true,
            hyphen: None,
            align_last: None,
            justifies: true,
            balance: false,
            underline_offset: None,
            underline_position: UnderlinePosition::default(),
            skips_ink: true,
            orientation: Orientation::Mixed,
            combines: Combine::None,
            box_edges: None,
        }
    }
}

impl TextStyle {
    /// The element's own emphasis marks, if it says anything about them.
    pub fn emphasis_mut(&mut self) -> &mut Emphasis {
        Rc::make_mut(self.emphasis.get_or_insert_with(|| Rc::new(Emphasis::default())))
    }

    /// Leaves emphasis out again when everything in it is what it starts as.
    pub fn settle_emphasis(&mut self) {
        if let Some(emphasis) = &self.emphasis
            && emphasis.style == super::decoration::EmphasisStyle::None
            && emphasis.color.is_none()
            && emphasis.position == super::decoration::EmphasisPosition::default()
        {
            self.emphasis = None;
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

/// What happens to spaces and line breaks in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spaces {
    Collapse,
    PreserveBreaks,
    Preserve,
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
        self.spaces != Spaces::Collapse
    }

    /// Whether spaces at the end of a line may stick out of it.
    pub fn hangs(self) -> bool {
        self.collapses_spaces() || (self.wraps && self.spaces != Spaces::BreakSpaces)
    }
}
