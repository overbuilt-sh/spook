//! Where elements are, for scripts and for the engine itself.

use crate::scroll::{Link, Links, Tree};
use spook_bindings::Rect;
use spook_css::{Display, Edges, Position, WritingMode};
use spook_dom::NodeId;
use spook_layout::{Fragment, FragmentContent};
use std::collections::HashMap;

/// A piece of an element's box.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    /// The border box as it is drawn, relative to the page.
    pub rect: Rect,
    pub border: Edges<f32>,
    /// The size of the border box before any transform.
    pub size: [f32; 2],
    /// The width of the box around it, which percentages refer to.
    pub around: f32,
    /// What moves it.
    pub link: Link,
}

pub type Places = HashMap<NodeId, Vec<Placed>>;

#[derive(Clone, Copy)]
pub struct Around {
    /// The way from here to the page.
    matrix: [f32; 6],
    links: Links,
    /// How long the lines are in the box around it, for what is in the flow,
    /// absolutely positioned and fixed.
    width: f32,
    absolute: f32,
    fixed: f32,
}

impl Default for Around {
    fn default() -> Self {
        let matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        Self { matrix, links: Links::default(), width: 0.0, absolute: 0.0, fixed: 0.0 }
    }
}

impl Around {
    /// Makes the corner of a box in it the origin. Returns what moves the box.
    pub fn enter(&mut self, movers: &Tree, fragment: &Fragment) -> Link {
        let ([a, b, c, d, e, f], rect) = (self.matrix, fragment.rect);
        self.matrix = [a, b, c, d, a * rect.x + c * rect.y + e, b * rect.x + d * rect.y + f];
        if let Some(transform) = fragment.transform() {
            self.matrix = then(transform, self.matrix);
        }
        self.links.of(movers, fragment)
    }

    /// Goes on to what is in a box that this has entered. `link` moves the box.
    pub fn go_inside(&mut self, movers: &Tree, fragment: &Fragment, link: Link) {
        self.links = self.links.inside(movers, fragment, link);
    }

    /// Where the corner of what this has entered is on the page.
    pub fn corner(&self) -> [f32; 2] {
        [self.matrix[4], self.matrix[5]]
    }

    /// Where a part of a text is, given where it starts and ends in its line.
    pub fn place(&self, fragment: &Fragment, [from, to]: [f32; 2], link: Link) -> Placed {
        let ([a, b, c, d, e, f], rect) = (self.matrix, fragment.rect);
        let (x, y, size) = match fragment.style.writing {
            WritingMode::HorizontalTb => (from, 0.0, [to - from, rect.height]),
            WritingMode::SidewaysLr => (0.0, rect.height - to, [rect.width, to - from]),
            _ => (0.0, from, [rect.width, to - from]),
        };
        let matrix = [a, b, c, d, a * x + c * y + e, b * x + d * y + f];
        let border = Edges::all(0.0);
        Placed { rect: bounds(matrix, size[0], size[1]), border, size, around: self.width, link }
    }
}

/// Whether a fragment is part of the box of its element.
fn is_own_box(fragment: &Fragment) -> bool {
    !matches!(fragment.content, FragmentContent::Text { .. }) && !fragment.style.is_backdrop
}

/// Finds the boxes of all elements.
pub fn places(root: &Fragment, movers: &Tree) -> Places {
    let mut places = Places::new();
    let width = root.rect.width;
    let around = Around { width, absolute: width, fixed: width, ..Around::default() };
    walk(root, movers, around, &mut places);
    places
}

fn walk(fragment: &Fragment, movers: &Tree, mut around: Around, places: &mut Places) {
    let rect = fragment.rect;
    let before = around;
    let link = around.enter(movers, fragment);
    if let Some(node) = fragment.node.filter(|_| is_own_box(fragment)) {
        places.entry(node).or_default().push(Placed {
            rect: bounds(around.matrix, rect.width, rect.height),
            border: fragment.border,
            size: [rect.width, rect.height],
            around: match fragment.style.position {
                Position::Absolute => around.absolute,
                Position::Fixed => around.fixed,
                _ => around.width,
            },
            link,
        });
    }
    around.links = around.links.inside(movers, fragment, link);
    if fragment.is_box() {
        // Percentages refer to how long the lines in a box can be.
        let (style, border) = (&fragment.style, fragment.border);
        let is_vertical = style.writing.is_vertical();
        let (outer, edges, padding) = match is_vertical {
            true => (rect.height, border.top + border.bottom, [&style.padding.top, &style.padding.bottom]),
            false => (rect.width, border.left + border.right, [&style.padding.left, &style.padding.right]),
        };
        let padded = outer - edges;
        if style.contains_absolute() {
            around.absolute = padded;
        }
        if style.contains_fixed() {
            around.fixed = padded;
        }
        let own = match style.position {
            Position::Absolute => before.absolute,
            Position::Fixed => before.fixed,
            _ => before.width,
        };
        if style.display != Display::Inline || style.is_item {
            around.width = padded - padding.map(|side| side.resolve(own)).iter().sum::<f32>();
        }
    }
    for child in &fragment.children {
        walk(child, movers, around, places);
    }
}

type Located<'a> = (&'a Fragment, [f32; 6], Link);

/// The box of an element, the way from its corner to the page before anything
/// scrolls, and what moves it.
pub fn locate<'a>(root: &'a Fragment, movers: &Tree, node: NodeId) -> Option<Located<'a>> {
    fn search<'a>(
        fragment: &'a Fragment,
        movers: &Tree,
        node: NodeId,
        mut around: Around,
    ) -> Option<Located<'a>> {
        let link = around.enter(movers, fragment);
        if fragment.node == Some(node) && is_own_box(fragment) {
            return Some((fragment, around.matrix, link));
        }
        around.links = around.links.inside(movers, fragment, link);
        fragment.children.iter().find_map(|child| search(child, movers, node, around))
    }
    search(root, movers, node, Around::default())
}

/// One transform after another.
fn then([a, b, c, d, e, f]: [f32; 6], [g, h, i, j, k, l]: [f32; 6]) -> [f32; 6] {
    [g * a + i * b, h * a + j * b, g * c + i * d, h * c + j * d, g * e + i * f + k, h * e + j * f + l]
}

/// The smallest upright rectangle around a transformed box.
fn bounds([a, b, c, d, e, f]: [f32; 6], width: f32, height: f32) -> Rect {
    let points = [[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]];
    let points = points.map(|[x, y]| [a * x + c * y + e, b * x + d * y + f]);
    let least = |axis: usize| points.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min);
    let most = |axis: usize| points.iter().map(|p| p[axis]).fold(f32::NEG_INFINITY, f32::max);
    let (x, y) = (least(0), least(1));
    Rect { x: x.into(), y: y.into(), width: (most(0) - x).into(), height: (most(1) - y).into() }
}

pub fn find(fragment: &Fragment, node: NodeId) -> Option<&Fragment> {
    if fragment.node == Some(node) && is_own_box(fragment) {
        return Some(fragment);
    }
    fragment.children.iter().find_map(|child| find(child, node))
}

/// The size of everything in a box that does not scroll, at least that of its
/// padding box.
pub fn scroll_size(fragment: &Fragment) -> [f32; 2] {
    let border = fragment.border;
    let mut size =
        [fragment.rect.width - border.left - border.right, fragment.rect.height - border.top - border.bottom];
    for child in &fragment.children {
        reach(child, -border.left, -border.top, &mut size);
        let is_text = matches!(child.content, FragmentContent::Text { .. });
        if !is_text && !child.style.position.leaves_flow() {
            let width = fragment.rect.width;
            let (padding, margin) = (&fragment.style.padding, &child.style.margin);
            let (right, bottom) = (padding.right.resolve(width), padding.bottom.resolve(width));
            let end = [child.rect.x + child.rect.width, child.rect.y + child.rect.height];
            size[0] = size[0]
                .max(end[0] - border.left + margin.right.resolve(width).unwrap_or(0.0).min(0.0) + right);
            size[1] = size[1]
                .max(end[1] - border.top + margin.bottom.resolve(width).unwrap_or(0.0).min(0.0) + bottom);
        }
    }
    size
}

fn reach(fragment: &Fragment, x: f32, y: f32, size: &mut [f32; 2]) {
    if fragment.style.position == Position::Fixed {
        return;
    }
    let (x, y) = (x + fragment.rect.x, y + fragment.rect.y);
    size[0] = size[0].max(x + fragment.rect.width);
    size[1] = size[1].max(y + fragment.rect.height);
    if fragment.clip().is_none() {
        fragment.children.iter().for_each(|child| reach(child, x, y, size));
    }
}
