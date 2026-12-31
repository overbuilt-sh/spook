//! The style sheets of a document: finding, loading and parsing them.

use crate::loader::{resolve, resolve_in};
use crate::network::{Network, Signal};
use crate::parsed::ParsedSheets;
use spook_bindings::{ImportedSheet, ScriptSheet, SheetRule};
use spook_css::font::FontFace;
use spook_css::registered::Registration;
use spook_css::{
    Owned, StyleEngine, Stylesheet, Viewport, imports, media_matches, namespace_rules, parse_stylesheet,
    supports, without_quirks,
};
use spook_dom::{Document, Namespace, NodeData, NodeId};
use spook_encoding::Encoding;
use spook_net::policies::{Destination, Inline, ReferrerPolicy};
use spook_net::{Credentials, Mode, Request, Response, ResponseKind, Url};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicIsize};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

/// Style sheets loaded for one element, with all that they import. More are
/// ignored.
const MAX_STYLESHEETS: isize = 64;
const MAX_IMPORT_DEPTH: usize = 8;

#[derive(Clone, PartialEq)]
pub struct StyleText {
    pub css: String,
    /// What addresses in there are relative to.
    pub base: Option<Url>,
    /// What it says to be from and how, if it is not part of the document.
    pub referrer: Option<(Url, ReferrerPolicy)>,
    /// Whether scripts of the page may see what it says.
    pub is_readable: bool,
}

/// What a `<style>` or `<link>` asks for.
#[derive(Clone, PartialEq)]
struct Source {
    content: Content,
    /// The address as it is written, if it is one.
    href: String,
    media: String,
    base: Option<Url>,
    nonce: String,
    integrity: String,
    cors: Option<Credentials>,
    referrer_policy: ReferrerPolicy,
    /// Whether the document is in quirks mode.
    is_lax: bool,
    /// The look of the page that it is part of, if only of one.
    title: String,
    /// Whether that is not the one that the page has at first.
    is_alternate: bool,
    /// Whether it applies whatever look the page has.
    is_enabled: bool,
    /// Whether it only applies once a script chooses it.
    is_off: bool,
}

#[derive(Clone, PartialEq)]
enum Content {
    Inline(String),
    External(Url),
}

/// A sheet whose text is there, or could not be loaded.
pub struct LoadedSheet {
    node: NodeId,
    around: Option<NodeId>,
    /// The shadow root that it is in, if any.
    shadow: Option<NodeId>,
    source: Source,
    loaded: Option<Loaded>,
}

/// The texts of a sheet and, before it, of those that it imports.
struct Loaded {
    /// Nothing if a server said that there is no such sheet.
    texts: Vec<StyleText>,
    imports: Arc<[Imported]>,
    /// Set for what came from elsewhere.
    main: Option<Main>,
    /// Whether all that it imports could be loaded, too.
    is_whole: bool,
}

/// A sheet as a server sent it, for scripts to look into.
#[derive(Clone)]
struct Main {
    css: Arc<str>,
    base: Option<Url>,
    referrer: Option<(Url, ReferrerPolicy)>,
    is_readable: bool,
    /// All texts, if the sheet is for certain media only. Pages change those to
    /// apply a sheet later than it loads.
    texts: Option<Arc<[StyleText]>>,
}

/// What came of an import, for scripts to look into.
struct Imported {
    /// Which of the imports of the sheet it is.
    index: usize,
    /// Which of the texts of the sheet are for it.
    texts: Range<usize>,
    /// The at-rules around it, the first of which is the innermost.
    wrappers: Vec<String>,
    /// What was there and at which address, if it could be loaded.
    found: Option<(Url, Main, Arc<[Imported]>)>,
}

/// The texts of a sheet, which is the last, and of those that it imports.
struct Gathered {
    texts: Vec<StyleText>,
    imports: Arc<[Imported]>,
}

/// What loading a sheet and those it imports needs.
#[derive(Clone)]
struct Loading {
    network: Network,
    /// The document's encoding.
    encoding: Encoding,
    /// Whether the document is in quirks mode.
    is_lax: bool,
    /// Whether what it loads can leave out some units because of that.
    has_quirks: bool,
    /// What the page is shown on, if it is not drawn before this is there.
    blocks_for: Option<Viewport>,
    /// How many more may be loaded for the same element.
    budget: Arc<AtomicIsize>,
    /// Whether one of them could not be loaded.
    has_failed: Arc<AtomicBool>,
}

impl Loading {
    fn fail<T>(&self) -> Option<T> {
        self.has_failed.store(true, Relaxed);
        None
    }
}

impl Gathered {
    /// The sheet itself.
    fn main(&self) -> Option<Main> {
        let StyleText { css, base, referrer, is_readable } = self.texts.last()?.clone();
        Some(Main { css: css.into(), base, referrer, is_readable, texts: None })
    }
}

impl Source {
    /// Whether it does not apply while the page has the look of this name.
    fn is_off_with(&self, preferred: &str) -> bool {
        let is_other = if self.title.is_empty() { self.is_alternate } else { self.title != preferred };
        is_other && !self.is_enabled
    }

    /// Whether an element still asks for the same, though maybe for other
    /// media. What addresses are relative to only counts when it asks, and not
    /// when scripts change the address of the page later.
    fn is_still(&self, now: &Self) -> bool {
        let content = match (&self.content, &now.content) {
            (Content::Inline(old), Content::Inline(new)) => old == new,
            (Content::External(_), Content::External(_)) => self.href == now.href,
            _ => false,
        };
        let rest = |s: &Self| (s.cors, s.referrer_policy, s.is_lax, s.is_alternate, s.is_enabled);
        let is_same = self.nonce == now.nonce && self.integrity == now.integrity;
        content && is_same && rest(self) == rest(now)
    }

    /// What is in a `<style>`, if the page may have that.
    fn own_text(&self, css: &str, loading: &Loading) -> Option<StyleText> {
        // The page itself reports this, and once is enough.
        let may = loading.network.policies.would_allow_inline(Inline::Style, &self.nonce, css);
        let (css, base) = (plain(css.to_owned(), self.is_lax), self.base.clone());
        may.then_some(StyleText { css, base, referrer: None, is_readable: true })
    }

    /// What applies until the sheets that a `<style>` imports are there.
    fn meanwhile(&self, loading: &Loading) -> Option<Loaded> {
        let Content::Inline(css) = &self.content else { return None };
        let texts = wrap(vec![self.own_text(css, loading)?], &[media_rule(&self.media)]);
        Some(Loaded { texts, imports: Arc::new([]), main: None, is_whole: true })
    }

    fn load(self, loading: &Loading) -> Option<Loaded> {
        let has_quirks = self.is_lax;
        let loading =
            &Loading { has_quirks, budget: budget(), has_failed: Arc::default(), ..loading.clone() };
        let mut main = None;
        let Gathered { texts, imports } = match &self.content {
            Content::Inline(css) => with_imports(self.own_text(css, loading)?, loading, &[]),
            Content::External(url) => {
                let request = Request {
                    mode: if self.cors.is_some() { Mode::Cors } else { Mode::NoCors },
                    credentials: self.cors.unwrap_or_default(),
                    nonce: self.nonce.clone(),
                    integrity: self.integrity.clone(),
                    referrer_policy: self.referrer_policy,
                    blocks_rendering: loading.blocks_for.is_some(),
                    can_wait: self.is_off,
                    ..loading.network.request(url.clone())
                };
                let loading = &Loading { is_lax: self.is_lax, ..loading.clone() };
                let found = match load_stylesheet(request, loading, &[]) {
                    Ok(found) => found,
                    Err(missing) => {
                        let (texts, imports) = (Vec::new(), Arc::new([]));
                        return missing.map(|main| Loaded {
                            texts,
                            imports,
                            main: Some(*main),
                            is_whole: false,
                        });
                    }
                };
                let texts = (!self.media.is_empty()).then(|| found.texts.as_slice().into());
                main = found.main().map(|main| Main { texts, ..main });
                found
            }
        };
        let is_whole = !loading.has_failed.load(Relaxed);
        Some(Loaded { texts: wrap(texts, &[media_rule(&self.media)]), imports, main, is_whole })
    }
}

/// A style sheet as it would be written for a page that is not in quirks mode.
fn plain(css: String, is_lax: bool) -> String {
    if is_lax && let Cow::Owned(plain) = without_quirks(&css) {
        return plain;
    }
    css
}

/// The style sheets a document asks for, in order.
fn find(document: &Document, root: NodeId, base: Option<&Url>, encoding: Encoding) -> Vec<(NodeId, Source)> {
    let mut found = Vec::new();
    let is_lax = document.kind(root).mode == spook_dom::Mode::Quirks;
    let nodes: Vec<NodeId> = match document.has_shadow_trees() {
        true => document.shadow_including_descendants(root),
        false => document.descendants(root).collect(),
    };
    let instruction = |node| Some((node, instruction(document, node, base, encoding)?));
    found.extend(document.children(root).filter_map(instruction));
    for node in nodes {
        let Some(element) = document.element(node) else { continue };
        let is_style = matches!(element.namespace, Namespace::Html | Namespace::Svg) && is_css(element);
        let content = match element.name.as_str() {
            "style" if is_style => Some(Content::Inline(document.text_content(node))),
            "link" if is_external(element) || is_alternate(element) => {
                let href = element.attr("href").filter(|href| !href.is_empty());
                href.and_then(|href| resolve_in(encoding, base, href)).map(Content::External)
            }
            _ => None,
        };
        if let Some(content) = content {
            let media = element.attr("media").unwrap_or("").to_owned();
            let attr = |name: &str| element.attr(name).unwrap_or("").to_owned();
            let source = Source {
                media,
                // Other sheets have an address of their own.
                base: base.filter(|_| matches!(content, Content::Inline(_))).cloned(),
                href: match content {
                    Content::Inline(_) => String::new(),
                    Content::External(_) => attr("href"),
                },
                content,
                nonce: element.nonce().to_owned(),
                integrity: attr("integrity"),
                cors: element.attr("crossorigin").map(spook_bindings::credentials),
                referrer_policy: ReferrerPolicy::from_name(&attr("referrerpolicy")).unwrap_or_default(),
                is_lax,
                // Shadow trees have no looks to choose from.
                title: if shadow_of(document, node).is_none() { attr("title") } else { String::new() },
                is_alternate: element.name == "link" && !is_external(element),
                is_enabled: element.extra.as_ref().is_some_and(|extra| extra.explicitly_enabled),
                is_off: false,
            };
            found.push((node, source));
        }
    }
    found
}

/// What an `<?xml-stylesheet?>` asks for: <https://www.w3.org/TR/xml-stylesheet/>
fn instruction(document: &Document, node: NodeId, base: Option<&Url>, encoding: Encoding) -> Option<Source> {
    let Some(NodeData::ProcessingInstruction { target, data }) = document.data(node) else { return None };
    if target != "xml-stylesheet" {
        return None;
    }
    // It is written like the attributes of an element.
    let parsed = spook_html::parse_xml(&format!("<a {data}/>"));
    let element = parsed.children(parsed.root()).find_map(|node| parsed.element(node))?;
    if !is_css(element) || element.attr("alternate") == Some("yes") {
        return None;
    }
    let href = element.attr("href").filter(|href| !href.starts_with('#'))?;
    Some(Source {
        content: Content::External(resolve_in(encoding, base, href)?),
        href: href.to_owned(),
        media: element.attr("media").unwrap_or("").to_owned(),
        base: base.cloned(),
        nonce: String::new(),
        integrity: String::new(),
        cors: None,
        referrer_policy: ReferrerPolicy::Unset,
        is_lax: false,
        title: element.attr("title").unwrap_or("").to_owned(),
        is_alternate: false,
        is_enabled: false,
        is_off: false,
    })
}

/// Finds out which sheets do not apply. `preferred` is the look of the page,
/// which the first sheet with a title decides:
/// <https://drafts.csswg.org/cssom/#add-a-css-style-sheet>
fn choose(sources: &mut [(NodeId, Source)], preferred: &mut String) {
    if preferred.is_empty() {
        let titled = sources.iter().filter(|(_, source)| !source.is_alternate && !source.title.is_empty());
        // Scripts can add several before anyone looks. The first one counts then,
        // wherever it is, and is usually the one that was made first.
        *preferred = titled.min_by_key(|(node, _)| *node).map_or_else(String::new, |(_, s)| s.title.clone());
    }
    for (_, source) in sources {
        source.is_off = source.is_off_with(preferred);
    }
}

/// The style sheets that are part of a document itself.
pub fn inline(document: &Document) -> Vec<Rc<Stylesheet>> {
    let mut sources = find(document, document.root(), None, Encoding::Utf8);
    choose(&mut sources, &mut String::new());
    let texts = sources.into_iter().filter(|(_, source)| !source.is_off).filter_map(|(_, source)| {
        let Content::Inline(css) = source.content else { return None };
        Some(wrap(
            vec![StyleText { css: plain(css, source.is_lax), base: None, referrer: None, is_readable: true }],
            &[media_rule(&source.media)],
        ))
    });
    texts.flatten().map(|text| parse_stylesheet(&text.css).into()).collect()
}

/// Loads all style sheets of a document at once.
pub fn gather(
    document: &Document,
    base: Option<&Url>,
    encoding: Encoding,
    network: &Network,
) -> Vec<LoadedSheet> {
    let loading = loading(network.clone(), encoding);
    let mut sources = find(document, document.root(), base, encoding);
    let order: Vec<NodeId> = sources.iter().map(|(node, _)| *node).collect();
    let mut all = Vec::new();
    // Without scripts, nobody chooses the others. They only have their turn if
    // none with the first title could be loaded.
    loop {
        let mut preferred = String::new();
        choose(&mut sources, &mut preferred);
        let (off, on): (Vec<_>, Vec<_>) = sources.into_iter().partition(|(_, source)| source.is_off);
        all.extend(gather_these(document, on, &loading));
        let is_there = |sheet: &LoadedSheet| {
            let is_loaded = sheet.loaded.as_ref().is_some_and(|loaded| !loaded.texts.is_empty());
            !sheet.source.title.is_empty() && is_loaded
        };
        if preferred.is_empty() || off.is_empty() || all.iter().any(is_there) {
            break;
        }
        sources = off;
    }
    all.sort_by_key(|sheet| order.iter().position(|node| *node == sheet.node));
    all
}

fn gather_these(document: &Document, sources: Vec<(NodeId, Source)>, loading: &Loading) -> Vec<LoadedSheet> {
    thread::scope(|scope| {
        let tasks: Vec<_> = sources
            .into_iter()
            .map(|(node, source)| {
                let wanted = source.clone();
                let texts = if matches!(source.content, Content::Inline(_)) {
                    Ok(wanted.load(loading))
                } else {
                    Err(thread::Builder::new().spawn_scoped(scope, move || wanted.load(loading)).ok())
                };
                (node, source, texts)
            })
            .collect();
        tasks
            .into_iter()
            .map(|(node, source, loaded)| {
                let loaded = loaded.unwrap_or_else(|task| task?.join().ok()?);
                let shadow = shadow_of(document, node);
                LoadedSheet { node, around: around(document, node), shadow, source, loaded }
            })
            .collect()
    })
}

/// Whether a `<link>` asks for a style sheet.
pub fn is_external(element: &spook_dom::Element) -> bool {
    is_stylesheet(element) && !has_rel(element, "alternate")
}

/// Whether it asks for one that the page can also look like. That needs a name.
fn is_alternate(element: &spook_dom::Element) -> bool {
    let has_name = element.attr("title").is_some_and(|title| !title.is_empty());
    has_name && is_stylesheet(element) && has_rel(element, "alternate")
}

enum State {
    Loading(Receiver<Option<Loaded>>),
    Ready {
        rules: Rc<[Rc<Stylesheet>]>,
        imports: Arc<[Imported]>,
        main: Option<Box<Main>>,
        is_whole: bool,
    },
    /// Scripts see an empty sheet if a server said that there is no such one.
    Failed(Option<Box<Main>>),
}

struct Sheet {
    node: NodeId,
    /// The element that it is in.
    around: Option<NodeId>,
    shadow: Option<NodeId>,
    source: Source,
    state: State,
    /// Once a script has asked for it.
    script: Option<Rc<ScriptSheet>>,
    /// What applies until this is there: what the same link asked for before, or
    /// a `<style>` without what it imports.
    former: Option<Box<Sheet>>,
    /// Whether what is in the element changed, even if it says the same.
    is_stale: bool,
    /// Whether the parser made the element. Its scripts wait for such sheets.
    is_parsed: bool,
}

impl Sheet {
    fn new(node: NodeId, around: Option<NodeId>, shadow: Option<NodeId>, source: Source) -> Self {
        let (state, script, former) = (State::Failed(None), None, None);
        Self { node, around, shadow, source, state, script, former, is_stale: false, is_parsed: true }
    }

    fn is_loading(&self) -> bool {
        matches!(self.state, State::Loading(_))
    }

    /// Whether it is there but for what it imports.
    fn is_importing(&self) -> bool {
        let is_style = matches!(self.source.content, Content::Inline(_));
        is_style && self.is_loading() && self.former.is_some()
    }

    fn has_script(&self, script: &Rc<ScriptSheet>) -> bool {
        let mut known = self.script.iter().chain(self.former.iter().filter_map(|f| f.script.as_ref()));
        known.any(|known| Rc::ptr_eq(known, script))
    }

    /// The one that the page has now.
    fn shown(&self) -> &Self {
        self.former.as_deref().filter(|_| self.is_loading()).unwrap_or(self)
    }

    /// What applies, if it is there.
    fn rules(&self) -> Option<Rc<[Rc<Stylesheet>]>> {
        let sheet = self.shown();
        let rules = match &sheet.state {
            State::Ready { rules, .. } => Some(rules),
            State::Failed(Some(_)) => None,
            _ => return None,
        };
        match &sheet.script {
            Some(script) if script.is_changed() => Some(script.parsed()),
            _ if sheet.source.is_off => None,
            _ => rules.cloned(),
        }
    }
}

/// An import that a script added.
struct Importing {
    rule: Rc<SheetRule>,
    /// The sheet that it is in, and those that import that one.
    around: Vec<Rc<ScriptSheet>>,
    result: Receiver<Gathered>,
}

/// The shadow root that a sheet is in, the element that it is in, and its rules.
type Placed = (Option<NodeId>, Option<NodeId>, Rc<[Rc<Stylesheet>]>);

/// The element that one is in.
fn around(document: &Document, node: NodeId) -> Option<NodeId> {
    document.parent(node).filter(|around| document.element(*around).is_some())
}

/// The sheets of a document that is shown, which scripts may change.
pub struct Sheets {
    sheets: Vec<Sheet>,
    importing: Vec<Importing>,
    /// Those that scripts gave to a document or a shadow root.
    adopted: Vec<(NodeId, Vec<Rc<ScriptSheet>>)>,
    /// The custom properties that scripts registered.
    registrations: Vec<Rc<Registration>>,
    /// The title of the sheets that apply, besides those without one.
    preferred: String,
    /// Whether one of those was there. Until then others can take their place.
    is_settled: bool,
    /// Whether sheets that do not apply can be missing, which only matter to
    /// scripts.
    is_partial: bool,
    /// Whether one of the parser arrived since somebody asked.
    has_arrived: bool,
    loading: Loading,
    signal: Arc<Signal>,
    parsed: Rc<ParsedSheets>,
    engine: Option<Rc<StyleEngine>>,
    /// Whether that has all the sheets as they are now.
    is_current: bool,
    /// Counts changes to what applies.
    pub generation: u64,
}

impl Sheets {
    pub fn new(
        loaded: Vec<LoadedSheet>,
        encoding: Encoding,
        network: Network,
        signal: Arc<Signal>,
        parsed: Rc<ParsedSheets>,
    ) -> Self {
        let titled = || loaded.iter().filter(|sheet| !sheet.source.title.is_empty());
        let first = titled().find(|sheet| sheet.loaded.is_some()).or_else(|| titled().next());
        let preferred = first.map(|sheet| sheet.source.title.clone()).unwrap_or_default();
        let sheets = loaded
            .into_iter()
            .map(|LoadedSheet { node, around, shadow, source, loaded }| Sheet {
                state: ready(loaded, &network, &parsed),
                ..Sheet::new(node, around, shadow, source)
            })
            .collect();
        Self {
            sheets,
            importing: Vec::new(),
            adopted: Vec::new(),
            registrations: Vec::new(),
            preferred,
            is_settled: false,
            is_partial: true,
            has_arrived: false,
            loading: loading(network, encoding),
            signal,
            parsed,
            engine: None,
            is_current: false,
            generation: 0,
        }
    }

    /// A script looks at the sheets. Returns whether some can be missing.
    pub fn complete(&mut self) -> bool {
        std::mem::take(&mut self.is_partial)
    }

    /// Whether a sheet that the page waits for arrived since the last time.
    pub fn take_arrived(&mut self) -> bool {
        std::mem::take(&mut self.has_arrived)
    }

    /// The document has another encoding than it seemed to.
    pub fn set_encoding(&mut self, encoding: Encoding) {
        self.loading.encoding = encoding;
        self.engine = None;
        self.is_current = false;
    }

    /// Finds out what the document asks for now, and starts to load what is new.
    pub fn update(
        &mut self,
        document: &Document,
        root: NodeId,
        base: Option<&Url>,
        viewport: impl Fn() -> Viewport,
    ) {
        let mut old = std::mem::take(&mut self.sheets);
        let mut changed = false;
        let mut sources = find(document, root, base, self.loading.encoding);
        choose(&mut sources, &mut self.preferred);
        for (node, source) in sources {
            let shadow = shadow_of(document, node);
            let is_still = |sheet: &Sheet| {
                let is_it = (sheet.node, sheet.shadow) == (node, shadow) && !sheet.is_stale;
                is_it && sheet.source.is_still(&source)
            };
            let around = around(document, node);
            let extra = document.element(node).map(|element| element.extra.as_deref());
            let is_parsed = extra.is_none_or(|extra| extra.is_some_and(|extra| extra.parser_inserted));
            let known = old.iter().position(is_still);
            // For other media it is the same sheet, with all that scripts did.
            let script = known.and_then(|known| old[known].script.clone());
            if let Some(known) = known.filter(|known| old[*known].source.media == source.media) {
                let sheet = old.remove(known);
                changed |= known != 0 || sheet.around != around;
                self.sheets.push(Sheet { around, ..sheet });
                continue;
            }
            // Many shadow trees have the same style sheet.
            let twin = self.sheets.iter().filter(|_| shadow.is_some()).find_map(|sheet| match &sheet.state {
                State::Ready { rules, imports, main, is_whole } if sheet.source == source => {
                    let (rules, imports, main) = (rules.clone(), imports.clone(), main.clone());
                    Some(State::Ready { rules, imports, main, is_whole: *is_whole })
                }
                _ => None,
            });
            if let Some(state) = twin {
                changed = true;
                self.sheets.push(Sheet { state, is_parsed, ..Sheet::new(node, around, shadow, source) });
                continue;
            }
            // Nor does it load again if it is only for other media now.
            let known = old.iter().find_map(|sheet| match &sheet.state {
                State::Ready { main: Some(main), imports, is_whole, .. } if is_still(sheet) => {
                    let texts = wrap(main.texts.as_ref()?.to_vec(), &[media_rule(&source.media)]);
                    let (imports, main) = (imports.clone(), Some((**main).clone()));
                    Some(Loaded { texts, imports, main, is_whole: *is_whole })
                }
                _ => None,
            });
            if let Some(loaded) = known {
                changed = true;
                let state = ready(Some(loaded), &self.loading.network, &self.parsed);
                script.iter().for_each(|script| script.follow(&source.media));
                self.sheets.push(Sheet {
                    state,
                    script,
                    is_parsed,
                    ..Sheet::new(node, around, shadow, source)
                });
                continue;
            }
            let is_quick = matches!(&source.content, Content::Inline(css) if imports(css).is_empty());
            let script = script.filter(|_| is_quick);
            // Pages must not lose their look while a link loads something else.
            let is_link = matches!(source.content, Content::External(_));
            let is_former = |sheet: &Sheet| is_link && (sheet.node, sheet.shadow) == (node, shadow);
            let former = match old.iter().position(|sheet| is_former(sheet) && !is_still(sheet)) {
                Some(at) => {
                    changed |= at != 0;
                    let sheet = old.remove(at);
                    match sheet.state {
                        State::Loading(_) => sheet.former.map(|former| *former),
                        State::Ready { .. } => Some(sheet),
                        State::Failed(_) => None,
                    }
                }
                None => None,
            };
            let state = if is_quick {
                changed = true;
                script.iter().for_each(|script| script.follow(&source.media));
                ready(source.clone().load(&self.loading), &self.loading.network, &self.parsed)
            } else {
                let (sender, result) = channel();
                let (source, signal) = (source.clone(), self.signal.clone());
                let blocks_for = spook_bindings::blocks_rendering(document, node)
                    .then(&viewport)
                    .filter(|viewport| !source.is_off && media_matches(&source.media, *viewport));
                let loading = Loading { blocks_for, ..self.loading.clone() };
                let task = move || {
                    if sender.send(source.load(&loading)).is_ok() {
                        signal.wake();
                    }
                };
                match thread::Builder::new().spawn(task) {
                    Ok(_) => State::Loading(result),
                    Err(_) => State::Failed(None),
                }
            };
            // The page has the rules of a `<style>` before those it imports.
            let meanwhile = || {
                let state = ready(source.meanwhile(&self.loading), &self.loading.network, &self.parsed);
                let is_there = matches!(state, State::Ready { .. });
                is_there.then(|| Sheet { state, ..Sheet::new(node, around, shadow, source.clone()) })
            };
            let former = if is_quick || is_link { former } else { meanwhile() };
            changed |= former.is_some() && !is_link;
            let former = former.map(Box::new);
            self.sheets.push(Sheet {
                state,
                script,
                former,
                is_parsed,
                ..Sheet::new(node, around, shadow, source)
            });
        }
        self.adopted.retain(|(root, _)| document.contains(*root));
        changed |= self.settle();
        if changed || !old.is_empty() {
            self.changed();
        }
    }

    fn changed(&mut self) {
        self.is_current = false;
        self.generation += 1;
    }

    /// Takes in what has loaded.
    pub fn poll(&mut self) {
        let mut changed = false;
        for sheet in &mut self.sheets {
            if let State::Loading(result) = &sheet.state {
                sheet.state = match result.try_recv() {
                    Ok(loaded) => ready(loaded, &self.loading.network, &self.parsed),
                    Err(TryRecvError::Empty) => continue,
                    Err(TryRecvError::Disconnected) => State::Failed(None),
                };
                let former =
                    sheet.former.take().filter(|_| !matches!(sheet.source.content, Content::External(_)));
                // Scripts keep the sheet that they got before.
                if let State::Ready { rules, imports, .. } = &sheet.state
                    && let Some(script) = former.and_then(|former| former.script)
                {
                    script.arrive(for_scripts(imports, rules));
                    sheet.script = Some(script);
                }
                self.has_arrived |= sheet.is_parsed;
                changed = true;
            }
        }
        changed |= self.poll_imports();
        if changed {
            self.settle();
            self.changed();
        }
    }

    /// Takes in what scripts asked for with a rule. Returns whether there was any.
    fn poll_imports(&mut self) -> bool {
        let mut changed = false;
        for import in std::mem::take(&mut self.importing) {
            let Gathered { mut texts, imports } = match import.result.try_recv() {
                Ok(gathered) => gathered,
                Err(TryRecvError::Empty) => {
                    self.importing.push(import);
                    continue;
                }
                Err(TryRecvError::Disconnected) => continue,
            };
            let Some(page) = import.around.last().filter(|page| self.is_used(page)) else { continue };
            // The last is the import itself.
            texts.pop();
            let texts = wrap(texts, &[media_rule(&page.first_media)]);
            let rules: Vec<_> =
                texts.iter().map(|text| self.parsed.parse(text, &self.loading.network)).collect();
            let Some(imported) = for_scripts(&imports, &rules).pop() else { continue };
            // What is around an inner sheet is only known along with its rules.
            if imported.sheet.is_none() && import.around.len() > 1 {
                continue;
            }
            _ = import.rule.imported.set(imported);
            import.around.iter().for_each(|sheet| sheet.touch());
            changed = true;
        }
        changed
    }

    /// Loads what a rule imports that a script added. The page stays as it is
    /// until that is there.
    pub fn import(&mut self, around: Vec<Rc<ScriptSheet>>, rule: &Rc<SheetRule>) {
        let (Some(sheet), Some(page)) = (around.first(), around.last()) else { return };
        if !self.is_used(page) {
            return;
        }
        let (base, referrer) = (sheet.base.clone(), sheet.referrer.clone());
        let style = StyleText { css: rule.text(), base, referrer, is_readable: true };
        let addresses: Vec<Url> = around.iter().rev().filter_map(|sheet| sheet.address.clone()).collect();
        let loading = Loading { budget: budget(), has_failed: Arc::default(), ..self.loading.clone() };
        let (sender, result) = channel();
        let signal = self.signal.clone();
        let task = move || {
            if sender.send(with_imports(style, &loading, &addresses)).is_ok() {
                signal.wake();
            }
        };
        if thread::Builder::new().spawn(task).is_ok() {
            self.importing.push(Importing { rule: rule.clone(), around, result });
        }
    }

    /// Lets the next title decide what applies if all sheets of the first one
    /// could not be loaded or are gone before they were, as those were never
    /// added to the page. Returns whether that changed something.
    fn settle(&mut self) -> bool {
        if self.is_settled || self.preferred.is_empty() {
            return false;
        }
        let mut own = self.sheets.iter().filter(|sheet| sheet.source.title == self.preferred);
        self.is_settled = own.clone().any(|sheet| matches!(sheet.state, State::Ready { .. }));
        if self.is_settled || own.any(Sheet::is_loading) {
            return false;
        }
        let can_decide = |sheet: &&Sheet| {
            let Source { title, is_alternate, .. } = &sheet.source;
            !title.is_empty() && !is_alternate && !matches!(sheet.state, State::Failed(_))
        };
        let Some(next) = self.sheets.iter().find(can_decide) else { return false };
        self.preferred = next.source.title.clone();
        self.is_settled = matches!(next.state, State::Ready { .. });
        let all = self.sheets.iter_mut().flat_map(|sheet| {
            let Sheet { source, script, former, .. } = sheet;
            let former = former.as_deref_mut().map(|former| (&mut former.source, &former.script));
            std::iter::once((source, &*script)).chain(former)
        });
        for (source, script) in all {
            let is_off = source.is_off_with(&self.preferred);
            if std::mem::replace(&mut source.is_off, is_off) != is_off
                && let Some(script) = script
            {
                script.disable(is_off);
            }
        }
        true
    }

    /// Whether any sheet that applies is on its way. The page can be seen before
    /// what the `<style>` of a script imports.
    pub fn is_pending(&self, viewport: impl FnOnce() -> Viewport) -> bool {
        self.has_loading(viewport, |sheet| sheet.is_parsed || !sheet.is_importing())
    }

    /// Whether anything is that those of scripts import.
    pub fn is_importing(&self, viewport: impl FnOnce() -> Viewport) -> bool {
        !self.importing.is_empty() || self.has_loading(viewport, Sheet::is_importing)
    }

    /// Whether one is that scripts of the parser wait for:
    /// <https://html.spec.whatwg.org/multipage/semantics.html#contributes-a-script-blocking-style-sheet>
    pub fn holds_scripts(&self, viewport: impl FnOnce() -> Viewport) -> bool {
        self.has_loading(viewport, |sheet| sheet.is_parsed)
    }

    fn has_loading(&self, viewport: impl FnOnce() -> Viewport, counts: impl Fn(&Sheet) -> bool) -> bool {
        let is_loading = |s: &&Sheet| s.is_loading() && !s.source.is_off && counts(s);
        let mut loading = self.sheets.iter().filter(is_loading).peekable();
        if loading.peek().is_none() {
            return false;
        }
        let viewport = viewport();
        loading.any(|sheet| media_matches(&sheet.source.media, viewport))
    }

    pub fn state(&self, node: NodeId) -> Option<bool> {
        match self.sheets.iter().find(|sheet| sheet.node == node).map(|sheet| &sheet.state) {
            Some(State::Loading(_)) => None,
            Some(State::Failed(_)) => Some(false),
            Some(State::Ready { is_whole, .. }) => Some(*is_whole),
            // Those that are of another kind have nothing to wait for.
            None => Some(true),
        }
    }

    /// A sheet for scripts to look into and change.
    pub fn script(&mut self, node: NodeId) -> Option<Rc<ScriptSheet>> {
        let sheet = self.sheets.iter_mut().find(|sheet| sheet.node == node)?;
        let sheet = if sheet.is_loading() { sheet.former.as_deref_mut()? } else { sheet };
        let (rules, imports, main): (&[_], &[_], _) = match &sheet.state {
            State::Ready { rules, imports, main, .. } => (rules, imports, main.as_deref()),
            State::Failed(Some(main)) => (&[], &[], Some(&**main)),
            _ => return None,
        };
        let make = || {
            let source = &sheet.source;
            let (text, base, address) = match &source.content {
                Content::Inline(css) if source.is_lax => (without_quirks(css), source.base.clone(), None),
                Content::Inline(css) => (css.into(), source.base.clone(), None),
                Content::External(url) => {
                    let base = main.and_then(|main| main.base.clone());
                    (main.map_or("", |main| &main.css).into(), base, Some(url.clone()))
                }
            };
            let is_readable = main.as_ref().is_none_or(|main| main.is_readable);
            let referrer = main.as_ref().and_then(|main| main.referrer.clone());
            let imported = for_scripts(imports, rules);
            let media = source.media.clone();
            let script =
                ScriptSheet::loaded(text.into(), media, base, address, referrer, is_readable, imported);
            if source.is_off {
                script.disable(true);
            }
            script
        };
        Some(sheet.script.get_or_insert_with(make).clone())
    }

    /// The elements in a tree that have a sheet.
    pub fn nodes(&self, shadow: Option<NodeId>) -> Vec<NodeId> {
        let has_sheet = |sheet: &&Sheet| {
            sheet.shadow == shadow
                && matches!(sheet.shown().state, State::Ready { .. } | State::Failed(Some(_)))
        };
        self.sheets.iter().filter(has_sheet).map(|sheet| sheet.node).collect()
    }

    /// What is in a `<style>` changed, so it gets another sheet.
    pub fn renew(&mut self, node: NodeId) {
        self.sheets.iter_mut().filter(|sheet| sheet.node == node).for_each(|sheet| sheet.is_stale = true);
    }

    pub fn rules_changed(&mut self, script: &Rc<ScriptSheet>) {
        if self.is_used(script) {
            self.changed();
        }
    }

    fn is_used(&self, script: &Rc<ScriptSheet>) -> bool {
        let is_it = |other: &Rc<ScriptSheet>| Rc::ptr_eq(script, other);
        self.sheets.iter().any(|sheet| sheet.has_script(script))
            || self.adopted.iter().any(|(_, sheets)| sheets.iter().any(is_it))
    }

    /// Registers a custom property for a script, unless one did that already.
    pub fn register(&mut self, registration: Registration) -> bool {
        if self.registrations.iter().any(|known| known.name == registration.name) {
            return false;
        }
        self.registrations.push(registration.into());
        self.changed();
        true
    }

    /// Whether a page says what a custom property may be.
    pub fn is_registered(&self, name: &str) -> bool {
        self.engine.as_ref().is_some_and(|engine| engine.is_registered(name))
    }

    pub fn adopt(&mut self, root: NodeId, sheets: Vec<Rc<ScriptSheet>>) {
        match self.adopted.iter_mut().find(|(known, _)| *known == root) {
            Some((_, old)) => {
                if old.len() == sheets.len() && old.iter().zip(&sheets).all(|(a, b)| Rc::ptr_eq(a, b)) {
                    return;
                }
                *old = sheets;
            }
            None if sheets.is_empty() => return,
            None => self.adopted.push((root, sheets)),
        }
        self.changed();
    }

    /// All sheets with their trees, in order. `root` is the document.
    fn placed(&self, root: NodeId) -> Vec<Placed> {
        let own = self.sheets.iter().filter_map(|sheet| Some((sheet.shadow, sheet.around, sheet.rules()?)));
        // Those come after the ones of elements, in each tree.
        let adopted = self.adopted.iter().flat_map(|(tree, sheets)| {
            let shadow = Some(*tree).filter(|tree| *tree != root);
            sheets.iter().map(move |sheet| (shadow, None, sheet.parsed()))
        });
        own.chain(adopted).collect()
    }

    /// The web fonts of the document's own sheets.
    pub fn font_faces(&self, root: NodeId, viewport: Viewport) -> Vec<Rc<FontFace>> {
        let page = self.placed(root).into_iter().filter(|(shadow, ..)| shadow.is_none());
        page.flat_map(|(.., rules)| rules.to_vec())
            .flat_map(|sheet| sheet.font_faces(viewport).cloned().collect::<Vec<_>>())
            .collect()
    }

    /// What matches the rules. This is cheap if nobody else has what it was
    /// the last time.
    pub fn engine(&mut self, root: NodeId) -> Rc<StyleEngine> {
        if let Some(engine) = self.engine.as_ref().filter(|_| self.is_current) {
            return engine.clone();
        }
        let mut page: Vec<Owned> = Vec::new();
        let mut shadows: Vec<(NodeId, Vec<Owned>)> = Vec::new();
        let mut places: HashMap<NodeId, usize> = HashMap::new();
        for (shadow, owner, rules) in self.placed(root) {
            let sheets = match shadow {
                None => &mut page,
                Some(shadow) => {
                    let place = *places.entry(shadow).or_insert_with(|| {
                        shadows.push((shadow, Vec::new()));
                        shadows.len() - 1
                    });
                    &mut shadows[place].1
                }
            };
            sheets.extend(rules.iter().map(|rules| (rules.clone(), owner)));
        }
        self.is_current = true;
        if let Some(own) = &mut self.engine
            && let Some(engine) = Rc::get_mut(own).filter(|engine| !engine.is_worn())
        {
            engine.update(page, shadows);
            engine.register(&self.registrations);
            return own.clone();
        }
        let mut engine = StyleEngine::with_shadows(page, shadows);
        engine.set_encoding(self.loading.encoding);
        engine.register(&self.registrations);
        let engine = Rc::new(engine);
        self.engine = Some(engine.clone());
        engine
    }
}

/// The shadow root that a node is in.
fn shadow_of(document: &Document, node: NodeId) -> Option<NodeId> {
    let root = document.root_of(node);
    document.host(root).map(|_| root)
}

fn ready(loaded: Option<Loaded>, network: &Network, parsed: &ParsedSheets) -> State {
    let Some(Loaded { texts, imports, main, is_whole }) = loaded else { return State::Failed(None) };
    if texts.is_empty() {
        return State::Failed(main.map(Box::new));
    }
    let rules = texts.iter().map(|text| parsed.parse(text, network)).collect();
    State::Ready { rules, imports, main: main.map(Box::new), is_whole }
}

/// The sheets that one imports. `rules` are those of all its texts.
fn for_scripts(imports: &[Imported], rules: &[Rc<Stylesheet>]) -> Vec<Rc<ImportedSheet>> {
    let one = |import: &Imported| {
        let rules = rules.get(import.texts.clone()).unwrap_or_default();
        // Scripts can change the media, which are the outermost.
        let (media, mut wrappers) = (import.wrappers.last(), import.wrappers.clone());
        let media = media.and_then(|rule| rule.strip_prefix("media ")).unwrap_or("").to_owned();
        wrappers.retain(|rule| !rule.starts_with("media "));
        let sheet = import.found.as_ref().map(|(address, main, imports)| {
            let (text, base, address) = (&*main.css, main.base.clone(), Some(address.clone()));
            ScriptSheet::loaded(
                text.into(),
                media,
                base,
                address,
                main.referrer.clone(),
                main.is_readable,
                for_scripts(imports, rules),
            )
        });
        Rc::new(ImportedSheet { index: import.index, wrappers, rules: rules.into(), sheet })
    };
    imports.iter().map(one).collect()
}

/// What a style sheet says about its own encoding:
/// <https://drafts.csswg.org/css-syntax/#determine-the-fallback-encoding>
fn encoding(response: &Response) -> Option<Encoding> {
    let inside = || {
        let rest = response.body.strip_prefix(b"@charset \"")?;
        let end = rest.iter().take(1024).position(|b| *b == b'"')?;
        let label = rest.get(end + 1).filter(|b| **b == b';').and(std::str::from_utf8(&rest[..end]).ok())?;
        Some(match Encoding::from_label(label)? {
            Encoding::Utf16Le | Encoding::Utf16Be => Encoding::Utf8,
            encoding => encoding,
        })
    };
    response.charset().and_then(|label| Encoding::from_label(&label)).or_else(inside)
}

/// Loads a style sheet and those it imports. `around` has the addresses of the
/// ones that led to it. An error can have an empty sheet in its place.
fn load_stylesheet(
    mut request: Request,
    loading: &Loading,
    around: &[Url],
) -> Result<Gathered, Option<Box<Main>>> {
    let url = request.url.clone();
    request.destination = Destination::Style;
    if !around.is_empty() {
        request.initiator = "css";
    }
    if around.contains(&url) || loading.budget.fetch_sub(1, Relaxed) <= 0 {
        return Err(None);
    }
    let Ok(response) = loading.network.fetch_and_tell(request) else { return Err(loading.fail()) };
    let is_readable = response.kind != ResponseKind::Opaque;
    let is_own = is_readable && response.kind != ResponseKind::Cors && url.scheme() != "data";
    // Old pages may call their own sheets anything.
    let is_css = matches!(response.mime_type().as_str(), "" | "text/css") || loading.is_lax && is_own;
    // Service workers do not tell pages how another site answered.
    let is_there = response.is_ok() || response.status == 0;
    if !is_there || !is_css {
        loading.fail::<()>();
        let (base, texts) = (Some(response.url), None);
        let main = Main { css: "".into(), base, referrer: None, is_readable, texts };
        return Err((!is_there).then(|| main.into()));
    }
    let encoding = encoding(&response).unwrap_or(loading.encoding);
    let css = plain(spook_encoding::decode(&response.body, encoding), loading.has_quirks);
    // Sheets that this one imports are like it.
    let loading = &Loading { encoding, ..loading.clone() };
    let around = [around, std::slice::from_ref(&url)].concat();
    // What the document says does not count for these.
    let policy = response.header("referrer-policy").and_then(ReferrerPolicy::from_header);
    let policy = policy.unwrap_or(ReferrerPolicy::StrictOriginWhenCrossOrigin);
    // The page must not find out where others lead.
    let referrer = if is_readable { response.url.clone() } else { url };
    let style = StyleText { css, base: Some(response.url), referrer: Some((referrer, policy)), is_readable };
    Ok(with_imports(style, loading, &around))
}

/// Puts the style sheets that `style` imports before it.
fn with_imports(style: StyleText, loading: &Loading, around: &[Url]) -> Gathered {
    let imports = if around.len() < MAX_IMPORT_DEPTH { imports(&style.css) } else { Vec::new() };
    let budget = loading.budget.load(Relaxed).max(0) as usize;
    let (mut sheets, mut found) = (Vec::new(), Vec::new());
    thread::scope(|scope| {
        let tasks: Vec<_> = imports
            .iter()
            .enumerate()
            .map(|(index, import)| {
                if index >= budget {
                    return None;
                }
                // An empty address would be that of the style sheet itself.
                let address = Some(&import.url).filter(|address| !address.is_empty())?;
                let mut conditions = import.wrappers.iter().filter_map(|rule| rule.strip_prefix("supports "));
                if !conditions.all(supports) {
                    return None;
                }
                let Some(target) = resolve(style.base.as_ref(), address) else { return loading.fail() };
                // Sheets that others import come from those.
                let mut request = loading.network.request(target.clone());
                if let Some((referrer, policy)) = &style.referrer {
                    (request.referrer, request.referrer_policy) = (Some(referrer.clone()), *policy);
                }
                let fits = |viewport: &Viewport| {
                    let mut media = import.wrappers.iter().filter_map(|rule| rule.strip_prefix("media "));
                    media.all(|media| media_matches(media, *viewport))
                };
                let blocks_for = loading.blocks_for.filter(fits);
                request.blocks_rendering = blocks_for.is_some();
                let loading = Loading { blocks_for, ..loading.clone() };
                let task = move || load_stylesheet(request, &loading, around);
                Some((target, thread::Builder::new().spawn_scoped(scope, task).ok()?))
            })
            .collect();
        let of_layers =
            |css: &str| StyleText { css: css.to_owned(), base: None, referrer: None, is_readable: true };
        for (index, (import, task)) in imports.iter().zip(tasks).enumerate() {
            if !import.before.is_empty() {
                sheets.push(of_layers(&import.before));
            }
            let start = sheets.len();
            let loaded = task.and_then(|(target, task)| Some((target, task.join().ok()?.ok()?)));
            let loaded = loaded.and_then(|(target, loaded)| {
                let main = loaded.main()?;
                sheets.extend(wrap(loaded.texts, &import.wrappers));
                Some((target, main, loaded.imports))
            });
            // Its layer is there even if nothing is in it.
            if loaded.is_none() && import.wrappers.iter().any(|rule| rule.starts_with("layer")) {
                sheets.extend(wrap(vec![of_layers("")], &import.wrappers));
            }
            if sheets.len() > start {
                let (texts, wrappers) = (start..sheets.len(), import.wrappers.clone());
                found.push(Imported { index, texts, wrappers, found: loaded });
            }
        }
    });
    sheets.push(style);
    Gathered { texts: sheets, imports: found.into() }
}

fn loading(network: Network, encoding: Encoding) -> Loading {
    let (budget, has_failed) = (budget(), Arc::default());
    Loading { network, encoding, is_lax: false, has_quirks: false, blocks_for: None, budget, has_failed }
}

fn budget() -> Arc<AtomicIsize> {
    Arc::new(AtomicIsize::new(MAX_STYLESHEETS))
}

fn media_rule(media: &str) -> String {
    let unusable = media.trim().is_empty() || media.contains(['{', '}', ';']);
    if unusable { String::new() } else { format!("media {media}") }
}

/// Puts style sheets inside of at-rules, the first of which is the innermost.
fn wrap(mut sheets: Vec<StyleText>, rules: &[String]) -> Vec<StyleText> {
    for rule in rules.iter().filter(|rule| !rule.is_empty()) {
        for StyleText { css, .. } in &mut sheets {
            // Namespaces can only be declared outside.
            *css = format!("{}@{rule} {{\n{css}\n}}", namespace_rules(css));
        }
    }
    sheets
}

/// Whether an element's type is that of CSS, or not given.
pub fn is_css(element: &spook_dom::Element) -> bool {
    element.attr("type").is_none_or(|kind| kind.is_empty() || kind.eq_ignore_ascii_case("text/css"))
}

fn has_rel(element: &spook_dom::Element, word: &str) -> bool {
    element.attr("rel").unwrap_or("").split_ascii_whitespace().any(|own| own.eq_ignore_ascii_case(word))
}

fn is_stylesheet(element: &spook_dom::Element) -> bool {
    has_rel(element, "stylesheet") && is_css(element) && element.attr("disabled").is_none()
}
