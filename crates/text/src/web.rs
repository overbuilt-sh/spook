//! Fonts that a page brings along.

use crate::FontData;
use crate::database::{Look, stretch_distance, weight_distance};
use crate::fonts::look_of;
use spook_css::font::FontFace;
use spook_css::{FontFamily, FontRequest};
use std::cell::RefCell;
use std::rc::Rc;

/// A `@font-face` rule and what it loads.
pub struct WebFace {
    pub rule: Rc<FontFace>,
    /// Different for all faces that the same [`Fonts`](crate::Fonts) knows.
    pub(crate) id: usize,
    state: RefCell<State>,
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
        Self { rule, id, state: RefCell::new(State::Unused) }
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
    use crate::{Fonts, TextShaper};
    use spook_css::font::FontOptions;
    use spook_css::{ComputedStyle, FontFamily, FontRequest, StyleEngine, Viewport, parse_stylesheet};
    use std::rc::Rc;
    use std::sync::Arc;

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
    fn nothing_is_left_of_the_fonts_of_pages_that_are_gone() {
        let fonts = Fonts::new();
        let css = "@font-face { font-family: other; src: url(data:,) }";
        let viewport = Viewport::screen(100.0, 100.0);
        let named = |name: &str| FontRequest {
            families: [FontFamily::Named(name.to_owned())].into(),
            ..ComputedStyle::default().font()
        };
        let usual = fonts.shape(&named("none"), "word");
        let count = || {
            let cache = fonts.cache.borrow();
            (cache.selections.len(), cache.word_lists())
        };
        let (mut gone, mut counts) = (Vec::new(), Vec::new());
        for _ in 0..50 {
            let engine = StyleEngine::new([parse_stylesheet(css).into()]);
            let faces: Vec<_> =
                engine.font_faces(viewport).map(|rule| fonts.web_face(rule.clone())).collect();
            let data = fonts.database.first().and_then(|face| fonts.database.data(face));
            faces[0].finish(data);
            fonts.use_web_faces(&faces, &[]);
            fonts.shape(&named("other"), "word");
            gone.push(Rc::downgrade(&faces[0]));
            fonts.forget(&faces);
            counts.push(count());
        }
        assert_eq!(gone.iter().filter(|face| face.strong_count() > 0).count(), 0);
        assert_eq!(counts[0], counts[49]);
        // What needs none of them stays.
        assert!(Arc::ptr_eq(&usual, &fonts.shape(&named("none"), "word")));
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
}
