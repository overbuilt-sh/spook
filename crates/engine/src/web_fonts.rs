//! Loading the fonts of a page in the background, once some text needs them.

use crate::network::{Network, Signal, Workers};
use spook_bindings::FontState;
use spook_css::font::{FontFace, FontFeatureValues, FontPalette, FontSource};
use spook_css::{FontFamily, FontRequest, StyleEngine, Viewport};
use spook_net::policies::Destination;
use spook_net::{Credentials, Mode, Request, Url};
use spook_text::{FontData, Fonts, WebFace, chooses};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

/// Fonts loaded per page. More are left out.
const MAX_FONTS: usize = 128;
/// Rules for fonts per page. Services have one for every hundred letters of
/// Chinese or Japanese in each weight, and text needs few of them.
const MAX_RULES: usize = 2048;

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
    /// Which of the faces a rule has, by the rule that it keeps.
    of_rule: HashMap<*const FontFace, usize>,
    /// How many were asked for.
    loads: usize,
    palettes: Vec<Rc<FontPalette>>,
    feature_values: Vec<Rc<FontFeatureValues>>,
    pending: usize,
    network: Network,
    signal: Arc<Signal>,
    workers: Workers,
    sender: Sender<(usize, Option<FontData>)>,
    finished: Receiver<(usize, Option<FontData>)>,
    /// Counts fonts that can be used, and those that text no longer waits for.
    pub generation: u64,
    /// Families that text did without, so that it shows in other fonts.
    replaced: BTreeSet<String>,
    /// Whether scripts made other fonts since the last selection.
    is_stale: bool,
    news: News,
}

/// What is different about fonts.
#[derive(Default)]
pub struct News {
    /// Fonts that text can use from now on, or no longer waits for.
    faces: Vec<Rc<WebFace>>,
    /// Those for which there are other fonts to choose from.
    families: Vec<String>,
    /// Whether anything can look different.
    pub all: bool,
}

impl News {
    pub fn is_empty(&self) -> bool {
        !self.all && self.faces.is_empty() && self.families.is_empty()
    }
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
            of_rule: HashMap::new(),
            loads: 0,
            palettes: Vec::new(),
            feature_values: Vec::new(),
            pending: 0,
            network,
            signal,
            workers: Workers::default(),
            sender,
            finished,
            generation: 0,
            replaced: BTreeSet::new(),
            is_stale: false,
            news: News::default(),
        }
    }

    /// Makes those of a style sheet the only web fonts that text can use.
    /// `shows` tells whether text was seen that asks for a family.
    pub fn select(&mut self, styles: &StyleEngine, viewport: Viewport, shows: impl Fn(&str) -> bool) {
        self.is_stale = false;
        let rules: Vec<Rc<FontFace>> =
            styles.font_faces(viewport).chain(self.added.iter()).cloned().collect();
        let faces: Vec<Rc<WebFace>> = rules.iter().filter_map(|rule| self.face(rule)).collect();
        let palettes: Vec<Rc<FontPalette>> = styles.font_palettes(viewport).cloned().collect();
        self.news.all |= palettes.len() != self.palettes.len()
            || !palettes.iter().zip(&self.palettes).all(|(new, old)| Rc::ptr_eq(new, old));
        let values: Vec<Rc<FontFeatureValues>> = styles.font_feature_values(viewport).cloned().collect();
        self.news.all |= values.len() != self.feature_values.len()
            || !values.iter().zip(&self.feature_values).all(|(new, old)| Rc::ptr_eq(new, old));
        let is_same = faces.len() == self.current.len()
            && faces.iter().zip(&self.current).all(|(new, old)| Rc::ptr_eq(new, old));
        if !is_same {
            // Which of them comes last matters too.
            let names = faces.iter().chain(&self.current).map(|face| &face.rule.family);
            let names: BTreeSet<&String> = names.collect();
            let is_other = |name: &&String| {
                let of = |faces: &[Rc<WebFace>]| {
                    let own = faces.iter().filter(|face| face.rule.family == **name);
                    own.map(Rc::as_ptr).collect::<Vec<_>>()
                };
                of(&faces) != of(&self.current)
            };
            let others: Vec<String> = names.into_iter().filter(is_other).cloned().collect();
            for name in &others {
                let is_new = self.faces.iter().all(|face| face.rule.family != *name || !face.is_needed());
                if is_new && !self.replaced.contains(name) && shows(name) {
                    self.replaced.insert(name.clone());
                }
            }
            self.news.families.extend(others);
        }
        self.keep_shown();
        (self.current, self.palettes, self.feature_values) = (faces, palettes, values);
        self.activate();
    }

    /// Whether [`Self::select`] would find something else, though the style
    /// sheets are the same.
    pub fn is_stale(&self) -> bool {
        self.is_stale
    }

    /// What changed since the last time.
    pub fn take_news(&mut self) -> News {
        std::mem::take(&mut self.news)
    }

    /// Whether that is different for some text.
    pub fn affects(&self, news: &News, request: &FontRequest) -> bool {
        let is_other = |family: &FontFamily| match family {
            FontFamily::Named(name) => news.families.contains(&name.to_lowercase()),
            _ => false,
        };
        news.all || request.families.iter().any(is_other) || chooses(request, &self.current, &news.faces)
    }

    fn face(&mut self, rule: &Rc<FontFace>) -> Option<Rc<WebFace>> {
        let known = self.of_rule.get(&Rc::as_ptr(rule)).map(|index| &self.faces[*index]).or_else(|| {
            // The same description means the same, unless a script made it.
            let mut own = self.faces.iter().filter(|face| !self.given.contains_key(&Rc::as_ptr(&face.rule)));
            own.find(|face| face.rule == *rule).filter(|_| !self.given.contains_key(&Rc::as_ptr(rule)))
        });
        if let Some(face) = known {
            return Some(face.clone());
        }
        if self.faces.len() >= MAX_RULES {
            return None;
        }
        let face = self.fonts.web_face(rule.clone());
        self.of_rule.insert(Rc::as_ptr(rule), self.faces.len());
        self.faces.push(face.clone());
        Some(face)
    }

    fn give(&mut self, rule: &Rc<FontFace>) {
        if self.faces.len() < MAX_RULES && self.given.len() < MAX_RULES {
            self.given.insert(Rc::as_ptr(rule), rule.clone());
        }
    }

    /// Lets text use the fonts of scripts too.
    pub fn add(&mut self, rules: Vec<Rc<FontFace>>) {
        rules.iter().for_each(|rule| self.give(rule));
        self.added = rules;
        self.is_stale = true;
        self.generation += 1;
    }

    pub fn change(&mut self, old: &Rc<FontFace>, new: &Rc<FontFace>) {
        self.give(new);
        let (Some(from), Some(face)) = (self.face(old), self.face(new)) else { return };
        if let Some(data) = from.data() {
            face.finish(Some(data));
        } else if from.is_loading() {
            // Scripts wait for the font, whatever they change about it meanwhile.
            face.want();
            self.start();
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
                self.news.faces.push(face);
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
        self.fonts.use_feature_values(&self.feature_values);
    }

    /// Makes sure that text which shows in another font than it asks for does
    /// not disappear to wait for one that it did not need before.
    fn keep_shown(&mut self) {
        for face in &self.faces {
            if face.is_replaced() && !self.replaced.contains(&face.rule.family) {
                self.replaced.insert(face.rule.family.clone());
            }
        }
        if !self.replaced.is_empty() {
            let own = self.faces.iter().filter(|face| self.replaced.contains(&face.rule.family));
            own.for_each(|face| face.skip_hiding());
        }
    }

    /// Starts to load what text needed so far.
    pub fn start(&mut self) {
        self.keep_shown();
        for (index, face) in self.faces.iter().enumerate().filter(|(_, face)| face.start()) {
            self.pending += 1;
            self.loads += 1;
            if self.loads > MAX_FONTS {
                // Text must not wait for it.
                if self.sender.send((index, None)).is_ok() {
                    self.signal.wake();
                }
                continue;
            }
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
            let face = &self.faces[index];
            // Text shows in another font at once if this one does not come.
            if face.is_hiding() || data.is_some() && !face.is_late() {
                self.generation += 1;
                self.news.faces.push(face.clone());
            }
            face.finish(data);
        }
        let now = Instant::now();
        for face in self.faces.iter().filter(|face| face.turn(now)) {
            self.generation += 1;
            self.news.faces.push(face.clone());
        }
        self.keep_shown();
    }

    /// When text stops to wait for a font, or to accept it.
    pub fn due(&self) -> Option<Instant> {
        self.faces.iter().filter_map(|face| face.due()).min()
    }
}

/// The fonts that a picture brings with it, as it cannot load any.
pub struct OwnFonts {
    pub fonts: Rc<Fonts>,
    faces: Vec<Rc<WebFace>>,
}

impl OwnFonts {
    pub fn new(fonts: Rc<Fonts>, styles: &StyleEngine, viewport: Viewport) -> Self {
        let read = |source: &FontSource| match source {
            FontSource::Local(name) => Fonts::local(name),
            FontSource::Url(address) => {
                let url = Url::parse(address).ok().filter(|url| url.scheme() == "data")?;
                FontData::unpack(spook_net::read_data(&url).ok()?.body)
            }
        };
        let load = |rule: &Rc<FontFace>| {
            let face = fonts.web_face(rule.clone());
            let find = std::panic::AssertUnwindSafe(|| rule.sources.iter().find_map(read));
            face.finish(std::panic::catch_unwind(find).unwrap_or(None));
            face
        };
        let faces = styles.font_faces(viewport).take(MAX_FONTS).map(load).collect();
        Self { fonts, faces }
    }

    /// Lets text use them while `run` works.
    pub fn lend<T>(&self, run: impl FnOnce() -> T) -> T {
        self.fonts.with_web_faces(&self.faces, run)
    }
}

impl Drop for OwnFonts {
    fn drop(&mut self) {
        if !self.faces.is_empty() {
            self.fonts.forget(&self.faces);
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
