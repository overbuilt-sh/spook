//! Boxes that share a 3D space:
//! <https://drafts.csswg.org/css-transforms-2/#3d-rendering-contexts>
//!
//! Everybody else only knows transforms of boxes in others. So this works out at
//! the very end what each of them looks like from the front, and notes the
//! transform that has the same result after those of the boxes around it.
//!
//! Known gaps: boxes never cut through each other, and only those with the same
//! parent are sorted by how close they are.

use crate::Fragment;
use crate::fragment::InSpace;
use spook_css::Display;
use spook_css::transform::{IDENTITY, Matrix, depth, flattened, is_from_behind, moved, multiply, viewed};

type Flat = [f32; 6];

const STILL: Flat = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// The 3D space that the children of a box are in.
#[derive(Clone, Copy)]
struct Space {
    /// The way from the corner of the box to the space.
    matrix: Matrix,
    /// The same for what is drawn there.
    drawn: Flat,
}

/// Notes what all boxes look like that are in a 3D space.
pub(crate) fn note(root: &mut Fragment) {
    if root.style.holds_space() || root.children.summary().has_spaces {
        walk(root, None);
    }
}

fn walk(fragment: &mut Fragment, around: Option<Space>) {
    let is_anonymous = fragment.node.is_none();
    let around = around.filter(|_| is_anonymous || fragment.style.is_in_space());
    let is_box = fragment.is_box() && fragment.style.display != Display::Inline;
    let keeps_depth = is_box && fragment.style.keeps_depth();
    let (own, mut inside) = place(fragment, around, keeps_depth);
    if own.is_some() || fragment.scrolling.as_ref().is_some_and(|scrolling| scrolling.in_space.is_some()) {
        fragment.scrolling.get_or_insert_default().in_space = own;
    }
    if !keeps_depth && !(is_anonymous && !fragment.style.is_in_space()) {
        inside = None;
    }
    if is_box && let Some(viewer) = fragment.style.viewer() {
        let origin = fragment.style.perspective_origin([fragment.rect.width, fragment.rect.height]);
        let mut space = inside.unwrap_or(Space { matrix: IDENTITY, drawn: STILL });
        space.matrix = multiply(&space.matrix, &viewed(viewer, origin));
        inside = Some(space);
    }
    if !fragment.children.is_empty() && (inside.is_some() || fragment.children.summary().has_spaces) {
        fragment.children.edit(|children| children.iter_mut().for_each(|child| walk(child, inside)));
    }
}

/// Where a box is in the space around it, or in its own, and the space as seen
/// from its corner.
fn place(fragment: &Fragment, around: Option<Space>, keeps_depth: bool) -> (Option<InSpace>, Option<Space>) {
    if around.is_none() && !keeps_depth {
        return (None, None);
    }
    let rect = fragment.rect;
    let middle = [rect.width / 2.0, rect.height / 2.0];
    // Without a space around it, its own starts at its corner.
    let from = around.map_or(Space { matrix: IDENTITY, drawn: STILL }, |around| Space {
        matrix: multiply(&around.matrix, &moved([rect.x, rect.y])),
        drawn: then(around.drawn, [1.0, 0.0, 0.0, 1.0, rect.x, rect.y]),
    });
    let Some(own) = fragment.deep_transform() else {
        let own = InSpace { flat: None, depth: depth(&from.matrix, middle), is_away: false };
        return (keeps_depth.then_some(own), Some(from));
    };
    let matrix = multiply(&from.matrix, &own);
    let is_away = fragment.style.hides_back() && is_from_behind(&matrix);
    let depth = depth(&matrix, middle);
    let seen = flattened(&matrix, middle).filter(|_| !is_away || keeps_depth);
    let drawn = seen.map(|flat| if keeps_depth { opened(flat) } else { flat });
    let own = drawn.zip(inverse(from.drawn)).map(|(drawn, back)| then(back, drawn));
    // Nothing is left of what does not show.
    let flat = Some(own.unwrap_or([0.0; 6]));
    (Some(InSpace { flat, depth, is_away }), drawn.map(|drawn| Space { matrix, drawn }))
}

/// Does the second one first.
fn then([a, b, c, d, e, f]: Flat, [g, h, i, j, k, l]: Flat) -> Flat {
    [a * g + c * h, b * g + d * h, a * i + c * j, b * i + d * j, a * k + c * l + e, b * k + d * l + f]
}

fn inverse([a, b, c, d, e, f]: Flat) -> Option<Flat> {
    let whole = a * d - b * c;
    let back = [d / whole, -b / whole, -c / whole, a / whole];
    let [g, h, i, j] = back;
    let back = [g, h, i, j, -(g * e + i * f), -(h * e + j * f)];
    back.iter().all(|n| n.is_finite()).then_some(back)
}

/// Makes a box that is seen from the side a tiny bit wide, as what is in it may
/// well show.
fn opened([a, b, c, d, e, f]: Flat) -> Flat {
    const LEAST: f32 = 1e-4;
    let (across, down) = (a.hypot(b), c.hypot(d));
    if (a * d - b * c).abs() >= LEAST * across.max(down).max(LEAST) {
        return [a, b, c, d, e, f];
    }
    if across >= down {
        // Something across of the only direction that is left.
        let by = if across > 0.0 { LEAST / across } else { 0.0 };
        return if across > 0.0 { [a, b, -b * by, a * by, e, f] } else { [LEAST, 0.0, 0.0, LEAST, e, f] };
    }
    let by = LEAST / down;
    [d * by, -c * by, c, d, e, f]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_seen_from_the_side_can_be_undone() {
        for flat in [STILL, [0.0, 0.0, 0.0, 1.0, 5.0, 0.0], [1.0, 0.0, 0.0, 0.0, 0.0, 7.0], [0.0; 6]] {
            let flat = opened(flat);
            let back = inverse(flat).unwrap();
            for (own, still) in then(back, flat).into_iter().zip(STILL) {
                assert!((own - still).abs() < 1e-3, "{flat:?}");
            }
        }
    }
}
