//! The fonts that scripts of a worker bring along, for text on their canvases.

use crate::embedder::FontState;
use spook_css::font::FontFace;
use spook_text::{FontData, Fonts, WebFace};
use std::rc::Rc;

/// Fonts in one worker. More are left out.
const MAX_FONTS: usize = 128;

#[derive(Default)]
pub struct WorkerFonts {
    /// All that were made, so that nothing loads twice.
    faces: Vec<Rc<WebFace>>,
    /// Those that text can use.
    current: Vec<Rc<WebFace>>,
}

impl WorkerFonts {
    fn face(&mut self, fonts: &Fonts, rule: &Rc<FontFace>) -> Option<Rc<WebFace>> {
        if let Some(face) = self.faces.iter().find(|face| Rc::ptr_eq(&face.rule, rule)) {
            return Some(face.clone());
        }
        if self.faces.len() >= MAX_FONTS {
            return None;
        }
        let face = fonts.web_face(rule.clone());
        self.faces.push(face.clone());
        Some(face)
    }

    /// Lets text use these, and no others.
    pub fn select(&mut self, fonts: &Fonts, rules: &[Rc<FontFace>]) {
        self.current = rules.iter().filter_map(|rule| self.face(fonts, rule)).collect();
        fonts.use_web_faces(&self.current, &[]);
    }

    /// Notes that a font is on its way.
    pub fn start(&mut self, fonts: &Fonts, rule: &Rc<FontFace>) {
        if let Some(face) = self.face(fonts, rule) {
            face.want();
            face.start();
        }
    }

    pub fn finish(&mut self, fonts: &Fonts, rule: &Rc<FontFace>, data: Option<FontData>) {
        if let Some(face) = self.face(fonts, rule) {
            face.finish(data);
            fonts.use_web_faces(&self.current, &[]);
        }
    }

    /// Puts another description in place of one, for the same font.
    pub fn change(&mut self, fonts: &Fonts, old: &Rc<FontFace>, new: &Rc<FontFace>) {
        let data = self.face(fonts, old).and_then(|face| face.data());
        if data.is_some() {
            self.finish(fonts, new, data);
        }
    }

    pub fn state(&mut self, fonts: &Fonts, rule: &Rc<FontFace>) -> FontState {
        match self.face(fonts, rule) {
            Some(face) if face.is_usable() => FontState::Loaded,
            Some(face) if face.is_loading() => FontState::Loading,
            Some(face) if face.is_unused() => FontState::Unloaded,
            _ => FontState::Failed,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.faces.iter().any(|face| face.is_loading())
    }
}
