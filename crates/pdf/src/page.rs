//! Draws the items of a display list on a page.

use crate::fonts::Face;
use crate::{POINT, Tools, convert};
use krilla::geom::{Point, Size};
use krilla::num::NormalizedF32;
use krilla::surface::Surface;
use krilla::text::{GlyphId, KrillaGlyph};
use spook_css::Color;
use spook_css::decoration::LineStyle;
use spook_graphics::vector::{self, Target};
use spook_graphics::{
    Bitmap, Brush, DisplayItem, LineCap, LineJoin, Radii, StrokeShape, TextRun, Tiling, stroke_outline,
};
use spook_text::{GlyphRun, Glyphs, OutlineCommand, ShapedText};
use std::sync::Arc;
use tiny_skia::{FillRule, Path, PathBuilder, Transform};

/// How many pixels there are for one of CSS where pictures are needed. This is
/// nearly 300 for each inch.
const FINE: f32 = 3.0;
/// More copies of something than this are a picture.
const MAX_COPIES: usize = 400;
/// How deep drawings can be in each other.
const MAX_DEPTH: usize = 32;

pub struct Painter<'a, 'b> {
    surface: &'a mut Surface<'b>,
    tools: &'a mut Tools,
    /// Of the page, in CSS pixels.
    size: [f32; 2],
    /// From the units of what is drawn now to CSS pixels on the page.
    transforms: Vec<Transform>,
    /// How much to take back for each item that is not popped yet.
    pushes: Vec<Push>,
    depth: usize,
}

#[derive(Clone, Copy, Default)]
struct Push {
    states: usize,
    has_transform: bool,
}

impl Target for Painter<'_, '_> {
    fn fill(&mut self, path: &Path, color: Color, rule: FillRule, transform: Transform) {
        self.fill_with(path, convert::coat(color), rule, transform);
    }

    fn stroke(&mut self, path: &Path, color: Color, stroke: &tiny_skia::Stroke, transform: Transform) {
        // The pattern of dashes cannot be read from the stroke, but be applied.
        let dashed = match &stroke.dash {
            Some(dash) => path.dash(dash, 1.0),
            None => Some(path.clone()),
        };
        let Some(path) = dashed.as_ref().and_then(convert::path) else { return };
        self.surface.push_transform(&convert::transform(transform));
        self.surface.set_fill(None);
        self.surface.set_stroke(Some(convert::stroke(convert::coat(color), stroke)));
        self.surface.draw_path(&path);
        self.surface.pop();
    }

    fn push_clip(&mut self, path: Path) {
        self.clip(Some(path), FillRule::Winding);
    }

    fn push_area(&mut self, rect: [f32; 4]) {
        self.clip(vector::rectangle(rect, Radii::default()), FillRule::Winding);
    }

    fn pop_clip(&mut self) {
        self.surface.pop();
    }
}

impl<'a, 'b> Painter<'a, 'b> {
    pub fn new(surface: &'a mut Surface<'b>, tools: &'a mut Tools, size: [f32; 2]) -> Self {
        let transforms = vec![Transform::identity()];
        Self { surface, tools, size, transforms, pushes: Vec::new(), depth: 0 }
    }

    pub fn draw(&mut self, items: &[DisplayItem]) {
        self.surface.push_transform(&convert::transform(Transform::from_scale(POINT, POINT)));
        self.items(items);
        self.surface.pop();
    }

    /// From the units of what is drawn now to those of the file, which count
    /// points from the bottom.
    fn absolute(&self) -> Transform {
        let height = (self.size[1] * POINT).max(1.0);
        Transform::from_row(POINT, 0.0, 0.0, -POINT, 0.0, height).pre_concat(self.transform())
    }

    /// Fills a path in the units of the file, which `place` leads to. That is
    /// for gradients: programs of Apple get those that are partly see-through
    /// wrong in other units.
    fn fill_plainly(&mut self, path: &Path, coat: convert::Coat, rule: FillRule, place: Transform) {
        let Some(back) = self.absolute().invert() else { return };
        if let Some(path) = path.clone().transform(place) {
            self.fill_with(&path, coat, rule, back);
        }
    }

    /// Starts a group that is changed as a whole. It is in the units of the file
    /// as well, for the same reason.
    fn push_group(&mut self, push: impl FnOnce(&mut Surface)) -> usize {
        let whole = self.absolute();
        // Nothing can show without an inverse.
        let back = whole.invert().unwrap_or_default();
        self.surface.push_transform(&convert::transform(back));
        push(self.surface);
        self.surface.push_transform(&convert::transform(whole));
        2
    }

    fn transform(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    fn items(&mut self, items: &[DisplayItem]) {
        let outer = self.pushes.len();
        let mut index = 0;
        while let Some(item) = items.get(index) {
            let one = &items[index..=index];
            index += 1;
            match &*item.now() {
                DisplayItem::Rect { rect, radii, color } => {
                    if let Some(path) = vector::rectangle(*rect, *radii) {
                        self.fill(&path, *color, FillRule::Winding, Transform::identity());
                    }
                }
                DisplayItem::Border { rect, radii, widths, colors, styles } => {
                    vector::border(self, *rect, *radii, *widths, *colors, *styles);
                }
                DisplayItem::Text { shaped, origin, size, color, blur } => {
                    if !self.text(shaped, *origin, *size, *color, *blur) {
                        self.piece(one);
                    }
                }
                DisplayItem::Line { rect, style, color, skip } => {
                    for part in self.tools.rasterizer.line_parts(*rect, skip.as_ref()) {
                        if *style != LineStyle::Solid {
                            vector::line(self, part, *style, *color);
                        } else if let Some(path) = vector::rectangle(part, Radii::default()) {
                            self.fill(&path, *color, FillRule::Winding, Transform::identity());
                        }
                    }
                }
                DisplayItem::Path { path, transform, fill, even_odd, stroke } => {
                    let stroke = stroke.as_ref().map(|stroke| (&stroke.brush, &stroke.shape));
                    if !self.path(path, *transform, (fill.as_ref(), *even_odd), stroke) {
                        self.piece(one);
                    }
                }
                DisplayItem::Image { bitmap, rect, tiling } => {
                    if !self.copies(*rect, tiling, |own, tile| own.image(bitmap, tile)) {
                        self.piece(one);
                    }
                }
                DisplayItem::Gradient { gradient, rect, tiling } => {
                    let is_known = convert::gradient(gradient, Transform::identity()).is_some();
                    let draw = |own: &mut Self, tile: [f32; 4]| {
                        let place = own.absolute();
                        let paint = convert::gradient(gradient, place.pre_translate(tile[0], tile[1]));
                        if let (Some(paint), Some(path)) = (paint, vector::rectangle(tile, Radii::default()))
                        {
                            own.fill_plainly(&path, (paint, NormalizedF32::ONE), FillRule::Winding, place);
                        }
                    };
                    if !is_known || !self.copies(*rect, tiling, draw) {
                        self.piece(one);
                    }
                }
                DisplayItem::Drawing { items, rect, tiling } => {
                    let draw = |own: &mut Self, [x, y, ..]: [f32; 4]| {
                        own.push_transform(Transform::from_translate(x, y));
                        own.depth += 1;
                        own.items(items);
                        own.depth -= 1;
                        own.pop();
                    };
                    if self.depth >= MAX_DEPTH || !self.copies(*rect, tiling, draw) {
                        self.piece(one);
                    }
                }
                DisplayItem::Shadow { shape, edge, color, blur, inset } => {
                    if *blur > 0.0 {
                        self.piece(one);
                    } else {
                        self.hard_shadow(*shape, *edge, *color, *inset);
                    }
                }
                DisplayItem::Surface { .. } | DisplayItem::Film { .. } => self.piece(one),
                DisplayItem::PushClip { rect, radii } => {
                    self.clip(vector::rectangle(*rect, *radii), FillRule::Winding);
                    self.pushes.push(Push { states: 1, has_transform: false });
                }
                DisplayItem::PushClipPath { path, even_odd } => {
                    let rule = if *even_odd { FillRule::EvenOdd } else { FillRule::Winding };
                    self.clip(vector::path(path), rule);
                    self.pushes.push(Push { states: 1, has_transform: false });
                }
                DisplayItem::PushClipText(runs) => {
                    let mut builder = PathBuilder::new();
                    for TextRun { shaped, origin, size } in runs.iter() {
                        self.outlines(shaped, *origin, *size, &mut builder);
                    }
                    self.clip(builder.finish(), FillRule::Winding);
                    self.pushes.push(Push { states: 1, has_transform: false });
                }
                DisplayItem::PushOpacity(opacity) => {
                    let states = 1 + self.push_group(|it| it.push_opacity(convert::part(*opacity)));
                    self.pushes.push(Push { states, has_transform: false });
                }
                DisplayItem::PushBlend(mode) => {
                    let states = 2 + self.push_group(|surface| {
                        surface.push_blend_mode(convert::blend(*mode));
                        surface.push_isolated();
                    });
                    self.pushes.push(Push { states, has_transform: false });
                }
                DisplayItem::PushMask(_) | DisplayItem::PushFilters(_) | DisplayItem::PushEffects(_) => {
                    let end = (index + vector::group(&items[index..]) + 1).min(items.len());
                    self.piece(&items[index - 1..end]);
                    index = end;
                }
                DisplayItem::PushTransform([a, b, c, d, e, f]) => {
                    self.push_transform(Transform::from_row(*a, *b, *c, *d, *e, *f));
                }
                DisplayItem::PushShift(shift) => {
                    let [x, y] = shift.get();
                    self.push_transform(Transform::from_translate(x, y));
                }
                DisplayItem::PushUnshift(shift) => {
                    let [x, y] = shift.get();
                    self.push_transform(Transform::from_translate(-x, -y));
                }
                // Paper does not scroll.
                DisplayItem::PushFixed => self.pushes.push(Push::default()),
                DisplayItem::Backdrop { .. } | DisplayItem::Embedded(..) | DisplayItem::PushLive(..) => {}
                DisplayItem::Pop if self.pushes.len() > outer => self.pop(),
                DisplayItem::Pop => {}
            }
        }
        while self.pushes.len() > outer {
            self.pop();
        }
    }

    fn push_transform(&mut self, transform: Transform) {
        self.surface.push_transform(&convert::transform(transform));
        self.transforms.push(self.transform().pre_concat(transform));
        self.pushes.push(Push { states: 1, has_transform: true });
    }

    fn pop(&mut self) {
        let Some(Push { states, has_transform }) = self.pushes.pop() else { return };
        (0..states).for_each(|_| self.surface.pop());
        if has_transform {
            self.transforms.pop();
        }
    }

    /// Without a path, nothing shows.
    fn clip(&mut self, path: Option<Path>, rule: FillRule) {
        let path = path.as_ref().and_then(convert::path).or_else(|| {
            let mut nothing = krilla::geom::PathBuilder::new();
            nothing.move_to(-2.0, -2.0);
            nothing.line_to(-1.0, -2.0);
            nothing.close();
            nothing.finish()
        });
        match path {
            Some(path) => self.surface.push_clip_path(&path, &convert::rule(rule)),
            None => self.surface.push_isolated(),
        }
    }

    fn fill_with(&mut self, path: &Path, coat: convert::Coat, rule: FillRule, transform: Transform) {
        let Some(path) = convert::path(path) else { return };
        self.surface.push_transform(&convert::transform(transform));
        self.surface.set_stroke(None);
        self.surface.set_fill(Some(convert::fill(coat, convert::rule(rule))));
        self.surface.draw_path(&path);
        self.surface.pop();
    }

    /// Draws items as a picture.
    fn piece(&mut self, items: &[DisplayItem]) {
        let transform = self.transform();
        let Some(back) = transform.invert() else { return };
        let fine = transform.post_scale(FINE, FINE);
        let size = self.size.map(|side| side * FINE);
        let Some((bitmap, [left, top])) = self.tools.rasterizer.piece(items, fine, size) else { return };
        let (width, height, pixels) = bitmap.pixels();
        let place = back.pre_translate(left / FINE, top / FINE);
        let Some(size) = Size::from_wh(width as f32 / FINE, height as f32 / FINE) else { return };
        self.surface.push_transform(&convert::transform(place));
        self.surface.draw_image(krilla::image::Image::from_rgba8(pixels, width, height), size);
        self.surface.pop();
    }

    fn image(&mut self, bitmap: &Arc<Bitmap>, [x, y, width, height]: [f32; 4]) {
        let Some(size) = Size::from_wh(width, height) else { return };
        let t = self.transform();
        let scale = t.sx.hypot(t.ky).max(t.kx.hypot(t.sy)) * FINE;
        let scale = scale * (width / bitmap.width()).max(height / bitmap.height());
        let image = self.tools.picture(bitmap, scale);
        self.surface.push_transform(&convert::transform(Transform::from_translate(x, y)));
        self.surface.draw_image(image, size);
        self.surface.pop();
    }

    /// Calls `draw` with the place of each copy that shows in `rect`, or returns
    /// false if there are too many.
    fn copies(
        &mut self,
        rect: [f32; 4],
        Tiling { tile, gap }: &Tiling,
        mut draw: impl FnMut(&mut Self, [f32; 4]),
    ) -> bool {
        let is_sound = rect.iter().chain(tile).chain(gap).all(|n| n.is_finite());
        if !is_sound || [rect[2], rect[3], tile[2], tile[3]].iter().any(|side| *side <= 0.0) {
            return true;
        }
        // From the first copy to after the last one, along each side.
        let [across, down] = [0, 1].map(|axis| {
            let period = tile[axis + 2] + gap[axis].max(0.0);
            let from = (rect[axis] - tile[axis]) / period;
            let to = (rect[axis] + rect[axis + 2] - tile[axis]) / period;
            // Rounding must not add one that hardly shows.
            (tile[axis], period, (from + 1e-3).floor(), (to - 1e-3).ceil())
        });
        let count = |(_, _, from, to): (f32, f32, f32, f32)| (to - from).max(0.0);
        if count(across) * count(down) > MAX_COPIES as f32 {
            return false;
        }
        self.clip(vector::rectangle(rect, Radii::default()), FillRule::Winding);
        let places = |(start, period, from, to): (f32, f32, f32, f32)| {
            (from as i64..to as i64).map(move |index| start + index as f32 * period)
        };
        for y in places(down) {
            for x in places(across) {
                draw(self, [x, y, tile[2], tile[3]]);
            }
        }
        self.surface.pop();
        true
    }

    /// A shadow with sharp edges.
    fn hard_shadow(&mut self, shape: ([f32; 4], Radii), edge: ([f32; 4], Radii), color: Color, inset: bool) {
        // Everything outside of one is all of the page with a hole in it.
        let (inside, outside) = if inset { (edge, shape) } else { (shape, edge) };
        let far = |[x, y, width, height]: [f32; 4]| [x - 1.0, y - 1.0, width + 2.0, height + 2.0];
        let mut builder = PathBuilder::new();
        let around = vector::rectangle(union(far(inside.0), far(outside.0)), Radii::default());
        for path in [around, vector::rectangle(outside.0, outside.1)].into_iter().flatten() {
            builder.push_path(&path);
        }
        let Some(inside) = vector::rectangle(inside.0, inside.1) else { return };
        self.clip(builder.finish(), FillRule::EvenOdd);
        self.fill(&inside, color, FillRule::Winding, Transform::identity());
        self.surface.pop();
    }

    /// Returns false if this needs a picture.
    fn path(
        &mut self,
        commands: &[OutlineCommand],
        [a, b, c, d, e, f]: [f32; 6],
        (fill, even_odd): (Option<&Brush>, bool),
        stroke: Option<(&Brush, &StrokeShape)>,
    ) -> bool {
        let transform = Transform::from_row(a, b, c, d, e, f);
        let place = self.absolute().pre_concat(transform);
        let coat = |brush: &Brush| match brush {
            Brush::Color(color) => Some(convert::coat(*color)),
            Brush::Gradient(gradient) => convert::shape_gradient(gradient, place),
            Brush::Pattern(_) => None,
        };
        let fill = fill.map(|brush| (coat(brush), brush));
        let line = stroke.map(|(brush, shape)| (coat(brush), brush, shape));
        if matches!(fill, Some((None, _))) || matches!(line, Some((None, ..))) {
            return false;
        }
        let Some(path) = vector::path(commands) else { return true };
        if let Some((Some(coat), brush)) = fill {
            let rule = if even_odd { FillRule::EvenOdd } else { FillRule::Winding };
            match brush {
                Brush::Color(_) => self.fill_with(&path, coat, rule, transform),
                _ => self.fill_plainly(&path, coat, rule, place),
            }
        }
        match line {
            Some((Some(coat), Brush::Color(_), shape)) => self.line(&path, coat, shape, transform),
            Some((Some(coat), _, shape)) => {
                let scale = place.sx.hypot(place.ky).max(place.kx.hypot(place.sy)) * FINE;
                if let Some(outline) = vector::path(&stroke_outline(commands, shape, scale)) {
                    self.fill_plainly(&outline, coat, FillRule::Winding, place);
                }
            }
            _ => {}
        }
        true
    }

    fn line(&mut self, path: &Path, coat: convert::Coat, shape: &StrokeShape, transform: Transform) {
        let Some(path) = convert::path(path) else { return };
        let stroke = tiny_skia::Stroke {
            width: shape.width,
            miter_limit: shape.miter_limit,
            line_cap: match shape.cap {
                LineCap::Butt => tiny_skia::LineCap::Butt,
                LineCap::Round => tiny_skia::LineCap::Round,
                LineCap::Square => tiny_skia::LineCap::Square,
            },
            line_join: match shape.join {
                LineJoin::Miter | LineJoin::MiterClip => tiny_skia::LineJoin::Miter,
                LineJoin::Round => tiny_skia::LineJoin::Round,
                LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
            },
            dash: None,
        };
        let dash = shape.dashes.as_ref().and_then(|(array, offset)| convert::dashes(array, *offset));
        self.surface.push_transform(&convert::transform(transform));
        self.surface.set_fill(None);
        self.surface.set_stroke(Some(krilla::paint::Stroke { dash, ..convert::stroke(coat, &stroke) }));
        self.surface.draw_path(&path);
        self.surface.pop();
    }

    /// Returns false if this needs a picture.
    fn text(
        &mut self,
        shaped: &ShapedText,
        origin: [f32; 2],
        size: f32,
        color: Color,
        blur: Option<f32>,
    ) -> bool {
        let glyphs = self.tools.rasterizer.glyphs();
        let has_colors = shaped.runs.iter().any(|run| {
            glyphs.has_colors(run.face)
                && run.glyphs.iter().any(|glyph| glyphs.color_glyph(run.face, glyph.id).is_some())
        });
        if has_colors || blur.is_some_and(|blur| blur > 0.0) {
            return false;
        }
        // The letters of a glyph go on until those of another one.
        let mut starts: Vec<usize> =
            shaped.runs.iter().flat_map(|run| &run.glyphs).map(|glyph| glyph.start as usize).collect();
        starts.push(shaped.text.len());
        starts.sort_unstable();
        starts.dedup();
        for (index, run) in shaped.runs.iter().enumerate() {
            let Some(first) = run.glyphs.first() else { continue };
            let face = self.tools.fonts.face(&self.tools.rasterizer, run.face, first.id);
            let Some(face) = face else { continue };
            // Whoever copies text does not want that of its shadow too.
            if face.font.is_none() || blur.is_some() {
                let mut builder = PathBuilder::new();
                self.outline(run, origin, size, &mut builder);
                if let Some(path) = builder.finish() {
                    self.fill(&path, color, FillRule::Winding, Transform::identity());
                }
                continue;
            }
            let next = shaped.runs.get(index + 1).and_then(|run| run.glyphs.first());
            let end = next.map_or(shaped.width, |glyph| glyph.x);
            self.run(run, &face, (&shaped.text, &starts), origin, size * run.scale, end, color);
        }
        true
    }

    /// Text in a single font, which goes until `end`. `starts` is where the
    /// letters of glyphs start in the text, and where it ends.
    #[expect(clippy::too_many_arguments)]
    fn run(
        &mut self,
        run: &GlyphRun,
        face: &Face,
        (text, starts): (&str, &[usize]),
        [x, y]: [f32; 2],
        size: f32,
        end: f32,
        color: Color,
    ) {
        let Some(font) = face.font.clone().filter(|_| size > 0.0 && size.is_finite()) else { return };
        let coat = convert::coat(color);
        // Strokes on both sides make letters wider.
        let line = tiny_skia::Stroke { width: Glyphs::BOLD * size, ..Default::default() };
        self.surface.set_stroke(face.file.is_bold.then(|| convert::stroke(coat.clone(), &line)));
        self.surface.set_fill(Some(convert::fill(coat, krilla::paint::FillRule::NonZero)));
        let slant = if face.file.is_slanted { -Glyphs::SLANT } else { 0.0 };
        let letters = face.file.letters(run, text, starts);
        let mut glyphs = Vec::with_capacity(run.glyphs.len());
        for (index, glyph) in run.glyphs.iter().enumerate() {
            let next = run.glyphs.get(index + 1).map_or(end, |next| next.x);
            let advance = if run.upright { 0.0 } else { (next - glyph.x) / size };
            let (range, id) = (letters[index].clone(), GlyphId::new(glyph.id));
            glyphs.push(KrillaGlyph::new(id, advance, 0.0, -glyph.y / size, 0.0, range, None));
        }
        if run.upright {
            for (glyph, place) in glyphs.iter_mut().zip(&run.glyphs) {
                glyph.y_offset = 0.0;
                let turned = Transform::from_row(0.0, -1.0, 1.0, 0.0, x + place.x, y + place.y);
                let turned = turned.pre_concat(Transform::from_row(1.0, 0.0, slant, 1.0, 0.0, 0.0));
                self.surface.push_transform(&convert::transform(turned));
                let one = std::slice::from_ref(&*glyph);
                self.surface.draw_glyphs(Point::from_xy(0.0, 0.0), one, font.clone(), text, size, false);
                self.surface.pop();
            }
            return;
        }
        for (glyph, place) in glyphs.iter_mut().zip(&run.glyphs) {
            glyph.x_offset = -slant * place.y / size;
        }
        let from = run.glyphs.first().map_or(0.0, |glyph| glyph.x);
        let place = Transform::from_row(1.0, 0.0, slant, 1.0, x + from, y);
        self.surface.push_transform(&convert::transform(place));
        self.surface.draw_glyphs(Point::from_xy(0.0, 0.0), &glyphs, font, text, size, false);
        self.surface.pop();
    }

    fn outlines(&self, shaped: &ShapedText, origin: [f32; 2], size: f32, builder: &mut PathBuilder) {
        shaped.runs.iter().for_each(|run| self.outline(run, origin, size, builder));
    }

    /// Adds the shapes of letters to a path.
    fn outline(&self, run: &GlyphRun, [x, y]: [f32; 2], size: f32, builder: &mut PathBuilder) {
        let size = size * run.scale;
        let mut source = self.tools.rasterizer.glyphs().clone();
        for glyph in &run.glyphs {
            let outline = source.outline(run.face, glyph.id).and_then(|outline| vector::path(&outline));
            let (x, y) = (x + glyph.x, y + glyph.y);
            let place = match run.upright {
                true => Transform::from_row(0.0, -size, size, 0.0, x, y),
                false => Transform::from_row(size, 0.0, 0.0, size, x, y),
            };
            if let Some(outline) = outline.and_then(|outline| outline.transform(place)) {
                builder.push_path(&outline);
            }
        }
    }
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let (left, top) = (a[0].min(b[0]), a[1].min(b[1]));
    let (right, bottom) = ((a[0] + a[2]).max(b[0] + b[2]), (a[1] + a[3]).max(b[1] + b[3]));
    [left, top, right - left, bottom - top]
}
