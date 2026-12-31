//! What display lists draw, in a form that can be compared.
//!
//! Layout and painting make most of a list anew even if hardly anything
//! changed. So things are compared by what they look like.

use crate::effects::Effect;
use crate::{Brush, DisplayItem, Radii, TextRun, Tiling};
use spook_css::Color;
use spook_css::hash::FastHasher;
use spook_text::ShapedText;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Something that is drawn.
#[derive(Clone, Copy)]
pub struct Thing {
    /// Stands for how it looks and for the groups around it, but not for where
    /// those are.
    pub key: u64,
    pub item: u32,
    pub group: u32,
}

#[derive(Clone, Copy)]
pub struct Group {
    /// The push that starts it. The outermost one has none.
    pub item: Option<u32>,
    pub parent: u32,
}

#[derive(Clone)]
pub struct Contents {
    /// Those around others come first.
    pub groups: Vec<Group>,
    pub things: Vec<Thing>,
    pub has_pictures: bool,
    pub has_backdrops: bool,
}

impl Contents {
    pub fn of(items: &[DisplayItem]) -> Self {
        let mut groups = vec![Group { item: None, parent: 0 }];
        let mut things = Vec::new();
        let mut open = vec![(0, 0)];
        for (item, index) in items.iter().zip(0..) {
            if matches!(item, DisplayItem::Pop) {
                if open.len() > 1 {
                    open.pop();
                }
                continue;
            }
            let (group, around) = open.last().copied().unwrap_or_default();
            let mut hasher = FastHasher::default();
            hasher.write_u64(around);
            look(item, &mut hasher);
            let key = hasher.finish();
            // Filters of several steps can draw without anything inside.
            if !item.is_push() || matches!(item, DisplayItem::PushEffects(_)) {
                things.push(Thing { key, item: index, group });
            }
            if item.is_push() {
                open.push((groups.len() as u32, key));
                groups.push(Group { item: Some(index), parent: group });
            }
        }
        let has = |is_it: fn(&DisplayItem) -> bool| items.iter().any(is_it);
        Self {
            groups,
            things,
            has_pictures: has(|item| matches!(item, DisplayItem::Surface { .. } | DisplayItem::Film { .. })),
            has_backdrops: has(|item| matches!(item, DisplayItem::Backdrop { .. })),
        }
    }
}

/// Which things of two lists are the same, as places in both. What is missing
/// here is not. Those that are here come in the same order in both lists.
pub fn matching(old: &[Thing], new: &[Thing]) -> Vec<(usize, usize)> {
    let start = old.iter().zip(new).take_while(|(old, new)| old.key == new.key).count();
    let ends = old[start..].iter().rev().zip(new[start..].iter().rev());
    let end = ends.take_while(|(old, new)| old.key == new.key).count();
    let (old_end, new_end) = (old.len() - end, new.len() - end);

    let mut places = HashMap::<u64, Vec<usize>>::new();
    for index in (start..old_end).rev() {
        places.entry(old[index].key).or_default().push(index);
    }
    // The longest row of matches that go forward in both. `rows` has where the
    // best row of each length ends, and `before` what comes before a match.
    let (mut found, mut before) = (Vec::new(), Vec::new());
    let mut rows: Vec<usize> = Vec::new();
    for (index, thing) in new.iter().enumerate().take(new_end).skip(start) {
        let Some(place) = places.get_mut(&thing.key).and_then(Vec::pop) else { continue };
        let length = rows.partition_point(|row| {
            let (other, _): (usize, usize) = found[*row];
            other < place
        });
        before.push(length.checked_sub(1).map(|last| rows[last]));
        match rows.get_mut(length) {
            Some(row) => *row = found.len(),
            None => rows.push(found.len()),
        }
        found.push((place, index));
    }
    let mut middle = Vec::new();
    let mut next = rows.last().copied();
    while let Some(at) = next {
        middle.push(found[at]);
        next = before[at];
    }
    let first = (0..start).map(|index| (index, index));
    let last = (0..end).map(|index| (old_end + index, new_end + index));
    first.chain(middle.into_iter().rev()).chain(last).collect()
}

fn numbers<'a>(numbers: impl IntoIterator<Item = &'a f32>, hasher: &mut impl Hasher) {
    for number in numbers {
        hasher.write_u32(number.to_bits());
    }
}

fn color(Color { r, g, b, a }: Color, hasher: &mut impl Hasher) {
    hasher.write_u32(u32::from_le_bytes([r, g, b, a]));
}

fn tiling(Tiling { tile, gap, is_sharp }: &Tiling, hasher: &mut impl Hasher) {
    numbers(tile.iter().chain(gap), hasher);
    is_sharp.hash(hasher);
}

fn text(TextRun { shaped, origin, size }: &TextRun, hasher: &mut impl Hasher) {
    numbers(origin.iter().chain([size]), hasher);
    // Most texts stay from one list to the next.
    hasher.write_u64(shaped.mark.get(|| glyphs(shaped)));
}

fn glyphs(shaped: &ShapedText) -> u64 {
    let hasher = &mut DefaultHasher::new();
    numbers([&shaped.width], hasher);
    shaped.is_thin.hash(hasher);
    for run in &shaped.runs {
        run.face.hash(hasher);
        hasher.write_usize(run.glyphs.len());
        numbers([&run.scale], hasher);
        run.upright.hash(hasher);
        for glyph in &run.glyphs {
            hasher.write_u32(glyph.id);
            numbers([&glyph.x, &glyph.y], hasher);
        }
    }
    hasher.finish()
}

/// For what is rare, or small.
fn details(thing: &impl std::fmt::Debug, hasher: &mut impl Hasher) {
    format!("{thing:?}").hash(hasher);
}

fn brush(brush: &Brush, hasher: &mut impl Hasher) {
    std::mem::discriminant(brush).hash(hasher);
    match brush {
        Brush::Color(it) => color(*it, hasher),
        Brush::Gradient(gradient) => details(gradient, hasher),
        Brush::Pattern(pattern) if is_fixed(&pattern.items) => {
            within(&pattern.items, hasher);
            numbers(pattern.tile.iter().chain(&pattern.transform).chain([&pattern.opacity]), hasher);
        }
        Brush::Pattern(pattern) => Arc::as_ptr(pattern).hash(hasher),
    }
}

/// Whether items look the same for as long as they are the same.
fn is_fixed(items: &[DisplayItem]) -> bool {
    items.iter().all(|item| match item {
        DisplayItem::Surface { .. }
        | DisplayItem::Film { .. }
        | DisplayItem::Embedded(..)
        | DisplayItem::PushFixed
        | DisplayItem::PushShift(_)
        | DisplayItem::PushUnshift(_)
        | DisplayItem::PushLive(..) => false,
        DisplayItem::Drawing { items, .. } => is_fixed(items),
        DisplayItem::Backdrop { groups, .. } => is_fixed(groups),
        DisplayItem::PushMask(layers) => layers.iter().all(|layer| is_fixed(&layer.items)),
        DisplayItem::PushEffects(effects) => effects.steps.iter().all(|step| match &step.effect {
            Effect::Image(items) => is_fixed(items),
            _ => true,
        }),
        _ => true,
    })
}

/// For what one thing is made of. Nothing in there is compared again.
pub fn within(items: &[DisplayItem], hasher: &mut impl Hasher) {
    hasher.write_usize(items.len());
    for item in items {
        look(item, hasher);
        match item {
            DisplayItem::PushClip { rect, .. } => numbers(rect, hasher),
            DisplayItem::PushTransform(transform) => numbers(transform, hasher),
            DisplayItem::PushShift(shift) | DisplayItem::PushUnshift(shift) => numbers(&shift.get(), hasher),
            _ => {}
        }
    }
}

fn corners(radii: &Radii) -> impl Iterator<Item = &f32> {
    radii.lengths.as_flattened().iter().chain(&radii.shapes).chain(radii.insets.as_flattened())
}

/// Things that are only told apart by where they are in memory cannot be mixed
/// up, as both lists still have them.
fn look(item: &DisplayItem, hasher: &mut impl Hasher) {
    std::mem::discriminant(item).hash(hasher);
    match item {
        DisplayItem::Rect { rect, radii, color: it } => {
            numbers(rect.iter().chain(corners(radii)), hasher);
            color(*it, hasher);
        }
        DisplayItem::Border { rect, radii, widths, colors, styles } => {
            numbers(rect.iter().chain(corners(radii)).chain(widths), hasher);
            colors.iter().for_each(|it| color(*it, hasher));
            styles.iter().for_each(|style| std::mem::discriminant(style).hash(hasher));
        }
        DisplayItem::Text { shaped, origin, size, color: it, blur } => {
            text(&TextRun { shaped: shaped.clone(), origin: *origin, size: *size }, hasher);
            color(*it, hasher);
            blur.map(f32::to_bits).hash(hasher);
        }
        DisplayItem::Line { rect, style, color: it, skip } => {
            numbers(rect, hasher);
            std::mem::discriminant(style).hash(hasher);
            color(*it, hasher);
            if let Some(skip) = skip {
                text(skip, hasher);
            }
        }
        DisplayItem::Surface { surface, rect, is_sharp } => {
            Arc::as_ptr(surface).hash(hasher);
            numbers(rect, hasher);
            is_sharp.hash(hasher);
        }
        DisplayItem::Film { screen, rect } => {
            screen.id().hash(hasher);
            numbers(rect, hasher);
        }
        DisplayItem::Shadow { shape, edge, color: it, blur, inset } => {
            numbers(shape.0.iter().chain(corners(&shape.1)), hasher);
            numbers(edge.0.iter().chain(corners(&edge.1)), hasher);
            color(*it, hasher);
            numbers([blur], hasher);
            inset.hash(hasher);
        }
        DisplayItem::Path { path, transform, fill, even_odd, stroke } => {
            for command in path.iter() {
                std::mem::discriminant(command).hash(hasher);
                command.points().for_each(|point| numbers(&point, hasher));
            }
            numbers(transform, hasher);
            even_odd.hash(hasher);
            fill.is_some().hash(hasher);
            if let Some(fill) = fill {
                brush(fill, hasher);
            }
            if let Some(stroke) = stroke {
                brush(&stroke.brush, hasher);
                details(&stroke.shape, hasher);
            }
        }
        DisplayItem::Image { bitmap, rect, tiling: it } => {
            bitmap.id.hash(hasher);
            numbers(rect, hasher);
            tiling(it, hasher);
        }
        DisplayItem::Gradient { gradient, rect, tiling: it } => {
            details(gradient, hasher);
            numbers(rect, hasher);
            tiling(it, hasher);
        }
        DisplayItem::Drawing { items, rect, tiling: it } => {
            within(items, hasher);
            numbers(rect, hasher);
            tiling(it, hasher);
        }
        // Rectangles often grow without any effect on what is inside. So those
        // are compared later.
        DisplayItem::PushClip { rect, radii } => {
            if radii.lengths.as_flattened().iter().any(|radius| *radius != 0.0) {
                numbers(rect.iter().chain(corners(radii)), hasher);
            }
        }
        DisplayItem::PushClipText(runs) => runs.iter().for_each(|run| text(run, hasher)),
        DisplayItem::PushMask(layers) => {
            for layer in layers.iter() {
                within(&layer.items, hasher);
                layer.luminance.hash(hasher);
                details(&layer.composite, hasher);
            }
        }
        DisplayItem::PushClipPath { path, even_odd } => {
            for command in path.iter() {
                std::mem::discriminant(command).hash(hasher);
                command.points().for_each(|point| numbers(&point, hasher));
            }
            even_odd.hash(hasher);
        }
        DisplayItem::PushOpacity(opacity) => numbers([opacity], hasher),
        DisplayItem::PushBlend(mode) => std::mem::discriminant(mode).hash(hasher),
        DisplayItem::PushFilters(filters) => details(filters, hasher),
        DisplayItem::PushEffects(effects) => {
            numbers(effects.origin.iter().chain(&effects.region), hasher);
            for step in &effects.steps {
                match &step.effect {
                    Effect::Image(items) => within(items, hasher),
                    effect => details(effect, hasher),
                }
                details(&step.inputs, hasher);
                numbers(&step.region, hasher);
                step.linear.hash(hasher);
            }
        }
        DisplayItem::Backdrop { rect, radii, filters, groups, own } => {
            within(groups, hasher);
            numbers(rect.iter().chain(corners(radii)), hasher);
            details(filters, hasher);
            own.hash(hasher);
        }
        DisplayItem::Embedded(node, rect) => {
            node.hash(hasher);
            numbers(rect, hasher);
        }
        // Where these put something is compared later.
        DisplayItem::PushTransform(_)
        | DisplayItem::PushFixed
        | DisplayItem::PushShift(_)
        | DisplayItem::PushUnshift(_)
        | DisplayItem::Pop => {}
        // So is how these look.
        DisplayItem::PushLive(part, _) => part.hash(hasher),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_told_apart_by_what_is_in_them() {
        let key = |red, width, more: Option<DisplayItem>| {
            let color = Color { r: red, g: 0, b: 0, a: 255 };
            let rect = DisplayItem::Rect { rect: [0.0, 0.0, 5.0, 5.0], radii: Default::default(), color };
            let pattern = crate::ShapePattern {
                items: [rect].into_iter().chain(more).collect(),
                tile: [0.0, 0.0, width, 9.0],
                transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                opacity: 1.0,
            };
            let pattern = Brush::Pattern(pattern.into());
            let hasher = &mut DefaultHasher::new();
            brush(&pattern, hasher);
            // Another one must not get the same place in memory.
            (hasher.finish(), pattern)
        };
        let first = key(255, 9.0, None);
        assert_eq!(first.0, key(255, 9.0, None).0);
        assert_ne!(first.0, key(254, 9.0, None).0);
        assert_ne!(first.0, key(255, 8.0, None).0);
        // What can look different by itself is never taken for the same.
        let moving = key(255, 9.0, Some(DisplayItem::PushFixed));
        assert_ne!(moving.0, key(255, 9.0, Some(DisplayItem::PushFixed)).0);
    }

    #[test]
    fn things_match_in_order() {
        let things = |keys: &str| -> Vec<Thing> {
            keys.bytes().map(|key| Thing { key: key.into(), item: 0, group: 0 }).collect()
        };
        let row = |old: &str, new: &str| -> String {
            let (old, new) = (things(old), things(new));
            let matches = matching(&old, &new);
            assert!(matches.iter().all(|(a, b)| old[*a].key == new[*b].key));
            assert!(matches.is_sorted_by(|a, b| a.0 < b.0 && a.1 < b.1));
            matches.iter().map(|(at, _)| char::from(old[*at].key as u8)).collect()
        };
        assert_eq!(row("abcdef", "abcdef"), "abcdef");
        assert_eq!(row("abcdef", "abxdef"), "abdef");
        assert_eq!(row("abcdef", "abcxyzdef"), "abcdef");
        assert_eq!(row("abcdefg", "aebcdfxg"), "abcdfg");
        assert_eq!(row("aaaa", "aa"), "aa");
        assert_eq!(row("abc", ""), "");
        assert_eq!(row("", "abc"), "");
    }
}
