use crate::canvas::Canvas;
use crate::shapes::{Border, rounded};
use crate::{Bitmap, DisplayItem, DisplayList, LineCap, LineJoin, Radii, Stroke};
use spook_css::{BorderStyle, Color};
use spook_text::{FaceId, Fonts, OutlineCommand, ShapedText};
use std::collections::HashMap;
use tiny_skia::{FillRule, FilterQuality, Path, PathBuilder, Pattern, PixmapMut, SpreadMode, Transform};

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
        let mut canvas = Canvas::new(target, scale, scroll);
        let paint = canvas.paint(background, false);
        canvas.fill_rect(canvas.whole(), &paint);
        for (index, item) in list.items.iter().enumerate() {
            match item {
                DisplayItem::Rect { rect, radii, color } => draw_rect(&mut canvas, *rect, *radii, *color),
                DisplayItem::Border { rect, radii, widths, colors, styles } => {
                    draw_border(&mut canvas, *rect, *radii, *widths, *colors, *styles);
                }
                DisplayItem::Path { path, transform, fill, even_odd, stroke } => {
                    draw_path(&mut canvas, path, *transform, *fill, *even_odd, *stroke);
                }
                DisplayItem::Image { bitmap, rect, tile } => draw_image(&mut canvas, bitmap, *rect, *tile),
                DisplayItem::PushClip { rect, radii } => canvas.push_clip(*rect, *radii),
                DisplayItem::PushOpacity(opacity) => {
                    canvas.push_opacity(*opacity, &list.items[index + 1..]);
                }
                DisplayItem::PushTransform(transform) => canvas.push_transform(*transform),
                DisplayItem::PushFixed => canvas.push_fixed(),
                DisplayItem::Pop => canvas.pop(),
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
        let upright = canvas.is_upright();
        if upright {
            // Glyphs reach at most a couple of ems from their baseline.
            let [_, baseline] = canvas.device(origin[0], origin[1]);
            let reach = 2.0 * size * canvas.transform.sy;
            let [_, top, _, bottom] = canvas.visible();
            if baseline + reach < top || baseline - reach > bottom {
                return;
            }
        }
        let paint = canvas.paint(color, true);
        let t = canvas.transform;
        let em = Transform::from_row(t.sx * size, t.ky * size, t.kx * size, t.sy * size, 0.0, 0.0);
        for run in &shaped.runs {
            for glyph in &run.glyphs {
                let outline = self
                    .glyphs
                    .entry((run.face, glyph.id))
                    .or_insert_with(|| path(&fonts.outline(run.face, glyph.id)?));
                let Some(outline) = outline else { continue };
                let [x, y] = canvas.device(origin[0] + glyph.x, origin[1] + glyph.y);
                // Whole-pixel baselines keep a line of text evenly sharp.
                let y = if upright { y.round() } else { y };
                canvas.fill_path(outline, &paint, FillRule::Winding, Transform { tx: x, ty: y, ..em });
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

fn draw_image(canvas: &mut Canvas, bitmap: &Bitmap, rect: [f32; 4], tile: [f32; 4]) {
    let (area, transform, [left, top, right, bottom]) = if canvas.is_upright() {
        let area = canvas.snap(rect);
        if !canvas.shows(area) {
            return;
        }
        (area, Transform::identity(), if tile == rect { area } else { canvas.snap(tile) })
    } else {
        let corners = |[x, y, width, height]: [f32; 4]| [x, y, x + width, y + height];
        (corners(rect), canvas.transform, corners(tile))
    };
    let scale = canvas.transform.sx.hypot(canvas.transform.ky);
    let (width, height) = (right - left, bottom - top);
    let shrink = if canvas.is_upright() { 1.0 } else { scale };
    let picture = bitmap.level((width / bitmap.width()).max(height / bitmap.height()) * shrink);
    let (sx, sy) = (width / picture.width() as f32, height / picture.height() as f32);
    if !(sx > 0.0 && sy > 0.0) {
        return;
    }
    let exact = canvas.is_upright() && sx == 1.0 && sy == 1.0;
    let quality = if exact { FilterQuality::Nearest } else { FilterQuality::Bilinear };
    // Repeating would blend each edge with the opposite one.
    let once = area[0] >= left && area[1] >= top && area[2] <= right && area[3] <= bottom;
    let spread = if once { SpreadMode::Pad } else { SpreadMode::Repeat };
    let place = Transform::from_row(sx, 0.0, 0.0, sy, left, top);
    canvas.fill_shader(area, transform, |alpha| {
        Some(Pattern::new(picture.as_ref(), spread, quality, alpha, place))
    });
}

fn device_radii(canvas: &Canvas, radii: Radii) -> Radii {
    radii.map(|[x, y]| [x * canvas.transform.sx, y * canvas.transform.sy])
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

fn draw_path(
    canvas: &mut Canvas,
    commands: &[OutlineCommand],
    [a, b, c, d, e, f]: [f32; 6],
    fill: Option<Color>,
    even_odd: bool,
    stroke: Option<Stroke>,
) {
    let Some(path) = path(commands) else { return };
    let transform = canvas.transform.pre_concat(Transform::from_row(a, b, c, d, e, f));
    if let Some(color) = fill {
        let rule = if even_odd { FillRule::EvenOdd } else { FillRule::Winding };
        let paint = canvas.paint(color, true);
        canvas.fill_path(&path, &paint, rule, transform);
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
        let paint = canvas.paint(stroke.color, true);
        canvas.stroke_path(&path, &paint, &style, transform);
    }
}
