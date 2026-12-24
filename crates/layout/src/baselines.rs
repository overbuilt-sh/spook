//! The baselines that items share, and those of the containers they are in:
//! <https://drafts.csswg.org/css-align/#baseline-export>

use spook_css::ComputedStyle;
use spook_css::align::{Alignment, Place};

/// Which baseline items share, as an index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shared {
    First,
    Last,
}

impl Shared {
    pub fn of(alignment: Alignment) -> Option<Self> {
        match alignment.place {
            Place::Baseline => Some(Self::First),
            Place::LastBaseline => Some(Self::Last),
            _ => None,
        }
    }
}

/// Where the baseline of a box without any is, from its top. Vertical text is
/// lined up by its middle.
pub fn synthesized(style: &ComputedStyle, height: f32) -> f32 {
    if style.font().vertical.is_some() { height / 2.0 } else { height }
}

/// Finds the baseline of a container from the items at one end of it.
pub struct Export {
    which: Shared,
    /// How good the best one is so far, where it stands and its baseline.
    best: Option<(u8, usize, f32)>,
}

impl Export {
    pub fn new(which: Shared) -> Self {
        Self { which, best: None }
    }

    /// `order` counts from the end that this is about.
    pub fn add(&mut self, shared: Option<Shared>, order: usize, baseline: f32) {
        // Those that share this very baseline say where it is, then those that
        // share the other one, and else the one that comes first.
        let rank = match shared {
            Some(which) if which == self.which => 0,
            Some(_) => 1,
            None => 2,
        };
        if self.best.is_none_or(|(best, at, _)| (rank, order) < (best, at)) {
            self.best = Some((rank, order, baseline));
        }
    }

    pub fn baseline(&self) -> Option<f32> {
        self.best.map(|(.., baseline)| baseline)
    }
}
