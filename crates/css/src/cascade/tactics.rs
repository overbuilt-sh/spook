//! Styles turned around for when a box does not fit next to its anchor:
//! <https://drafts.csswg.org/css-anchor-position/#execute-a-try-tactic>

use super::computed::ComputedStyle;
use crate::values::align::Place;
use crate::values::anchor::{
    AnchorAsk, AnchorFunction, AnchorLength, AnchorSide, AnchorStyle, Base, Flow, PositionArea, Track,
};
use crate::values::position_try::Tactic;
use crate::values::{Length, LengthPercentage, Size};
use std::rc::Rc;

/// Where each side goes, clockwise from the top, and whether that turns one
/// axis around, or else swaps the two.
#[derive(Clone, Copy)]
struct Turn {
    sides: [u8; 4],
    is_mirror: bool,
}

impl Turn {
    fn new(tactic: Tactic, around: Flow) -> Self {
        let is_vertical = around.writing.is_vertical();
        let mirrors_x = match tactic {
            Tactic::X => true,
            Tactic::Y => false,
            Tactic::Block => is_vertical,
            Tactic::Inline => !is_vertical,
            Tactic::Start => {
                let block = around.writing.side(0);
                let line = around.writing.side(if around.rtl { 1 } else { 3 });
                let mut sides = [0; 4];
                for (from, to) in [(block, line), ((block + 2) % 4, (line + 2) % 4)] {
                    (sides[usize::from(from)], sides[usize::from(to)]) = (to, from);
                }
                return Self { sides, is_mirror: false };
            }
        };
        Self { sides: if mirrors_x { [0, 3, 2, 1] } else { [2, 1, 0, 3] }, is_mirror: true }
    }

    fn mirrors(self, axis: usize) -> bool {
        self.is_mirror && self.sides[1 - axis] != 1 - axis as u8
    }

    /// Turns a value for something in this axis around.
    fn size(self, size: &Size, axis: usize) -> Size {
        match size {
            Size::Fixed(length) if length.has_anchor() => {
                let LengthPercentage::Calc(calc) = length else { return size.clone() };
                Size::Fixed(LengthPercentage::Calc(calc.map(&|leaf| self.length(leaf, axis)).into()))
            }
            other => other.clone(),
        }
    }

    fn length(self, length: &Length, axis: usize) -> Length {
        match length {
            Length::Anchor(function) => Length::Anchor(self.function(function, axis).into()),
            Length::Calc(calc) if calc.has_anchor() => {
                Length::Calc(calc.map(&|leaf| self.length(leaf, axis)).into())
            }
            other => other.clone(),
        }
    }

    fn function(self, function: &AnchorFunction, axis: usize) -> AnchorFunction {
        let ask = match function.ask {
            AnchorAsk::Place(AnchorSide::Side(side)) => {
                AnchorAsk::Place(AnchorSide::Side(self.sides[usize::from(side)]))
            }
            AnchorAsk::Place(AnchorSide::Part(part, base)) if self.mirrors(axis) => {
                AnchorAsk::Place(AnchorSide::Part(1.0 - part, base))
            }
            AnchorAsk::Size(Some(length)) if !self.is_mirror => AnchorAsk::Size(Some(match length {
                AnchorLength::Width => AnchorLength::Height,
                AnchorLength::Height => AnchorLength::Width,
                AnchorLength::Block(base) => AnchorLength::Inline(base),
                AnchorLength::Inline(base) => AnchorLength::Block(base),
            })),
            same => same,
        };
        AnchorFunction { ask, ..function.with_fallback(|fallback| self.length(fallback, axis)) }
    }
}

/// The same place for something that starts at the other end.
fn opposite(place: Place) -> Place {
    match place {
        Place::Start => Place::End,
        Place::End => Place::Start,
        Place::SelfStart => Place::SelfEnd,
        Place::SelfEnd => Place::SelfStart,
        Place::FlexStart => Place::FlexEnd,
        Place::FlexEnd => Place::FlexStart,
        Place::Left => Place::Right,
        Place::Right => Place::Left,
        same => same,
    }
}

impl PositionArea {
    fn turned(mut self, turn: Turn, around: Flow) -> Self {
        let is_vertical = around.writing.is_vertical();
        if turn.is_mirror {
            // The first is about columns, or about blocks.
            let first = usize::from(!self.is_physical && !is_vertical);
            let track = if turn.mirrors(first) { &mut self.first.1 } else { &mut self.second.1 };
            *track = track.reversed();
            return self;
        }
        let [x, y] = around.ends();
        let across = |(base, track): (Base, Track)| {
            (base, if base == Base::Page && x != y { track.reversed() } else { track })
        };
        (self.first, self.second) = (across(self.second), across(self.first));
        self
    }
}

impl ComputedStyle {
    /// Turns the size and the place of a box around. Words about the text are
    /// about that of the containing block.
    pub fn turn_around(&mut self, tactic: Tactic, around: Flow) {
        let turn = Turn::new(tactic, around);
        let (inset, margin) = (self.inset.clone(), self.margin.clone());
        for side in 0..4 {
            let to = turn.sides[usize::from(side)];
            let axis = usize::from(side % 2 == 0);
            *self.inset.side(to) = turn.size(inset.get(side), axis);
            *self.margin.side(to) = turn.size(margin.get(side), axis);
        }
        for (size, axis) in [
            (&mut self.width, 0),
            (&mut self.height, 1),
            (&mut self.min_width, 0),
            (&mut self.min_height, 1),
            (&mut self.max_width, 0),
            (&mut self.max_height, 1),
        ] {
            *size = turn.size(size, axis);
        }
        let flex = &mut self.flex;
        if turn.is_mirror {
            let is_block = turn.mirrors(0) == around.writing.is_vertical();
            let own = if is_block { &mut flex.align_self } else { &mut flex.justify_self };
            own.place = opposite(own.place);
        } else {
            std::mem::swap(&mut self.width, &mut self.height);
            std::mem::swap(&mut self.min_width, &mut self.min_height);
            std::mem::swap(&mut self.max_width, &mut self.max_height);
            std::mem::swap(&mut flex.align_self, &mut flex.justify_self);
            // Only lines have a left and a right.
            flex.align_self.place = match flex.align_self.place {
                Place::Left if !around.rtl => Place::Start,
                Place::Right if around.rtl => Place::Start,
                Place::Left | Place::Right => Place::End,
                other => other,
            };
        }
        if let Some(anchor) = &mut self.anchor
            && let Some(area) = anchor.area
        {
            Rc::make_mut(anchor).area = Some(area.turned(turn, around));
        }
    }

    /// Takes over all that `@position-try` can set.
    pub fn take_place(&mut self, from: &Self) {
        self.inset.clone_from(&from.inset);
        self.margin.clone_from(&from.margin);
        for (own, other) in [
            (&mut self.width, &from.width),
            (&mut self.height, &from.height),
            (&mut self.min_width, &from.min_width),
            (&mut self.min_height, &from.min_height),
            (&mut self.max_width, &from.max_width),
            (&mut self.max_height, &from.max_height),
        ] {
            own.clone_from(other);
        }
        self.flex.align_self = from.flex.align_self;
        self.flex.justify_self = from.flex.justify_self;
        if self.anchor.is_none() && from.anchor.is_none() {
            return;
        }
        let other = from.anchor.clone().unwrap_or_default();
        let own: &mut AnchorStyle = Rc::make_mut(self.anchor.get_or_insert_default());
        own.anchor.clone_from(&other.anchor);
        own.area = other.area;
        own.has_functions = other.has_functions;
        (own.depths.anchor, own.depths.functions) = (other.depths.anchor, other.depths.functions);
    }

    /// Whether a box with this style would go to the same places as before.
    pub fn has_same_place(&self, other: &Self) -> bool {
        let sizes = |style: &Self| {
            [
                &style.width,
                &style.height,
                &style.min_width,
                &style.min_height,
                &style.max_width,
                &style.max_height,
            ]
            .map(Clone::clone)
        };
        self.position == other.position
            && self.inset == other.inset
            && self.margin == other.margin
            && self.flex.align_self == other.flex.align_self
            && self.flex.justify_self == other.flex.justify_self
            && self.anchor == other.anchor
            && sizes(self) == sizes(other)
    }
}
