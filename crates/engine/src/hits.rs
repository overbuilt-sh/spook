//! What is under the mouse. Painting records an area for everything a point
//! can hit, so the last one that has the point is also the one on top.

use spook_dom::NodeId;

/// Rounded corners are ignored.
type Rect = [f32; 4];

#[derive(Default)]
pub struct HitMap {
    areas: Vec<Area>,
    pub clips: Vec<Clip>,
    pub spaces: Vec<Space>,
}

struct Area {
    rect: Rect,
    node: NodeId,
    clip: Option<u32>,
    space: Option<u32>,
}

/// Something that hides content outside of it. `parent` is the next one around.
pub struct Clip {
    pub parent: Option<u32>,
    pub rect: Rect,
    pub radii: [[f32; 2]; 4],
    pub space: Option<u32>,
}

/// A coordinate system inside another one, or inside the page's.
pub enum Space {
    /// Does not scroll with the page.
    Fixed,
    /// Has a transform. This is the way back, from the space around it.
    Transformed { around: Option<u32>, inverse: [f32; 6] },
    /// Ends at the edges of a region.
    Clipped { around: Option<u32>, region: Region },
}

pub enum Region {
    Rect(Rect),
    /// The one that fills this rectangle.
    Ellipse(Rect),
    /// Whatever these lines go around.
    Lines {
        lines: Vec<[[f32; 2]; 2]>,
        even_odd: bool,
    },
    /// What a `<clipPath>` element leaves.
    Element(spook_svg::Clip),
}

impl Region {
    fn contains(&self, point: [f32; 2]) -> bool {
        match self {
            Self::Rect(rect) => contains(*rect, point),
            Self::Element(clip) => clip.contains(point),
            Self::Ellipse([x, y, width, height]) => {
                let [dx, dy] = [(point[0] - x) / width - 0.5, (point[1] - y) / height - 0.5];
                dx * dx + dy * dy < 0.25
            }
            Self::Lines { lines, even_odd } => {
                // How often the outline goes around the point.
                let mut turns = 0;
                for [from, to] in lines {
                    if (from[1] <= point[1]) != (to[1] <= point[1]) {
                        let share = (point[1] - from[1]) / (to[1] - from[1]);
                        if from[0] + share * (to[0] - from[0]) > point[0] {
                            turns += if to[1] > from[1] { 1 } else { -1 };
                        }
                    }
                }
                if *even_odd { turns % 2 != 0 } else { turns != 0 }
            }
        }
    }
}

fn contains([x, y, width, height]: Rect, point: [f32; 2]) -> bool {
    point[0] >= x && point[1] >= y && point[0] < x + width && point[1] < y + height
}

impl HitMap {
    pub fn add(&mut self, rect: Rect, node: NodeId, clip: Option<u32>, space: Option<u32>) {
        self.areas.push(Area { rect, node, clip, space });
    }

    /// The topmost node at a point in the window. `resolve` gets the node of an
    /// area and the point as seen from its corner, and says what is there.
    pub fn find(
        &self,
        window: [f32; 2],
        scroll: f32,
        resolve: impl Fn(NodeId, [f32; 2]) -> Option<NodeId>,
    ) -> Option<NodeId> {
        let page = [window[0], window[1] + scroll];
        let mut points: Vec<[f32; 2]> = Vec::with_capacity(self.spaces.len());
        for space in &self.spaces {
            points.push(match space {
                Space::Fixed => window,
                Space::Transformed { around, inverse: [a, b, c, d, e, f] } => {
                    // Spaces come after those they are in.
                    let [x, y] = around.map_or(page, |space| points[space as usize]);
                    [a * x + c * y + e, b * x + d * y + f]
                }
                Space::Clipped { around, region } => {
                    let point = around.map_or(page, |space| points[space as usize]);
                    // Nothing contains a point that is not a number.
                    if region.contains(point) { point } else { [f32::NAN; 2] }
                }
            });
        }
        let point = |space: Option<u32>| space.map_or(page, |space| points[space as usize]);
        let shown = |mut clip: Option<u32>| {
            while let Some(index) = clip {
                let around = &self.clips[index as usize];
                if !contains(around.rect, point(around.space)) {
                    return false;
                }
                clip = around.parent;
            }
            true
        };
        let areas = self.areas.iter().rev();
        areas.filter(|a| contains(a.rect, point(a.space)) && shown(a.clip)).find_map(|a| {
            let [x, y] = point(a.space);
            resolve(a.node, [x - a.rect[0], y - a.rect[1]])
        })
    }
}
