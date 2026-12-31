//! Where drawing goes: clips, layers and transforms on top of a pixel buffer.
//!
//! Coordinates are in device pixels of the whole canvas. Only the last step
//! of drawing knows that a layer may cover less than that.

use crate::display_list::text_reach;
use crate::shapes::rounded;
use crate::trim;
use crate::{DisplayItem, Moment, Radii, Shift, filter};
use spook_css::Color;
use spook_css::filter::BlendMode;
use std::rc::Rc;
use std::sync::Arc;
use tiny_skia::{
    FillRule, Mask, Paint, Path, PathBuilder, PathSegment, PathStroker, Pixmap, PixmapMut, PixmapPaint,
    PremultipliedColorU8, Rect, Shader, Stroke, Transform,
};

/// The most pixels of a layer with filters, which can be larger than what shows.
pub const MAX_AREA: f32 = 5e7;
/// Groups nested deeper than this lose some accuracy instead of memory.
const MAX_LAYERS: usize = 16;
/// How many masks to keep, each as large as the canvas.
const MAX_MASKS: usize = 4;

/// `[left, top, right, bottom]`
pub type Bounds = [f32; 4];

pub fn intersect(a: Bounds, b: Bounds) -> Bounds {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

pub fn union(a: Bounds, b: Bounds) -> Bounds {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

pub fn is_empty(b: Bounds) -> bool {
    // Written so that NaN counts as empty.
    !(b[0] < b[2] && b[1] < b[3])
}

pub fn contains(outer: Bounds, inner: Bounds) -> bool {
    outer[0] <= inner[0] && outer[1] <= inner[1] && outer[2] >= inner[2] && outer[3] >= inner[3]
}

/// The whole pixels that a rectangle fills.
pub fn aligned(t: Transform, [x, y, width, height]: [f32; 4]) -> Bounds {
    // Halves always go the same way, so that nothing changes its size when it
    // moves past the edge.
    let round = |at: f32| (at + 0.5).floor();
    let device = |x: f32, y: f32| [t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty].map(round);
    let [left, top] = device(x, y);
    let [mut right, mut bottom] = device(x + width, y + height);
    // Thin lines never disappear.
    if width > 0.0 {
        right = right.max(left + 1.0);
    }
    if height > 0.0 {
        bottom = bottom.max(top + 1.0);
    }
    [left, top, right, bottom]
}

/// From CSS pixels to device pixels, for a page that is scrolled. Pixels stay
/// whole, or else edges and text would tremble.
pub fn base_transform(scale: f32, [x, y]: [f32; 2]) -> Transform {
    Transform::from_row(scale, 0.0, 0.0, scale, (-x * scale).round(), (-y * scale).round())
}

/// A transform after a shift, or without one that is part of it. Pixels stay
/// whole here too.
pub fn shifted(t: Transform, [x, y]: [f32; 2], undo: bool) -> Transform {
    let [x, y] = [t.sx * x + t.kx * y, t.ky * x + t.sy * y].map(f32::round);
    if undo { t.post_translate(-x, -y) } else { t.post_translate(x, y) }
}

/// Outlines that what follows shows through. Where they share a pixel, they
/// cover as much of it as if they were drawn one after another.
type Shape = (Vec<Path>, FillRule);

struct Clip {
    /// Nothing outside shows.
    bounds: Bounds,
    /// Everything inside shows, so drawing there needs no mask.
    clear: Bounds,
    /// Set if this clip is not a rectangle of whole pixels.
    shape: Option<Shape>,
    /// Made when first needed, for a layer with this area. Others that follow
    /// each other in the same clip need masks of their own.
    mask: Option<([i32; 4], Rc<Mask>)>,
}

/// The mask of some clips, kept because boxes that scroll or stick often need
/// the same one again.
struct KnownMask {
    /// The area it is for, as `[left, top, width, height]`.
    area: [i32; 4],
    bounds: Bounds,
    shapes: Vec<Shape>,
    mask: Rc<Mask>,
}

struct Layer {
    pixmap: Pixmap,
    left: i32,
    top: i32,
    effect: Effect,
    /// What applies to the layer as a whole.
    alpha: f32,
}

/// What happens to a layer when it is done.
enum Effect {
    Opacity(f32),
    Mask(Mask),
    Blend(BlendMode),
}

enum Undo {
    Clip,
    Transform(Transform),
    Alpha(f32),
    Layer,
}

pub struct Canvas<'a> {
    base: PixmapMut<'a>,
    layers: Vec<Layer>,
    clips: Vec<Clip>,
    undo: Vec<Undo>,
    /// The latest is last.
    masks: Vec<KnownMask>,
    /// From CSS pixels to device pixels.
    pub transform: Transform,
    /// The same, for what does not scroll.
    unscrolled: Transform,
    alpha: f32,
    moment: Arc<Moment>,
    /// How many other canvases this one is for.
    pub depth: usize,
}

impl<'a> Canvas<'a> {
    pub fn new(base: PixmapMut<'a>, scale: f32, scroll: [f32; 2], moment: Arc<Moment>) -> Self {
        Self::part(base, scale, scroll, moment, [0; 2])
    }

    /// One for a part of a picture, whose corner is at these pixels.
    pub fn part(
        base: PixmapMut<'a>,
        scale: f32,
        scroll: [f32; 2],
        moment: Arc<Moment>,
        [left, top]: [u32; 2],
    ) -> Self {
        let [left, top] = [left as f32, top as f32];
        let place = |scroll| base_transform(scale, scroll).post_translate(-left, -top);
        Self {
            base,
            moment,
            layers: Vec::new(),
            clips: Vec::new(),
            undo: Vec::new(),
            masks: Vec::new(),
            transform: place(scroll),
            unscrolled: place([0.0; 2]),
            alpha: 1.0,
            depth: 0,
        }
    }

    /// Goes back to a page that is not scrolled, once all else is done.
    pub fn stay(&mut self) {
        (self.clips, self.undo, self.layers) = (Vec::new(), Vec::new(), Vec::new());
        (self.transform, self.alpha) = (self.unscrolled, 1.0);
    }

    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    /// Sets how opaque everything is, and returns what it was.
    pub fn replace_alpha(&mut self, alpha: f32) -> f32 {
        std::mem::replace(&mut self.alpha, alpha)
    }

    pub fn whole(&self) -> Bounds {
        [0.0, 0.0, self.base.width() as f32, self.base.height() as f32]
    }

    /// What can still show at this point.
    pub fn visible(&self) -> Bounds {
        self.clips.last().map_or(self.whole(), |clip| clip.bounds)
    }

    pub fn shows(&self, bounds: Bounds) -> bool {
        !is_empty(intersect(bounds, self.visible()))
    }

    /// Whether horizontal and vertical lines stay that way, and rectangles can
    /// be lined up with pixels.
    pub fn is_upright(&self) -> bool {
        let t = &self.transform;
        t.kx == 0.0 && t.ky == 0.0 && t.sx > 0.0 && t.sy > 0.0
    }

    pub fn device(&self, x: f32, y: f32) -> [f32; 2] {
        let t = &self.transform;
        [t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty]
    }

    pub fn device_bounds(&self, transform: Transform, [x, y, width, height]: [f32; 4]) -> Bounds {
        let mut bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for (x, y) in [(x, y), (x + width, y), (x, y + height), (x + width, y + height)] {
            let t = &transform;
            let (x, y) = (t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty);
            bounds = union(bounds, [x, y, x, y]);
        }
        bounds
    }

    /// Converts to device pixels, with edges on whole pixels so that they are
    /// sharp and neighbors meet exactly.
    pub fn snap(&self, rect: [f32; 4]) -> Bounds {
        let [left, top, right, bottom] = self.align(rect);
        // Stay just outside the canvas; the rasterizer has a limited range.
        let [_, _, w, h] = self.whole();
        let far = 4096.0;
        [
            left.clamp(-far, w + far),
            top.clamp(-far, h + far),
            right.clamp(-far, w + far),
            bottom.clamp(-far, h + far),
        ]
    }

    /// The same, however far away the rectangle is.
    pub fn align(&self, rect: [f32; 4]) -> Bounds {
        aligned(self.transform, rect)
    }

    /// The outline of a rounded rectangle, in device pixels.
    pub fn outline(&self, rect: [f32; 4], radii: Radii) -> Option<Path> {
        let mut builder = PathBuilder::new();
        if self.is_upright() {
            if rect[2] > 0.0 && rect[3] > 0.0 {
                let radii = radii.scaled([self.transform.sx, self.transform.sy]);
                rounded(&mut builder, self.snap(rect), radii);
            }
            return builder.finish();
        }
        let [x, y, width, height] = rect;
        rounded(&mut builder, [x, y, x + width, y + height], radii);
        builder.finish()?.transform(self.transform)
    }

    /// The whole pixels of an area that can show, as `[left, top, width,
    /// height]`.
    pub fn region(&self, area: Bounds) -> Option<[u32; 4]> {
        let [left, top, right, bottom] = intersect(intersect(area, self.visible()), self.whole());
        if is_empty([left, top, right, bottom]) {
            return None;
        }
        let (left, top) = (left.floor() as u32, top.floor() as u32);
        Some([left, top, right.ceil() as u32 - left, bottom.ceil() as u32 - top])
    }

    // State.

    pub fn push_clip(&mut self, rect: [f32; 4], radii: Radii) {
        let sharp = radii.lengths.iter().flatten().all(|r| *r <= 0.0);
        let mut bounds;
        let mut clear;
        let mut shape = None;
        if self.is_upright() {
            bounds = self.snap(rect);
            clear = bounds;
            if rect[2] <= 0.0 || rect[3] <= 0.0 {
                bounds = [0.0; 4];
            }
            if !sharp {
                let radii = radii.scaled([self.transform.sx, self.transform.sy]);
                let mut builder = PathBuilder::new();
                rounded(&mut builder, bounds, radii);
                shape = builder.finish();
                // The corners can leave nothing.
                if shape.is_none() {
                    bounds = [0.0; 4];
                }
                let [a, b, c, d] = [0, 1, 2, 3].map(|at| radii.depth(at));
                clear[1] += a.max(b);
                clear[3] -= c.max(d);
            }
        } else {
            bounds = self.device_bounds(self.transform, rect);
            clear = [0.0; 4];
            let mut builder = PathBuilder::new();
            rounded(&mut builder, [rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]], radii);
            shape = builder.finish().and_then(|path| path.transform(self.transform));
            if shape.is_none() {
                bounds = [0.0; 4];
            }
        }
        self.add_clip(bounds, clear, shape.map(|shape| (vec![shape], FillRule::Winding)));
    }

    /// Shows nothing.
    pub fn push_clip_all(&mut self) {
        self.add_clip([0.0; 4], [0.0; 4], None);
    }

    /// Shows only what is inside a path of device pixels.
    pub fn push_clip_path(&mut self, path: Path, rule: FillRule) {
        self.push_clip_paths(vec![path], rule);
    }

    /// Shows only what is inside any of these paths.
    pub fn push_clip_paths(&mut self, paths: Vec<Path>, rule: FillRule) {
        let bounds = |path: &Path| {
            let b = path.bounds();
            [b.left(), b.top(), b.right(), b.bottom()]
        };
        match paths.iter().map(bounds).reduce(union) {
            Some(bounds) => self.add_clip(bounds, [0.0; 4], Some((paths, rule))),
            None => self.push_clip_all(),
        }
    }

    fn add_clip(&mut self, mut bounds: Bounds, clear: Bounds, shape: Option<Shape>) {
        if shape.is_some() {
            // The shape itself says how much of the pixels at its edges shows.
            let [left, top, right, bottom] = bounds;
            bounds = [left.floor(), top.floor(), right.ceil(), bottom.ceil()];
        }
        let (outer, outer_clear) = match self.clips.last() {
            Some(clip) => (clip.bounds, clip.clear),
            None => (self.whole(), [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY]),
        };
        self.clips.push(Clip {
            bounds: intersect(outer, bounds),
            clear: intersect(outer_clear, clear),
            shape,
            mask: None,
        });
        self.undo.push(Undo::Clip);
    }

    pub fn push_transform(&mut self, [a, b, c, d, e, f]: [f32; 6]) {
        self.undo.push(Undo::Transform(self.transform));
        let next = self.transform.pre_concat(Transform::from_row(a, b, c, d, e, f));
        // The rasterizer cannot handle what is drawn absurdly large.
        let parts = [next.sx, next.ky, next.kx, next.sy, next.tx, next.ty];
        let sane = parts.iter().all(|n| n.abs() < 1e6);
        self.transform = if sane { next } else { Transform::from_scale(0.0, 0.0) };
    }

    pub fn push_fixed(&mut self) {
        self.undo.push(Undo::Transform(self.transform));
        self.transform = self.unscrolled;
    }

    fn shifted(&self, transform: Transform, shift: &Shift, undo: bool) -> Transform {
        shifted(transform, self.moment.shift(shift), undo)
    }

    pub fn push_shift(&mut self, shift: &Shift, undo: bool) {
        self.undo.push(Undo::Transform(self.transform));
        self.transform = self.shifted(self.transform, shift, undo);
    }

    /// `items` is everything after the push, of which only the part up to the
    /// matching pop matters.
    pub fn push_opacity(&mut self, opacity: f32, items: &[DisplayItem]) {
        // In as many steps as colors have, so that groups and single items look
        // the same.
        let opacity = (opacity.clamp(0.0, 1.0) * 255.0).round() / 255.0;
        if opacity == 0.0 {
            return self.push_clip_all();
        }
        let (bounds, count) = self.group(items);
        // A single thing cannot overlap itself, so it needs no layer.
        if count < 2 || !self.push_layer(bounds, Effect::Opacity(opacity)) {
            self.undo.push(Undo::Alpha(self.alpha));
            self.alpha *= opacity;
        }
    }

    pub fn push_blend(&mut self, mode: BlendMode, items: &[DisplayItem]) {
        let (bounds, _) = self.group(items);
        if !self.push_layer(bounds, Effect::Blend(mode)) {
            self.push_clip_all();
        }
    }

    /// A copy of what is within `bounds` below the last `own` pushes, and where
    /// it is.
    pub fn backdrop(&self, bounds: Bounds, own: usize) -> Option<(Pixmap, [i32; 2])> {
        let own = self.undo.iter().rev().take(own).filter(|undo| matches!(undo, Undo::Layer)).count();
        let index = self.layers.len() - own;
        let (picture, x, y) = match index.checked_sub(1).and_then(|index| self.layers.get(index)) {
            Some(layer) => (layer.pixmap.as_ref(), layer.left, layer.top),
            None => (self.base.as_ref(), 0, 0),
        };
        let whole =
            [x as f32, y as f32, (x + picture.width() as i32) as f32, (y + picture.height() as i32) as f32];
        let [left, top, right, bottom] = intersect(bounds, whole);
        if is_empty([left, top, right, bottom]) {
            return None;
        }
        let (left, top) = (left.floor() as i32, top.floor() as i32);
        let mut copy = Pixmap::new((right.ceil() as i32 - left) as u32, (bottom.ceil() as i32 - top) as u32)?;
        let paint = PixmapPaint::default();
        copy.draw_pixmap(x - left, y - top, picture, &paint, Transform::identity(), None);
        Some((copy, [left, top]))
    }

    /// The whole pixels that items draw on, wherever the clips and edges of this
    /// canvas are, unless nothing of that shows.
    pub fn extent(&self, items: &[DisplayItem]) -> Option<Bounds> {
        let [left, top, right, bottom] = self.group(items).0;
        let bounds = [left.floor(), top.floor(), right.ceil(), bottom.ceil()];
        (self.shows(bounds) && bounds.iter().all(|at| at.abs() < 1e6)).then_some(bounds)
    }

    /// Where a group draws, with room around it, as far as that can show from
    /// `reach` pixels away. That is nowhere if nothing of this shows itself.
    pub fn group_region(&self, items: &[DisplayItem], reach: f32) -> Option<Bounds> {
        let grow = |[left, top, right, bottom]: Bounds| {
            [(left - reach).floor(), (top - reach).floor(), (right + reach).ceil(), (bottom + reach).ceil()]
        };
        let region = intersect(grow(self.group(items).0), grow(self.visible()));
        let area = (region[2] - region[0]) * (region[3] - region[1]);
        (self.shows(region) && area < MAX_AREA).then_some(region)
    }

    /// Where items draw within so many pixels, however large this canvas is.
    pub fn reach_of(&self, items: &[DisplayItem], [width, height]: [f32; 2]) -> Option<Bounds> {
        let has_paths = items.iter().any(|item| matches!(item, DisplayItem::Path { .. }));
        let whole = [0.0, 0.0, width.ceil(), height.ceil()];
        let [left, top, right, bottom] = if has_paths { whole } else { self.group(items).0 };
        let region = intersect([left.floor(), top.floor(), right.ceil(), bottom.ceil()], whole);
        let area = (region[2] - region[0]) * (region[3] - region[1]);
        (!is_empty(region) && area < MAX_AREA).then_some(region)
    }

    /// A canvas for a group that is drawn by itself. Its corner is a point of
    /// this one.
    pub fn apart<'b>(&self, base: PixmapMut<'b>, [left, top]: [f32; 2]) -> Canvas<'b> {
        let mut canvas = Canvas::new(base, 1.0, [0.0; 2], self.moment.clone());
        canvas.transform = self.transform.post_translate(-left, -top);
        canvas.unscrolled = self.unscrolled.post_translate(-left, -top);
        canvas.depth = self.depth + 1;
        canvas
    }

    /// Shows what follows only as much as a mask says. `draw` makes the mask
    /// for an area of the canvas.
    pub fn push_mask(
        &mut self,
        items: &[DisplayItem],
        draw: impl FnOnce([i32; 2], [u32; 2]) -> Option<Mask>,
    ) {
        let (bounds, _) = self.group(items);
        let is_layer = self.push_layer(bounds, Effect::Opacity(0.0));
        if let Some(layer) = self.layers.last_mut().filter(|_| is_layer) {
            let size = [layer.pixmap.width(), layer.pixmap.height()];
            layer.effect = draw([layer.left, layer.top], size).map_or(Effect::Opacity(0.0), Effect::Mask);
        } else {
            // There is nothing to see, or too much to keep track of.
            self.push_clip_all();
        }
    }

    /// Makes a layer for what draws within `bounds`, unless that is nothing.
    fn push_layer(&mut self, bounds: Bounds, effect: Effect) -> bool {
        let [left, top, right, bottom] = intersect(bounds, self.visible());
        if is_empty([left, top, right, bottom]) || self.layers.len() >= MAX_LAYERS {
            return false;
        }
        let (left, top) = (left.floor(), top.floor());
        let size = ((right.ceil() - left) as u32, (bottom.ceil() - top) as u32);
        let Some(pixmap) = Pixmap::new(size.0, size.1) else { return false };
        let alpha = std::mem::replace(&mut self.alpha, 1.0);
        self.layers.push(Layer { pixmap, left: left as i32, top: top as i32, effect, alpha });
        self.undo.push(Undo::Layer);
        true
    }

    /// Roughly where a group draws, and how many things it has.
    fn group(&self, items: &[DisplayItem]) -> (Bounds, usize) {
        let nothing = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        let (mut bounds, mut count) = (nothing, 0);
        let mut reach = 0.0;
        let everywhere = [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY];
        // Transforms, and what clips in the group leave.
        let mut transforms = vec![(self.transform, everywhere)];
        for item in items {
            let (transform, limit) =
                transforms.last().copied().unwrap_or((Transform::identity(), everywhere));
            let mut add = |rect: [f32; 4], margin: f32| {
                let [x, y, w, h] = rect;
                let rect = [x - margin, y - margin, w + 2.0 * margin, h + 2.0 * margin];
                let shown = intersect(self.device_bounds(transform, rect), limit);
                if !is_empty(shown) {
                    bounds = union(bounds, shown);
                }
                count += 1;
            };
            match &*self.moment.item(item) {
                DisplayItem::Rect { rect, .. }
                | DisplayItem::Border { rect, .. }
                | DisplayItem::Image { rect, .. }
                | DisplayItem::Surface { rect, .. }
                | DisplayItem::Film { rect, .. }
                | DisplayItem::Gradient { rect, .. }
                | DisplayItem::Drawing { rect, .. } => add(*rect, 1.0),
                DisplayItem::Shadow { shape, edge, blur, inset, .. } => {
                    if *inset {
                        add(edge.0, 1.0)
                    } else {
                        add(shape.0, 1.5 * blur + 1.0)
                    }
                }
                DisplayItem::Line { rect, .. } => add(*rect, 2.0 * rect[3] + 4.0),
                DisplayItem::Text { shaped, origin: [x, y], size, blur, .. } => {
                    add([*x, *y, shaped.width, 0.0], text_reach(shaped, *size, blur.unwrap_or(0.0)));
                }
                // Working out where a path goes is not worth it.
                DisplayItem::Path { .. } => {
                    bounds = union(bounds, intersect(self.whole(), limit));
                    count += 2;
                }
                DisplayItem::PushTransform([a, b, c, d, e, f]) => {
                    let next = transform.pre_concat(Transform::from_row(*a, *b, *c, *d, *e, *f));
                    transforms.push((next, limit));
                }
                DisplayItem::PushFixed => transforms.push((self.unscrolled, limit)),
                DisplayItem::PushShift(shift) => {
                    transforms.push((self.shifted(transform, shift, false), limit))
                }
                DisplayItem::PushUnshift(shift) => {
                    transforms.push((self.shifted(transform, shift, true), limit))
                }
                DisplayItem::PushClip { rect, .. } => {
                    // Edges may be moved to whole pixels.
                    let [left, top, right, bottom] = self.device_bounds(transform, *rect);
                    let clip = [left - 1.0, top - 1.0, right + 1.0, bottom + 1.0];
                    transforms.push((transform, intersect(limit, clip)));
                }
                DisplayItem::PushClipText(_)
                | DisplayItem::PushClipPath { .. }
                | DisplayItem::PushMask(_)
                | DisplayItem::PushBlend(_)
                | DisplayItem::PushLive(..)
                | DisplayItem::PushOpacity(_) => transforms.push((transform, limit)),
                DisplayItem::PushFilters(filters) => {
                    reach += filter::reach(filters, transform.sx.hypot(transform.ky));
                    // Even one thing looks different with its shadow.
                    count += 2;
                    transforms.push((transform, limit));
                }
                DisplayItem::PushEffects(effects) => {
                    add(effects.bounds(), 1.0);
                    count += 1;
                    transforms.push((transform, limit));
                }
                DisplayItem::Backdrop { rect, .. } => {
                    add(*rect, 1.0);
                    count += 1;
                }
                DisplayItem::Embedded(..) => {}
                DisplayItem::Pop => {
                    transforms.pop();
                    if transforms.is_empty() {
                        break;
                    }
                }
            }
        }
        let [left, top, right, bottom] = bounds;
        ([left - reach, top - reach, right + reach, bottom + reach], count)
    }

    pub fn pop(&mut self) {
        match self.undo.pop() {
            Some(Undo::Clip) => _ = self.clips.pop(),
            Some(Undo::Transform(transform)) => self.transform = transform,
            Some(Undo::Alpha(alpha)) => self.alpha = alpha,
            Some(Undo::Layer) => {
                let Some(mut layer) = self.layers.pop() else { return };
                self.alpha = layer.alpha;
                let mut paint = PixmapPaint { opacity: layer.alpha, ..PixmapPaint::default() };
                match &layer.effect {
                    Effect::Opacity(opacity) => paint.opacity *= opacity,
                    Effect::Blend(mode) => paint.blend_mode = blend_mode(*mode),
                    Effect::Mask(mask) => layer.pixmap.apply_mask(mask),
                }
                let draw = |target: &mut PixmapMut, left, top| {
                    let (x, y) = (layer.left - left, layer.top - top);
                    if paint.blend_mode == tiny_skia::BlendMode::SourceOver {
                        return put_over(target, &layer.pixmap, [x, y], EVERYTHING, paint.opacity, None);
                    }
                    crate::effects::blend::draw(target, &layer.pixmap, [x, y], &paint, None);
                };
                match self.layers.last_mut() {
                    Some(below) => draw(&mut below.pixmap.as_mut(), below.left, below.top),
                    None => draw(&mut self.base, 0, 0),
                }
            }
            None => {}
        }
    }

    // Drawing.

    pub fn paint(&self, color: Color, anti_alias: bool) -> Paint<'static> {
        let mut paint = Paint { anti_alias, ..Paint::default() };
        let alpha = (f32::from(color.a) * self.alpha).round() as u8;
        paint.set_color_rgba8(color.r, color.g, color.b, alpha);
        paint
    }

    /// Fills a rectangle of whole device pixels.
    pub fn fill_rect(&mut self, bounds: Bounds, paint: &Paint) {
        let rectangular = self.clips.iter().all(|clip| clip.shape.is_none());
        let bounds = if rectangular { intersect(bounds, self.visible()) } else { bounds };
        self.draw(bounds, |target, [x, y], mask| {
            let [left, top, right, bottom] = bounds;
            if let Some(rect) = Rect::from_ltrb(left - x, top - y, right - x, bottom - y) {
                target.fill_rect(rect, paint, Transform::identity(), mask);
            }
        });
    }

    /// Draws a picture whose top left corner is at a device pixel.
    pub fn draw_pixmap(&mut self, pixmap: &Pixmap, at: [i32; 2]) {
        self.draw_part(pixmap, at, [f32::MIN, f32::MIN, f32::MAX, f32::MAX]);
    }

    /// Draws what is within `part` of a picture, which are whole device pixels.
    pub fn draw_part(&mut self, pixmap: &Pixmap, [left, top]: [i32; 2], part: Bounds) {
        let (x, y) = (left as f32, top as f32);
        let whole = [x, y, x + pixmap.width() as f32, y + pixmap.height() as f32];
        let (mut bounds, opacity) = (intersect(whole, part), self.alpha);
        if self.clips.iter().all(|clip| clip.shape.is_none()) {
            bounds = intersect(bounds, self.visible());
        }
        self.draw(bounds, |target, [x, y], mask| {
            let [x, y] = [x as i32, y as i32];
            let part =
                [bounds[0] as i32 - x, bounds[1] as i32 - y, bounds[2] as i32 - x, bounds[3] as i32 - y];
            put_over(target, pixmap, [left - x, top - y], part, opacity, mask);
        });
    }

    /// Fills the pixels of `mask`, whose top left corner is at a device pixel.
    pub fn fill_mask(&mut self, mask: &Mask, at: [u32; 2], color: Color) {
        let Some(mut pixmap) = Pixmap::new(mask.width(), mask.height()) else { return };
        let part = |channel: u8, alpha: u16| ((u16::from(channel) * alpha + 127) / 255) as u8;
        for (pixel, cover) in pixmap.pixels_mut().iter_mut().zip(mask.data()) {
            if *cover == 0 {
                continue;
            }
            let alpha = (u16::from(color.a) * u16::from(*cover) + 127) / 255;
            let [r, g, b] = [color.r, color.g, color.b].map(|channel| part(channel, alpha));
            *pixel = PremultipliedColorU8::from_rgba(r, g, b, alpha as u8).unwrap_or(*pixel);
        }
        self.draw_pixmap(&pixmap, at.map(|n| n as i32));
    }

    /// Fills an area with what `shader` makes for a mapping from the shader's
    /// coordinates. `transform` applies to both the area and the shader.
    pub fn fill_shader<'s>(
        &mut self,
        [left, top, right, bottom]: Bounds,
        transform: Transform,
        shader: impl FnOnce(f32) -> Option<Shader<'s>>,
    ) {
        let Some(rect) = Rect::from_ltrb(left, top, right, bottom) else { return };
        let Some(shader) = shader(self.alpha) else { return };
        let bounds = self.device_bounds(transform, [left, top, right - left, bottom - top]);
        let paint = Paint { shader, anti_alias: !transform.is_identity(), ..Paint::default() };
        let path = PathBuilder::from_rect(rect);
        if self.is_large(&path, transform, 0.0) {
            return self.fill_large(path.transform(transform), &paint, FillRule::Winding, transform);
        }
        self.draw(bounds, |target, [x, y], mask| {
            target.fill_path(&path, &paint, FillRule::Winding, transform.post_translate(-x, -y), mask);
        });
    }

    pub fn fill_path(&mut self, path: &Path, paint: &Paint, rule: FillRule, transform: Transform) {
        let b = path.bounds();
        let rect = [b.left(), b.top(), b.width(), b.height()];
        // Edges may touch the pixels around them.
        let [left, top, right, bottom] = self.device_bounds(transform, rect);
        let bounds = [left - 1.0, top - 1.0, right + 1.0, bottom + 1.0];
        if !self.shows(bounds) {
            return;
        }
        if self.is_large(path, transform, 0.0) {
            return self.fill_large(path.clone().transform(transform), paint, rule, transform);
        }
        self.draw(bounds, |target, [x, y], mask| {
            target.fill_path(path, paint, rule, transform.post_translate(-x, -y), mask);
        });
    }

    pub fn stroke_path(&mut self, path: &Path, paint: &Paint, stroke: &Stroke, transform: Transform) {
        // Strokes reach outside their path by an amount that depends on joins.
        if self.is_large(path, transform, stroke.width * stroke.miter_limit.max(1.0)) {
            let scale = PathStroker::compute_resolution_scale(&transform);
            // Dashes are as long as the line is wide, or longer.
            let dash = stroke.dash.as_ref().map(|dash| (dash, stroke.width));
            let outline = trim::stroked(path, stroke, dash, scale);
            let outline = outline.and_then(|outline| outline.transform(transform));
            return self.fill_large(outline, paint, FillRule::Winding, transform);
        }
        // Thin lines are drawn fast, but their corners are not exact.
        let t = &transform;
        let is_thin = stroke.width * t.sx.abs().max(t.sy.abs()) <= 1.0;
        if is_thin && t.kx == 0.0 && t.ky == 0.0 && stroke.dash.is_none() && is_angular(path) {
            let scale = PathStroker::compute_resolution_scale(&transform);
            if let Some(outline) = trim::stroked(path, stroke, None, scale) {
                return self.fill_path(&outline, paint, FillRule::Winding, transform);
            }
        }
        self.draw(self.whole(), |target, [x, y], mask| {
            target.stroke_path(path, paint, stroke, transform.post_translate(-x, -y), mask);
        });
    }

    /// Whether a path, with this much around it, has to be cut.
    fn is_large(&self, path: &Path, transform: Transform, around: f32) -> bool {
        let b = path.bounds();
        let size = [b.width() + 2.0 * around, b.height() + 2.0 * around];
        let bounds = self.device_bounds(transform, [b.left() - around, b.top() - around, size[0], size[1]]);
        !bounds.iter().all(|n| n.abs() <= trim::LIMIT)
    }

    /// Fills an outline in device pixels. `transform` is for the paint.
    fn fill_large(&mut self, outline: Option<Path>, paint: &Paint, rule: FillRule, transform: Transform) {
        let [_, _, width, height] = self.whole();
        let Some(outline) = outline else { return };
        let Some(outline) = trim::trimmed(&outline, width as u32, height as u32) else { return };
        let mut paint = paint.clone();
        paint.shader.transform(transform);
        self.draw(self.whole(), |target, [x, y], mask| {
            target.fill_path(&outline, &paint, rule, Transform::from_translate(-x, -y), mask);
        });
    }

    /// Calls `draw` with the current layer, its position, and a mask if one is
    /// needed for what is within `bounds`.
    fn draw(&mut self, bounds: Bounds, draw: impl FnOnce(&mut PixmapMut, [f32; 2], Option<&Mask>)) {
        if is_empty(intersect(bounds, self.visible())) {
            return;
        }
        let masked = self.clips.last().is_some_and(|c| !contains(c.clear, intersect(bounds, self.whole())));
        if masked {
            self.prepare_mask();
        }
        let mask = self.clips.last().and_then(|clip| clip.mask.as_ref()).filter(|_| masked);
        let mask = mask.map(|(_, mask)| &**mask);
        match self.layers.last_mut() {
            Some(layer) => {
                draw(&mut layer.pixmap.as_mut(), [layer.left as f32, layer.top as f32], mask);
            }
            None => draw(&mut self.base, [0.0, 0.0], mask),
        }
    }

    fn prepare_mask(&mut self) {
        let area = match self.layers.last() {
            Some(l) => [l.left, l.top, l.pixmap.width() as i32, l.pixmap.height() as i32],
            None => [0, 0, self.base.width() as i32, self.base.height() as i32],
        };
        let Some(last) = self.clips.last() else { return };
        if last.mask.as_ref().is_some_and(|(owner, _)| *owner == area) {
            return;
        }
        let bounds = last.bounds;
        let shapes = || self.clips.iter().filter_map(|clip| clip.shape.as_ref());
        let known = self.masks.iter().position(|known| {
            known.area == area && known.bounds == bounds && known.shapes.iter().eq(shapes())
        });
        let known = match known {
            Some(index) => self.masks.remove(index),
            None => {
                let shapes: Vec<_> = shapes().cloned().collect();
                let Some(mask) = self.make_mask(area, bounds, &shapes) else { return };
                KnownMask { area, bounds, shapes, mask: Rc::new(mask) }
            }
        };
        if let Some(last) = self.clips.last_mut() {
            last.mask = Some((area, known.mask.clone()));
        }
        if self.masks.len() >= MAX_MASKS {
            self.masks.remove(0);
        }
        self.masks.push(known);
    }

    fn make_mask(
        &self,
        [left, top, width, height]: [i32; 4],
        bounds: Bounds,
        shapes: &[Shape],
    ) -> Option<Mask> {
        let mut mask = Mask::new(width as u32, height as u32)?;
        // Only what the clips leave takes any work.
        let within = |at: f32, corner: i32, size: i32| (at as i32).saturating_sub(corner).clamp(0, size);
        let across = [within(bounds[0].floor(), left, width), within(bounds[2].ceil(), left, width)];
        let down = [within(bounds[1].floor(), top, height), within(bounds[3].ceil(), top, height)];
        if across[0] >= across[1] || down[0] >= down[1] {
            return Some(mask);
        }
        let mut part = Mask::new((across[1] - across[0]) as u32, (down[1] - down[0]) as u32)?;
        part.data_mut().fill(255);
        let shift = Transform::from_translate(-(left + across[0]) as f32, -(top + down[0]) as f32);
        let [_, _, right, bottom] = self.whole();
        for (paths, rule) in shapes {
            let mut shape = Mask::new(part.width(), part.height())?;
            for path in paths {
                if let Some(path) = trim::trimmed(path, right as u32, bottom as u32) {
                    shape.fill_path(&path, *rule, true, shift);
                }
            }
            for (cover, own) in part.data_mut().iter_mut().zip(shape.data()) {
                // The same as dividing by 255 and rounding.
                let both = u16::from(*cover) * u16::from(*own) + 128;
                *cover = ((both + (both >> 8)) >> 8) as u8;
            }
        }
        let [start, end] = across.map(|at| at as usize);
        let rows = mask.data_mut().chunks_exact_mut(width as usize).skip(down[0] as usize);
        for (row, part) in rows.zip(part.data().chunks_exact(end - start)) {
            row[start..end].copy_from_slice(part);
        }
        Some(mask)
    }
}

fn blend_mode(mode: BlendMode) -> tiny_skia::BlendMode {
    use tiny_skia::BlendMode as Skia;
    match mode {
        BlendMode::Normal => Skia::SourceOver,
        BlendMode::Multiply => Skia::Multiply,
        BlendMode::Screen => Skia::Screen,
        BlendMode::Overlay => Skia::Overlay,
        BlendMode::Darken => Skia::Darken,
        BlendMode::Lighten => Skia::Lighten,
        BlendMode::ColorDodge => Skia::ColorDodge,
        BlendMode::ColorBurn => Skia::ColorBurn,
        BlendMode::HardLight => Skia::HardLight,
        BlendMode::SoftLight => Skia::SoftLight,
        BlendMode::Difference => Skia::Difference,
        BlendMode::Exclusion => Skia::Exclusion,
        BlendMode::Hue => Skia::Hue,
        BlendMode::Saturation => Skia::Saturation,
        BlendMode::Color => Skia::Color,
        BlendMode::Luminosity => Skia::Luminosity,
        BlendMode::PlusLighter => Skia::Plus,
    }
}

const EVERYTHING: [i32; 4] = [0, 0, i32::MAX, i32::MAX];

/// Draws `part` of a picture over another, pixel for pixel, where both are in
/// pixels of the target. Most pixels are either solid or not there at all.
fn put_over(
    target: &mut PixmapMut,
    picture: &Pixmap,
    [x, y]: [i32; 2],
    part: [i32; 4],
    opacity: f32,
    mask: Option<&Mask>,
) {
    let [across, down] = [target.width(), target.height()].map(|side| side as i32);
    let (left, right) = (x.max(part[0]).max(0), (x + picture.width() as i32).min(part[2]).min(across));
    let (top, bottom) = (y.max(part[1]).max(0), (y + picture.height() as i32).min(part[3]).min(down));
    if left >= right {
        return;
    }
    let (stride, own) = (across as usize * 4, picture.width() as usize * 4);
    let (first, length) = ((left - x) as usize * 4, (right - left) as usize * 4);
    for row in top..bottom {
        let from = &picture.data()[(row - y) as usize * own + first..][..length];
        let start = row as usize * stride + left as usize * 4;
        let to = &mut target.data_mut()[start..][..length];
        let (to, from) = (to.as_chunks_mut::<4>().0, from.as_chunks::<4>().0);
        if mask.is_none() && opacity >= 1.0 {
            mix_all(to, from);
            continue;
        }
        let pixels = to.iter_mut().zip(from);
        match mask {
            None => pixels.for_each(|(to, from)| mix(to, *from, opacity)),
            Some(mask) => {
                let covers = &mask.data()[start / 4..][..length / 4];
                for ((to, from), cover) in pixels.zip(covers) {
                    match cover {
                        0 => {}
                        255 => mix(to, *from, opacity),
                        cover => mix(to, *from, opacity * f32::from(*cover) / 255.0),
                    }
                }
            }
        }
    }
}

/// Puts premultiplied pixels over others. Several go at once, as neighbors are
/// often all solid or all clear, and processors are good at that.
fn mix_all(to: &mut [[u8; 4]], from: &[[u8; 4]]) {
    let (to, last_to) = to.as_chunks_mut::<8>();
    let (from, last_from) = from.as_chunks::<8>();
    for (to, from) in to.iter_mut().zip(from) {
        let (most, least) =
            from.iter().fold((0, 255), |(most, least), pixel| (most | pixel[3], least & pixel[3]));
        if most == 0 {
            continue;
        }
        if least == 255 {
            *to = *from;
            continue;
        }
        for (to, from) in to.iter_mut().zip(from) {
            let rest = 255 - u16::from(from[3]);
            for (to, from) in to.iter_mut().zip(from) {
                // The same as dividing by 255 and rounding.
                let left = u16::from(*to) * rest + 128;
                *to = from.saturating_add(((left + (left >> 8)) >> 8) as u8);
            }
        }
    }
    last_to.iter_mut().zip(last_from).for_each(|(to, from)| mix(to, *from, 1.0));
}

/// Puts a premultiplied pixel over another one.
#[inline(always)]
fn mix(to: &mut [u8; 4], from: [u8; 4], opacity: f32) {
    match from[3] {
        0 => {}
        alpha if opacity < 1.0 => {
            let rest = 1.0 - f32::from(alpha) * opacity / 255.0;
            for (to, from) in to.iter_mut().zip(from) {
                *to = (f32::from(from) * opacity + f32::from(*to) * rest + 0.5) as u8;
            }
        }
        255 => *to = from,
        alpha => {
            let rest = 255 - u16::from(alpha);
            for (to, from) in to.iter_mut().zip(from) {
                *to = from.saturating_add(((u16::from(*to) * rest + 127) / 255) as u8);
            }
        }
    }
}

/// Whether a path is a few lines that go across and down, like a box.
fn is_angular(path: &Path) -> bool {
    let mut last = tiny_skia::Point::zero();
    path.len() <= 12
        && path.segments().all(|segment| match segment {
            PathSegment::MoveTo(to) => {
                last = to;
                true
            }
            PathSegment::LineTo(to) => {
                let is_straight = last.x == to.x || last.y == to.y;
                last = to;
                is_straight
            }
            PathSegment::Close => true,
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_whose_blur_does_not_show_have_no_region() {
        let mut picture = Pixmap::new(100, 100).unwrap();
        let canvas = Canvas::new(picture.as_mut(), 1.0, [0.0; 2], Default::default());
        let region = |x: f32| {
            let color = Color { r: 0, g: 0, b: 0, a: 255 };
            let rect = DisplayItem::Rect { rect: [x, 40.0, 10.0, 10.0], radii: Radii::default(), color };
            canvas.group_region(&[rect], 30.0)
        };
        // It ends at 111 with the edges of the rectangle, and 30 further left.
        assert_eq!(region(100.0), Some([69.0, 9.0, 130.0, 81.0]));
        assert!(region(129.0).is_some());
        // What is blurred could be seen from there, but not the blur.
        assert_eq!(region(140.0), None);
        assert_eq!(region(-60.0), None);
    }

    #[test]
    fn many_pixels_mix_like_one() {
        for alpha in 0..=255 {
            let from: Vec<[u8; 4]> =
                (0..21).map(|index| [alpha / 3, alpha, (index * 5).min(alpha), alpha]).collect();
            for color in 0..=255 {
                let mut many = vec![[color, 255 - color, 7, color]; 21];
                let mut one = many.clone();
                mix_all(&mut many, &from);
                one.iter_mut().zip(&from).for_each(|(to, from)| mix(to, *from, 1.0));
                assert_eq!(many, one, "{alpha} over {color}");
            }
        }
    }

    #[test]
    fn layers_mix_like_the_rasterizer() {
        let mut picture = Pixmap::new(256, 16).unwrap();
        for (index, pixel) in picture.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let alpha = (index % 256) as u32;
            let part = |n: u32| (alpha * n / 16) as u8;
            *pixel = [part(index as u32 / 256), part(7), part(16), alpha as u8];
        }
        for opacity in [1.0, 0.75, 0.3] {
            let mut expected = Pixmap::new(256, 16).unwrap();
            expected.fill(tiny_skia::Color::from_rgba8(20, 130, 240, 200));
            let mut mixed = expected.clone();
            let paint = PixmapPaint { opacity, ..PixmapPaint::default() };
            let mut mask = Mask::new(256, 16).unwrap();
            for (index, cover) in mask.data_mut().iter_mut().enumerate() {
                *cover = [0, 255, 100][index / 7 % 3];
            }
            for mask in [None, Some(&mask)] {
                expected.draw_pixmap(3, -2, picture.as_ref(), &paint, Transform::identity(), mask);
                put_over(&mut mixed.as_mut(), &picture, [3, -2], EVERYTHING, opacity, mask);
                let most = expected.data().iter().zip(mixed.data()).map(|(a, b)| a.abs_diff(*b)).max();
                assert!(most <= Some(2), "{opacity}: {most:?}");
            }
        }
    }

    #[test]
    fn edges_of_clips_cover_as_much_as_those_of_shapes() {
        let rect = Rect::from_ltrb(4.5, 6.25, 20.5, 30.75).unwrap();
        let turned = Transform::from_rotate_at(30.0, 20.0, 20.0);
        let paths = [PathBuilder::from_rect(rect), PathBuilder::from_circle(20.0, 20.0, 9.5).unwrap()];
        for path in paths.iter().flat_map(|path| [path.clone(), path.clone().transform(turned).unwrap()]) {
            let draw = |is_clip: bool| {
                let mut target = Pixmap::new(40, 40).unwrap();
                target.fill(tiny_skia::Color::WHITE);
                let mut canvas = Canvas::new(target.as_mut(), 1.0, [0.0; 2], Arc::default());
                let paint = canvas.paint(Color::BLACK, true);
                if is_clip {
                    canvas.push_clip_path(path.clone(), FillRule::Winding);
                    canvas.fill_rect([0.0, 0.0, 40.0, 40.0], &paint);
                } else {
                    canvas.fill_path(&path, &paint, FillRule::Winding, Transform::identity());
                }
                target
            };
            let (clip, shape) = (draw(true), draw(false));
            let far = clip.data().iter().zip(shape.data()).filter(|(a, b)| a.abs_diff(**b) > 1);
            assert_eq!(far.count(), 0, "{path:?}");
        }
    }

    #[test]
    fn paths_of_a_clip_that_share_pixels_look_like_drawn_ones() {
        let rect = |left, right| PathBuilder::from_rect(Rect::from_ltrb(left, 2.0, right, 8.0).unwrap());
        // Both cover half of the pixels at 5.
        let paths = vec![rect(1.0, 5.5), rect(5.5, 9.0)];
        let draw = |is_clip: bool| {
            let mut target = Pixmap::new(10, 10).unwrap();
            target.fill(tiny_skia::Color::WHITE);
            let mut canvas = Canvas::new(target.as_mut(), 1.0, [0.0; 2], Arc::default());
            let paint = canvas.paint(Color::BLACK, true);
            if is_clip {
                canvas.push_clip_paths(paths.clone(), FillRule::Winding);
                canvas.fill_rect([0.0, 0.0, 10.0, 10.0], &paint);
            } else {
                for path in &paths {
                    canvas.fill_path(path, &paint, FillRule::Winding, Transform::identity());
                }
            }
            target
        };
        let (clip, drawn) = (draw(true), draw(false));
        assert_eq!(clip.data(), drawn.data());
        assert!((60..=68).contains(&clip.pixel(5, 5).unwrap().red()));
    }

    #[test]
    fn layers_in_the_same_clip_have_masks_of_their_own() {
        // As cards that fade in one after another within a rounded box.
        let layers = [[2.0, 2.0, 30.0, 8.0], [0.0, 10.0, 12.0, 40.0], [28.0, 12.0, 40.0, 40.0]];
        let mut picture = Pixmap::new(40, 40).unwrap();
        picture.fill(tiny_skia::Color::BLACK);
        let draw = |is_shared: bool| {
            let mut target = Pixmap::new(40, 40).unwrap();
            let mut canvas = Canvas::new(target.as_mut(), 1.0, [0.0; 2], Arc::default());
            let clip = |canvas: &mut Canvas| canvas.push_clip([0.0, 0.0, 40.0, 40.0], Radii::round(20.0));
            clip(&mut canvas);
            for layer in layers {
                if !is_shared {
                    canvas.pop();
                    clip(&mut canvas);
                }
                assert!(canvas.push_layer(layer, Effect::Opacity(0.5)));
                canvas.draw_pixmap(&picture, [0, 0]);
                canvas.pop();
            }
            target
        };
        assert!(draw(true) == draw(false));
    }
}
