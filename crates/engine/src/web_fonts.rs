//! Loading the fonts of a page in the background, once some text needs them.

use crate::network::{Network, Signal, Workers};
use spook_css::font::{FontPalette, FontSource};
use spook_css::{StyleEngine, Viewport};
use spook_net::policies::Destination;
use spook_net::{Credentials, Mode, Request, Url};
use spook_text::{FontData, Fonts, WebFace};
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
    palettes: Vec<Rc<FontPalette>>,
    pending: usize,
    client: Option<Url>,
    network: Network,
    signal: Arc<Signal>,
    workers: Workers,
    sender: Sender<(usize, Option<FontData>)>,
    finished: Receiver<(usize, Option<FontData>)>,
    /// Counts fonts that can be used.
    pub generation: u64,
}

impl WebFonts {
    pub fn new(fonts: Rc<Fonts>, client: Option<Url>, network: Network, signal: Arc<Signal>) -> Self {
        let (sender, finished) = channel();
        Self {
            fonts,
            faces: Vec::new(),
            current: Vec::new(),
            palettes: Vec::new(),
            pending: 0,
            client,
            network,
            signal,
            workers: Workers::default(),
            sender,
            finished,
            generation: 0,
        }
    }

    /// Makes those of a style sheet the only web fonts that text can use.
    pub fn select(&mut self, styles: &StyleEngine, viewport: Viewport) {
        self.current.clear();
        for rule in styles.font_faces(viewport) {
            let known = self.faces.iter().find(|face| Rc::ptr_eq(&face.rule, rule) || face.rule == *rule);
            if let Some(face) = known {
                self.current.push(face.clone());
            } else if self.faces.len() < MAX_FONTS {
                let face = self.fonts.web_face(rule.clone());
                self.faces.push(face.clone());
                self.current.push(face);
            }
        }
        self.palettes = styles.font_palettes(viewport).cloned().collect();
        self.activate();
    }

    /// Pages share their caches, so this has to come before any layout.
    pub fn activate(&self) {
        self.fonts.use_web_faces(&self.current, &self.palettes);
    }

    /// Starts to load what text needed so far.
    pub fn start(&mut self) {
        for (index, face) in self.faces.iter().enumerate().filter(|(_, face)| face.start()) {
            self.pending += 1;
            let (sources, client) = (face.rule.sources.clone(), self.client.clone());
            let (network, signal, sender) = (self.network.clone(), self.signal.clone(), self.sender.clone());
            self.workers.run(move || {
                let load = || sources.iter().find_map(|source| load(source, client.as_ref(), &network));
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

fn load(source: &FontSource, client: Option<&Url>, network: &Network) -> Option<FontData> {
    match source {
        FontSource::Local(name) => Fonts::local(name),
        FontSource::Url(address) => {
            // Fonts of other sites only load if those agree.
            let request = Request {
                mode: Mode::Cors,
                credentials: Credentials::SameOrigin,
                destination: Destination::Font,
                ..Request::get(Url::parse(address).ok()?, client.cloned())
            };
            let response = network.fetch(&request).ok()?;
            if response.status >= 400 { None } else { FontData::unpack(response.body) }
        }
    }
}
