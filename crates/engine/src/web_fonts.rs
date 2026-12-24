//! Loading the fonts of a page in the background, once some text needs them.

use crate::network::{Network, Signal, Workers};
use spook_bindings::FontState;
use spook_css::font::{FontFace, FontPalette, FontSource};
use spook_css::{StyleEngine, Viewport};
use spook_net::policies::Destination;
use spook_net::{Credentials, Mode, Request, Url};
use spook_text::{FontData, Fonts, WebFace};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Fonts loaded per page. More are left out.
const MAX_FONTS: usize = 128;

pub struct WebFonts {
    fonts: Rc<Fonts>,
    /// All that were ever used, so that nothing loads twice.
    faces: Vec<Rc<WebFace>>,
    /// Those that text can use now.
    current: Vec<Rc<WebFace>>,
    /// Those that scripts let text use.
    added: Vec<Rc<FontFace>>,
    /// All that scripts made.
    given: HashMap<*const FontFace, Rc<FontFace>>,
    palettes: Vec<Rc<FontPalette>>,
    pending: usize,
    network: Network,
    signal: Arc<Signal>,
    workers: Workers,
    sender: Sender<(usize, Option<FontData>)>,
    finished: Receiver<(usize, Option<FontData>)>,
    /// Counts fonts that can be used.
    pub generation: u64,
    /// Counts how often text got other ones to choose from.
    pub selections: u64,
}

impl WebFonts {
    pub fn new(fonts: Rc<Fonts>, network: Network, signal: Arc<Signal>) -> Self {
        let (sender, finished) = channel();
        Self {
            fonts,
            faces: Vec::new(),
            current: Vec::new(),
            added: Vec::new(),
            given: HashMap::new(),
            palettes: Vec::new(),
            pending: 0,
            network,
            signal,
            workers: Workers::default(),
            sender,
            finished,
            generation: 0,
            selections: 0,
        }
    }

    /// Makes those of a style sheet the only web fonts that text can use.
    /// Returns whether that changes anything.
    pub fn select(&mut self, styles: &StyleEngine, viewport: Viewport) -> bool {
        let rules: Vec<Rc<FontFace>> =
            styles.font_faces(viewport).chain(self.added.iter()).cloned().collect();
        let faces: Vec<Rc<WebFace>> = rules.iter().filter_map(|rule| self.face(rule)).collect();
        let palettes: Vec<Rc<FontPalette>> = styles.font_palettes(viewport).cloned().collect();
        let is_same = faces.len() == self.current.len()
            && palettes.len() == self.palettes.len()
            && faces.iter().zip(&self.current).all(|(new, old)| Rc::ptr_eq(new, old))
            && palettes.iter().zip(&self.palettes).all(|(new, old)| Rc::ptr_eq(new, old));
        (self.current, self.palettes) = (faces, palettes);
        self.selections += u64::from(!is_same);
        self.activate();
        !is_same
    }

    fn face(&mut self, rule: &Rc<FontFace>) -> Option<Rc<WebFace>> {
        let is_it = |face: &&Rc<WebFace>| Rc::ptr_eq(&face.rule, rule);
        let known = self.faces.iter().find(is_it).or_else(|| {
            // The same description means the same, unless a script made it.
            let mut own = self.faces.iter().filter(|face| !self.given.contains_key(&Rc::as_ptr(&face.rule)));
            own.find(|face| face.rule == *rule).filter(|_| !self.given.contains_key(&Rc::as_ptr(rule)))
        });
        if let Some(face) = known {
            return Some(face.clone());
        }
        if self.faces.len() >= MAX_FONTS {
            return None;
        }
        let face = self.fonts.web_face(rule.clone());
        self.faces.push(face.clone());
        Some(face)
    }

    fn give(&mut self, rule: &Rc<FontFace>) {
        if self.faces.len() < MAX_FONTS && self.given.len() < MAX_FONTS {
            self.given.insert(Rc::as_ptr(rule), rule.clone());
        }
    }

    /// Lets text use the fonts of scripts too.
    pub fn add(&mut self, rules: Vec<Rc<FontFace>>) {
        rules.iter().for_each(|rule| self.give(rule));
        self.added = rules;
        self.generation += 1;
    }

    pub fn change(&mut self, old: &Rc<FontFace>, new: &Rc<FontFace>) {
        self.give(new);
        let data = self.face(old).filter(|face| face.is_usable()).and_then(|face| face.data());
        if let (Some(data), Some(face)) = (data, self.face(new)) {
            face.finish(Some(data));
        }
    }

    pub fn load(&mut self, rule: &Rc<FontFace>, data: Option<Vec<u8>>) {
        if data.is_some() {
            self.give(rule);
        }
        let Some(face) = self.face(rule) else { return };
        match data {
            Some(data) => {
                let unpack = std::panic::AssertUnwindSafe(|| FontData::unpack(data));
                face.finish(std::panic::catch_unwind(unpack).unwrap_or(None));
                self.generation += 1;
            }
            None => {
                face.want();
                self.start();
            }
        }
    }

    pub fn state(&mut self, rule: &Rc<FontFace>) -> FontState {
        match self.face(rule) {
            Some(face) if face.is_usable() => FontState::Loaded,
            Some(face) if face.is_loading() => FontState::Loading,
            Some(face) if face.is_unused() => FontState::Unloaded,
            _ => FontState::Failed,
        }
    }

    /// Pages share their caches, so this has to come before any layout.
    pub fn activate(&self) {
        self.fonts.use_web_faces(&self.current, &self.palettes);
    }

    /// Starts to load what text needed so far.
    pub fn start(&mut self) {
        for (index, face) in self.faces.iter().enumerate().filter(|(_, face)| face.start()) {
            self.pending += 1;
            let sources = face.rule.sources.clone();
            let (network, signal, sender) = (self.network.clone(), self.signal.clone(), self.sender.clone());
            self.workers.run(move || {
                let load = || sources.iter().find_map(|source| load(source, &network));
                // A broken font must not keep the page waiting.
                let data = std::panic::catch_unwind(std::panic::AssertUnwindSafe(load)).unwrap_or(None);
                if sender.send((index, data)).is_ok() {
                    signal.wake();
                }
            });
        }
    }

    pub fn is_pending(&self) -> bool {
        self.pending > 0
    }

    /// Takes in what has loaded.
    pub fn poll(&mut self) {
        while let Ok((index, data)) = self.finished.try_recv() {
            self.pending -= 1;
            self.generation += u64::from(data.is_some());
            self.faces[index].finish(data);
        }
    }
}

impl Drop for WebFonts {
    fn drop(&mut self) {
        self.workers.clear();
        self.fonts.forget(&self.faces);
    }
}

fn load(source: &FontSource, network: &Network) -> Option<FontData> {
    match source {
        FontSource::Local(name) => Fonts::local(name),
        FontSource::Url(address) => {
            // Fonts of other sites only load if those agree.
            let request = Request {
                mode: Mode::Cors,
                credentials: Credentials::SameOrigin,
                destination: Destination::Font,
                ..network.request_of_style(Url::parse(address).ok()?)
            };
            let response = network.fetch_and_tell(request).ok()?;
            if response.status >= 400 { None } else { FontData::unpack(response.body) }
        }
    }
}
