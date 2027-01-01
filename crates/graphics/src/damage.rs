//! What has to be drawn again since the last frame.
//!
//! If a page scrolled, most of the last frame moves by whole pixels. The rest is
//! what came into view, what does not move along with the page, and what changed.
//! Solid parts that stay where they are, such as a header, are left there.

use crate::canvas::{Bounds, aligned, base_transform, contains, intersect, is_empty, shifted, union};
use crate::contents::{Contents, Thing, matching};
use crate::{DisplayItem, Radii, Scene, filter};
use spook_css::hash::FastMap;
use spook_text::Glyphs;
use std::sync::Arc;
use tiny_skia::Transform;

/// How high a band is that one thread draws, in pixels.
const BAND: u32 = 128;
/// If there are more parts than this, some are drawn as one.
const MAX_PARTS: usize = 8;
/// How often parts are cut where a filter needs all of what is behind it. After
/// that they grow instead, as filters that overlap would never be done.
const MAX_SPLITS: usize = 16;
/// If more of the picture than this changes, all of it is drawn.
const MOST: f32 = 0.9;

/// Smaller parts that stay are drawn again, as looking for them takes time too.
const LEAST_STILL: f32 = 10_000.0;
/// How many of them there can be, and in how many pieces each.
const MAX_STILL: usize = 8;
const MAX_PIECES: usize = 16;

const NOTHING: Bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
const EVERYTHING: Bounds = [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY];

pub struct Damage {
    /// How far the old picture moves, in pixels.
    pub by: [i32; 2],
    /// What stays where it is meanwhile, as `[left, top, width, height]`.
    pub still: Vec<[u32; 4]>,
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
    if !scene.list.contents().has_backdrops {
        return Vec::new();
    }
    Placed::new(scene, scale).backdrops().collect()
}

/// Where a group is.
#[derive(Clone, Copy)]
struct Place {
    transform: Transform,
    /// What the clips leave.
    limit: Bounds,
    /// How much further filters around it carry a change.
    reach: f32,
    /// Filters of several steps can carry one anywhere within this.
    carried: Option<Bounds>,
}

/// A scene with the places of all groups.
struct Placed<'a> {
    scene: &'a Scene,
    contents: &'a Contents,
    places: Vec<Place>,
    scale: f32,
}

impl<'a> Placed<'a> {
    fn new(scene: &'a Scene, scale: f32) -> Self {
        let contents = scene.list.contents();
        let mut places: Vec<Place> = Vec::with_capacity(contents.groups.len());
        for group in &contents.groups {
            let Some(item) = group.item else {
                let transform = base_transform(scale, scene.scroll);
                places.push(Place { transform, limit: EVERYTHING, reach: 0.0, carried: None });
                continue;
            };
            let around = places[group.parent as usize];
            let Place { transform, limit, reach, carried } = around;
            places.push(match &*scene.moment.item(&scene.list.items[item as usize]) {
                DisplayItem::PushFixed => Place { transform: base_transform(scale, [0.0; 2]), ..around },
                item @ (DisplayItem::PushShift(shift) | DisplayItem::PushUnshift(shift)) => {
                    let undo = matches!(item, DisplayItem::PushUnshift(_));
                    let transform = shifted(transform, scene.moment.shift(shift), undo);
                    Place { transform, ..around }
                }
                DisplayItem::PushTransform([a, b, c, d, e, f]) => {
                    let own = Transform::from_row(*a, *b, *c, *d, *e, *f);
                    Place { transform: transform.pre_concat(own), ..around }
                }
                DisplayItem::PushClip { rect, .. } => {
                    // Edges may be moved to whole pixels.
                    let clip = grown(bounds_of(transform, *rect), 1.0);
                    Place { limit: intersect(limit, clip), ..around }
                }
                DisplayItem::PushFilters(filters) => {
                    let scale = transform.sx.hypot(transform.ky);
                    Place { reach: reach + filter::reach(filters, scale), ..around }
                }
                DisplayItem::PushEffects(effects) => {
                    let all = grown(bounds_of(transform, effects.bounds()), 1.0);
                    let all = shown(all, limit, reach);
                    Place { carried: carried.or(Some(all)), ..around }
                }
                _ => around,
            });
        }
        Self { scene, contents, places, scale }
    }

    fn item(&self, thing: &Thing) -> &'a DisplayItem {
        &self.scene.list.items[thing.item as usize]
    }

    fn place(&self, thing: &Thing) -> &Place {
        &self.places[thing.group as usize]
    }

    /// The pixels that something gives a single color, whatever is below it.
    fn solid(&self, thing: &Thing) -> Bounds {
        let DisplayItem::Rect { rect, radii, color } = self.item(thing) else { return NOTHING };
        let place = self.place(thing);
        if color.a != 255 || *radii != Radii::default() || !is_upright(place.transform) {
            return NOTHING;
        }
        let mut group = &self.contents.groups[thing.group as usize];
        while let Some(item) = group.item {
            let is_plain = match &self.scene.list.items[item as usize] {
                DisplayItem::PushClip { radii, .. } => *radii == Radii::default(),
                DisplayItem::PushFixed
                | DisplayItem::PushShift(_)
                | DisplayItem::PushUnshift(_)
                | DisplayItem::PushTransform(_) => true,
                _ => false,
            };
            if !is_plain {
                return NOTHING;
            }
            group = &self.contents.groups[group.parent as usize];
        }
        // Clips are given one pixel larger.
        let [left, top, right, bottom] = grown(place.limit, -1.0);
        intersect(aligned(place.transform, *rect), [left.ceil(), top.ceil(), right.floor(), bottom.floor()])
    }

    /// Everything that a change of something may have an effect on. `None` if
    /// that is not known.
    fn effect(&self, thing: &Thing) -> Option<Bounds> {
        let place = self.place(thing);
        if let Some(carried) = place.carried {
            return Some(carried);
        }
        Some(shown(drawn(self.item(thing), place.transform)?, place.limit, place.reach))
    }

    /// The same as [`Self::effect`], in parts, as there is nothing in the middle of
    /// a border.
    fn effects(&self, thing: &Thing) -> Option<Vec<Bounds>> {
        let all = self.effect(thing)?;
        let place = self.place(thing);
        let DisplayItem::Border { rect, radii, widths: [top, right, bottom, left], .. } = self.item(thing)
        else {
            return Some(vec![all]);
        };
        if place.carried.is_some() || !is_upright(place.transform) || radii.shapes.iter().any(|k| *k < 1.0) {
            return Some(vec![all]);
        }
        // Between its corners, a side is as wide as it says.
        let [first, second, third, fourth] = radii.lengths.map(|[_, y]| y);
        let (top, bottom) = (top.max(first).max(second), bottom.max(third).max(fourth));
        let [x, y, width, height] = *rect;
        let inside = [x + left, y + top, width - left - right, height - top - bottom];
        if inside[2] <= 0.0 || inside[3] <= 0.0 {
            return Some(vec![all]);
        }
        // Lines may be a pixel wider, and edges move by a part of one.
        let hole = grown(bounds_of(place.transform, inside), -2.0 - place.reach);
        Some(if is_empty(hole) { vec![all] } else { without(all, hole).collect() })
    }

    fn backdrops(&self) -> impl Iterator<Item = Bounds> {
        let things = if self.contents.has_backdrops { &self.contents.things[..] } else { &[] };
        things.iter().filter_map(|thing| match self.item(thing) {
            DisplayItem::Backdrop { rect, .. } => Some(bounds_of(self.place(thing).transform, *rect)),
            _ => None,
        })
    }
}

/// How a group compares with one of the last picture.
#[derive(Clone, Copy)]
struct Pair {
    /// Whether it moved just like the page.
    follows: bool,
    /// Whether what clips leave did as well.
    same_limit: bool,
    /// Whether it did so apart from parts of pixels. Most things are drawn at
    /// whole ones, and look the same then.
    nearly: bool,
    /// Whether there are only groups around it that let a single color stay one.
    plain: bool,
}

/// Which things of the old and the new picture are the same.
enum Partners {
    /// All at the same place.
    Same,
    Of([Vec<Option<usize>>; 2]),
}

impl Partners {
    fn new(matches: &[(usize, usize)], counts: [usize; 2]) -> Self {
        let mut all = counts.map(|count| vec![None; count]);
        for (old, new) in matches {
            (all[0][*old], all[1][*new]) = (Some(*new), Some(*old));
        }
        Self::Of(all)
    }

    /// What a thing of the old (0) or the new (1) picture is in the other.
    fn find(&self, side: usize, index: usize) -> Option<usize> {
        match self {
            Self::Same => Some(index),
            Self::Of(all) => all[side][index],
        }
    }
}

struct Comparison<'a> {
    glyphs: &'a Glyphs,
    /// The picture, in device pixels.
    whole: Bounds,
    old: Placed<'a>,
    new: Placed<'a>,
    by: [f32; 2],
    pairs: FastMap<[u32; 2], Pair>,
    /// Which new group an old one became, and the other way around.
    partners: [FastMap<u32, u32>; 2],
}

impl<'a> Comparison<'a> {
    fn new(glyphs: &'a Glyphs, whole: Bounds, [old, new]: [Placed<'a>; 2], by: [f32; 2]) -> Self {
        Self { glyphs, whole, old, new, by, pairs: FastMap::default(), partners: Default::default() }
    }

    /// Parts that look as before at the same place, though the page moved. This
    /// is for a comparison without a move. `solid` are things of a single color in
    /// both pictures: such a part stays if whatever is above it does as well.
    fn still(&mut self, solid: &[(usize, usize)], partners: &Partners) -> Option<Vec<Bounds>> {
        let things = [&self.old.contents.things, &self.new.contents.things];
        let mut found = Vec::new();
        for (old, new) in solid {
            let (one, other) = (&things[0][*old], &things[1][*new]);
            let part = intersect(self.new.solid(other), self.whole);
            if area(&part) >= LEAST_STILL && !is_empty(part) && self.is_same(one, other)? {
                found.push(([*old, *new], part));
            }
        }
        found.sort_by(|(_, a), (_, b)| area(b).total_cmp(&area(a)));
        found.truncate(MAX_STILL);
        let mut parts: Vec<([usize; 2], Vec<Bounds>)> =
            found.into_iter().map(|(from, part)| (from, vec![part])).collect();
        // What else is above them.
        for side in [0, 1] {
            let first = parts.iter().map(|(from, _)| from[side]).min()?;
            for (index, thing) in things[side].iter().enumerate().skip(first + 1) {
                let placed = if side == 0 { &self.old } else { &self.new };
                let effect = outwards(placed.effect(thing)?);
                let is_above = |(from, pieces): &([usize; 2], Vec<Bounds>)| {
                    from[side] < index && pieces.iter().any(|piece| !is_empty(intersect(*piece, effect)))
                };
                if !parts.iter().any(is_above) {
                    continue;
                }
                // Filters look at more than what is right below them.
                let is_simple = placed.place(thing).carried.is_none()
                    && !matches!(placed.item(thing), DisplayItem::Backdrop { .. });
                let is_still = is_simple
                    && match partners.find(side, index) {
                        Some(other) if side == 0 => self.is_same(thing, &things[1][other])?,
                        Some(other) => self.is_same(&things[0][other], thing)?,
                        None => false,
                    };
                if !is_still {
                    let below = parts.iter_mut().filter(|part| is_above(part));
                    below.for_each(|(_, pieces)| cut(pieces, effect));
                }
            }
        }
        // Bars that show how far the page is are above everything.
        let fixed = |placed: &Placed| base_transform(placed.scale, [0.0; 2]);
        for placed in [&self.old, &self.new] {
            for item in placed.scene.over.items.iter().filter(|item| !shrinks(item)) {
                let bar = outwards(drawn(item, fixed(placed))?);
                parts.iter_mut().for_each(|(_, pieces)| cut(pieces, bar));
            }
        }
        let mut still: Vec<Bounds> = Vec::new();
        for (_, mut pieces) in parts {
            still.iter().for_each(|other| cut(&mut pieces, *other));
            still.extend(pieces.into_iter().filter(|piece| area(piece) >= LEAST_STILL));
        }
        Some(still)
    }

    fn pair(&mut self, groups: [u32; 2]) -> Pair {
        if let Some(pair) = self.pairs.get(&groups) {
            return *pair;
        }
        let [old, new] = groups.map(|group| group as usize);
        let (one, other) = (self.old.contents.groups[old], self.new.contents.groups[new]);
        let (before, now) = (self.old.scene, self.new.scene);
        let items = [
            one.item.map(|item| before.moment.item(&before.list.items[item as usize])),
            other.item.map(|item| now.moment.item(&now.list.items[item as usize])),
        ];
        let items = [items[0].as_deref(), items[1].as_deref()];
        let around = items[1].is_some().then(|| self.pair([one.parent, other.parent]));
        let mut follows = true;
        let (old, new) = (self.old.places[old], self.new.places[new]);
        let is_moved = is_moved(old.transform, new.transform, self.by);
        // Others look the same if they have the same key.
        follows &= match items {
            [Some(DisplayItem::PushOpacity(old)), Some(DisplayItem::PushOpacity(new))] => old == new,
            [Some(DisplayItem::PushFilters(old)), Some(DisplayItem::PushFilters(new))] => old == new,
            [Some(old), Some(new)] => std::mem::discriminant(old) == std::mem::discriminant(new),
            _ => true,
        };
        match items {
            // Only the bounds of these are compared, which is not enough if
            // they are turned.
            [Some(DisplayItem::PushClip { rect: old, .. }), Some(DisplayItem::PushClip { rect, .. })] => {
                follows &= old == rect || (new.transform.kx, new.transform.ky) == (0.0, 0.0);
            }
            // What is in two such groups looks different from what is in one.
            [_, Some(item)] if is_picture(item) => {
                let [forth, back] = &mut self.partners;
                follows &= *forth.entry(groups[0]).or_insert(groups[1]) == groups[1];
                follows &= *back.entry(groups[1]).or_insert(groups[0]) == groups[0];
            }
            _ => {}
        }
        let limit = moved(old.limit, self.by);
        let is_near = |(old, new): (&f32, &f32)| old == new || (old - new).abs() < 0.02;
        let plain = follows
            && around.is_none_or(|around| around.plain)
            && [old, new].iter().all(|place| is_upright(place.transform))
            && match items[1] {
                Some(DisplayItem::PushClip { radii, .. }) => *radii == Radii::default(),
                Some(DisplayItem::PushOpacity(_)) => true,
                Some(DisplayItem::PushClipPath { .. }) => false,
                Some(item) => !is_picture(item),
                None => true,
            };
        let nearly = follows
            && around.is_none_or(|around| around.nearly)
            && [old, new].iter().all(|place| is_upright(place.transform))
            && turns(old.transform) == turns(new.transform)
            && match items {
                [
                    Some(DisplayItem::PushClip { rect: one, .. }),
                    Some(DisplayItem::PushClip { rect: other, .. }),
                ] => moved(aligned(old.transform, *one), self.by) == aligned(new.transform, *other),
                [_, Some(DisplayItem::PushOpacity(_))] => true,
                [_, Some(DisplayItem::PushClipPath { .. })] => is_moved,
                [_, Some(item)] => !is_picture(item),
                _ => true,
            };
        follows &= is_moved && around.is_none_or(|around| around.follows);
        let pair = Pair { follows, same_limit: limit.iter().zip(&new.limit).all(is_near), nearly, plain };
        self.pairs.insert(groups, pair);
        pair
    }

    /// Whether something looks as before, apart from where the page is.
    fn is_same(&mut self, old: &Thing, new: &Thing) -> Option<bool> {
        let pair = self.pair([old.group, new.group]);
        if !pair.follows {
            let is_alike = pair.nearly && self.is_alike(old, new);
            return Some(is_alike || pair.plain && self.is_everywhere(old, new));
        }
        if let DisplayItem::Surface { surface, .. } = self.new.item(new) {
            let pixels = |placed: &Placed| placed.scene.moment.pixels(surface).map(|it| Arc::as_ptr(&it));
            if pixels(&self.old) != pixels(&self.new) {
                return Some(false);
            }
        }
        if let DisplayItem::Film { screen, .. } = self.new.item(new) {
            let picture = |placed: &Placed| placed.scene.moment.picture(screen).map(|it| Arc::as_ptr(&it));
            if picture(&self.old) != picture(&self.new) {
                return Some(false);
            }
        }
        if pair.same_limit {
            return Some(true);
        }
        let place = self.new.place(new);
        if place.carried.is_some() {
            return Some(false);
        }
        // Nothing is cut off, neither then nor now.
        let all = grown(drawn(self.new.item(new), place.transform)?, place.reach + 2.0);
        let limits = [moved(self.old.place(old).limit, self.by), place.limit];
        Some(is_empty(all) || limits.into_iter().all(|limit| contains(limit, all)))
    }

    /// Whether something gives the whole picture a color, as what is behind a
    /// dialog often gets. Then it does not matter that it stays while the page
    /// scrolls.
    fn is_everywhere(&self, old: &Thing, new: &Thing) -> bool {
        [(&self.old, old), (&self.new, new)].into_iter().all(|(placed, thing)| {
            let DisplayItem::Rect { rect, radii, .. } = placed.item(thing) else { return false };
            let place = placed.place(thing);
            // Clips are given one pixel larger.
            let shown = intersect(aligned(place.transform, *rect), grown(place.limit, -1.0));
            *radii == Radii::default() && contains(shown, self.whole)
        })
    }

    /// Whether something fills the same pixels, though it moved by a part of one.
    fn is_alike(&self, old: &Thing, new: &Thing) -> bool {
        let transforms = [self.old.place(old).transform, self.new.place(new).transform];
        let fills = |one: [f32; 4], other: [f32; 4]| {
            moved(aligned(transforms[0], one), self.by) == aligned(transforms[1], other)
        };
        match (self.old.item(old), self.new.item(new)) {
            (DisplayItem::Rect { rect: one, .. }, DisplayItem::Rect { rect: other, .. })
            | (DisplayItem::Border { rect: one, .. }, DisplayItem::Border { rect: other, .. }) => {
                fills(*one, *other)
            }
            (
                DisplayItem::Shadow { shape: (one, _), edge: (one_edge, _), .. },
                DisplayItem::Shadow { shape: (other, _), edge: (other_edge, _), .. },
            ) => fills(*one, *other) && fills(*one_edge, *other_edge),
            (
                DisplayItem::Image { rect: one, tiling: one_tiling, .. },
                DisplayItem::Image { rect: other, tiling: other_tiling, .. },
            ) => fills(*one, *other) && fills(one_tiling.tile, other_tiling.tile),
            (DisplayItem::Text { shaped, origin: one, .. }, DisplayItem::Text { origin: other, .. }) => {
                let [old, new] = transforms;
                let across = |t: Transform, [x, _]: [f32; 2]| t.sx * x + t.tx;
                let down = |t: Transform, [_, y]: [f32; 2], glyph: f32| (t.sy * (y + glyph) + t.ty).round();
                (across(old, *one) + self.by[0] - across(new, *other)).abs() < 0.02
                    && shaped.runs.iter().all(|run| {
                        // Those with colors are drawn between pixels as well.
                        !self.glyphs.has_colors(run.face)
                            && run.glyphs.iter().all(|glyph| {
                                down(old, *one, glyph.y) + self.by[1] == down(new, *other, glyph.y)
                            })
                    })
            }
            _ => false,
        }
    }
}

fn has_picture(placed: &Placed, thing: &Thing) -> bool {
    matches!(placed.item(thing), DisplayItem::Surface { .. } | DisplayItem::Film { .. })
}

/// Whether what is inside goes together before it is drawn.
fn is_picture(item: &DisplayItem) -> bool {
    matches!(
        item,
        DisplayItem::PushOpacity(_)
            | DisplayItem::PushBlend(_)
            | DisplayItem::PushFilters(_)
            | DisplayItem::PushEffects(_)
            | DisplayItem::PushMask(_)
            | DisplayItem::PushClipText(_)
    )
}

fn turns(t: Transform) -> [f32; 4] {
    [t.sx, t.kx, t.ky, t.sy]
}

fn is_upright(t: Transform) -> bool {
    (t.kx, t.ky) == (0.0, 0.0) && t.sx > 0.0 && t.sy > 0.0
}

fn is_moved(old: Transform, new: Transform, [x, y]: [f32; 2]) -> bool {
    let old = old.post_translate(x, y);
    // Large numbers are not exact.
    turns(old) == turns(new) && (old.tx - new.tx).abs().max((old.ty - new.ty).abs()) < 0.02
}

/// Returns `None` if everything has to be drawn.
pub fn between(
    old: &Scene,
    new: &Scene,
    scale: f32,
    [width, height]: [u32; 2],
    glyphs: &Glyphs,
) -> Option<Damage> {
    if old.background != new.background {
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
    let placed = [Placed::new(old, scale), Placed::new(new, scale)];
    let mut comparison = Comparison::new(glyphs, whole, placed, by);
    // What does not move along and hides what is below it.
    let mut solid = Vec::new();
    let is_solid = |placed: &Placed, thing: &Thing| {
        by != [0.0; 2] && matches!(placed.item(thing), DisplayItem::Rect { color, .. } if color.a == 255)
    };
    let things = [&comparison.old.contents.things, &comparison.new.contents.things];
    let is_same_list = Arc::ptr_eq(&old.list, &new.list);
    let matches = if is_same_list { Vec::new() } else { matching(things[0], things[1]) };
    if is_same_list {
        // Only groups can look different, and surfaces.
        let count = comparison.new.contents.groups.len();
        let are_same: Vec<bool> = (0..count as u32)
            .map(|group| {
                let pair = comparison.pair([group, group]);
                pair.follows && pair.same_limit
            })
            .collect();
        let contents = comparison.new.contents;
        for (index, thing) in contents.things.iter().enumerate() {
            if are_same[thing.group as usize]
                && !(contents.has_pictures && has_picture(&comparison.new, thing))
            {
                continue;
            }
            if !comparison.is_same(thing, thing)? {
                if is_solid(&comparison.new, thing) {
                    solid.push((index, index));
                }
                parts.extend(comparison.old.effects(thing)?.into_iter().map(|part| moved(part, by)));
                parts.extend(comparison.new.effects(thing)?);
            }
        }
    }
    let partners = if is_same_list {
        Partners::Same
    } else {
        Partners::new(&matches, things.map(|things| things.len()))
    };
    let ends = (!is_same_list).then_some((things[0].len(), things[1].len()));
    let mut next = [0; 2];
    for (one, other) in matches.into_iter().chain(ends) {
        for thing in &things[0][next[0]..one] {
            parts.extend(comparison.old.effects(thing)?.into_iter().map(|part| moved(part, by)));
        }
        for thing in &things[1][next[1]..other] {
            parts.extend(comparison.new.effects(thing)?);
        }
        let (next_old, next_new) = (one, other);
        if let (Some(one), Some(other)) = (things[0].get(one), things[1].get(other))
            && !comparison.is_same(one, other)?
        {
            if is_solid(&comparison.new, other) {
                solid.push((next_old, next_new));
            }
            parts.extend(comparison.old.effects(one)?.into_iter().map(|part| moved(part, by)));
            parts.extend(comparison.new.effects(other)?);
        }
        next = [one + 1, other + 1];
    }
    let backdrops: Vec<Bounds> = comparison.new.backdrops().collect();
    // These stay in place, so they are always wrong if the page moved.
    let fixed = base_transform(scale, [0.0; 2]);
    for (scene, by) in [(old, by), (new, [0.0; 2])] {
        for item in &scene.over.items {
            if !shrinks(item) {
                parts.push(moved(drawn(item, fixed)?, by));
            }
        }
    }
    let still = if solid.is_empty() {
        Vec::new()
    } else {
        let placed = [comparison.old, comparison.new];
        // If it is not known what stays, all of it is drawn.
        Comparison::new(glyphs, whole, placed, [0.0; 2]).still(&solid, &partners).unwrap_or_default()
    };
    for piece in &still {
        parts = parts.into_iter().flat_map(|part| rest(part, *piece)).collect();
    }
    let parts = merged(parts, &backdrops, whole);
    let area: f32 = parts.iter().map(area).sum();
    let pixels = |parts: Vec<Bounds>| {
        let part = |[left, top, right, bottom]: Bounds| {
            [left as u32, top as u32, (right - left) as u32, (bottom - top) as u32]
        };
        parts.into_iter().map(part).collect()
    };
    (area <= MOST * whole[2] * whole[3]).then(|| Damage {
        by: by.map(|along| along as i32),
        still: pixels(still),
        parts: pixels(parts),
    })
}

/// Whether something in a list only takes away from what is drawn.
fn shrinks(item: &DisplayItem) -> bool {
    matches!(item, DisplayItem::PushClip { .. } | DisplayItem::PushOpacity(_) | DisplayItem::Pop)
}

/// All pixels that a part touches.
fn outwards([left, top, right, bottom]: Bounds) -> Bounds {
    [left.floor(), top.floor(), right.ceil(), bottom.ceil()]
}

/// The same as [`without`] for parts that may not touch at all.
fn rest(part: Bounds, hole: Bounds) -> Vec<Bounds> {
    if is_empty(part) || is_empty(intersect(part, hole)) { vec![part] } else { without(part, hole).collect() }
}

/// Takes something out of a part that is in pieces.
fn cut(pieces: &mut Vec<Bounds>, hole: Bounds) {
    if pieces.iter().any(|piece| !is_empty(intersect(*piece, hole))) {
        *pieces = pieces.iter().flat_map(|piece| rest(*piece, hole)).collect();
        if pieces.len() > MAX_PIECES {
            pieces.clear();
        }
    }
}

fn grown([left, top, right, bottom]: Bounds, by: f32) -> Bounds {
    [left - by, top - by, right + by, bottom + by]
}

/// What clips leave of something, and how far filters then carry that.
fn shown(bounds: Bounds, limit: Bounds, reach: f32) -> Bounds {
    let left = intersect(bounds, limit);
    if is_empty(left) { NOTHING } else { grown(left, reach) }
}

fn area([left, top, right, bottom]: &Bounds) -> f32 {
    (right - left) * (bottom - top)
}

fn moved(bounds: Bounds, [x, y]: [f32; 2]) -> Bounds {
    [bounds[0] + x, bounds[1] + y, bounds[2] + x, bounds[3] + y]
}

/// What is left of a part around a hole.
pub fn without(part: Bounds, hole: Bounds) -> impl Iterator<Item = Bounds> {
    let [left, top, right, bottom] = part;
    let hole = intersect(part, hole);
    let around = [
        [left, top, right, hole[1]],
        [left, hole[3], right, bottom],
        [left, hole[1], hole[0], hole[3]],
        [hole[2], hole[1], right, hole[3]],
    ];
    around.into_iter().filter(|part| !is_empty(*part))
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
    let mut splits = 0;
    while let Some(part) = waiting.pop() {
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
            if splits < MAX_SPLITS {
                splits += 1;
                waiting.extend(without(part, *backdrop));
                waiting.push(*backdrop);
            } else {
                waiting.push(union(part, *backdrop));
            }
            continue;
        }
        done.push(part);
        if done.len() > MAX_PARTS {
            // Those that waste the least go together.
            let pairs = (1..done.len()).flat_map(|right| (0..right).map(move |left| (left, right)));
            let waste = |(left, right): &(usize, usize)| {
                let [left, right] = [left, right].map(|index| done[*index]);
                area(&union(left, right)) - area(&left) - area(&right)
            };
            let cheapest = pairs.min_by(|a, b| waste(a).total_cmp(&waste(b)));
            if let Some((left, right)) = cheapest {
                let right = done.swap_remove(right);
                waiting.push(union(right, done.swap_remove(left)));
            }
        }
    }
    done
}

fn bounds_of(t: Transform, [x, y, width, height]: [f32; 4]) -> Bounds {
    let corners = [(x, y), (x + width, y), (x, y + height), (x + width, y + height)];
    corners.into_iter().fold(NOTHING, |bounds, (x, y)| {
        let (x, y) = (t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty);
        union(bounds, [x, y, x, y])
    })
}

/// Everything that a single item can draw to. `None` if that is not known.
pub fn drawn(item: &DisplayItem, transform: Transform) -> Option<Bounds> {
    let (rect, margin) = match item {
        DisplayItem::Rect { rect, .. }
        | DisplayItem::Border { rect, .. }
        | DisplayItem::Image { rect, .. }
        | DisplayItem::Surface { rect, .. }
        | DisplayItem::Film { rect, .. }
        | DisplayItem::Gradient { rect, .. }
        | DisplayItem::Drawing { rect, .. } => (*rect, 0.0),
        DisplayItem::Shadow { edge, inset: true, .. } => (edge.0, 0.0),
        DisplayItem::Shadow { shape, blur, .. } => (shape.0, 1.5 * blur),
        DisplayItem::Line { rect, .. } => (*rect, 4.0 * rect[3]),
        DisplayItem::Text { shaped, origin: [x, y], size, blur, .. } => {
            ([*x, *y, shaped.width, 0.0], crate::display_list::text_reach(shaped, *size, blur.unwrap_or(0.0)))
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
        DisplayItem::Backdrop { rect, .. } => (*rect, 0.0),
        DisplayItem::PushEffects(effects) => (effects.bounds(), 0.0),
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
        let filters = [[18.0, 18.0, 40.0, 30.0], [70.0, 0.0, 80.0, 10.0]];
        let joined = merged(parts, &filters, whole);
        assert!(joined.contains(&filters[0]) && !joined.contains(&filters[1]));
        let is_drawn = |x, y| joined.iter().any(|part| contains(*part, [x, y, x + 1.0, y + 1.0]));
        assert!(is_drawn(0.0, 19.0) && is_drawn(19.0, 0.0) && is_drawn(20.0, 5.0) && !is_drawn(5.0, 25.0));
        // A side bar goes a bit below a header.
        let parts = vec![[0.0, 0.0, 100.0, 10.0], [0.0, 9.0, 20.0, 100.0]];
        let joined = merged(parts, &[[0.0, 0.0, 100.0, 10.0]], whole);
        assert_eq!(joined.iter().map(area).sum::<f32>(), 2800.0);
        // Filters that overlap are drawn together.
        let filters = [[0.0, 0.0, 50.0, 50.0], [40.0, 40.0, 90.0, 90.0]];
        assert_eq!(merged(vec![[0.0, 0.0, 5.0, 5.0]], &filters, whole), [[0.0, 0.0, 90.0, 90.0]]);
        // A side bar and what came into view only touch.
        let parts = vec![[0.0, 0.0, 20.0, 100.0], [0.0, 90.0, 100.0, 100.0]];
        assert_eq!(merged(parts, &[], whole).len(), 2);
    }
}
