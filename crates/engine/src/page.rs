use crate::images::{Image, Images, Pictures};
use crate::loader::{self, Loaded};
use crate::paint::{self, Painting};
use spook_css::{StyleEngine, Viewport, parse_stylesheet_at};
use spook_dom::{Document, NodeId};
use spook_graphics::Rasterizer;
use spook_layout::{Fragment, LayoutTree, Picture, layout};
use spook_net::Url;
use spook_text::{Fonts, TextShaper};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// Documents kept for going back and forward without loading them again.
const MAX_KEPT: usize = 8;

/// Called from any thread when [`Page::poll`] has something to do.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct Page {
    fonts: Rc<Fonts>,
    rasterizer: Rasterizer,
    viewport: Viewport,
    waker: Option<Waker>,

    shown: Shown,
    scroll: f32,

    history: Vec<Entry>,
    /// Documents that history entries refer to, oldest first.
    kept: Vec<Shown>,
    next_id: u64,
    current: usize,
    loading: Option<Navigation>,
}

/// A document and everything derived from it.
struct Shown {
    id: u64,
    document: Document,
    styles: StyleEngine,
    url: Option<Url>,
    base: Option<Url>,
    title: String,
    images: Images,
    /// `None` when something changed since the last layout.
    frame: Option<Frame>,
}

struct Frame {
    tree: LayoutTree,
    painting: Painting,
}

struct Entry {
    url: Url,
    /// The [`Shown::id`] it was last shown with. Entries that only differ in
    /// their fragment share one.
    document: u64,
    scroll: f32,
}

struct Navigation {
    url: Url,
    kind: NavigationKind,
    started: Instant,
    result: Receiver<Loaded>,
}

#[derive(Clone, Copy)]
enum NavigationKind {
    New,
    /// To an existing history entry.
    Traverse(usize),
}

impl Page {
    /// Creates an empty page of the given size in CSS pixels.
    pub fn new(width: f32, height: f32) -> Self {
        Self::with_fonts(width, height, Rc::new(Fonts::new()))
    }

    fn with_fonts(width: f32, height: f32, fonts: Rc<Fonts>) -> Self {
        Self {
            fonts,
            rasterizer: Rasterizer::default(),
            viewport: Viewport { width, height },
            waker: None,
            shown: Shown::new(0, loader::parse("", None)),
            scroll: 0.0,
            history: Vec::new(),
            kept: Vec::new(),
            next_id: 1,
            current: 0,
            loading: None,
        }
    }

    /// Creates another page that shares this one's font caches.
    pub fn sibling(&self) -> Self {
        let mut page = Self::with_fonts(self.viewport.width, self.viewport.height, self.fonts.clone());
        page.waker.clone_from(&self.waker);
        page
    }

    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    // Loading.

    /// Shows `html` right away. Relative links resolve against `base`. External
    /// style sheets load before this returns.
    pub fn load_html(&mut self, html: &str, base: Option<Url>) {
        self.loading = None;
        self.show(loader::parse(html, base));
        self.scroll = 0.0;
    }

    /// Starts loading `url` on behalf of the user. The current document stays
    /// until [`Self::poll`] picks up the new one.
    pub fn navigate(&mut self, url: Url) {
        self.start(url, None, NavigationKind::New);
    }

    pub fn reload(&mut self) {
        if let Some(entry) = self.history.get(self.current) {
            self.start(entry.url.clone(), None, NavigationKind::Traverse(self.current));
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.current > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.current + 1 < self.history.len()
    }

    pub fn go_back(&mut self) {
        if self.can_go_back() {
            self.traverse(self.current - 1);
        }
    }

    pub fn go_forward(&mut self) {
        if self.can_go_forward() {
            self.traverse(self.current + 1);
        }
    }

    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    /// Where the navigation in progress is going, and for how long it has been.
    pub fn loading(&self) -> Option<(&Url, Duration)> {
        self.loading.as_ref().map(|n| (&n.url, n.started.elapsed()))
    }

    /// Abandons the navigation in progress.
    pub fn stop(&mut self) {
        self.loading = None;
    }

    fn traverse(&mut self, index: usize) {
        let Entry { url, document, scroll } = &self.history[index];
        let (document, scroll) = (*document, *scroll);
        let kept = self.kept.iter().position(|shown| shown.id == document);
        if document == self.shown.id || kept.is_some() {
            let url = url.clone();
            self.loading = None;
            self.save_scroll();
            if let Some(kept) = kept {
                let shown = self.kept.remove(kept);
                self.replace(shown);
            }
            self.shown.url = Some(url);
            self.current = index;
            self.scroll_to(scroll);
            return;
        }
        self.start(self.history[index].url.clone(), None, NavigationKind::Traverse(index));
    }

    fn start(&mut self, url: Url, initiator: Option<Url>, kind: NavigationKind) {
        // Replacing `loading` drops the old receiver, which cancels delivery.
        let (sender, result) = channel();
        let (target, waker) = (url.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let loaded = loader::load(&target, initiator.as_ref());
            if sender.send(loaded).is_ok()
                && let Some(waker) = waker
            {
                waker();
            }
        });
        self.loading = Some(Navigation { url, kind, started: Instant::now(), result });
    }

    /// Takes in finished background work. Returns true if the page changed and
    /// should be drawn again.
    pub fn poll(&mut self) -> bool {
        let changed = self.shown.images.poll();
        if changed {
            self.shown.frame = None;
        }
        let Some(navigation) = &self.loading else { return changed };
        let loaded = match navigation.result.try_recv() {
            Ok(loaded) => loaded,
            Err(TryRecvError::Empty) => return changed,
            Err(TryRecvError::Disconnected) => {
                self.loading = None;
                return true;
            }
        };
        self.finish(loaded);
        true
    }

    /// Waits for the navigation in progress and for pictures, for hosts without an event loop.
    pub fn wait(&mut self) {
        if let Some(navigation) = &self.loading {
            match navigation.result.recv() {
                Ok(loaded) => self.finish(loaded),
                Err(_) => self.loading = None,
            }
        }
        // Pictures are only asked for by a layout that needs them.
        self.frame();
        while self.shown.images.wait() {
            self.shown.frame = None;
            self.frame();
        }
    }

    fn finish(&mut self, mut loaded: Loaded) {
        let Some(navigation) = self.loading.take() else { return };
        // Redirects drop the fragment that was asked for.
        if let Some(url) = &mut loaded.url
            && url.fragment().is_none()
        {
            url.set_fragment(navigation.url.fragment());
        }
        let url = loaded.url.clone().unwrap_or(navigation.url);
        self.save_scroll();
        self.show(loaded);
        match navigation.kind {
            NavigationKind::New => {
                self.push_history(url);
                self.scroll = 0.0;
                self.scroll_to_fragment();
            }
            NavigationKind::Traverse(index) => {
                // Entries for other parts of this document now mean the new one.
                let old = self.history[index].document;
                for entry in self.history.iter_mut().filter(|e| e.document == old) {
                    entry.document = self.shown.id;
                }
                self.kept.retain(|shown| shown.id != old);
                self.current = index;
                let scroll = self.history[index].scroll;
                self.scroll_to(scroll);
            }
        }
    }

    fn push_history(&mut self, url: Url) {
        self.history.truncate(self.current + 1);
        self.history.push(Entry { url, document: self.shown.id, scroll: 0.0 });
        self.current = self.history.len() - 1;
    }

    fn save_scroll(&mut self) {
        if let Some(entry) = self.history.get_mut(self.current) {
            entry.scroll = self.scroll;
        }
    }

    fn show(&mut self, loaded: Loaded) {
        let shown = Shown::new(self.next_id, loaded);
        self.next_id += 1;
        self.replace(shown);
    }

    /// Shows a document, keeping the previous one if history may return to it.
    fn replace(&mut self, shown: Shown) {
        let old = std::mem::replace(&mut self.shown, shown);
        if self.history.iter().any(|entry| entry.document == old.id) {
            if self.kept.len() == MAX_KEPT {
                self.kept.remove(0);
            }
            self.kept.push(old);
        }
    }

    // State.

    pub fn url(&self) -> Option<&Url> {
        self.shown.url.as_ref()
    }

    /// The document's title, or an empty string.
    pub fn title(&self) -> &str {
        &self.shown.title
    }

    // Geometry. All in CSS pixels.

    pub fn resize(&mut self, width: f32, height: f32) {
        let viewport = Viewport { width, height };
        if viewport != self.viewport {
            self.viewport = viewport;
            self.shown.frame = None;
            self.kept.iter_mut().for_each(|shown| shown.frame = None);
            self.scroll_by(0.0);
        }
    }

    pub fn viewport_height(&self) -> f32 {
        self.viewport.height
    }

    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    /// Returns true if this moved the page.
    pub fn scroll_by(&mut self, delta: f32) -> bool {
        self.scroll_to(self.scroll + delta)
    }

    pub fn scroll_to(&mut self, position: f32) -> bool {
        let limit = (self.content_height() - self.viewport.height).max(0.0);
        let position = position.clamp(0.0, limit);
        std::mem::replace(&mut self.scroll, position) != position
    }

    pub fn content_height(&mut self) -> f32 {
        self.frame().tree.height
    }

    fn scroll_to_fragment(&mut self) {
        let Some(name) = self.shown.url.as_ref().and_then(|u| u.fragment()).map(str::to_owned) else {
            return;
        };
        let document = &self.shown.document;
        let target = document.descendants(document.root()).find(|n| {
            document.element(*n).is_some_and(|e| {
                e.attr("id") == Some(&name) || (e.name == "a" && e.attr("name") == Some(&name))
            })
        });
        let top = target.and_then(|target| find_top(self.frame().tree.root.as_ref()?, target, 0.0));
        if let Some(top) = top {
            self.scroll_to(top);
        } else if name.is_empty() || name == "top" {
            self.scroll_to(0.0);
        }
    }

    // Input. Points are relative to the viewport.

    /// The `id` attribute of the innermost element with one at a point.
    pub fn element_id_at(&mut self, x: f32, y: f32) -> Option<String> {
        let hit = self.hit(x, y)?;
        let document = &self.shown.document;
        std::iter::once(hit)
            .chain(document.ancestors(hit))
            .find_map(|n| document.element(n)?.attr("id").map(str::to_owned))
    }

    /// The target of the link at a point.
    pub fn link_at(&mut self, x: f32, y: f32) -> Option<Url> {
        let hit = self.hit(x, y)?;
        let document = &self.shown.document;
        let href = std::iter::once(hit)
            .chain(document.ancestors(hit))
            .find_map(|n| document.element(n).filter(|e| e.name == "a")?.attr("href"))?;
        loader::resolve(self.shown.base.as_ref(), href)
    }

    /// Follows the link at a point, if any. Returns whether there was one.
    pub fn click(&mut self, x: f32, y: f32) -> bool {
        let Some(target) = self.link_at(x, y) else { return false };
        let without_fragment = |url: &Url| {
            let mut url = url.clone();
            url.set_fragment(None);
            url
        };
        let same_page =
            self.shown.url.as_ref().is_some_and(|u| without_fragment(u) == without_fragment(&target));
        if same_page && target.fragment().is_some() {
            self.save_scroll();
            self.shown.url = Some(target.clone());
            self.push_history(target);
            self.scroll_to_fragment();
        } else if matches!(target.scheme(), "http" | "https" | "file") {
            self.start(target, self.shown.url.clone(), NavigationKind::New);
        }
        true
    }

    fn hit(&mut self, x: f32, y: f32) -> Option<NodeId> {
        let scroll = self.scroll;
        self.frame().painting.hits.find([x, y], scroll)
    }

    // Drawing.

    /// Draws the visible part of the page. `pixels` receives `width` by
    /// `height` opaque RGBA pixels with no padding between rows, and `scale` is
    /// the number of them per CSS pixel. Returns false, drawing nothing, if the
    /// buffer is not exactly that size.
    pub fn render(&mut self, pixels: &mut [u8], width: u32, height: u32, scale: f32) -> bool {
        self.frame();
        let Some(frame) = &self.shown.frame else { return false };
        self.rasterizer.draw(
            &frame.painting.list,
            &self.fonts,
            frame.painting.background,
            pixels,
            width,
            height,
            scale,
            [0.0, self.scroll],
        )
    }

    fn frame(&mut self) -> &Frame {
        let Shown { document, styles, frame, images, url, base, .. } = &mut self.shown;
        frame.get_or_insert_with(|| {
            let counter_styles = styles.counter_styles(self.viewport);
            let styles = styles.style(document, self.viewport, &|font, unit| self.fonts.unit(font, unit));
            let pictures = Pictures::new(document, images, |images, address| {
                let target = loader::resolve(base.as_ref(), address)?;
                images.get(&target, url.as_ref(), self.waker.as_ref())
            });
            let sizes = |picture: Picture| pictures.get(picture).as_ref().map(Image::natural_size);
            let tree = layout(document, &styles, &counter_styles, self.viewport, &*self.fonts, &sizes);
            let painting = paint::paint(document, &tree, self.viewport, &|picture| pictures.get(picture));
            Frame { tree, painting }
        })
    }
}

impl Shown {
    fn new(id: u64, loaded: Loaded) -> Self {
        let Loaded { url, document, stylesheets } = loaded;
        let sheets: Vec<_> = stylesheets
            .iter()
            .map(|style| {
                let absolute = |address: &str| Some(style.base.as_ref()?.join(address).ok()?.to_string());
                parse_stylesheet_at(&style.css, &absolute)
            })
            .collect();
        let find = |name: &str| {
            document
                .descendants(document.root())
                .find(|n| document.element(*n).is_some_and(|e| e.name == name))
        };
        let title = find("title")
            .map(|n| document.text_content(n))
            .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let base = find("base")
            .and_then(|n| document.element(n)?.attr("href"))
            .and_then(|href| loader::resolve(url.as_ref(), href))
            .or_else(|| url.clone());
        Self {
            id,
            document,
            styles: StyleEngine::new(&sheets),
            url,
            base,
            title,
            images: Images::default(),
            frame: None,
        }
    }
}

fn find_top(fragment: &Fragment, target: NodeId, offset: f32) -> Option<f32> {
    let top = offset + fragment.rect.y;
    if fragment.node == Some(target) {
        return Some(top);
    }
    fragment.children.iter().find_map(|child| find_top(child, target, top))
}
