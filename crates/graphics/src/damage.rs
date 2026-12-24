//! What has to be drawn again if a page only scrolled since the last frame.
//!
//! Most of the last frame moves by whole pixels then. The rest is what came
//! into view, and what does not move along with the page.

use crate::canvas::{Bounds, base_transform, contains, intersect, is_empty, shifted, union};
use crate::{DisplayItem, Moment, Scene, filter};
use std::sync::Arc;
use tiny_skia::Transform;

/// How high a band is that one thread draws, in pixels.
const BAND: u32 = 128;
/// More parts than this are drawn as one.
const MAX_PARTS: usize = 8;
/// If more of the picture than this changes, all of it is drawn.
const MOST: f32 = 0.7;

const NOTHING: Bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
const EVERYTHING: Bounds = [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY];

pub struct Damage {
    /// How far the old picture moves, in pixels.
    pub by: [i32; 2],
    /// What to draw afterwards, as `[left, top, width, height]`.
    pub parts: Vec<[u32; 4]>,
}

/// Cuts parts into bands that can be drawn at the same time. Those with
/// something in them that filters what is behind it stay whole.
pub fn bands(parts: &[[u32; 4]], backdrops: &[Bounds]) -> Vec<[u32; 4]> {
    let mut bands = Vec::new();
    for &[left, top, width, height] in parts {
        let end = top + height;
        let mut start = top;
        while start < end {
            let mut next = if end - start < BAND * 3 / 2 { end } else { start + BAND };
            // A cut must not go through any of them.
            while let Some(backdrop) = backdrops.iter().find(|[from_x, from_y, to_x, to_y]| {
                let is_beside = *to_x <= left as f32 || *from_x >= (left + width) as f32;
                !is_beside && *from_y < next as f32 && next < end && *to_y > next as f32
            }) {
                next = (backdrop[3].ceil() as u32).clamp(next + 1, end);
            }
            bands.push([left, start, width, next - start]);
            start = next;
        }
    }
    bands
}

/// Where a scene filters what is behind something.
pub fn backdrops(scene: &Scene, scale: f32) -> Vec<Bounds> {
    let (mut parts, mut backdrops) = (Vec::new(), Vec::new());
    if !scene.list.items.iter().any(|item| matches!(item, DisplayItem::Backdrop { .. })) {
        return backdrops;
    }
    let mut walk =
        Walk { scenes: [scene; 2], scale, by: [0.0; 2], parts: &mut parts, backdrops: &mut backdrops };
    // Nothing changed, so nothing keeps this from getting to the end.
    let _ = walk.items(&scene.list.items, [base_transform(scale, scene.scroll); 2]);
    backdrops
}

/// Where a group is, in the old picture and the new one.
#[derive(Clone, Copy)]
struct Inside {
    transforms: [Transform; 2],
    /// What the clips leave.
    limits: [Bounds; 2],
    /// Whether it moves just like the page.
    follows: bool,
    /// How much further filters around it carry a change.
    reach: f32,
}

/// Returns `None` if everything has to be drawn.
pub fn between(old: &Scene, new: &Scene, scale: f32, [width, height]: [u32; 2]) -> Option<Damage> {
    if !Arc::ptr_eq(&old.list, &new.list) || old.background != new.background {
        return None;
    }
    let (before, after) = (base_transform(scale, old.scroll), base_transform(scale, new.scroll));
    let by = [after.tx - before.tx, after.ty - before.ty];
    let whole = [0.0, 0.0, width as f32, height as f32];
    if by[0].abs() >= whole[2] || by[1].abs() >= whole[3] {
        return None;
    }
    let mut parts = vec![
        [0.0, 0.0, by[0], whole[3]],
        [whole[2] + by[0], 0.0, whole[2], whole[3]],
        [0.0, 0.0, whole[2], by[1]],
        [0.0, whole[3] + by[1], whole[2], whole[3]],
    ];
    let mut backdrops = Vec::new();
    let mut walk = Walk { scenes: [old, new], scale, by, parts: &mut parts, backdrops: &mut backdrops };
    walk.items(&new.list.items, [before, after])?;
    // These stay in place, so they are always wrong if the page moved.
    let fixed = base_transform(scale, [0.0; 2]);
    for (scene, by) in [(old, by), (new, [0.0; 2])] {
        for item in &scene.over.items {
            // These never make anything larger.
            let shrinks =
                matches!(item, DisplayItem::PushClip { .. } | DisplayItem::PushOpacity(_) | DisplayItem::Pop);
            if !shrinks {
                parts.push(moved(drawn(item, fixed)?, by));
            }
        }
    }
    let parts = merged(parts, &backdrops, whole);
    let area: f32 = parts.iter().map(area).sum();
    let parts = parts.iter().map(|[left, top, right, bottom]| {
        [*left as u32, *top as u32, (right - left) as u32, (bottom - top) as u32]
    });
    (area <= MOST * whole[2] * whole[3])
        .then(|| Damage { by: by.map(|along| along as i32), parts: parts.collect() })
}

fn area([left, top, right, bottom]: &Bounds) -> f32 {
    (right - left) * (bottom - top)
}

fn moved(bounds: Bounds, [x, y]: [f32; 2]) -> Bounds {
    [bounds[0] + x, bounds[1] + y, bounds[2] + x, bounds[3] + y]
}

/// Makes whole pixels of all parts that show, and joins those that are cheaper
/// to draw at once. Others may overlap, as each is drawn on its own.
fn merged(parts: Vec<Bounds>, backdrops: &[Bounds], whole: Bounds) -> Vec<Bounds> {
    let round = |[left, top, right, bottom]: Bounds| {
        intersect([left.floor(), top.floor(), right.ceil(), bottom.ceil()], whole)
    };
    let mut waiting: Vec<Bounds> = parts.into_iter().map(round).filter(|part| !is_empty(*part)).collect();
    let backdrops: Vec<Bounds> = backdrops.iter().copied().map(round).collect();
    let mut done: Vec<Bounds> = Vec::new();
    while let Some(mut part) = waiting.pop() {
        if let Some(index) = done.iter().position(|other| {
            let both = union(part, *other);
            area(&both) <= area(&part) + area(other)
        }) {
            waiting.push(union(part, done.swap_remove(index)));
            continue;
        }
        // Filters for what is behind something need all of that.
        let is_cut =
            |backdrop: &&Bounds| !is_empty(intersect(part, **backdrop)) && !contains(part, **backdrop);
        if let Some(backdrop) = backdrops.iter().find(is_cut) {
            part = union(part, *backdrop);
            waiting.push(part);
            continue;
        }
        done.push(part);
    }
    if done.len() > MAX_PARTS { vec![done.into_iter().fold(NOTHING, union)] } else { done }
}

struct Walk<'a> {
    scenes: [&'a Scene; 2],
    scale: f32,
    by: [f32; 2],
    parts: &'a mut Vec<Bounds>,
    backdrops: &'a mut Vec<Bounds>,
}

impl Walk<'_> {
    fn follows(&self, [old, new]: [Transform; 2]) -> bool {
        let old = old.post_translate(self.by[0], self.by[1]);
        let turns = |t: Transform| [t.sx, t.kx, t.ky, t.sy];
        // Large numbers are not exact.
        let is_near = (old.tx - new.tx).abs().max((old.ty - new.ty).abs()) < 0.02;
        turns(old) == turns(new) && is_near
    }

    fn items(&mut self, items: &[DisplayItem], transforms: [Transform; 2]) -> Option<()> {
        let limits = [EVERYTHING; 2];
        let mut stack = vec![Inside { transforms, limits, follows: true, reach: 0.0 }];
        // What changes in the outermost group that does not follow, and how
        // deep that is.
        let (mut changed, mut depth) = (NOTHING, None);
        for item in items {
            let inside = *stack.last()?;
            let Inside { transforms, limits, follows, reach } = inside;
            let next = match item {
                DisplayItem::Pop => {
                    stack.pop();
                    if depth == Some(stack.len()) {
                        self.parts.push(changed);
                        (changed, depth) = (NOTHING, None);
                    }
                    continue;
                }
                DisplayItem::PushFixed => {
                    let fixed = base_transform(self.scale, [0.0; 2]);
                    Inside { transforms: [fixed; 2], ..inside }
                }
                DisplayItem::PushShift(shift) | DisplayItem::PushUnshift(shift) => {
                    let undo = matches!(item, DisplayItem::PushUnshift(_));
                    let [old, new] = self.scenes.map(|scene| scene.moment.shift(shift));
                    let transforms = [shifted(transforms[0], old, undo), shifted(transforms[1], new, undo)];
                    Inside { transforms, ..inside }
                }
                DisplayItem::PushTransform([a, b, c, d, e, f]) => {
                    let own = Transform::from_row(*a, *b, *c, *d, *e, *f);
                    Inside { transforms: transforms.map(|transform| transform.pre_concat(own)), ..inside }
                }
                DisplayItem::PushClip { rect, .. } => {
                    let clip = |index: usize| {
                        // Edges may be moved to whole pixels.
                        let [left, top, right, bottom] = bounds_of(transforms[index], *rect);
                        intersect(limits[index], [left - 1.0, top - 1.0, right + 1.0, bottom + 1.0])
                    };
                    Inside { limits: [clip(0), clip(1)], ..inside }
                }
                DisplayItem::PushFilters(filters) => {
                    let scale = transforms[1].sx.hypot(transforms[1].ky);
                    Inside { reach: reach + filter::reach(filters, scale), ..inside }
                }
                DisplayItem::PushEffects(effects) => {
                    // These can carry anything anywhere within their bounds.
                    if !follows {
                        changed =
                            self.add(changed, inside, transforms.map(|t| bounds_of(t, effects.bounds())));
                    }
                    Inside { reach: f32::INFINITY, ..inside }
                }
                item if item.is_push() => inside,
                DisplayItem::Backdrop { rect, .. } => {
                    self.backdrops.push(bounds_of(transforms[1], *rect));
                    if !follows {
                        changed = self.add(changed, inside, transforms.map(|t| bounds_of(t, *rect)));
                    }
                    continue;
                }
                item => {
                    if !follows {
                        let bounds = [drawn(item, transforms[0])?, drawn(item, transforms[1])?];
                        changed = self.add(changed, inside, bounds);
                    } else if let DisplayItem::Surface { surface, .. } = item {
                        let pixels =
                            |moment: &Moment| moment.pixels(surface).map(|pixels| Arc::as_ptr(&pixels));
                        if pixels(&self.scenes[0].moment) != pixels(&self.scenes[1].moment) {
                            if reach.is_infinite() {
                                return None;
                            }
                            let bounds = [drawn(item, transforms[0])?, drawn(item, transforms[1])?];
                            let part = self.add(NOTHING, inside, bounds);
                            self.parts.push(part);
                        }
                    }
                    continue;
                }
            };
            let next = Inside { follows: follows && self.follows(next.transforms), ..next };
            if follows && !next.follows {
                // How filters with several steps spread a change is not known.
                if next.reach.is_infinite() {
                    return None;
                }
                depth = Some(stack.len());
            }
            stack.push(next);
        }
        // Lists that are not balanced draw until their end.
        self.parts.push(changed);
        Some(())
    }

    fn add(&self, all: Bounds, inside: Inside, [old, new]: [Bounds; 2]) -> Bounds {
        let reach = if inside.reach.is_finite() { inside.reach } else { 0.0 };
        let shown = |bounds: Bounds, limit: Bounds| {
            let [left, top, right, bottom] = intersect(bounds, limit);
            if is_empty([left, top, right, bottom]) {
                return NOTHING;
            }
            [left - reach, top - reach, right + reach, bottom + reach]
        };
        let old = moved(shown(old, inside.limits[0]), self.by);
        union(union(all, old), shown(new, inside.limits[1]))
    }
}

fn bounds_of(t: Transform, [x, y, width, height]: [f32; 4]) -> Bounds {
    let corners = [(x, y), (x + width, y), (x, y + height), (x + width, y + height)];
    corners.into_iter().fold(NOTHING, |bounds, (x, y)| {
        let (x, y) = (t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty);
        union(bounds, [x, y, x, y])
    })
}

/// Everything that a single item can draw to. `None` if that is not known.
fn drawn(item: &DisplayItem, transform: Transform) -> Option<Bounds> {
    let (rect, margin) = match item {
        DisplayItem::Rect { rect, .. }
        | DisplayItem::Border { rect, .. }
        | DisplayItem::Image { rect, .. }
        | DisplayItem::Surface { rect, .. }
        | DisplayItem::Gradient { rect, .. }
        | DisplayItem::Drawing { rect, .. } => (*rect, 0.0),
        DisplayItem::Shadow { edge, inset: true, .. } => (edge.0, 0.0),
        DisplayItem::Shadow { shape, blur, .. } => (shape.0, 1.5 * blur),
        DisplayItem::Line { rect, .. } => (*rect, 4.0 * rect[3]),
        DisplayItem::Text { shaped, origin: [x, y], size, blur, .. } => {
            ([*x, *y, shaped.width, 0.0], crate::display_list::text_reach(*size, blur.unwrap_or(0.0)))
        }
        DisplayItem::Path { path, transform: own, stroke, .. } => {
            let mut bounds = NOTHING;
            for command in path.iter() {
                for [x, y] in command.points() {
                    bounds = union(bounds, [x, y, x, y]);
                }
            }
            if is_nothing(bounds) {
                return Some(NOTHING);
            }
            // Corners of lines reach further than half of their width.
            let line =
                stroke.as_ref().map_or(0.0, |stroke| stroke.shape.width * stroke.shape.miter_limit.max(1.5));
            let [left, top, right, bottom] = bounds;
            let rect = [left - line, top - line, right - left + 2.0 * line, bottom - top + 2.0 * line];
            let [a, b, c, d, e, f] = *own;
            let [left, top, right, bottom] =
                bounds_of(transform.pre_concat(Transform::from_row(a, b, c, d, e, f)), rect);
            return Some([left - 1.0, top - 1.0, right + 1.0, bottom + 1.0]);
        }
        DisplayItem::Embedded(..) => return Some(NOTHING),
        _ => return None,
    };
    let [x, y, width, height] = rect;
    let rect = [x - margin, y - margin, width + 2.0 * margin, height + 2.0 * margin];
    // Edges may be moved to whole pixels, and thin lines be made thicker.
    let [left, top, right, bottom] = bounds_of(transform, rect);
    Some([left - 1.0, top - 1.0, right + 1.0, bottom + 1.0])
}

fn is_nothing(bounds: Bounds) -> bool {
    bounds[0] > bounds[2]
}

/// Moves a picture within its own memory. What comes from outside is left as
/// it was.
pub fn scroll(pixels: &mut [u8], [width, height]: [u32; 2], [x, y]: [i32; 2]) {
    if [x, y] == [0, 0] {
        return;
    }
    let [width, height] = [width as usize, height as usize];
    let (across, down) = (x.unsigned_abs() as usize, y.unsigned_abs() as usize);
    if across >= width || down >= height {
        return;
    }
    let row = width * 4;
    if across == 0 {
        let kept = (height - down) * row;
        let (from, to) = if y > 0 { (0, down * row) } else { (down * row, 0) };
        return pixels.copy_within(from..from + kept, to);
    }
    let kept = (width - across) * 4;
    let (from, to) = if x > 0 { (0, across * 4) } else { (across * 4, 0) };
    for index in 0..height - down {
        // Rows are read before they are written.
        let (source, target) =
            if y > 0 { (height - down - 1 - index, height - 1 - index) } else { (index + down, index) };
        let start = source * row + from;
        pixels.copy_within(start..start + kept, target * row + to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_move_in_place() {
        let size = [5, 4];
        let picture: Vec<u8> = (0..20u8).flat_map(|pixel| [pixel; 4]).collect();
        for by in [[0, 0], [0, 2], [0, -1], [3, 0], [-2, 0], [1, 1], [-1, 2], [2, -3], [-4, -3]] {
            let mut moved = picture.clone();
            scroll(&mut moved, size, by);
            for (y, x) in (0..4).flat_map(|y| (0..5).map(move |x| (y, x))) {
                let (from_x, from_y) = (x - by[0], y - by[1]);
                if (0..5).contains(&from_x) && (0..4).contains(&from_y) {
                    let pixel = moved[(y * 5 + x) as usize * 4];
                    assert_eq!(i32::from(pixel), from_y * 5 + from_x, "{x} {y} moved by {by:?}");
                }
            }
        }
    }

    #[test]
    fn bands_do_not_cut_backdrops() {
        let backdrop = [0.0, 100.0, 50.0, 300.5];
        let cut = bands(&[[0, 0, 100, 600], [200, 0, 10, 150]], &[backdrop]);
        assert_eq!(cut, [[0, 0, 100, 301], [0, 301, 100, 128], [0, 429, 100, 171], [200, 0, 10, 150]]);
    }

    #[test]
    fn parts_that_overlap_are_joined() {
        let whole = [0.0, 0.0, 100.0, 100.0];
        let parts = vec![[0.0, 0.0, 20.0, 10.0], [0.0, 5.0, 20.5, 20.0], [50.0, 90.0, 60.0, 130.0], NOTHING];
        let mut joined = merged(parts.clone(), &[], whole);
        joined.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(joined, [[0.0, 0.0, 21.0, 20.0], [50.0, 90.0, 60.0, 100.0]]);
        // What is behind a filter is drawn as a whole.
        let joined = merged(parts, &[[18.0, 18.0, 40.0, 30.0], [70.0, 0.0, 80.0, 10.0]], whole);
        assert!(joined.contains(&[0.0, 0.0, 40.0, 30.0]) && joined.len() == 2);
        // A side bar and what came into view only touch.
        let parts = vec![[0.0, 0.0, 20.0, 100.0], [0.0, 90.0, 100.0, 100.0]];
        assert_eq!(merged(parts, &[], whole).len(), 2);
    }
}
