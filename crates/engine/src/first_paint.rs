//! When something of a page shows for the first time:
//! <https://w3c.github.io/paint-timing/>

use spook_graphics::{Brush, DisplayItem};
use std::ops::Range;

/// What there is to see of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seen {
    Nothing,
    /// Boxes and backgrounds.
    Something,
    /// Text or pictures.
    Content,
}

/// What a drawing shows on the page. Paths only count as pictures in the
/// `drawings`, as others are those of boxes.
pub fn seen(items: &[DisplayItem], drawings: &[Range<usize>]) -> Seen {
    let mut around = vec![Around { transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], shows: true }];
    let mut seen = Seen::Nothing;
    for (index, item) in items.iter().enumerate() {
        let Some(now) = around.last().copied() else { return seen };
        if matches!(item, DisplayItem::Pop) {
            around.pop();
            continue;
        }
        if item.is_push() {
            around.push(match item {
                DisplayItem::PushOpacity(opacity) => Around { shows: now.shows && *opacity > 0.0, ..now },
                DisplayItem::PushClip { rect, .. } => {
                    Around { shows: now.shows && now.is_on_page(*rect), ..now }
                }
                DisplayItem::PushTransform(inner) => {
                    Around { transform: joined(now.transform, *inner), ..now }
                }
                _ => now,
            });
            continue;
        }
        if !now.shows {
            continue;
        }
        seen = seen.max(match item {
            DisplayItem::Text { shaped, origin, size, color, .. } => {
                // Spaces cannot be seen.
                let width = shaped.kept.get().copied().unwrap_or(shaped.width);
                let is_there = color.a > 0
                    && !shaped.text.trim().is_empty()
                    && !shaped.runs.is_empty()
                    && now.is_on_page([origin[0], origin[1] - size, width, *size]);
                if is_there { Seen::Content } else { Seen::Nothing }
            }
            DisplayItem::Image { rect, .. }
            | DisplayItem::Drawing { rect, .. }
            | DisplayItem::Surface { rect, .. }
                if now.is_on_page(*rect) =>
            {
                Seen::Content
            }
            DisplayItem::Path { fill, stroke, .. } => {
                let shows = |brush: &Brush| !matches!(brush, Brush::Color(color) if color.a == 0);
                let is_there =
                    !is_flat(now.transform) && (stroke.is_some() || fill.as_ref().is_some_and(shows));
                match drawings.iter().any(|drawing| drawing.contains(&index)) {
                    _ if !is_there => Seen::Nothing,
                    true => Seen::Content,
                    false => Seen::Something,
                }
            }
            DisplayItem::Rect { rect, color, .. } if color.a > 0 && now.is_on_page(*rect) => Seen::Something,
            DisplayItem::Border { rect, .. } | DisplayItem::Gradient { rect, .. }
                if now.is_on_page(*rect) =>
            {
                Seen::Something
            }
            _ => Seen::Nothing,
        });
        if seen == Seen::Content {
            break;
        }
    }
    seen
}

#[derive(Clone, Copy)]
struct Around {
    transform: [f32; 6],
    shows: bool,
}

impl Around {
    /// Whether some of a rectangle is where the user can see it or scroll to.
    fn is_on_page(&self, [x, y, width, height]: [f32; 4]) -> bool {
        let [a, b, c, d, e, f] = self.transform;
        let ends = |x: f32, y: f32| [a * x + c * y + e, b * x + d * y + f];
        let corners = [ends(x, y), ends(x + width, y), ends(x, y + height), ends(x + width, y + height)];
        let most =
            |side: usize| corners.iter().fold(f32::NEG_INFINITY, |most, corner| most.max(corner[side]));
        width > 0.0 && height > 0.0 && !is_flat(self.transform) && most(0) > 0.0 && most(1) > 0.0
    }
}

/// Whether nothing is left of what goes through a transform.
fn is_flat([a, b, c, d, ..]: [f32; 6]) -> bool {
    (a * d - b * c).abs() < 1e-6
}

/// Applies `inner` first.
fn joined(outer: [f32; 6], inner: [f32; 6]) -> [f32; 6] {
    let [a, b, c, d, e, f] = outer;
    let part = |x: f32, y: f32| [a * x + c * y, b * x + d * y];
    let ([p, q], [r, s], [t, u]) =
        (part(inner[0], inner[1]), part(inner[2], inner[3]), part(inner[4], inner[5]));
    [p, q, r, s, t + e, u + f]
}
