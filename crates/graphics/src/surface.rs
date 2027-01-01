//! A picture that is drawn on step by step, as by a `<canvas>`.

use crate::effects::blend;
use crate::filler;
use crate::gamut;
use crate::rasterizer::path;
use crate::shadow::{blurred, soften};
use crate::trim::{fine, stroked, trimmed};
use crate::{LineCap, LineJoin};
use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;
use spook_css::Color;
use spook_css::color_space::Space;
use spook_text::OutlineCommand;
use std::borrow::Cow;
use std::sync::{Arc, Weak};
pub use tiny_skia::Path;
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, GradientStop, IntSize, LinearGradient, Mask, Paint, Pattern, Pixmap,
    PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, StrokeDash, SweepGradient, Transform,
};

pub type Matrix = [f32; 6];

const MAX_SIDE: u32 = 32_767;
const MAX_PIXELS: u32 = 1 << 26;
/// The most that shadows are blurred, in pixels.
const MAX_DEVIATION: f32 = 150.0;

pub struct Surface {
    width: u32,
    height: u32,
    /// `None` if it is empty or too large to draw on.
    /// Shared with whoever draws it at the moment.
    pixels: Option<Arc<Pixmap>>,
    /// Whether everything shows on black, so nothing is ever transparent.
    is_opaque: bool,
    /// What the pixels mean, and the colors that are drawn with.
    space: Space,
    /// The pixels as sRGB if they are not that anyway, and those that they were made of.
    shown: Option<(Weak<Pixmap>, Arc<Pixmap>)>,
}

/// How a color comes from the place it is drawn at. Colors are in the space of the surface, and pictures can
/// be in any.
#[derive(Clone)]
pub enum Ink {
    Color(Color),
    Linear {
        from: [f32; 2],
        to: [f32; 2],
        stops: Vec<(f32, Color)>,
    },
    Radial {
        from: [f32; 3],
        to: [f32; 3],
        stops: Vec<(f32, Color)>,
    },
    Conic {
        center: [f32; 2],
        start: f32,
        stops: Vec<(f32, Color)>,
    },
    /// Copies of a picture, across and down.
    Pattern {
        picture: Picture,
        repeats: [bool; 2],
        transform: Matrix,
    },
    /// One copy, whose edges go on around it.
    Picture {
        picture: Picture,
        transform: Matrix,
    },
}

/// A part of a surface, or another picture, that does not change.
#[derive(Clone)]
pub struct Picture {
    pub(crate) pixels: Arc<Pixmap>,
    space: Space,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub color: Color,
    pub offset: [f32; 2],
    pub blur: f32,
}

impl Shadow {
    /// Whether it can be seen. One that is exactly behind its shape is not drawn, whatever its color.
    fn shows(&self) -> bool {
        self.color.a > 0 && (self.blur > 0.0 || self.offset != [0.0; 2])
    }
}

/// Where drawing has an effect.
#[derive(Clone)]
pub struct Clip(Arc<Mask>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blend(BlendMode);

/// <https://drafts.fxtf.org/compositing/>
const BLENDS: [(&str, BlendMode); 27] = [
    ("source-over", BlendMode::SourceOver),
    ("source-in", BlendMode::SourceIn),
    ("source-out", BlendMode::SourceOut),
    ("source-atop", BlendMode::SourceAtop),
    ("destination-over", BlendMode::DestinationOver),
    ("destination-in", BlendMode::DestinationIn),
    ("destination-out", BlendMode::DestinationOut),
    ("destination-atop", BlendMode::DestinationAtop),
    ("lighter", BlendMode::Plus),
    ("copy", BlendMode::Source),
    ("clear", BlendMode::Clear),
    ("xor", BlendMode::Xor),
    ("multiply", BlendMode::Multiply),
    ("screen", BlendMode::Screen),
    ("overlay", BlendMode::Overlay),
    ("darken", BlendMode::Darken),
    ("lighten", BlendMode::Lighten),
    ("color-dodge", BlendMode::ColorDodge),
    ("color-burn", BlendMode::ColorBurn),
    ("hard-light", BlendMode::HardLight),
    ("soft-light", BlendMode::SoftLight),
    ("difference", BlendMode::Difference),
    ("exclusion", BlendMode::Exclusion),
    ("hue", BlendMode::Hue),
    ("saturation", BlendMode::Saturation),
    ("color", BlendMode::Color),
    ("luminosity", BlendMode::Luminosity),
];

impl Blend {
    pub const OVER: Self = Self(BlendMode::SourceOver);

    pub fn named(name: &str) -> Option<Self> {
        BLENDS.iter().find(|(known, _)| *known == name).map(|(_, mode)| Self(*mode))
    }

    pub fn name(self) -> &'static str {
        BLENDS.iter().find(|(_, mode)| *mode == self.0).map_or("source-over", |(name, _)| name)
    }

    /// Whether this also changes what is around a shape.
    fn is_global(self) -> bool {
        use BlendMode::{DestinationAtop, DestinationIn, Source, SourceIn, SourceOut};
        matches!(self.0, Source | SourceIn | SourceOut | DestinationIn | DestinationAtop)
    }
}

/// How shapes are put on a surface.
pub struct Pen<'a> {
    pub ink: &'a Ink,
    /// From the ink's coordinates to pixels.
    pub transform: Matrix,
    pub alpha: f32,
    pub blend: Blend,
    pub shadow: Option<Shadow>,
    pub clip: Option<&'a Clip>,
    /// Whether pictures are smooth when they are drawn larger.
    pub smooth: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter: f32,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
}

fn matrix([a, b, c, d, e, f]: Matrix) -> Transform {
    Transform::from_row(a, b, c, d, e, f)
}

fn color(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(color.r, color.g, color.b, color.a)
}

fn rule(even_odd: bool) -> FillRule {
    if even_odd { FillRule::EvenOdd } else { FillRule::Winding }
}

fn stops(stops: &[(f32, Color)]) -> Vec<GradientStop> {
    stops.iter().map(|(at, c)| GradientStop::new(*at, color(*c))).collect()
}

impl Picture {
    pub fn of(bitmap: &crate::Bitmap) -> Self {
        bitmap.wide.clone().unwrap_or_else(|| Self::srgb(bitmap.full.clone()))
    }

    fn srgb(pixels: Arc<Pixmap>) -> Self {
        Self { pixels, space: Space::Srgb }
    }

    /// Makes a picture from colors of sRGB that are not multiplied with their alpha.
    pub fn from_rgba(width: u32, height: u32, bytes: &[u8]) -> Option<Self> {
        let mut pixels = bytes.to_vec();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u16::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
        Some(Self::srgb(Arc::new(Pixmap::from_vec(pixels, IntSize::from_wh(width, height)?)?)))
    }

    pub fn size(&self) -> [u32; 2] {
        [self.pixels.width(), self.pixels.height()]
    }

    pub fn space(&self) -> Space {
        self.space
    }

    /// The same pixels, which mean colors of another space.
    pub fn meant_in(self, space: Space) -> Self {
        Self { space, ..self }
    }

    /// The same colors in another space, as far as it has them.
    pub fn in_space(&self, space: Space) -> Self {
        self.part_in(space, [0, 0, u32::MAX, u32::MAX])
    }

    /// The same, but only for what is between `[left, top, right, bottom]` if there is anything to convert.
    fn part_in(&self, space: Space, part: [u32; 4]) -> Self {
        if space == self.space {
            return self.clone();
        }
        let pixels = gamut::recolored(&self.pixels, part, self.space, space);
        pixels.map_or_else(|| self.clone(), |pixels| Self { pixels: Arc::new(pixels), space })
    }

    /// The colors, multiplied with their alpha.
    pub fn bytes(&self) -> &[u8] {
        self.pixels.data()
    }

    /// Makes a picture from what [`Self::bytes`] gave.
    pub fn from_bytes([width, height]: [u32; 2], bytes: &[u8]) -> Option<Self> {
        let is_right = |pixel: &[u8; 4]| pixel[..3].iter().all(|channel| *channel <= pixel[3]);
        let is_right = bytes.as_chunks().0.iter().all(is_right);
        let size = IntSize::from_wh(width, height).filter(|_| is_right)?;
        Some(Self::srgb(Arc::new(Pixmap::from_vec(bytes.to_vec(), size)?)))
    }
}

impl Ink {
    /// The same ink with its picture in the space of a surface that a path is filled on, if it is in another
    /// one. `place` goes from the ink's coordinates to those of the path.
    fn converted(&self, space: Space, path: &Path, place: Matrix) -> Option<Self> {
        match self {
            Self::Pattern { picture, repeats, transform } if picture.space != space => {
                let picture = picture.in_space(space);
                Some(Self::Pattern { picture, repeats: *repeats, transform: *transform })
            }
            Self::Picture { picture, transform } if picture.space != space => {
                // Pages keep many small pictures in a large one.
                let way = matrix(place).pre_concat(matrix(*transform)).invert();
                let bounds = way.and_then(|way| path.bounds().transform(way));
                let part = bounds.map_or([0, 0, u32::MAX, u32::MAX], |bounds| {
                    // The pixels around it blend in.
                    let start = |side: f32| (side.floor() - 2.0) as u32;
                    let end = |side: f32| (side.ceil() + 2.0) as u32;
                    [start(bounds.left()), start(bounds.top()), end(bounds.right()), end(bounds.bottom())]
                });
                Some(Self::Picture { picture: picture.part_in(space, part), transform: *transform })
            }
            _ => None,
        }
    }
}

/// Leaves out lines and curves that go nowhere, which have no caps or joins either:
/// <https://html.spec.whatwg.org/multipage/canvas.html#trace-a-path>
fn without_points(commands: &[OutlineCommand]) -> Vec<OutlineCommand> {
    let mut out = Vec::with_capacity(commands.len());
    let (mut start, mut last) = ([0.0; 2], [0.0; 2]);
    // Whether a part of the path has started that has more than its first point.
    let mut is_started = false;
    for command in commands {
        let to = match *command {
            OutlineCommand::Move(to) => {
                (start, last, is_started) = (to, to, false);
                continue;
            }
            OutlineCommand::Close => {
                if is_started {
                    out.push(OutlineCommand::Close);
                }
                (last, is_started) = (start, false);
                continue;
            }
            OutlineCommand::Line(to) if to == last => continue,
            OutlineCommand::Quad(by, to) if by == last && to == last => continue,
            OutlineCommand::Cubic(first, second, to) if [first, second, to] == [last; 3] => continue,
            OutlineCommand::Line(to) | OutlineCommand::Quad(_, to) | OutlineCommand::Cubic(_, _, to) => to,
        };
        if !is_started {
            out.push(OutlineCommand::Move(last));
            is_started = true;
        }
        out.push(*command);
        last = to;
    }
    out
}

/// The outline of a line along a path. The path is in pixels, and the line is
/// drawn before `transform`.
pub fn outline(commands: &[OutlineCommand], line: &Line, transform: Matrix) -> Option<Path> {
    let transform = matrix(transform);
    let path = path(&without_points(commands))?.transform(transform.invert()?)?;
    let scale = (transform.sx * transform.sy - transform.kx * transform.ky).abs().sqrt().clamp(1e-3, 1e3);
    let dash = StrokeDash::new(line.dash.clone(), line.dash_offset);
    let dash = dash.as_ref().map(|dash| (dash, line.dash.iter().sum()));
    let stroke = tiny_skia::Stroke {
        width: line.width,
        miter_limit: line.miter,
        line_cap: match line.cap {
            LineCap::Butt => tiny_skia::LineCap::Butt,
            LineCap::Round => tiny_skia::LineCap::Round,
            LineCap::Square => tiny_skia::LineCap::Square,
        },
        line_join: match line.join {
            LineJoin::Miter => tiny_skia::LineJoin::Miter,
            LineJoin::MiterClip => tiny_skia::LineJoin::MiterClip,
            LineJoin::Round => tiny_skia::LineJoin::Round,
            LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
        },
        dash: None,
    };
    stroked(&path, &stroke, dash, scale)?.transform(transform)
}

/// Whether a point is inside of a path or on its edge.
pub fn contains(path: &Path, even_odd: bool, [x, y]: [f32; 2]) -> bool {
    if !(x.is_finite() && y.is_finite()) {
        return false;
    }
    // What is around the point, drawn large. An edge that goes through the point can fill the pixels on either
    // side of it.
    const SIDE: u32 = 3;
    let Some(mut mask) = Mask::new(SIDE, SIDE) else { return false };
    let half = SIDE as f32 / 2.0;
    let place = Transform::from_translate(-x, -y).post_scale(1e3, 1e3).post_translate(half, half);
    let Some(path) = path.clone().transform(place) else { return false };
    let Some(path) = trimmed(&path, SIDE, SIDE) else { return false };
    mask.fill_path(&path, rule(even_odd), false, Transform::identity());
    mask.data().iter().any(|cover| *cover > 0)
}

pub fn filled(commands: &[OutlineCommand]) -> Option<Path> {
    path(commands)
}

/// A part of a picture in a rectangle, as a path in pixels and what fills it. `transform` is for the rectangle
/// and for the ink.
pub fn image_shape(
    picture: &Picture,
    [x, y, width, height]: [f32; 4],
    to: [f32; 4],
    transform: Matrix,
) -> Option<(Path, Ink)> {
    let (sx, sy) = (to[2] / width, to[3] / height);
    let place = [sx, 0.0, 0.0, sy, to[0] - x * sx, to[1] - y * sy];
    let rect = Rect::from_xywh(to[0], to[1], to[2], to[3])?;
    let path = tiny_skia::PathBuilder::from_rect(rect).transform(matrix(transform))?;
    Some((path, Ink::Picture { picture: picture.clone(), transform: place }))
}

/// Fills a path on a surface of its own, which shows `[left, top, right, bottom]` of the pixels that the path
/// is given in, and has the space that the pen's colors are in. How it goes together with what is there, its
/// shadow and the clip are left for later.
pub fn apart(
    path: &Path,
    even_odd: bool,
    pen: &Pen,
    [left, top, right, bottom]: [i32; 4],
    space: Space,
) -> Option<Surface> {
    let side = |from: i32, to: i32| u32::try_from(to.saturating_sub(from)).ok();
    let mut surface = Surface::new(side(left, right)?, side(top, bottom)?);
    surface.pixels.as_ref()?;
    surface.set_space(space);
    let (left, top) = (left as f32, top as f32);
    let path = path.clone().transform(Transform::from_translate(-left, -top))?;
    let [a, b, c, d, e, f] = pen.transform;
    let transform = [a, b, c, d, e - left, f - top];
    surface.fill(&path, even_odd, &Pen { transform, blend: Blend::OVER, shadow: None, clip: None, ..*pen });
    Some(surface)
}

impl Clip {
    /// A clip by a path, inside of another one.
    pub fn new(
        surface: &Surface,
        path: Option<&Path>,
        even_odd: bool,
        around: Option<&Self>,
    ) -> Option<Self> {
        let pixels = surface.pixels.as_ref()?;
        let mut mask = Mask::new(pixels.width(), pixels.height())?;
        if let Some(path) = path.and_then(|path| trimmed(path, surface.width, surface.height)) {
            mask.fill_path(&fine(path), rule(even_odd), true, Transform::identity());
        }
        if let Some(around) = around {
            for (value, limit) in mask.data_mut().iter_mut().zip(around.0.data()) {
                *value = ((u16::from(*value) * u16::from(*limit) + 127) / 255) as u8;
            }
        }
        Some(Self(Arc::new(mask)))
    }
}

impl Surface {
    pub fn new(width: u32, height: u32) -> Self {
        let fits = width <= MAX_SIDE && height <= MAX_SIDE && width.saturating_mul(height) <= MAX_PIXELS;
        Self {
            width,
            height,
            pixels: if fits { Pixmap::new(width, height).map(Arc::new) } else { None },
            is_opaque: false,
            space: Space::Srgb,
            shown: None,
        }
    }

    /// A surface that cannot be drawn on.
    pub fn unusable(width: u32, height: u32) -> Self {
        Self { width, height, pixels: None, is_opaque: false, space: Space::Srgb, shown: None }
    }

    /// A surface with a picture on it.
    pub fn showing(picture: Picture) -> Self {
        let ([width, height], Picture { pixels, space }) = (picture.size(), picture);
        Self { width, height, pixels: Some(pixels), is_opaque: false, space, shown: None }
    }

    /// Chooses the space of a surface that nothing was drawn on yet.
    pub fn set_space(&mut self, space: Space) {
        (self.space, self.shown) = (space, None);
    }

    pub fn space(&self) -> Space {
        self.space
    }

    pub fn set_opaque(&mut self, is_opaque: bool) {
        self.is_opaque = is_opaque;
        self.settle();
    }

    /// Puts black behind everything if this is opaque.
    fn settle(&mut self) {
        if let Some(pixels) = self.pixels.as_mut().filter(|_| self.is_opaque).map(Arc::make_mut) {
            pixels.data_mut().iter_mut().skip(3).step_by(4).for_each(|alpha| *alpha = 255);
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// The pixels to show, as sRGB.
    pub(crate) fn pixels(&mut self) -> Option<Arc<Pixmap>> {
        let pixels = self.pixels.as_ref()?;
        if self.space == Space::Srgb {
            return Some(pixels.clone());
        }
        // Whoever draws on the surface moves the pixels away from what is remembered here.
        if let Some((from, shown)) = &self.shown
            && from.upgrade().is_some_and(|from| Arc::ptr_eq(&from, pixels))
        {
            return Some(shown.clone());
        }
        let shown = self.picture()?.in_space(Space::Srgb).pixels;
        self.shown = Some((Arc::downgrade(pixels), shown.clone()));
        Some(shown)
    }

    /// How much memory it takes.
    pub fn bytes(&self) -> usize {
        let shown = self.shown.as_ref().map(|(_, shown)| shown);
        self.pixels.iter().chain(shown).map(|pixels| pixels.data().len()).sum()
    }

    /// What it shows now, to draw elsewhere.
    pub fn picture(&self) -> Option<Picture> {
        Some(Picture { pixels: self.pixels.clone()?, space: self.space })
    }

    pub fn clear(&mut self) {
        if let Some(pixels) = self.pixels.as_mut().map(Arc::make_mut) {
            pixels.fill(tiny_skia::Color::TRANSPARENT);
        }
        self.settle();
    }

    /// Makes a path transparent.
    pub fn erase(&mut self, path: &Path, clip: Option<&Clip>) {
        if let Some(pixels) = self.pixels.as_mut().map(Arc::make_mut) {
            let Some(path) = trimmed(path, self.width, self.height) else { return };
            let paint = Paint { blend_mode: BlendMode::Clear, anti_alias: true, ..Paint::default() };
            let clip = clip.map(|clip| &*clip.0);
            pixels.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), clip);
        }
        self.settle();
    }

    /// Fills whole pixels, from left and top to right and bottom, with a color that hides what was there.
    pub fn fill_pixels(&mut self, [left, top, right, bottom]: [usize; 4], color: Color) {
        let Some(pixels) = self.pixels.as_mut().map(Arc::make_mut) else { return };
        let (width, height) = (pixels.width() as usize, pixels.height() as usize);
        let (right, bottom) = (right.min(width), bottom.min(height));
        if left >= right || top >= bottom {
            return;
        }
        let color = tiny_skia::ColorU8::from_rgba(color.r, color.g, color.b, 255).premultiply();
        for row in pixels.pixels_mut()[top * width..bottom * width].chunks_exact_mut(width) {
            row[left..right].fill(color);
        }
    }

    /// Fills a path that is given in pixels.
    pub fn fill(&mut self, path: &Path, even_odd: bool, pen: &Pen) {
        let Some(pixels) = self.pixels.as_mut().map(Arc::make_mut) else { return };
        let converted = pen.ink.converted(self.space, path, pen.transform);
        let pen = &Pen { ink: converted.as_ref().unwrap_or(pen.ink), ..*pen };
        if let Some(shadow) = pen.shadow.filter(Shadow::shows) {
            draw_shadow(pixels, path, even_odd, pen, shadow);
        }
        let Some(path) = trimmed(path, self.width, self.height) else { return };
        let clip = pen.clip.map(|clip| &*clip.0);
        if let Ink::Color(ink) = pen.ink
            && pen.blend == Blend::OVER
        {
            let mut ink = color(*ink);
            ink.apply_opacity(pen.alpha);
            let ink = ink.premultiply().to_color_u8();
            let ink = [ink.red(), ink.green(), ink.blue(), ink.alpha()];
            return filler::fill(pixels, &path, even_odd, ink, clip);
        }
        let path = fine(path);
        let here = Transform::identity();
        let is_global = pen.blend.is_global();
        if is_global || blend::joint(pen.blend.0).is_some() {
            let size = [pixels.width(), pixels.height()];
            // Games draw many small pictures like that.
            let area = if is_global { Some([0, 0, size[0], size[1]]) } else { touched(&path, size) };
            let Some([left, top, width, height]) = area else { return };
            let shift = Transform::from_translate(-(left as f32), -(top as f32));
            let Some(path) = path.into_owned().transform(shift) else { return };
            let Some(mut layer) = Pixmap::new(width, height) else { return };
            if fill_with_ink(&mut layer, &path, even_odd, pen, shift, BlendMode::SourceOver, None).is_none() {
                return;
            }
            let paint = PixmapPaint { blend_mode: pen.blend.0, ..PixmapPaint::default() };
            blend::draw(&mut pixels.as_mut(), &layer, [left as i32, top as i32], &paint, clip);
            return self.settle();
        }
        if fill_with_ink(pixels, &path, even_odd, pen, here, pen.blend.0, clip).is_some()
            && pen.blend != Blend::OVER
        {
            self.settle();
        }
    }

    /// Draws a part of a picture into a rectangle. The pen's ink does not
    /// matter, and its transform is for the rectangle.
    pub fn draw(&mut self, picture: &Picture, from: [f32; 4], to: [f32; 4], pen: &Pen) {
        if let Some((path, ink)) = image_shape(picture, from, to, pen.transform) {
            self.fill(&path, false, &Pen { ink: &ink, ..*pen });
        }
    }

    /// Colors in the surface's space that are not multiplied with their alpha. What is outside is transparent.
    pub fn read(&self, x: i32, y: i32, width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![0; width as usize * height as usize * 4];
        let Some(pixels) = &self.pixels else { return out };
        for (index, to) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let column = i64::from(x) + (index % width as usize) as i64;
            let row = i64::from(y) + (index / width as usize) as i64;
            if let (Ok(column), Ok(row)) = (u32::try_from(column), u32::try_from(row))
                && column < pixels.width()
                && let Some(pixel) = pixels.pixel(column, row)
            {
                let color = pixel.demultiply();
                *to = [color.red(), color.green(), color.blue(), color.alpha()];
            }
        }
        out
    }

    /// Replaces pixels by `[x, y, width, height]` of a picture that is put at a
    /// place.
    pub fn write(&mut self, picture: &Picture, at: [i32; 2], part: [u32; 4]) {
        let Some(pixels) = self.pixels.as_mut().map(Arc::make_mut) else { return };
        let picture = picture.in_space(self.space).pixels;
        let (across, down) = (i64::from(pixels.width()), i64::from(pixels.height()));
        for row in part[1]..part[1].saturating_add(part[3]).min(picture.height()) {
            for column in part[0]..part[0].saturating_add(part[2]).min(picture.width()) {
                let (x, y) = (i64::from(at[0]) + i64::from(column), i64::from(at[1]) + i64::from(row));
                if (0..across).contains(&x)
                    && (0..down).contains(&y)
                    && let Some(pixel) = picture.pixel(column, row)
                {
                    pixels.pixels_mut()[(y * across + x) as usize] = pixel;
                }
            }
        }
        self.settle();
    }

    /// A PNG file, which says what space it has unless that is sRGB.
    pub fn to_png(&self) -> Option<Vec<u8>> {
        const HEADER: usize = 33;
        let mut file = self.pixels.as_ref()?.encode_png().ok()?;
        if let Some(tag) = gamut::png_tag(self.space) {
            file.splice(HEADER..HEADER, tag);
        }
        Some(file)
    }

    /// A JPEG file, with a quality from 0 to 1. What is transparent gets darker,
    /// as if it was on black.
    pub fn to_jpeg(&self, quality: f64) -> Option<Vec<u8>> {
        // Without a profile, others take the colors for sRGB.
        let pixels = self.picture()?.in_space(Space::Srgb).pixels;
        // The colors have their alpha in them already.
        let colors: Vec<u8> =
            pixels.data().as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let mut file = Vec::new();
        let quality = (quality * 100.0).round().clamp(1.0, 100.0) as u8;
        JpegEncoder::new_with_quality(&mut file, quality)
            .encode(&colors, pixels.width(), pixels.height(), ExtendedColorType::Rgb8)
            .ok()?;
        Some(file)
    }
}

/// Fills a path with what a pen draws with. `shift` goes from the surface's pixels, in which the pen is
/// placed, to those of `out`, in which the path is given. Returns `None` if the ink draws nothing.
fn fill_with_ink(
    out: &mut Pixmap,
    path: &Path,
    even_odd: bool,
    pen: &Pen,
    shift: Transform,
    blend_mode: BlendMode,
    clip: Option<&Mask>,
) -> Option<()> {
    let place = matrix(pen.transform).post_concat(shift);
    let copies;
    let shader = match pen.ink {
        Ink::Pattern { picture, repeats, transform } if *repeats != [true, true] => {
            let Some([left, top, width, height]) = touched(path, [out.width(), out.height()]) else {
                return Some(());
            };
            let (left, top) = (left as f32, top as f32);
            let place = matrix(*transform).post_concat(place).post_translate(-left, -top);
            copies = spread([width, height], picture, *repeats, place, pen.smooth)?;
            pattern(&copies, SpreadMode::Repeat, Transform::from_translate(left, top), pen.alpha, false)
        }
        ink => shader(ink, place, pen.alpha, pen.smooth)?,
    };
    let paint = Paint { shader, anti_alias: true, blend_mode, ..Paint::default() };
    out.fill_path(path, &paint, rule(even_odd), Transform::identity(), clip);
    Some(())
}

fn pattern(picture: &Pixmap, edge: SpreadMode, place: Transform, alpha: f32, smooth: bool) -> Shader<'_> {
    let quality = if smooth { FilterQuality::Bilinear } else { FilterQuality::Nearest };
    Pattern::new(picture.as_ref(), edge, quality, alpha, place)
}

fn shader(ink: &Ink, transform: Transform, alpha: f32, smooth: bool) -> Option<Shader<'_>> {
    let point = |[x, y]: [f32; 2]| Point::from_xy(x, y);
    let mut shader = match ink {
        Ink::Color(c) => Shader::SolidColor(color(*c)),
        Ink::Linear { from, to, .. } if from == to => return None,
        Ink::Linear { from, to, stops: list } => {
            LinearGradient::new(point(*from), point(*to), stops(list), SpreadMode::Pad, transform)?
        }
        Ink::Radial { from, to, .. } if from == to => return None,
        Ink::Radial { from: [x, y, r], to: [cx, cy, cr], stops: list } => {
            let (from, to) = (point([*x, *y]), point([*cx, *cy]));
            RadialGradient::new(from, *r, to, *cr, stops(list), SpreadMode::Pad, transform)?
        }
        Ink::Conic { center, start, stops: list } => {
            let start = start.to_degrees();
            let turn = Transform::from_rotate_at(start, center[0], center[1]);
            let transform = transform.pre_concat(turn);
            SweepGradient::new(point(*center), 0.0, 360.0, stops(list), SpreadMode::Pad, transform)?
        }
        Ink::Pattern { picture, transform: own, .. } => {
            return Some(pattern(
                &picture.pixels,
                SpreadMode::Repeat,
                transform.pre_concat(matrix(*own)),
                alpha,
                smooth,
            ));
        }
        Ink::Picture { picture, transform: own } => {
            return Some(pattern(
                &picture.pixels,
                SpreadMode::Pad,
                transform.pre_concat(matrix(*own)),
                alpha,
                smooth,
            ));
        }
    };
    shader.apply_opacity(alpha);
    Some(shader)
}

/// The pixels of a surface that a path can be on, as `[left, top, width, height]`.
fn touched(path: &Path, [width, height]: [u32; 2]) -> Option<[u32; 4]> {
    let bounds = path.bounds();
    let start = |at: f32, limit: u32| ((at.floor() - 1.0).max(0.0) as u32).min(limit);
    let end = |at: f32, limit: u32| ((at.ceil() + 1.0).max(0.0) as u32).min(limit);
    let (left, top) = (start(bounds.left(), width), start(bounds.top(), height));
    let (right, bottom) = (end(bounds.right(), width), end(bounds.bottom(), height));
    (left < right && top < bottom).then(|| [left, top, right - left, bottom - top])
}

/// Copies of a picture in one direction or none, for a part of a surface.
fn spread(
    [width, height]: [u32; 2],
    picture: &Picture,
    repeats: [bool; 2],
    place: Transform,
    smooth: bool,
) -> Option<Pixmap> {
    const FAR: f32 = 1e5;
    let mut out = Pixmap::new(width, height)?;
    let side = |axis: usize| {
        let length = picture.size()[axis] as f32;
        if repeats[axis] { (-FAR, FAR) } else { (0.0, length) }
    };
    let ((left, right), (top, bottom)) = (side(0), side(1));
    let paint = Paint {
        shader: pattern(&picture.pixels, SpreadMode::Repeat, Transform::identity(), 1.0, smooth),
        ..Paint::default()
    };
    out.fill_rect(Rect::from_ltrb(left, top, right, bottom)?, &paint, place, None);
    Some(out)
}

/// <https://html.spec.whatwg.org/multipage/canvas.html#shadows>
fn draw_shadow(pixels: &mut Pixmap, path: &Path, even_odd: bool, pen: &Pen, shadow: Shadow) {
    let deviation = (shadow.blur / 2.0).min(MAX_DEVIATION);
    let offset = Transform::from_translate(shadow.offset[0], shadow.offset[1]);
    let Some(path) = path.clone().transform(offset) else { return };
    let (bounds, reach) = (path.bounds(), 3.0 * deviation + 1.0);
    let clamp = |value: f32, limit: u32| value.clamp(0.0, limit as f32) as u32;
    let (mut left, mut top) = (
        clamp((bounds.left() - reach).floor(), pixels.width()),
        clamp((bounds.top() - reach).floor(), pixels.height()),
    );
    let (mut right, mut bottom) = (
        clamp((bounds.right() + reach).ceil(), pixels.width()),
        clamp((bounds.bottom() + reach).ceil(), pixels.height()),
    );
    if pen.blend.is_global() {
        // What is around the shadow changes too.
        (left, top, right, bottom) = (0, 0, pixels.width(), pixels.height());
    }
    if right <= left || bottom <= top {
        return;
    }
    let region = [left, top, right - left, bottom - top];
    let path = trimmed(&path, pixels.width(), pixels.height()).map(Cow::into_owned);
    let mut solid = color(shadow.color);
    let mask = match (pen.ink, path) {
        (_, None) => Mask::new(region[2], region[3]),
        (Ink::Color(ink), Some(path)) => {
            solid.apply_opacity(f32::from(ink.a) / 255.0 * pen.alpha);
            if deviation > 0.0 && !even_odd {
                blurred(&[(path, Transform::identity())], deviation, region, None)
            } else {
                shape_mask(region, deviation, |mask, shift| {
                    mask.fill_path(&path, rule(even_odd), true, shift);
                    Some(())
                })
            }
        }
        // Where the ink is transparent there is no shadow.
        (_, Some(path)) => shape_mask(region, deviation, |mask, shift| {
            let mut layer = Pixmap::new(mask.width(), mask.height())?;
            let path = path.clone().transform(shift)?;
            let shift = offset.post_concat(shift);
            fill_with_ink(&mut layer, &path, even_odd, pen, shift, BlendMode::SourceOver, None)?;
            for (value, pixel) in mask.data_mut().iter_mut().zip(layer.pixels()) {
                *value = pixel.alpha();
            }
            Some(())
        }),
    };
    let (Some(mask), Some(mut layer)) = (mask, Pixmap::new(region[2], region[3])) else { return };
    let mut paint = Paint { anti_alias: false, ..Paint::default() };
    paint.set_color(solid);
    if let Some(all) = Rect::from_xywh(0.0, 0.0, region[2] as f32, region[3] as f32) {
        layer.fill_rect(all, &paint, Transform::identity(), Some(&mask));
    }
    let paint = PixmapPaint { blend_mode: pen.blend.0, ..PixmapPaint::default() };
    let clip = pen.clip.map(|clip| &*clip.0);
    blend::draw(&mut pixels.as_mut(), &layer, [left as i32, top as i32], &paint, clip);
}

/// How much of a shadow is in each pixel of `[left, top, width, height]`. `draw` draws the shape into a mask,
/// with the way there from the surface's pixels.
fn shape_mask(
    [left, top, width, height]: [u32; 4],
    deviation: f32,
    draw: impl FnOnce(&mut Mask, Transform) -> Option<()>,
) -> Option<Mask> {
    // What is just outside bleeds in.
    let margin = if deviation > 0.0 { (deviation * 3.0).ceil() as u32 + 1 } else { 0 };
    let mut large = Mask::new(width + 2 * margin, height + 2 * margin)?;
    let side = margin as f32;
    draw(&mut large, Transform::from_translate(side - left as f32, side - top as f32))?;
    if margin == 0 {
        return Some(large);
    }
    soften(&mut large, deviation);
    let mut out = Mask::new(width, height)?;
    let (across, width, margin) = (large.width() as usize, width as usize, margin as usize);
    for (to, from) in
        out.data_mut().chunks_exact_mut(width).zip(large.data().chunks_exact(across).skip(margin))
    {
        to.copy_from_slice(&from[margin..margin + width]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = Color { r: 255, g: 0, b: 0, a: 255 };
    const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

    fn square(from: f32, to: f32) -> Path {
        let corners = [[to, from], [to, to], [from, to]];
        let mut commands = vec![OutlineCommand::Move([from, from])];
        commands.extend(corners.map(OutlineCommand::Line));
        filled(&commands).unwrap()
    }

    fn pen(ink: &Ink) -> Pen<'_> {
        Pen {
            ink,
            transform: IDENTITY,
            alpha: 1.0,
            blend: Blend::OVER,
            shadow: None,
            clip: None,
            smooth: true,
        }
    }

    #[test]
    fn whole_pixels_are_filled_like_paths() {
        let color = Color { r: 12, g: 200, b: 77, a: 255 };
        let (mut quick, mut slow) = (Surface::new(20, 20), Surface::new(20, 20));
        quick.fill_pixels([5, 5, 15, 15], color);
        slow.fill(&square(5.0, 15.0), false, &pen(&Ink::Color(color)));
        assert_eq!(quick.read(0, 0, 20, 20), slow.read(0, 0, 20, 20));
        // Only the part on the surface.
        quick.fill_pixels([18, 18, usize::MAX, usize::MAX], color);
        quick.fill_pixels([30, 0, 40, 10], RED);
        assert_eq!(quick.read(19, 19, 1, 1), [12, 200, 77, 255]);
        assert!(!quick.read(0, 0, 20, 20).as_chunks::<4>().0.contains(&[255, 0, 0, 255]));
    }

    #[test]
    fn shapes_clips_and_blends() {
        let mut surface = Surface::new(20, 20);
        let clip = Clip::new(&surface, Some(&square(0.0, 10.0)), false, None);
        let ink = Ink::Color(RED);
        surface.fill(&square(5.0, 15.0), false, &Pen { clip: clip.as_ref(), ..pen(&ink) });
        assert_eq!(surface.read(7, 7, 1, 1), [255, 0, 0, 255]);
        assert_eq!(surface.read(12, 12, 1, 1), [0; 4]);
        surface.fill(&square(0.0, 6.0), false, &Pen { blend: Blend::named("copy").unwrap(), ..pen(&ink) });
        assert_eq!((surface.read(2, 2, 1, 1), surface.read(8, 8, 1, 1)), (vec![255, 0, 0, 255], vec![0; 4]));
        assert_eq!(surface.read(-1, -1, 1, 1), [0; 4]);
    }

    #[test]
    fn shadows_and_lines() {
        let mut surface = Surface::new(30, 30);
        let shadow = Shadow { color: RED, offset: [10.0, 0.0], blur: 0.0 };
        let ink = Ink::Color(Color::BLACK);
        surface.fill(&square(0.0, 10.0), false, &Pen { shadow: Some(shadow), ..pen(&ink) });
        assert_eq!(surface.read(15, 5, 1, 1), [255, 0, 0, 255]);
        let line = Line {
            width: 4.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: vec![5.0, 5.0],
            dash_offset: 0.0,
        };
        let path = [OutlineCommand::Move([0.0, 5.0]), OutlineCommand::Line([20.0, 5.0])];
        let drawn = outline(&path, &line, IDENTITY).unwrap();
        assert!(contains(&drawn, false, [2.0, 6.0]) && !contains(&drawn, false, [7.0, 5.0]));
        // Lines that go nowhere have no caps.
        let line = Line { cap: LineCap::Round, dash: Vec::new(), ..line };
        let at = [5.0, 5.0];
        let point = [OutlineCommand::Move(at), OutlineCommand::Line(at), OutlineCommand::Close];
        assert!(outline(&point, &line, IDENTITY).is_none());
        let bend = [OutlineCommand::Move(at), OutlineCommand::Line(at), OutlineCommand::Line([9.0, 5.0])];
        let drawn = outline(&bend, &line, IDENTITY).unwrap();
        assert!(contains(&drawn, false, [4.0, 5.0]) && contains(&drawn, false, [8.0, 5.0]));
    }

    #[test]
    fn long_curves_are_exact() {
        // The upper left quarter of an ellipse around [50, 25], whose edge is
        // only just outside of the first pixel.
        let reach = 0.552_284_8;
        let (across, down) = (112.0, 28.0);
        let commands = [
            OutlineCommand::Move([50.0, 25.0]),
            OutlineCommand::Line([50.0 - across, 25.0]),
            OutlineCommand::Cubic(
                [50.0 - across, 25.0 - down * reach],
                [50.0 - across * reach, 25.0 - down],
                [50.0, 25.0 - down],
            ),
            OutlineCommand::Close,
        ];
        let mut surface = Surface::new(50, 25);
        surface.fill(&filled(&commands).unwrap(), false, &pen(&Ink::Color(RED)));
        assert_eq!(surface.read(0, 0, 1, 1), [255, 0, 0, 255]);
        assert_eq!(surface.read(49, 24, 1, 1), [255, 0, 0, 255]);
    }

    #[test]
    fn edges_are_inside() {
        let path = square(0.0, 20.0);
        for at in [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [10.0, 20.0], [0.0, 10.0]] {
            assert!(contains(&path, false, at) && contains(&path, true, at), "{at:?}");
        }
        for at in [[10.0, -0.01], [10.0, 20.01], [-0.01, 10.0], [20.01, 10.0], [f32::NAN, 10.0]] {
            assert!(!contains(&path, false, at), "{at:?}");
        }
    }

    #[test]
    fn what_is_beside_a_surface_is_transparent() {
        let mut surface = Surface::new(10, 10);
        surface.fill_pixels([0, 0, 10, 10], RED);
        assert_eq!(surface.read(9, 4, 2, 1), [255, 0, 0, 255, 0, 0, 0, 0]);
        surface.fill(
            &square(0.0, 5.0),
            false,
            &Pen { blend: Blend::named("clear").unwrap(), ..pen(&Ink::Color(RED)) },
        );
        assert_eq!((surface.read(2, 2, 1, 1), surface.read(7, 7, 1, 1)), (vec![0; 4], vec![255, 0, 0, 255]));
    }

    #[test]
    fn shadows_follow_what_is_drawn() {
        // A picture that shows only on its right half.
        let bytes: Vec<u8> = (0..100).flat_map(|at| [255, 0, 0, if at % 10 < 5 { 0 } else { 128 }]).collect();
        let picture = Picture::from_rgba(10, 10, &bytes).unwrap();
        let shadow = Shadow { color: Color { r: 0, g: 0, b: 255, a: 255 }, offset: [0.0, 10.0], blur: 0.0 };
        let ink = Ink::Color(Color::BLACK);
        let mut surface = Surface::new(10, 20);
        let side = [0.0, 0.0, 10.0, 10.0];
        surface.draw(&picture, side, side, &Pen { shadow: Some(shadow), ..pen(&ink) });
        assert_eq!(surface.read(2, 15, 1, 1), [0; 4]);
        assert_eq!(surface.read(7, 15, 1, 1), [0, 0, 255, 128]);
        // One that is blurred shows through the same half, and fades.
        let mut surface = Surface::new(10, 20);
        surface.draw(
            &picture,
            side,
            side,
            &Pen { shadow: Some(Shadow { blur: 2.0, ..shadow }), ..pen(&ink) },
        );
        let alpha = |x: i32| surface.read(x, 15, 1, 1)[3];
        assert!(alpha(0) < alpha(4) && alpha(4) < alpha(7) && alpha(7) <= 128);
    }

    #[test]
    fn small_shapes_take_only_the_pixels_around_them() {
        assert_eq!(touched(&square(5.5, 9.0), [1000, 1000]), Some([4, 4, 6, 6]));
        assert_eq!(touched(&square(-20.0, 3.0), [10, 2]), Some([0, 0, 4, 2]));
        assert_eq!(touched(&square(-20.0, -10.0), [10, 10]), None);
        assert_eq!(touched(&square(20.0, 30.0), [10, 10]), None);
    }

    #[test]
    fn small_shapes_look_like_parts_of_large_ones() {
        // Every pixel of the picture has another color.
        let bytes: Vec<u8> = (0..16).flat_map(|at| [at * 16, 255 - at * 16, 99, 255]).collect();
        let picture = Picture::from_rgba(4, 4, &bytes).unwrap();
        let moved = [1.0, 0.0, 0.0, 1.0, 13.0, 11.0];
        let pattern = |repeats| Ink::Pattern { picture: picture.clone(), repeats, transform: moved };
        let inks = [Ink::Color(RED), pattern([false; 2]), pattern([true, false]), pattern([false, true])];
        for (ink, name) in inks.iter().flat_map(|ink| ["source-over", "hue", "color"].map(|name| (ink, name)))
        {
            let draw = |from: f32, to: f32| {
                let mut surface = Surface::new(30, 30);
                surface.fill_pixels([0, 0, 30, 30], Color { r: 20, g: 90, b: 200, a: 255 });
                let blend = Blend::named(name).unwrap();
                surface.fill(&square(from, to), false, &Pen { blend, smooth: false, ..pen(ink) });
                surface
            };
            let (small, large) = (draw(10.0, 18.0), draw(0.0, 30.0));
            assert_eq!(small.read(10, 10, 8, 8), large.read(10, 10, 8, 8), "{name}");
            assert_eq!(small.read(18, 0, 1, 30), [20, 90, 200, 255].repeat(30), "{name}");
        }
        // One that is nowhere still clears the rest of a copy.
        let mut surface = Surface::new(10, 10);
        surface.fill_pixels([0, 0, 10, 10], RED);
        let blend = Blend::named("copy").unwrap();
        surface.fill(&square(20.0, 30.0), false, &Pen { blend, ..pen(&inks[1]) });
        assert_eq!(surface.read(5, 5, 1, 1), [0; 4]);
    }

    #[test]
    fn shadows_that_are_hidden_are_not_drawn() {
        let mut surface = Surface::new(10, 10);
        let ink = Ink::Color(Color { r: 0, g: 255, b: 0, a: 255 });
        let blend = Blend::named("destination-atop").unwrap();
        let shadow = Some(Shadow { color: RED, offset: [0.0; 2], blur: 0.0 });
        surface.fill(&square(0.0, 10.0), false, &Pen { blend, shadow, ..pen(&ink) });
        assert_eq!(surface.read(5, 5, 1, 1), [0, 255, 0, 255]);
        // Only what was drawn last stays of a copy.
        let (blend, shadow) =
            (Blend::named("copy").unwrap(), Shadow { color: RED, offset: [5.0, 0.0], blur: 0.0 });
        surface.fill(&square(0.0, 3.0), false, &Pen { blend, shadow: Some(shadow), ..pen(&ink) });
        assert_eq!((surface.read(1, 1, 1, 1), surface.read(6, 1, 1, 1)), (vec![0, 255, 0, 255], vec![0; 4]));
    }

    #[test]
    fn surfaces_have_a_color_space() {
        let near = |a: Vec<u8>, b: [u8; 4]| {
            assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1), "{a:?} is not {b:?}");
        };
        // A picture of red, green and blue that is next to each other.
        let bytes: Vec<u8> = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]
            .iter()
            .flat_map(|color| color.repeat(8))
            .collect();
        let picture = Picture::from_rgba(24, 1, &bytes).unwrap();
        let mut surface = Surface::new(8, 8);
        surface.set_space(Space::DisplayP3);
        let ink = Ink::Color(Color::BLACK);
        let whole = [0.0, 0.0, 8.0, 8.0];
        surface.draw(&picture, [0.0, 0.0, 8.0, 1.0], whole, &pen(&ink));
        near(surface.read(4, 4, 1, 1), [234, 51, 35, 255]);
        // Only what is needed is converted, wherever that is.
        surface.draw(&picture, [16.0, 0.0, 8.0, 1.0], whole, &Pen { smooth: false, ..pen(&ink) });
        near(surface.read(0, 0, 1, 1), [0, 0, 245, 255]);
        near(surface.read(7, 7, 1, 1), [0, 0, 245, 255]);
        let red = Picture::from_rgba(1, 1, &[255, 0, 0, 255]).unwrap();
        let ink = Ink::Pattern { picture: red.clone(), repeats: [true; 2], transform: IDENTITY };
        surface.fill(&square(0.0, 8.0), false, &pen(&ink));
        near(surface.read(4, 4, 1, 1), [234, 51, 35, 255]);
        // It is shown as what it means, and converted once until it is drawn on.
        let shown = surface.pixels().unwrap();
        near(shown.data()[..4].to_vec(), [255, 0, 0, 255]);
        assert!(Arc::ptr_eq(&shown, &surface.pixels().unwrap()));
        surface.fill_pixels([0, 0, 8, 8], Color { r: 187, g: 0, b: 0, a: 255 });
        near(surface.pixels().unwrap().data()[..4].to_vec(), [205, 0, 0, 255]);
        let mut other = Surface::new(1, 1);
        other.write(&surface.picture().unwrap(), [0, 0], [0, 0, 1, 1]);
        near(other.read(0, 0, 1, 1), [205, 0, 0, 255]);
        // Without anything to convert, the pixels are those of the picture.
        assert!(Arc::ptr_eq(&red.in_space(Space::Srgb).pixels, &red.pixels));
        assert!(Arc::ptr_eq(&other.pixels().unwrap(), other.pixels.as_ref().unwrap()));
    }
}
