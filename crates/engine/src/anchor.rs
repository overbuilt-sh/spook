//! Keeps what the user looks at in its place when something above it changes:
//! <https://drafts.csswg.org/css-scroll-anchoring-1/>

use crate::geometry::Located;
use crate::laid::Laid;
use crate::scroll::{Bounds, bounds};
use spook_css::{ComputedStyle, Display, Edges, LengthPercentage, Position, WritingMode};
use spook_dom::{Document, NodeId};
use spook_layout::{Fragment, FragmentContent, Origin};
use std::rc::Rc;

/// What the user looks at, and all between that and the box that scrolls it,
/// from the outside in.
type Path = Vec<(NodeId, Rc<ComputedStyle>)>;

/// What was read: a box, or the line of a text that has some byte of it.
#[derive(Clone, Copy)]
pub struct Read {
    node: NodeId,
    at: Option<u32>,
}

/// How far what one box scrolls has moved since the layout before, along its
/// blocks. `None` stands for the page, and `offset` is where it is scrolled to.
///
/// If the window has another size, lines break elsewhere, and what counts is the
/// line that was read and not where its text starts. This returns what that line
/// started with. As it may be in the middle of a line then, or a box in the
/// middle of a row, the next size has to go on with it as `read`, or the page
/// would creep back with each.
pub fn moved(
    [old, new]: [&Laid; 2],
    document: &Document,
    node: Option<NodeId>,
    offset: [f32; 2],
    read: Option<Read>,
    style_of: &dyn Fn(NodeId) -> Option<Rc<ComputedStyle>>,
) -> Option<([f32; 2], Option<Read>)> {
    let window = new.movers.window();
    let is_resized = old.movers.window() != window;
    let (scroller, port) = match node {
        Some(node) => {
            let (fragment, ..) = old.locate(document, node)?;
            let Edges { top, right, bottom, left } = fragment.border;
            let (width, height) = (fragment.rect.width, fragment.rect.height);
            (fragment, [left, top, width - right, height - bottom])
        }
        None => (old.tree.root.as_ref()?, [0.0, 0.0, window[0], window[1]]),
    };
    let style = &scroller.style;
    let axis = usize::from(!style.writing.is_vertical());
    if offset[axis] == 0.0 || !style.scroll.can_anchor {
        return None;
    }
    let [left, top, right, bottom] = port;
    let of = |length: &Option<LengthPercentage>, size: f32| {
        length.as_ref().map_or(0.0, |length| length.resolve(size))
    };
    let Edges { top: above, right: after, bottom: below, left: before } = &style.scroll.padding;
    let (width, height) = (right - left, bottom - top);
    let seen = [
        left + offset[0] + of(before, width),
        top + offset[1] + of(above, height),
        right + offset[0] - of(after, width),
        bottom + offset[1] - of(below, height),
    ];
    // The page starts where its root element is not, if that has a margin.
    let corner = if node.is_none() { [scroller.rect.x, scroller.rect.y] } else { [0.0; 2] };
    let mut path = Path::new();
    if node.is_none() {
        path.push((scroller.node?, style.clone()));
    }
    let holds_absolute = node.is_none() || style.contains_absolute();
    // Neither display:contents nor an inline element has a box here, but both
    // exclude what is in them. Check only the missing links using already
    // computed styles.
    let excluded_parent = |child: NodeId, outer: Option<NodeId>| {
        let mut parent = document.flat_parent(child);
        while let Some(id) = parent {
            if Some(id) == outer || Some(id) == node {
                break;
            }
            let Some(style) = style_of(id) else { break };
            if !matches!(style.display, Display::Contents | Display::Inline) {
                break;
            }
            if excluded(&style) {
                return true;
            }
            parent = document.flat_parent(id);
        }
        false
    };
    // Boxes only look after what is in them if that is not always in one place.
    let scrolls =
        |id: NodeId| old.movers.of_node(id).is_some_and(|(_, inner)| inner.range.iter().any(|[a, b]| a < b));
    let text = find(scroller, corner, seen, holds_absolute, &mut path, &excluded_parent, &scrolls)?;
    let own = node.and_then(style_of);
    let is_same = |(node, old): &(NodeId, Rc<ComputedStyle>)| {
        style_of(*node).is_some_and(|new| Rc::ptr_eq(old, &new) || stays(old, &new, is_resized))
    };
    if !path.iter().all(is_same) || own.is_some_and(|own| !stays(style, &own, is_resized)) {
        return None;
    }
    let starts_right = matches!(style.writing, WritingMode::VerticalRl | WritingMode::SidewaysRl);
    // Both in the page, so what moves the box itself does not count.
    let start = |(fragment, [.., x, y], _): Located| {
        // Blocks can start at the right.
        [if starts_right { x + fragment.rect.width } else { x }, y]
    };
    let between = |[x, y]: [f32; 2], [to_x, to_y]: [f32; 2]| [to_x - x, to_y - y];
    let by =
        |node: NodeId| Some(between(start(old.locate(document, node)?), start(new.locate(document, node)?)));
    let moved_by = |Read { node, at }: Read| match at {
        Some(at) => {
            let at = is_resized.then_some(at);
            Some(between(
                start(old.locate_text(document, node, at)?),
                start(new.locate_text(document, node, at)?),
            ))
        }
        None => by(node),
    };
    // If a text is gone, what it was in may still be there.
    let text = text.map(|Origin { node, at }| Read { node, at: Some(at) });
    let last = path.last().map(|(node, _)| Read { node: *node, at: None });
    let known = [read.filter(|_| is_resized), text, last];
    let (inside, read) = known.into_iter().flatten().find_map(|read| Some((moved_by(read)?, read)))?;
    let around = node.map_or(Some([0.0; 2]), by)?;
    let mut moved = [0.0; 2];
    moved[axis] = inside[axis] - around[axis];
    Some((moved, is_resized.then_some(read)))
}

/// Whether a new style can only move a box together with what is around it.
/// Others are up to something, and get what they want. In a window with another
/// size, boxes that are as high as that and rules for narrow ones are not.
fn stays(old: &ComputedStyle, new: &ComputedStyle, is_resized: bool) -> bool {
    if is_resized {
        return old.position == new.position && old.scroll.can_anchor == new.scroll.can_anchor;
    }
    let sizes = |style: &ComputedStyle| {
        [
            &style.width,
            &style.height,
            &style.min_width,
            &style.min_height,
            &style.max_width,
            &style.max_height,
        ]
        .map(Clone::clone)
    };
    old.position == new.position
        && old.inset == new.inset
        && old.margin == new.margin
        && old.padding == new.padding
        && old.is_as_turned(new)
        && old.scroll.can_anchor == new.scroll.can_anchor
        && sizes(old) == sizes(new)
}

fn excluded(style: &ComputedStyle) -> bool {
    style.is_on_top
        || !style.scroll.can_anchor
        || matches!(style.position, Position::Fixed | Position::Sticky)
}

/// Finds the first box in `outer` that is seen, and adds the way to it to
/// `path`. Returns nothing if there is nothing to be seen, and otherwise the
/// text in the last box that is seen first, if it is text.
fn find(
    outer: &Fragment,
    at: [f32; 2],
    seen: Bounds,
    holds_absolute: bool,
    path: &mut Path,
    excluded_parent: &dyn Fn(NodeId, Option<NodeId>) -> bool,
    scrolls: &dyn Fn(NodeId) -> bool,
) -> Option<Option<Origin>> {
    let holds_absolute = holds_absolute || outer.style.contains_absolute();
    outer.children.iter().find_map(|child| {
        let style = &child.style;
        if excluded(style) || (style.position == Position::Absolute && !holds_absolute) {
            return None;
        }
        let rect = child.rect.translate(at[0], at[1]);
        let [left, top, right, bottom] = bounds(rect);
        let is_seen = |[left, top, right, bottom]: Bounds| {
            left < seen[2] && right > seen[0] && top < seen[3] && bottom > seen[1]
        };
        // What sticks out of a box can be seen without it.
        let inside = child.children.summary().reach;
        let reaches = !child.children.is_empty()
            && (!child.children.summary().is_simple
                || is_seen([rect.x + inside[0], rect.y + inside[1], rect.x + inside[2], rect.y + inside[3]]));
        let is_shown = is_seen([left, top, right, bottom]);
        // Nobody can look at a box without any size, but at what is in it.
        let is_something = is_shown && right > left && bottom > top;
        // What a box cuts off is not seen, however far it reaches. That is most
        // of the content of one that is sized as if it was empty.
        let cuts = child.is_box() && style.containment(false).paint;
        if !is_shown && (cuts || !reaches) {
            return None;
        }
        if child.node.is_some_and(|id| excluded_parent(id, outer.node)) {
            return None;
        }
        let inner = if cuts {
            [seen[0].max(left), seen[1].max(top), seen[2].min(right), seen[3].min(bottom)]
        } else {
            seen
        };
        let descend = |path: &mut Path| {
            find(child, [rect.x, rect.y], inner, holds_absolute, path, excluded_parent, scrolls)
        };
        // Replaced elements have their own geometry even when inline. Falling
        // back to the enclosing feed would miss growth above a visible image.
        let can_anchor =
            (child.is_box() && style.display != Display::Inline) || (child.is_replaced() && !style.is_part);
        let Some(node) = child.node.filter(|_| can_anchor) else {
            // Lines and inline boxes are only as good as what is in them.
            return match &child.content {
                // The space at the end of a line has no width.
                FragmentContent::Text { origin, .. } => origin.filter(|_| is_something).map(Some),
                _ => descend(path),
            };
        };
        path.push((node, style.clone()));
        let is_whole = left >= seen[0] && right <= seen[2] && top >= seen[1] && bottom <= seen[3];
        // Others look after what they scroll.
        let is_closed = is_whole || style.clips_overflow() && scrolls(node) || style.transform.is_some();
        if let Some(found) = (!is_closed).then(|| descend(path)).flatten() {
            return Some(found);
        }
        if is_something {
            return Some(None);
        }
        path.pop();
        None
    })
}
