//! Pictures of glyphs that paint themselves:
//! <https://learn.microsoft.com/en-us/typography/opentype/spec/colr>

use crate::rasterizer::path;
use spook_css::Color;
use spook_text::{Coat, CompositeMode, Extend, Shape, Step, Tint};
use tiny_skia::{
    BlendMode, FillRule, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint,
    Point, RadialGradient, Rect, Shader, SpreadMode, SweepGradient, Transform,
};

/// The longest side of a picture.
const MAX_SIDE: f32 = 1024.0;
/// How deep groups can be in each other.
const MAX_GROUPS: usize = 16;

/// Pixels, and how far their corner is from the start of the glyph.
pub type Picture = (Pixmap, [i32; 2]);

/// Makes the picture of a glyph.
/// `size` is how many pixels there are in an em, and `text` the color of the
/// text, which is opaque.
pub fn paint(steps: &[Step], area: [f32; 4], size: f32, text: Color) -> Option<Picture> {
    let [left, top, width, height] = area.map(|n| n * size);
    if !(width > 0.0 && height > 0.0) || width.max(height) > MAX_SIDE {
        return None;
    }
    let corner = [left.floor() - 1.0, top.floor() - 1.0];
    let [right, bottom] = [(left + width).ceil() + 1.0, (top + height).ceil() + 1.0];
    let sides = [right - corner[0], bottom - corner[1]].map(|side| side as u32);
    let place = Transform::from_row(size, 0.0, 0.0, size, -corner[0], -corner[1]);
    let mut painter = Painter {
        sides,
        place,
        text,
        layers: vec![(Pixmap::new(sides[0], sides[1])?, BlendMode::SourceOver)],
        skipped: 0,
        clips: Vec::new(),
    };
    for step in steps {
        painter.take(step)?;
    }
    Some((painter.layers.swap_remove(0).0, corner.map(|n| n as i32)))
}

struct Painter {
    sides: [u32; 2],
    /// From ems to pixels.
    place: Transform,
    text: Color,
    /// Each with how it goes onto the one below.
    layers: Vec<(Pixmap, BlendMode)>,
    /// How many groups were too deep.
    skipped: usize,
    clips: Vec<Clip>,
}

/// `None` as a path is one that nothing is in.
struct Clip {
    path: Option<Path>,
    /// Where this and all around it overlap, once anything needed that.
    mask: Option<Mask>,
}

impl Painter {
    fn take(&mut self, step: &Step) -> Option<()> {
        match step {
            Step::Clip(outline) => {
                let path = path(outline).and_then(|path| path.transform(self.place));
                self.clips.push(Clip { path, mask: None });
            }
            Step::Unclip => _ = self.clips.pop(),
            Step::Fill(coat) => self.fill(coat)?,
            Step::Group(_) if self.layers.len() > MAX_GROUPS => self.skipped += 1,
            Step::Group(mode) => {
                self.layers.push((Pixmap::new(self.sides[0], self.sides[1])?, blend(*mode)));
            }
            Step::Ungroup if self.skipped > 0 => self.skipped -= 1,
            Step::Ungroup if self.layers.len() > 1 => {
                let (layer, blend_mode) = self.layers.pop()?;
                self.cover(self.clips.len())?;
                let mask = self.clips.last().and_then(|clip| clip.mask.as_ref());
                let paint = PixmapPaint { blend_mode, ..PixmapPaint::default() };
                let below = &mut self.layers.last_mut()?.0;
                crate::effects::blend::draw(&mut below.as_mut(), &layer, [0, 0], &paint, mask);
            }
            Step::Ungroup => {}
        }
        Some(())
    }

    /// Makes the mask of the first clips together.
    fn cover(&mut self, count: usize) -> Option<()> {
        let start =
            self.clips[..count].iter().rposition(|clip| clip.mask.is_some()).map_or(0, |last| last + 1);
        for index in start..count {
            let mut mask = Mask::new(self.sides[0], self.sides[1])?;
            let (around, clip) = self.clips.split_at_mut(index);
            if let Some(path) = &clip[0].path {
                mask.fill_path(path, FillRule::Winding, true, Transform::identity());
            }
            if let Some(around) = around.last().and_then(|clip| clip.mask.as_ref()) {
                for (cover, limit) in mask.data_mut().iter_mut().zip(around.data()) {
                    *cover = ((u16::from(*cover) * u16::from(*limit) + 127) / 255) as u8;
                }
            }
            clip[0].mask = Some(mask);
        }
        Some(())
    }

    fn fill(&mut self, coat: &Coat) -> Option<()> {
        let Some(shader) = self.shader(coat) else { return Some(()) };
        let around = self.clips.len().saturating_sub(1);
        // One shape needs no mask, which is what nearly all of them are.
        self.cover(around)?;
        let mask = around.checked_sub(1).and_then(|last| self.clips[last].mask.as_ref());
        let whole;
        let path = match self.clips.last() {
            Some(clip) => match &clip.path {
                Some(path) => path,
                None => return Some(()),
            },
            None => {
                let [width, height] = self.sides.map(|side| side as f32);
                whole = PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, width, height)?);
                &whole
            }
        };
        let paint = Paint { shader, anti_alias: true, ..Paint::default() };
        self.layers.last_mut()?.0.fill_path(path, &paint, FillRule::Winding, Transform::identity(), mask);
        Some(())
    }

    fn color(&self, tint: Tint) -> tiny_skia::Color {
        let Color { r, g, b, a } = tint.color.unwrap_or(self.text);
        let mut color = tiny_skia::Color::from_rgba8(r, g, b, a);
        color.apply_opacity(tint.alpha);
        color
    }

    /// `None` if nothing shows.
    fn shader(&self, coat: &Coat) -> Option<Shader<'static>> {
        let (shape, stops, extend, place) = match coat {
            Coat::Plain(tint) => return Some(Shader::SolidColor(self.color(*tint))),
            Coat::Gradient { shape, stops, extend, place } => (shape, stops, extend, place),
        };
        let stops: Vec<_> =
            stops.iter().map(|(at, tint)| GradientStop::new(*at, self.color(*tint))).collect();
        let [xx, yx, xy, yy, dx, dy] = *place;
        let place = self.place.pre_concat(Transform::from_row(xx, yx, xy, yy, dx, dy));
        let spread = match extend {
            Extend::Repeat => SpreadMode::Repeat,
            Extend::Reflect => SpreadMode::Reflect,
            _ => SpreadMode::Pad,
        };
        let point = |x: f32, y: f32| Point::from_xy(x, y);
        match *shape {
            Shape::Linear([ax, ay], [bx, by]) => {
                LinearGradient::new(point(ax, ay), point(bx, by), stops, spread, place)
            }
            Shape::Radial([ax, ay, a], [bx, by, b]) => {
                RadialGradient::new(point(ax, ay), a, point(bx, by), b, stops, spread, place)
            }
            Shape::Sweep([x, y], [start, end]) => {
                // The angles are clockwise, and up is up.
                let place = place.pre_concat(Transform::from_row(1.0, 0.0, 0.0, -1.0, 0.0, 2.0 * y));
                SweepGradient::new(point(x, y), start, end, stops, spread, place)
            }
        }
    }
}

fn blend(mode: CompositeMode) -> BlendMode {
    match mode {
        CompositeMode::Clear => BlendMode::Clear,
        CompositeMode::Src => BlendMode::Source,
        CompositeMode::Dest => BlendMode::Destination,
        CompositeMode::DestOver => BlendMode::DestinationOver,
        CompositeMode::SrcIn => BlendMode::SourceIn,
        CompositeMode::DestIn => BlendMode::DestinationIn,
        CompositeMode::SrcOut => BlendMode::SourceOut,
        CompositeMode::DestOut => BlendMode::DestinationOut,
        CompositeMode::SrcAtop => BlendMode::SourceAtop,
        CompositeMode::DestAtop => BlendMode::DestinationAtop,
        CompositeMode::Xor => BlendMode::Xor,
        CompositeMode::Plus => BlendMode::Plus,
        CompositeMode::Screen => BlendMode::Screen,
        CompositeMode::Overlay => BlendMode::Overlay,
        CompositeMode::Darken => BlendMode::Darken,
        CompositeMode::Lighten => BlendMode::Lighten,
        CompositeMode::ColorDodge => BlendMode::ColorDodge,
        CompositeMode::ColorBurn => BlendMode::ColorBurn,
        CompositeMode::HardLight => BlendMode::HardLight,
        CompositeMode::SoftLight => BlendMode::SoftLight,
        CompositeMode::Difference => BlendMode::Difference,
        CompositeMode::Exclusion => BlendMode::Exclusion,
        CompositeMode::Multiply => BlendMode::Multiply,
        CompositeMode::HslHue => BlendMode::Hue,
        CompositeMode::HslSaturation => BlendMode::Saturation,
        CompositeMode::HslColor => BlendMode::Color,
        CompositeMode::HslLuminosity => BlendMode::Luminosity,
        _ => BlendMode::SourceOver,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_text::OutlineCommand as Out;

    fn square(x: f32, y: f32, side: f32) -> Step {
        let corners = [[x + side, y], [x + side, y + side], [x, y + side]];
        let mut commands = vec![Out::Move([x, y])];
        commands.extend(corners.map(Out::Line));
        commands.push(Out::Close);
        Step::Clip(commands)
    }

    fn plain(r: u8, g: u8, b: u8) -> Step {
        Step::Fill(Coat::Plain(Tint { color: Some(Color { r, g, b, a: 255 }), alpha: 1.0 }))
    }

    /// The color at a place in ems, of a glyph that is one em wide and high.
    fn at(steps: &[Step], x: f32, y: f32) -> [u8; 4] {
        let text = Color { r: 1, g: 2, b: 3, a: 255 };
        let (picture, corner) = paint(steps, [0.0, 0.0, 1.0, 1.0], 100.0, text).unwrap();
        let [x, y] = [x * 100.0 - corner[0] as f32, y * 100.0 - corner[1] as f32];
        let pixel = picture.pixel(x as u32, y as u32).unwrap().demultiply();
        [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
    }

    #[test]
    fn clips_are_inside_of_each_other() {
        let steps =
            [square(0.0, 0.0, 0.6), square(0.4, 0.4, 0.6), plain(255, 0, 0), Step::Unclip, Step::Unclip];
        assert_eq!(at(&steps, 0.5, 0.5), [255, 0, 0, 255]);
        assert_eq!(at(&steps, 0.2, 0.2)[3], 0);
        assert_eq!(at(&steps, 0.8, 0.8)[3], 0);
    }

    #[test]
    fn groups_are_blended_as_a_whole() {
        let steps = [
            square(0.0, 0.0, 0.6),
            plain(255, 0, 0),
            Step::Unclip,
            Step::Group(CompositeMode::SrcIn),
            square(0.4, 0.4, 0.6),
            plain(0, 0, 255),
            Step::Unclip,
            Step::Ungroup,
        ];
        assert_eq!(at(&steps, 0.5, 0.5), [0, 0, 255, 255]);
        assert_eq!(at(&steps, 0.2, 0.2)[3], 0);
        assert_eq!(at(&steps, 0.8, 0.8)[3], 0);
    }

    #[test]
    fn gradients_go_from_color_to_color() {
        let tint = |color| Tint { color, alpha: 1.0 };
        let stops = vec![(0.0, tint(None)), (1.0, tint(Some(Color { r: 201, g: 202, b: 203, a: 255 })))];
        let shape = Shape::Linear([0.0, 0.0], [500.0, 0.0]);
        // Up is up in the font, and there are 1000 units in an em.
        let place = [0.001, 0.0, 0.0, -0.001, 0.0, 1.0];
        let steps = [Step::Fill(Coat::Gradient { shape, stops, extend: Extend::Reflect, place })];
        let middle = at(&steps, 0.25, 0.5);
        assert!(middle[0].abs_diff(101) < 4, "{middle:?}");
        assert!(at(&steps, 0.505, 0.5)[0] > 190);
        assert!(at(&steps, 0.99, 0.5)[0] < 10);
    }
}
