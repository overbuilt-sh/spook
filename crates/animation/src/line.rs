//! Timelines that go on with how far something is scrolled, rather than with
//! time: <https://drafts.csswg.org/scroll-animations-1/>
//!
//! Animations that follow one count in percent of it, not in milliseconds.

use crate::animation::Target;
use spook_css::LengthPercentage;
use spook_css::timeline::{Axis, Inset, RangeEdge, RangeName, RangePoint};
use spook_dom::NodeId;
use std::cell::Cell;
use std::rc::Rc;

/// How long all of a line is.
pub const WHOLE: f64 = 100.0;

/// What has to be scrolled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Nothing, so that nothing ever happens.
    Nothing,
    /// The page.
    Root,
    Own(Target),
    /// The closest box around it that scrolls in the right direction.
    Nearest(Target),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Scroll(Source, Axis),
    /// While something can be seen in the box that scrolls it.
    View(Target, Axis, Inset),
}

/// Where things are along the axis, in pixels from where scrolling starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub at: f64,
    /// The least and the most that this can be.
    pub limits: [f64; 2],
    /// Only for what is in view.
    pub subject: Option<Subject>,
}

/// How far everything is scrolled once an edge is at the start of the box
/// around it, and how much of that box counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Subject {
    /// Where layout put them, whatever sticks.
    pub edges: [f64; 2],
    pub port: [f64; 2],
    /// Sticky boxes that it is or is in. Further ones do not count.
    pub stuck: [Option<Stuck>; 2],
}

/// While a sticky box moves something. It is `above` its place until this much
/// is scrolled at least, and `below` it from there on, apart from when it goes
/// from one to the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stuck {
    pub until: f64,
    pub above: f64,
    pub from: f64,
    pub below: f64,
}

/// Places come from numbers that are less exact.
const NEAR: f64 = 0.01;

impl Stuck {
    /// How much later something happens that would happen at `at` without it.
    /// What goes on for as long as the box sticks starts with that and ends with
    /// it, so that all of the way counts.
    fn delay(&self, at: f64) -> f64 {
        if at >= self.from - NEAR {
            self.below
        } else if at <= self.until + NEAR {
            -self.above
        } else {
            0.0
        }
    }
}

impl Place {
    /// How far things are scrolled where a part starts and ends.
    fn part(&self, name: RangeName) -> [f64; 2] {
        let Some(Subject { edges: [start, end], port: [first, last], stuck }) = self.subject else {
            return self.limits;
        };
        // How far everything is scrolled once an edge meets one of the box around it.
        let meet = |edge: f64, side: f64| {
            let at = edge - side;
            at + stuck.iter().flatten().map(|stuck| stuck.delay(at)).sum::<f64>()
        };
        let cover = [meet(start, last), meet(end, first)];
        let (starts, ends) = (meet(start, first), meet(end, last));
        let contain = [starts.min(ends), starts.max(ends)];
        match name {
            RangeName::Cover => cover,
            RangeName::Contain => contain,
            RangeName::Entry => [cover[0], contain[0]],
            RangeName::Exit => [contain[1], cover[1]],
            RangeName::EntryCrossing => [cover[0], ends],
            RangeName::ExitCrossing => [starts, cover[1]],
            RangeName::Scroll => self.limits,
        }
    }

    /// Where all of it starts and ends.
    pub fn whole(&self) -> [f64; 2] {
        self.part(RangeName::Cover)
    }

    fn percent(&self, at: f64) -> f64 {
        let [from, to] = self.whole();
        (at - from) / (to - from) * WHOLE
    }

    /// Nothing goes on if there is nowhere to go.
    fn is_active(&self) -> bool {
        let [from, to] = self.whole();
        self.limits[1] > self.limits[0] && to > from
    }

    /// Whether something else than scrolling is different.
    fn is_moved(&self, other: &Self) -> bool {
        (self.limits, self.subject) != (other.limits, other.subject)
    }
}

/// What animations can follow. The same one stays as long as it is about the
/// same thing, although nobody may know yet where that is.
#[derive(Debug)]
pub struct Line {
    pub kind: Kind,
    /// Whether it comes from a style, and not from a script.
    pub is_styled: bool,
    place: Cell<Option<Place>>,
}

impl Line {
    pub fn new(kind: Kind, is_styled: bool) -> Rc<Self> {
        Rc::new(Self { kind, is_styled, place: Cell::new(None) })
    }

    /// One for names that nothing has.
    pub(crate) fn missing() -> Rc<Self> {
        Self::new(Self::NOWHERE, true)
    }

    pub const NOWHERE: Kind = Kind::Scroll(Source::Nothing, Axis::Block);

    /// Whether it is only there as something has to be.
    pub fn is_missing(&self) -> bool {
        self.is_styled && self.kind == Self::NOWHERE
    }

    /// Where it is, if it goes on at all.
    pub fn place(&self) -> Option<Place> {
        self.place.get()
    }

    /// Finds out where it is by now. In the middle of a frame `is_late`, and only
    /// what changed about the boxes counts. Returns whether it is elsewhere.
    pub fn set_place(&self, place: Option<Place>, is_late: bool) -> bool {
        let place = place.filter(Place::is_active);
        let old = self.place.get();
        if old == place {
            return false;
        }
        if is_late && old.zip(place).is_some_and(|(old, new)| !old.is_moved(&new)) {
            return false;
        }
        self.place.set(place);
        true
    }

    /// How much of it is over, in percent.
    pub fn time(&self) -> Option<f64> {
        self.place.get().map(|place| place.percent(place.at))
    }

    /// Whether there is nothing more to scroll at one of its ends.
    pub(crate) fn is_at_edge(&self) -> bool {
        self.place.get().is_some_and(|place| place.limits.contains(&place.at))
    }

    /// Where a point is, in percent of all.
    pub fn percent_of(&self, point: &RangePoint) -> Option<f64> {
        let offset = point.offset.computed();
        if let (LengthPercentage::Percent(percent), None) = (&offset, point.name) {
            return Some(f64::from(*percent));
        }
        let place = self.place.get()?;
        let [from, to] = place.part(point.name.unwrap_or(RangeName::Cover));
        let along = match &offset {
            LengthPercentage::Percent(percent) => (to - from) * f64::from(*percent) / 100.0,
            other => f64::from(other.resolve((to - from) as f32)),
        };
        Some(place.percent(from + along))
    }

    /// What part of it an animation takes, in percent of all.
    pub fn range(&self, [start, end]: &[RangeEdge; 2]) -> [f64; 2] {
        let find =
            |edge: &RangeEdge, usual| edge.as_ref().and_then(|point| self.percent_of(point)).unwrap_or(usual);
        [find(start, 0.0), find(end, WHOLE)]
    }

    /// The element that it is about.
    pub fn node(&self) -> Option<NodeId> {
        match self.kind {
            Kind::Scroll(Source::Own((node, _)) | Source::Nearest((node, _)), _)
            | Kind::View((node, _), ..) => Some(node),
            Kind::Scroll(..) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(name: RangeName, percent: f32) -> RangePoint {
        RangePoint { name: Some(name), offset: LengthPercentage::Percent(percent).into() }
    }

    fn view(at: f64, edges: [f64; 2]) -> Rc<Line> {
        let line = Line::missing();
        let subject = Some(Subject { edges, port: [0.0, 200.0], stuck: [None; 2] });
        line.set_place(Some(Place { at, limits: [0.0, 1500.0], subject }), false);
        line
    }

    #[test]
    fn parts_are_where_boxes_meet() {
        // 100 pixels in a box of 200.
        let line = view(750.0, [800.0, 900.0]);
        assert_eq!(line.time(), Some(50.0));
        let at = |name, percent| {
            let percent = line.percent_of(&point(name, percent)).unwrap();
            (600.0 + percent * 3.0).round()
        };
        use RangeName::{Contain, Cover, Entry, EntryCrossing, Exit, ExitCrossing, Scroll};
        let ends = |name| [at(name, 0.0), at(name, 100.0)];
        assert_eq!(ends(Cover), [600.0, 900.0]);
        assert_eq!(ends(Contain), [700.0, 800.0]);
        assert_eq!(ends(Entry), [600.0, 700.0]);
        assert_eq!(ends(Exit), [800.0, 900.0]);
        assert_eq!(ends(EntryCrossing), [600.0, 700.0]);
        assert_eq!(ends(ExitCrossing), [800.0, 900.0]);
        assert_eq!(ends(Scroll), [0.0, 1500.0]);
        // One that is larger than the box around it.
        let line = view(0.0, [800.0, 1200.0]);
        let at = |name, percent| (600.0 + line.percent_of(&point(name, percent)).unwrap() * 6.0).round();
        assert_eq!([at(Contain, 0.0), at(Contain, 100.0)], [800.0, 1000.0]);
        assert_eq!([at(EntryCrossing, 0.0), at(EntryCrossing, 100.0)], [600.0, 1000.0]);
    }

    #[test]
    fn sticky_boxes_change_when_edges_meet() {
        // 50 pixels that stick to both sides of a box of 500, and have 200
        // pixels to go up and 250 to go down.
        let stuck = Stuck { until: 250.0, above: 200.0, from: 700.0, below: 250.0 };
        let subject = Subject { edges: [700.0, 750.0], port: [0.0, 500.0], stuck: [Some(stuck), None] };
        let place = Place { at: 0.0, limits: [0.0, 1000.0], subject: Some(subject) };
        assert_eq!(place.part(RangeName::Cover), [0.0, 1000.0]);
        assert_eq!(place.part(RangeName::Contain), [50.0, 950.0]);
        assert_eq!(place.part(RangeName::Entry), [0.0, 50.0]);
        assert_eq!(place.part(RangeName::ExitCrossing), [950.0, 1000.0]);
        // Nothing sticks in between.
        assert_eq!(stuck.delay(400.0), 0.0);
    }

    #[test]
    fn only_new_boxes_count_within_a_frame() {
        let line = Line::missing();
        let place = |at, most| Some(Place { at, limits: [0.0, most], subject: None });
        assert!(line.set_place(place(10.0, 100.0), true));
        // Scrolling waits for the next frame.
        assert!(!line.set_place(place(20.0, 100.0), true));
        assert_eq!(line.time(), Some(10.0));
        assert!(line.set_place(place(20.0, 200.0), true));
        assert_eq!(line.time(), Some(10.0));
        assert!(line.set_place(place(50.0, 200.0), false));
        assert_eq!(line.time(), Some(25.0));
        // There is nowhere to go.
        assert!(line.set_place(place(0.0, 0.0), false));
        assert_eq!(line.time(), None);
        assert!(!line.set_place(None, false));
    }
}
