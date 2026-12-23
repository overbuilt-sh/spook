use crate::database::FontDatabase;
use crate::{FaceId, FontMetrics, FontRequest, Glyph, GlyphRun, OutlineCommand, ShapedText, TextShaper};
use harfrust::{Buffer, Feature, ShapeOptions, ShaperFont, Tag, shape};
use skrifa::{DrawMemory, Font, GlyphId, PathSink, ScalerFont};
use spook_css::{FontFamily, FontStyle};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Words kept before the cache starts over.
const MAX_CACHED_WORDS: usize = 50_000;

type FaceKey = (usize, u16);
type WordKey = (usize, [u32; 3]);
type Recent = (Rc<[FontFamily]>, u16, FontStyle, usize);

/// The system's fonts, with caches for one thread.
pub struct Fonts {
    database: &'static FontDatabase,
    cache: RefCell<Cache>,
}

#[derive(Default)]
struct Cache {
    faces: Vec<Face>,
    face_ids: HashMap<FaceKey, Option<FaceId>>,
    lists: HashMap<(Rc<[FontFamily]>, u16, FontStyle), usize>,
    /// The last few selections, which nearly every request repeats.
    recent: [Option<Recent>; 4],
    next_recent: usize,
    selections: Vec<Selection>,
    /// Shaped words by selection, size and spacing.
    words: HashMap<WordKey, HashMap<Box<str>, Rc<ShapedText>>>,
    word_count: usize,
}

struct Face {
    font: Font,
    scaler: ScalerFont,
}

/// The faces one kind of request resolves to.
struct Selection {
    weight: u16,
    style: FontStyle,
    faces: Vec<FaceId>,
    fallbacks: HashMap<char, Option<FaceId>>,
}

impl Default for Fonts {
    fn default() -> Self {
        Self::new()
    }
}

impl Fonts {
    pub fn new() -> Self {
        Self { database: FontDatabase::global(), cache: RefCell::default() }
    }

    /// The outline of a glyph, or `None` if it has nothing to draw.
    pub fn outline(&self, face: FaceId, glyph: u32) -> Option<Vec<OutlineCommand>> {
        let cache = self.cache.borrow();
        let face = cache.faces.get(face.0 as usize)?;
        let mut sink = Sink { scale: 1.0 / f32::from(face.font.units_per_em()), commands: Vec::new() };
        face.scaler.outline(GlyphId::new(glyph))?.draw(DrawMemory::Scratch, &mut sink).ok()?;
        (!sink.commands.is_empty()).then_some(sink.commands)
    }
}

impl Cache {
    fn face(&mut self, database: &FontDatabase, key: FaceKey) -> Option<FaceId> {
        if let Some(id) = self.face_ids.get(&key) {
            return *id;
        }
        let id = database.font(key.0, key.1).map(|font| {
            let scaler = ScalerFont::unhinted(font.clone(), None);
            self.faces.push(Face { font, scaler });
            FaceId(self.faces.len() as u32 - 1)
        });
        self.face_ids.insert(key, id);
        id
    }

    fn selection(&mut self, database: &FontDatabase, request: &FontRequest) -> usize {
        let same = |(families, weight, style, _): &&Recent| {
            Rc::ptr_eq(families, &request.families) && *weight == request.weight && *style == request.style
        };
        if let Some((.., index)) = self.recent.iter().flatten().find(same) {
            return *index;
        }
        let index = self.find_selection(database, request);
        self.recent[self.next_recent] =
            Some((request.families.clone(), request.weight, request.style, index));
        self.next_recent = (self.next_recent + 1) % self.recent.len();
        index
    }

    fn find_selection(&mut self, database: &FontDatabase, request: &FontRequest) -> usize {
        let key = (request.families.clone(), request.weight, request.style);
        if let Some(index) = self.lists.get(&key) {
            return *index;
        }
        let faces = database
            .select(&request.families, request.weight, request.style)
            .into_iter()
            .filter_map(|face| self.face(database, (face, request.weight)))
            .collect();
        self.selections.push(Selection {
            weight: request.weight,
            style: request.style,
            faces,
            fallbacks: HashMap::new(),
        });
        self.lists.insert(key, self.selections.len() - 1);
        self.selections.len() - 1
    }

    fn covers(&self, face: FaceId, c: char) -> bool {
        self.faces[face.0 as usize].font.charmap().map_unicode(c).is_some()
    }

    /// The first face with a glyph for `c`.
    fn face_for(&mut self, database: &FontDatabase, selection: usize, c: char) -> Option<FaceId> {
        let chosen = &self.selections[selection];
        if let Some(face) = chosen.faces.iter().find(|f| self.covers(**f, c)) {
            return Some(*face);
        }
        if let Some(face) = chosen.fallbacks.get(&c) {
            return *face;
        }
        let (weight, style) = (chosen.weight, chosen.style);
        let found = database
            .fallbacks(weight, style)
            .find_map(|face| self.face(database, (face, weight)).filter(|id| self.covers(*id, c)));
        self.selections[selection].fallbacks.insert(c, found);
        found
    }

    fn shape(
        &mut self,
        database: &FontDatabase,
        selection: usize,
        request: &FontRequest,
        text: &str,
    ) -> ShapedText {
        let Some(primary) = self.selections[selection].faces.first().copied() else {
            return ShapedText::default();
        };
        // Split where the face changes. Marks and joiners stay with their base.
        let mut runs: Vec<(FaceId, usize)> = Vec::new();
        for (at, c) in text.char_indices() {
            let joins = c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}');
            let face = match runs.last() {
                Some((face, _)) if joins || (is_mark(c) && self.covers(*face, c)) => *face,
                _ => self.face_for(database, selection, c).unwrap_or(primary),
            };
            if runs.last().is_none_or(|(last, _)| *last != face) {
                runs.push((face, at));
            }
        }
        // Letters that are spaced out do not join.
        let ligatures = [b"liga", b"clig", b"dlig", b"hlig", b"calt"];
        let off = ligatures.map(|tag| Feature::new(Tag::new(tag), 0, ..));
        let features = if request.letter_spacing == 0.0 { &[][..] } else { &off[..] };
        let is_spaced = request.letter_spacing != 0.0 || request.word_spacing != 0.0;
        let mut shaped = ShapedText::default();
        for (index, (face, start)) in runs.iter().enumerate() {
            let end = runs.get(index + 1).map_or(text.len(), |r| r.1);
            let font = &self.faces[face.0 as usize].font;
            let mut buffer = Buffer::new();
            buffer.push_str(&text[*start..end]);
            buffer.guess_segment_properties();
            if shape(&ShaperFont::new(font), &mut buffer, ShapeOptions::new().features(features)).is_err() {
                continue;
            }
            let scale = request.size / f32::from(font.units_per_em());
            let mut glyphs = Vec::with_capacity(buffer.len());
            let infos = buffer.glyph_infos();
            for (index, (info, position)) in infos.iter().zip(buffer.glyph_positions()).enumerate() {
                glyphs.push(Glyph {
                    id: info.glyph_id,
                    x: shaped.width + position.x_offset as f32 * scale,
                    y: -position.y_offset as f32 * scale,
                });
                shaped.width += position.x_advance as f32 * scale;
                let ends = infos.get(index + 1).is_none_or(|next| next.cluster != info.cluster);
                if is_spaced && ends {
                    let c =
                        text[*start..end].get(info.cluster as usize..).and_then(|rest| rest.chars().next());
                    shaped.width += c.map_or(0.0, |c| spacing(request, c));
                }
            }
            shaped.runs.push(GlyphRun { face: *face, glyphs });
        }
        shaped
    }
}

/// The space that goes after a character on top of its own width.
fn spacing(request: &FontRequest, c: char) -> f32 {
    let unseen = matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}');
    // Scripts whose letters join stay joined.
    let joined = matches!(c, '\u{600}'..='\u{77f}' | '\u{7c0}'..='\u{7ff}' | '\u{840}'..='\u{8ff}'
        | '\u{1800}'..='\u{18af}' | '\u{a840}'..='\u{a87f}' | '\u{fb50}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}');
    let letter = if unseen || joined { 0.0 } else { request.letter_spacing };
    let separates = matches!(c, ' ' | '\u{a0}' | '\u{1361}' | '\u{10100}' | '\u{10101}' | '\u{1039f}');
    letter + if separates { request.word_spacing } else { 0.0 }
}

fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}' | '\u{591}'..='\u{5bd}'
        | '\u{610}'..='\u{61a}' | '\u{64b}'..='\u{65f}' | '\u{1ab0}'..='\u{1aff}'
        | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

impl TextShaper for Fonts {
    fn metrics(&self, request: &FontRequest) -> FontMetrics {
        let mut cache = self.cache.borrow_mut();
        let selection = cache.selection(self.database, request);
        let Some(face) = cache.selections[selection].faces.first() else {
            let size = request.size;
            return FontMetrics {
                ascent: size * 0.8,
                descent: size * 0.2,
                line_gap: 0.0,
                x_height: size / 2.0,
                cap_height: size * 0.8,
                underline: [size * 0.1, size / 16.0],
            };
        };
        let font = &cache.faces[face.0 as usize].font;
        let metrics = font.metrics();
        let line = metrics.h_line().unwrap_or_default();
        let scale = request.size / f32::from(font.units_per_em());
        FontMetrics {
            ascent: line.ascender.to_f32() * scale,
            descent: -line.descender.to_f32() * scale,
            line_gap: line.line_gap.to_f32().max(0.0) * scale,
            x_height: metrics.x_height.map_or(0.5 * request.size, |x| x.to_f32() * scale),
            cap_height: metrics.cap_height.unwrap_or(line.ascender).to_f32() * scale,
            underline: font
                .style_metrics()
                .underline
                .map_or([0.1 * request.size, request.size / 16.0], |line| {
                    [-line.position.to_f32() * scale, line.thickness.to_f32() * scale]
                }),
        }
    }

    fn shape(&self, request: &FontRequest, text: &str) -> Rc<ShapedText> {
        let mut cache = self.cache.borrow_mut();
        let selection = cache.selection(self.database, request);
        let key = (selection, [request.size, request.letter_spacing, request.word_spacing].map(f32::to_bits));
        if let Some(shaped) = cache.words.get(&key).and_then(|words| words.get(text)) {
            return shaped.clone();
        }
        let shaped = Rc::new(cache.shape(self.database, selection, request, text));
        if cache.word_count >= MAX_CACHED_WORDS {
            cache.words.clear();
            cache.word_count = 0;
        }
        cache.words.entry(key).or_default().insert(text.into(), shaped.clone());
        cache.word_count += 1;
        shaped
    }
}

/// Converts font units with y up to ems with y down.
struct Sink {
    scale: f32,
    commands: Vec<OutlineCommand>,
}

impl Sink {
    fn point(&self, x: f32, y: f32) -> [f32; 2] {
        [x * self.scale, -y * self.scale]
    }
}

impl PathSink for Sink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.commands.push(OutlineCommand::Move(self.point(x, y)));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.commands.push(OutlineCommand::Line(self.point(x, y)));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.commands.push(OutlineCommand::Quad(self.point(cx, cy), self.point(x, y)));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let command = OutlineCommand::Cubic(self.point(cx0, cy0), self.point(cx1, cy1), self.point(x, y));
        self.commands.push(command);
    }
    fn close(&mut self) {
        self.commands.push(OutlineCommand::Close);
    }
}
