//! Fonts that a page brings along.

use crate::database::{Look, stretch_distance, weight_distance};
use crate::fonts::look_of;
use crate::{FontData, Fonts};
use spook_css::font::{FontDisplay, FontFace, FontSource};
use spook_css::{FontFamily, FontRequest};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long text stays hidden for a font that it cannot do without.
const LONG: Duration = Duration::from_secs(3);
/// The same for one that it can do without.
const SHORT: Duration = Duration::from_millis(100);

/// A `@font-face` rule and what it loads.
pub struct WebFace {
    pub rule: Rc<FontFace>,
    /// Different for all faces that the same [`Fonts`](crate::Fonts) knows.
    pub(crate) id: usize,
    state: RefCell<State>,
    /// When text first needed it, which is when its periods start.
    needed: Cell<Option<Instant>>,
    period: Cell<Period>,
    /// Whether it was looked for among the installed fonts.
    is_sought: Cell<bool>,
}

/// <https://drafts.csswg.org/css-fonts/#font-display-timeline>
#[derive(Clone, Copy, PartialEq)]
enum Period {
    /// Text is hidden.
    Block,
    /// Text has another font.
    Swap,
    /// Text keeps the other font, even if this one still comes.
    Failure,
}

enum State {
    /// No text needed it yet.
    Unused,
    Wanted,
    Loading,
    /// `None` if none of its sources work.
    Done(Option<FontData>),
}

impl WebFace {
    pub(crate) fn new(rule: Rc<FontFace>, id: usize) -> Self {
        let period = if rule.display == FontDisplay::Swap { Period::Swap } else { Period::Block };
        let state = RefCell::new(State::Unused);
        Self {
            rule,
            id,
            state,
            needed: Cell::new(None),
            period: Cell::new(period),
            is_sought: Cell::new(false),
        }
    }

    /// Takes an installed font, if that comes first, before any text is laid
    /// out. Pages adjust such fonts to be as large as one that is on its way, so
    /// text would move twice if they came later.
    pub(crate) fn find_installed(&self) {
        let is_open = matches!(*self.state.borrow(), State::Unused | State::Wanted);
        if is_open
            && !self.is_sought.replace(true)
            && let Some(FontSource::Local(name)) = self.rule.sources.first()
            && let Some(data) = Fonts::local(name)
        {
            self.finish(Some(data));
        }
    }

    /// Asks for the font because there is text for it.
    pub(crate) fn need(&self) {
        if self.needed.get().is_none() {
            self.needed.set(Some(Instant::now()));
            self.want();
        }
    }

    /// When the period ends that the font is in, unless it comes before that.
    pub fn due(&self) -> Option<Instant> {
        if self.is_done() {
            return None;
        }
        let after = match (self.period.get(), self.rule.display) {
            (Period::Block, FontDisplay::Fallback | FontDisplay::Optional) => SHORT,
            (Period::Block, _) => LONG,
            (Period::Swap, FontDisplay::Fallback) => SHORT + LONG,
            _ => return None,
        };
        Some(self.needed.get()? + after)
    }

    /// Goes on to the period that it is in by now. Tells whether text shows that
    /// was hidden before.
    pub fn turn(&self, now: Instant) -> bool {
        let was_hiding = self.is_hiding();
        while self.due().is_some_and(|due| due <= now) {
            self.period.set(match self.period.get() {
                Period::Block if self.rule.display != FontDisplay::Optional => Period::Swap,
                _ => Period::Failure,
            });
        }
        was_hiding && !self.is_hiding()
    }

    /// Whether there was text for it.
    pub fn is_needed(&self) -> bool {
        self.needed.get().is_some()
    }

    /// Whether text that needed it shows in another font instead.
    pub fn is_replaced(&self) -> bool {
        self.needed.get().is_some() && !self.is_hiding() && (self.is_late() || !self.is_usable())
    }

    /// Does not hide text that will need it, as others of its family were too
    /// late already. What shows would disappear when it gets bold, for example.
    pub fn skip_hiding(&self) {
        if self.needed.get().is_none() && self.is_hiding() {
            let is_optional = self.rule.display == FontDisplay::Optional;
            self.period.set(if is_optional { Period::Failure } else { Period::Swap });
        }
    }

    /// Whether text waits for it unseen.
    pub fn is_hiding(&self) -> bool {
        self.period.get() == Period::Block && !self.is_done()
    }

    /// Whether it is too late for text to use it.
    pub fn is_late(&self) -> bool {
        self.period.get() == Period::Failure
    }

    /// Whether some text needs the font, which is only true once.
    pub fn start(&self) -> bool {
        let mut state = self.state.borrow_mut();
        let is_wanted = matches!(*state, State::Wanted);
        if is_wanted {
            *state = State::Loading;
        }
        is_wanted
    }

    pub fn finish(&self, data: Option<FontData>) {
        // It cannot be late for text that is not there yet.
        if self.needed.get().is_none() && self.is_late() {
            self.period.set(Period::Block);
        }
        *self.state.borrow_mut() = State::Done(data);
    }

    pub fn is_loading(&self) -> bool {
        matches!(*self.state.borrow(), State::Wanted | State::Loading)
    }

    pub fn is_unused(&self) -> bool {
        matches!(*self.state.borrow(), State::Unused)
    }

    pub fn is_usable(&self) -> bool {
        matches!(*self.state.borrow(), State::Done(Some(_)))
    }

    pub fn is_done(&self) -> bool {
        matches!(*self.state.borrow(), State::Done(_))
    }

    /// Asks for the font.
    pub fn want(&self) {
        let mut state = self.state.borrow_mut();
        if matches!(*state, State::Unused) {
            *state = State::Wanted;
        }
    }

    pub fn data(&self) -> Option<FontData> {
        match &*self.state.borrow() {
            State::Done(data) => data.clone(),
            _ => None,
        }
    }

    fn distance(&self, look: Look) -> impl Ord + use<> {
        let nearest = |range: Option<[u16; 2]>, normal: u16, wanted: u16| {
            range.map_or(normal, |[low, high]| wanted.clamp(low, high))
        };
        (
            stretch_distance(nearest(self.rule.stretch, 100, look.stretch), look.stretch),
            self.rule.style_distance(look.style),
            weight_distance(nearest(self.rule.weight, 400, look.weight), look.weight),
        )
    }
}

/// Whether text would use one of `news`, if it can choose from `faces`.
pub fn chooses(request: &FontRequest, faces: &[Rc<WebFace>], news: &[Rc<WebFace>]) -> bool {
    let is_new = |face: &Rc<WebFace>| news.iter().any(|new| Rc::ptr_eq(new, face));
    request.families.iter().any(|family| match family {
        FontFamily::Named(name) => select(faces, name, look_of(request)).any(is_new),
        _ => false,
    })
}

/// The faces of a family that fit best. Those for different characters go
/// together, and later rules win.
pub fn select<'a>(
    faces: &'a [Rc<WebFace>],
    family: &str,
    look: Look,
) -> impl Iterator<Item = &'a Rc<WebFace>> {
    let family = family.to_lowercase();
    let all = faces.iter().rev().filter(move |face| face.rule.family == family);
    let best = all.clone().map(|face| face.distance(look)).min();
    all.filter(move |face| Some(face.distance(look)) == best)
}

#[cfg(test)]
mod tests {
    use crate::fonts::look_of;
    use crate::{FaceId, FontData, Fonts, ShapedText, TextShaper};
    use spook_css::font::FontOptions;
    use spook_css::{ComputedStyle, FontFamily, FontRequest, StyleEngine, Viewport, parse_stylesheet};
    use std::rc::Rc;
    use std::sync::Arc;

    /// A font that has letters.
    fn usual(fonts: &Fonts) -> Option<FontData> {
        let look = look_of(&ComputedStyle::default().font());
        let face = fonts.database.select(&FontFamily::SansSerif, look).into_iter().next();
        fonts.database.data(face.or(fonts.database.first())?)
    }

    #[test]
    fn words_stay_when_other_fonts_come() {
        let css = "@font-face { font-family: other; src: url(data:,) }";
        let engine = StyleEngine::new([parse_stylesheet(css).into()]);
        let viewport = Viewport::screen(100.0, 100.0);
        let fonts = Fonts::new();
        let faces: Vec<_> = engine.font_faces(viewport).map(|rule| fonts.web_face(rule.clone())).collect();
        let request = ComputedStyle::default().font();
        let before = fonts.shape(&request, "word");
        fonts.use_web_faces(&faces, &[]);
        assert!(Arc::ptr_eq(&before, &fonts.shape(&request, "word")));
        faces[0].finish(None);
        fonts.use_web_faces(&faces, &[]);
        assert!(Arc::ptr_eq(&before, &fonts.shape(&request, "word")));
    }

    #[test]
    fn text_shows_once_the_time_of_its_font_is_over() {
        use super::{LONG, SHORT};
        use std::time::{Duration, Instant};
        let moment = Duration::from_millis(1);
        // How long text is hidden, and how long the font can still come.
        for (display, hidden, open) in [
            ("auto", Some(LONG), None),
            ("block", Some(LONG), None),
            ("swap", None, None),
            ("fallback", Some(SHORT), Some(SHORT + LONG)),
            ("optional", Some(SHORT), Some(SHORT)),
        ] {
            let fonts = Fonts::new();
            let css =
                format!("@font-face {{ font-family: other; src: url(data:,); font-display: {display} }}");
            let engine = StyleEngine::new([parse_stylesheet(&css).into()]);
            let viewport = Viewport::screen(100.0, 100.0);
            let faces: Vec<_> =
                engine.font_faces(viewport).map(|rule| fonts.web_face(rule.clone())).collect();
            let face = &faces[0];
            let request = FontRequest {
                families: [FontFamily::Named("other".into())].into(),
                ..ComputedStyle::default().font()
            };
            let hides = || {
                fonts.use_web_faces(&faces, &[]);
                let shaped = fonts.shape(&request, "word");
                assert_eq!(shaped.shown().runs.is_empty(), shaped.runs[0].hidden);
                shaped.runs[0].hidden
            };
            // No time runs before there is text.
            assert!(!face.turn(Instant::now() + 100 * LONG));
            assert!(face.due().is_none());
            assert_eq!(hides(), hidden.is_some(), "{display}");
            let needed = face.needed.get().unwrap();
            if let Some(hidden) = hidden {
                assert_eq!(face.due(), Some(needed + hidden));
                assert!(!face.turn(needed + hidden - moment) && hides(), "{display}");
                assert!(face.turn(needed + hidden) && !hides(), "{display}");
            }
            if let Some(open) = open {
                face.turn(needed + open - moment);
                assert_eq!(face.is_late(), display == "optional");
                face.turn(needed + open);
                assert!(face.is_late(), "{display}");
            }
            // The rest of the time it can take as long as it wants.
            face.turn(needed + 100 * LONG);
            assert!(face.due().is_none() && !hides(), "{display}");
            let before = fonts.shape(&request, "word").runs[0].face;
            face.finish(usual(&fonts));
            assert!(!hides());
            let is_used = fonts.shape(&request, "word").runs[0].face != before;
            assert_eq!(is_used, open.is_none(), "{display}");
            assert!(face.is_usable());
        }
    }

    #[test]
    fn installed_fonts_are_there_for_the_first_text() {
        let fonts = Fonts::new();
        let look = look_of(&ComputedStyle::default().font());
        let face = fonts.database.select(&FontFamily::SansSerif, look).into_iter().next();
        let Some(name) = face.map(|face| fonts.database.family(face)) else { return };
        let css = format!("@font-face {{ font-family: other; src: local('{name}'); size-adjust: 200% }}");
        let engine = StyleEngine::new([parse_stylesheet(&css).into()]);
        let viewport = Viewport::screen(100.0, 100.0);
        let faces: Vec<_> = engine.font_faces(viewport).map(|rule| fonts.web_face(rule.clone())).collect();
        fonts.use_web_faces(&faces, &[]);
        assert!(faces[0].is_unused());
        let request = FontRequest {
            families: [FontFamily::Named("other".into())].into(),
            ..ComputedStyle::default().font()
        };
        let shaped = fonts.shape(&request, "word");
        assert!(!shaped.runs[0].hidden && shaped.runs[0].scale == 2.0);
        assert!(faces[0].is_usable());
    }

    #[test]
    fn a_font_that_fails_shows_text_at_once() {
        let fonts = Fonts::new();
        let css = "@font-face { font-family: other; src: url(data:,); unicode-range: u+61 }";
        let engine = StyleEngine::new([parse_stylesheet(css).into()]);
        let viewport = Viewport::screen(100.0, 100.0);
        let faces: Vec<_> = engine.font_faces(viewport).map(|rule| fonts.web_face(rule.clone())).collect();
        let families = [FontFamily::Named("other".into()), FontFamily::SansSerif].into();
        let request = FontRequest { families, ..ComputedStyle::default().font() };
        let hides = |text: &str| {
            fonts.use_web_faces(&faces, &[]);
            fonts.shape(&request, text).runs.iter().any(|run| run.hidden)
        };
        // Letters that it is not for never wait.
        assert_eq!(["b", "a", "b a"].map(hides), [false, true, true]);
        faces[0].finish(None);
        assert_eq!(["b", "a", "b a"].map(hides), [false; 3]);
    }

    #[test]
    fn letters_wait_only_for_the_font_that_is_for_them() {
        // As from services that cut fonts into one for each script.
        let css = "@font-face { font-family: other; src: url(data:,); unicode-range: u+0-ff }
                   @font-face { font-family: other; src: url(data:,); unicode-range: u+100-17f }";
        let engine = StyleEngine::new([parse_stylesheet(css).into()]);
        let viewport = Viewport::screen(100.0, 100.0);
        let families = [FontFamily::Named("other".into()), FontFamily::SansSerif].into();
        let request = FontRequest { families, ..ComputedStyle::default().font() };
        // The places of the letters that show.
        let shown = |fonts: &Fonts, faces: &[_], text: &str| {
            fonts.use_web_faces(faces, &[]);
            let shaped = fonts.shape(&request, text);
            let all = shaped.runs.iter().flat_map(|run| &run.glyphs).count();
            assert_eq!(all, text.chars().count(), "{text}");
            let shown = shaped.shown();
            let glyphs = shown.runs.iter().flat_map(|run| &run.glyphs);
            glyphs.map(|glyph| glyph.start as usize).collect::<Vec<_>>()
        };
        // The first one takes too long, and that for other letters starts.
        let fonts = Fonts::new();
        let faces: Vec<_> = engine.font_faces(viewport).map(|rule| fonts.web_face(rule.clone())).collect();
        assert!(shown(&fonts, &faces, "ab").is_empty());
        assert!(faces[1].is_unused());
        let late = faces[0].due().unwrap();
        assert!(faces[0].turn(late));
        assert_eq!(shown(&fonts, &faces, "ab"), [0, 1]);
        assert_eq!(shown(&fonts, &faces, "a\u{142}b"), [0, 3]);
        assert_eq!(shown(&fonts, &faces, "a \u{142} b"), [0, 1, 5]);
        assert!(shown(&fonts, &faces, " \u{142}").is_empty());
        assert!(faces[1].is_loading());
        faces[1].finish(None);
        assert_eq!(shown(&fonts, &faces, "a\u{142}b"), [0, 1, 3]);
        // The same if it is there.
        let fonts = Fonts::new();
        let faces: Vec<_> = engine.font_faces(viewport).map(|rule| fonts.web_face(rule.clone())).collect();
        faces[0].finish(usual(&fonts));
        assert_eq!(shown(&fonts, &faces, "a\u{142}b"), [0, 3]);
    }

    #[test]
    fn nothing_is_left_of_the_fonts_of_pages_that_are_gone() {
        let fonts = Fonts::new();
        let css = "@font-face { font-family: other; src: url(data:,) }";
        let viewport = Viewport::screen(100.0, 100.0);
        let named = |name: &str| FontRequest {
            families: [FontFamily::Named(name.to_owned())].into(),
            ..ComputedStyle::default().font()
        };
        let shaped = fonts.shape(&named("none"), "word");
        let count = || {
            let cache = fonts.cache.borrow();
            (cache.selections.len(), cache.word_lists())
        };
        let (mut gone, mut counts) = (Vec::new(), Vec::new());
        for _ in 0..50 {
            let engine = StyleEngine::new([parse_stylesheet(css).into()]);
            let faces: Vec<_> =
                engine.font_faces(viewport).map(|rule| fonts.web_face(rule.clone())).collect();
            faces[0].finish(usual(&fonts));
            fonts.use_web_faces(&faces, &[]);
            fonts.shape(&named("other"), "word");
            gone.push(Rc::downgrade(&faces[0]));
            fonts.forget(&faces);
            counts.push(count());
        }
        assert_eq!(gone.iter().filter(|face| face.strong_count() > 0).count(), 0);
        assert_eq!(counts[0], counts[49]);
        // What needs none of them stays.
        assert!(Arc::ptr_eq(&shaped, &fonts.shape(&named("none"), "word")));
    }

    #[test]
    fn ways_to_choose_fonts_end_without_web_fonts() {
        let fonts = Fonts::new();
        let request = ComputedStyle::default().font();
        for count in 0..5000 {
            fonts.use_web_faces(&[], &[]);
            let options = FontOptions { variations: vec![(*b"wght", count)], ..FontOptions::default() };
            // Only the choice matters here, and not what it leads to.
            let families = [FontFamily::Named(format!("none {count}"))].into();
            let request = FontRequest { families, options: Some(options.into()), ..request.clone() };
            fonts.cache.borrow_mut().selection(fonts.database, &request);
        }
        assert!(fonts.cache.borrow().selections.len() < 2500);
        assert!(!fonts.shape(&request, "word").runs.is_empty());
    }

    #[test]
    fn large_fonts_go_before_there_are_many() {
        const MOST: usize = crate::fonts::MAX_FILE_BYTES;
        let fonts = Fonts::new();
        let engine = StyleEngine::new([parse_stylesheet(
            "@font-face { font-family: other; src: url(data:,) }",
        )
        .into()]);
        let request = FontRequest {
            families: [FontFamily::Named("other".into())].into(),
            ..ComputedStyle::default().font()
        };
        let font = usual(&fonts).unwrap();
        // As many as are too much twice. All of them are the same here, but
        // nobody knows that.
        let count = 2 * MOST / font.size() + 2;
        let (mut most, mut all) = (0, Vec::new());
        for _ in 0..count {
            let rules = engine.font_faces(Viewport::screen(100.0, 100.0));
            let faces: Vec<_> = rules.map(|rule| fonts.web_face(rule.clone())).collect();
            faces[0].finish(Some(font.clone()));
            fonts.use_web_faces(&faces, &[]);
            assert!(!fonts.shape(&request, "word").runs.is_empty());
            most = most.max(fonts.cache.borrow().file_bytes);
            all.extend(faces);
        }
        // Each choice can add its own font and those that every page has.
        assert!(most < MOST + 2 * font.size() + (16 << 20), "{most}");
        fonts.forget(&all);
        assert!(fonts.cache.borrow().file_bytes < MOST);
    }

    #[test]
    fn numbers_of_fonts_that_are_gone_find_no_others() {
        let fonts = Fonts::new();
        let css = "@font-face { font-family: other; src: url(data:,) }";
        let request = FontRequest {
            families: [FontFamily::Named("other".into())].into(),
            ..ComputedStyle::default().font()
        };
        let mut old: Vec<FaceId> = Vec::new();
        for _ in 0..20 {
            let engine = StyleEngine::new([parse_stylesheet(css).into()]);
            let faces: Vec<_> = engine
                .font_faces(Viewport::screen(100.0, 100.0))
                .map(|rule| fonts.web_face(rule.clone()))
                .collect();
            faces[0].finish(usual(&fonts));
            fonts.use_web_faces(&faces, &[]);
            let shaped = fonts.shape(&request, "word");
            let run = &shaped.runs[0];
            let (face, glyph) = (run.face, run.glyphs[0].id);
            assert!(fonts.outline(face, glyph).is_some());
            // The slot is the same each time, and what had it before is not found.
            for old in &old {
                assert_ne!(*old, face);
                assert_eq!(old.slot(), face.slot());
                assert!(fonts.outline(*old, glyph).is_none());
                assert!(fonts.cache.borrow().get(*old).is_none());
            }
            old.push(face);
            fonts.forget(&faces);
        }
    }

    #[test]
    fn fonts_stay_only_while_there_is_text_in_them() {
        let fonts = Fonts::new();
        let shape = |weight: u32| {
            fonts.use_web_faces(&[], &[]);
            let variations = vec![(*b"wght", (weight as f32 / 8.0).to_bits())];
            let options = FontOptions { variations, ..FontOptions::default() };
            fonts.shape(
                &FontRequest { options: Some(options.into()), ..ComputedStyle::default().font() },
                "word",
            )
        };
        let outline = |shaped: &ShapedText| {
            let run = &shaped.runs[0];
            fonts.outline(run.face, run.glyphs[0].id)
        };
        let kept: Vec<_> = (0..20).map(shape).collect();
        let before: Vec<_> = kept.iter().map(|shaped| outline(shaped)).collect();
        assert!(before.iter().all(Option::is_some));
        let gone = shape(100);
        let (face, glyph) = (gone.runs[0].face, gone.runs[0].glyphs[0].id);
        drop(gone);
        for weight in 0..5000 {
            shape(1000 + weight);
        }
        assert!(fonts.cache.borrow().loaded() < 1000);
        // What still has text looks as it did, and what has none is not another.
        assert!(kept.iter().map(|shaped| outline(shaped)).eq(before));
        assert!(fonts.outline(face, glyph).is_none());
        assert!(outline(&shape(100)).is_some());
    }
}
