//! Boxes next to others that do not show, as `position-visibility` says:
//! <https://drafts.csswg.org/css-anchor-position-1/#position-visibility>
//!
//! Known gap: only the border box of an anchor counts, without its shadows.

use crate::scroll::{Bounds, MAX_CHAIN, Tree, address, bounds, join};
use spook_css::Position;
use spook_dom::NodeId;
use spook_layout::{Fragment, FragmentContent, has_room};
use std::collections::HashSet;
use std::sync::OnceLock;

/// All such boxes in a document.
#[derive(Default)]
pub struct Hiding {
    boxes: Vec<Watched>,
    trails: Vec<Trail>,
    /// The addresses of those that did not show when everything got its place.
    hidden: OnceLock<HashSet<usize>>,
}

/// A box that may not show.
struct Watched {
    address: usize,
    /// It has no anchor, although it needs one.
    is_lost: bool,
    /// The anchor that has to be seen.
    needs: Option<NodeId>,
    /// The room around it, if it needs that, and what moves it.
    room: Option<([f32; 4], Option<u32>)>,
    /// Its containing block and all that is around that. What these cut off
    /// does not count.
    outside: Vec<usize>,
}

/// An anchor and all that is around it, from the inside out.
struct Trail {
    node: NodeId,
    size: [f32; 2],
    is_visible: bool,
    steps: Vec<Step>,
}

struct Step {
    address: usize,
    /// Where it is in the next one.
    at: [f32; 2],
    transform: Option<[f32; 6]>,
    /// What shows of its content, from its corner.
    clip: Option<Bounds>,
    scroller: Option<u32>,
    /// What moves the box itself.
    single: Option<u32>,
    held: Held,
    contains_absolute: bool,
    contains_fixed: bool,
}

/// Which of the boxes around it a box is placed in.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    Next,
    Absolute,
    Fixed,
    /// Only the window.
    OnTop,
}

impl Held {
    fn of(fragment: &Fragment) -> Self {
        match fragment.style.position {
            _ if fragment.style.is_on_top => Self::OnTop,
            Position::Absolute => Self::Absolute,
            Position::Fixed => Self::Fixed,
            _ => Self::Next,
        }
    }

    fn is_in(self, [absolute, fixed]: [bool; 2]) -> bool {
        match self {
            Self::Next => true,
            Self::Absolute => absolute,
            Self::Fixed => fixed,
            Self::OnTop => false,
        }
    }
}

/// Whether a box contains absolutely positioned ones, and fixed ones.
fn contains(fragment: &Fragment) -> [bool; 2] {
    let absolute = fragment.is_box() && fragment.style.contains_absolute();
    [absolute, absolute && fragment.style.contains_fixed()]
}

impl Hiding {
    /// Takes note of a box if it may not show.
    /// Returns whether this is such a box.
    pub fn watch(&mut self, fragment: &Fragment, mover: Option<u32>) -> bool {
        let Some(anchored) = fragment.anchored() else { return false };
        let room = anchored.room.filter(|_| anchored.needs_room).map(|room| (room, mover));
        let may_hide = anchored.is_lost || anchored.needs.is_some() || room.is_some();
        if may_hide {
            self.boxes.push(Watched {
                address: address(fragment),
                is_lost: anchored.is_lost,
                needs: anchored.needs,
                room,
                outside: Vec::new(),
            });
        }
        may_hide
    }

    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    /// Finds what is around the anchors.
    pub fn follow(&mut self, root: &Fragment, tree: &Tree) {
        if self.boxes.iter().any(|watched| watched.needs.is_some()) {
            self.enter(root, tree, &mut Vec::new());
        }
    }

    fn enter<'a>(&mut self, fragment: &'a Fragment, tree: &Tree, path: &mut Vec<&'a Fragment>) {
        if matches!(fragment.content, FragmentContent::Text { .. }) {
            return;
        }
        let own = address(fragment);
        if let Some(watched) = self.boxes.iter_mut().find(|watched| watched.address == own) {
            let held = Held::of(fragment);
            let around = path.iter().rev().skip_while(|around| !held.is_in(contains(around)));
            watched.outside = around.map(|around| address(around)).collect();
        }
        path.push(fragment);
        if let Some(node) = fragment.node
            && self.boxes.iter().any(|watched| watched.needs == Some(node))
            && !self.trails.iter().any(|trail| trail.node == node)
        {
            self.trails.push(Trail {
                node,
                size: [fragment.rect.width, fragment.rect.height],
                is_visible: fragment.style.visible,
                steps: path.iter().rev().map(|fragment| Step::new(fragment, tree)).collect(),
            });
        }
        for child in &fragment.children {
            self.enter(child, tree, path);
        }
        path.pop();
    }

    /// Decides what shows, until the next layout. `shifts` is how far
    /// everything in [`Tree::movers`] has moved.
    pub fn settle(&self, shifts: &[[f32; 2]]) {
        if !self.is_empty() {
            self.hidden.get_or_init(|| self.now(shifts));
        }
    }

    /// Whether other boxes should show by now.
    pub fn is_outdated(&self, shifts: &[[f32; 2]]) -> bool {
        !self.is_empty() && self.hidden.get().is_none_or(|hidden| *hidden != self.now(shifts))
    }

    /// Whether there is any such box that does not show.
    pub fn hides_any(&self) -> bool {
        self.hidden.get().is_some_and(|hidden| !hidden.is_empty())
    }

    /// Whether neither a box nor anything in it shows.
    pub fn hides(&self, fragment: &Fragment) -> bool {
        self.hidden.get().is_some_and(|hidden| hidden.contains(&address(fragment)))
    }

    fn now(&self, shifts: &[[f32; 2]]) -> HashSet<usize> {
        let is_narrow = |watched: &&Watched| {
            watched.room.is_some_and(|(room, mover)| {
                !has_room(room, mover.map_or([0.0; 2], |index| shifts[index as usize]))
            })
        };
        let first = self.boxes.iter().filter(|watched| watched.is_lost || is_narrow(watched));
        let mut hidden: HashSet<usize> = first.map(|watched| watched.address).collect();
        // Boxes can be next to others that do not show either.
        for _ in 0..=MAX_CHAIN {
            let before = hidden.len();
            for watched in &self.boxes {
                let trail = self.trails.iter().find(|trail| watched.needs == Some(trail.node));
                if trail.is_some_and(|trail| !trail.is_seen(&watched.outside, &hidden, shifts)) {
                    hidden.insert(watched.address);
                }
            }
            if hidden.len() == before {
                break;
            }
        }
        hidden
    }
}

impl Step {
    fn new(fragment: &Fragment, tree: &Tree) -> Self {
        let [contains_absolute, contains_fixed] = contains(fragment);
        let [x, y] = [fragment.rect.x, fragment.rect.y];
        Self {
            address: address(fragment),
            at: [x, y],
            transform: fragment.transform(),
            clip: fragment.clip().map(|clip| bounds(clip.rect.translate(-x, -y))),
            scroller: tree.scroller(fragment),
            single: tree.single(fragment),
            held: Held::of(fragment),
            contains_absolute,
            contains_fixed,
        }
    }
}

impl Trail {
    /// Whether something of the anchor is left after all up to `outside` have
    /// cut off what is not in them.
    fn is_seen(&self, outside: &[usize], hidden: &HashSet<usize>, shifts: &[[f32; 2]]) -> bool {
        if !self.is_visible || self.steps.iter().any(|step| hidden.contains(&step.address)) {
            return false;
        }
        let [width, height] = self.size;
        let has_area = width > 0.0 && height > 0.0;
        let by = |mover: Option<u32>| mover.map_or([0.0; 2], |index| shifts[index as usize]);
        let mut rect = [0.0, 0.0, width, height];
        // The anchor does not cut itself off.
        let mut held = None;
        for step in &self.steps {
            if outside.contains(&step.address) {
                break;
            }
            let contains = [step.contains_absolute, step.contains_fixed];
            if held.is_some_and(|held: Held| held.is_in(contains)) {
                rect = moved(rect, by(step.scroller));
                if let Some([left, top, right, bottom]) = step.clip {
                    rect = [rect[0].max(left), rect[1].max(top), rect[2].min(right), rect[3].min(bottom)];
                    let [width, height] = [rect[2] - rect[0], rect[3] - rect[1]];
                    if width < 0.0 || height < 0.0 || has_area && (width == 0.0 || height == 0.0) {
                        return false;
                    }
                }
                held = Some(step.held);
            }
            held = held.or(Some(step.held));
            if let Some(matrix) = step.transform {
                rect = turned(rect, matrix);
            }
            rect = moved(moved(rect, step.at), by(step.single));
        }
        true
    }
}

fn moved([left, top, right, bottom]: Bounds, [x, y]: [f32; 2]) -> Bounds {
    [left + x, top + y, right + x, bottom + y]
}

/// What is around an area after a transform.
fn turned([left, top, right, bottom]: Bounds, [a, b, c, d, e, f]: [f32; 6]) -> Bounds {
    let corner = |x: f32, y: f32| {
        let [x, y] = [a * x + c * y + e, b * x + d * y + f];
        [x, y, x, y]
    };
    let above = join(corner(left, top), corner(right, top));
    join(above, join(corner(left, bottom), corner(right, bottom)))
}
