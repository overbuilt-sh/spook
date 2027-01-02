//! Notes over and under the text: <https://drafts.csswg.org/css-ruby/>

use super::property::keyword;
use crate::syntax::Cursor;

/// What an element is in the layout of ruby, next to its other `display`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    None,
    /// The element that holds the others.
    Ruby,
    Base,
    Text,
    Bases,
    Texts,
}

impl Role {
    pub fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::Texts)
    }

    pub(crate) fn name(self) -> Option<&'static str> {
        Some(match self {
            Self::None => return None,
            Self::Ruby => "ruby",
            Self::Base => "ruby-base",
            Self::Text => "ruby-text",
            Self::Bases => "ruby-base-container",
            Self::Texts => "ruby-text-container",
        })
    }
}

/// <https://drafts.csswg.org/css-ruby/#rubypos>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Sides {
        /// Whether every other level is on the other side.
        alternates: bool,
        under: bool,
    },
    InterCharacter,
}

impl Position {
    /// Whether the notes of a level are under the text.
    pub fn is_under(self, level: usize) -> bool {
        match self {
            Self::Sides { alternates, under } => under != (alternates && level % 2 == 1),
            Self::InterCharacter => false,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sides { alternates: true, under: false } => "alternate",
            Self::Sides { alternates: true, under: true } => "alternate under",
            Self::Sides { alternates: false, under: false } => "over",
            Self::Sides { alternates: false, under: true } => "under",
            Self::InterCharacter => "inter-character",
        }
    }
}

/// <https://drafts.csswg.org/css-ruby/#ruby-align-property>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    SpaceBetween,
    SpaceAround,
}

impl Align {
    const NAMES: [(&str, Self); 4] = [
        ("start", Self::Start),
        ("center", Self::Center),
        ("space-between", Self::SpaceBetween),
        ("space-around", Self::SpaceAround),
    ];
}

/// <https://drafts.csswg.org/css-ruby/#collapsed-ruby>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Merge {
    Separate,
    Merge,
    /// The same as `separate`, which it may be.
    Auto,
}

impl Merge {
    const NAMES: [(&str, Self); 3] =
        [("separate", Self::Separate), ("merge", Self::Merge), ("auto", Self::Auto)];
}

/// <https://drafts.csswg.org/css-ruby/#ruby-overhang>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overhang {
    Auto,
    /// Only over spaces.
    Spaces,
}

impl Overhang {
    /// `none` is the older name.
    const NAMES: [(&str, Self); 3] = [("auto", Self::Auto), ("spaces", Self::Spaces), ("none", Self::Spaces)];
}

/// How notes are laid out, which all elements inherit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RubyStyle {
    pub position: Position,
    pub align: Align,
    pub merge: Merge,
    pub overhang: Overhang,
    /// Whether lines are as high as their letters, whatever `line-height` is.
    /// No page asks for that, but the boxes in a ruby column are that way.
    pub is_tight: bool,
    /// Whether the marks of `text-emphasis` go beyond the notes of the column
    /// that the text is in, which places them. No page asks for that either.
    pub lifts_marks: bool,
    /// How far from the start of the line the base of a column is, which tab stops
    /// count from. Only layout sets this.
    pub tabs_from: f32,
}

impl Default for RubyStyle {
    fn default() -> Self {
        Self {
            position: Position::Sides { alternates: true, under: false },
            align: Align::SpaceAround,
            merge: Merge::Separate,
            overhang: Overhang::Auto,
            is_tight: false,
            tabs_from: 0.0,
            lifts_marks: false,
        }
    }
}

/// The value of one of these properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Position(Position),
    Align(Align),
    Merge(Merge),
    Overhang(Overhang),
}

/// The longhands that a [`Setting`] is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Part {
    Position,
    Align,
    Merge,
    Overhang,
}

impl Setting {
    pub(crate) fn name(self) -> &'static str {
        fn find<T: PartialEq>(names: &[(&'static str, T)], value: &T) -> &'static str {
            names.iter().find(|(_, own)| own == value).map_or("", |(name, _)| *name)
        }
        match self {
            Self::Position(position) => position.name(),
            Self::Align(align) => find(&Align::NAMES, &align),
            Self::Merge(merge) => find(&Merge::NAMES, &merge),
            Self::Overhang(overhang) => find(&Overhang::NAMES, &overhang),
        }
    }
}

impl RubyStyle {
    pub(crate) fn set(&mut self, setting: Setting) {
        match setting {
            Setting::Position(position) => self.position = position,
            Setting::Align(align) => self.align = align,
            Setting::Merge(merge) => self.merge = merge,
            Setting::Overhang(overhang) => self.overhang = overhang,
        }
    }

    pub(crate) fn get(&self, part: Part) -> Setting {
        match part {
            Part::Position => Setting::Position(self.position),
            Part::Align => Setting::Align(self.align),
            Part::Merge => Setting::Merge(self.merge),
            Part::Overhang => Setting::Overhang(self.overhang),
        }
    }
}

pub(crate) fn setting(cursor: &mut Cursor, part: Part) -> Option<Setting> {
    match part {
        Part::Position => position(cursor).map(Setting::Position),
        Part::Align => keyword(cursor, &Align::NAMES).map(Setting::Align),
        Part::Merge => keyword(cursor, &Merge::NAMES).map(Setting::Merge),
        Part::Overhang => keyword(cursor, &Overhang::NAMES).map(Setting::Overhang),
    }
}

/// `[ alternate || [ over | under ] ] | inter-character`
fn position(cursor: &mut Cursor) -> Option<Position> {
    if keyword(cursor, &[("inter-character", ())]).is_some() {
        return Some(Position::InterCharacter);
    }
    let (mut alternates, mut under) = (false, None);
    loop {
        cursor.skip_whitespace();
        if !alternates && keyword(cursor, &[("alternate", ())]).is_some() {
            alternates = true;
        } else if under.is_none()
            && let Some(side) = keyword(cursor, &[("over", false), ("under", true)])
        {
            under = Some(side);
        } else {
            break;
        }
    }
    (alternates || under.is_some()).then_some(Position::Sides { alternates, under: under.unwrap_or(false) })
}
