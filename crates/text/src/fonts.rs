use crate::color;
use crate::database::{Change, FontDatabase, Look};
use crate::emoji;
use crate::fallback::Kind;
use crate::glyphs::{Drawn, Glyphs};
use crate::math::{Growth, Ink, MathConstant, Stretched};
use crate::runs::{FallbackKey, Run, is_mark};
use crate::web::{self, WebFace};
use crate::{
    Baselines, Cluster, Clustered, Contact, FaceId, FontData, FontMetrics, FontRequest, Glyph, GlyphRun,
    Held, OutlineCommand, ShapedText, TextShaper,
};
use harfrust::{
    Buffer, Direction, Feature, Script, ShapeOptions, ShapePlan, ShapePlanKey, ShaperFont, Tag, shape,
};
use icu_properties::CodePointMapData;
use icu_properties::props::VerticalOrientation;
use skrifa::raw::TableProvider;
use skrifa::raw::types::Matrix;
use skrifa::{DrawMemory, Font, GlyphId, PathSink, ScalerFont};
use spook_css::font::{
    BasePalette, Basis, FaceStyle, FeatureGroup, FontFace, FontFeatureValues, FontOptions, FontPalette,
    Palette, Setting, Smoothing, Synthesis, alternate_features,
};
use spook_css::writing::Orientation;
use spook_css::{FontFamily, FontStyle, Language};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// Words kept before the cache starts over.
const MAX_CACHED_WORDS: usize = 50_000;

/// The same for those with clusters.
const MAX_CLUSTERED: usize = 5_000;

/// How many bytes all of these may take together, as some are whole paragraphs.
const MAX_WORD_BYTES: usize = 32 << 20;

/// About what the tables need for a text besides what is in it.
const ENTRY_BYTES: usize = 64;

/// Ways to choose fonts that are remembered, before all of them are forgotten.
const MAX_SELECTIONS: usize = 2000;

/// Fonts that are set up, before those that no text has are forgotten. Each weight
/// and setting is one, and animations go through many.
const MAX_FACES: usize = 500;

/// The same by how many bytes their files have, as those with all Chinese letters
/// are huge.
pub(crate) const MAX_FILE_BYTES: usize = 64 << 20;

/// How many sizes there are to a pixel, of fonts with shapes for each.
const OPTICAL_STEPS: f32 = 4.0;
/// Ways to shape text that each font remembers, for its features, scripts and
/// languages.
const MAX_PLANS: usize = 16;

/// How large the capitals are that stand in for small ones.
const SMALL_CAPS: f32 = 0.7;

type Options = Option<Rc<FontOptions>>;
type WordKey = (usize, [u32; 3], Option<bool>, Option<Orientation>);
/// The parts of a text by where they end.
type PartsKey = (WordKey, Box<str>, Box<[usize]>);
type ListKey = (Rc<[FontFamily]>, Look, Options, Language);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    System(usize),
    /// The number of a [`WebFace`].
    Web(usize),
}

/// A font as it is drawn.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct FaceKey {
    source: Source,
    look: Look,
    variations: Vec<Setting<u32>>,
    /// Whether weight and style must come from the font itself.
    plain: [bool; 2],
    palette: Palette,
    /// The size that the shapes are for, if the font has some for each.
    optical: Option<u32>,
    same_at_sizes: bool,
}

#[cfg(test)]
impl FaceKey {
    /// Its number, if it is installed.
    pub fn system(&self) -> Option<usize> {
        match self.source {
            Source::System(index) => Some(index),
            Source::Web(_) => None,
        }
    }
}

/// The system's fonts and those of the current page, with caches for one
/// thread.
pub struct Fonts {
    pub(crate) database: &'static FontDatabase,
    pub(crate) cache: RefCell<Cache>,
}

/// Words that were shaped.
type Words = HashMap<Box<str>, Arc<ShapedText>>;

#[derive(Default)]
pub(crate) struct Cache {
    /// By slot, with whose that is now.
    faces: Vec<Option<(FaceId, Box<Face>)>>,
    /// How many of them were set up since those without use were forgotten, and
    /// how many had one then.
    new_faces: usize,
    used_faces: usize,
    /// How large the files of all that are set up are, those together, and how
    /// much of it was in use when the others were forgotten.
    files: HashMap<Source, usize>,
    pub(crate) file_bytes: usize,
    used_bytes: usize,
    pub(crate) face_ids: HashMap<FaceKey, Option<FaceId>>,
    /// Those with palettes by names that stand for others now. There can still be
    /// text in them.
    renamed: Vec<(Source, FaceId)>,
    /// Those that have the shapes for a size.
    sized: HashMap<(FaceId, u32), FaceId>,
    /// What drawing needs of the same.
    glyphs: Glyphs,
    lists: HashMap<ListKey, usize>,
    /// The last few selections, which nearly every request repeats.
    recent: [Option<(ListKey, usize)>; 4],
    next_recent: usize,
    /// No other one ever gets the number of one that is gone, as words are known
    /// by it.
    pub(crate) selections: HashMap<usize, Selection>,
    next_selection: usize,
    /// The installed fonts to try for scripts.
    pub(crate) fallbacks: HashMap<FallbackKey, Rc<[usize]>>,
    /// Kept for its memory.
    buffer: Buffer,
    /// The same by what is in them, so that text which still gets the same faces
    /// when others come or go keeps its words.
    known: HashMap<(Look, Options, Language, Kind, Vec<Known>), usize>,
    /// Shaped words by selection, size, spacing and direction, unless the list is
    /// free.
    words: Vec<(Option<WordKey>, Words)>,
    word_lists: HashMap<WordKey, usize>,
    /// Those that no kind of word has.
    free_lists: Vec<usize>,
    /// The last one used, which text nearly always stays with.
    recent_words: usize,
    word_count: usize,
    /// About how much memory these and the next two take.
    word_bytes: usize,
    /// The same for texts of which more has to be known.
    clustered: HashMap<(WordKey, Box<str>), Rc<Clustered>>,
    /// Texts that were shaped as a whole and then cut.
    parts: HashMap<PartsKey, Rc<[Arc<ShapedText>]>>,

    /// Those of the current page, and how many of them have loaded.
    web: Vec<Rc<WebFace>>,
    web_done: usize,
    palettes: Vec<Rc<FontPalette>>,
    /// What names of features stand for.
    feature_values: Vec<Rc<FontFeatureValues>>,
    next_web: usize,
}

pub(crate) struct Face {
    pub(crate) font: Font,
    pub(crate) drawn: Arc<Drawn>,
    has_small_caps: [bool; 2],
    rule: Option<Rc<FontFace>>,
    /// What pages call it, in lower case.
    families: Vec<String>,
    /// A bit for each ASCII character that it has or that does not show.
    pub(crate) plain: u128,
    /// The last one used comes last.
    plans: RefCell<Vec<ShapePlan>>,
    /// The sizes that it has shapes for, and what it was loaded with.
    sizes: Option<([f32; 2], Box<FaceKey>)>,
    change: Option<Change>,
}

impl Face {
    /// How much larger the letters are than the page asks for.
    pub(crate) fn scale_for(&self, request: &FontRequest) -> f32 {
        let given = self.adjusted(request);
        if self.change == Some(Change::Enlarged) {
            let given = given.unwrap_or(1.0);
            return given * emoji::scale(request.size * given);
        }
        given.unwrap_or_else(|| self.rule.as_ref().map_or(1.0, |rule| rule.size_adjust))
    }

    /// The same without what fonts do themselves, if the page wants something
    /// to be as large in all fonts.
    fn adjusted(&self, request: &FontRequest) -> Option<f32> {
        let (basis, size) = request.options.as_ref()?.adjust?;
        let own = self.aspect(basis);
        Some(if own > 0.0 { f32::from_bits(size) / own } else { 1.0 })
    }

    /// How large something is, in ems.
    fn aspect(&self, basis: Basis) -> f32 {
        let glyph = |c: char| self.font.charmap().map_unicode(c);
        let metrics = self.font.metrics();
        let line = || metrics.h_line().unwrap_or_default().ascender;
        let (units, otherwise) = match basis {
            Basis::ExHeight => (metrics.x_height.map(|x| x.to_f32()), 0.5),
            Basis::CapHeight => (Some(metrics.cap_height.unwrap_or_else(line).to_f32()), 1.0),
            Basis::ChWidth => (glyph('0').map(|zero| self.font.glyph_metrics().h_advance(zero)), 0.5),
            Basis::IcWidth => (glyph('水').map(|sign| self.font.glyph_metrics().h_advance(sign)), 1.0),
            Basis::IcHeight => {
                let height = |sign| self.font.tables().vmtx().ok()?.advance(sign);
                (glyph('水').and_then(height).map(f32::from), 1.0)
            }
        };
        units.map_or(otherwise, |units| units / f32::from(self.font.units_per_em()))
    }
}

impl Face {
    /// Turns the text in a buffer into glyphs.
    /// Fonts can have their letters closer together at some sizes.
    fn shape(
        &self,
        buffer: &mut Buffer,
        language: Option<harfrust::Language>,
        features: &[Feature],
        size: f32,
    ) -> bool {
        // Making a plan takes longer than using it for a word.
        let mut plans = self.plans.borrow_mut();
        let (script, direction) = (buffer.script(), buffer.direction());
        let key =
            ShapePlanKey::new(&self.font, script, direction).language(language.as_ref()).features(features);
        match plans.iter().rposition(|plan| key.matches(plan)) {
            Some(at) if at + 1 == plans.len() => {}
            Some(at) => plans[at..].rotate_left(1),
            None => {
                if plans.len() >= MAX_PLANS {
                    plans.remove(0);
                }
                plans.push(ShapePlan::new(&self.font, direction, script, language.as_ref(), features));
            }
        }
        buffer.set_language(language);
        let options = ShapeOptions::new().features(features).plan(plans.last()).point_size(Some(size));
        shape(&ShaperFont::new(&self.font), buffer, options).is_ok()
    }
}

/// A font to try.
pub(crate) enum Candidate {
    Ready(FaceId),
    /// One of the system that nothing needed yet.
    System(usize),
    Web(Rc<WebFace>, Option<FaceId>),
}

/// What tells one [`Candidate`] from another.
#[derive(PartialEq, Eq, Hash)]
enum Known {
    Ready(FaceId),
    System(usize),
    Web(usize, Option<FaceId>),
}

impl Candidate {
    fn known(&self) -> Known {
        match self {
            Self::Ready(face) => Known::Ready(*face),
            Self::System(index) => Known::System(*index),
            Self::Web(web, face) => Known::Web(web.id, *face),
        }
    }

    /// Whether the font came after this was made.
    fn is_outdated(&self) -> bool {
        matches!(self, Self::Web(web, None) if web.is_usable() && !web.is_late())
    }
}

/// The faces one kind of request resolves to.
pub(crate) struct Selection {
    pub look: Look,
    pub options: Options,
    pub language: Language,
    pub kind: Kind,
    pub faces: Vec<Candidate>,
    /// Those for characters that were looked up already.
    pub chosen: HashMap<char, Option<FaceId>>,
    /// The numbers of the web fonts that some of its words are hidden for.
    waits: Vec<usize>,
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
        self.cache.borrow_mut().glyphs.outline(face, glyph)
    }

    /// For drawing what these fonts shape.
    pub fn glyphs(&self) -> Glyphs {
        self.cache.borrow().glyphs.clone()
    }

    /// Finds an installed font by its full name.
    pub fn local(name: &str) -> Option<FontData> {
        FontDatabase::global().local(name)
    }

    /// Makes the font of a rule known. Pass it to [`Self::use_web_faces`]
    /// before text can use it.
    pub fn web_face(&self, rule: Rc<FontFace>) -> Rc<WebFace> {
        let mut cache = self.cache.borrow_mut();
        cache.next_web += 1;
        Rc::new(WebFace::new(rule, cache.next_web))
    }

    /// Sets the fonts of the page that is laid out next, in the order of their
    /// rules, and the palettes that it names.
    pub fn use_web_faces(&self, faces: &[Rc<WebFace>], palettes: &[Rc<FontPalette>]) {
        let mut cache = self.cache.borrow_mut();
        if palettes != cache.palettes {
            let is_named = |key: &FaceKey| matches!(key.palette, Palette::Named(_));
            let Cache { face_ids, renamed, .. } = &mut *cache;
            let old = face_ids.extract_if(|key, _| is_named(key));
            renamed.extend(old.filter_map(|(key, id)| Some((key.source, id?))));
            cache.sized.clear();
            cache.palettes = palettes.to_vec();
            cache.web_done = usize::MAX;
        }
        let done = progress(faces);
        let ids = |faces: &[Rc<WebFace>]| faces.iter().map(|face| face.id).collect::<Vec<_>>();
        if done != cache.web_done || faces.len() != cache.web.len() || ids(faces) != ids(&cache.web) {
            cache.web = faces.to_vec();
            cache.web_done = done;
            // What any name means could be different now.
            cache.lists.clear();
            cache.recent = Default::default();
            cache.forget_outdated();
        }
    }

    /// Sets what names of features stand for on the page that is laid out next, in
    /// the order of its rules.
    pub fn use_feature_values(&self, values: &[Rc<FontFeatureValues>]) {
        let mut cache = self.cache.borrow_mut();
        if values != cache.feature_values {
            cache.feature_values = values.to_vec();
            cache.forget_words();
        }
    }

    /// Lets text use these fonts instead of those of the page while `run` works.
    pub fn with_web_faces<T>(&self, faces: &[Rc<WebFace>], run: impl FnOnce() -> T) -> T {
        if faces.is_empty() {
            return run();
        }
        let (before, palettes) = {
            let cache = self.cache.borrow();
            (cache.web.clone(), cache.palettes.clone())
        };
        self.use_web_faces(faces, &palettes);
        let result = run();
        self.use_web_faces(&before, &palettes);
        result
    }

    /// Frees fonts that no page uses anymore.
    pub fn forget(&self, faces: &[Rc<WebFace>]) {
        let mut cache = self.cache.borrow_mut();
        let Cache { faces: all, face_ids, renamed, glyphs, sized, .. } = &mut *cache;
        sized.clear();
        let mut is_kept = |source: Source, id: Option<FaceId>| {
            let gone = faces.iter().any(|face| source == Source::Web(face.id));
            if let Some(id) = id.filter(|_| gone) {
                all[id.slot()] = None;
                glyphs.forget(id);
            }
            !gone
        };
        face_ids.retain(|key, id| is_kept(key.source, *id));
        renamed.retain(|(source, id)| is_kept(*source, Some(*id)));
        for face in faces {
            cache.file_bytes -= cache.files.remove(&Source::Web(face.id)).unwrap_or(0);
        }
        if !faces.is_empty() {
            cache.forget_selections(&faces.iter().map(|face| face.id).collect());
        }
    }
}

impl Cache {
    fn face(
        &mut self,
        key: FaceKey,
        load: impl FnOnce(&FaceKey, &[Rc<FontPalette>]) -> Option<Face>,
    ) -> Option<FaceId> {
        if let Some(id) = self.face_ids.get(&key) {
            return *id;
        }
        let id = load(&key, &self.palettes).map(|face| {
            let size = face.drawn.data.size();
            if self.files.insert(key.source, size).is_none() {
                self.file_bytes += size;
            }
            let id = self.glyphs.add(face.drawn.clone());
            if self.faces.len() <= id.slot() {
                self.faces.resize_with(id.slot() + 1, || None);
            }
            self.faces[id.slot()] = Some((id, face.into()));
            id
        });
        self.new_faces += 1;
        self.face_ids.insert(key, id);
        id
    }

    pub(crate) fn system_face(
        &mut self,
        database: &FontDatabase,
        index: usize,
        look: Look,
        options: &Options,
    ) -> Option<FaceId> {
        self.system_face_as(database, index, face_key(Source::System(index), look, options))
    }

    fn system_face_as(&mut self, database: &FontDatabase, index: usize, key: FaceKey) -> Option<FaceId> {
        self.face(key, |key, palettes| {
            let face = load(&database.data(index)?, key, database.looks(index), None, palettes)?;
            Some(Face { change: database.change(index), families: database.names(index), ..face })
        })
    }

    fn web_face(&mut self, web: &WebFace, look: Look, options: &Options) -> Option<FaceId> {
        self.web_face_as(web, face_key(Source::Web(web.id), look, options))
    }

    fn web_face_as(&mut self, web: &WebFace, key: FaceKey) -> Option<FaceId> {
        let data = web.data().filter(|_| !web.is_late())?;
        let rule = &web.rule;
        self.face(key, |key, palettes| {
            let is_slanted = matches!(rule.style, Some(FaceStyle::Italic | FaceStyle::Oblique(_)));
            load(&data, key, (own_weight(&data), is_slanted), Some(rule.clone()), palettes)
        })
    }

    /// The same font with the shapes that it has for a size in CSS pixels.
    pub(crate) fn sized(&mut self, database: &FontDatabase, id: FaceId, size: f32) -> FaceId {
        let Some(([low, high], key)) = self.get(id).and_then(|face| face.sizes.as_ref()) else { return id };
        // Smaller steps would only fill the memory while a size changes.
        let bits = ((size * OPTICAL_STEPS).round() / OPTICAL_STEPS).clamp(*low, *high).to_bits();
        if let Some(known) = self.sized.get(&(id, bits)) {
            return *known;
        }
        let key = FaceKey { optical: Some(bits), ..(**key).clone() };
        let found = match key.source {
            Source::System(index) => self.system_face_as(database, index, key),
            Source::Web(number) => {
                let web = self.web.iter().find(|web| web.id == number).cloned();
                web.and_then(|web| self.web_face_as(&web, key))
            }
        };
        let found = found.unwrap_or(id);
        self.sized.insert((id, bits), found);
        found
    }

    /// How many lists of words there are.
    #[cfg(test)]
    pub fn word_lists(&self) -> usize {
        self.words.len()
    }

    /// Where the words of this kind are.
    fn word_list(&mut self, key: WordKey) -> usize {
        if self.words.get(self.recent_words).is_some_and(|(own, _)| *own == Some(key)) {
            return self.recent_words;
        }
        let new = || self.free_lists.pop().unwrap_or(self.words.len());
        let list = *self.word_lists.entry(key).or_insert_with(new);
        if list == self.words.len() {
            self.words.push(Default::default());
        }
        self.words[list].0 = Some(key);
        self.recent_words = list;
        list
    }

    /// Starts over if there are too many fonts or ways to choose them, as when a
    /// page animates their weight.
    fn make_room(&mut self) {
        // If many are in use, the next time is only worth it after as many more.
        let has_many = self.new_faces > MAX_FACES.max(self.used_faces)
            || self.file_bytes > MAX_FILE_BYTES.max(2 * self.used_bytes);
        if has_many || self.selections.len() > MAX_SELECTIONS {
            self.selections.clear();
            self.known.clear();
            self.lists.clear();
            self.recent = Default::default();
            self.forget_words();
        }
        if has_many {
            self.forget_faces();
        }
    }

    /// Frees all fonts that nothing outside of this has text in.
    fn forget_faces(&mut self) {
        let mut used = HashSet::new();
        for slot in &mut self.faces {
            let Some((id, face)) = slot else { continue };
            // One is here, and one is for drawing. Nobody else can get at a font
            // without holding it.
            if Arc::strong_count(&face.drawn) > 2 {
                used.insert(*id);
            } else {
                self.glyphs.forget(*id);
                *slot = None;
            }
        }
        self.face_ids.retain(|_, id| id.is_some_and(|id| used.contains(&id)));
        self.renamed.retain(|(_, id)| used.contains(id));
        let sources = self.face_ids.keys().map(|key| key.source);
        let sources: HashSet<Source> =
            sources.chain(self.renamed.iter().map(|(source, _)| *source)).collect();
        self.files.retain(|source, _| sources.contains(source));
        self.file_bytes = self.files.values().sum();
        self.used_bytes = self.file_bytes;
        self.sized.clear();
        (self.new_faces, self.used_faces) = (0, used.len());
    }

    /// How many fonts are set up.
    #[cfg(test)]
    pub fn loaded(&self) -> usize {
        self.faces.iter().flatten().count()
    }

    /// Frees the words that were shaped without a font that is here now.
    fn forget_outdated(&mut self) {
        let mut outdated = HashSet::new();
        for (number, selection) in &mut self.selections {
            let Selection { faces, waits, .. } = selection;
            let is_over = |face: &Candidate| match face {
                Candidate::Web(web, _) => waits.contains(&web.id) && !web.is_hiding(),
                _ => false,
            };
            if faces.iter().any(|face| face.is_outdated() || is_over(face)) {
                waits.clear();
                outdated.insert(*number);
            }
        }
        self.forget_words_of(&outdated);
    }

    /// Frees the words that were shaped for these selections.
    fn forget_words_of(&mut self, selections: &HashSet<usize>) {
        let is_it = |key: &WordKey| selections.contains(&key.0);
        for (_, list) in self.word_lists.extract_if(|key, _| is_it(key)) {
            let words = std::mem::take(&mut self.words[list]).1;
            self.word_count -= words.len();
            self.word_bytes -= words.iter().map(|(text, word)| word_size(text, word)).sum::<usize>();
            self.free_lists.push(list);
        }
        let clustered = self.clustered.extract_if(|(key, _), _| is_it(key));
        self.word_bytes -= clustered.map(|((_, text), own)| clustered_size(&text, &own)).sum::<usize>();
        let parts = self.parts.extract_if(|(key, ..), _| is_it(key));
        self.word_bytes -= parts.map(|(key, own)| parts_size(&key, &own)).sum::<usize>();
    }

    /// Notes that there will be this much more, and starts over if that is too
    /// much.
    fn add_word_bytes(&mut self, bytes: usize) {
        if self.word_bytes + bytes > MAX_WORD_BYTES {
            self.forget_words();
        }
        self.word_bytes += bytes;
    }

    fn forget_clustered(&mut self) {
        let old = std::mem::take(&mut self.clustered);
        self.word_bytes -= old.iter().map(|((_, text), own)| clustered_size(text, own)).sum::<usize>();
    }

    fn forget_parts(&mut self) {
        let old = std::mem::take(&mut self.parts);
        self.word_bytes -= old.iter().map(|(key, own)| parts_size(key, own)).sum::<usize>();
    }

    /// How much all of them take, counted again.
    #[cfg(test)]
    fn counted_word_bytes(&self) -> usize {
        let words = self.words.iter().flat_map(|(_, words)| words).map(|(text, word)| word_size(text, word));
        let clustered = self.clustered.iter().map(|((_, text), own)| clustered_size(text, own));
        let parts = self.parts.iter().map(|(key, own)| parts_size(key, own));
        words.chain(clustered).chain(parts).sum()
    }

    /// Lets go of all that was chosen from web fonts that are gone, by their
    /// numbers. It would keep their files.
    fn forget_selections(&mut self, gone: &HashSet<usize>) {
        self.web.retain(|web| !gone.contains(&web.id));
        self.web_done = progress(&self.web);
        let is_gone = |face: &Candidate| matches!(face, Candidate::Web(web, _) if gone.contains(&web.id));
        let old = self.selections.extract_if(|_, selection| selection.faces.iter().any(is_gone));
        let old: HashSet<usize> = old.map(|(number, _)| number).collect();
        if old.is_empty() {
            return;
        }
        self.known.retain(|_, number| !old.contains(number));
        self.lists.retain(|_, number| !old.contains(number));
        self.recent = Default::default();
        self.forget_words_of(&old);
    }

    fn forget_words(&mut self) {
        self.words.clear();
        self.word_lists.clear();
        self.free_lists.clear();
        (self.word_count, self.word_bytes) = (0, 0);
        self.clustered.clear();
        self.parts.clear();
    }

    pub(crate) fn selection(&mut self, database: &FontDatabase, request: &FontRequest) -> usize {
        let same = |((families, look, options, language), _): &&(ListKey, usize)| {
            let same_options = match (options, &request.options) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            };
            Rc::ptr_eq(families, &request.families)
                && *look == look_of(request)
                && same_options
                && *language == request.language
        };
        if let Some((_, index)) = self.recent.iter().flatten().find(same) {
            return *index;
        }
        self.make_room();
        let key = (request.families.clone(), look_of(request), request.options.clone(), request.language);
        let index = self.find_selection(database, &key);
        self.recent[self.next_recent] = Some((key, index));
        self.next_recent = (self.next_recent + 1) % self.recent.len();
        index
    }

    fn find_selection(&mut self, database: &FontDatabase, key: &ListKey) -> usize {
        if let Some(index) = self.lists.get(key) {
            return *index;
        }
        let (families, look, options, language) = key;
        let (look, language) = (*look, *language);
        let generic = families.iter().find(|family| !matches!(family, FontFamily::Named(_)));
        let kind = if generic == Some(&FontFamily::Serif) { Kind::Serif } else { Kind::Sans };
        let mut faces = Vec::new();
        let mut system = Vec::new();
        let default = [FontFamily::Serif, FontFamily::SansSerif];
        for family in families.iter().chain(&default) {
            if let FontFamily::Named(name) = family
                && !self.web.is_empty()
            {
                let found: Vec<_> = web::select(&self.web, name, look).cloned().collect();
                if !found.is_empty() {
                    for web in found {
                        web.find_installed();
                        let face = self.web_face(&web, look, options);
                        faces.push(Candidate::Web(web, face));
                    }
                    continue;
                }
            }
            let companions = database.companions(family, look, language);
            for index in database.select(family, look).into_iter().chain(companions) {
                if system.contains(&index) {
                    continue;
                }
                system.push(index);
                // Metrics may come from the first one. The others only matter
                // for characters that it lacks.
                if faces.iter().any(|face| matches!(face, Candidate::Ready(_))) {
                    faces.push(Candidate::System(index));
                } else {
                    faces.extend(self.system_face(database, index, look, options).map(Candidate::Ready));
                }
            }
        }
        if system.is_empty()
            && let Some(index) = database.first()
        {
            faces.extend(self.system_face(database, index, look, options).map(Candidate::Ready));
        }
        let known = (look, options.clone(), language, kind, faces.iter().map(Candidate::known).collect());
        let index = match self.known.get(&known) {
            Some(index) => *index,
            None => {
                let index = self.next_selection;
                self.next_selection += 1;
                let options = options.clone();
                let new = Selection {
                    look,
                    options,
                    language,
                    kind,
                    faces,
                    chosen: HashMap::new(),
                    waits: Vec::new(),
                };
                self.selections.insert(index, new);
                self.known.insert(known, index);
                index
            }
        };
        self.lists.insert(key.clone(), index);
        index
    }

    pub(crate) fn get(&self, face: FaceId) -> Option<&Face> {
        let (own, found) = self.faces.get(face.slot())?.as_ref()?;
        (*own == face).then_some(&**found)
    }

    pub(crate) fn covers(&self, face: FaceId, c: char) -> bool {
        self.get(face).is_some_and(|face| face.font.charmap().map_unicode(c).is_some())
    }

    pub(crate) fn has_ink(&self, face: FaceId, c: char) -> bool {
        let Some(face) = self.get(face) else { return false };
        let Some(glyph) = face.font.charmap().map_unicode(c) else { return false };
        face.font.glyph_metrics().extents(glyph).is_some_and(|ink| ink.width != 0.0 && ink.height != 0.0)
    }

    /// The font that metrics come from:
    /// <https://drafts.csswg.org/css-fonts/#first-available-font>
    pub(crate) fn primary(&self, selection: usize) -> Option<FaceId> {
        self.selections[&selection].faces.iter().find_map(|candidate| match candidate {
            Candidate::Ready(face) => Some(*face),
            Candidate::System(_) => None,
            Candidate::Web(web, face) => {
                if !web.rule.is_for(' ') {
                    return None;
                }
                web.need();
                *face
            }
        })
    }

    /// Which parts of a text only stand in for a font that would come first and
    /// still has time to arrive, in their order. Families often have a font for
    /// each script, so letters next to each other can wait for others or none.
    fn hidden(
        &mut self,
        database: &FontDatabase,
        selection: usize,
        runs: &[Run],
        text: &str,
    ) -> Vec<Range<usize>> {
        let Some(Selection { faces, waits, .. }) = self.selections.get_mut(&selection) else {
            return Vec::new();
        };
        let is_hiding = |face: &Candidate| matches!(face, Candidate::Web(web, None) if web.is_hiding());
        if !faces.iter().any(is_hiding) {
            return Vec::new();
        }
        let mut is_hidden = |own: FaceId, letter: &str| {
            for face in &*faces {
                match face {
                    Candidate::Ready(face) | Candidate::Web(_, Some(face)) if *face == own => {
                        return false;
                    }
                    Candidate::System(index) if letter.chars().all(|c| database.covers(*index, c)) => {
                        return false;
                    }
                    Candidate::Web(web, None)
                        if web.is_hiding() && letter.chars().any(|c| web.rule.is_for(c)) =>
                    {
                        // Its time has to run, or this would never end.
                        web.need();
                        if !waits.contains(&web.id) {
                            waits.push(web.id);
                        }
                        return true;
                    }
                    _ => {}
                }
            }
            false
        };
        let mut hidden: Vec<Range<usize>> = Vec::new();
        for (index, run) in runs.iter().enumerate() {
            let end = runs.get(index + 1).map_or(text.len(), |next| next.start);
            let mut letters = text[run.start..end].grapheme_indices(true).peekable();
            // Spaces go with what is before them, or after them at the start.
            let mut start = run.start;
            let mut was_hidden = false;
            while let Some((at, letter)) = letters.next() {
                if !letter.trim().is_empty() {
                    was_hidden = is_hidden(run.face, letter);
                } else if letters.peek().is_some() && text[run.start..run.start + at].trim().is_empty() {
                    continue;
                }
                let end = run.start + at + letter.len();
                match hidden.last_mut().filter(|last| last.end == start) {
                    _ if !was_hidden => {}
                    Some(last) => last.end = end,
                    None => hidden.push(start..end),
                }
                start = end;
            }
        }
        hidden
    }

    fn shape(
        &mut self,
        database: &FontDatabase,
        selection: usize,
        request: &FontRequest,
        text: &str,
        rtl: Option<bool>,
        mut origins: Option<&mut Vec<Cluster>>,
    ) -> ShapedText {
        let Some(primary) = self.primary(selection) else { return ShapedText::default() };
        let mut substituted = None;
        let mut runs = self.runs(database, (selection, primary), request.vertical, text, &mut substituted);
        let hidden = self.hidden(database, selection, &runs, substituted.as_deref().unwrap_or(text));
        for run in &mut runs {
            run.face = self.sized(database, run.face, request.size);
        }
        let primary = self.sized(database, primary, request.size);
        let mut buffer = std::mem::take(&mut self.buffer);
        let options = request.options.as_deref();
        let is_thin = matches!(
            options.map(|options| options.smoothing),
            Some(Smoothing::None | Smoothing::Antialiased)
        );
        let mut shaped = ShapedText { text: text.into(), is_thin, ..ShapedText::default() };
        let text = substituted.as_deref().unwrap_or(text);
        for run in runs.iter().filter(|run| run.face != primary) {
            let Some(face) = self.get(run.face) else { continue };
            let metrics = placed_metrics(face, request);
            let [above, below] = &mut shaped.fallback;
            let half = metrics.line_gap / 2.0;
            let half = if metrics.ascent.fract() == 0.0 { half.floor() } else { half };
            *above = above.max(metrics.ascent + half);
            *below = below.max(metrics.descent + metrics.line_gap - half);
        }
        for step in 0..runs.len() {
            // Glyphs go from left to right, wherever the text starts.
            let index = if rtl == Some(true) { runs.len() - 1 - step } else { step };
            let Run { face: id, start: base, upright, .. } = runs[index];
            let text = &text[base..runs.get(index + 1).map_or(text.len(), |run| run.start)];
            let Some(face) = self.get(id) else { continue };
            let values = &self.feature_values;
            let first = shaped.runs.len();
            match options.and_then(|options| made_up_caps(face, options)) {
                None => {
                    let mut out =
                        Output { shaped: &mut shaped, origins: origins.as_deref_mut(), buffer: &mut buffer };
                    shape_run(face, id, request, (text, rtl, upright), 1.0, values, &mut out);
                    out.move_starts(first, |start| start + base);
                }
                Some(capitals) => {
                    let is_small = |c: char| is_mark(c) || c.is_lowercase() || (capitals && c.is_uppercase());
                    let mut rest = text;
                    while let Some(first) = rest.chars().next() {
                        let small = is_small(first);
                        let end = rest.find(|c| is_small(c) != small).unwrap_or(rest.len());
                        let (part, after) = rest.split_at(end);
                        rest = after;
                        let first = shaped.runs.len();
                        let mut out = Output {
                            shaped: &mut shaped,
                            origins: origins.as_deref_mut(),
                            buffer: &mut buffer,
                        };
                        if small {
                            let large = part.to_uppercase();
                            shape_run(
                                face,
                                id,
                                request,
                                (&large, rtl, upright),
                                SMALL_CAPS,
                                values,
                                &mut out,
                            );
                            out.shrink_starts(first, part);
                        } else {
                            shape_run(face, id, request, (part, rtl, upright), 1.0, values, &mut out);
                        }
                        let before = base + text.len() - after.len() - part.len();
                        out.move_starts(first, |start| start + before);
                    }
                }
            }
            if !hidden.is_empty() {
                let runs = shaped.runs.split_off(first);
                shaped.runs.extend(runs.into_iter().flat_map(|run| apart(run, &hidden)));
            }
            if request.vertical.is_some() {
                let sink = if upright { 0.0 } else { sink(self.get(primary), request) };
                for run in &mut shaped.runs[first..] {
                    run.upright = upright;
                    run.glyphs.iter_mut().for_each(|glyph| glyph.y += sink);
                }
            }
        }
        self.buffer = buffer;
        if let Some(origins) = origins {
            let glyphs = shaped.runs.iter().flat_map(|run| &run.glyphs);
            origins.iter_mut().zip(glyphs).for_each(|(origin, glyph)| origin.start = glyph.start as usize);
        }
        shaped
    }
}

// About how many bytes a text takes in each of the tables.

fn word_size(text: &str, shaped: &ShapedText) -> usize {
    ENTRY_BYTES + text.len() + shaped.bytes()
}

fn clustered_size(text: &str, (shaped, clusters): &Clustered) -> usize {
    word_size(text, shaped) + size_of_val(&**clusters)
}

fn parts_size((_, text, ends): &PartsKey, parts: &[Arc<ShapedText>]) -> usize {
    let parts = parts.iter().map(|part| size_of_val(part) + part.bytes()).sum::<usize>();
    ENTRY_BYTES + text.len() + size_of_val(&**ends) + parts
}

/// Whether a letter stands upright between those of Chinese or Japanese:
/// <https://www.unicode.org/reports/tr50/>
pub(crate) fn is_upright(c: char) -> bool {
    // Known gap: some should only do so if the font has a form for it.
    CodePointMapData::<VerticalOrientation>::new().get(c) != VerticalOrientation::Rotated
}

/// How far the baseline of letters that lie on their side is below the middle.
fn sink(face: Option<&Face>, request: &FontRequest) -> f32 {
    face.map_or(0.0, |face| {
        let metrics = metrics(face, request);
        (metrics.ascent - metrics.descent) / 2.0
    })
}

/// The metrics from the baseline that lines are aligned at, which is in the
/// middle of vertical ones.
fn placed_metrics(face: &Face, request: &FontRequest) -> FontMetrics {
    let exact = exact_metrics(face, request);
    let mut metrics = metrics(face, request);
    // As other browsers do, so that lines start at whole pixels. Tiny text
    // would change too much, and what the page asks for it gets.
    let is_given = |rule: &FontFace| rule.ascent.or(rule.descent).or(rule.line_gap).is_some();
    if !face.rule.as_deref().is_some_and(is_given)
        && metrics.ascent >= 3.0
        && metrics.ascent + metrics.descent >= 2.0
    {
        for length in [&mut metrics.ascent, &mut metrics.descent, &mut metrics.line_gap] {
            *length = length.round();
        }
    }
    if request.vertical.is_some() {
        metrics.ascent = (metrics.ascent + metrics.descent) / 2.0;
        metrics.descent = metrics.ascent;
    }
    FontMetrics { sunk: exact.sunk, underline: exact.underline, ..metrics }
}

fn exact_metrics(face: &Face, request: &FontRequest) -> FontMetrics {
    let mut metrics = metrics(face, request);
    if request.vertical.is_some() {
        metrics.sunk = (metrics.ascent - metrics.descent) / 2.0;
        metrics.underline[0] += metrics.sunk;
        metrics.ascent = (metrics.ascent + metrics.descent) / 2.0;
        metrics.descent = metrics.ascent;
    }
    metrics
}

fn face_key(source: Source, look: Look, options: &Options) -> FaceKey {
    let options = options.as_deref();
    FaceKey {
        source,
        look,
        variations: options.map(|options| options.variations.clone()).unwrap_or_default(),
        plain: options.map_or([false; 2], |options| {
            [Synthesis::Weight, Synthesis::Style].map(|kind| options.plain[kind as usize])
        }),
        palette: options.map(|options| options.palette.clone()).unwrap_or_default(),
        optical: None,
        same_at_sizes: options.is_some_and(|options| options.same_at_sizes),
    }
}

/// Has the glyphs in runs of their own whose letters are in the parts of a text
/// that are hidden.
fn apart(run: GlyphRun, hidden: &[Range<usize>]) -> Vec<GlyphRun> {
    let mut starts: Vec<usize> = run.glyphs.iter().map(|glyph| glyph.start as usize).collect();
    starts.sort_unstable();
    let is_hidden = |glyph: &Glyph| {
        let start = glyph.start as usize;
        // A glyph can stand for several letters.
        let next = starts.get(starts.partition_point(|other| *other <= start));
        let part = hidden.get(hidden.partition_point(|part| part.end <= start));
        part.is_some_and(|part| part.start < next.copied().unwrap_or(start + 1))
    };
    let parts = run.glyphs.chunk_by(|a, b| is_hidden(a) == is_hidden(b));
    let parts = parts.map(|glyphs| GlyphRun {
        hidden: is_hidden(&glyphs[0]),
        glyphs: glyphs.to_vec(),
        held: run.held.clone(),
        ..run
    });
    parts.collect()
}

/// Changes whenever a font arrives, or no longer keeps text from showing.
fn progress(faces: &[Rc<WebFace>]) -> usize {
    faces.iter().map(|face| usize::from(face.is_done()) + usize::from(!face.is_hiding())).sum()
}

pub(crate) fn look_of(request: &FontRequest) -> Look {
    Look { weight: request.weight, style: request.style, stretch: request.stretch }
}

/// Sets a font up to look as it should. `own` is the weight that it has, and
/// whether it is slanted.
fn load(
    data: &FontData,
    key: &FaceKey,
    (weight, is_slanted): (u16, bool),
    rule: Option<Rc<FontFace>>,
    palettes: &[Rc<FontPalette>],
) -> Option<Face> {
    let font = data.font()?;
    let axis = |name: &[u8; 4]| font.axes().get_by_tag(Tag::new(name));
    let heaviest = axis(b"wght").map_or(weight, |_| u16::MAX);
    let range = |pick: fn(&FontFace) -> Option<[u16; 2]>| rule.as_deref().and_then(pick);
    let heaviest = range(|rule| rule.weight).map_or(heaviest, |[_, limit]| limit);
    let look = key.look;
    let is_slant_wanted = look.style != FontStyle::Normal;
    let is_bold = look.weight >= 600 && heaviest < 600 && !key.plain[0];
    let own_style = rule.as_deref().and_then(|rule| rule.style);
    // The page can say that a font is upright, whatever it could do.
    let is_upright = own_style == Some(FaceStyle::Normal);
    let can_lean = !is_upright && (axis(b"ital").is_some() || axis(b"slnt").is_some());
    let leans = is_slant_wanted && !is_slanted && !can_lean && !key.plain[1];
    let angle = match own_style {
        Some(FaceStyle::Oblique([low, high])) => look.style.angle().clamp(low, high),
        _ => look.style.angle(),
    };
    let slant = if is_slant_wanted && !is_upright {
        let ital = look.style == FontStyle::Italic || axis(b"slnt").is_none();
        [("ital", f32::from(u8::from(ital))), ("slnt", -angle)]
    } else {
        [("ital", 0.0), ("slnt", 0.0)]
    };
    let own = rule.as_ref().map_or(&[][..], |rule| &rule.variations);
    let named = own
        .iter()
        .chain(&key.variations)
        .filter_map(|(name, value)| Some((std::str::from_utf8(name).ok()?, f32::from_bits(*value))));
    let within = |range: Option<[u16; 2]>, wanted: u16| {
        f32::from(range.map_or(wanted, |[low, high]| wanted.clamp(low, high)))
    };
    let mut settings = vec![
        ("wght", within(range(|rule| rule.weight), look.weight)),
        ("wdth", within(range(|rule| rule.stretch), look.stretch)),
    ];
    settings.extend(slant);
    settings.extend(key.optical.map(|size| ("opsz", f32::from_bits(size))));
    for (name, value) in named {
        settings.retain(|(known, _)| *known != name);
        settings.push((name, value));
    }
    let sizes = axis(b"opsz").filter(|_| {
        !key.same_at_sizes && key.optical.is_none() && !settings.iter().any(|(name, _)| *name == "opsz")
    });
    let sizes = sizes.map(|axis| ([axis.min_value(), axis.max_value()], Box::new(key.clone())));
    let known = |(name, value): &(&str, f32)| {
        let name: [u8; 4] = name.as_bytes().try_into().ok()?;
        axis(&name).map(|_| (name, *value))
    };
    let variations = settings.iter().filter_map(known).collect();
    let font = font.instance_builder().variations(settings).build();
    let colors = (color::has_colors(&font) || data.has_pictures()).then(|| {
        let page = match &key.palette {
            Palette::Named(name) => palettes.iter().rev().find(|palette| {
                let family = rule.as_ref().map(|rule| &rule.family);
                palette.name == *name && family.is_some_and(|family| palette.families.contains(family))
            }),
            _ => None,
        };
        let base = match (&key.palette, page) {
            (Palette::Light, _) => BasePalette::Light,
            (Palette::Dark, _) => BasePalette::Dark,
            (_, Some(page)) => page.base,
            _ => BasePalette::Index(0),
        };
        color::colors(&font, base, page.map(|page| &**page))
    });
    let drawn = Drawn {
        scaler: ScalerFont::unhinted(font.clone(), None),
        font: font.clone(),
        data: data.clone(),
        variations,
        is_bold,
        slant: if leans { Drawn::slant(look.style.angle()) } else { 0.0 },
        substitutes: data.substitutes(),
        colors,
    };
    let has_small_caps = [*b"smcp", *b"c2sc"].map(|name| data.has_feature(name));
    let has = |code: &u8| code.is_ascii_control() || font.charmap().map_unicode(*code).is_some();
    let plain = (0..128).filter(has).fold(0, |all, code| all | 1 << code);
    Some(Face {
        families: rule.iter().map(|rule| rule.family.clone()).collect(),
        drawn: drawn.into(),
        has_small_caps,
        rule,
        plain,
        plans: RefCell::default(),
        sizes,
        change: None,
        font,
    })
}

/// The weight that a font says it has.
fn own_weight(data: &FontData) -> u16 {
    data.font().map_or(400, |font| font.default_attributes().weight.value() as u16)
}

/// Whether small capitals have to be made from large ones, and if so, whether
/// that includes letters that are large already.
fn made_up_caps(face: &Face, options: &FontOptions) -> Option<bool> {
    let caps = &options.features[FeatureGroup::Caps as usize];
    let asks = |name: &[u8; 4]| caps.iter().any(|(feature, _)| feature == name);
    let small = (asks(b"smcp") || asks(b"pcap")) && !face.has_small_caps[0];
    (small && !options.plain[Synthesis::SmallCaps as usize]).then(|| asks(b"c2sc") || asks(b"c2pc"))
}

fn metrics(face: &Face, request: &FontRequest) -> FontMetrics {
    let font = &face.font;
    let metrics = font.metrics();
    let line = metrics.h_line().unwrap_or_default();
    let size = request.size * face.scale_for(request);
    let scale = size / f32::from(font.units_per_em());
    let instead = |pick: fn(&FontFace) -> Option<f32>| face.rule.as_deref().and_then(pick).map(|n| n * size);
    let [ascent, descent] = [line.ascender.to_f32() * scale, -line.descender.to_f32() * scale];
    // Pages expect lines as high as with the fonts of Windows.
    let raise = if face.change == Some(Change::Raised) {
        ((ascent.round() + descent.round()) * 0.15).round()
    } else {
        0.0
    };
    FontMetrics {
        ascent: instead(|rule| rule.ascent).unwrap_or(ascent + raise),
        descent: instead(|rule| rule.descent).unwrap_or(descent),
        line_gap: instead(|rule| rule.line_gap).unwrap_or(line.line_gap.to_f32().max(0.0) * scale),
        x_height: metrics.x_height.map_or(0.5 * size, |x| x.to_f32() * scale),
        cap_height: metrics.cap_height.unwrap_or(line.ascender).to_f32() * scale,
        underline: font.style_metrics().underline.map_or([0.1 * size, size / 16.0], |line| {
            [-line.position.to_f32() * scale, line.thickness.to_f32() * scale]
        }),
        sunk: 0.0,
    }
}

/// Everything that is on or off, from the weakest to the strongest:
/// <https://drafts.csswg.org/css-fonts/#feature-variation-precedence>
fn features(face: &Face, request: &FontRequest, values: &[Rc<FontFeatureValues>]) -> Vec<Feature> {
    let mut features = Vec::new();
    let mut add = |all: &[Setting<u32>]| {
        features.extend(all.iter().map(|(name, value)| Feature::new(Tag::new(name), *value, ..)));
    };
    if let Some(rule) = &face.rule {
        add(&rule.features);
    }
    let (settings, variants) = match request.options.as_deref() {
        Some(options) => {
            options.features.split_last().map_or((&[][..], &[][..]), |(last, all)| (&last[..], all))
        }
        None => (&[][..], &[][..]),
    };
    variants.iter().for_each(|all| add(all));
    if let Some(options) = request.options.as_deref().filter(|options| !options.alternates.is_empty()) {
        add(&alternate_features(&options.alternates, values, &face.families));
    }
    if request.letter_spacing != 0.0 {
        // Letters that are spaced out do not join.
        add(&[(*b"liga", 0), (*b"clig", 0), (*b"dlig", 0), (*b"hlig", 0), (*b"calt", 0)]);
    }
    add(settings);
    features
}

/// Where shaped text goes, with what is known about each glyph if anyone asks.
struct Output<'a> {
    shaped: &'a mut ShapedText,
    origins: Option<&'a mut Vec<Cluster>>,
    buffer: &'a mut Buffer,
}

impl Output<'_> {
    /// Moves where the letters are that the glyphs are for, in the runs from
    /// `first` on.
    fn move_starts(&mut self, first: usize, to: impl Fn(usize) -> usize) {
        for glyph in self.shaped.runs.iter_mut().skip(first).flat_map(|run| &mut run.glyphs) {
            glyph.start = to(glyph.start as usize) as u32;
        }
    }

    /// Makes places in the large letters of a text places in the text itself.
    fn shrink_starts(&mut self, first: usize, text: &str) {
        let mut places = Vec::new();
        for (at, c) in text.char_indices() {
            places.extend(c.to_uppercase().flat_map(|c| std::iter::repeat_n(at, c.len_utf8())));
        }
        self.move_starts(first, |start| places.get(start).copied().unwrap_or(0));
    }
}

/// The script of a language whose signs are as wide as its letters.
fn east_asian_script(language: Language) -> Option<Script> {
    match language.name() {
        "zh" | "yue" => Some(Script::HAN),
        "ja" => Some(Script::HIRAGANA),
        "ko" => Some(Script::HANGUL),
        _ => None,
    }
}

/// Shapes text in one font, and adds it at the end.
fn shape_run(
    face: &Face,
    id: FaceId,
    request: &FontRequest,
    (text, rtl, upright): (&str, Option<bool>, bool),
    scale: f32,
    values: &[Rc<FontFeatureValues>],
    out: &mut Output,
) {
    let Output { shaped, origins, buffer } = out;
    buffer.reset();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    // Signs alone have no script, but are of another width in Chinese.
    if buffer.script().is_none() {
        buffer.set_script(east_asian_script(request.language));
    }
    if let Some(rtl) = rtl {
        buffer.set_direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight });
    }
    if upright {
        buffer.set_direction(Direction::TopToBottom);
    }
    let features = features(face, request, values);
    let run_scale = scale * face.scale_for(request);
    let language = match request.options.as_ref().and_then(|options| options.language) {
        // How a tag of OpenType is written as a language.
        Some(tag) => harfrust::Language::new(format!("x-hbot-{:08x}", u32::from_be_bytes(tag))),
        None => {
            request.language.is_known().then(|| harfrust::Language::new(request.language.tag())).flatten()
        }
    };
    if !face.shape(buffer, language, &features, request.size * run_scale) {
        return;
    }
    let is_spaced = request.letter_spacing != 0.0 || request.word_spacing != 0.0;
    let scale = request.size * run_scale / f32::from(face.font.units_per_em());
    let mut glyphs = Vec::with_capacity(buffer.len());
    let infos = buffer.glyph_infos();
    let is_reversed = buffer.direction() == Direction::RightToLeft;
    let is_enlarged = face.change == Some(Change::Enlarged) && !upright;
    let size = request.size * face.adjusted(request).unwrap_or(1.0);
    for (index, (info, position)) in infos.iter().zip(buffer.glyph_positions()).enumerate() {
        // It goes to the right of the letter in both directions, as letters are
        // spaced once they are in order.
        let ends = infos.get(index + 1).is_none_or(|next| next.cluster != info.cluster);
        let mut extra = 0.0;
        if is_spaced && ends {
            let c = text.get(info.cluster as usize..).and_then(|rest| rest.chars().next());
            extra = c.map_or(0.0, |c| spacing(request, c));
        }
        let left = shaped.width;
        let offset = [position.x_offset, position.y_offset].map(|offset| offset as f32 * scale);
        let (x, y, advance) = match upright {
            // Down is along the line, and left is below it.
            true => (-offset[1], -offset[0], -position.y_advance),
            false => (offset[0], -offset[1], position.x_advance),
        };
        let (x, advance) = match advance as f32 * scale {
            own if is_enlarged && own > 0.0 => emoji::placed(size, own),
            own => (x, own),
        };
        glyphs.push(Glyph { id: info.glyph_id, start: info.cluster, x: shaped.width + x, y });
        shaped.width += advance + extra;
        if let Some(origins) = origins {
            origins.push(Cluster { start: info.cluster as usize, left, right: shaped.width, upright });
        }
    }
    shaped.runs.push(GlyphRun {
        face: id,
        held: Held::new(&face.drawn),
        scale: run_scale,
        upright,
        reversed: is_reversed,
        hidden: false,
        glyphs,
    });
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

/// Whether how letters look depends on more than the one next to them.
fn depends_on_word(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{109f}' | '\u{1700}'..='\u{1cff}' | '\u{a800}'..='\u{abff}'
        | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}' | '\u{10800}'..='\u{11fff}' | '\u{1e900}'..='\u{1e95f}')
}

/// The part of a shaped text between two of its bytes. `starts` is where the
/// letters of glyphs start, and where the text ends. `blank` finds a glyph that
/// shows nothing.
fn cut_out(
    (shaped, clusters): &Clustered,
    starts: &[usize],
    part: Range<usize>,
    rtl: bool,
    blank: &dyn Fn(FaceId) -> Option<u32>,
) -> ShapedText {
    let mut clusters = clusters.iter();
    let mut own: Vec<Cluster> = Vec::new();
    let mut runs = Vec::new();
    let mut extent: Option<[f32; 2]> = None;
    for run in &shaped.runs {
        let mut glyphs = Vec::new();
        for (glyph, cluster) in run.glyphs.iter().zip(clusters.by_ref()) {
            let end = starts[starts.partition_point(|start| *start <= cluster.start)];
            let (from, to) = (cluster.start.max(part.start), end.min(part.end));
            if from >= to {
                continue;
            }
            let [mut left, mut right] = [cluster.left, cluster.right];
            if to - from < end - cluster.start {
                // Letters that share a glyph have equal parts of it.
                let letters = &shaped.text[cluster.start..end];
                let count = |until: usize| {
                    let until = until - cluster.start;
                    letters.grapheme_indices(true).take_while(|(at, _)| *at < until).count() as f32
                };
                let width = (right - left) / count(end).max(1.0);
                let [before, until] = [from, to].map(|at| width * count(at));
                [left, right] =
                    if rtl { [right - until, right - before] } else { [left + before, left + until] };
            }
            let [first, last] = extent.get_or_insert([left, right]);
            (*first, *last) = (first.min(left), last.max(right));
            let start = from - part.start;
            let glyph = if cluster.start >= part.start {
                Glyph { start: start as u32, ..*glyph }
            } else if own.last().is_some_and(|last| last.start == start) {
                continue;
            } else {
                let Some(id) = blank(run.face) else { continue };
                Glyph { id, start: start as u32, x: left, y: 0.0 }
            };
            glyphs.push(glyph);
            own.push(Cluster { start, left, right, ..*cluster });
        }
        if !glyphs.is_empty() {
            runs.push(GlyphRun { glyphs, held: run.held.clone(), ..*run });
        }
    }
    let [left, right] = extent.unwrap_or_default();
    runs.iter_mut().flat_map(|run| &mut run.glyphs).for_each(|glyph| glyph.x -= left);
    own.iter_mut()
        .for_each(|cluster| (cluster.left, cluster.right) = (cluster.left - left, cluster.right - left));
    ShapedText {
        text: shaped.text[part].into(),
        is_thin: shaped.is_thin,
        width: right - left,
        runs,
        clusters: Some(own.into()),
        ..ShapedText::default()
    }
}

impl Fonts {
    /// The same for a text that is shaped already, maybe as a part of another.
    pub fn clusters_of(
        &self,
        request: &FontRequest,
        shaped: &Arc<ShapedText>,
        text: &str,
        rtl: bool,
    ) -> Rc<Clustered> {
        match &shaped.clusters {
            Some(clusters) => Rc::new((shaped.clone(), clusters.to_vec())),
            None => self.clusters(request, text, Some(rtl)),
        }
    }

    /// Shapes text, and tells which letters each glyph is for.
    pub fn clusters(&self, request: &FontRequest, text: &str, rtl: Option<bool>) -> Rc<Clustered> {
        let mut cache = self.cache.borrow_mut();
        let selection = cache.selection(self.database, request);
        let spacing = [request.size, request.letter_spacing, request.word_spacing].map(f32::to_bits);
        let key = ((selection, spacing, rtl, request.vertical), text.into());
        if let Some(known) = cache.clustered.get(&key) {
            return known.clone();
        }
        let mut origins = Vec::new();
        let shaped = cache.shape(self.database, selection, request, text, rtl, Some(&mut origins));
        // All glyphs of a cluster have to say the same.
        let same = |a: &Cluster, b: &Cluster| a.start == b.start && a.upright == b.upright;
        for cluster in origins.chunk_by_mut(same) {
            let right = cluster.last().map_or(0.0, |last| last.right);
            let left = cluster[0].left;
            cluster.iter_mut().for_each(|origin| (origin.left, origin.right) = (left, right));
        }
        let new = Rc::new((Arc::new(shaped), origins));
        if cache.clustered.len() >= MAX_CLUSTERED {
            cache.forget_clustered();
        }
        cache.add_word_bytes(clustered_size(text, &new));
        cache.clustered.insert(key, new.clone());
        new
    }

    fn measured(
        &self,
        request: &FontRequest,
        measure: fn(&Face, &FontRequest) -> FontMetrics,
    ) -> FontMetrics {
        let mut cache = self.cache.borrow_mut();
        let selection = cache.selection(self.database, request);
        let primary = cache.primary(selection).map(|face| cache.sized(self.database, face, request.size));
        let Some(face) = primary.and_then(|face| cache.get(face)) else {
            let size = request.size;
            return FontMetrics {
                ascent: size * 0.8,
                descent: size * 0.2,
                line_gap: 0.0,
                x_height: size / 2.0,
                cap_height: size * 0.8,
                underline: [size * 0.1, size / 16.0],
                sunk: 0.0,
            };
        };
        measure(face, request)
    }
}

impl TextShaper for Fonts {
    fn math_constant(&self, request: &FontRequest, constant: MathConstant) -> f32 {
        self.constant(request, constant)
    }

    fn ink(&self, request: &FontRequest, shaped: &ShapedText) -> Ink {
        self.ink_of(request, shaped)
    }

    fn stretch(
        &self,
        request: &FontRequest,
        sign: (char, bool),
        growth: Growth,
        size: f32,
    ) -> Option<Stretched> {
        self.grow(request, sign, growth, size)
    }

    fn widest_stretch(&self, request: &FontRequest, sign: (char, bool)) -> Option<f32> {
        self.widest(request, sign)
    }

    fn metrics(&self, request: &FontRequest) -> FontMetrics {
        self.measured(request, placed_metrics)
    }

    fn exact_metrics(&self, request: &FontRequest) -> FontMetrics {
        self.measured(request, exact_metrics)
    }

    fn baselines(&self, request: &FontRequest) -> Baselines {
        let metrics = self.exact_metrics(request);
        let mut lines = Baselines::new(&metrics);
        let mut cache = self.cache.borrow_mut();
        let selection = cache.selection(self.database, request);
        let primary = cache.primary(selection).map(|face| cache.sized(self.database, face, request.size));
        if let Some(face) = primary.and_then(|face| cache.get(face)) {
            let scale = request.size * face.scale_for(request) / f32::from(face.font.units_per_em());
            lines.read(&face.font, scale, metrics.sunk);
        }
        lines
    }

    fn shape_in(&self, request: &FontRequest, text: &str, rtl: Option<bool>) -> Arc<ShapedText> {
        let mut cache = self.cache.borrow_mut();
        let selection = cache.selection(self.database, request);
        let spacing = [request.size, request.letter_spacing, request.word_spacing].map(f32::to_bits);
        let key = (selection, spacing, rtl, request.vertical);
        let list = cache.word_list(key);
        if let Some(shaped) = cache.words[list].1.get(text) {
            return shaped.clone();
        }
        let shaped = Arc::new(cache.shape(self.database, selection, request, text, rtl, None));
        if cache.word_count >= MAX_CACHED_WORDS {
            cache.forget_words();
        }
        cache.add_word_bytes(word_size(text, &shaped));
        let list = cache.word_list(key);
        cache.words[list].1.insert(text.into(), shaped.clone());
        cache.word_count += 1;
        shaped
    }

    fn contact(&self, request: &FontRequest, [before, after]: [&str; 2], rtl: bool) -> Contact {
        let first = before.char_indices().rev().find(|(_, c)| !is_mark(*c));
        let (Some((at, first)), Some(second)) = (first, after.chars().next()) else { return Contact::None };
        if is_mark(second) || second == '\u{200d}' || before.ends_with('\u{200d}') {
            return Contact::Merged;
        }
        // Fonts can have a letter closer to the space after it. What they do with
        // signs depends on the script around those, which nobody knows here.
        let is_near_space = matches!(second, ' ' | '\u{a0}') && first.is_alphabetic();
        if first.is_whitespace() || second.is_whitespace() && !is_near_space {
            return Contact::None;
        }
        if depends_on_word(first) && depends_on_word(second) {
            return Contact::Near;
        }
        // Both letters are nearly always known already, and so is the pair in
        // text that repeats.
        let (first, second) = (&before[at..], &after[..second.len_utf8()]);
        let pair = self.shape_in(request, &[first, second].concat(), Some(rtl));
        let [own, next] = [first, second].map(|text| self.shape_in(request, text, Some(rtl)));
        let glyphs = |shaped: &ShapedText| -> Vec<(FaceId, u32)> {
            shaped
                .runs
                .iter()
                .flat_map(|run| run.glyphs.iter().map(move |glyph| (run.face, glyph.id)))
                .collect()
        };
        let mut alone = [glyphs(&own), glyphs(&next)];
        if rtl {
            alone.reverse();
        }
        let is_moved = (pair.width - own.width - next.width).abs() > 0.001;
        let mut starts = pair.runs.iter().flat_map(|run| &run.glyphs).map(|glyph| glyph.start as usize);
        match () {
            () if !starts.any(|start| start >= first.len()) => Contact::Merged,
            () if is_moved || glyphs(&pair) != alone.concat() => Contact::Near,
            () => Contact::None,
        }
    }

    fn shape_parts(
        &self,
        request: &FontRequest,
        text: &str,
        rtl: bool,
        ends: &[usize],
    ) -> Rc<[Arc<ShapedText>]> {
        let key = {
            let mut cache = self.cache.borrow_mut();
            let selection = cache.selection(self.database, request);
            let spacing = [request.size, request.letter_spacing, request.word_spacing].map(f32::to_bits);
            let key: PartsKey = ((selection, spacing, Some(rtl), request.vertical), text.into(), ends.into());
            if let Some(known) = cache.parts.get(&key) {
                return known.clone();
            }
            key
        };
        let whole = self.clusters(request, text, Some(rtl));
        let mut starts: Vec<usize> = whole.1.iter().map(|cluster| cluster.start).collect();
        starts.push(text.len());
        starts.sort_unstable();
        starts.dedup();
        let blank = |face: FaceId| {
            let cache = self.cache.borrow();
            cache.get(face)?.font.charmap().map_unicode(' ').map(|glyph| glyph.to_u32())
        };
        let from = std::iter::once(0).chain(ends.iter().copied());
        let parts = from.zip(ends).map(|(start, end)| {
            let mut part = cut_out(&whole, &starts, start..*end, rtl, &blank);
            if whole.0.fallback != [0.0; 2] {
                // Only the fonts in this part count for its line.
                part.fallback = self.shape_in(request, &text[start..*end], Some(rtl)).fallback;
            }
            Arc::new(part)
        });
        let parts: Rc<[Arc<ShapedText>]> = parts.collect();
        let mut cache = self.cache.borrow_mut();
        if cache.parts.len() >= MAX_CLUSTERED {
            cache.forget_parts();
        }
        cache.add_word_bytes(parts_size(&key, &parts));
        cache.parts.insert(key, parts.clone());
        parts
    }
}

/// The outline of a glyph in ems, or `None` if it has nothing to draw.
pub fn outline(
    scaler: &ScalerFont,
    glyph: GlyphId,
    scale: f32,
    transform: Matrix<f32>,
) -> Option<Vec<OutlineCommand>> {
    let mut sink = Sink { scale, transform, commands: Vec::new() };
    scaler.outline(glyph)?.draw(DrawMemory::Scratch, &mut sink).ok()?;
    (!sink.commands.is_empty()).then_some(sink.commands)
}

/// Converts font units with y up to ems with y down.
struct Sink {
    scale: f32,
    transform: Matrix<f32>,
    commands: Vec<OutlineCommand>,
}

impl Sink {
    fn point(&self, x: f32, y: f32) -> [f32; 2] {
        let (x, y) = self.transform.transform(x, y);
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

#[cfg(test)]
mod tests {
    use super::*;
    use spook_css::ComputedStyle;

    #[test]
    fn long_texts_do_not_fill_the_memory() {
        let fonts = Fonts::new();
        let request = ComputedStyle::default().font();
        let long = "word ".repeat(1000);
        let kept = fonts.shape(&request, &long);
        assert!(kept.bytes() > long.len() * size_of::<Glyph>());
        let (mut most, mut has_started_over) = (0, false);
        for number in 0..250 {
            let text = format!("{number} {long}");
            fonts.shape(&request, &text);
            fonts.shape_parts(&request, &text, false, &[text.len() / 2, text.len()]);
            let cache = fonts.cache.borrow();
            assert_eq!(cache.word_bytes, cache.counted_word_bytes());
            has_started_over |= cache.word_bytes < most;
            most = most.max(cache.word_bytes);
        }
        assert!(most <= MAX_WORD_BYTES && has_started_over, "{most}");
        // Whoever has one keeps it, and others get the same again.
        assert_eq!(*kept, *fonts.shape(&request, &long));
        let mut cache = fonts.cache.borrow_mut();
        let all = cache.selections.keys().copied().collect();
        cache.forget_words_of(&all);
        assert_eq!((cache.word_bytes, cache.word_count), (0, 0));
    }
}
