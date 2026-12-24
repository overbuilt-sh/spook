//! How boxes sit in the space they are given:
//! <https://drafts.csswg.org/css-align/>
//!
//! Known gap: `last baseline` only does what it falls back to.

use super::property::keyword;
use super::{Align, Distribute};
use crate::syntax::Cursor;

/// An alignment as it is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alignment {
    pub place: Place,
    /// Whether what is too large stays at the start, if that is said.
    pub safe: Option<bool>,
    /// Whether children take it over, which is only for `justify-items`.
    pub legacy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Auto,
    Normal,
    Stretch,
    Baseline,
    LastBaseline,
    Center,
    Start,
    End,
    /// Those of the item itself, whose text can run the other way.
    SelfStart,
    SelfEnd,
    /// Those that `flex-direction` and `flex-wrap` turn around.
    FlexStart,
    FlexEnd,
    Left,
    Right,
    /// In the middle of the default anchor.
    AnchorCenter,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

const POSITIONS: [(&str, Place); 9] = [
    ("center", Place::Center),
    ("start", Place::Start),
    ("end", Place::End),
    ("flex-start", Place::FlexStart),
    ("flex-end", Place::FlexEnd),
    ("flow-start", Place::FlexStart),
    ("flow-end", Place::FlexEnd),
    ("self-start", Place::SelfStart),
    ("self-end", Place::SelfEnd),
];
const SIDES: [(&str, Place); 2] = [("left", Place::Left), ("right", Place::Right)];
const SPACES: [(&str, Place); 3] = [
    ("space-between", Place::SpaceBetween),
    ("space-around", Place::SpaceAround),
    ("space-evenly", Place::SpaceEvenly),
];

/// What a property is about.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    /// Whether this is about all the content, and not about one item.
    pub content: bool,
    /// Whether this is about the direction of lines, which has sides.
    pub inline: bool,
    /// Whether this is about the element itself, and not about what is in it.
    pub own: bool,
}

impl Alignment {
    pub const AUTO: Self = Self::plain(Place::Auto);
    pub const NORMAL: Self = Self::plain(Place::Normal);
    pub const START: Self = Self::plain(Place::Start);

    pub const fn plain(place: Place) -> Self {
        Self { place, safe: None, legacy: false }
    }

    pub fn parse(cursor: &mut Cursor, kind: Kind) -> Option<Self> {
        if let Some(place) = keyword(cursor, &[("normal", Place::Normal), ("stretch", Place::Stretch)]) {
            return Some(Self::plain(place));
        }
        if let Some(place) = keyword(cursor, &SPACES).filter(|_| kind.content) {
            return Some(Self::plain(place));
        }
        if !(kind.content && kind.inline) {
            let last = keyword(cursor, &[("first", false), ("last", true)]);
            cursor.skip_whitespace();
            if keyword(cursor, &[("baseline", ())]).is_some() {
                let place = if last == Some(true) { Place::LastBaseline } else { Place::Baseline };
                return Some(Self::plain(place));
            }
            if last.is_some() {
                return None;
            }
        }
        let anchor = [("anchor-center", Place::AnchorCenter)];
        let normal = [("normal", Place::Normal)];
        let safe = keyword(cursor, &[("safe", true), ("unsafe", false)]);
        cursor.skip_whitespace();
        let positions = if kind.content { &POSITIONS[..7] } else { &POSITIONS[..] };
        let side = |cursor: &mut Cursor| keyword(cursor, &SIDES).filter(|_| kind.inline);
        let mut place = keyword(cursor, positions).or_else(|| side(cursor));
        if !kind.content {
            place = place.or_else(|| keyword(cursor, &anchor).filter(|_| kind.own));
            place = place.or_else(|| keyword(cursor, &normal).filter(|_| safe.is_some()));
        }
        let place = place?;
        Some(Self { place, safe, legacy: false })
    }

    /// Reads `legacy` and a side or `center`, in any order.
    pub fn parse_legacy(cursor: &mut Cursor) -> Option<Self> {
        let sides = [SIDES[0], SIDES[1], POSITIONS[0]];
        let first = keyword(cursor, &sides);
        cursor.skip_whitespace();
        keyword(cursor, &[("legacy", ())])?;
        let mut place = first;
        if place.is_none() {
            let mut ahead = *cursor;
            ahead.skip_whitespace();
            place = keyword(&mut ahead, &sides);
            if place.is_some() {
                *cursor = ahead;
            }
        }
        Some(Self { place: place.unwrap_or(Place::Normal), safe: None, legacy: true })
    }

    pub fn is_normal(self) -> bool {
        self.place == Place::Normal
    }

    /// Whether content takes up all the room if it can.
    pub fn stretches(self) -> bool {
        matches!(self.place, Place::Normal | Place::Stretch)
    }

    pub fn is_baseline(self) -> bool {
        matches!(self.place, Place::Baseline | Place::LastBaseline)
    }

    /// As scripts see it.
    pub fn text(self) -> String {
        let place = match self.place {
            Place::Auto => "auto",
            Place::Normal if self.legacy => return "legacy".to_owned(),
            Place::Normal => "normal",
            Place::Stretch => "stretch",
            Place::Baseline => "baseline",
            Place::LastBaseline => "last baseline",
            Place::Center => "center",
            Place::AnchorCenter => "anchor-center",
            Place::Start => "start",
            Place::End => "end",
            Place::SelfStart => "self-start",
            Place::SelfEnd => "self-end",
            Place::FlexStart => "flow-start",
            Place::FlexEnd => "flow-end",
            Place::Left => "left",
            Place::Right => "right",
            Place::SpaceBetween => "space-between",
            Place::SpaceAround => "space-around",
            Place::SpaceEvenly => "space-evenly",
        };
        let before = match self.safe {
            _ if self.legacy => "legacy ",
            Some(true) => "safe ",
            Some(false) => "unsafe ",
            None => "",
        };
        format!("{before}{place}")
    }

    /// What this means for an item in a direction, if `room` is left over.
    pub fn item(self, direction: Direction, room: f32) -> Align {
        let Direction { reversed, rtl, item_rtl } = direction;
        let end = |is_end: bool| if is_end { Align::End } else { Align::Start };
        match self.place {
            _ if room < 0.0 && self.safe == Some(true) => end(reversed),
            Place::Auto | Place::Normal => Align::Normal,
            Place::Stretch => Align::Stretch,
            Place::Baseline => Align::Baseline,
            Place::Center | Place::AnchorCenter | Place::SpaceAround | Place::SpaceEvenly => Align::Center,
            Place::FlexStart | Place::SpaceBetween => Align::Start,
            Place::FlexEnd => Align::End,
            Place::Start => end(reversed),
            Place::End | Place::LastBaseline => end(!reversed),
            Place::SelfStart => end(reversed != (rtl != item_rtl)),
            Place::SelfEnd => end(reversed == (rtl != item_rtl)),
            Place::Left => end(reversed != rtl),
            Place::Right => end(reversed == rtl),
        }
    }

    /// What this means for all that is in a box.
    pub fn content(self, direction: Direction, room: f32) -> Distribute {
        match self.place {
            Place::SpaceAround | Place::SpaceEvenly if room < 0.0 => {
                Self::plain(Place::Start).content(direction, room)
            }
            Place::SpaceBetween => Distribute::SpaceBetween,
            Place::SpaceAround => Distribute::SpaceAround,
            Place::SpaceEvenly => Distribute::SpaceEvenly,
            _ => match self.item(direction, room) {
                Align::Normal | Align::Stretch => Distribute::Stretch,
                Align::Start | Align::Baseline => Distribute::Start,
                Align::Center => Distribute::Center,
                Align::End => Distribute::End,
            },
        }
    }
}

/// Which way things go in a box.
#[derive(Clone, Copy, Default)]
pub struct Direction {
    /// Whether items go from the end to the start.
    pub reversed: bool,
    /// Whether the start is on the right, in the box and in the item.
    pub rtl: bool,
    pub item_rtl: bool,
}
