//! Grid areas as containing blocks of positioned boxes:
//! <https://drafts.csswg.org/css-grid/#abspos>

use super::{Explicit, Lanes, lines};
use spook_css::grid::GridStyle;

/// Where the lines of a grid are, for the positioned boxes in it.
#[derive(Debug)]
pub struct GridLines {
    /// Of the rows and of the columns.
    pub(super) explicit: [Explicit; 2],
    pub(super) lanes: [Lanes; 2],
    /// Tracks before the explicit grid.
    pub(super) before: [usize; 2],
    pub(super) width: f32,
    /// Whether the columns count from the right.
    pub(super) rtl: bool,
}

impl GridLines {
    /// The area that a box asks for, across and down, each as start and end
    /// from the corner of the grid's content. `None` is the edge of its padding.
    pub fn area(&self, style: &GridStyle) -> [[Option<f32>; 2]; 2] {
        let wanted = lines(style);
        let [down, across] = [0, 1].map(|axis| {
            let lanes = &self.lanes[axis];
            let [start, end] = self.explicit[axis].bounds(wanted[axis]).map(|line| {
                // Lines that do not exist count as `auto`.
                let line = usize::try_from(line? + self.before[axis] as i32).ok()?;
                (line <= lanes.tracks.len()).then_some(line)
            });
            let start = start.map(|line| match lanes.tracks.get(line) {
                Some(track) => track[0],
                None => lanes.last(),
            });
            let end = end.map(|line| match line {
                0 => lanes.tracks.first().map_or(0.0, |track| track[0]),
                line => lanes.end(line),
            });
            [start, end]
        });
        let mirror = |edge: Option<f32>| edge.map(|x| self.width - x);
        let across = if self.rtl { [mirror(across[1]), mirror(across[0])] } else { across };
        [across, down]
    }
}
