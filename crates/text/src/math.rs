//! What fonts say about formulas:
//! <https://w3c.github.io/mathml-core/#opentype-math-table>

use crate::fonts::{Cache, Face, Fonts};
use crate::{FaceId, FontRequest, Glyph, GlyphRun, Held, ShapedText, TextShaper};
use skrifa::GlyphId;
use skrifa::raw::TableProvider;
use skrifa::raw::tables::math::{Math, PartFlags, StretchAxis};
use std::sync::Arc;

pub use skrifa::raw::tables::math::MathConstant;

/// More pieces than this never make one sign.
const MAX_PIECES: f32 = 4000.0;

/// Where a sign grows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Growth {
    Across,
    Down,
}

/// What formulas need to know about text, beyond its width.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ink {
    /// How far it really goes above and below the baseline.
    pub above: f32,
    pub below: f32,
    /// How far it leans over what comes after it.
    pub lean: f32,
}

/// A sign as large as it was asked to be.
#[derive(Clone, Debug)]
pub struct Stretched {
    pub shaped: Arc<ShapedText>,
    pub ink: Ink,
}

/// A piece of a sign, in font units.
#[derive(Clone, Copy)]
struct Part {
    glyph: GlyphId,
    /// How much of its start and end can overlap others.
    start: f32,
    end: f32,
    length: f32,
    repeats: bool,
}

struct Assembly {
    parts: Vec<Part>,
    overlap: f32,
    lean: f32,
}

type Composed = (char, Growth, char, char, Option<char>, Option<char>);

/// Larger glyphs with how long they are, and how to make one of any size.
type Ways = (Vec<(GlyphId, f32)>, Option<Assembly>);

/// Signs made of others: what repeats, the bottom or left end, the middle, and
/// the top or right end. From <https://w3c.github.io/mathml-core/#unicode-based-glyph-assemblies>
const UNICODE: [Composed; 41] = {
    use Growth::{Across, Down};
    [
        ('(', Down, '⎜', '⎝', None, Some('⎛')),
        (')', Down, '⎟', '⎠', None, Some('⎞')),
        ('=', Across, '=', '=', None, None),
        ('[', Down, '⎢', '⎣', None, Some('⎡')),
        (']', Down, '⎥', '⎦', None, Some('⎤')),
        ('_', Across, '_', '_', None, None),
        ('{', Down, '⎪', '⎩', Some('⎨'), Some('⎧')),
        ('|', Down, '|', '|', None, None),
        ('}', Down, '⎪', '⎭', Some('⎬'), Some('⎫')),
        ('¯', Across, '¯', '¯', None, None),
        ('‖', Down, '‖', '‖', None, None),
        ('‾', Across, '‾', '‾', None, None),
        ('←', Across, '⎯', '←', None, Some('⎯')),
        ('↑', Down, '⏐', '⏐', None, Some('↑')),
        ('→', Across, '⎯', '⎯', None, Some('→')),
        ('↓', Down, '⏐', '↓', None, Some('⏐')),
        ('↔', Across, '⎯', '←', None, Some('→')),
        ('↕', Down, '⏐', '↓', None, Some('↑')),
        ('↤', Across, '⎯', '←', None, Some('⊣')),
        ('↦', Across, '⎯', '⊢', None, Some('→')),
        ('↼', Across, '⎯', '↼', None, Some('⎯')),
        ('↽', Across, '⎯', '↽', None, Some('⎯')),
        ('⇀', Across, '⎯', '⎯', None, Some('⇀')),
        ('⇁', Across, '⎯', '⎯', None, Some('⇁')),
        ('∣', Down, '∣', '∣', None, None),
        ('∥', Down, '∥', '∥', None, None),
        ('⌈', Down, '⎢', '⎢', None, Some('⎡')),
        ('⌉', Down, '⎥', '⎥', None, Some('⎤')),
        ('⌊', Down, '⎢', '⎣', None, None),
        ('⌋', Down, '⎥', '⎦', None, None),
        ('⎰', Down, '⎪', '⎭', None, Some('⎧')),
        ('⎱', Down, '⎪', '⎩', None, Some('⎫')),
        ('⟵', Across, '⎯', '←', None, Some('⎯')),
        ('⟶', Across, '⎯', '⎯', None, Some('→')),
        ('⟷', Across, '⎯', '←', None, Some('→')),
        ('⥎', Across, '⎯', '↼', None, Some('⇀')),
        ('⥐', Across, '⎯', '↽', None, Some('⇁')),
        ('⥚', Across, '⎯', '↼', None, Some('⊣')),
        ('⥛', Across, '⎯', '⊢', None, Some('⇀')),
        ('⥞', Across, '⎯', '↽', None, Some('⊣')),
        ('⥟', Across, '⎯', '⊢', None, Some('⇁')),
    ]
};

impl Face {
    fn math(&self) -> Option<Math<'_>> {
        self.font.tables().math().ok()
    }

    /// How wide a glyph is, and how far it goes above and below the baseline.
    fn size(&self, glyph: GlyphId) -> [f32; 3] {
        let metrics = self.font.glyph_metrics();
        let [above, below] =
            metrics.extents(glyph).map_or([0.0; 2], |ink| [ink.y_bearing, ink.height - ink.y_bearing]);
        [metrics.h_advance(glyph), above, below]
    }

    /// How long a glyph is where it grows.
    fn length(&self, glyph: GlyphId, growth: Growth) -> f32 {
        let [width, above, below] = self.size(glyph);
        if growth == Growth::Across { width } else { above + below }
    }

    fn lean(&self, glyph: GlyphId) -> f32 {
        let info = self.math().and_then(|math| math.math_glyph_info().ok());
        let leans = info.and_then(|info| info.math_italics_correction_info()?.ok());
        leans.and_then(|leans| leans.correction(glyph)).unwrap_or(0) as f32
    }

    /// Larger glyphs for the same sign with how long they are, and how to make
    /// one of any size. `None` if the font says nothing about this one.
    fn growth(&self, c: char, glyph: GlyphId, growth: Growth) -> Option<Ways> {
        let Some(variants) = self.math().and_then(|math| math.math_variants().ok()) else {
            return self.composed(c, growth).map(|assembly| (Vec::new(), Some(assembly)));
        };
        let axis = if growth == Growth::Across { StretchAxis::Horizontal } else { StretchAxis::Vertical };
        let ways = variants.glyph_construction(glyph, axis)?;
        let larger = ways.math_glyph_variant_records().iter();
        let larger =
            larger.map(|way| (way.variant_glyph().into(), f32::from(way.advance_measurement().to_u16())));
        let overlap = f32::from(variants.min_connector_overlap().to_u16());
        let assembly = ways.glyph_assembly().and_then(Result::ok).map(|assembly| Assembly {
            parts: assembly
                .part_records()
                .iter()
                .map(|part| Part {
                    glyph: part.glyph_id().into(),
                    start: f32::from(part.start_connector_length().to_u16()),
                    end: f32::from(part.end_connector_length().to_u16()),
                    length: f32::from(part.full_advance().to_u16()),
                    repeats: part.part_flags().contains(PartFlags::EXTENDER_FLAG),
                })
                .collect(),
            overlap,
            lean: f32::from(assembly.italics_correction().value().to_i16()),
        });
        Some((larger.collect(), assembly.filter(Assembly::is_valid)))
    }

    fn composed(&self, c: char, growth: Growth) -> Option<Assembly> {
        let (.., repeated, first, middle, last) =
            UNICODE.into_iter().find(|(sign, way, ..)| (*sign, *way) == (c, growth))?;
        let part = |c: char, repeats: bool| {
            let glyph = self.font.charmap().map_unicode(c)?;
            Some(Part { glyph, start: 0.0, end: 0.0, length: self.length(glyph, growth), repeats })
        };
        let mut parts = vec![part(first, false)?, part(repeated, true)?];
        if let Some(middle) = middle {
            parts.extend([part(middle, false)?, part(repeated, true)?]);
        }
        if let Some(last) = last {
            parts.push(part(last, false)?);
        }
        Some(Assembly { parts, overlap: 0.0, lean: 0.0 }).filter(Assembly::is_valid)
    }
}

impl Assembly {
    fn sums(&self, repeats: bool) -> (f32, f32) {
        let parts = self.parts.iter().filter(|part| part.repeats == repeats);
        parts.fold((0.0, 0.0), |(count, length), part| (count + 1.0, length + part.length))
    }

    /// Whether repeating parts makes it longer.
    fn is_valid(&self) -> bool {
        let (count, length) = self.sums(true);
        count > 0.0 && length - self.overlap * count > 0.0
    }

    /// How often some parts repeat to get to a length, how much they all
    /// overlap, and how long they are then.
    fn fit(&self, target: f32) -> (usize, f32, f32) {
        let (repeated, repeated_length) = self.sums(true);
        let (single, single_length) = self.sums(false);
        let growth = repeated_length - self.overlap * repeated;
        let missing = target - single_length + self.overlap * (single - 1.0);
        let times = (missing / growth).ceil().clamp(0.0, MAX_PIECES / repeated);
        let count = single + times * repeated;
        let length = single_length + times * repeated_length;
        if count <= 1.0 {
            return (times as usize, 0.0, length);
        }
        let last = self.parts.len() - 1;
        let mut overlap = (length - target) / (count - 1.0);
        for (index, part) in self.parts.iter().enumerate() {
            if index != last || part.repeats {
                overlap = overlap.min(part.end);
            }
            if index != 0 || part.repeats {
                overlap = overlap.min(part.start);
            }
        }
        // Parts from Unicode do not overlap, however long that makes it.
        let overlap = overlap.max(self.overlap);
        (times as usize, overlap, length - overlap * (count - 1.0))
    }
}

/// A sign in the first font that there is.
struct Sign<'a> {
    face: &'a Face,
    id: FaceId,
    letter: char,
    glyph: GlyphId,
    /// The size of a font unit.
    scale: f32,
    /// How much larger the letters are than the page asks for.
    adjust: f32,
}

impl Sign<'_> {
    fn shaped(&self, [width, above, below]: [f32; 3], glyphs: Vec<Glyph>) -> Arc<ShapedText> {
        let runs = vec![GlyphRun {
            face: self.id,
            held: Held::new(&self.face.drawn),
            scale: self.adjust,
            upright: false,
            reversed: false,
            hidden: false,
            glyphs,
        }];
        let text = (*self.letter.encode_utf8(&mut [0; 4])).into();
        Arc::new(ShapedText { text, width, tall: above.max(below), runs, ..ShapedText::default() })
    }

    fn whole(&self, glyph: GlyphId) -> Stretched {
        let [width, above, below] = self.face.size(glyph).map(|size| size * self.scale);
        let shaped =
            self.shaped([width, above, below], vec![Glyph { id: glyph.to_u32(), start: 0, x: 0.0, y: 0.0 }]);
        let lean = self.face.lean(glyph) * self.scale;
        Stretched { shaped, ink: Ink { above, below, lean } }
    }

    fn assembled(&self, assembly: &Assembly, growth: Growth, target: f32) -> Stretched {
        let (times, overlap, length) = assembly.fit(target);
        let (mut glyphs, mut at) = (Vec::new(), 0.0);
        let mut most = [0.0f32, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for part in &assembly.parts {
            let size = self.face.size(part.glyph);
            most = [0, 1, 2].map(|side| most[side].max(size[side]));
            for _ in 0..if part.repeats { times } else { 1 } {
                let [x, y] = match growth {
                    Growth::Across => [at, 0.0],
                    // Its lower end is where the last one stopped.
                    Growth::Down => [0.0, -at - size[2]],
                };
                glyphs.push(Glyph {
                    id: part.glyph.to_u32(),
                    start: 0,
                    x: x * self.scale,
                    y: y * self.scale,
                });
                at += part.length - overlap;
            }
        }
        let [width, above, below] = match growth {
            Growth::Across => [length, most[1], most[2]],
            Growth::Down => [most[0], length, 0.0],
        };
        let size @ [_, above, below] = [width, above, below].map(|side| side * self.scale);
        Stretched {
            shaped: self.shaped(size, glyphs),
            ink: Ink { above, below, lean: assembly.lean * self.scale },
        }
    }
}

impl Fonts {
    fn with_first<T>(&self, request: &FontRequest, run: impl FnOnce(&Face, FaceId) -> T) -> Option<T> {
        let mut cache = self.cache.borrow_mut();
        let selection = cache.selection(self.database, request);
        let id = cache.primary(selection)?;
        Some(run(cache.get(id)?, id))
    }

    fn with_sign<T>(
        &self,
        request: &FontRequest,
        (c, rtl): (char, bool),
        run: impl FnOnce(&Sign) -> Option<T>,
    ) -> Option<T> {
        // The glyph can be another one where text runs from right to left.
        let shaped = self.shape_in(request, c.encode_utf8(&mut [0; 4]), Some(rtl));
        let [GlyphRun { face, glyphs, .. }] = &shaped.runs[..] else { return None };
        let [glyph] = &glyphs[..] else { return None };
        self.with_first(request, |own, id| {
            let adjust = own.scale_for(request);
            let scale = request.size * adjust / f32::from(own.font.units_per_em());
            let is_known = *face == id && glyph.id != 0;
            is_known
                .then(|| run(&Sign { face: own, id, letter: c, glyph: glyph.id.into(), scale, adjust }))?
        })?
    }

    pub(crate) fn constant(&self, request: &FontRequest, constant: MathConstant) -> f32 {
        use MathConstant as C;
        let own = self.with_first(request, |face, _| {
            let scale = request.size * face.scale_for(request) / f32::from(face.font.units_per_em());
            let percent = matches!(
                constant,
                C::ScriptPercentScaleDown
                    | C::ScriptScriptPercentScaleDown
                    | C::RadicalDegreeBottomRaisePercent
            );
            let known = face.math().and_then(|math| {
                let is_swapped = constant == C::DisplayOperatorMinHeight && math.has_swapped_min_heights();
                let constant = if is_swapped { C::DelimitedSubFormulaMinHeight } else { constant };
                Some(math.math_constants().ok()?.constant(constant) as f32)
            });
            if percent {
                return known.filter(|known| *known > 0.0).map(|known| known / 100.0);
            }
            known.map(|known| known * scale).or_else(|| {
                let os2 = face.font.tables().os2().ok()?;
                match constant {
                    C::SubscriptShiftDown => Some(f32::from(os2.y_subscript_y_offset()) * scale),
                    C::SuperscriptShiftUp => Some(f32::from(os2.y_superscript_y_offset()) * scale),
                    _ => None,
                }
            })
        });
        own.flatten().unwrap_or_else(|| {
            let metrics = self.metrics(request);
            let (height, rule) = (metrics.x_height, metrics.underline[1]);
            match constant {
                C::ScriptPercentScaleDown => 0.71,
                C::ScriptScriptPercentScaleDown => 0.5041,
                C::RadicalDegreeBottomRaisePercent => 0.6,
                C::AxisHeight => height / 2.0,
                C::AccentBaseHeight => height,
                C::SubscriptTopMax | C::SuperscriptBottomMaxWithSubscript => 0.8 * height,
                C::SuperscriptBottomMin => 0.25 * height,
                C::SubSuperscriptGapMin => 4.0 * rule,
                C::SpaceAfterScript => request.size / 24.0,
                C::StackDisplayStyleGapMin => 7.0 * rule,
                C::StackGapMin
                | C::FractionNumDisplayStyleGapMin
                | C::FractionDenomDisplayStyleGapMin
                | C::OverbarVerticalGap
                | C::UnderbarVerticalGap => 3.0 * rule,
                C::FractionNumeratorGapMin
                | C::FractionRuleThickness
                | C::FractionDenominatorGapMin
                | C::OverbarExtraAscender
                | C::UnderbarExtraDescender
                | C::RadicalRuleThickness
                | C::RadicalExtraAscender => rule,
                C::RadicalVerticalGap => 1.25 * rule,
                C::RadicalDisplayStyleVerticalGap => rule + 0.25 * height,
                C::RadicalKernBeforeDegree => request.size * 5.0 / 18.0,
                C::RadicalKernAfterDegree => request.size * -10.0 / 18.0,
                _ => 0.0,
            }
        })
    }

    pub(crate) fn ink_of(&self, request: &FontRequest, shaped: &ShapedText) -> Ink {
        let cache: &Cache = &self.cache.borrow();
        let (mut ink, mut found) = (Ink::default(), None::<[f32; 2]>);
        let mut only = None;
        let mut count = 0;
        for run in &shaped.runs {
            let Some(face) = cache.get(run.face) else { continue };
            let scale = request.size * run.scale / f32::from(face.font.units_per_em());
            let metrics = face.font.glyph_metrics();
            for glyph in &run.glyphs {
                count += 1;
                only = Some((face, GlyphId::new(glyph.id), scale));
                let Some(bounds) = metrics.extents(GlyphId::new(glyph.id)) else { continue };
                if bounds.width == 0.0 && bounds.height == 0.0 {
                    continue;
                }
                let above = bounds.y_bearing * scale - glyph.y;
                let own = [above, bounds.height * scale - above];
                let most = found.unwrap_or(own);
                found = Some([most[0].max(own[0]), most[1].max(own[1])]);
            }
        }
        [ink.above, ink.below] = found.unwrap_or_default();
        if let Some((face, glyph, scale)) = only.filter(|_| count == 1) {
            ink.lean = face.lean(glyph) * scale;
        }
        ink
    }

    /// <https://w3c.github.io/mathml-core/#algorithms-for-glyph-stretching>
    pub(crate) fn grow(
        &self,
        request: &FontRequest,
        sign: (char, bool),
        growth: Growth,
        size: f32,
    ) -> Option<Stretched> {
        self.with_sign(request, sign, |found| {
            let (larger, assembly) = found.face.growth(sign.0, found.glyph, growth)?;
            let target = size / found.scale;
            if found.face.length(found.glyph, growth) >= target {
                return Some(found.whole(found.glyph));
            }
            if let Some((glyph, _)) = larger.iter().find(|(_, length)| *length >= target) {
                return Some(found.whole(*glyph));
            }
            Some(match (assembly, larger.last()) {
                (Some(assembly), _) => found.assembled(&assembly, growth, target),
                (None, Some((glyph, _))) => found.whole(*glyph),
                (None, None) => found.whole(found.glyph),
            })
        })
    }

    pub(crate) fn widest(&self, request: &FontRequest, sign: (char, bool)) -> Option<f32> {
        self.with_sign(request, sign, |found| {
            let (larger, assembly) = found.face.growth(sign.0, found.glyph, Growth::Down)?;
            let parts = assembly.iter().flat_map(|assembly| &assembly.parts).map(|part| part.glyph);
            let all = larger.iter().map(|(glyph, _)| *glyph).chain(parts).chain([found.glyph]);
            Some(all.map(|glyph| found.face.size(glyph)[0]).fold(0.0, f32::max) * found.scale)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(length: f32, connector: f32, repeats: bool) -> Part {
        Part { glyph: GlyphId::new(1), start: connector, end: connector, length, repeats }
    }

    #[test]
    fn repeats_parts_until_they_fit() {
        let parts = vec![part(100.0, 20.0, false), part(50.0, 20.0, true), part(100.0, 20.0, false)];
        let assembly = Assembly { parts, overlap: 10.0, lean: 0.0 };
        assert!(assembly.is_valid());
        // Two of them are 280 to 300 long, less three times the overlap.
        assert_eq!(assembly.fit(255.0), (2, 15.0, 255.0));
        assert_eq!(assembly.fit(100.0), (0, 20.0, 180.0));
        let stiff = Assembly { parts: vec![part(10.0, 0.0, true)], overlap: 10.0, lean: 0.0 };
        assert!(!stiff.is_valid());
    }
}
