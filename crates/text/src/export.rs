//! What it takes to put fonts into other files.

use crate::database::SharedData;
use crate::glyphs::Drawn;
use crate::runs::is_mark;
use crate::{Glyph, GlyphRun};
use skrifa::{FontRef, MetadataProvider};
use std::ops::Range;

/// A font, and how it is used.
pub struct FontFile {
    pub data: SharedData,
    pub index: u32,
    /// The axes that are not where they usually are.
    pub variations: Vec<([u8; 4], f32)>,
    /// Changes to the letters that the font cannot do itself, see
    /// [`Glyphs::BOLD`](crate::Glyphs::BOLD).
    pub is_bold: bool,
    /// How far letters lean to the right, for each unit up.
    pub slant: f32,
}

impl FontFile {
    pub(crate) fn of(face: &Drawn) -> Option<Self> {
        let (data, index) = face.data.file();
        Some(Self {
            variations: face.variations.clone(),
            is_bold: face.is_bold,
            slant: face.slant,
            data,
            index,
        })
    }

    /// Which letters each glyph of a run is for. `starts` are the places in the
    /// text where those of any glyph start, in order, and its end.
    pub fn letters(&self, run: &GlyphRun, text: &str, starts: &[usize]) -> Vec<Range<usize>> {
        let font = FontRef::from_index((*self.data).as_ref(), self.index).ok();
        let glyph = |c: char| Some(font.as_ref()?.charmap().map(c)?.to_u32());
        let mut found = Vec::with_capacity(run.glyphs.len());
        for cluster in run.glyphs.chunk_by(|a, b| a.start == b.start) {
            let start = cluster[0].start as usize;
            let after = starts.partition_point(|other| *other <= start);
            let whole = start..starts.get(after).copied().unwrap_or(start);
            let first = found.len();
            found.extend(marked(cluster, run.reversed, text, &whole, glyph));
            found.resize(first + cluster.len(), whole);
        }
        found
    }
}

/// Tells the marks of a letter from the letter itself, as not all programs that
/// read files know of glyphs that are only together for some letters. Empty if
/// it is not that simple.
fn marked(
    cluster: &[Glyph],
    reversed: bool,
    text: &str,
    whole: &Range<usize>,
    glyph: impl Fn(char) -> Option<u32>,
) -> Vec<Range<usize>> {
    let Some(letters) = text.get(whole.clone()) else { return Vec::new() };
    let Some(at) = letters.find(is_mark).filter(|at| *at > 0) else { return Vec::new() };
    let (base, marks) = letters.split_at(at);
    let mut ids: Vec<u32> = cluster.iter().map(|glyph| glyph.id).collect();
    if reversed {
        ids.reverse();
    }
    let [own, rest @ ..] = &ids[..] else { return Vec::new() };
    let is_other = |c| glyph(c).is_some_and(|id| id == *own);
    let is_base = |c| glyph(c).is_some_and(|id| rest.contains(&id));
    let count = marks.chars().count();
    if rest.is_empty()
        || rest.len() > count
        || !marks.chars().all(is_mark)
        || marks.chars().any(is_other)
        || base.chars().any(is_base)
    {
        return Vec::new();
    }
    let start = whole.start + at;
    let mut found = Vec::with_capacity(cluster.len());
    found.push(whole.start..start);
    // They can be in another order than in the text, or be one glyph.
    let is_in_order = rest.len() == count
        && marks.chars().zip(rest).enumerate().all(|(index, (c, id))| {
            glyph(c) == Some(*id)
                || !marks.chars().enumerate().any(|(n, c)| n != index && glyph(c) == Some(*id))
        });
    match is_in_order {
        true => found.extend(marks.char_indices().map(|(at, c)| start + at..start + at + c.len_utf8())),
        false => found.extend(rest.iter().map(|_| start..whole.end)),
    }
    if reversed {
        found.reverse();
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Letters are glyphs with the same numbers.
    fn split(ids: &[u32], reversed: bool, text: &str) -> Vec<String> {
        let glyph = |id: &u32| Glyph { id: *id, start: 0, x: 0.0, y: 0.0 };
        let cluster: Vec<Glyph> = ids.iter().map(glyph).collect();
        let found = marked(&cluster, reversed, text, &(0..text.len()), |c| Some(c.into()));
        found.into_iter().map(|range| text[range].to_owned()).collect()
    }

    #[test]
    fn marks_have_glyphs_of_their_own() {
        assert_eq!(split(&[0x301, 'e'.into()], true, "e\u{301}"), ["\u{301}", "e"]);
        assert_eq!(split(&['e'.into(), 0x301], false, "e\u{301}"), ["e", "\u{301}"]);
        // Two letters in one glyph.
        assert_eq!(split(&[0x64b, 7], true, "\u{644}\u{627}\u{64b}"), ["\u{64b}", "\u{644}\u{627}"]);
        // Two marks in one, and two that changed places.
        let both = "\u{651}\u{64e}";
        assert_eq!(split(&[7, 0x644], true, "\u{644}\u{651}\u{64e}"), [both, "\u{644}"]);
        assert_eq!(split(&[0x651, 0x64e, 0x644], true, "\u{644}\u{651}\u{64e}"), [both, both, "\u{644}"]);
    }

    #[test]
    fn some_glyphs_only_belong_to_all_letters() {
        // The vowel is before its letter.
        assert!(split(&[0x93f, 0x915], false, "\u{915}\u{93f}").is_empty());
        // The letter is in two parts.
        assert!(split(&[0x64b, 7, 8], true, "\u{628}\u{64b}").is_empty());
        assert!(split(&[7], false, "fi").is_empty());
    }
}
