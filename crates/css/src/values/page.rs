//! Pages for printing: <https://drafts.csswg.org/css-page-3/>

use super::Length;
use super::property::{keyword, length};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// Sizes of paper that have a name, in pixels and higher than wide.
const PAPERS: [(&str, [f32; 2]); 10] = {
    const MM: f32 = 96.0 / 25.4;
    const IN: f32 = 96.0;
    [
        ("a5", [148.0 * MM, 210.0 * MM]),
        ("a4", [210.0 * MM, 297.0 * MM]),
        ("a3", [297.0 * MM, 420.0 * MM]),
        ("b5", [176.0 * MM, 250.0 * MM]),
        ("b4", [250.0 * MM, 353.0 * MM]),
        ("jis-b5", [182.0 * MM, 257.0 * MM]),
        ("jis-b4", [257.0 * MM, 364.0 * MM]),
        ("letter", [8.5 * IN, 11.0 * IN]),
        ("legal", [8.5 * IN, 14.0 * IN]),
        ("ledger", [11.0 * IN, 17.0 * IN]),
    ]
};

/// What `size` says.
#[derive(Clone, Debug, PartialEq)]
pub enum PageSize {
    Lengths(Length, Length),
    /// A size, or that of the paper there is, and whether it has to be wider
    /// than high.
    Paper(Option<[f32; 2]>, Option<bool>),
}

/// Reads `size`, and writes it as scripts see it.
pub fn page_size(mut cursor: Cursor) -> Option<(PageSize, String)> {
    cursor.trim();
    if keyword(&mut cursor, &[("auto", ())]).is_some() {
        return cursor.is_empty().then(|| (PageSize::Paper(None, None), "auto".to_owned()));
    }
    let papers = PAPERS.map(|paper| (paper.0, paper));
    let turns = [("portrait", false), ("landscape", true)];
    let (mut paper, mut is_wide) = (None, None);
    while paper.is_none() || is_wide.is_none() {
        cursor.skip_whitespace();
        if paper.is_none()
            && let Some(found) = keyword(&mut cursor, &papers)
        {
            paper = Some(found);
        } else if is_wide.is_none()
            && let Some(found) = keyword(&mut cursor, &turns)
        {
            is_wide = Some(found);
        } else {
            break;
        }
    }
    cursor.skip_whitespace();
    if paper.is_some() || is_wide.is_some() {
        // Paper is higher than wide by itself.
        let turn = is_wide.filter(|is_wide| paper.is_none() || *is_wide);
        let turn = turn.map(|is_wide| if is_wide { "landscape" } else { "portrait" });
        let text = paper.map(|(name, _)| name).into_iter().chain(turn).collect::<Vec<_>>().join(" ");
        let size = PageSize::Paper(paper.map(|(_, size)| size), is_wide);
        return cursor.is_empty().then_some((size, text));
    }
    let mut side = || {
        cursor.skip_whitespace();
        let before = cursor;
        let side = length(&mut cursor)?;
        let is_valid = match side {
            Length::Percent(_) => false,
            Length::Px(n) | Length::Em(n) | Length::Rem(n) => n >= 0.0,
            _ => true,
        };
        let count = before.tokens().len() - cursor.tokens().len();
        if !is_valid {
            cursor = before;
            return None;
        }
        Some((side, crate::cssom::write_tokens(&before.tokens()[..count])))
    };
    let (width, mut text) = side()?;
    let mut height = width.clone();
    if let Some((other, written)) = side() {
        if other != width {
            text = format!("{text} {written}");
        }
        height = other;
    }
    cursor.skip_whitespace();
    cursor.is_empty().then_some((PageSize::Lengths(width, height), text))
}

/// Reads `page-orientation`, as quarters of a turn to the right.
pub fn page_orientation(mut cursor: Cursor) -> Option<(i8, String)> {
    cursor.trim();
    let words = [("upright", 0), ("rotate-left", -1), ("rotate-right", 1)];
    let turns = keyword(&mut cursor, &words)?;
    let (word, _) = words.into_iter().find(|(_, other)| *other == turns)?;
    cursor.is_empty().then(|| (turns, word.to_owned()))
}

/// The pages that a rule is about.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageSelector {
    pub name: Option<Rc<str>>,
    pub first: bool,
    pub blank: bool,
    pub left: bool,
    pub right: bool,
}

/// What selectors ask about a page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageFacts<'a> {
    /// How many pages are before it.
    pub index: usize,
    pub name: Option<&'a str>,
    /// Whether it is only there because of what has to be on a side.
    pub is_blank: bool,
    /// Whether the first page is on the left.
    pub starts_left: bool,
}

impl PageFacts<'_> {
    pub fn is_left(&self) -> bool {
        self.index.is_multiple_of(2) == self.starts_left
    }
}

impl PageSelector {
    pub fn matches(&self, page: PageFacts) -> bool {
        self.name.as_deref().is_none_or(|name| page.name == Some(name))
            && (!self.first || page.index == 0)
            && (!self.blank || page.is_blank)
            && (!self.left || page.is_left())
            && (!self.right || !page.is_left())
    }

    pub fn specificity(&self) -> [u8; 3] {
        let count = |flags: &[bool]| flags.iter().map(|flag| u8::from(*flag)).sum();
        [self.name.is_some().into(), count(&[self.first, self.blank]), count(&[self.left, self.right])]
    }

    fn parse(mut cursor: Cursor) -> Option<Self> {
        cursor.trim();
        let mut found = Self::default();
        if let Some(Token::Ident(name)) = cursor.peek() {
            cursor.next();
            // Names like those of custom properties mean something else.
            if name.starts_with("--") {
                return None;
            }
            found.name = Some(name.as_str().into());
        } else if cursor.is_empty() {
            return None;
        }
        while !cursor.is_empty() {
            if !cursor.eat(&Token::Colon) {
                return None;
            }
            let Some(Token::Ident(word)) = cursor.next() else { return None };
            match word.to_ascii_lowercase().as_str() {
                "first" => found.first = true,
                "blank" => found.blank = true,
                "left" => found.left = true,
                "right" => found.right = true,
                _ => return None,
            }
        }
        Some(found)
    }
}

/// Reads what is before the block of an `@page`. An empty list is about all
/// pages.
pub fn page_selectors(mut cursor: Cursor) -> Option<Vec<PageSelector>> {
    cursor.trim();
    if cursor.is_empty() {
        return Some(Vec::new());
    }
    cursor.split_commas().into_iter().map(PageSelector::parse).collect()
}

/// Boxes in the margins of a page, by the names of their rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarginBox {
    TopLeftCorner,
    TopLeft,
    TopCenter,
    TopRight,
    TopRightCorner,
    RightTop,
    RightMiddle,
    RightBottom,
    BottomRightCorner,
    BottomRight,
    BottomCenter,
    BottomLeft,
    BottomLeftCorner,
    LeftBottom,
    LeftMiddle,
    LeftTop,
}

impl MarginBox {
    pub const ALL: [(&str, Self); 16] = [
        ("top-left-corner", Self::TopLeftCorner),
        ("top-left", Self::TopLeft),
        ("top-center", Self::TopCenter),
        ("top-right", Self::TopRight),
        ("top-right-corner", Self::TopRightCorner),
        ("right-top", Self::RightTop),
        ("right-middle", Self::RightMiddle),
        ("right-bottom", Self::RightBottom),
        ("bottom-right-corner", Self::BottomRightCorner),
        ("bottom-right", Self::BottomRight),
        ("bottom-center", Self::BottomCenter),
        ("bottom-left", Self::BottomLeft),
        ("bottom-left-corner", Self::BottomLeftCorner),
        ("left-bottom", Self::LeftBottom),
        ("left-middle", Self::LeftMiddle),
        ("left-top", Self::LeftTop),
    ];

    /// <https://drafts.csswg.org/css-page-3/#margin-text-alignment>
    pub fn usual_alignment(self) -> &'static str {
        match self {
            Self::TopLeftCorner | Self::BottomLeftCorner | Self::TopRight | Self::BottomRight => {
                "text-align: right; vertical-align: middle"
            }
            Self::TopRightCorner | Self::BottomRightCorner | Self::TopLeft | Self::BottomLeft => {
                "text-align: left; vertical-align: middle"
            }
            Self::TopCenter | Self::BottomCenter | Self::LeftMiddle | Self::RightMiddle => {
                "text-align: center; vertical-align: middle"
            }
            Self::LeftTop | Self::RightTop => "text-align: center; vertical-align: top",
            Self::LeftBottom | Self::RightBottom => "text-align: center; vertical-align: bottom",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|(other, _)| name.eq_ignore_ascii_case(other)).map(|(_, found)| *found)
    }
}
