//! The process-wide font index and its loaded faces.

use skrifa::Font;
use spook_css::{FontFamily, FontStyle};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

type SharedData = Arc<dyn AsRef<[u8]> + Send + Sync>;

pub struct FontDatabase {
    faces: Vec<fontdb::FaceInfo>,
    /// Lowercase family name to indices into `faces`.
    families: HashMap<String, Vec<usize>>,
    files: Mutex<HashMap<PathBuf, SharedData>>,
    fonts: Mutex<HashMap<(usize, u16), Option<Font>>>,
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
        FontFamily::SystemUi => {
            &["system font", ".sf ns", "helvetica neue", "ubuntu", "cantarell", "noto sans", "dejavu sans"]
        }
    }
}

/// Families with broad coverage, tried for characters the page's own fonts
/// lack.
const FALLBACK: &[&str] = &[
    "helvetica neue",
    "geeza pro",
    "arial hebrew",
    "pingfang sc",
    "hiragino sans",
    "apple sd gothic neo",
    "apple symbols",
    "menlo",
    "arial unicode ms",
    "noto sans",
    "noto sans arabic",
    "noto sans hebrew",
    "noto sans cjk sc",
    "noto sans symbols",
    "noto sans symbols 2",
    "dejavu sans",
];

impl FontDatabase {
    /// Scans the system's fonts the first time it is called.
    pub fn global() -> &'static Self {
        static DATABASE: OnceLock<FontDatabase> = OnceLock::new();
        DATABASE.get_or_init(|| {
            let mut database = fontdb::Database::new();
            database.load_system_fonts();
            let faces: Vec<_> = database.faces().cloned().collect();
            let mut families: HashMap<String, Vec<usize>> = HashMap::new();
            for (index, face) in faces.iter().enumerate() {
                for (name, _) in &face.families {
                    let indices = families.entry(name.to_lowercase()).or_default();
                    if indices.last() != Some(&index) {
                        indices.push(index);
                    }
                }
            }
            Self { faces, families, files: Mutex::default(), fonts: Mutex::default() }
        })
    }

    /// The faces to try for a request, best first, without the fallbacks.
    pub fn select(&self, families: &[FontFamily], weight: u16, style: FontStyle) -> Vec<usize> {
        let mut selected = Vec::new();
        let default = [FontFamily::Serif, FontFamily::SansSerif];
        for family in families.iter().chain(&default) {
            let name;
            let names: &[&str] = match family {
                FontFamily::Named(named) => {
                    name = named.to_lowercase();
                    &[name.as_str()]
                }
                _ => generic(family),
            };
            // A generic family is the first of its candidates that exists.
            let face = names.iter().find_map(|n| self.best_in_family(n, weight, style));
            selected.extend(face.filter(|f| !selected.contains(f)));
        }
        if selected.is_empty() && !self.faces.is_empty() {
            selected.push(0);
        }
        selected
    }

    pub fn fallbacks(&self, weight: u16, style: FontStyle) -> impl Iterator<Item = usize> {
        FALLBACK.iter().filter_map(move |name| self.best_in_family(name, weight, style))
    }

    /// <https://drafts.csswg.org/css-fonts/#font-style-matching>, by stretch,
    /// then style, then weight.
    fn best_in_family(&self, name: &str, weight: u16, style: FontStyle) -> Option<usize> {
        let italic = style == FontStyle::Italic;
        self.families.get(name)?.iter().copied().min_by_key(|index| {
            let face = &self.faces[*index];
            let stretch = face.stretch.to_number().abs_diff(fontdb::Stretch::Normal.to_number());
            let wrong_style = (face.style != fontdb::Style::Normal) != italic;
            (stretch, wrong_style, weight_distance(face.weight.0, weight))
        })
    }

    /// Loads a face, set to `weight` if it is a variable font.
    pub fn font(&self, face: usize, weight: u16) -> Option<Font> {
        let mut fonts = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
        fonts.entry((face, weight)).or_insert_with(|| self.load(face, weight)).clone()
    }

    fn load(&self, face: usize, weight: u16) -> Option<Font> {
        let info = self.faces.get(face)?;
        let data: SharedData = match &info.source {
            fontdb::Source::Binary(data) => data.clone(),
            fontdb::Source::File(path) => {
                let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
                match files.get(path) {
                    Some(data) => data.clone(),
                    None => {
                        let data: SharedData = Arc::new(std::fs::read(path).ok()?);
                        files.insert(path.clone(), data.clone());
                        data
                    }
                }
            }
        };
        let font = Font::new(data, info.index)?;
        Some(font.instance_builder().variations([("wght", f32::from(weight))]).build())
    }
}

/// Lower is better. Heavier requests prefer heavier faces and lighter ones
/// lighter; 400 and 500 stand in for each other first.
fn weight_distance(face: u16, wanted: u16) -> (u8, u16) {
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
    use super::weight_distance;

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
