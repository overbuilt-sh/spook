use crate::{DisplayItem, DisplayList, LineCap, LineJoin, Stroke};
use spook_css::Color;
use spook_text::{FaceId, Fonts, OutlineCommand, ShapedText};
use std::collections::HashMap;
use tiny_skia::{FillRule, Paint, Path, PathBuilder, PixmapMut, Rect, Transform};

const MAX_CACHED_GLYPHS: usize = 20_000;

/// Draws display lists on the CPU. Keeps glyph outlines between frames.
#[derive(Default)]
pub struct Rasterizer {
    glyphs: HashMap<(FaceId, u32), Option<Path>>,
}

impl Rasterizer {
    /// Draws `list` over an opaque `background`. `pixels` is tightly packed
    /// RGBA, `scale` is device pixels per CSS pixel, and `scroll` is the CSS
    /// pixel shown at the top left. Returns false if the buffer has the wrong
    /// size.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        list: &DisplayList,
        fonts: &Fonts,
        background: Color,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        scale: f32,
        scroll: [f32; 2],
    ) -> bool {
        let Some(mut target) = PixmapMut::from_bytes(pixels, width, height) else { return false };
        target.fill(tiny_skia::Color::WHITE);
        let mut canvas = Canvas { target: &mut target, scale, scroll };
        canvas.fill_background(background);
        for item in &list.items {
            match item {
                DisplayItem::Rect { rect, radius, color } => canvas.rect(*rect, *radius, *color),
                DisplayItem::Border { rect, radius, widths, colors } => {
                    canvas.border(*rect, *radius, *widths, *colors);
                }
                DisplayItem::Path { path, transform, fill, even_odd, stroke } => {
                    canvas.path(path, *transform, *fill, *even_odd, *stroke);
                }
                DisplayItem::Text { shaped, origin, size, color } => {
                    self.text(&mut canvas, fonts, shaped, *origin, *size, *color);
                }
            }
        }
        true
    }

    fn text(
        &mut self,
        canvas: &mut Canvas,
        fonts: &Fonts,
        shaped: &ShapedText,
        origin: [f32; 2],
        size: f32,
        color: Color,
    ) {
        if self.glyphs.len() > MAX_CACHED_GLYPHS {
            self.glyphs.clear();
        }
        // Glyphs reach at most a couple of ems from their baseline.
        let [_, baseline] = canvas.device(origin[0], origin[1]);
        let reach = 2.0 * size * canvas.scale;
        if baseline + reach < 0.0 || baseline - reach > canvas.target.height() as f32 {
            return;
        }
        let paint = paint(color, true);
        for run in &shaped.runs {
            for glyph in &run.glyphs {
                let outline = self
                    .glyphs
                    .entry((run.face, glyph.id))
                    .or_insert_with(|| path(&fonts.outline(run.face, glyph.id)?));
                let Some(outline) = outline else { continue };
                let [x, y] = canvas.device(origin[0] + glyph.x, origin[1] + glyph.y);
                let em = size * canvas.scale;
                // Whole-pixel baselines keep a line of text evenly sharp.
                let transform = Transform::from_row(em, 0.0, 0.0, em, x, y.round());
                canvas.target.fill_path(outline, &paint, FillRule::Winding, transform, None);
            }
        }
    }
}

fn path(outline: &[OutlineCommand]) -> Option<Path> {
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

fn paint(color: Color, anti_alias: bool) -> Paint<'static> {
    let mut paint = Paint { anti_alias, ..Paint::default() };
    paint.set_color_rgba8(color.r, color.g, color.b, color.a);
    paint
}

struct Canvas<'a, 'p> {
    target: &'a mut PixmapMut<'p>,
    scale: f32,
    scroll: [f32; 2],
}

impl Canvas<'_, '_> {
    fn device(&self, x: f32, y: f32) -> [f32; 2] {
        [(x - self.scroll[0]) * self.scale, (y - self.scroll[1]) * self.scale]
    }

    fn fill_background(&mut self, color: Color) {
        let (width, height) = (self.target.width() as f32, self.target.height() as f32);
        if let Some(rect) = Rect::from_xywh(0.0, 0.0, width, height) {
            self.target.fill_rect(rect, &paint(color, false), Transform::identity(), None);
        }
    }

    /// Converts to device pixels, with edges on whole pixels so that they are
    /// sharp and neighbors meet exactly. `None` if nothing would show.
    fn snap(&self, [x, y, width, height]: [f32; 4]) -> Option<[f32; 4]> {
        let [left, top] = self.device(x, y).map(f32::round);
        let [mut right, mut bottom] = self.device(x + width, y + height).map(f32::round);
        // Thin lines never disappear.
        if width > 0.0 {
            right = right.max(left + 1.0);
        }
        if height > 0.0 {
            bottom = bottom.max(top + 1.0);
        }
        // Stay just outside the canvas; the rasterizer has a limited range.
        let (w, h) = (self.target.width() as f32, self.target.height() as f32);
        let far = 4096.0;
        let (left, right) = (left.clamp(-far, w + far), right.clamp(-far, w + far));
        let (top, bottom) = (top.clamp(-far, h + far), bottom.clamp(-far, h + far));
        let visible = right > left && bottom > top && right > 0.0 && bottom > 0.0 && left < w && top < h;
        visible.then_some([left, top, right, bottom])
    }

    fn rect(&mut self, rect: [f32; 4], radius: f32, color: Color) {
        let Some([left, top, right, bottom]) = self.snap(rect) else { return };
        if radius > 0.0 {
            let mut builder = PathBuilder::new();
            rounded(&mut builder, [left, top, right, bottom], [radius * self.scale; 2]);
            self.fill(builder, color, FillRule::Winding);
        } else if let Some(rect) = Rect::from_ltrb(left, top, right, bottom) {
            self.target.fill_rect(rect, &paint(color, false), Transform::identity(), None);
        }
    }

    fn border(&mut self, rect: [f32; 4], radius: f32, widths: [f32; 4], colors: [Color; 4]) {
        let Some(outer) = self.snap(rect) else { return };
        let [left, top, right, bottom] = outer;
        let widths = widths.map(|w| if w > 0.0 { (w * self.scale).round().max(1.0) } else { 0.0 });
        let inner_left = (left + widths[3]).min(right);
        let inner_top = (top + widths[0]).min(bottom);
        let inner =
            [inner_left, inner_top, (right - widths[1]).max(inner_left), (bottom - widths[2]).max(inner_top)];
        let uniform = (0..4).all(|i| widths[i] > 0.0 && colors[i] == colors[0]);
        if uniform {
            let mut builder = PathBuilder::new();
            let radius = radius * self.scale;
            rounded(&mut builder, outer, [radius; 2]);
            rounded(&mut builder, inner, [(radius - widths[3]).max(0.0), (radius - widths[0]).max(0.0)]);
            self.fill(builder, colors[0], FillRule::EvenOdd);
            return;
        }
        // Each side is a trapezoid, so that corners meet on the diagonal.
        let outer = [[left, top], [right, top], [right, bottom], [left, bottom]];
        let inner = [[inner[0], inner[1]], [inner[2], inner[1]], [inner[2], inner[3]], [inner[0], inner[3]]];
        for side in 0..4 {
            if widths[side] == 0.0 {
                continue;
            }
            let next = (side + 1) % 4;
            let mut builder = PathBuilder::new();
            builder.move_to(outer[side][0], outer[side][1]);
            for [x, y] in [outer[next], inner[next], inner[side]] {
                builder.line_to(x, y);
            }
            builder.close();
            self.fill(builder, colors[side], FillRule::Winding);
        }
    }

    fn path(
        &mut self,
        commands: &[OutlineCommand],
        [a, b, c, d, e, f]: [f32; 6],
        fill: Option<Color>,
        even_odd: bool,
        stroke: Option<Stroke>,
    ) {
        let Some(path) = path(commands) else { return };
        let s = self.scale;
        let [e, f] = self.device(e, f);
        let transform = Transform::from_row(a * s, b * s, c * s, d * s, e, f);
        if let Some(color) = fill {
            let rule = if even_odd { FillRule::EvenOdd } else { FillRule::Winding };
            self.target.fill_path(&path, &paint(color, true), rule, transform, None);
        }
        if let Some(stroke) = stroke {
            let style = tiny_skia::Stroke {
                width: stroke.width,
                line_cap: match stroke.cap {
                    LineCap::Butt => tiny_skia::LineCap::Butt,
                    LineCap::Round => tiny_skia::LineCap::Round,
                    LineCap::Square => tiny_skia::LineCap::Square,
                },
                line_join: match stroke.join {
                    LineJoin::Miter => tiny_skia::LineJoin::Miter,
                    LineJoin::Round => tiny_skia::LineJoin::Round,
                    LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
                },
                ..tiny_skia::Stroke::default()
            };
            self.target.stroke_path(&path, &paint(stroke.color, true), &style, transform, None);
        }
    }

    fn fill(&mut self, builder: PathBuilder, color: Color, rule: FillRule) {
        if let Some(path) = builder.finish() {
            self.target.fill_path(&path, &paint(color, true), rule, Transform::identity(), None);
        }
    }
}

/// Adds a rectangle with elliptical corners of the given x and y radii.
fn rounded(builder: &mut PathBuilder, [left, top, right, bottom]: [f32; 4], [rx, ry]: [f32; 2]) {
    let (width, height) = (right - left, bottom - top);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    // Radii that do not fit shrink together.
    let fit = (width / (2.0 * rx.max(0.001))).min(height / (2.0 * ry.max(0.001))).min(1.0);
    let (rx, ry) = (rx * fit, ry * fit);
    // Distance of cubic control points that approximates a quarter circle.
    let (cx, cy) = (rx * 0.447_715_2, ry * 0.447_715_2);
    builder.move_to(left + rx, top);
    builder.line_to(right - rx, top);
    builder.cubic_to(right - cx, top, right, top + cy, right, top + ry);
    builder.line_to(right, bottom - ry);
    builder.cubic_to(right, bottom - cy, right - cx, bottom, right - rx, bottom);
    builder.line_to(left + rx, bottom);
    builder.cubic_to(left + cx, bottom, left, bottom - cy, left, bottom - ry);
    builder.line_to(left, top + ry);
    builder.cubic_to(left, top + cy, left + cx, top, left + rx, top);
    builder.close();
}
