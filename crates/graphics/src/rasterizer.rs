use crate::brush::matrix;
use crate::canvas::{self, Bounds, Canvas, intersect};
use crate::damage::{self, Damage};
use crate::display_list::text_reach;
use crate::effects::Effects;
use crate::filter::{self, Edge};
use crate::kept::{Kept, Place};
use crate::line;
use crate::painted;
use crate::shadow::blurred;
use crate::shapes::{Border, rounded};
use crate::stroke;
use crate::thick;
use crate::{
    Bitmap, Brush, DisplayItem, DisplayList, Gradient, MaskLayer, Moment, Radii, Scene, Stroke, TextRun,
    Tiling,
};
use spook_css::background::Composite;
use spook_css::decoration::LineStyle;
use spook_css::filter::Filter;
use spook_css::{BorderStyle, Color};
use spook_media::Picture;
use spook_text::{ColorGlyph, FaceId, Glyphs, Layer, OutlineCommand, ShapedText, Step, Tint};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Instant;
use tiny_skia::{
    FillRule, FilterQuality, IntSize, Mask, Paint, Path, PathBuilder, Pattern, Pixmap, PixmapMut, SpreadMode,
    Transform,
};

/// The stack of threads that help.
const HELPER_STACK: usize = 64 << 20;
/// The size up to which glyphs are fitted to pixels.
const MAX_FITTED: f32 = 100.0;
const MAX_CACHED_GLYPHS: usize = 20_000;
/// The most glyphs with colors that are kept. Most of them are pictures.
const MAX_COLORED: usize = 512;
/// The most pictures of glyphs that are kept.
const MAX_PAINTED: usize = 1000;
/// How many bytes of pixels each of these two keeps, and one more picture.
const MAX_PICTURE_BYTES: usize = 32 << 20;
/// How many pixels there are in an em of those at most.
const MAX_PAINTED_SIZE: f32 = 512.0;
/// How deep filters can be nested.
const MAX_DEPTH: usize = 16;
/// The most copies of a picture that are drawn one by one.
const MAX_COPIES: usize = 100_000;
/// The longest side of a repeated drawing, in device pixels.
const MAX_DRAWING: f32 = 2048.0;
/// What a box hides of its shadow is left out if it is at least this wide and
/// high, in device pixels.
const LEAST_HIDDEN: f32 = 32.0;
/// The most that shadows are blurred, in device pixels.
const MAX_DEVIATION: f32 = 500.0;

/// Draws display lists on the CPU. Keeps glyph outlines between frames.
#[derive(Default)]
pub struct Rasterizer {
    /// Counts what was drawn.
    frame: u64,
    /// How many pixels of the last frame were drawn, and not kept.
    drawn: u64,
    /// Nothing if the last frame was drawn or moved as a whole.
    changed: Option<Vec<[u32; 4]>>,
    /// Those for other threads.
    helpers: Vec<Self>,
    source: Glyphs,
    /// Of the scene that is being drawn.
    moment: Arc<Moment>,
    /// Whether something else is more urgent, and whether the last frame was not
    /// finished because of that.
    stop: Option<Arc<AtomicBool>>,
    was_stopped: bool,
    /// Pictures of earlier frames, if there will be more of them.
    kept: Option<Arc<Kept>>,
    /// Whether one of those is being drawn. What is in there needs none.
    is_keeping: bool,
    /// By face, glyph, the size that they are for if it matters, and how much
    /// thicker they are in ems.
    glyphs: HashMap<(FaceId, u32, Option<u32>, u32), Option<Path>>,
    /// Whether text looks as on macOS.
    like_mac: bool,
    /// Those with colors of their own.
    colored: HashMap<(FaceId, u32), Option<Arc<Colored>>>,
    colored_bytes: usize,
    /// What those looked like that take the longest.
    painted: HashMap<PaintedKey, Option<Arc<painted::Picture>>>,
    painted_bytes: usize,
}

/// A glyph, how many pixels are in an em, and the color of the text.
type PaintedKey = (FaceId, u32, u32, [u8; 3]);

/// A glyph with colors of its own, in ems.
enum Colored {
    /// `None` is the color of the text, which is multiplied by the alpha.
    Layers(Vec<(Path, Tint)>),
    Painted(Vec<Step>, [f32; 4]),
    Picture(Bitmap, [f32; 4]),
}

impl Rasterizer {
    /// Draws text of the fonts that `source` is from.
    pub fn new(source: Glyphs) -> Self {
        Self { source, like_mac: cfg!(target_os = "macos"), ..Self::default() }
    }

    /// Whether to draw text as macOS does, where letters are thicker and stay
    /// between pixels, or as Linux does. By default it is that of the system.
    pub fn like_mac(mut self, like_mac: bool) -> Self {
        self.like_mac = like_mac;
        self.helpers =
            std::mem::take(&mut self.helpers).into_iter().map(|own| own.like_mac(like_mac)).collect();
        self
    }

    /// One that draws on this many threads. Curves at the edges of what each of
    /// them draws can look very slightly different.
    pub fn on_threads(self, count: usize) -> Self {
        let (kept, like_mac) = (&self.kept, self.like_mac);
        let helper = || Self { kept: kept.clone(), like_mac, ..Self::new(self.source.clone()) };
        let helpers = (1..count).map(|_| helper()).collect();
        Self { helpers, ..self }
    }

    /// One that keeps pictures of what takes long to draw, for many frames of
    /// the same page. Colors can differ very slightly from those drawn once.
    pub fn for_frames(self) -> Self {
        let kept = Some(Arc::<Kept>::default());
        let helpers = self.helpers.into_iter().map(|helper| Self { kept: kept.clone(), ..helper }).collect();
        Self { kept, helpers, ..self }
    }

    /// When to call [`Self::end_unused`], if anything is kept.
    pub fn kept_until(&self) -> Option<Instant> {
        self.kept.as_ref()?.end()
    }

    /// Lets go of what was not needed for a while by then.
    pub fn end_unused(&self, by: Instant) {
        if let Some(kept) = &self.kept {
            kept.end_unused(by);
        }
    }

    /// One for the same fonts that remembers nothing.
    pub fn fresh(&self) -> Self {
        let new = Self::new(self.source.clone()).like_mac(self.like_mac).on_threads(self.helpers.len() + 1);
        if self.kept.is_some() { new.for_frames() } else { new }
    }

    /// Frames are not finished once this is set, if there are several threads. What
    /// was in their pixels stays there then.
    pub fn stop_if(&mut self, stop: Option<Arc<AtomicBool>>) {
        self.stop = stop;
    }

    /// Whether that happened to the last frame.
    pub fn was_stopped(&self) -> bool {
        self.was_stopped
    }

    /// How many pixels of the last frame were new.
    pub fn drawn(&self) -> u64 {
        self.drawn
    }

    /// The parts of the last frame that [`Self::redraw`] changed, as `[left, top,
    /// width, height]`. Nothing if it may be everything.
    pub fn changed(&self) -> Option<&[[u32; 4]]> {
        self.changed.as_deref()
    }

    /// `pixels` is tightly packed RGBA, and `scale` is device pixels per CSS
    /// pixel. Returns false if the buffer has the wrong size.
    pub fn draw(&mut self, scene: &Scene, pixels: &mut [u8], width: u32, height: u32, scale: f32) -> bool {
        self.changed = None;
        if !self.helpers.is_empty() && pixels.len() == width as usize * height as usize * 4 {
            let all = Damage { by: [0; 2], still: Vec::new(), parts: vec![[0, 0, width, height]] };
            self.parts(scene, &all, pixels, width, scale);
            return width > 0 && height > 0;
        }
        let Some(target) = PixmapMut::from_bytes(pixels, width, height) else { return false };
        self.begin();
        self.drawn = u64::from(width) * u64::from(height);
        self.moment = scene.moment.clone().into();
        self.part(scene, target, scale, [0; 2]);
        self.moment = Arc::default();
        true
    }

    /// The same as [`Self::draw`] if `pixels` has `old` from the same scale.
    /// What only moved since then is not drawn again.
    pub fn redraw(
        &mut self,
        old: &Scene,
        scene: &Scene,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        scale: f32,
    ) -> bool {
        let is_whole = pixels.len() == width as usize * height as usize * 4;
        let damage =
            is_whole.then(|| damage::between(old, scene, scale, [width, height], &self.source)).flatten();
        let Some(damage) = damage else {
            return self.draw(scene, pixels, width, height, scale);
        };
        self.parts(scene, &damage, pixels, width, scale);
        let is_finished = !self.was_stopped && damage.by == [0; 2];
        self.changed = is_finished.then_some(damage.parts);
        true
    }

    /// Where two scenes look different, as `[left, top, width, height]`, unless
    /// that is nearly everywhere.
    pub fn difference(
        &self,
        old: &Scene,
        new: &Scene,
        [width, height]: [u32; 2],
        scale: f32,
    ) -> Option<Vec<[u32; 4]>> {
        damage::between(old, new, scale, [width, height], &self.source)
            .filter(|damage| damage.by == [0; 2])
            .map(|damage| damage.parts)
    }

    /// Whether two scenes surely look the same.
    pub fn is_same(&self, old: &Scene, new: &Scene, [width, height]: [u32; 2], scale: f32) -> bool {
        self.difference(old, new, [width, height], scale).is_some_and(|parts| parts.is_empty())
    }

    fn begin(&mut self) {
        self.was_stopped = false;
        self.frame += 1;
        if let Some(kept) = &self.kept {
            kept.begin();
        }
    }

    /// Moves what is there, draws parts of a scene and puts them where they belong.
    fn parts(&mut self, scene: &Scene, damage: &Damage, pixels: &mut [u8], width: u32, scale: f32) {
        let Damage { by, still, parts } = damage;
        let scroll = |pixels: &mut [u8]| {
            let width = width.max(1) as usize;
            let rows = |[left, top, across, down]: [u32; 4]| {
                (top..top + down).map(move |y| {
                    let start = (y as usize * width + left as usize) * 4;
                    start..start + across as usize * 4
                })
            };
            let kept: Vec<Vec<u8>> = still
                .iter()
                .map(|part| rows(*part).flat_map(|row| &pixels[row]).copied().collect())
                .collect();
            let height = pixels.len() / 4 / width;
            damage::scroll(pixels, [width as u32, height as u32], *by);
            for (part, kept) in still.iter().zip(kept) {
                let across = part[2] as usize * 4;
                rows(*part)
                    .zip(kept.chunks_exact(across))
                    .for_each(|(row, kept)| pixels[row].copy_from_slice(kept));
            }
        };
        if parts.is_empty() {
            // This does not count as a frame, or else pictures of what changes
            // now and then would be forgotten before they are of use.
            (self.drawn, self.was_stopped) = (0, false);
            return scroll(pixels);
        }
        self.begin();
        self.drawn = parts.iter().map(|[_, _, width, height]| u64::from(*width) * u64::from(*height)).sum();
        let moment: Arc<Moment> = scene.moment.clone().into();
        let put = |pixels: &mut [u8], [left, top, across, _]: [u32; 4], part: &Pixmap| {
            let length = across as usize * 4;
            for (index, row) in part.data().chunks_exact(length).enumerate() {
                let start = ((top as usize + index) * width as usize + left as usize) * 4;
                pixels[start..start + length].copy_from_slice(row);
            }
        };
        let bands = match self.helpers.len() {
            0 => parts.clone(),
            _ => damage::bands(parts, &damage::backdrops(scene, scale)),
        };
        if self.helpers.is_empty() || bands.len() < 2 {
            scroll(pixels);
            for band in bands {
                if let Some(part) = self.band(scene, &moment, band, scale) {
                    put(pixels, band, &part);
                }
            }
            return;
        }
        let (frame, next) = (self.frame, AtomicUsize::new(0));
        let mut helpers = std::mem::take(&mut self.helpers);
        let stop = self.stop.clone();
        let is_stopped = || stop.as_ref().is_some_and(|stop| stop.load(Ordering::Relaxed));
        let work = |rasterizer: &mut Self, done: Sender<([u32; 4], Pixmap)>| {
            rasterizer.frame = frame;
            while !is_stopped()
                && let Some(band) = bands.get(next.fetch_add(1, Ordering::Relaxed))
            {
                if let Some(part) = rasterizer.band(scene, &moment, *band, scale) {
                    // Whoever waits for it is there until the end.
                    let _ = done.send((*band, part));
                }
            }
        };
        let drawn: Vec<_> = std::thread::scope(|scope| {
            let (done, drawn) = channel();
            for helper in &mut helpers {
                let (work, done) = (&work, done.clone());
                // Groups can be nested deeply.
                let thread = std::thread::Builder::new().stack_size(HELPER_STACK);
                // The others do the work of one that does not start.
                let _ = thread.spawn_scoped(scope, move || work(helper, done));
            }
            work(self, done);
            drawn.into_iter().collect()
        });
        self.helpers = helpers;
        if drawn.len() < bands.len() && is_stopped() {
            self.was_stopped = true;
            return;
        }
        scroll(pixels);
        for (band, part) in drawn {
            put(pixels, band, &part);
        }
    }

    fn band(
        &mut self,
        scene: &Scene,
        moment: &Arc<Moment>,
        [left, top, width, height]: [u32; 4],
        scale: f32,
    ) -> Option<Pixmap> {
        let mut part = Pixmap::new(width, height)?;
        self.moment = moment.clone();
        self.part(scene, part.as_mut(), scale, [left, top]);
        self.moment = Arc::default();
        Some(part)
    }

    /// Draws as much of a scene as fits on `target`, whose corner is at these
    /// pixels.
    fn part(&mut self, scene: &Scene, mut target: PixmapMut, scale: f32, corner: [u32; 2]) {
        target.fill(tiny_skia::Color::WHITE);
        let mut canvas = Canvas::part(target, scale, scene.scroll, self.moment.clone(), corner);
        let paint = canvas.paint(scene.background, false);
        canvas.fill_rect(canvas.whole(), &paint);
        self.items(&mut canvas, &scene.list.items, scene.list.reaches());
        canvas.stay();
        self.items(&mut canvas, &scene.over.items, scene.over.reaches());
    }

    /// Draws `list` over nothing, as a picture of its own.
    pub fn picture(&mut self, list: &DisplayList, width: u32, height: u32) -> Option<Bitmap> {
        let mut picture = Pixmap::new(width, height)?;
        self.items(
            &mut Canvas::new(picture.as_mut(), 1.0, [0.0; 2], self.moment.clone()),
            &list.items,
            list.reaches(),
        );
        Some(Bitmap::of(picture))
    }

    /// Draws some items as a picture of their own, and says where its corner is.
    /// `transform` is from their units to its pixels, of which only those up to
    /// `size` matter.
    pub fn piece(
        &mut self,
        items: &[DisplayItem],
        transform: Transform,
        size: [f32; 2],
    ) -> Option<(Bitmap, [f32; 2])> {
        self.small_piece(items, items, transform, size, f32::INFINITY)
            .map(|(piece, at)| (Bitmap::of(piece), at))
    }

    /// The same as plain pixels, unless there would be more than `most`. Those are
    /// only where `bounds` draw something.
    pub(crate) fn small_piece(
        &mut self,
        items: &[DisplayItem],
        bounds: &[DisplayItem],
        transform: Transform,
        size: [f32; 2],
        most: f32,
    ) -> Option<(Pixmap, [f32; 2])> {
        let mut nothing = Pixmap::new(1, 1)?;
        let mut canvas = Canvas::new(nothing.as_mut(), 1.0, [0.0; 2], self.moment.clone());
        canvas.transform = transform;
        let [left, top, right, bottom] = canvas.reach_of(bounds, size)?;
        if (right - left) * (bottom - top) > most {
            return None;
        }
        let mut picture = Pixmap::new((right - left) as u32, (bottom - top) as u32)?;
        self.items(&mut canvas.apart(picture.as_mut(), [left, top]), items, &[]);
        Some((picture, [left, top]))
    }

    /// The parts of a line that are not in the way of letters.
    pub fn line_parts(&mut self, rect: [f32; 4], skip: Option<&TextRun>) -> Vec<[f32; 4]> {
        let gaps = skip.map(|skip| self.crossings(skip, rect));
        line::parts(rect, &gaps.unwrap_or_default())
    }

    /// The glyphs that this draws.
    pub fn glyphs(&self) -> &Glyphs {
        &self.source
    }

    /// `reaches` are those of the list, if known.
    fn items(&mut self, canvas: &mut Canvas, items: &[DisplayItem], reaches: &[Option<[f32; 2]>]) {
        let mut index = 0;
        while let Some(item) = items.get(index) {
            if index % DisplayList::STEP == 0
                && let Some(Some([top, bottom])) = reaches.get(index / DisplayList::STEP)
                && canvas.is_upright()
            {
                let [_, above, _, below] = canvas.visible();
                // Edges move to whole pixels.
                if canvas.device(0.0, *bottom)[1] + 2.0 < above || canvas.device(0.0, *top)[1] - 2.0 > below {
                    index += DisplayList::STEP;
                    continue;
                }
            }
            index += 1;
            let now = self.moment.item(item);
            match &*now {
                DisplayItem::Rect { rect, radii, color } => draw_rect(canvas, *rect, *radii, *color),
                DisplayItem::Border { rect, radii, widths, colors, styles } => {
                    draw_border(canvas, *rect, *radii, *widths, *colors, *styles);
                }
                DisplayItem::Path { path, transform, fill, even_odd, stroke } => {
                    // Making the path takes longer than finding out where it is.
                    if damage::drawn(item, canvas.transform).is_some_and(|bounds| !canvas.shows(bounds)) {
                        continue;
                    }
                    let Some(path) = self::path(path) else { continue };
                    let transform = canvas.transform.pre_concat(matrix(*transform));
                    if let Some(brush) = fill {
                        let rule = if *even_odd { FillRule::EvenOdd } else { FillRule::Winding };
                        self.brush(canvas, brush, transform, |canvas, paint| {
                            canvas.fill_path(&path, paint, rule, transform);
                        });
                    }
                    if let Some(Stroke { brush, shape }) = stroke {
                        let shape = stroke::shape(shape);
                        self.brush(canvas, brush, transform, |canvas, paint| {
                            canvas.stroke_path(&path, paint, &shape, transform);
                        });
                    }
                }
                DisplayItem::Image { bitmap, rect, tiling } => {
                    if let Some(place) = Placement::new(canvas, *rect, tiling) {
                        let [width, height] = place.size;
                        let scale = (width / bitmap.width()).max(height / bitmap.height());
                        // Those that keep their pixels need no smaller copies.
                        if tiling.is_sharp {
                            place.fill(canvas, bitmap.level(1.0));
                            continue;
                        }
                        match place.whole_size().and_then(|size| bitmap.scaled(size, self.frame)) {
                            Some(picture) => place.fill(canvas, &picture),
                            None => place.fill(canvas, bitmap.level(scale)),
                        }
                    }
                }
                DisplayItem::Surface { surface, rect, is_sharp } => {
                    let tiling = Tiling { is_sharp: *is_sharp, ..Tiling::once(*rect) };
                    if let Some(place) = Placement::new(canvas, *rect, &tiling)
                        && let Some(pixels) = self.moment.surface(surface).pixels()
                    {
                        place.fill(canvas, &pixels);
                    }
                }
                DisplayItem::Film { screen, rect } => {
                    if let Some(picture) = self.moment.picture(screen) {
                        draw_film(canvas, &picture, *rect);
                    }
                }
                DisplayItem::Gradient { gradient, rect, tiling } => {
                    if !self.keeps(canvas, &items[index - 1..index], None) {
                        draw_gradient(canvas, gradient, *rect, tiling);
                    }
                }
                DisplayItem::Drawing { items, rect, tiling } => {
                    self.drawing(canvas, items, *rect, tiling);
                }
                DisplayItem::Line { rect, style, color, skip } => {
                    let transform = canvas.transform;
                    for part in self.line_parts(*rect, skip.as_ref()) {
                        if *style == LineStyle::Solid {
                            draw_rect(canvas, part, Radii::default(), *color);
                        } else {
                            line::draw(canvas, transform, part, *style, *color);
                        }
                    }
                }
                DisplayItem::Shadow { shape, edge, color, blur, inset } => {
                    for part in shadow_parts(canvas, *shape, *edge, *blur, *inset) {
                        if !self.keeps(canvas, &items[index - 1..index], Some(part)) {
                            draw_shadow(canvas, part, *shape, *edge, (*color, *blur, *inset));
                        }
                    }
                }
                DisplayItem::PushClip { rect, radii } => canvas.push_clip(*rect, *radii),
                DisplayItem::PushClipPath { path: outline, even_odd } => {
                    let rule = if *even_odd { FillRule::EvenOdd } else { FillRule::Winding };
                    match path(outline).and_then(|path| path.transform(canvas.transform)) {
                        Some(path) => canvas.push_clip_path(path, rule),
                        None => canvas.push_clip_all(),
                    }
                }
                DisplayItem::PushClipText(runs) => self.clip_text(canvas, runs),
                DisplayItem::PushOpacity(opacity) => {
                    canvas.push_opacity(*opacity, &items[index..]);
                }
                DisplayItem::PushMask(_)
                    if self.keeps(
                        canvas,
                        &items[index - 1..(index + group(&items[index..]) + 1).min(items.len())],
                        None,
                    ) =>
                {
                    index += group(&items[index..]) + 1;
                }
                DisplayItem::PushMask(layers) => {
                    let transform = canvas.transform;
                    canvas.push_mask(&items[index..], |corner, size| {
                        self.mask(layers, transform, corner, size)
                    });
                }
                DisplayItem::PushBlend(mode) => canvas.push_blend(*mode, &items[index..]),
                DisplayItem::PushFilters(filters) => {
                    let length = group(&items[index..]);
                    let end = (index + length + 1).min(items.len());
                    if !self.keeps(canvas, &items[index - 1..end], None) {
                        self.filtered(canvas, &items[index..index + length], filters);
                    }
                    index += length + 1;
                }
                DisplayItem::PushEffects(effects) => {
                    let length = group(&items[index..]);
                    self.effects(canvas, &items[index..index + length], effects);
                    index += length + 1;
                }
                DisplayItem::Backdrop { rect, radii, filters, groups, own } => {
                    if let Some((picture, at)) = self.backdrop(canvas, *rect, (filters, groups), *own) {
                        canvas.push_clip(*rect, *radii);
                        canvas.draw_pixmap(&picture, at);
                        canvas.pop();
                    }
                }
                DisplayItem::PushTransform(transform) => canvas.push_transform(*transform),
                DisplayItem::PushFixed => canvas.push_fixed(),
                DisplayItem::PushShift(shift) => canvas.push_shift(shift, false),
                DisplayItem::PushUnshift(shift) => canvas.push_shift(shift, true),
                DisplayItem::Embedded(..) | DisplayItem::PushLive(..) => {}
                DisplayItem::Pop => canvas.pop(),
                DisplayItem::Text { shaped, origin, size, color, blur } => {
                    self.text(canvas, shaped, *origin, *size, *color, *blur);
                }
            }
        }
    }

    /// Draws items, or a part of them, from a picture of theirs, which is made if
    /// they were there before. Returns whether that is possible.
    fn keeps(&mut self, canvas: &mut Canvas, items: &[DisplayItem], part: Option<Bounds>) -> bool {
        let Some(kept) = self.kept.as_ref().filter(|_| !self.is_keeping && canvas.depth < MAX_DEPTH) else {
            return false;
        };
        let Some(Place { bounds: [left, top, right, bottom], picture }) =
            kept.find(canvas, &self.moment, items, part)
        else {
            return false;
        };
        let picture = picture.get_or_init(|| {
            let mut picture = Pixmap::new((right - left) as u32, (bottom - top) as u32)?;
            let mut inner = canvas.apart(picture.as_mut(), [left, top]);
            self.is_keeping = true;
            self.items(&mut inner, items, &[]);
            self.is_keeping = false;
            Some(picture)
        });
        if let Some(picture) = picture {
            canvas.draw_pixmap(picture, [left as i32, top as i32]);
        }
        picture.is_some()
    }

    /// What is behind a rectangle, with filters, and where that is:
    /// <https://drafts.fxtf.org/filter-effects-2/#BackdropFilterProperty>
    fn backdrop(
        &mut self,
        canvas: &Canvas,
        rect: [f32; 4],
        (filters, groups): (&[Filter<f32>], &[DisplayItem]),
        own: usize,
    ) -> Option<(Pixmap, [i32; 2])> {
        let b = canvas.outline(rect, Radii::default())?.bounds();
        let (picture, at) = canvas.backdrop([b.left(), b.top(), b.right(), b.bottom()], own)?;
        if groups.is_empty() {
            return Some((filter::apply(picture, filters, canvas.transform, Edge::Mirror), at));
        }
        if canvas.depth >= MAX_DEPTH {
            return None;
        }
        // The filters get it as a picture, which is where it was.
        let t = canvas.transform.invert()?;
        let (width, height) = (picture.width(), picture.height());
        let place = [at[0] as f32, at[1] as f32, width as f32, height as f32];
        let bitmap = Arc::new(Bitmap::of(picture));
        let mut items = groups.to_vec();
        items.push(DisplayItem::PushTransform([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty]));
        items.push(DisplayItem::Image { bitmap, rect: place, tiling: Tiling::once(place) });
        items.extend((0..=groups.len()).map(|_| DisplayItem::Pop));
        let mut result = Pixmap::new(width, height)?;
        let mut inner = canvas.apart(result.as_mut(), [place[0], place[1]]);
        self.items(&mut inner, &items, &[]);
        Some((result, at))
    }

    /// Draws a group by itself, applies filters, and adds the result.
    fn filtered(&mut self, canvas: &mut Canvas, items: &[DisplayItem], filters: &[Filter<f32>]) {
        if canvas.depth >= MAX_DEPTH {
            return;
        }
        let transform = canvas.transform;
        let reach = filter::reach(filters, device_scale(canvas));
        let Some([left, top, right, bottom]) = canvas.group_region(items, reach) else { return };
        let Some(mut picture) = Pixmap::new((right - left) as u32, (bottom - top) as u32) else { return };
        let mut inner = canvas.apart(picture.as_mut(), [left, top]);
        let mut items = items;
        if let [DisplayItem::Backdrop { rect, radii, filters, groups, own }, rest @ ..] = items {
            // That is behind this group, but the filters apply to it as well.
            if let Some((backdrop, [x, y])) = self.backdrop(canvas, *rect, (filters, groups), *own) {
                let at = [x - left as i32, y - top as i32];
                inner.push_clip(*rect, *radii);
                inner.draw_pixmap(&backdrop, at);
                inner.pop();
            }
            items = rest;
        }
        self.items(&mut inner, items, &[]);
        let picture = filter::apply(picture, filters, transform, Edge::Nothing);
        canvas.draw_pixmap(&picture, [left as i32, top as i32]);
    }

    /// The same for filters of several steps. These only work on pictures that
    /// are upright, so a group that is turned is turned afterwards.
    fn effects(&mut self, canvas: &mut Canvas, items: &[DisplayItem], effects: &Effects) {
        let [x, y, width, height] = effects.bounds();
        let transform = canvas.transform;
        let is_empty = effects.steps.is_empty() || width <= 0.0 || height <= 0.0;
        if canvas.depth >= MAX_DEPTH
            || is_empty
            || !canvas.shows(canvas.device_bounds(transform, effects.bounds()))
        {
            return;
        }
        if canvas.is_upright() {
            let [mut left, mut top, mut right, mut bottom] =
                canvas.device_bounds(transform, effects.bounds());
            if let Some(reach) = effects.reach() {
                let reach = reach * transform.sx.max(transform.sy) + 2.0;
                let seen = canvas.visible();
                (left, top) = (left.max(seen[0] - reach), top.max(seen[1] - reach));
                (right, bottom) = (right.min(seen[2] + reach), bottom.min(seen[3] + reach));
            }
            let (left, top) = (left.floor(), top.floor());
            let size = [right.ceil() - left, bottom.ceil() - top];
            if size[0] * size[1] < canvas::MAX_AREA {
                let inside = transform.post_translate(-left, -top);
                if let Some(picture) = self.apart(canvas.depth, items, effects, size, inside) {
                    canvas.draw_pixmap(&picture, [left as i32, top as i32]);
                }
                return;
            }
        }
        let scale = (transform.sx * transform.sy - transform.kx * transform.ky).abs().sqrt();
        let scale = scale.min((canvas::MAX_AREA / 2.0 / (width * height)).sqrt());
        let size = [(width * scale).ceil(), (height * scale).ceil()];
        let inside = Transform::from_translate(-x, -y).post_scale(scale, scale);
        if let Some(picture) = self.apart(canvas.depth, items, effects, size, inside) {
            let rect = [x, y, size[0] / scale, size[1] / scale];
            if let Some(place) = Placement::new(canvas, rect, &Tiling::once(rect)) {
                place.fill(canvas, &picture);
            }
        }
    }

    /// Draws a group into a picture of its own and applies effects.
    fn apart(
        &mut self,
        depth: usize,
        items: &[DisplayItem],
        effects: &Effects,
        [width, height]: [f32; 2],
        transform: Transform,
    ) -> Option<Pixmap> {
        let mut draw = |items: &[DisplayItem], transform: Transform| {
            let mut picture = Pixmap::new(width as u32, height as u32)?;
            let mut inner = Canvas::new(picture.as_mut(), 1.0, [0.0; 2], self.moment.clone());
            inner.transform = transform;
            inner.depth = depth + 1;
            self.items(&mut inner, items, &[]);
            Some(picture)
        };
        let source = draw(items, transform)?;
        effects.apply(&source, transform, |items| {
            draw(items, transform.pre_translate(effects.origin[0], effects.origin[1]))
        })
    }

    /// Draws a small drawing once and copies the result.
    fn drawing(&mut self, canvas: &mut Canvas, items: &[DisplayItem], rect: [f32; 4], tiling: &Tiling) {
        let Some(place) = Placement::new(canvas, rect, tiling) else { return };
        let [width, height] = place.size.map(|side| side.ceil().clamp(1.0, MAX_DRAWING));
        let Some(mut pixmap) = Pixmap::new(width as u32, height as u32) else { return };
        let mut inner = Canvas::new(pixmap.as_mut(), 1.0, [0.0; 2], self.moment.clone());
        inner.transform = Transform::from_scale(width / tiling.tile[2], height / tiling.tile[3]);
        self.items(&mut inner, items, &[]);
        place.fill(canvas, &pixmap);
    }

    /// Calls `draw` with a paint for a path that has this transform.
    fn brush(
        &mut self,
        canvas: &mut Canvas,
        brush: &Brush,
        transform: Transform,
        draw: impl FnOnce(&mut Canvas, &Paint),
    ) {
        match brush {
            Brush::Color(color) => {
                let paint = canvas.paint(*color, true);
                draw(canvas, &paint);
            }
            Brush::Gradient(gradient) => {
                let Some(shader) = gradient.shader(canvas.alpha()) else { return };
                draw(canvas, &Paint { shader, anti_alias: true, ..Paint::default() });
            }
            Brush::Pattern(pattern) => {
                if canvas.depth >= MAX_DEPTH {
                    return;
                }
                let [x, y, width, height] = pattern.tile;
                let own = matrix(pattern.transform);
                let whole = transform.pre_concat(own);
                let sides = [width * whole.sx.hypot(whole.ky), height * whole.kx.hypot(whole.sy)];
                if !sides.iter().all(|side| *side > 0.0 && side.is_finite()) {
                    return;
                }
                let [across, down] = sides.map(|side| side.round().clamp(1.0, MAX_DRAWING));
                let Some(mut pixmap) = Pixmap::new(across as u32, down as u32) else { return };
                let mut inner = Canvas::new(pixmap.as_mut(), 1.0, [0.0; 2], self.moment.clone());
                inner.depth = canvas.depth + 1;
                let (sx, sy) = (across / width, down / height);
                inner.transform = Transform::from_row(sx, 0.0, 0.0, sy, -x * sx, -y * sy);
                self.items(&mut inner, &pattern.items, &[]);
                // Pixels are only kept as they are if they line up.
                let exact = whole.kx == 0.0
                    && whole.ky == 0.0
                    && [sides[0] - across, sides[1] - down].iter().all(|rest| rest.abs() < 1e-3)
                    && canvas.device(0.0, 0.0).iter().all(|n| n.fract() == 0.0);
                let quality = if exact { FilterQuality::Nearest } else { FilterQuality::Bilinear };
                let place = own.pre_concat(Transform::from_row(1.0 / sx, 0.0, 0.0, 1.0 / sy, x, y));
                let alpha = canvas.alpha() * pattern.opacity;
                let shader = Pattern::new(pixmap.as_ref(), SpreadMode::Repeat, quality, alpha, place);
                draw(canvas, &Paint { shader, anti_alias: true, ..Paint::default() });
            }
        }
    }

    /// Draws masks for an area whose top left corner is a point in device
    /// pixels: <https://drafts.fxtf.org/css-masking/#the-mask-composite>
    fn mask(
        &mut self,
        layers: &[MaskLayer],
        transform: Transform,
        [left, top]: [i32; 2],
        [width, height]: [u32; 2],
    ) -> Option<Mask> {
        let mut result = Mask::new(width, height)?;
        for (index, layer) in layers.iter().enumerate().rev() {
            let mut pixmap = Pixmap::new(width, height)?;
            let mut canvas = Canvas::new(pixmap.as_mut(), 1.0, [0.0; 2], self.moment.clone());
            canvas.transform = transform.post_translate(-left as f32, -top as f32);
            self.items(&mut canvas, &layer.items, &[]);
            let mut mask = Mask::new(width, height)?;
            for (value, pixel) in mask.data_mut().iter_mut().zip(pixmap.pixels()) {
                let [red, green, blue] = [pixel.red(), pixel.green(), pixel.blue()].map(f32::from);
                *value = match layer.luminance {
                    true => (red * 0.2126 + green * 0.7152 + blue * 0.0722).round() as u8,
                    false => pixel.alpha(),
                };
            }
            if index + 1 == layers.len() {
                result = mask;
                continue;
            }
            for (below, above) in result.data_mut().iter_mut().zip(mask.data()) {
                let (a, b) = (u32::from(*above), u32::from(*below));
                let value = match layer.composite {
                    Composite::Add => 255 * a + b * (255 - a),
                    Composite::Subtract => a * (255 - b),
                    Composite::Intersect => a * b,
                    Composite::Exclude => a * (255 - b) + b * (255 - a),
                };
                *below = ((value + 127) / 255) as u8;
            }
        }
        Some(result)
    }

    /// The size in pixels that outlines of glyphs get fitted to, if they do.
    fn fitted(&self, canvas: &Canvas, size: f32) -> Option<f32> {
        let t = canvas.transform;
        let pixels = (size * t.sy).abs();
        let is_fitted = canvas.is_upright() && !self.like_mac && t.sx == t.sy;
        // Large glyphs have no use for it.
        (is_fitted && (4.0..=MAX_FITTED).contains(&pixels)).then_some(pixels)
    }

    /// Makes the letters of a text the clip for what follows. They have the same
    /// outlines as letters that are drawn, and stay apart as those do.
    fn clip_text(&mut self, canvas: &mut Canvas, runs: &[TextRun]) {
        let mut letters = Vec::new();
        for TextRun { shaped, origin, size } in runs {
            let t = canvas.transform;
            for run in &shaped.runs {
                let size = size * run.scale;
                let em = em(t, size, run.upright);
                let is_thick = self.like_mac && !shaped.is_thin;
                let growth =
                    if is_thick { thick::growth(Color::BLACK, size * device_scale(canvas)) } else { 0.0 };
                let pixels = self.fitted(canvas, size);
                for glyph in &run.glyphs {
                    let [x, y] = canvas.device(origin[0] + glyph.x, origin[1] + glyph.y);
                    let y = if canvas.is_upright() { y.round() } else { y };
                    let outline = self
                        .glyphs
                        .entry((run.face, glyph.id, pixels.map(f32::to_bits), growth.to_bits()))
                        .or_insert_with(|| {
                            path(&thick::grown(self.source.outline_for(run.face, glyph.id, pixels)?, growth))
                        });
                    let place = Transform { tx: x, ty: y, ..em };
                    letters.extend(outline.clone().and_then(|outline| outline.transform(place)));
                }
            }
        }
        canvas.push_clip_paths(letters, FillRule::Winding);
    }

    fn colored(&mut self, face: FaceId, glyph: u32) -> Option<Arc<Colored>> {
        let load = || {
            Some(Arc::new(match self.source.color_glyph(face, glyph)? {
                ColorGlyph::Layers(layers) => {
                    let layer = |layer: &Layer| Some((path(&layer.outline)?, layer.tint));
                    Colored::Layers(layers.iter().filter_map(layer).collect())
                }
                ColorGlyph::Painted(steps, area) => Colored::Painted(steps, area),
                ColorGlyph::Picture(data, place) => Colored::Picture(Bitmap::decode(&data)?, place),
            }))
        };
        if let Some(known) = self.colored.get(&(face, glyph)) {
            return known.clone();
        }
        let new = load();
        if self.colored.len() >= MAX_COLORED || self.colored_bytes > MAX_PICTURE_BYTES {
            self.colored.clear();
            self.colored_bytes = 0;
        }
        if let Some(Colored::Picture(bitmap, _)) = new.as_deref() {
            self.colored_bytes += (bitmap.width() * bitmap.height()) as usize * 4;
        }
        self.colored.insert((face, glyph), new.clone());
        new
    }

    /// Draws a glyph that starts at a point. `color` is that of the text, whose
    /// alpha applies to all colors.
    fn draw_colored(
        &mut self,
        canvas: &mut Canvas,
        glyph: &Colored,
        id: (FaceId, u32),
        [x, y]: [f32; 2],
        size: f32,
        color: Color,
    ) {
        let own = canvas.replace_alpha(canvas.alpha() * f32::from(color.a) / 255.0);
        let color = Color { a: 255, ..color };
        match glyph {
            Colored::Layers(layers) => {
                let place = canvas.transform.pre_translate(x, y).pre_scale(size, size);
                for (outline, tint) in layers {
                    let fill = tint.color.unwrap_or(color);
                    let fill = Color { a: (f32::from(fill.a) * tint.alpha).round() as u8, ..fill };
                    let paint = canvas.paint(fill, true);
                    canvas.fill_path(outline, &paint, FillRule::Winding, place);
                }
            }
            Colored::Painted(steps, area) => {
                // Pictures of it are made for the size that they are shown in,
                // as far as there is one.
                let pixels = (size * device_scale(canvas)).min(MAX_PAINTED_SIZE);
                if self.painted.len() >= MAX_PAINTED || self.painted_bytes > MAX_PICTURE_BYTES {
                    self.painted.clear();
                    self.painted_bytes = 0;
                }
                let key = (id.0, id.1, pixels.to_bits(), [color.r, color.g, color.b]);
                let picture = self.painted.entry(key).or_insert_with(|| {
                    let new = painted::paint(steps, *area, pixels, color)?;
                    self.painted_bytes += new.0.data().len();
                    Some(Arc::new(new))
                });
                if let Some((picture, [left, top])) = picture.as_deref() {
                    let is_plain = canvas.is_upright() && canvas.transform.sx == canvas.transform.sy;
                    let [across, down] = canvas.device(x, y).map(f32::round);
                    if is_plain && pixels < MAX_PAINTED_SIZE && across.abs().max(down.abs()) < 1e6 {
                        canvas.draw_pixmap(picture, [across as i32 + left, down as i32 + top]);
                    } else {
                        let scale = size / pixels;
                        let place = canvas.transform.pre_translate(x, y).pre_scale(scale, scale);
                        let place = place.pre_translate(*left as f32, *top as f32);
                        let whole = [0.0, 0.0, picture.width() as f32, picture.height() as f32];
                        canvas.fill_shader(whole, place, |alpha| {
                            let quality = FilterQuality::Bilinear;
                            let own = Transform::identity();
                            Some(Pattern::new(picture.as_ref(), SpreadMode::Pad, quality, alpha, own))
                        });
                    }
                }
            }
            Colored::Picture(bitmap, [left, top, width, height]) => {
                let rect = [x + left * size, y + top * size, width * size, height * size];
                if let Some(place) = Placement::new(canvas, rect, &Tiling::once(rect)) {
                    let [width, height] = place.size;
                    let scale = (width / bitmap.width()).max(height / bitmap.height());
                    place.fill(canvas, bitmap.level(scale));
                }
            }
        }
        canvas.replace_alpha(own);
    }

    /// Where letters cross a line.
    fn crossings(&mut self, text: &TextRun, [_, y, _, thickness]: [f32; 4]) -> Vec<[f32; 2]> {
        let TextRun { shaped, origin, size } = text;
        let mut found = Vec::new();
        for run in shaped.runs.iter().filter(|run| !run.upright) {
            let size = size * run.scale;
            for glyph in &run.glyphs {
                let outline = self
                    .glyphs
                    .entry((run.face, glyph.id, None, 0))
                    .or_insert_with(|| path(&self.source.outline(run.face, glyph.id)?));
                let Some(outline) = outline else { continue };
                let [left, baseline] = [origin[0] + glyph.x, origin[1] + glyph.y];
                let band = [y - baseline, y + thickness - baseline].map(|y| y / size);
                if let Some([start, end]) = line::crossing(outline, band) {
                    let room = thickness.clamp(1.0, 13.0);
                    found.push([left + start * size - room, left + end * size + room]);
                }
            }
        }
        found
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        canvas: &mut Canvas,
        shaped: &ShapedText,
        origin: [f32; 2],
        size: f32,
        color: Color,
        shadow: Option<f32>,
    ) {
        let blur = shadow.unwrap_or(0.0);
        if self.glyphs.len() > MAX_CACHED_GLYPHS {
            self.glyphs.clear();
            self.colored.clear();
            self.colored_bytes = 0;
        }
        let upright = canvas.is_upright();
        if upright {
            let [_, baseline] = canvas.device(origin[0], origin[1]);
            let reach = text_reach(shaped, size, blur) * canvas.transform.sy;
            let [_, top, _, bottom] = canvas.visible();
            if baseline + reach < top || baseline - reach > bottom {
                return;
            }
        }
        let paint = canvas.paint(color, true);
        let t = canvas.transform;
        let mut soft = Vec::new();
        for run in &shaped.runs {
            let size = size * run.scale;
            let em = em(t, size, run.upright);
            let pixels = self.fitted(canvas, size);
            let is_thick = self.like_mac && !shaped.is_thin && blur == 0.0;
            let growth = if is_thick { thick::growth(color, size * device_scale(canvas)) } else { 0.0 };
            let has_colors = self.source.has_colors(run.face);
            for glyph in &run.glyphs {
                if has_colors && let Some(colored) = self.colored(run.face, glyph.id) {
                    let at = [origin[0] + glyph.x, origin[1] + glyph.y];
                    match &*colored {
                        Colored::Layers(layers) if shadow.is_some() => {
                            let place = t.pre_translate(at[0], at[1]).pre_scale(size, size);
                            soft.extend(layers.iter().map(|(outline, ..)| (outline.clone(), place)));
                        }
                        // Known gap: pictures have no shadow.
                        Colored::Picture(..) | Colored::Painted(..) if shadow.is_some() => {}
                        colored if run.upright => {
                            let quarter = Transform::from_row(0.0, -1.0, 1.0, 0.0, 0.0, 0.0);
                            canvas.transform = t.pre_translate(at[0], at[1]).pre_concat(quarter);
                            self.draw_colored(canvas, colored, (run.face, glyph.id), [0.0; 2], size, color);
                            canvas.transform = t;
                        }
                        colored => {
                            self.draw_colored(canvas, colored, (run.face, glyph.id), at, size, color);
                        }
                    }
                    continue;
                }
                let outline = self
                    .glyphs
                    .entry((run.face, glyph.id, pixels.map(f32::to_bits), growth.to_bits()))
                    .or_insert_with(|| {
                        path(&thick::grown(self.source.outline_for(run.face, glyph.id, pixels)?, growth))
                    });
                let Some(outline) = outline else { continue };
                let [x, y] = canvas.device(origin[0] + glyph.x, origin[1] + glyph.y);
                // Whole-pixel baselines keep a line of text evenly sharp.
                let y = if upright { y.round() } else { y };
                let place = Transform { tx: x, ty: y, ..em };
                if blur > 0.0 {
                    soft.push((outline.clone(), place));
                } else {
                    canvas.fill_path(outline, &paint, FillRule::Winding, place);
                }
            }
        }
        if let Some(first) = soft.first() {
            let deviation = blur / 2.0 * device_scale(canvas);
            let mut area = [first.1.tx, first.1.ty, first.1.tx, first.1.ty];
            for (_, place) in &soft {
                area[0] = area[0].min(place.tx);
                area[1] = area[1].min(place.ty);
                area[2] = area[2].max(place.tx);
                area[3] = area[3].max(place.ty);
            }
            let reach = 2.0 * size * device_scale(canvas) + 3.0 * deviation;
            let area = [area[0] - reach, area[1] - reach, area[2] + reach, area[3] + reach];
            let Some(region) = canvas.region(area) else { return };
            if let Some(mask) = blurred(&soft, deviation, region, None) {
                canvas.fill_mask(&mask, [region[0], region[1]], color);
            }
        }
    }
}

/// From the units of a glyph to pixels, except for its place. Glyphs that are
/// upright in a vertical line lie on their left side in the line itself.
fn em(t: Transform, size: f32, upright: bool) -> Transform {
    let [x, y] = [[t.sx * size, t.ky * size], [t.kx * size, t.sy * size]];
    match upright {
        true => Transform::from_row(-y[0], -y[1], x[0], x[1], 0.0, 0.0),
        false => Transform::from_row(x[0], x[1], y[0], y[1], 0.0, 0.0),
    }
}

pub fn path(outline: &[OutlineCommand]) -> Option<Path> {
    let mut builder = PathBuilder::new();
    for command in outline {
        match *command {
            OutlineCommand::Move([x, y]) => builder.move_to(x, y),
            OutlineCommand::Line([x, y]) => builder.line_to(x, y),
            OutlineCommand::Quad([cx, cy], [x, y]) => builder.quad_to(cx, cy, x, y),
            OutlineCommand::Cubic([ax, ay], [bx, by], [x, y]) => builder.cubic_to(ax, ay, bx, by, x, y),
            OutlineCommand::Close => builder.close(),
        }
    }
    builder.finish()
}

/// How many items there are before the end of a group.
pub fn group(items: &[DisplayItem]) -> usize {
    let mut depth = 0;
    let end = items.iter().position(|item| {
        match item {
            DisplayItem::Pop if depth == 0 => return true,
            DisplayItem::Pop => depth -= 1,
            _ if item.is_push() => depth += 1,
            _ => {}
        }
        false
    });
    end.unwrap_or(items.len())
}

fn draw_rect(canvas: &mut Canvas, rect: [f32; 4], radii: Radii, color: Color) {
    let mut builder = PathBuilder::new();
    if canvas.is_upright() {
        let bounds = canvas.snap(rect);
        if !canvas.shows(bounds) {
            return;
        }
        if radii == Radii::default() {
            let paint = canvas.paint(color, false);
            canvas.fill_rect(bounds, &paint);
            return;
        }
        rounded(&mut builder, bounds, device_radii(canvas, radii));
    } else {
        let [x, y, width, height] = rect;
        rounded(&mut builder, [x, y, x + width, y + height], radii);
    }
    let transform = if canvas.is_upright() { Transform::identity() } else { canvas.transform };
    if let Some(path) = builder.finish() {
        let paint = canvas.paint(color, true);
        canvas.fill_path(&path, &paint, FillRule::Winding, transform);
    }
}

/// Device pixels per CSS pixel, roughly if they are not square.
fn device_scale(canvas: &Canvas) -> f32 {
    canvas.transform.sx.hypot(canvas.transform.ky)
}

/// Where copies of a picture go.
struct Placement {
    /// What they fill, and one of them. In device pixels if possible, or else
    /// in the coordinates that `transform` is for.
    area: Bounds,
    tile: Bounds,
    transform: Transform,
    gap: [f32; 2],
    /// Of one copy, in device pixels.
    size: [f32; 2],
    is_sharp: bool,
}

impl Placement {
    /// Returns `None` if nothing shows.
    fn new(canvas: &Canvas, rect: [f32; 4], tiling: &Tiling) -> Option<Self> {
        let (area, tile, transform, gap, scale);
        if canvas.is_upright() {
            area = canvas.snap(rect);
            if !canvas.shows(area) {
                return None;
            }
            tile = canvas.align(tiling.tile);
            transform = Transform::identity();
            gap = [tiling.gap[0] * canvas.transform.sx, tiling.gap[1] * canvas.transform.sy];
            scale = 1.0;
        } else {
            let corners = |[x, y, width, height]: [f32; 4]| [x, y, x + width, y + height];
            (area, tile, transform) = (corners(rect), corners(tiling.tile), canvas.transform);
            gap = tiling.gap;
            scale = device_scale(canvas);
        }
        let size = [(tile[2] - tile[0]) * scale, (tile[3] - tile[1]) * scale];
        let visible = size.iter().all(|side| *side > 0.0 && side.is_finite());
        visible.then_some(Self { area, tile, transform, gap, size, is_sharp: tiling.is_sharp })
    }

    /// The size in pixels of a single copy that mostly shows.
    fn whole_size(&self) -> Option<[u32; 2]> {
        let Self { area, tile, size: [width, height], .. } = *self;
        let is_single = area[0] >= tile[0] && area[1] >= tile[1] && area[2] <= tile[2] && area[3] <= tile[3];
        let shown = (area[2] - area[0]) * (area[3] - area[1]);
        let is_whole = width.fract() == 0.0 && height.fract() == 0.0;
        let is_worth_it = is_single && is_whole && shown * 2.0 >= width * height;
        (self.transform.is_identity() && is_worth_it).then_some([width as u32, height as u32])
    }

    fn fill(&self, canvas: &mut Canvas, picture: &Pixmap) {
        let Self { area, tile, gap, .. } = *self;
        let (width, height) = (tile[2] - tile[0], tile[3] - tile[1]);
        if gap == [0.0; 2] {
            return self.copy(canvas, picture, area, [tile[0], tile[1]]);
        }
        // Only the copies that can show, going by the first one that does.
        let (across, down) = (width + gap[0].max(0.0), height + gap[1].max(0.0));
        let limits = if self.transform.is_identity() { intersect(area, canvas.visible()) } else { area };
        let first = |tile: f32, limit: f32, period: f32| tile + ((limit - tile) / period).floor() * period;
        let (mut y, mut count) = (first(tile[1], limits[1], down), 0);
        while y < limits[3] {
            let mut x = first(tile[0], limits[0], across);
            while x < limits[2] && count < MAX_COPIES {
                let at = if self.transform.is_identity() { [x.round(), y.round()] } else { [x, y] };
                let one = intersect(area, [at[0], at[1], at[0] + width, at[1] + height]);
                self.copy(canvas, picture, one, at);
                (x, count) = (x + across, count + 1);
            }
            if count >= MAX_COPIES {
                return;
            }
            y += down;
        }
    }

    fn copy(&self, canvas: &mut Canvas, picture: &Pixmap, area: Bounds, [mut left, mut top]: [f32; 2]) {
        let (width, height) = (self.tile[2] - self.tile[0], self.tile[3] - self.tile[1]);
        let (sx, sy) = (width / picture.width() as f32, height / picture.height() as f32);
        let exact = self.transform.is_identity() && sx == 1.0 && sy == 1.0;
        let once = area[0] >= left && area[1] >= top && area[2] <= left + width && area[3] <= top + height;
        if exact && once {
            return canvas.draw_part(picture, [left as i32, top as i32], area);
        }
        let is_sharp = exact || self.is_sharp;
        let quality = if is_sharp { FilterQuality::Nearest } else { FilterQuality::Bilinear };
        // Repeating would blend each edge with the opposite one.
        let spread = if once { SpreadMode::Pad } else { SpreadMode::Repeat };
        if !once {
            // Small numbers are more exact.
            left += ((area[0] - left) / width).floor() * width;
            top += ((area[1] - top) / height).floor() * height;
        }
        let place = Transform::from_row(sx, 0.0, 0.0, sy, left, top);
        canvas.fill_shader(area, self.transform, |alpha| {
            Some(Pattern::new(picture.as_ref(), spread, quality, alpha, place))
        });
    }
}

/// Only what shows is brought to the right colors and size.
fn draw_film(canvas: &mut Canvas, picture: &Picture, rect: [f32; 4]) {
    let Some(place) = Placement::new(canvas, rect, &Tiling::once(rect)) else { return };
    if !place.transform.is_identity() {
        let size = IntSize::from_wh(picture.width as u32, picture.height as u32);
        if let Some(pixels) = size.and_then(|size| Pixmap::from_vec(picture.rgba(), size)) {
            place.fill(canvas, &pixels);
        }
        return;
    }
    let [left, top, right, bottom] = place.tile;
    let Some([x, y, width, height]) = canvas.region(place.area) else { return };
    let Some(mut pixels) = Pixmap::new(width, height) else { return };
    let part = |at: u32, start: f32, length: u32| {
        let from = (at as f32 - start).max(0.0) as usize;
        from..from + length as usize
    };
    let shown = [(right - left) as usize, (bottom - top) as usize];
    picture.draw(shown, [part(x, left, width), part(y, top, height)], pixels.data_mut());
    canvas.draw_pixmap(&pixels, [x as i32, y as i32]);
}

fn draw_gradient(canvas: &mut Canvas, gradient: &Gradient, rect: [f32; 4], tiling: &Tiling) {
    let Tiling { tile, gap, .. } = *tiling;
    let Some(outline) = canvas.outline(rect, Radii::default()) else { return };
    let b = outline.bounds();
    let Some(region) = canvas.region([b.left(), b.top(), b.right(), b.bottom()]) else { return };
    let [left, top, width, height] = region;
    let (Some(inverse), Some(mut pixmap)) = (canvas.transform.invert(), Pixmap::new(width, height)) else {
        return;
    };
    let once = |axis: usize| {
        rect[axis] >= tile[axis] && rect[axis] + rect[axis + 2] <= tile[axis] + tile[axis + 2] + 0.01
    };
    let period = [0, 1].map(|axis| (!once(axis)).then(|| tile[axis + 2] + gap[axis]));
    gradient.fill(&mut pixmap, [left as f32, top as f32], inverse, tile, period);
    if canvas.is_upright() {
        canvas.draw_pixmap(&pixmap, [left as i32, top as i32]);
        return;
    }
    let place = Transform::from_translate(left as f32, top as f32);
    let shader = |alpha| Pattern::new(pixmap.as_ref(), SpreadMode::Pad, FilterQuality::Nearest, alpha, place);
    let paint = Paint { shader: shader(canvas.alpha()), ..Paint::default() };
    canvas.fill_path(&outline, &paint, FillRule::Winding, Transform::identity());
}

/// How far a shadow is blurred, in device pixels.
fn shadow_deviation(canvas: &Canvas, blur: f32) -> f32 {
    (blur / 2.0 * device_scale(canvas)).min(MAX_DEVIATION)
}

/// Where a shadow is, in whole device pixels and up to four parts. The box hides
/// the middle, which is most of it if the box is large.
fn shadow_parts(
    canvas: &Canvas,
    shape: ([f32; 4], Radii),
    edge: ([f32; 4], Radii),
    blur: f32,
    inset: bool,
) -> Vec<Bounds> {
    let edges = canvas.outline(edge.0, edge.1);
    let shape = if inset { edges.clone() } else { canvas.outline(shape.0, shape.1) };
    let Some(b) = shape.as_ref().map(Path::bounds) else { return Vec::new() };
    let reach = if inset { 0.0 } else { 3.0 * shadow_deviation(canvas, blur) + 1.0 };
    let area = [
        (b.left() - reach).floor(),
        (b.top() - reach).floor(),
        (b.right() + reach).ceil(),
        (b.bottom() + reach).ceil(),
    ];
    if let Some(b) = edges.as_ref().map(Path::bounds).filter(|_| !inset && canvas.is_upright()) {
        // Between its corners, a box is as wide as it can be.
        let radii = device_radii(canvas, edge.1);
        let [first, second, third, fourth] = [0, 1, 2, 3].map(|at| radii.depth(at));
        let hidden = [
            b.left().ceil(),
            (b.top() + first.max(second)).ceil(),
            b.right().floor(),
            (b.bottom() - third.max(fourth)).floor(),
        ];
        if hidden[2] - hidden[0] >= LEAST_HIDDEN && hidden[3] - hidden[1] >= LEAST_HIDDEN {
            return damage::without(area, hidden).collect();
        }
    }
    vec![area]
}

/// Draws the part of a shadow that is in an area.
fn draw_shadow(
    canvas: &mut Canvas,
    area: Bounds,
    (rect, radii): ([f32; 4], Radii),
    edge: ([f32; 4], Radii),
    (color, blur, inset): (Color, f32, bool),
) {
    let identity = Transform::identity();
    let deviation = shadow_deviation(canvas, blur);
    let shape = canvas.outline(rect, radii);
    let edge = canvas.outline(edge.0, edge.1);
    let Some(region) = canvas.region(area) else { return };
    let [left, top, width, height] = region;
    let shape: Vec<_> = shape.map(|path| (path, identity)).into_iter().collect();
    let Some(mut cover) = Mask::new(width, height) else { return };
    if let Some(edge) = &edge {
        let shift = Transform::from_translate(-(left as f32), -(top as f32));
        cover.fill_path(edge, FillRule::Winding, true, shift);
    }
    // Nothing shows behind the box, which is often most of it.
    let Some(mut mask) = blurred(&shape, deviation, region, (!inset).then_some(&cover)) else { return };
    for (value, inside) in mask.data_mut().iter_mut().zip(cover.data()) {
        let (shadow, shown) = if inset { (255 - *value, *inside) } else { (*value, 255 - inside) };
        *value = ((u16::from(shadow) * u16::from(shown) + 127) / 255) as u8;
    }
    canvas.fill_mask(&mask, [left, top], color);
}

fn device_radii(canvas: &Canvas, radii: Radii) -> Radii {
    radii.scaled([canvas.transform.sx, canvas.transform.sy])
}

fn draw_border(
    canvas: &mut Canvas,
    rect: [f32; 4],
    radii: Radii,
    widths: [f32; 4],
    colors: [Color; 4],
    styles: [BorderStyle; 4],
) {
    if canvas.is_upright() {
        let whole = |w: f32| if w > 0.0 { (w * canvas.transform.sx).round().max(1.0) } else { 0.0 };
        let (outer, radii, widths) = (canvas.snap(rect), device_radii(canvas, radii), widths.map(whole));
        if !canvas.shows(outer) {
            return;
        }
        Border { outer, radii, widths, colors, styles }.draw(canvas, Transform::identity());
    } else {
        let [x, y, width, height] = rect;
        let outer = [x, y, x + width, y + height];
        Border { outer, radii, widths, colors, styles }.draw(canvas, canvas.transform);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GradientLine, Live, Look, LookPart};

    #[test]
    fn what_is_kept_ends_without_another_frame() {
        let color = Color { r: 9, g: 0, b: 0, a: 255 };
        let rect =
            |x, color| DisplayItem::Rect { rect: [x, 10.0, 20.0, 20.0], radii: Radii::default(), color };
        let blur = DisplayItem::PushFilters([Filter::Blur(3.0)].into());
        let mut list = DisplayList::default();
        list.items = vec![blur, rect(10.0, color), DisplayItem::Pop];
        list.finish();
        let scene = Scene::new(Arc::new(list), Color::WHITE, [0.0; 2]);
        let mut rasterizer = Rasterizer::default().for_frames();
        assert_eq!(rasterizer.kept_until(), None);
        let mut pixels = vec![0; 100 * 40 * 4];
        for _ in 0..5 {
            assert!(rasterizer.draw(&scene, &mut pixels, 100, 40, 1.0));
        }
        let count = |rasterizer: &Rasterizer| rasterizer.kept.as_ref().unwrap().count();
        let end = rasterizer.kept_until().unwrap();
        rasterizer.end_unused(end - std::time::Duration::from_secs(5));
        assert_eq!(count(&rasterizer), 1);
        // Then nobody has to come back.
        rasterizer.end_unused(end);
        assert_eq!((count(&rasterizer), rasterizer.kept_until()), (0, None));
    }

    #[test]
    fn few_glyphs_with_colors_are_kept() {
        let mut rasterizer = Rasterizer::default();
        for glyph in 0..5000 {
            assert!(rasterizer.colored(FaceId(0), glyph).is_none());
        }
        assert!(rasterizer.colored.len() <= MAX_COLORED);
    }

    #[test]
    fn large_pictures_of_glyphs_do_not_fill_the_memory() {
        let mut rasterizer = Rasterizer::default();
        let mut pixels = Pixmap::new(8, 8).unwrap();
        let mut canvas = Canvas::new(pixels.as_mut(), 1.0, [0.0; 2], Arc::default());
        let glyph = Colored::Painted(Vec::new(), [0.0, 0.0, 1.0, 1.0]);
        let mut has_started_over = false;
        // Each is a megabyte.
        for r in 0..80 {
            let (before, color) = (rasterizer.painted.len(), Color { r, g: 0, b: 0, a: 255 });
            rasterizer.draw_colored(&mut canvas, &glyph, (FaceId(0), 1), [0.0; 2], 512.0, color);
            let sizes = rasterizer.painted.values().flatten().map(|picture| picture.0.data().len());
            assert_eq!(rasterizer.painted_bytes, sizes.sum::<usize>());
            assert!(rasterizer.painted_bytes < MAX_PICTURE_BYTES + (2 << 20));
            has_started_over |= rasterizer.painted.len() < before;
        }
        assert!(has_started_over);
    }

    #[test]
    fn a_blur_that_is_rarely_drawn_is_kept_as_well() {
        let scene = |colors: [u8; 2]| {
            let rect = |x: f32, r| {
                let color = Color { r, g: 0, b: 0, a: 255 };
                DisplayItem::Rect { rect: [x, 10.0, 20.0, 20.0], radii: Radii::default(), color }
            };
            let mut list = DisplayList::default();
            list.items = vec![
                DisplayItem::PushFilters([Filter::Blur(3.0)].into()),
                rect(10.0, 200),
                DisplayItem::Pop,
                rect(5.0, colors[0]),
                rect(70.0, colors[1]),
            ];
            list.finish();
            Scene::new(Arc::new(list), Color::WHITE, [0.0; 2])
        };
        let mut rasterizer = Rasterizer::default().for_frames();
        let mut pixels = vec![0; 100 * 40 * 4];
        let mut old = scene([0; 2]);
        assert!(rasterizer.draw(&old, &mut pixels, 100, 40, 1.0));
        for step in 1..=60u8 {
            // What is in front of it only changes in every twentieth frame.
            let new = scene([step / 20, step]);
            rasterizer.redraw(&old, &new, &mut pixels, 100, 40, 1.0);
            old = new;
        }
        assert_eq!(rasterizer.kept.as_ref().unwrap().count(), 1);
    }

    #[test]
    fn corner_shape_changes_redraw_clips_and_the_inside_of_a_border() {
        for clip in [false, true] {
            let scene = |k| {
                let rect = [5.0, 5.0, 90.0, 60.0];
                let radii = Radii::new([[20.0; 2]; 4], [k; 4]);
                let mut list = DisplayList::default();
                if clip {
                    list.items.push(DisplayItem::PushClip { rect, radii });
                    let fill = DisplayItem::Rect { rect, radii: Radii::default(), color: Color::BLACK };
                    list.items.push(fill);
                    list.items.push(DisplayItem::Pop);
                } else {
                    list.items.push(DisplayItem::Border {
                        rect,
                        radii,
                        widths: [8.0; 4],
                        colors: [Color::BLACK; 4],
                        styles: [BorderStyle::Solid; 4],
                    });
                }
                list.finish();
                Scene::new(Arc::new(list), Color::WHITE, [0.0; 2])
            };
            let (old, new) = (scene(1.0), scene(f32::NEG_INFINITY));
            let mut painter = Rasterizer::default().for_frames();
            let mut pixels = vec![0; 100 * 70 * 4];
            let mut expected = pixels.clone();
            assert!(painter.draw(&old, &mut pixels, 100, 70, 1.0));
            assert!(Rasterizer::default().draw(&new, &mut expected, 100, 70, 1.0));
            assert!(pixels != expected);
            assert!(painter.redraw(&old, &new, &mut pixels, 100, 70, 1.0));
            assert!(pixels == expected, "clip: {clip}");
        }
    }

    #[test]
    fn pages_scroll_under_a_dialog_without_being_drawn_again() {
        let color = |r, a| Color { r, g: 40, b: 90, a };
        let row = |y: f32, r| DisplayItem::Rect {
            rect: [10.0, y, 50.0, 9.0],
            radii: Radii::default(),
            color: color(r, 255),
        };
        let cover = |rect: [f32; 4]| {
            let mut list = DisplayList::default();
            list.items = (0..60u8).map(|index| row(f32::from(index) * 17.0, index * 4)).collect();
            list.items.extend([
                DisplayItem::PushFixed,
                DisplayItem::PushClip { rect: [0.0, 0.0, 300.0, 300.0], radii: Radii::default() },
                DisplayItem::Border {
                    rect: [0.0, 0.0, 300.0, 300.0],
                    radii: Radii::round(6.0),
                    widths: [1.0, 0.0, 3.0, 2.0],
                    colors: [Color::BLACK; 4],
                    styles: [BorderStyle::Solid; 4],
                },
                DisplayItem::PushOpacity(0.8),
                DisplayItem::Rect { rect, radii: Radii::default(), color: color(0, 150) },
                DisplayItem::Rect {
                    rect: [40.0, 30.0, 20.0, 20.0],
                    radii: Radii::round(3.0),
                    color: Color::WHITE,
                },
                DisplayItem::Pop,
                DisplayItem::Pop,
                DisplayItem::Pop,
            ]);
            list.finish();
            Arc::new(list)
        };
        // One goes over the whole window, and one ends just before its edge.
        for (rect, is_moved) in [([0.0, 0.0, 300.0, 300.0], true), ([0.0, 0.0, 300.0, 299.0], false)] {
            let list = cover(rect);
            let mut rasterizer = Rasterizer::default();
            let mut old = Scene::new(list.clone(), Color::WHITE, [0.0; 2]);
            let mut pixels = vec![0; 300 * 300 * 4];
            assert!(rasterizer.draw(&old, &mut pixels, 300, 300, 1.0));
            for scroll in [7.0, 30.0, 12.0, 0.0] {
                let new = Scene::new(list.clone(), Color::WHITE, [0.0, scroll]);
                rasterizer.redraw(&old, &new, &mut pixels, 300, 300, 1.0);
                assert_eq!(rasterizer.drawn() < 30_000, is_moved, "{} at {scroll}", rasterizer.drawn());
                let mut expected = vec![0; pixels.len()];
                Rasterizer::default().draw(&new, &mut expected, 300, 300, 1.0);
                // Round corners are smoothed a bit differently where a part ends.
                let is_corner =
                    |index: usize| [index % 300, index / 300].iter().all(|at| !(6..294).contains(at));
                let pairs = pixels.as_chunks::<4>().0.iter().zip(expected.as_chunks::<4>().0);
                let mut wrong = pairs.enumerate().filter(|(_, (found, expected))| found != expected);
                assert!(wrong.all(|(index, _)| is_corner(index)), "at {scroll}");
                old = new;
            }
        }
    }

    #[test]
    fn what_may_move_is_kept_while_it_rests() {
        let live = Arc::new(Live::new(Look { transform: [1.0, 0.0, 0.0, 1.0, 5.0, 0.0], ..Look::default() }));
        let mut list = DisplayList::default();
        list.items = vec![
            DisplayItem::PushFilters([Filter::Blur(6.0)].into()),
            DisplayItem::PushLive(LookPart::Transform, live.clone()),
            DisplayItem::Rect {
                rect: [20.0, 20.0, 30.0, 30.0],
                radii: Radii::default(),
                color: Color::BLACK,
            },
            DisplayItem::Pop,
            DisplayItem::Pop,
        ];
        list.finish();
        let list = Arc::new(list);
        let mut rasterizer = Rasterizer::default().for_frames();
        let mut draw = |frames: usize| {
            let scene = Scene::new(list.clone(), Color::WHITE, [0.0; 2]);
            let (mut found, mut expected) = (vec![0; 100 * 100 * 4], vec![0; 100 * 100 * 4]);
            Rasterizer::default().draw(&scene, &mut expected, 100, 100, 1.0);
            for _ in 0..frames {
                rasterizer.draw(&scene, &mut found, 100, 100, 1.0);
                let most = found.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max();
                assert!(most <= Some(1), "{most:?}");
            }
            rasterizer.kept.as_ref().unwrap().count()
        };
        assert_eq!((draw(1), draw(3)), (0, 1));
        live.set(Look { transform: [1.0, 0.0, 0.0, 1.0, 25.0, 0.0], ..Look::default() });
        assert_eq!((draw(1), draw(3)), (1, 2));
    }

    #[test]
    fn what_floats_is_drawn_when_it_reaches_the_next_pixel() {
        let (rect, radii) = ([20.0, 20.0, 60.0, 40.0], Radii::round(9.0));
        let (red, black) = (Color { r: 255, g: 0, b: 0, a: 255 }, Color { r: 0, g: 0, b: 0, a: 99 });
        let scene = |y: f32, scroll: f32| {
            let mut list = DisplayList::default();
            list.items = vec![
                DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, 0.0, y]),
                DisplayItem::Shadow {
                    shape: (rect, radii),
                    edge: (rect, radii),
                    color: black,
                    blur: 20.0,
                    inset: false,
                },
                DisplayItem::PushOpacity(0.9),
                DisplayItem::PushClip { rect, radii },
                DisplayItem::Rect { rect, radii: Radii::default(), color: red },
                DisplayItem::Pop,
                DisplayItem::Border {
                    rect,
                    radii,
                    widths: [1.0; 4],
                    colors: [black; 4],
                    styles: [BorderStyle::Solid; 4],
                },
                DisplayItem::Pop,
                DisplayItem::Pop,
            ];
            list.finish();
            Scene::new(Arc::new(list), Color::WHITE, [0.0, scroll])
        };
        let (width, height) = (220, 240);
        let mut rasterizer = Rasterizer::default().for_frames();
        let mut old = scene(0.0, 0.0);
        let mut pixels = vec![0; width as usize * height as usize * 4];
        assert!(rasterizer.draw(&old, &mut pixels, width, height, 2.0));
        let mut changes = 0;
        for step in 1..=60 {
            // It scrolls as well in the end.
            let new = scene(step as f32 * 0.05, if step > 50 { (step - 50) as f32 } else { 0.0 });
            rasterizer.redraw(&old, &new, &mut pixels, width, height, 2.0);
            changes += u32::from(step <= 50 && rasterizer.drawn() > 0);
            let mut expected = vec![0; pixels.len()];
            Rasterizer::default().draw(&new, &mut expected, width, height, 2.0);
            let most = pixels.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max();
            // Wide shadows are blurred on larger pixels, which begin elsewhere.
            assert!(most <= Some(2), "{most:?} in step {step}");
            old = new;
        }
        // 2.5 CSS pixels are five of the screen.
        assert_eq!(changes, 5);
        // All of them had the same shadow, in up to four parts.
        assert!((1..=4).contains(&rasterizer.kept.as_ref().unwrap().count()));
    }

    #[test]
    fn stopped_frames_change_nothing() {
        let list = |color| {
            let mut list = DisplayList::default();
            list.items =
                vec![DisplayItem::Rect { rect: [0.0, 0.0, 50.0, 900.0], radii: Radii::default(), color }];
            list.finish();
            Scene::new(Arc::new(list), Color::WHITE, [0.0; 2])
        };
        let (old, new) =
            (list(Color { r: 255, g: 0, b: 0, a: 255 }), list(Color { r: 0, g: 255, b: 0, a: 255 }));
        let (width, height) = (60, 600);
        let mut pixels = vec![0; width as usize * height as usize * 4];
        let mut rasterizer = Rasterizer::default().on_threads(3);
        assert!(rasterizer.draw(&old, &mut pixels, width, height, 1.0));
        let before = pixels.clone();
        let stop = Arc::new(AtomicBool::new(true));
        rasterizer.stop_if(Some(stop.clone()));
        rasterizer.redraw(&old, &new, &mut pixels, width, height, 1.0);
        assert!(rasterizer.was_stopped() && pixels == before);
        stop.store(false, Ordering::Relaxed);
        rasterizer.redraw(&old, &new, &mut pixels, width, height, 1.0);
        assert!(!rasterizer.was_stopped() && pixels[..4] == [0, 255, 0, 255]);
    }

    /// Pages and windows are on different threads.
    #[test]
    fn drawing_works_on_any_thread() {
        fn check<T: Send>() {}
        check::<DisplayList>();
        check::<Rasterizer>();
    }

    #[test]
    fn frames_far_into_a_wide_picture_are_drawn() {
        let mut full = Pixmap::new(60_000, 40).unwrap();
        for (index, pixel) in full.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = [(index % 60_000 / 400) as u8, 0, 0, 255];
        }
        let picture = Arc::new(Bitmap::decode(&full.encode_png().unwrap()).unwrap());
        for (scale, frame) in [(1.0, 0), (1.0, 77), (1.0, 149), (0.5, 0), (0.5, 77), (0.5, 149)] {
            let [width, height] = [400.0 * scale, 40.0 * scale];
            let place = [-width * frame as f32, 0.0, width * 150.0, height];
            let items = [
                DisplayItem::PushClip { rect: [0.0, 0.0, width, height], radii: Radii::default() },
                DisplayItem::Image { bitmap: picture.clone(), rect: place, tiling: Tiling::once(place) },
                DisplayItem::Pop,
            ];
            let mut drawn = Pixmap::new(width as u32, height as u32).unwrap();
            let mut canvas = Canvas::new(drawn.as_mut(), 1.0, [0.0; 2], Arc::default());
            Rasterizer::default().items(&mut canvas, &items, &[]);
            for x in [2, drawn.width() / 2, drawn.width() - 3] {
                let pixel = drawn.pixel(x, drawn.height() / 2).unwrap();
                assert_eq!((pixel.red(), pixel.alpha()), (frame, 255), "{scale} {frame} {x}");
            }
        }
    }

    #[test]
    fn kept_copies_of_pictures_look_the_same() {
        let mut full = Pixmap::new(300, 200).unwrap();
        for (index, pixel) in full.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = [(index % 300 / 2) as u8, (index / 300) as u8, (index % 7 * 30) as u8, 255];
        }
        let picture = Bitmap::decode(&full.encode_png().unwrap()).unwrap();
        // Cropped at the sides, moved by half a pixel, and with a round corner.
        let items = [
            DisplayItem::PushClip { rect: [10.0, 10.0, 80.0, 60.0], radii: Radii::round(9.0) },
            DisplayItem::Image {
                bitmap: picture.into(),
                rect: [10.0, 10.5, 80.0, 60.0],
                tiling: Tiling::once([5.0, 10.5, 90.0, 60.0]),
            },
            DisplayItem::Pop,
        ];
        let draw = |frame| {
            let mut picture = Pixmap::new(200, 160).unwrap();
            let mut canvas = Canvas::new(picture.as_mut(), 2.0, [0.0; 2], Arc::default());
            Rasterizer { frame, ..Rasterizer::default() }.items(&mut canvas, &items, &[]);
            picture
        };
        let (first, second, third) = (draw(1), draw(2), draw(3));
        assert_eq!(second, third);
        let most = first.data().iter().zip(second.data()).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(most <= Some(2), "{most:?}");
        assert!(first.data().iter().any(|value| *value > 100));
    }

    #[test]
    fn parts_of_wide_blurs_fit_together() {
        let rect = |rect, color| DisplayItem::Rect { rect, radii: Radii::default(), color };
        let things = [
            rect([140.0, 100.0, 90.0, 70.0], Color { r: 255, g: 0, b: 0, a: 255 }),
            // Lines stay as thin as they are.
            rect([100.0, 60.0, 0.5, 200.0], Color::BLACK),
            rect([200.0, 130.0, 80.0, 90.0], Color { r: 0, g: 0, b: 255, a: 128 }),
        ];
        let filters = [Filter::Blur(12.5)];
        let mut items = things.to_vec();
        items.insert(0, DisplayItem::PushFilters(filters.clone().into()));
        items.push(DisplayItem::Pop);
        let draw = |items: &[DisplayItem], [left, top, width, height]: [u32; 4]| {
            let mut picture = Pixmap::new(width, height).unwrap();
            let mut canvas = Canvas::part(picture.as_mut(), 2.0, [0.0, 3.0], Arc::default(), [left, top]);
            Rasterizer::default().items(&mut canvas, items, &[]);
            picture
        };
        let whole = [0, 0, 800, 600];
        let found = draw(&items, whole);
        assert!(found.data().iter().any(|value| *value > 100));
        let part = draw(&items, [150, 170, 300, 130]);
        for (row, line) in part.data().as_chunks::<{ 300 * 4 }>().0.iter().enumerate() {
            let start = ((170 + row) * 800 + 150) * 4;
            let most = line.iter().zip(&found.data()[start..]).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(most <= Some(1), "{most:?} in row {row}");
        }
    }

    #[test]
    fn shadows_need_no_middle() {
        let color = Color { r: 0, g: 40, b: 90, a: 200 };
        let whole = [0.0, 0.0, 400.0, 300.0];
        // Beside the box, larger than it and with corners that differ.
        let shapes = [([70.0, 60.0, 240.0, 150.0], 12.0), ([90.0, 95.0, 200.0, 120.0], 0.0)];
        for (shape, radius) in shapes {
            for blur in [0.0, 5.0, 40.0] {
                let shape = (shape, Radii::round(radius));
                let radii = [[5.0, 9.0], [30.0, 40.0], [0.0; 2], [16.0; 2]];
                let edge = ([80.0, 70.0, 200.0, 130.0], radii.into());
                let draw = |in_parts: bool| {
                    let mut picture = Pixmap::new(400, 300).unwrap();
                    let mut canvas = Canvas::new(picture.as_mut(), 1.0, [0.0; 2], Arc::default());
                    let parts = shadow_parts(&canvas, shape, edge, blur, false);
                    assert!(parts.len() > 2);
                    let parts = if in_parts { parts } else { vec![whole] };
                    for part in parts {
                        draw_shadow(&mut canvas, part, shape, edge, (color, blur, false));
                    }
                    picture
                };
                let (one, other) = (draw(true), draw(false));
                let pairs = one.data().iter().zip(other.data());
                let count = pairs.filter(|(a, b)| a.abs_diff(**b) > 1).count();
                // Only round corners that the edge of a part cuts are covered a
                // bit differently, by a few pixels.
                assert!(count <= 40, "{count} are different with a blur of {blur}");
                assert!(one.data().iter().any(|value| *value > 50));
            }
        }
    }

    #[test]
    fn what_is_kept_looks_the_same() {
        let color = |r, g, b| Color { r, g, b, a: 255 };
        let rect = [10.0, 60.0, 80.0, 60.0];
        let radii = Radii::round(9.0);
        let gradient = |line| {
            let stops = vec![(0.0, color(255, 0, 0)), (0.5, color(0, 200, 0)), (1.0, color(0, 0, 255))];
            Arc::new(Gradient { line, stops, repeating: false })
        };
        let round = GradientLine::Radial { center: [30.0, 30.0], radii: [50.0, 40.0] };
        let straight = GradientLine::Linear([0.0, 0.0], [80.0, 60.0]);
        let filled = |line, x: f32| {
            let rect = [rect[0] + x, rect[1], rect[2], rect[3]];
            DisplayItem::Gradient { gradient: gradient(line), rect, tiling: Tiling::once(rect) }
        };
        let shadow = DisplayItem::Shadow {
            shape: (rect, radii),
            edge: (rect, radii),
            color: Color::BLACK,
            blur: 20.0,
            inset: false,
        };
        let items = vec![
            shadow,
            filled(straight, 0.0),
            DisplayItem::PushOpacity(0.5),
            DisplayItem::PushFilters([Filter::Blur(6.0)].into()),
            filled(round, 90.0),
            DisplayItem::Pop,
            filled(round, 100.0),
            DisplayItem::Pop,
        ];
        let mut list = DisplayList::default();
        list.items = items;
        list.finish();
        let list = Arc::new(list);
        let (width, height) = (420, 200);
        let draw = |rasterizer: &mut Rasterizer, scroll: f32| {
            let scene = Scene::new(list.clone(), Color::WHITE, [0.0, scroll]);
            let mut pixels = vec![0; width as usize * height as usize * 4];
            assert!(rasterizer.draw(&scene, &mut pixels, width, height, 2.0));
            pixels
        };
        let mut keeping = Rasterizer::default().for_frames();
        // Part of it is outside at first, and it moves by whole pixels.
        for scroll in [50.0, 50.0, 50.0, 20.0, 64.5] {
            let expected = draw(&mut Rasterizer::default(), scroll);
            let found = draw(&mut keeping, scroll);
            let most = expected.iter().zip(&found).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(most <= Some(3), "{most:?} at {scroll}");
            assert!(expected.iter().any(|value| *value < 60));
        }
        let kept = keeping.kept.unwrap();
        // Four sides of the shadow, two gradients and what is blurred.
        assert_eq!(kept.count(), 7);
    }
}
