//! Columns, and where content may be cut in pieces:
//! <https://drafts.csswg.org/css-multicol-2/>, <https://drafts.csswg.org/css-break/>

pub(crate) mod gaps;
use super::counter_style::custom_ident;
use super::property::{Longhand, Value, integer, keyword, non_negative_fixed_length};
use super::{BorderStyle, Color};
use crate::syntax::{Cursor, Token};
pub use gaps::{List, Rules};

/// How the content of a box is split into columns.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnStyle {
    /// `None` is `auto`, here and below.
    pub count: Option<u32>,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub wrap: ColumnWrap,
    pub fill: ColumnFill,
    pub rule: Rules,
    pub row_rule: Rules,
    pub column_over_row: bool,
}

/// The line between two columns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    pub width: f32,
    pub style: BorderStyle,
    /// `None` is that of the text.
    pub color: Option<Color>,
}

impl Default for ColumnStyle {
    fn default() -> Self {
        Self {
            count: None,
            width: None,
            height: None,
            wrap: ColumnWrap::Auto,
            fill: ColumnFill::Balance,
            rule: Rules::default(),
            row_rule: Rules::default(),
            column_over_row: false,
        }
    }
}

impl ColumnStyle {
    pub fn inset(&self, i: u8) -> &Option<super::LengthPercentage> {
        let rules = if i < 4 { &self.rule } else { &self.row_rule };
        &rules.insets[usize::from(i % 4)]
    }
    pub(crate) fn inset_mut(&mut self, i: u8) -> &mut Option<super::LengthPercentage> {
        let rules = if i < 4 { &mut self.rule } else { &mut self.row_rule };
        &mut rules.insets[usize::from(i % 4)]
    }
    pub fn makes_columns(&self) -> bool {
        self.count.is_some() || self.width.is_some()
    }

    /// Whether columns that do not fit go below the others.
    pub fn wraps(&self) -> bool {
        match self.wrap {
            ColumnWrap::Auto => self.height.is_some(),
            ColumnWrap::Wrap => true,
            ColumnWrap::NoWrap => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnFill {
    Auto,
    Balance,
    BalanceAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnWrap {
    Auto,
    Wrap,
    NoWrap,
}

/// What `break-before`, `break-after` and `break-inside` say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Break {
    #[default]
    Auto,
    Avoid,
    AvoidPage,
    AvoidColumn,
    AvoidRegion,
    Page,
    Left,
    Right,
    Recto,
    Verso,
    Column,
    Region,
}

/// Those that `break-inside` takes come first.
pub(crate) const BREAKS: [(&str, Break); 12] = [
    ("auto", Break::Auto),
    ("avoid", Break::Avoid),
    ("avoid-page", Break::AvoidPage),
    ("avoid-column", Break::AvoidColumn),
    ("avoid-region", Break::AvoidRegion),
    ("page", Break::Page),
    ("left", Break::Left),
    ("right", Break::Right),
    ("recto", Break::Recto),
    ("verso", Break::Verso),
    ("column", Break::Column),
    ("region", Break::Region),
];

impl Break {
    /// Whether this starts another column.
    pub fn is_column(self) -> bool {
        self == Self::Column
    }

    /// Whether this starts another page.
    pub fn is_page(self) -> bool {
        matches!(self, Self::Page | Self::Left | Self::Right | Self::Recto | Self::Verso)
    }

    /// Whether columns should not be cut here.
    pub fn is_avoided_in_columns(self) -> bool {
        matches!(self, Self::Avoid | Self::AvoidColumn)
    }

    /// The same for pages.
    pub fn is_avoided_on_pages(self) -> bool {
        matches!(self, Self::Avoid | Self::AvoidPage)
    }
}

/// Where a box may be cut in pieces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Breaks {
    pub before: Break,
    pub after: Break,
    pub inside: Break,
    /// Whether it names its page, and does not only follow its parent.
    pub names_page: bool,
    /// Whether it goes across all columns.
    pub spans: bool,
    /// Whether every piece gets borders and padding of its own.
    pub clones: bool,
}

/// How many lines stay together at the end and the start of a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TogetherLines {
    pub orphans: u32,
    pub widows: u32,
}

impl Default for TogetherLines {
    fn default() -> Self {
        Self { orphans: 2, widows: 2 }
    }
}

pub(super) fn parse(cursor: &mut Cursor, property: Longhand) -> Option<Value> {
    match property {
        Longhand::ColumnCount | Longhand::FlexLineCount | Longhand::Orphans | Longhand::Widows => {
            if property == Longhand::ColumnCount && keyword(cursor, &[("auto", ())]).is_some() {
                return Some(Value::Auto);
            }
            let is_plain = matches!(cursor.peek(), Some(Token::Number(_)));
            match integer(cursor)? {
                Value::Number(n) if n >= 1.0 || !is_plain => Some(Value::Number(n.max(1.0))),
                _ => None,
            }
        }
        Longhand::ColumnWidth | Longhand::ColumnHeight => keyword(cursor, &[("auto", Value::Auto)])
            .or_else(|| non_negative_fixed_length(cursor).map(Value::Length)),
        Longhand::ColumnWrap => {
            let words =
                [("auto", ColumnWrap::Auto), ("wrap", ColumnWrap::Wrap), ("nowrap", ColumnWrap::NoWrap)];
            keyword(cursor, &words).map(Value::ColumnWrap)
        }
        Longhand::ColumnFill => {
            let words = [
                ("auto", ColumnFill::Auto),
                ("balance", ColumnFill::Balance),
                ("balance-all", ColumnFill::BalanceAll),
            ];
            keyword(cursor, &words).map(Value::ColumnFill)
        }
        Longhand::ColumnSpan => keyword(cursor, &[("none", Value::Flag(false)), ("all", Value::Flag(true))]),
        Longhand::DecorationBreak => {
            keyword(cursor, &[("slice", Value::Flag(false)), ("clone", Value::Flag(true))])
        }
        Longhand::Page => {
            if keyword(cursor, &[("auto", ())]).is_some() {
                return Some(Value::PageName(None));
            }
            custom_ident(cursor).map(|name| Value::PageName(Some(name)))
        }
        Longhand::BreakInside => keyword(cursor, &BREAKS[..5]).map(Value::Break),
        _ => keyword(cursor, &BREAKS).map(Value::Break),
    }
}

/// `page-break-before` and so on.
pub(super) fn page_break(cursor: &mut Cursor, inside: bool) -> Option<Value> {
    let words = [
        ("auto", Break::Auto),
        ("avoid", Break::Avoid),
        ("always", Break::Page),
        ("left", Break::Left),
        ("right", Break::Right),
    ];
    keyword(cursor, if inside { &words[..2] } else { &words }).map(Value::Break)
}

/// `-webkit-column-break-before` and so on, which only Safari still has.
pub(super) fn column_break(cursor: &mut Cursor, inside: bool) -> Option<Value> {
    let words = [("auto", Break::Auto), ("avoid", Break::Avoid), ("always", Break::Column)];
    keyword(cursor, if inside { &words[..2] } else { &words }).map(Value::Break)
}

/// The width, count and height that `columns` gives.
pub(super) fn columns(mut cursor: Cursor) -> Option<[Value; 3]> {
    let (mut width, mut count, mut height) = (None, None, Value::Auto);
    let mut parts = 0;
    while !cursor.is_empty() && !matches!(cursor.peek(), Some(Token::Delim('/'))) {
        parts += 1;
        if keyword(&mut cursor, &[("auto", ())]).is_none() {
            if count.is_none()
                && let Some(value) = parse(&mut cursor, Longhand::ColumnCount)
            {
                count = Some(value);
            } else if width.is_none() {
                width = Some(parse(&mut cursor, Longhand::ColumnWidth)?);
            } else {
                return None;
            }
        }
        cursor.skip_whitespace();
    }
    if !(1..=2).contains(&parts) {
        return None;
    }
    if cursor.next().is_some() {
        cursor.skip_whitespace();
        height = parse(&mut cursor, Longhand::ColumnHeight)?;
        cursor.skip_whitespace();
    }
    cursor.is_empty().then(|| [width.unwrap_or(Value::Auto), count.unwrap_or(Value::Auto), height])
}
