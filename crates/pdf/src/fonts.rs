//! Fonts as files have them.

use krilla::Document;
use krilla::geom::Point;
use krilla::text::{Font, GlyphId, KrillaGlyph, Tag};
use spook_graphics::Rasterizer;
use spook_text::{FaceId, FontFile};
use std::collections::HashMap;
use std::rc::Rc;

pub struct Face {
    /// `None` if it cannot be in a file, so that only its shapes can.
    pub font: Option<Font>,
    pub file: FontFile,
}

#[derive(Default)]
pub struct Fonts(HashMap<FaceId, Option<Rc<Face>>>);

impl Fonts {
    /// `glyph` is one that is needed.
    pub fn face(&mut self, rasterizer: &Rasterizer, id: FaceId, glyph: u32) -> Option<Rc<Face>> {
        let load = || {
            let file = rasterizer.glyphs().file(id)?;
            let variations: Vec<(Tag, f32)> =
                file.variations.iter().map(|(name, value)| (Tag::new(name), *value)).collect();
            let font = Font::new_variable(crate::data(file.data.clone()), file.index, &variations);
            let font = font.filter(|font| is_usable(font, glyph));
            Some(Rc::new(Face { font, file }))
        };
        self.0.entry(id).or_insert_with(load).clone()
    }
}

/// Whether a font can be written. A file with one that cannot is lost, so this
/// is found out with another file.
fn is_usable(font: &Font, glyph: u32) -> bool {
    let mut document = Document::new();
    let mut page = document.start_page();
    let mut surface = page.surface();
    let glyph = KrillaGlyph::new(GlyphId::new(glyph), 0.0, 0.0, 0.0, 0.0, 0..1, None);
    surface.draw_glyphs(Point::from_xy(0.0, 0.0), &[glyph], font.clone(), "a", 10.0, false);
    surface.finish();
    page.finish();
    document.finish().is_ok()
}
