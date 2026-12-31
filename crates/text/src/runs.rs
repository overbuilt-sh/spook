//! Which font shows each part of a text:
//! <https://drafts.csswg.org/css-fonts/#cluster-matching>

use crate::FaceId;
use crate::database::{FontDatabase, Look};
use crate::fallback::{self, Kind, script_of};
use crate::fonts::{Cache, Candidate, is_upright};
use icu_properties::props::{EmojiPresentation, GeneralCategory, GeneralCategoryGroup, Script};
use icu_properties::{CodePointMapData, CodePointSetData};
use spook_css::Language;
use spook_css::writing::Orientation;
use std::rc::Rc;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::compose;

/// Text in one font and one script.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub face: FaceId,
    pub start: usize,
    pub upright: bool,
    /// `Common` as long as nothing in it decides.
    script: Script,
}

/// What a font has to have besides the character.
#[derive(Clone, Copy, PartialEq)]
enum Want {
    Any,
    /// No picture: <https://www.unicode.org/reports/tr51/#Presentation_Style>
    Text,
    Picture,
    /// The form that this selector stands for.
    Form(char),
}

/// What decides which fonts of the system stand in.
pub type FallbackKey = (Look, Language, Kind, Script);

/// Whether a character belongs to the one before it.
pub fn is_mark(c: char) -> bool {
    c >= '\u{300}' && GeneralCategoryGroup::Mark.contains(CodePointMapData::<GeneralCategory>::new().get(c))
}

/// Whether a grapheme gets a text emphasis mark:
/// <https://drafts.csswg.org/css-text-decor/#text-emphasis-style-property>
pub fn takes_emphasis(grapheme: &str) -> bool {
    let mut chars = grapheme.chars();
    let Some(first) = chars.next() else { return false };
    let category = CodePointMapData::<GeneralCategory>::new().get(first);
    if matches!(category, GeneralCategory::Control | GeneralCategory::Format | GeneralCategory::Unassigned) {
        return false;
    }
    if GeneralCategoryGroup::Separator.contains(category) {
        // A space used as the base of a combining mark counts as a letter.
        return chars.any(is_mark);
    }
    if !GeneralCategoryGroup::Punctuation.contains(category) {
        return true;
    }
    // These symbols and their compatibility forms count even though Unicode
    // classifies them as punctuation.
    let mut normalized = first.nfkd();
    matches!(
        normalized.next(),
        Some('#' | '%' | '‰' | '‱' | '٪' | '؉' | '؊' | '&' | '⁊' | '@' | '§' | '¶' | '⁋' | '⁓' | '〽')
    ) && normalized.next().is_none()
}

/// Whether a character only changes how others look.
fn is_unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0001}'..='\u{e007f}')
        || is_selector(c)
}

fn is_selector(c: char) -> bool {
    matches!(c, '\u{180b}'..='\u{180d}' | '\u{180f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

fn is_skin(c: char) -> bool {
    matches!(c, '\u{1f3fb}'..='\u{1f3ff}')
}

fn is_picture(c: char) -> bool {
    c >= '\u{231a}' && CodePointSetData::new::<EmojiPresentation>().contains(c)
}

/// Whether two scripts are written with each other, as in Japanese.
fn go_together(a: Script, b: Script) -> bool {
    let is_east_asian = |script| {
        matches!(
            script,
            Script::Han | Script::Hiragana | Script::Katakana | Script::Bopomofo | Script::Hangul
        )
    };
    a == b || (is_east_asian(a) && is_east_asian(b))
}

/// Whether a font has a letter with all of its marks, some of which may be part
/// of another letter.
fn shows(has: &dyn Fn(char) -> bool, c: char, marks: &str) -> bool {
    let mut base = c;
    for mark in marks.chars().filter(|mark| !is_unseen(*mark)) {
        match compose(base, mark).filter(|joined| has(*joined)) {
            Some(joined) => base = joined,
            None if has(mark) => {}
            None => return false,
        }
    }
    has(base)
}

impl Cache {
    /// Cuts text where the font, the script or the way that letters stand
    /// changes.
    pub fn runs(
        &mut self,
        database: &FontDatabase,
        (selection, primary): (usize, FaceId),
        vertical: Option<Orientation>,
        text: &str,
        substituted: &mut Option<String>,
    ) -> Vec<Run> {
        if vertical.is_none() && self.shows_plain(selection, primary, text) {
            return vec![Run { face: primary, start: 0, upright: false, script: Script::Common }];
        }
        let mut runs: Vec<Run> = Vec::new();
        // Where the marks end that the current font has.
        let mut done = 0;
        let mut last = '\0';
        for (at, c) in text.char_indices() {
            let before = std::mem::replace(&mut last, c);
            let is_mark = is_mark(c);
            if let Some(run) = runs.last()
                && (at < done || is_unseen(c) || (is_mark && self.covers(run.face, c)))
            {
                continue;
            }
            let rest = &text[at + c.len_utf8()..];
            let next = rest.chars().next();
            let end = rest.find(|c| !self::is_mark(c)).unwrap_or(rest.len());
            let marks = if is_mark { "" } else { &rest[..end] };
            let goes_on = before == '\u{200d}' && runs.last().is_some_and(|run| self.has_colors(run.face));
            let face = match next {
                _ if is_unseen(c) => Some(primary),
                Some('\u{fe0f}') => self.find(database, selection, c, "", Want::Picture),
                Some('\u{fe0e}') => self.find(database, selection, c, "", Want::Text),
                Some(next) if is_skin(next) => self.find(database, selection, c, "", Want::Picture),
                Some(form) if is_selector(form) => self.find(database, selection, c, "", Want::Form(form)),
                _ if goes_on => self.find(database, selection, c, "", Want::Picture),
                _ if !marks.is_empty() => {
                    let whole = self.face_with(database, selection, c, marks);
                    done = if whole.is_some() { at + c.len_utf8() + marks.len() } else { done };
                    whole
                }
                _ => None,
            };
            let mut face = face.or_else(|| self.face_for(database, selection, c));
            // If no face has the control picture, prefer a visible box in
            // the primary font so a missing glyph need not enlarge the line.
            // Both replacements preserve the three-byte cluster offsets.
            if face.is_none() && matches!(c, '\u{2400}'..='\u{241f}' | '\u{2421}') {
                let replacement = if self.face_for(database, selection, '□') == Some(primary)
                    && self.has_ink(primary, '□')
                {
                    Some((primary, "□"))
                } else {
                    self.face_for(database, selection, '\u{fffd}').map(|id| (id, "\u{fffd}"))
                };
                if let Some((found, glyph)) = replacement {
                    let copy = substituted.get_or_insert_with(|| text.to_owned());
                    copy.replace_range(at..at + c.len_utf8(), glyph);
                    face = Some(found);
                }
            }
            let face = face.unwrap_or(primary);
            let upright = match (vertical, runs.last()) {
                (None, _) => false,
                (_, Some(run)) if is_mark => run.upright,
                (Some(orientation), _) => orientation == Orientation::Upright || is_upright(c),
            };
            let script = match script_of(c) {
                Script::Inherited | Script::Unknown => Script::Common,
                script => script,
            };
            match runs.last_mut() {
                Some(run)
                    if run.face == face
                        && run.upright == upright
                        && (run.script == Script::Common
                            || script == Script::Common
                            || go_together(run.script, script)) =>
                {
                    if run.script == Script::Common {
                        run.script = script;
                    }
                }
                _ => runs.push(Run { face, start: at, upright, script }),
            }
        }
        runs
    }

    /// Whether text has only the most usual characters, and the first font has
    /// them all.
    fn shows_plain(&self, selection: usize, primary: FaceId, text: &str) -> bool {
        let is_first = match self.selections[&selection].faces.first() {
            Some(Candidate::Ready(face)) => *face == primary,
            Some(Candidate::Web(web, Some(face))) => *face == primary && web.rule.ranges.is_empty(),
            _ => false,
        };
        let plain = self.get(primary).map_or(0, |face| face.plain);
        is_first && text.bytes().all(|byte| byte < 128 && plain & (1 << byte) != 0)
    }

    fn has_colors(&self, face: FaceId) -> bool {
        self.get(face).is_some_and(|face| face.drawn.colors.is_some())
    }

    /// The first font with a glyph for a character alone.
    fn face_for(&mut self, database: &FontDatabase, selection: usize, c: char) -> Option<FaceId> {
        if let Some(face) = self.selections[&selection].chosen.get(&c) {
            return *face;
        }
        let picture = is_picture(c).then(|| self.find(database, selection, c, "", Want::Picture));
        let found = picture.flatten().or_else(|| self.find(database, selection, c, "", Want::Any));
        if let Some(selection) = self.selections.get_mut(&selection) {
            selection.chosen.insert(c, found);
        }
        found
    }

    /// The first font with a letter and all of its marks, if any has them.
    fn face_with(
        &mut self,
        database: &FontDatabase,
        selection: usize,
        c: char,
        marks: &str,
    ) -> Option<FaceId> {
        // Nearly always it is the one that is used for the letter.
        let own = self.face_for(database, selection, c);
        if let Some(face) = own.filter(|face| shows(&|c| self.covers(*face, c), c, marks)) {
            return Some(face);
        }
        self.find(database, selection, c, marks, Want::Any)
    }

    fn find(
        &mut self,
        database: &FontDatabase,
        selection: usize,
        c: char,
        marks: &str,
        want: Want,
    ) -> Option<FaceId> {
        let chosen = &self.selections[&selection];
        let (look, options, language, kind) =
            (chosen.look, chosen.options.clone(), chosen.language, chosen.kind);
        let picture = database.pictures(look);
        let has_system = |index: usize| match want {
            Want::Text if picture == Some(index) => false,
            Want::Form(form) => database.has_form(index, c, form),
            _ => shows(&|c| database.covers(index, c), c, marks),
        };
        let has_loaded = |face: FaceId| match want {
            Want::Text if self.has_colors(face) => false,
            Want::Picture if !self.has_colors(face) => false,
            Want::Form(form) => {
                self.get(face).is_some_and(|face| face.font.charmap().map_unicode_variant(c, form).is_some())
            }
            _ => shows(&|c| self.covers(face, c), c, marks),
        };
        let found = chosen.faces.iter().find_map(|candidate| match candidate {
            Candidate::Ready(face) => has_loaded(*face).then_some(Ok(*face)),
            Candidate::System(index) => (want != Want::Picture && has_system(*index)).then_some(Err(*index)),
            Candidate::Web(web, face) => {
                if !web.rule.is_for(c) {
                    return None;
                }
                web.want();
                let face = (*face)?;
                // A font of the page also counts if its pictures are plain.
                let is_plain = want == Want::Picture && is_picture(c) && self.covers(face, c);
                (is_plain || has_loaded(face)).then_some(Ok(face))
            }
        });
        let index = match found {
            Some(Ok(face)) => return Some(face),
            Some(Err(index)) => index,
            None if want == Want::Picture => picture.filter(|index| has_system(*index))?,
            None => {
                let list = self.fallbacks(database, (look, language, kind, script_of(c)));
                list.iter().copied().find(|index| has_system(*index))?
            }
        };
        self.system_face(database, index, look, &options)
    }

    /// The installed fonts that stand in for others.
    fn fallbacks(&mut self, database: &FontDatabase, key: FallbackKey) -> Rc<[usize]> {
        let list = self.fallbacks.entry(key).or_insert_with(|| {
            let (look, language, kind, script) = key;
            let mut found = Vec::new();
            for family in fallback::families(script, language, kind) {
                found.extend(database.named(&family, look).filter(|index| !found.contains(index)));
            }
            found.into()
        });
        list.clone()
    }
}

#[cfg(test)]
mod tests {
    use crate::{FaceId, Fonts, Glyph, ShapedText, TextShaper};
    use spook_css::font::{FeatureGroup, FontOptions};
    use spook_css::{ComputedStyle, FontFamily, FontRequest, Language};
    use std::sync::Arc;

    #[test]
    fn text_emphasis_excludes_separators_controls_and_punctuation() {
        for unit in ["字", "か\u{3099}", " \u{301}", "＠", "％", "〽️", "A", "👩‍💻"] {
            assert!(super::takes_emphasis(unit), "{unit:?}");
        }
        for unit in [" ", "\u{3000}", "\u{200d}", "\u{378}", "\t", "。", "、", "!", "…", "「"] {
            assert!(!super::takes_emphasis(unit), "{unit:?}");
        }
    }

    fn shape(fonts: &Fonts, tag: &str, text: &str) -> Arc<ShapedText> {
        let families = [FontFamily::SansSerif].into();
        let language = Language::new(tag);
        fonts.shape(&FontRequest { families, language, ..ComputedStyle::default().font() }, text)
    }

    fn family(fonts: &Fonts, face: FaceId) -> String {
        let cache = fonts.cache.borrow();
        let is_it = |id: &Option<FaceId>| *id == Some(face);
        let mut keys = cache.face_ids.iter().filter(|(_, id)| is_it(id)).map(|(key, _)| key);
        fonts.database.family(keys.next().unwrap().system().unwrap())
    }

    /// A language, text in it, and a font for that on macOS.
    const SAMPLES: [(&str, &str, &str); 36] = [
        ("ar", "الحقوق بِسْمِ", "Geeza Pro"),
        ("ur", "حقوق", "Noto Nastaliq Urdu"),
        ("he", "שָׁלוֹם", "Lucida Grande"),
        ("zh-Hans", "尊严和权利", ""),
        ("zh-Hant", "尊嚴和權利", ""),
        ("ja", "自由カタカナひらがな", "Hiragino Sans"),
        ("ko", "모든인간은", "Apple SD Gothic Neo"),
        ("hi", "स्वतन्त्रता", "Kohinoor Devanagari"),
        ("bn", "স্বাধীনভাবে", "Kohinoor Bangla"),
        ("ta", "மனிதப்", "Tamil Sangam MN"),
        ("te", "స్వతంత్రులు", "Kohinoor Telugu"),
        ("kn", "ಸ್ವತಂತ್ರ", ""),
        ("ml", "മനുഷ്യരെല്ലാവരും", "Malayalam Sangam MN"),
        ("gu", "પ્રતિષ્ઠા", "Kohinoor Gujarati"),
        ("pa", "ਮਨੁੱਖੀ", "Mukta Mahee"),
        ("or", "ସ୍ବାଧୀନ", ""),
        ("si", "සියලු", "Sinhala Sangam MN"),
        ("th", "ศักดิ์", "Thonburi"),
        ("lo", "ມະນຸດ", "Lao Sangam MN"),
        ("km", "សេរីភាព", "Khmer Sangam MN"),
        ("my", "လွတ်လပ်", "Noto Sans Myanmar"),
        ("bo", "རིགས", "Kailasa"),
        ("ka", "ადამიანი", ""),
        ("hy", "մարդիկ", "Noto Sans Armenian"),
        ("am", "የሰው", "Kefa III"),
        ("el", "άνθρωποι", "Helvetica"),
        ("ru", "свободными", "Helvetica"),
        ("vi", "người", "Helvetica"),
        ("chr", "ᎠᏂᏴᏫ", ""),
        ("dv", "ދިވެހި", ""),
        ("", "😀👍🏽🇱🇧", "Apple Color Emoji"),
        ("", "→∑√∞♠✓⌘", ""),
        ("", "✈\u{fe0f}❤\u{fe0f}", "Apple Color Emoji"),
        ("", "❤✔✂", "Zapf Dingbats"),
        ("", "★☎☀①", "Hiragino Sans"),
        ("", "𝒜𝔸", ""),
    ];

    #[test]
    fn text_has_glyphs_in_every_language() {
        let fonts = Fonts::new();
        let is_mac = cfg!(target_os = "macos");
        let mut wrong = Vec::new();
        for (tag, text, wanted) in SAMPLES {
            let shaped = shape(&fonts, tag, text);
            let glyphs = || shaped.runs.iter().flat_map(|run| &run.glyphs);
            let is_whole = glyphs().all(|glyph| glyph.id != 0);
            // Spaces are in the first font, as in other browsers.
            let is_seen = |glyph: &Glyph| !text[glyph.start as usize..].starts_with(' ');
            let runs = shaped.runs.iter().filter(|run| run.glyphs.iter().any(is_seen));
            let found: Vec<_> = runs.map(|run| family(&fonts, run.face)).collect();
            // What macOS 15 has instead.
            let older = match wanted {
                "Kefa III" => "Kefa",
                "Zapf Dingbats" => "Hiragino Sans",
                _ => wanted,
            };
            let is_wanted = wanted.is_empty() || found.iter().all(|name| name == wanted || name == older);
            // Some of the letters of these join into one.
            let joins = !matches!(tag, "hi" | "bn" | "te" | "ml") || glyphs().count() < text.chars().count();
            // Few fonts are sure to be there on Linux.
            let is_sure = matches!(tag, "el" | "ru" | "vi");
            let is_right = match is_mac {
                true => is_whole && is_wanted && joins,
                false => !is_sure || (is_whole && found.len() == 1),
            };
            if !is_right {
                let ids: Vec<u32> = glyphs().map(|glyph| glyph.id).collect();
                wrong.push(format!("{tag} {text} in {found:?}, not {wanted:?}: {ids:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn glyphs_know_their_letters() {
        let fonts = Fonts::new();
        let starts = |request: &FontRequest, text: &str, rtl| -> Vec<u32> {
            let shaped = fonts.shape_in(request, text, Some(rtl));
            assert_eq!(&*shaped.text, text);
            shaped.runs.iter().flat_map(|run| &run.glyphs).map(|glyph| glyph.start).collect()
        };
        let mut request = ComputedStyle::default().font();
        assert_eq!(starts(&request, "aбc", false), [0, 1, 3]);
        assert_eq!(starts(&request, "a\u{2401}\u{2421}b", false), [0, 1, 4, 7]);
        // The last letter is on the left.
        assert_eq!(starts(&request, "דבר", true), [4, 2, 0]);
        assert_eq!(starts(&request, "דבר a", true), [7, 6, 4, 2, 0]);
        let mut options = FontOptions::default();
        options.features[FeatureGroup::Caps as usize].push((*b"smcp", 1));
        request.options = Some(options.into());
        assert_eq!(starts(&request, "Aßb", false), [0, 1, 1, 3]);
    }

    #[test]
    fn unseen_marks_need_no_font() {
        let has = |c: char| c == 'A' || c == '\u{301}';
        assert!(super::shows(&has, 'A', "\u{34f}"));
        assert!(super::shows(&has, 'A', "\u{34f}\u{301}\u{fe00}"));
        assert!(!super::shows(&has, 'A', "\u{302}"));
    }

    #[test]
    fn letters_stay_with_their_marks() {
        let fonts = Fonts::new();
        // As one letter or as two, it is the same.
        for text in ["e\u{301}a\u{302}\u{301}", "и\u{306}", "q\u{303}", "葛\u{e0100}", "1\u{fe0f}\u{20e3}"]
        {
            assert_eq!(shape(&fonts, "", text).runs.len(), 1, "{text}");
        }
        // Scripts are told apart even in one font.
        assert_eq!(shape(&fonts, "", "aбв").runs.len(), 2);
        assert_eq!(shape(&fonts, "", "a.1 b").runs.len(), 1);
    }

    #[test]
    fn selectors_choose_between_text_and_pictures() {
        let fonts = Fonts::new();
        if fonts.database.pictures(Default::default()).is_none() {
            return;
        }
        let is_picture = |text: &str| {
            let shaped = shape(&fonts, "", text);
            shaped.runs.iter().map(|run| family(&fonts, run.face).contains("Emoji")).collect::<Vec<_>>()
        };
        assert_eq!(is_picture("❤\u{fe0f}"), [true]);
        assert_eq!(is_picture("❤\u{fe0e}"), [false]);
        assert_eq!(is_picture("❤"), [false]);
        assert_eq!(is_picture("😀"), [true]);
        assert_eq!(is_picture("☝🏽"), [true]);
        assert_eq!(is_picture("1"), [false]);
        assert_eq!(is_picture("🤷\u{200d}♂"), [true]);
        assert_eq!(is_picture("🏴\u{e0067}\u{e0062}\u{e007f}"), [true]);
    }
}
