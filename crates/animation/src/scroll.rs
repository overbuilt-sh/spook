//! Timelines that take their time from scrolling:
//! <https://drafts.csswg.org/scroll-animations-1/>

use spook_css::LengthPercentage;
use spook_css::timeline::{Axis, Inset, RangeBound, Scroller};
use spook_dom::NodeId;

/// Which box scrolls a timeline.
#[derive(Clone, Debug, PartialEq)]
pub enum ScrollSource {
    /// `scroll()` on the animation's element.
    Scroll { node: NodeId, scroller: Scroller, axis: Axis },
    /// `view()` on the animation's element.
    View { node: NodeId, axis: Axis, start: Inset<LengthPercentage>, end: Inset<LengthPercentage> },
}

/// What drives an animation's time.
#[derive(Clone, Debug, PartialEq)]
pub struct ScrollTimeline {
    pub source: ScrollSource,
    pub range_start: RangeBound<LengthPercentage>,
    pub range_end: RangeBound<LengthPercentage>,
}

/// Where a scroll timeline is right now, as the layout sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollState {
    /// The progress along the timeline, from 0 to 100, or `None` if inactive.
    pub progress: Option<f64>,
    /// The start and end of the attachment range, from 0 to 100.
    pub range: [f64; 2],
}

impl Default for ScrollState {
    fn default() -> Self {
        Self { progress: None, range: [0.0, 100.0] }
    }
}
