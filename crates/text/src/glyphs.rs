//! What drawing needs of fonts, which works on any thread.

use crate::color::{self, ColorGlyph};
use crate::fonts::outline;
use crate::{FaceId, FontData, FontFile, OutlineCommand};
use skrifa::raw::types::Matrix;
use skrifa::{Font, GlyphId, HintOptions, RasterTarget, ScalerFont};
use spook_css::{Color, FontStyle};
use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

/// The most fonts that are kept fitted to pixels.
const MAX_FITTED: usize = 64;

pub struct Drawn {
    pub font: Font,
    pub data: FontData,
    pub scaler: ScalerFont,
    /// Where it is on the axes that it has.
    pub variations: Vec<([u8; 4], f32)>,
    /// Changes to the letters that the font cannot do itself.
    pub is_bold: bool,
    /// How far letters lean to the right, for each unit up.
    pub slant: f32,
    /// Whether the font has instructions for letters.
    pub substitutes: bool,
    /// The palette, if there are glyphs with colors.
    pub colors: Option<Vec<Color>>,
}

impl Drawn {
    /// How far letters lean at an angle in degrees, for each unit up.
    pub(crate) fn slant(angle: f32) -> f32 {
        if angle == FontStyle::USUAL_ANGLE {
            return Glyphs::SLANT;
        }
        // Nobody could read what leans even more.
        angle.clamp(-45.0, 45.0).to_radians().tan()
    }
}

/// Something that a font stays for. All of them are the same, as [`FaceId`] tells
/// which one it is.
#[derive(Clone, Default)]
pub struct Held {
    _font: Option<Arc<Drawn>>,
}

impl Held {
    pub(crate) fn new(font: &Arc<Drawn>) -> Self {
        Self { _font: Some(font.clone()) }
    }
}

impl PartialEq for Held {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Held")
    }
}

/// Fonts by their slots.
#[derive(Default)]
struct Faces {
    slots: Vec<Option<(FaceId, Arc<Drawn>)>>,
    free: Vec<usize>,
    /// How many there were until now.
    count: u32,
}

impl Faces {
    fn get(&self, id: FaceId) -> Option<&Arc<Drawn>> {
        let (own, face) = self.slots.get(id.slot())?.as_ref()?;
        (*own == id).then_some(face)
    }
}

/// The glyphs of all that some [`Fonts`](crate::Fonts) have loaded. Each copy
/// knows the same fonts, also later ones, and can be on a thread of its own.
#[derive(Default)]
pub struct Glyphs {
    faces: Arc<RwLock<Faces>>,
    /// Those that fit glyphs to pixels, by face and size.
    fitted: HashMap<(FaceId, u32), ScalerFont>,
}

impl Clone for Glyphs {
    fn clone(&self) -> Self {
        Self { faces: self.faces.clone(), fitted: HashMap::new() }
    }
}

impl Glyphs {
    /// How far slanted letters usually lean, for each unit up.
    pub const SLANT: f32 = 0.25;
    /// How much wider bold strokes are, in ems.
    pub const BOLD: f32 = 1.0 / 32.0;

    /// What another program needs to show the same glyphs.
    pub fn file(&self, face: FaceId) -> Option<FontFile> {
        FontFile::of(&*self.get(face)?)
    }

    pub(crate) fn add(&self, face: Arc<Drawn>) -> FaceId {
        let mut faces = self.faces.write().unwrap_or_else(PoisonError::into_inner);
        let slot = faces.free.pop().unwrap_or(faces.slots.len());
        let id = FaceId::new(faces.count, slot);
        faces.count = faces.count.wrapping_add(1);
        match faces.slots.get_mut(slot) {
            Some(free) => *free = Some((id, face)),
            None => faces.slots.push(Some((id, face))),
        }
        id
    }

    pub(crate) fn forget(&self, id: FaceId) {
        let mut faces = self.faces.write().unwrap_or_else(PoisonError::into_inner);
        if faces.get(id).is_some() {
            faces.slots[id.slot()] = None;
            faces.free.push(id.slot());
        }
    }

    fn get(&self, id: FaceId) -> Option<Arc<Drawn>> {
        self.faces.read().unwrap_or_else(PoisonError::into_inner).get(id).cloned()
    }

    /// The outline of a glyph, or `None` if it has nothing to draw.
    pub fn outline(&mut self, face: FaceId, glyph: u32) -> Option<Vec<OutlineCommand>> {
        self.outline_for(face, glyph, None)
    }

    /// The same, still in ems, but with its horizontal edges moved to whole
    /// pixels if there are this many of them in an em.
    pub fn outline_for(
        &mut self,
        id: FaceId,
        glyph: u32,
        pixels: Option<f32>,
    ) -> Option<Vec<OutlineCommand>> {
        let face = self.get(id)?;
        let lean = Matrix { xy: face.slant, ..Matrix::default() };
        let commands = match pixels {
            None => {
                let scale = 1.0 / f32::from(face.font.units_per_em());
                outline(&face.scaler, GlyphId::new(glyph), scale, lean)?
            }
            Some(pixels) => {
                if !self.fitted.contains_key(&(id, pixels.to_bits())) {
                    // Those of fonts that are gone would keep their files.
                    let faces = self.faces.read().unwrap_or_else(PoisonError::into_inner);
                    self.fitted.retain(|(id, _), _| faces.get(*id).is_some());
                    drop(faces);
                    if self.fitted.len() >= MAX_FITTED {
                        self.fitted.clear();
                    }
                }
                let scaler = self.fitted.entry((id, pixels.to_bits())).or_insert_with(|| {
                    // Without instructions in the font, the shapes decide. That
                    // only suits glyphs that stand for a letter.
                    let options = if face.substitutes {
                        HintOptions::interpreter()
                    } else {
                        HintOptions::auto_fallback()
                    };
                    let options = options.with_target(RasterTarget::Light);
                    ScalerFont::hinted(face.font.clone(), pixels, options.with_preserve_linear_metrics(true))
                });
                outline(scaler, GlyphId::new(glyph), 1.0 / pixels, lean)?
            }
        };
        if face.is_bold {
            // Two copies next to each other have wider strokes.
            let moved = |by: f32| commands.iter().map(move |command| command.moved(by));
            return Some(moved(-Self::BOLD / 2.0).chain(moved(Self::BOLD / 2.0)).collect());
        }
        Some(commands)
    }

    /// Whether some glyphs of a font have colors.
    pub fn has_colors(&self, face: FaceId) -> bool {
        self.get(face).is_some_and(|face| face.colors.is_some())
    }

    /// A glyph with colors of its own, if it is one.
    pub fn color_glyph(&self, face: FaceId, glyph: u32) -> Option<ColorGlyph> {
        let face = self.get(face)?;
        let colors = face.colors.as_ref()?;
        if face.data.has_pictures() {
            return color::picture(&face.data.picture(glyph)?, GlyphId::new(glyph));
        }
        color::glyph(&face.font, &face.scaler, colors, glyph)
    }
}
