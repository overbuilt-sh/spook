//! What it takes to put text into other files, as letters that can be found.

use crate::database::SharedData;
use crate::glyphs::Drawn;
use skrifa::raw::TableProvider;
use skrifa::raw::tables::gsub::{LigatureSubst, SingleSubst, SubstitutionSubtables};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashMap;

/// How often shapes of letters are looked for that come from other shapes.
const ROUNDS: usize = 2;

/// A font, and how it is used.
pub struct FontFile {
    pub data: SharedData,
    pub index: u32,
    /// The axes that are not where they usually are.
    pub variations: Vec<([u8; 4], f32)>,
    /// Changes to the letters that the font cannot do itself, see
    /// [`Glyphs::BOLD`](crate::Glyphs::BOLD).
    pub is_bold: bool,
    pub is_slanted: bool,
    /// What glyphs stand for, as far as that is known.
    pub letters: HashMap<u32, String>,
}

impl FontFile {
    pub(crate) fn of(face: &Drawn) -> Option<Self> {
        let (data, index) = face.data.file();
        let font = FontRef::from_index((*data).as_ref(), index).ok()?;
        let letters = letters(&font);
        Some(Self {
            variations: face.variations.clone(),
            is_bold: face.is_bold,
            is_slanted: face.is_slanted,
            letters,
            data,
            index,
        })
    }
}

/// Whether a letter is only there because older standards had it as well, such
/// as parts of Chinese letters, ligatures and shapes of Arabic ones.
fn is_doubled(code: u32) -> bool {
    matches!(code, 0xA0 | 0xAD | 0x2E80..=0x2FDF | 0xF900..=0xFAFF | 0xFB00..=0xFEFF)
}

/// Goes back from glyphs to letters. Of several letters that look the same, the
/// first one is the most usual.
///
/// Known gap: only fonts with a `GSUB` table say which other shapes letters have,
/// so the Arabic fonts of macOS do not.
fn letters(font: &FontRef) -> HashMap<u32, String> {
    let mut letters: HashMap<u32, ((bool, u32), String)> = HashMap::new();
    for (code, glyph) in font.charmap().mappings() {
        let Some(letter) = char::from_u32(code).filter(|c| !c.is_control()) else { continue };
        let order = (is_doubled(code), code);
        let known = letters.entry(glyph.to_u32()).or_insert_with(|| (order, letter.into()));
        if order < known.0 {
            *known = (order, letter.into());
        }
    }
    let mut letters: HashMap<u32, String> =
        letters.into_iter().map(|(glyph, (_, letter))| (glyph, letter)).collect();
    for _ in 0..ROUNDS {
        let found = substituted(font, &letters).unwrap_or_default();
        for (glyph, text) in found {
            letters.entry(glyph).or_insert(text);
        }
    }
    letters
}

/// The glyphs that a font puts in place of others, and what those stand for.
fn substituted(font: &FontRef, known: &HashMap<u32, String>) -> Option<Vec<(u32, String)>> {
    let mut found = Vec::new();
    let mut add = |glyph: u32, from: &[GlyphId]| {
        let text: Option<String> =
            from.iter().map(|id| known.get(&id.to_u32()).map(String::as_str)).collect();
        found.extend(text.map(|text| (glyph, text)));
    };
    for lookup in font.gsub().ok()?.lookup_list().ok()?.lookups().iter().flatten() {
        match lookup.subtables() {
            Ok(SubstitutionSubtables::Single(tables)) => {
                for table in tables.iter().flatten() {
                    match table {
                        SingleSubst::Format1(table) => {
                            let Ok(coverage) = table.coverage() else { continue };
                            let by = i32::from(table.delta_glyph_id());
                            for from in coverage.iter() {
                                let to = (from.to_u32() as i32 + by) as u16;
                                add(u32::from(to), &[from]);
                            }
                        }
                        SingleSubst::Format2(table) => {
                            let Ok(coverage) = table.coverage() else { continue };
                            for (from, to) in coverage.iter().zip(table.substitute_glyph_ids()) {
                                add(u32::from(to.get().to_u16()), &[from]);
                            }
                        }
                        // Those for fonts with very many glyphs are rare.
                        _ => {}
                    }
                }
            }
            Ok(SubstitutionSubtables::Ligature(tables)) => {
                for table in tables.iter().flatten() {
                    let LigatureSubst::Format1(table) = table else { continue };
                    let Ok(coverage) = table.coverage() else { continue };
                    for (first, set) in coverage.iter().zip(table.ligature_sets().iter().flatten()) {
                        for ligature in set.ligatures().iter().flatten() {
                            let rest = ligature.component_glyph_ids().iter().map(|id| id.get().into());
                            let parts: Vec<GlyphId> = std::iter::once(first).chain(rest).collect();
                            add(u32::from(ligature.ligature_glyph().to_u16()), &parts);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(found)
}
