//! The process-wide font index and its loaded faces.

use crate::fallback::PICTURES;
use crate::files::{self, Characters, Pictures};
use crate::installed;
use crate::woff;
use skrifa::raw::{FontRef, TableProvider};
use skrifa::{Font, Tag};
use spook_css::{FontFamily, FontStyle, Language};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

type Bytes = dyn AsRef<[u8]> + Send + Sync;
pub type SharedData = Arc<Bytes>;

/// A font in memory, ready to use on any thread.
#[derive(Clone)]
pub struct FontData {
    data: SharedData,
    index: u32,
    /// Those that are not in `data`.
    pictures: Option<Pictures>,
}

impl FontData {
    /// Reads a font from the web in any format. `None` if it is broken.
    pub fn unpack(data: Vec<u8>) -> Option<Self> {
        let font = Self { data: Arc::new(woff::unpack(data)?), index: 0, pictures: None };
        let has_glyphs = Font::new(font.data.clone(), 0)?.num_glyphs() > 0;
        has_glyphs.then_some(font)
    }

    pub fn font(&self) -> Option<Font> {
        Font::new(self.data.clone(), self.index)
    }

    /// How many bytes it takes.
    pub(crate) fn size(&self) -> usize {
        (*self.data).as_ref().len()
    }

    /// The file, and which font in it this is.
    pub(crate) fn file(&self) -> (SharedData, u32) {
        (self.data.clone(), self.index)
    }

    /// Whether there are pictures of glyphs that [`Self::font`] lacks.
    pub fn has_pictures(&self) -> bool {
        self.pictures.as_ref().is_some_and(|pictures| !pictures.is_empty())
    }

    /// A font with one of those.
    pub fn picture(&self, glyph: u32) -> Option<Font> {
        self.pictures.as_ref()?.font((*self.data).as_ref(), glyph)
    }

    /// Whether some letters can have other glyphs than their usual ones.
    pub fn substitutes(&self) -> bool {
        FontRef::from_index((*self.data).as_ref(), self.index)
            .is_ok_and(|font| font.gsub().is_ok() || font.table_data(Tag::new(b"morx")).is_some())
    }

    /// Whether the font can change letters in this way.
    pub fn has_feature(&self, name: [u8; 4]) -> bool {
        let find = || {
            let font = FontRef::from_index((*self.data).as_ref(), self.index).ok()?;
            let features = font.gsub().ok()?.feature_list().ok()?;
            Some(features.feature_records().iter().any(|record| record.feature_tag() == Tag::new(&name)))
        };
        find().unwrap_or(false)
    }
}

/// What was read from a file, for as long as anyone uses it.
struct Loaded {
    data: Weak<Bytes>,
    pictures: Option<Pictures>,
}

pub struct FontDatabase {
    faces: Vec<fontdb::FaceInfo>,
    /// Lowercase family name to indices into `faces`.
    families: HashMap<String, Vec<usize>>,
    loaded: Mutex<HashMap<usize, Loaded>>,
    characters: Mutex<HashMap<usize, Option<Characters>>>,
}

/// The font of the system itself.
const SYSTEM: &[&str] =
    &["system font", ".sf ns", "helvetica neue", "ubuntu", "cantarell", "noto sans", "dejavu sans"];

/// The fonts that macOS has for other scripts next to its own one.
const SYSTEM_SCRIPTS: &[&str] = &[
    ".sf arabic",
    ".sf hebrew",
    ".sf armenian",
    ".sf georgian",
    ".sf devanagari",
    ".sf bangla",
    ".sf gujarati",
    ".sf gurmukhi",
    ".sf kannada",
    ".sf malayalam",
    ".sf odia",
    ".sf tamil",
    ".sf telugu",
    ".thonburiui",
    ".apple sd gothic neoi",
];

/// Those whose letters macOS gives more room above them:
/// <https://github.com/WebKit/WebKit/blob/main/Source/WebCore/platform/graphics/coretext/FontCoreText.cpp>
const RAISED: [&str; 3] = ["times", "helvetica", "courier"];

/// What macOS does with a font that the font itself does not say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Lines have more room above.
    Raised,
    /// Small emoji are larger than letters of their size.
    Enlarged,
}

/// Concrete families to try for each generic one, on macOS and then Linux.
fn generic(family: &FontFamily) -> &'static [&'static str] {
    match family {
        FontFamily::Named(_) => &[],
        FontFamily::Serif => &["times", "times new roman", "liberation serif", "noto serif", "dejavu serif"],
        FontFamily::SansSerif => &["helvetica", "arial", "liberation sans", "noto sans", "dejavu sans"],
        FontFamily::Monospace => {
            &["menlo", "liberation mono", "noto sans mono", "dejavu sans mono", "courier new"]
        }
        FontFamily::Cursive => &["apple chancery", "comic sans ms"],
        FontFamily::Fantasy => &["papyrus", "impact"],
        FontFamily::Math => &[
            "stix two math",
            "latin modern math",
            "libertinus math",
            "tex gyre dejavu math",
            "noto sans math",
            "cambria math",
        ],
        FontFamily::SystemUi | FontFamily::UiSansSerif => SYSTEM,
        FontFamily::UiRounded => {
            &[".sf ns rounded", "system font", "ubuntu", "cantarell", "noto sans", "dejavu sans"]
        }
        FontFamily::UiSerif => &[".new york", "times", "liberation serif", "noto serif", "dejavu serif"],
        FontFamily::UiMonospace => {
            &[".sf ns mono", "menlo", "liberation mono", "noto sans mono", "dejavu sans mono"]
        }
    }
}

impl FontDatabase {
    /// Scans the system's fonts the first time it is called.
    pub fn global() -> &'static Self {
        static DATABASE: OnceLock<FontDatabase> = OnceLock::new();
        DATABASE.get_or_init(Self::scan)
    }

    fn scan() -> Self {
        let faces = installed::faces();
        let mut families: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, face) in faces.iter().enumerate() {
            for (name, _) in &face.families {
                let indices = families.entry(name.to_lowercase()).or_default();
                if indices.last() != Some(&index) {
                    indices.push(index);
                }
            }
        }
        Self { faces, families, loaded: Mutex::default(), characters: Mutex::default() }
    }

    /// The best face of a family, or of the first of the candidates for a
    /// generic one that exists.
    pub fn select(&self, family: &FontFamily, look: Look) -> Option<usize> {
        let name;
        let names: &[&str] = match family {
            FontFamily::Named(named) => {
                name = named.to_lowercase();
                &[name.as_str()]
            }
            _ => generic(family),
        };
        names.iter().find_map(|name| self.named(name, look))
    }

    /// The faces that belong to a family besides the first one.
    pub fn companions(&self, family: &FontFamily, look: Look, language: Language) -> Vec<usize> {
        if !cfg!(target_os = "macos") || !matches!(family, FontFamily::SystemUi | FontFamily::UiSansSerif) {
            return Vec::new();
        }
        let urdu = (language.name() == "ur").then_some(".noto nastaliq urdu ui");
        let names = urdu.iter().chain(SYSTEM_SCRIPTS);
        names.filter_map(|name| self.named(name, look)).collect()
    }

    /// What a face's family is called, in lower case.
    pub fn names(&self, face: usize) -> Vec<String> {
        self.faces[face].families.iter().map(|(name, _)| name.to_lowercase()).collect()
    }

    /// What macOS changes about a face.
    pub fn change(&self, index: usize) -> Option<Change> {
        let families = &self.faces[index].families;
        let is_any = |names: &[&str]| {
            let is_named = |(own, _): &(String, _)| names.iter().any(|name| own.eq_ignore_ascii_case(name));
            cfg!(target_os = "macos") && families.iter().any(is_named)
        };
        match () {
            () if is_any(&RAISED) => Some(Change::Raised),
            () if is_any(&["apple color emoji"]) => Some(Change::Enlarged),
            () => None,
        }
    }

    /// Any face at all.
    pub fn first(&self) -> Option<usize> {
        (!self.faces.is_empty()).then_some(0)
    }

    /// Finds a face by its full or its PostScript name.
    pub fn local(&self, name: &str) -> Option<FontData> {
        let plain = |name: &str| name.replace([' ', '-'], "").to_lowercase();
        let wanted = plain(name);
        let named = |face: &fontdb::FaceInfo| plain(&face.post_script_name) == wanted;
        let face = self.faces.iter().position(named);
        self.data(face.or_else(|| self.named(&name.to_lowercase(), Look::default()))?)
    }

    /// The weight of a face, and whether it is slanted.
    pub fn looks(&self, face: usize) -> (u16, bool) {
        self.faces.get(face).map_or((400, false), |f| (f.weight.0, f.style != fontdb::Style::Normal))
    }

    /// The font for emoji.
    pub fn pictures(&self, look: Look) -> Option<usize> {
        PICTURES.iter().find_map(|name| self.named(name, look))
    }

    /// <https://drafts.csswg.org/css-fonts/#font-style-matching>, by stretch,
    /// then style, then weight.
    pub fn named(&self, name: &str, look: Look) -> Option<usize> {
        let italic = look.style != FontStyle::Normal;
        self.families.get(name)?.iter().copied().min_by_key(|index| {
            let face = &self.faces[*index];
            let stretch = stretch_distance(percent(face.stretch), look.stretch);
            let wrong_style = (face.style != fontdb::Style::Normal) != italic;
            (stretch, wrong_style, weight_distance(face.weight.0, look.weight))
        })
    }

    pub fn data(&self, face: usize) -> Option<FontData> {
        let info = self.faces.get(face)?;
        let path = match &info.source {
            fontdb::Source::Binary(data) => {
                return Some(FontData { data: data.clone(), index: info.index, pictures: None });
            }
            fontdb::Source::File(path) => path,
        };
        let mut loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = loaded.get(&face)
            && let Some(data) = known.data.upgrade()
        {
            return Some(FontData { data, index: 0, pictures: known.pictures.clone() });
        }
        let (data, pictures) = files::load(path, info.index)?;
        let data: SharedData = Arc::new(data);
        loaded.insert(face, Loaded { data: Arc::downgrade(&data), pictures: pictures.clone() });
        Some(FontData { data, index: 0, pictures })
    }

    /// The name of a face's family, to test with.
    #[cfg(test)]
    pub fn family(&self, face: usize) -> String {
        self.faces[face].families[0].0.clone()
    }

    /// Files to test with: those for some very different scripts.
    #[cfg(test)]
    pub fn some_files(&self) -> Vec<(std::path::PathBuf, u32)> {
        use crate::fallback::{self, Kind};
        let place = |face: usize| match &self.faces[face].source {
            fontdb::Source::File(path) => Some((path.clone(), self.faces[face].index)),
            fontdb::Source::Binary(_) => None,
        };
        let families = "aعא直한"
            .chars()
            .flat_map(|c| fallback::families(fallback::script_of(c), Language::default(), Kind::Sans));
        let mut faces: Vec<usize> = families.filter_map(|name| self.named(&name, Look::default())).collect();
        faces.sort_unstable();
        faces.dedup();
        faces.into_iter().filter_map(place).collect()
    }

    /// Whether a face has a glyph for a character. This does not load it.
    pub fn covers(&self, face: usize, c: char) -> bool {
        self.characters(face, |known| known.contains(c))
    }

    /// Whether it has the form of one that a selector asks for.
    pub fn has_form(&self, face: usize, c: char, selector: char) -> bool {
        self.characters(face, |known| known.has_form(c, selector))
    }

    fn characters(&self, face: usize, has: impl FnOnce(&Characters) -> bool) -> bool {
        let Some(info) = self.faces.get(face) else { return false };
        let read = || match &info.source {
            fontdb::Source::Binary(_) => None,
            fontdb::Source::File(path) => Characters::read(path, info.index),
        };
        let mut characters = self.characters.lock().unwrap_or_else(PoisonError::into_inner);
        characters.entry(face).or_insert_with(read).as_ref().is_some_and(has)
    }
}

/// What a face should be like.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Look {
    pub weight: u16,
    pub style: FontStyle,
    /// In percent.
    pub stretch: u16,
}

impl Default for Look {
    fn default() -> Self {
        Self { weight: 400, style: FontStyle::Normal, stretch: 100 }
    }
}

fn percent(stretch: fontdb::Stretch) -> u16 {
    [50, 62, 75, 87, 100, 112, 125, 150, 200][usize::from(stretch.to_number().clamp(1, 9)) - 1]
}

/// Lower is better. Narrow requests prefer narrower faces, and wide ones wider.
pub fn stretch_distance(face: u16, wanted: u16) -> (bool, u16) {
    let preferred = if wanted <= 100 { face <= wanted } else { face >= wanted };
    (!preferred, face.abs_diff(wanted))
}

/// Lower is better. Heavier requests prefer heavier faces and lighter ones
/// lighter; 400 and 500 stand in for each other first.
pub fn weight_distance(face: u16, wanted: u16) -> (u8, u16) {
    let distance = face.abs_diff(wanted);
    let preferred = match wanted {
        400..=500 => (wanted..=500).contains(&face) || face < wanted,
        0..400 => face <= wanted,
        _ => face >= wanted,
    };
    let near = (400..=500).contains(&wanted) && (wanted..=500).contains(&face);
    (
        if near {
            0
        } else if preferred {
            1
        } else {
            2
        },
        distance,
    )
}

#[cfg(test)]
mod tests {
    use super::{FontDatabase, weight_distance};
    use std::sync::Arc;

    #[test]
    fn files_stay_only_while_someone_uses_them() {
        // Other tests use the fonts of the one that all share.
        let database = FontDatabase::scan();
        let is_file = |face: &usize| matches!(database.faces[*face].source, fontdb::Source::File(_));
        for face in (0..database.faces.len()).filter(is_file).take(3) {
            let Some(font) = database.data(face) else { continue };
            let (size, data) = (font.size(), Arc::downgrade(&font.data));
            let other = database.data(face).unwrap();
            assert!(size > 0 && Arc::ptr_eq(&font.data, &other.data));
            drop(font);
            assert_eq!(data.strong_count(), 1);
            drop(other);
            assert_eq!(data.strong_count(), 0);
            assert_eq!(database.data(face).unwrap().size(), size);
        }
    }

    #[test]
    fn weight_matching_follows_the_spec() {
        let pick =
            |wanted: u16, faces: &[u16]| *faces.iter().min_by_key(|f| weight_distance(**f, wanted)).unwrap();
        assert_eq!(pick(400, &[300, 500, 700]), 500);
        assert_eq!(pick(400, &[300, 700]), 300);
        assert_eq!(pick(500, &[400, 600]), 400);
        assert_eq!(pick(300, &[200, 400]), 200);
        assert_eq!(pick(600, &[400, 700]), 700);
        assert_eq!(pick(700, &[300, 400]), 400);
    }
}
