//! Which way lines and letters go: <https://drafts.csswg.org/css-writing-modes/>
//!
//! Sides count from the top, clockwise. Those of a box as its text sees them
//! start at the side where the first line is, so the left is where lines from
//! left to right start.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WritingMode {
    #[default]
    HorizontalTb,
    VerticalRl,
    VerticalLr,
    SidewaysRl,
    SidewaysLr,
}

impl WritingMode {
    pub fn is_vertical(self) -> bool {
        self != Self::HorizontalTb
    }

    /// Whether letters may stand upright, one below the other.
    pub fn stacks_letters(self) -> bool {
        matches!(self, Self::VerticalRl | Self::VerticalLr)
    }

    /// Whether what is above the letters is at the end of the block.
    pub fn is_flipped(self) -> bool {
        self == Self::VerticalLr
    }

    /// Where a side that text sees is on the page.
    pub fn side(self, side: u8) -> u8 {
        match self {
            Self::HorizontalTb => side,
            Self::VerticalRl | Self::SidewaysRl => (side + 1) % 4,
            Self::VerticalLr => 3 - side,
            Self::SidewaysLr => (side + 3) % 4,
        }
    }

    /// The same for a corner. The first one is at the top left.
    pub fn corner(self, corner: u8) -> u8 {
        let block = if corner < 2 { 0 } else { 2 };
        let inline = if matches!(corner, 0 | 3) { 3 } else { 1 };
        let sides = [self.side(block), self.side(inline)];
        match (sides.contains(&0), sides.contains(&3)) {
            (true, true) => 0,
            (true, false) => 1,
            (false, false) => 2,
            (false, true) => 3,
        }
    }
}

/// Which letters stand upright in vertical lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// Those of scripts that are written that way.
    #[default]
    Mixed,
    Upright,
    Sideways,
}

/// What is as wide as one letter in vertical lines, and written across them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Combine {
    #[default]
    None,
    All,
    /// Numbers with at most this many digits.
    Digits(u8),
}

#[cfg(test)]
mod tests {
    use super::WritingMode::*;

    #[test]
    fn sides_and_corners_turn_with_the_text() {
        assert_eq!([0, 1, 2, 3].map(|side| VerticalRl.side(side)), [1, 2, 3, 0]);
        assert_eq!([0, 1, 2, 3].map(|side| VerticalLr.side(side)), [3, 2, 1, 0]);
        assert_eq!([0, 1, 2, 3].map(|side| SidewaysLr.side(side)), [3, 0, 1, 2]);
        assert_eq!([0, 1, 2, 3].map(|corner| HorizontalTb.corner(corner)), [0, 1, 2, 3]);
        assert_eq!([0, 1, 2, 3].map(|corner| VerticalRl.corner(corner)), [1, 2, 3, 0]);
        assert_eq!([0, 1, 2, 3].map(|corner| VerticalLr.corner(corner)), [0, 3, 2, 1]);
        assert_eq!([0, 1, 2, 3].map(|corner| SidewaysLr.corner(corner)), [3, 0, 1, 2]);
    }
}
