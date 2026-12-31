//! What is under the mouse. Painting records an area for everything a point
//! can hit, so the last one that has the point is also the one on top.

use crate::geometry::invert;
use spook_css::{Radii, is_in_corners};
use spook_dom::NodeId;
use spook_graphics::{Live, Shift};
use std::ops::Range;
use std::sync::Arc;

type Rect = [f32; 4];

#[derive(Default)]
pub struct HitMap {
    areas: Vec<Area>,
    pub links: Vec<Link>,
    pub spaces: Vec<Space>,
}

#[derive(Clone)]
struct Area {
    rect: Rect,
    /// Set if there are shaped corners.
    radii: Option<Box<Radii>>,
    node: NodeId,
    /// For a marker, `node` is the originating element exposed to the DOM.
    marker_owner: Option<MarkerHit>,
    link: Option<u32>,
    space: Option<u32>,
}

/// Something that a box does to what is in it. `parent` is the next one around.
pub struct Link {
    pub parent: Option<u32>,
    pub space: Option<u32>,
    pub kind: LinkKind,
}

pub enum LinkKind {
    /// Hides what is outside.
    Clip { rect: Rect, radii: Radii },
    /// Moves everything. The number is that of the mover.
    Shift(u32, Arc<Shift>),
}

/// A coordinate system inside another one, or inside the page's.
pub struct Space {
    pub kind: SpaceKind,
    /// The links around all that is in here.
    pub link: Option<u32>,
}

pub enum SpaceKind {
    /// Does not scroll with the page.
    Fixed,
    /// Has a transform. This is the way back, from the space around it.
    Transformed { around: Option<u32>, inverse: [f32; 6] },
    /// The same with a transform that changes.
    Live { around: Option<u32>, live: Arc<Live> },
    /// Ends at the edges of a region.
    Clipped { around: Option<u32>, region: Region },
}

pub enum Region {
    /// Which may be round, up to an ellipse.
    Rect(Rect, Radii),
    /// Whatever these lines go around.
    Lines { lines: Vec<[[f32; 2]; 2]>, even_odd: bool },
    /// What a `<clipPath>` element leaves.
    Element(spook_svg::Clip),
}

impl Region {
    fn contains(&self, point: [f32; 2]) -> bool {
        match self {
            Self::Rect(rect, radii) => contains_rounded(*rect, radii, point),
            Self::Element(clip) => clip.contains(point),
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

fn turned([a, b, c, d, e, f]: [f32; 6], [x, y]: [f32; 2]) -> [f32; 2] {
    [a * x + c * y + e, b * x + d * y + f]
}

/// What two transforms do to a direction, of which `first` comes first.
pub fn compose([a, b, c, d]: [f32; 4], first: [f32; 4]) -> [f32; 4] {
    let [across, down] =
        [[first[0], first[1]], [first[2], first[3]]].map(|[x, y]| [a * x + c * y, b * x + d * y]);
    [across[0], across[1], down[0], down[1]]
}

fn contains([x, y, width, height]: Rect, point: [f32; 2]) -> bool {
    point[0] >= x && point[1] >= y && point[0] < x + width && point[1] < y + height
}

/// The same for one with round corners.
fn contains_rounded([x, y, width, height]: Rect, radii: &Radii, point: [f32; 2]) -> bool {
    is_in_corners([width, height], *radii, [point[0] - x, point[1] - y])
}

#[derive(Clone, Copy, PartialEq)]
pub enum MarkerHit {
    Group(NodeId),
    Marker(NodeId, Option<usize>),
    /// The summary that a `<details>` without one has.
    Summary,
    /// What the mouse can resize the box with.
    Corner,
}

impl MarkerHit {
    pub fn host(self) -> Option<NodeId> {
        match self {
            Self::Group(host) | Self::Marker(host, _) => Some(host),
            Self::Summary | Self::Corner => None,
        }
    }
}

impl HitMap {
    pub fn add(
        &mut self,
        rect: Rect,
        radii: Radii,
        node: NodeId,
        marker_owner: Option<MarkerHit>,
        link: Option<u32>,
        space: Option<u32>,
    ) {
        // Buttons are a little round by default, but only here.
        let shaped = radii
            .lengths
            .iter()
            .zip(radii.shapes)
            .any(|([x, y], k)| if k == 1.0 { *x > 4.0 || *y > 4.0 } else { *x > 0.0 && *y > 0.0 });
        let radii = shaped.then(|| Box::new(radii));
        self.areas.push(Area { rect, radii, node, marker_owner, link, space });
    }

    pub fn count(&self) -> usize {
        self.areas.len()
    }

    /// Adds some areas of another map, which are inside of these now.
    pub fn copy(&mut self, other: &Self, range: Range<usize>, link: Option<u32>, space: Option<u32>) {
        self.areas.extend(other.areas[range].iter().map(|area| Area { link, space, ..area.clone() }));
    }

    /// Whether both have the same areas, to check one that was made in parts.
    pub fn is_like(&self, other: &Self) -> bool {
        let look = |area: &Area| {
            (area.rect, area.radii.clone(), area.node, area.marker_owner, area.link, area.space)
        };
        self.areas.iter().map(look).eq(other.areas.iter().map(look))
            && [self.links.len(), self.spaces.len()] == [other.links.len(), other.spaces.len()]
    }

    /// Makes room for as much as is in another map.
    pub fn reserve(&mut self, other: &Self) {
        self.areas.reserve(other.areas.len());
    }

    /// Once nothing is missing, as this stays for as long as the drawing.
    pub fn finish(&mut self) {
        self.areas.shrink_to_fit();
        self.links.shrink_to_fit();
        self.spaces.shrink_to_fit();
    }

    /// The innermost mover among a link and those around it.
    pub fn mover(&self, mut link: Option<u32>) -> Option<u32> {
        while let Some(index) = link {
            let Link { parent, kind, .. } = &self.links[index as usize];
            if let LinkKind::Shift(mover, _) = kind {
                return Some(*mover);
            }
            link = *parent;
        }
        None
    }

    /// How to get from a direction in the window to one in the box of a node, as
    /// if nothing was transformed. `turn` is the transform of a group.
    pub fn turn_of(&self, node: NodeId, turn: impl Fn(&Live) -> [f32; 6]) -> [f32; 4] {
        let mut all = [1.0, 0.0, 0.0, 1.0];
        let mut next = self.areas.iter().rfind(|area| area.node == node).and_then(|area| area.space);
        while let Some(index) = next {
            let (around, inverse) = match &self.spaces[index as usize].kind {
                SpaceKind::Fixed => break,
                SpaceKind::Transformed { around, inverse } => (*around, Some(*inverse)),
                SpaceKind::Live { around, live } => (*around, invert(turn(live))),
                SpaceKind::Clipped { around, .. } => (*around, None),
            };
            if let Some([a, b, c, d, ..]) = inverse {
                all = compose(all, [a, b, c, d]);
            }
            next = around;
        }
        all
    }

    /// The topmost thing at a point in the window. `shifts` says how far a
    /// mover moves things. `resolve` gets the node of an area, the point as
    /// seen from its corner and the link around it, and says what is there.
    /// `turn` is the transform of a group.
    pub fn find<T>(
        &self,
        window: [f32; 2],
        scroll: [f32; 2],
        shifts: impl Fn(u32, &Shift) -> [f32; 2],
        turn: impl Fn(&Live) -> [f32; 6],
        resolve: impl Fn(NodeId, [f32; 2], Option<u32>, Option<MarkerHit>) -> Option<T>,
    ) -> Option<T> {
        // How far each link and those around it move things.
        let mut moved: Vec<[f32; 2]> = Vec::with_capacity(self.links.len());
        for link in &self.links {
            let [x, y] = link.parent.map_or([0.0; 2], |parent| moved[parent as usize]);
            let [across, down] = match &link.kind {
                LinkKind::Shift(mover, shift) => shifts(*mover, shift),
                LinkKind::Clip { .. } => [0.0; 2],
            };
            moved.push([x + across, y + down]);
        }
        let moved = |link: Option<u32>| link.map_or([0.0; 2], |link| moved[link as usize]);
        let page = [window[0] + scroll[0], window[1] + scroll[1]];
        let mut points: Vec<[f32; 2]> = Vec::with_capacity(self.spaces.len());
        // Points of a space already count the links around it.
        let point = |points: &[[f32; 2]], space: Option<u32>, link: Option<u32>| {
            let ([x, y], around) = match space {
                Some(space) => (points[space as usize], moved(self.spaces[space as usize].link)),
                None => (page, [0.0; 2]),
            };
            let [across, down] = moved(link);
            [x + around[0] - across, y + around[1] - down]
        };
        for space in &self.spaces {
            points.push(match &space.kind {
                SpaceKind::Fixed => window,
                // Spaces come after those they are in.
                SpaceKind::Transformed { around, inverse } => {
                    turned(*inverse, point(&points, *around, space.link))
                }
                SpaceKind::Live { around, live } => {
                    // Nothing contains a point that is not a number.
                    let inverse = invert(turn(live)).unwrap_or([f32::NAN; 6]);
                    turned(inverse, point(&points, *around, space.link))
                }
                SpaceKind::Clipped { around, region } => {
                    let point = point(&points, *around, space.link);
                    if region.contains(point) { point } else { [f32::NAN; 2] }
                }
            });
        }
        let shown = |mut next: Option<u32>| {
            while let Some(index) = next {
                let link = &self.links[index as usize];
                if let LinkKind::Clip { rect, radii } = &link.kind
                    && !contains_rounded(*rect, radii, point(&points, link.space, link.parent))
                {
                    return false;
                }
                next = link.parent;
            }
            true
        };
        self.areas.iter().rev().find_map(|area| {
            let [x, y] = point(&points, area.space, area.link);
            let is_there = match &area.radii {
                Some(radii) => contains_rounded(area.rect, radii, [x, y]),
                None => contains(area.rect, [x, y]),
            } && shown(area.link);
            if !is_there {
                return None;
            }
            resolve(area.node, [x - area.rect[0], y - area.rect[1]], area.link, area.marker_owner)
        })
    }
}
