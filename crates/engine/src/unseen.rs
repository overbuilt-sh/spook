//! Animations that nobody can see, as what they move is far from the window.
//!
//! They only go on a few times a second, for scripts that look at them. If there
//! is any doubt, something counts as seen.

use crate::geometry::{self, Located};
use crate::laid::{Laid, around};
use crate::view::View;
use spook_animation::Animation;
use spook_css::Position;
use spook_layout::Fragment;
use std::collections::HashMap;
use std::time::Instant;

/// Pages can have thousands of animations, and looking for all takes time too.
const MAX_SEARCHES: usize = 64;

/// `[left, top, right, bottom]`
type Bounds = [f32; 4];

/// What was found out for a layout and how far things had scrolled and turned.
#[derive(Default)]
pub struct Unseen {
    key: [u64; 3],
    known: HashMap<u64, bool>,
}

impl View {
    /// When the animations of this document go on.
    pub fn next_step(&self) -> Option<Instant> {
        self.motion.next_frame(&|animation| self.is_unseen(animation).unwrap_or(false))
    }

    /// `None` if that is not known.
    fn is_unseen(&self, animation: &Animation) -> Option<bool> {
        if !self.pending.try_borrow().ok()?.is_empty() {
            return None;
        }
        let laid = self.laid.try_borrow().ok()?.clone()?;
        let key = [laid.number, self.scrolls.get(), self.turning.try_borrow().ok()?.count];
        let mut unseen = self.unseen.borrow_mut();
        if unseen.key != key {
            *unseen = Unseen { key, known: HashMap::new() };
        }
        if let Some(known) = unseen.known.get(&animation.id) {
            return Some(*known);
        }
        if unseen.known.len() >= MAX_SEARCHES {
            return None;
        }
        let is_unseen = self.is_outside() || self.is_far(&laid, animation).unwrap_or(false);
        unseen.known.insert(animation.id, is_unseen);
        Some(is_unseen)
    }

    /// Whether this document is in another one, somewhere out of sight.
    fn is_outside(&self) -> bool {
        let Some((view, node)) = &self.around else { return false };
        let Some(view) = view.upgrade() else { return true };
        let is_far = || {
            let laid = view.laid.try_borrow().ok()?.clone()?;
            let document = view.document.try_borrow().ok()?;
            let place = laid.place(&document, *node)?;
            let rect = laid.on_window(&place, view.page_scroll());
            let bounds = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
            Some(view.is_beyond(bounds.map(|side| side as f32)))
        };
        is_far().unwrap_or(false) || view.is_outside()
    }

    /// Whether something is further from the window than that is large.
    fn is_beyond(&self, [left, top, right, bottom]: Bounds) -> bool {
        let window = self.current_viewport();
        let (width, height) = (window.width, window.height);
        right < -width || bottom < -height || left > 2.0 * width || top > 2.0 * height
    }

    fn is_far(&self, laid: &Laid, animation: &Animation) -> Option<bool> {
        let (node, part) = animation.target?;
        let document = self.document.try_borrow().ok()?;
        let path = geometry::path(laid.tree.root.as_ref()?, &laid.movers, &around(&document, node), node)?;
        let ((own, ..), outer) = path.split_last()?;
        let is_beyond = |place: &Located, area: Bounds| {
            let [x, y] = laid.movers.on_window(place.2, self.page_scroll());
            let [left, top, right, bottom] = turned(place.1, area);
            self.is_beyond([left + x, top + y, right + x, bottom + y])
        };

        // Nothing gets out of a box that hides what is outside of it.
        let mut position = match part {
            Some(part) => own.style.parts.as_deref()?.get(part)?.position,
            None => own.style.position,
        };
        // The boxes of the page itself hide nothing.
        let inside = if part.is_some() { &path } else { outer };
        for place in inside.iter().skip(2).rev() {
            let fragment = place.0;
            let holds = match position {
                Position::Fixed => fragment.style.contains_fixed(),
                Position::Absolute => fragment.style.contains_absolute(),
                _ => true,
            };
            if !holds {
                continue;
            }
            position = fragment.style.position;
            if let Some(clip) = fragment.clip() {
                let (x, y) = (clip.rect.x - fragment.rect.x, clip.rect.y - fragment.rect.y);
                if is_beyond(place, [x, y, x + clip.rect.width, y + clip.rect.height]) {
                    return Some(true);
                }
            }
        }

        let largest = animation.largest().filter(|_| part.is_none())?;
        // It may go around a point that is far away.
        let is_centered = own.style.transform.as_ref().is_none_or(|transform| {
            let is_only_list = animation.properties().iter().all(|property| {
                !matches!(property, spook_css::Longhand::Rotate | spook_css::Longhand::Scale)
            });
            transform.origin.is_none() && (is_only_list || transform.list.is_empty())
        });
        if !is_centered || !own.children.summary().is_simple {
            return None;
        }
        // Curves can go beyond their end.
        Some(is_beyond(path.last()?, reach(own, 2.0 * largest)))
    }
}

/// Everything around the middle of a box that it reaches in any direction, if
/// it is made so many times as large.
fn reach(fragment: &Fragment, by: f32) -> Bounds {
    let (width, height) = (fragment.rect.width, fragment.rect.height);
    let [left, top, right, bottom] = fragment.children.summary().reach;
    let middle = [width / 2.0, height / 2.0];
    let across = (middle[0] - left.min(0.0)).max(right.max(width) - middle[0]);
    let down = (middle[1] - top.min(0.0)).max(bottom.max(height) - middle[1]);
    let radius = across.hypot(down) * by;
    [middle[0] - radius, middle[1] - radius, middle[0] + radius, middle[1] + radius]
}

fn turned([a, b, c, d, e, f]: [f32; 6], [left, top, right, bottom]: Bounds) -> Bounds {
    let corners = [[left, top], [right, top], [left, bottom], [right, bottom]];
    let corners = corners.map(|[x, y]| [a * x + c * y + e, b * x + d * y + f]);
    let least = |axis: usize| corners.iter().map(|corner| corner[axis]).fold(f32::INFINITY, f32::min);
    let most = |axis: usize| corners.iter().map(|corner| corner[axis]).fold(f32::NEG_INFINITY, f32::max);
    [least(0), least(1), most(0), most(1)]
}

#[cfg(test)]
mod tests {
    use crate::Page;
    use std::time::Instant;

    /// Whether a page needs all frames for an animation of `#t`.
    fn is_seen(html: &str) -> bool {
        let mut page = Page::new(100.0, 100.0);
        let rules = "<!doctype html><style>
            * { margin: 0 } #t, #t::before { width: 10px; height: 10px }
            .clip { overflow: hidden; height: 20px } .far { height: 900px }
            .turn { animation: turn 1s infinite } @keyframes turn { to { transform: rotate(360deg) } }
            .fade { animation: fade 1s infinite } @keyframes fade { to { opacity: 0 } }
            .move { animation: move 1s infinite } @keyframes move { to { transform: translateY(-900px) } }
            .shine::before { content: ''; display: block; animation: move 1s infinite }
            </style>";
        page.load_html(&format!("{rules}{html}"), None);
        page.wait();
        for _ in 0..3 {
            page.scene(1.0);
            page.poll();
        }
        page.scene(1.0);
        let next = page.next_step().expect("something moves");
        next.saturating_duration_since(Instant::now()).as_millis() < 100
    }

    #[test]
    fn what_nobody_sees_rests() {
        for (html, expected) in [
            ("<div id=t class=turn></div>", true),
            ("<div class=far></div><div id=t class=turn></div>", false),
            ("<div class=far></div><div id=t class=fade></div>", false),
            // This one comes into view by itself.
            ("<div class=far></div><div id=t class=move></div>", true),
            ("<div class=far></div><div class=clip><div id=t class=move></div></div>", false),
            ("<div class=far></div><div id=t class='clip shine'></div>", false),
            ("<div class=far></div><div id=t class=shine></div>", true),
            // It is not in the box that hides things.
            (
                "<div class=far></div><div class=clip><div id=t class=move style='position: absolute'></div></div>",
                true,
            ),
            ("<div class=far></div><div id=t class=turn style='transform-origin: 0 -900px'></div>", true),
            (
                "<div class=far></div><div id=t class=turn></div><div class=fade style='position: fixed; top: 0'>x</div>",
                true,
            ),
        ] {
            assert_eq!(is_seen(html), expected, "{html}");
        }
    }
}
