//! Where elements are, for scripts and for the engine itself.

use crate::scroll::{Link, Links, Tree};
use spook_bindings::Rect;
use spook_css::{ComputedStyle, Display, Edges, Position, WritingMode};
use spook_dom::NodeId;
use spook_layout::{Anchored, Fragment, FragmentContent};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// A piece of an element's box.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    pub fallback: Option<usize>,
    /// The border box as it is drawn, relative to the page.
    pub rect: Rect,
    /// The corner of the border box without any transforms.
    pub corner: [f32; 2],
    pub border: Edges<f32>,
    /// How much of the borders is really room for the legend of a fieldset.
    pub title: [f32; 2],
    /// The size of the border box before any transform.
    pub size: [f32; 2],
    /// The width of the box around it, which percentages refer to.
    pub around: f32,
    /// What moves it.
    pub link: Link,
    /// Whether this is only a part of a line, which has no width of its own.
    pub is_inline: bool,
}

pub type Places = HashMap<NodeId, Vec<Placed>>;

#[derive(Clone, Copy)]
pub struct Around {
    /// The way from here to the page.
    matrix: [f32; 6],
    /// The same without transforms.
    corner: [f32; 2],
    links: Links,
    /// How long the lines are in the box around it, for what is in the flow,
    /// absolutely positioned and fixed.
    width: f32,
    absolute: f32,
    fixed: f32,
    window: f32,
}

impl Default for Around {
    fn default() -> Self {
        let matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        Self {
            matrix,
            corner: [0.0; 2],
            links: Links::default(),
            width: 0.0,
            absolute: 0.0,
            fixed: 0.0,
            window: 0.0,
        }
    }
}

impl Around {
    fn of(root: &Fragment) -> Self {
        let width = root.rect.width;
        Self { width, absolute: width, fixed: width, window: width, ..Self::default() }
    }

    /// Makes the corner of a box in it the origin. Returns what moves the box.
    pub fn enter(&mut self, movers: &Tree, fragment: &Fragment) -> Link {
        let ([a, b, c, d, e, f], rect) = (self.matrix, fragment.rect);
        self.corner = [self.corner[0] + rect.x, self.corner[1] + rect.y];
        self.matrix = [a, b, c, d, a * rect.x + c * rect.y + e, b * rect.x + d * rect.y + f];
        if fragment.style.is_on_top {
            let [x, y] = self.corner;
            self.matrix = [1.0, 0.0, 0.0, 1.0, x, y];
            (self.absolute, self.fixed) = (self.window, self.window);
        }
        if let Some(transform) = movers.transform(fragment) {
            self.matrix = then(transform, self.matrix);
        }
        self.links.of(movers, fragment)
    }

    /// The same for the children of a box that this has entered. `link` moves the
    /// box.
    pub fn inside<'a>(
        self,
        movers: &Tree,
        fragment: &'a Fragment,
        link: Link,
    ) -> impl Fn(&Fragment) -> Self + use<'a> {
        let links = self.links.inside(movers, fragment, link);
        move |child| Self { links: links.of_child(self.links, fragment, link, child), ..self }
    }

    /// Where the corner of what this has entered is on the page.
    pub fn corner(&self) -> [f32; 2] {
        [self.matrix[4], self.matrix[5]]
    }

    /// Where a part of a text is, given where it starts and ends in its line.
    pub fn place(&self, fragment: &Fragment, [from, to]: [f32; 2], link: Link) -> Placed {
        let size = [fragment.rect.width, fragment.rect.height];
        let rect = self.part(size, fragment.style.writing, [from, to]);
        let size = match fragment.style.writing.is_vertical() {
            true => [size[0], to - from],
            false => [to - from, size[1]],
        };
        Placed {
            rect,
            corner: self.corner,
            border: Edges::all(0.0),
            size,
            around: self.width,
            link,
            fallback: None,
            is_inline: true,
            title: [0.0; 2],
        }
    }

    /// The same for text of this size.
    pub fn part(&self, [width, height]: [f32; 2], writing: WritingMode, [from, to]: [f32; 2]) -> Rect {
        let [a, b, c, d, e, f] = self.matrix;
        let (x, y, size) = match writing {
            WritingMode::HorizontalTb => (from, 0.0, [to - from, height]),
            WritingMode::SidewaysLr => (0.0, height - to, [width, to - from]),
            _ => (0.0, from, [width, to - from]),
        };
        bounds([a, b, c, d, a * x + c * y + e, b * x + d * y + f], size[0], size[1])
    }

    /// The way from here to the page.
    pub fn matrix(&self) -> [f32; 6] {
        self.matrix
    }
}

/// How much wider the borders of a fieldset are because of its legend.
fn title(fragment: &Fragment) -> [f32; 2] {
    let Some(cut) = fragment.cut.as_deref().filter(|cut| cut.legend.is_some()) else { return [0.0; 2] };
    let around = |border: &Edges<f32>| [border.left + border.right, border.top + border.bottom];
    let (used, own) = (around(&fragment.border), around(&cut.whole.border));
    [0, 1].map(|axis| (used[axis] - own[axis]).max(0.0))
}

/// Whether a fragment is part of the box of its element. A `<br>` is one as
/// tall as its text, but the break in an empty block that the user can write
/// in, which has the style of the block, is none.
fn is_own_box(fragment: &Fragment) -> bool {
    let is_box = match &fragment.content {
        FragmentContent::Text { origin, .. } => {
            fragment.style.display == Display::Inline
                && origin.as_ref().is_some_and(|origin| fragment.node == Some(origin.node))
        }
        _ => true,
    };
    is_box && !fragment.style.is_part
}

/// How the box of an element or of a part of it was placed next to another.
pub fn anchored<'a>(
    fragment: &'a Fragment,
    around: &HashSet<NodeId>,
    node: NodeId,
    style: &Rc<ComputedStyle>,
) -> Option<&'a Anchored> {
    let own = fragment.style.upright.as_ref().unwrap_or(&fragment.style);
    if fragment.node == Some(node) && Rc::ptr_eq(own, style) {
        return fragment.anchored();
    }
    let mut inside = fragment.children.iter().filter(|child| leads(child, around));
    inside.find_map(|child| anchored(child, around, node, style))
}

/// Finds the boxes of all elements.
pub fn places(root: &Fragment, movers: &Tree) -> Places {
    let mut places = Places::new();
    walk(root, movers, Around::of(root), &|_| true, &mut |node, place| {
        // Hardly any element has more than one.
        places.entry(node).or_insert_with(|| Vec::with_capacity(1)).push(place)
    });
    places
}

/// Finds the boxes of some elements, which are in those of the elements around
/// them.
pub fn places_of(
    root: &Fragment,
    movers: &Tree,
    around: &HashSet<NodeId>,
    is_wanted: &dyn Fn(NodeId) -> bool,
) -> Places {
    let mut places = Places::new();
    walk(root, movers, Around::of(root), &|fragment| leads(fragment, around), &mut |node, place| {
        if is_wanted(node) {
            places.entry(node).or_default().push(place);
        }
    });
    places
}

/// The same for several elements, but only their first pieces.
pub fn first_places(
    root: &Fragment,
    movers: &Tree,
    around: &HashSet<NodeId>,
    nodes: &[NodeId],
) -> Vec<(NodeId, Placed)> {
    let mut left: HashSet<NodeId> = nodes.iter().copied().collect();
    let mut places = Vec::new();
    walk(root, movers, Around::of(root), &|fragment| leads(fragment, around), &mut |found, place| {
        if left.remove(&found) {
            places.push((found, place));
        }
    });
    places
}

/// Whether a box is that of an element in `around`, or of none.
fn leads(fragment: &Fragment, around: &HashSet<NodeId>) -> bool {
    fragment.node.is_none_or(|node| around.contains(&node))
}

fn walk(
    fragment: &Fragment,
    movers: &Tree,
    mut around: Around,
    leads: &dyn Fn(&Fragment) -> bool,
    found: &mut dyn FnMut(NodeId, Placed),
) {
    #[cfg(test)]
    tests::ENTERED.set(tests::ENTERED.get() + 1);
    let rect = fragment.rect;
    let link = around.enter(movers, fragment);
    let basis = fragment.scrolling.as_ref().and_then(|scrolling| scrolling.basis);
    let width = basis.unwrap_or(match fragment.style.position {
        Position::Absolute => around.absolute,
        Position::Fixed => around.fixed,
        _ => around.width,
    });
    if let Some(node) = fragment.node.filter(|_| is_own_box(fragment)) {
        let place = Placed {
            fallback: fragment.anchored().and_then(|a| a.fallback),
            rect: bounds(around.matrix, rect.width, rect.height),
            corner: around.corner,
            border: fragment.border,
            size: [rect.width, rect.height],
            around: width,
            link,
            is_inline: fragment.style.display == Display::Inline && !fragment.style.is_item,
            title: title(fragment),
        };
        found(node, place);
    }
    let outer = around.links;
    let inside = outer.inside(movers, fragment, link);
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
        if style.display != Display::Inline || style.is_item {
            around.width = padded - padding.map(|side| side.resolve_size(width)).iter().sum::<f32>();
        }
    }
    for child in fragment.children.iter().filter(|child| leads(child)) {
        around.links = inside.of_child(outer, fragment, link, child);
        walk(child, movers, around, leads, found);
    }
}

/// A box, the way from its corner to the page before anything scrolls, and
/// what moves it.
pub type Located<'a> = (&'a Fragment, [f32; 6], Link);

/// The box of an element in those of `ancestors`.
pub fn locate<'a>(
    root: &'a Fragment,
    movers: &Tree,
    ancestors: &HashSet<NodeId>,
    node: NodeId,
) -> Option<Located<'a>> {
    path(root, movers, ancestors, node)?.pop()
}

/// The same after all the boxes that it is in, from the outside in.
pub fn path<'a>(
    root: &'a Fragment,
    movers: &Tree,
    ancestors: &HashSet<NodeId>,
    node: NodeId,
) -> Option<Vec<Located<'a>>> {
    let is_it = |fragment: &Fragment| fragment.node == Some(node) && is_own_box(fragment);
    path_to(root, movers, ancestors, &is_it)
}

/// The piece of a text that has the byte `at`, or the first one. `ancestors`
/// have to be around it.
pub fn locate_text<'a>(
    root: &'a Fragment,
    movers: &Tree,
    ancestors: &HashSet<NodeId>,
    node: NodeId,
    at: Option<u32>,
) -> Option<Located<'a>> {
    let start = |fragment: &Fragment| match &fragment.content {
        FragmentContent::Text { origin: Some(origin), .. } => (origin.node == node).then_some(origin.at),
        _ => None,
    };
    // The last piece that starts before it, unless one starts right there.
    let last: Cell<Option<u32>> = Cell::new(None);
    if let Some(at) = at {
        let is_it = |fragment: &Fragment| {
            let start = start(fragment).filter(|start| *start <= at);
            last.set(last.get().max(start));
            start == Some(at)
        };
        if let Some(mut path) = path_to(root, movers, ancestors, &is_it) {
            return path.pop();
        }
    }
    let is_it =
        |fragment: &Fragment| start(fragment).is_some_and(|at| last.get().is_none_or(|last| last == at));
    path_to(root, movers, ancestors, &is_it)?.pop()
}

fn path_to<'a>(
    root: &'a Fragment,
    movers: &Tree,
    ancestors: &HashSet<NodeId>,
    is_it: &dyn Fn(&Fragment) -> bool,
) -> Option<Vec<Located<'a>>> {
    fn search<'a>(
        fragment: &'a Fragment,
        movers: &Tree,
        ancestors: &HashSet<NodeId>,
        is_it: &dyn Fn(&Fragment) -> bool,
        mut around: Around,
        path: &mut Vec<Located<'a>>,
    ) -> bool {
        let link = around.enter(movers, fragment);
        path.push((fragment, around.matrix, link));
        if is_it(fragment) {
            return true;
        }
        let outer = around.links;
        let inside = outer.inside(movers, fragment, link);
        for child in fragment.children.iter().filter(|child| leads(child, ancestors)) {
            around.links = inside.of_child(outer, fragment, link, child);
            if search(child, movers, ancestors, is_it, around, path) {
                return true;
            }
        }
        path.pop();
        false
    }
    let mut path = Vec::new();
    search(root, movers, ancestors, is_it, Around::default(), &mut path).then_some(path)
}

/// One transform after another.
fn then([a, b, c, d, e, f]: [f32; 6], [g, h, i, j, k, l]: [f32; 6]) -> [f32; 6] {
    [g * a + i * b, h * a + j * b, g * c + i * d, h * c + j * d, g * e + i * f + k, h * e + j * f + l]
}

/// The transform that undoes another, if there is one.
pub fn invert([a, b, c, d, e, f]: [f32; 6]) -> Option<[f32; 6]> {
    let determinant = a * d - b * c;
    let inverse = [
        d / determinant,
        -b / determinant,
        -c / determinant,
        a / determinant,
        (c * f - d * e) / determinant,
        (b * e - a * f) / determinant,
    ];
    inverse.iter().all(|n| n.is_finite()).then_some(inverse)
}

/// The smallest upright rectangle around a transformed box.
pub fn bounds([a, b, c, d, e, f]: [f32; 6], width: f32, height: f32) -> Rect {
    let points = [[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]];
    let points = points.map(|[x, y]| [a * x + c * y + e, b * x + d * y + f]);
    let least = |axis: usize| points.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min);
    let most = |axis: usize| points.iter().map(|p| p[axis]).fold(f32::NEG_INFINITY, f32::max);
    let (x, y) = (least(0), least(1));
    Rect { x: x.into(), y: y.into(), width: (most(0) - x).into(), height: (most(1) - y).into() }
}

/// The size of everything in a box that does not scroll, at least that of its
/// padding box.
pub fn scroll_size(fragment: &Fragment) -> [f32; 2] {
    let border = fragment.border;
    let mut size =
        [fragment.rect.width - border.left - border.right, fragment.rect.height - border.top - border.bottom];
    let holds = fragment.style.contains_absolute();
    for child in fragment.children.iter().filter(|child| !fragment.is_legend(child)) {
        reach(child, [-border.left, -border.top], [false, holds], &mut size);
        let is_text = matches!(child.content, FragmentContent::Text { .. });
        let is_nothing = child.is_piece() || child.is_empty_place() || child.is_empty_line();
        if !is_text && !is_nothing && !child.style.position.leaves_flow() {
            let width = fragment.rect.width;
            let (padding, margin) = (&fragment.style.padding, &child.style.margin);
            let (right, bottom) = (padding.right.resolve_size(width), padding.bottom.resolve_size(width));
            let end = [child.rect.x + child.rect.width, child.rect.y + child.rect.height];
            size[0] = size[0]
                .max(end[0] - border.left + margin.right.resolve(width).unwrap_or(0.0).min(0.0) + right);
            size[1] = size[1]
                .max(end[1] - border.top + margin.bottom.resolve(width).unwrap_or(0.0).min(0.0) + bottom);
        }
    }
    size
}

/// `hollow` is whether this is on a line that is not there, see
/// [`Fragment::is_empty_line`]. `holds` is whether positioned boxes in here are
/// relative to something in the box that is measured, or to that itself. Others
/// are not in its overflow.
fn reach(fragment: &Fragment, [x, y]: [f32; 2], [hollow, holds]: [bool; 2], size: &mut [f32; 2]) {
    let position = fragment.style.position;
    if position == Position::Fixed || (position == Position::Absolute && !holds) || fragment.style.is_on_top {
        return;
    }
    let holds = holds || fragment.style.contains_absolute();
    let hollow = fragment.is_empty_line() || (hollow && fragment.is_empty_inline());
    let (x, y) = (x + fragment.rect.x, y + fragment.rect.y);
    // Pieces of inline boxes only stand for the blocks in them.
    if !hollow && !fragment.is_piece() && !fragment.is_empty_place() {
        size[0] = size[0].max(x + fragment.rect.width);
        size[1] = size[1].max(y + fragment.rect.height);
    }
    if let Some(clip) = fragment.clip() {
        // What shows in the margin around the box counts.
        let (left, top) = (x - fragment.rect.x, y - fragment.rect.y);
        let ends = [left + clip.rect.x + clip.rect.width, top + clip.rect.y + clip.rect.height];
        if ends[0] > x + fragment.rect.width || ends[1] > y + fragment.rect.height {
            let mut inside = [f32::NEG_INFINITY; 2];
            fragment.children.iter().for_each(|child| reach(child, [x, y], [hollow, holds], &mut inside));
            *size = [0, 1].map(|axis| size[axis].max(inside[axis].min(ends[axis])));
        }
        return;
    }
    let inside = fragment.children.summary();
    if inside.is_simple && !inside.has_hollow && !hollow {
        let [_, _, right, bottom] = inside.reach;
        *size = [size[0].max(x + right), size[1].max(y + bottom)];
    } else {
        fragment.children.iter().for_each(|child| reach(child, [x, y], [hollow, holds], size));
    }
}

#[cfg(test)]
mod tests {
    use crate::Page;
    use crate::view::is_checking;
    use std::cell::Cell;

    thread_local! {
        /// How many boxes were looked into to find some.
        pub static ENTERED: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn only_boxes_around_watched_elements_are_looked_into() {
        let mut page = Page::new(400.0, 300.0);
        page.load_html(
            "<!doctype html><div id=box>x</div><script>
                const add = (inside, count) => {
                    const group = document.createElement('div');
                    for (let i = 0; i < count; i++) group.append(document.createElement('p'));
                    inside.append(group);
                    return [...group.children];
                };
                for (let i = 0; i < 50; i++) add(document.body, 50);
                const watched = add(document.body, 40);
                const look = () => watched.map(p => p.getBoundingClientRect().top).join();
                let width = 100;
                const step = () => { box.style.height = `${width++}px`; return look() };
            </script>",
            None,
        );
        page.wait();
        let mut last = page.evaluate("step()").unwrap();
        for _ in 0..3 {
            ENTERED.set(0);
            let now = page.evaluate("step()").unwrap();
            assert_ne!(now, last, "they moved");
            last = now;
            let entered = ENTERED.get();
            // One for each group, and those that are watched. Checks look at all.
            assert!(entered < 200 || is_checking(), "{entered} of about 2,600 boxes");
        }
        // Others are still found, and those that are gone are not.
        let script = "watched[0].remove(); watched[1].style.display = 'none'; look() + ' '
            + document.querySelector('p').getBoundingClientRect().height";
        let found = page.evaluate(script).unwrap();
        assert!(found.starts_with("0,0,") && !found.contains(",0,0"), "{found}");
    }
}
