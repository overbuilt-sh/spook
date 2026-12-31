//! Running the scripts of a document while it is parsed:
//! <https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model>

use super::custom_elements;
use super::feed::Feed;
use super::filled::{Filled, fill_in};
use super::policy;
use super::rendering;
use super::reporting;
use super::trusted_types;
use crate::dom::{events, mutation, observer, shadow};
use crate::embedder::{Credentials, Destination, Mode, ReferrerPolicy, Request, Response, credentials};
use crate::fetch::blob::BlobResponse;
use crate::performance;
use crate::service_workers;
use crate::wasm;
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_dom::{Namespace, NodeId};
use spook_encoding::Encoding;
use spook_html::{Parser, Step, XmlParser};
use spook_js::{JsResult, ModuleGraph, ModuleSource, Place, Value, Vm};
use spook_net::is_javascript;
use spook_net::policies::Inline;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use url::Url;

/// <https://html.spec.whatwg.org/multipage/dom.html#current-document-readiness>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadyState {
    #[default]
    Loading,
    Interactive,
    Complete,
}

impl ReadyState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Interactive => "interactive",
            Self::Complete => "complete",
        }
    }
}

pub enum AnyParser {
    Html(Box<Parser>),
    Xml(Box<XmlParser>),
}

#[derive(Clone, Debug)]
enum Source {
    Loading,
    Failed,
    /// Text, and the address it came from.
    Ready(String, String),
}

struct Script {
    node: NodeId,
    /// Where the element was. It does nothing anywhere else.
    document: NodeId,
    is_module: bool,
    is_external: bool,
    source: RefCell<Source>,
    /// A module with all that it imports.
    graph: RefCell<Option<ModuleGraph>>,
    options: Options,
    place: RefCell<Place>,
    /// Whether this must not replace the document by writing to it.
    is_async: bool,
}

#[derive(Default)]
pub struct Scripts {
    parser: RefCell<Option<AnyParser>>,
    /// Where the rest of the document comes from, if it is not all there.
    pub feed: RefCell<Option<Feed>>,
    /// Network events for this child document, independent of a later navigation.
    pub frame_load: Cell<Option<u64>>,
    /// The version of the document at the last time that the parser waited.
    noticed: Cell<u64>,
    /// Set while the document is parsed, also while scripts run in between.
    pub parsing: Cell<bool>,
    /// An aborted parser cannot be replaced by document.open or document.write.
    pub aborted: Cell<bool>,
    /// Where the text of the last script starts.
    pub parsed_at: Cell<(u32, u32)>,
    /// Set after `document.open()`.
    pub opened: Cell<bool>,
    /// Each document.open() replaces the stream without replacing the Window
    /// or Document. Unlike `opened`, this survives document.close().
    pub(super) rewrites: Cell<u64>,
    /// Whether the frame around the document hears right now that it loaded.
    pub(super) is_announced: Cell<bool>,
    /// Whether that frame hears nothing more of it, as a listener for its load
    /// opened the document: "mute iframe load".
    pub(super) is_muted: Cell<bool>,
    /// An unfinished token is a GC root. Neither the parser document nor
    /// the node document may have its stream changed during construction.
    constructing: Cell<Option<NodeId>>,
    /// Whether this child document came from a response that can be loaded again.
    pub(super) can_restore_edits: Cell<bool>,
    /// Controls from a previous visit, only for this load of a child document.
    pub(super) restore: Cell<Option<Vec<Filled>>>,
    pub current: Cell<Option<NodeId>>,
    blocking: RefCell<Option<Rc<Script>>>,
    deferred: RefCell<VecDeque<Rc<Script>>>,
    ordered: RefCell<VecDeque<Rc<Script>>>,
    unordered: RefCell<Vec<Rc<Script>>>,
    is_progressing: Cell<bool>,
    content_loaded: Cell<bool>,
    /// Whether the document hears of its first `pageshow` right now.
    pub(super) is_showing: Cell<bool>,
    no_writing: Cell<bool>,

    /// Modules that the runtime asked for.
    pub wanted: RefCell<Vec<(String, Option<String>)>>,
    /// Modules that were loaded before anything imported them, and where they
    /// came from. `None` while they are on the way.
    preloaded: RefCell<HashMap<String, Option<(Fetched, String)>>>,
    /// What wanted `blob:` addresses stood for when a script asked. They can
    /// be revoked right after.
    blobs: RefCell<HashMap<String, Result<BlobResponse, String>>>,
    failed: RefCell<HashSet<String>>,
    import_map: RefCell<ImportMap>,
    /// How the modules that a script imports are loaded, by its address.
    options: RefCell<HashMap<String, Options>>,
    /// The script that first imported a module.
    importers: RefCell<HashMap<String, String>>,
    /// Elements that the parser added, whose policies were looked at.
    pub examined: RefCell<HashSet<NodeId>>,
    /// How many of the elements that were made it has looked at.
    noted: Cell<usize>,
    /// Elements that the parser added, whose loads were looked at.
    watched: RefCell<HashSet<NodeId>>,
    /// Scripts whose `async` attribute was set to false.
    pub in_order: RefCell<HashSet<NodeId>>,
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#script-fetch-options>
#[derive(Clone, Default)]
pub struct Options {
    nonce: String,
    /// Nothing if the element does not say.
    integrity: Option<String>,
    credentials: Option<Credentials>,
    referrer_policy: ReferrerPolicy,
    is_from_parser: bool,
    /// Also for what a module imports.
    blocks_rendering: bool,
}

impl Options {
    pub fn of(cx: &Cx, node: NodeId, is_from_parser: bool) -> Self {
        let mut request = Request::get(cx.world.info(node).client(), None);
        policy::describe(cx, node, &mut request);
        Self {
            nonce: request.nonce,
            integrity: mutation::attr(cx, node, "integrity"),
            credentials: mutation::attr(cx, node, "crossorigin").as_deref().map(credentials),
            referrer_policy: request.referrer_policy,
            is_from_parser,
            blocks_rendering: false,
        }
    }
}

type Specifiers = Vec<(String, Option<Url>)>;

/// <https://html.spec.whatwg.org/multipage/webappapis.html#import-maps>
#[derive(Default)]
struct ImportMap {
    imports: Specifiers,
    scopes: Vec<(String, Specifiers)>,
    /// Hashes by address.
    integrity: Vec<(String, String)>,
}

impl Scripts {
    /// Whether the parser waits for a script.
    pub fn holds_parser(&self, node: NodeId) -> bool {
        self.blocking.borrow().as_ref().is_some_and(|script| script.node == node)
    }

    pub fn nodes(&self) -> Vec<NodeId> {
        let mut nodes: Vec<NodeId> = self.blocking.borrow().iter().map(|s| s.node).collect();
        nodes.extend(self.deferred.borrow().iter().map(|s| s.node));
        nodes.extend(self.ordered.borrow().iter().map(|s| s.node));
        nodes.extend(self.unordered.borrow().iter().map(|s| s.node));
        nodes.extend(self.constructing.get());
        nodes
    }

    pub fn constructing_element(&self) -> bool {
        self.constructing.get().is_some()
    }

    /// <https://html.spec.whatwg.org/multipage/webappapis.html#resolve-a-module-specifier>
    pub fn resolve(&self, specifier: &str, referrer: &str) -> Result<String, String> {
        let address = self.find(specifier, referrer)?;
        if address != referrer {
            self.importers.borrow_mut().entry(address.clone()).or_insert_with(|| referrer.to_owned());
        }
        Ok(address)
    }

    /// The same for code that is not from an address of its own, such as event
    /// handlers. The referrer is the base of the document then.
    pub fn find(&self, specifier: &str, referrer: &str) -> Result<String, String> {
        let base = Url::parse(referrer).ok();
        let is_relative = ["/", "./", "../"].iter().any(|start| specifier.starts_with(start));
        let url = if is_relative {
            base.and_then(|base| base.join(specifier).ok())
        } else {
            Url::parse(specifier).ok()
        };
        let name = url.as_ref().map_or(specifier, Url::as_str);
        let map = self.import_map.borrow();
        let scopes = map.scopes.iter().filter(|(scope, _)| {
            scope == referrer || (scope.ends_with('/') && referrer.starts_with(scope.as_str()))
        });
        for list in scopes.map(|(_, list)| list).chain([&map.imports]) {
            for (key, target) in list {
                let blocked = || format!("The import map blocks '{specifier}'");
                if key == name {
                    return target.as_ref().map(Url::to_string).ok_or_else(blocked);
                }
                if key.ends_with('/') && name.starts_with(key.as_str()) {
                    let target = target.as_ref().ok_or_else(blocked)?;
                    let joined = target.join(&name[key.len()..]).map_err(|_| blocked())?;
                    return if joined.as_str().starts_with(target.as_str()) {
                        Ok(joined.into())
                    } else {
                        Err(blocked())
                    };
                }
            }
        }
        url.map(String::from).ok_or_else(|| format!("Cannot resolve the module specifier '{specifier}'"))
    }

    /// <https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-integrity-metadata>
    fn integrity_of(&self, address: &str) -> String {
        let map = self.import_map.borrow();
        let known = map.integrity.iter().find(|(known, _)| known == address);
        known.map(|(_, metadata)| metadata.clone()).unwrap_or_default()
    }

    /// What the runtime gets when it asks for a module.
    pub fn load(&self, address: &str, kind: Option<&str>) -> ModuleSource {
        // An error of the script that asks for it, not of loading.
        if let Some(kind) = kind.filter(|kind| !matches!(*kind, "json" | "text" | "css")) {
            return ModuleSource::Invalid("TypeError", format!("Modules cannot have the type '{kind}'"));
        }
        let known = if kind.is_none() { self.preloaded.borrow_mut().remove(address) } else { None };
        match known {
            Some(Some((source, place))) => source.for_runtime(place),
            Some(None) => {
                // It comes once the request that is on its way is done.
                self.preloaded.borrow_mut().insert(address.to_owned(), None);
                self.wanted.borrow_mut().push((address.to_owned(), Some(PRELOADING.to_owned())));
                ModuleSource::Pending
            }
            None => {
                self.wanted.borrow_mut().push((address.to_owned(), kind.map(str::to_owned)));
                ModuleSource::Pending
            }
        }
    }

    /// Has a module, and what it imports, loaded with these credentials.
    pub fn set_credentials(&self, address: &str, credentials: Credentials) {
        let options = Options { credentials: Some(credentials), ..Options::default() };
        self.options.borrow_mut().entry(address.to_owned()).or_insert(options);
    }

    /// Keeps what a `blob:` address stands for until the module is requested.
    pub fn hold_blob(&self, address: &str, blob: Result<BlobResponse, String>) {
        // The request of a preload has it already.
        if !self.preloaded.borrow().contains_key(address) {
            self.blobs.borrow_mut().insert(address.to_owned(), blob);
        }
    }

    /// How to load a module, and from where the request comes.
    fn options_for(&self, address: &str, request: &mut Request) -> Options {
        let importer = self.importers.borrow().get(address).cloned();
        let all = self.options.borrow();
        if let Some(own) = all.get(address) {
            return own.clone();
        }
        let Some(importer) = importer else { return Options::default() };
        let options = all.get(&importer).cloned().unwrap_or_default();
        if let Ok(importer) = Url::parse(&importer) {
            request.referrer = Some(importer);
        }
        let options = Options { integrity: None, ..options };
        drop(all);
        self.options.borrow_mut().insert(address.to_owned(), options.clone());
        options
    }

    /// What a module imports is loaded as its answer and options say.
    fn answered(&self, address: &str, response: &Response) {
        let mut all = self.options.borrow_mut();
        let mut options = all.get(address).cloned().unwrap_or_default();
        let policy = response.policies().referrer();
        if policy != ReferrerPolicy::Unset {
            options.referrer_policy = policy;
        }
        options.integrity = None;
        all.insert(response.url.to_string(), options);
    }

    /// Runs nothing more, as the document is gone.
    pub fn stop(&self, world: &World) {
        if let Some(id) = self.frame_load.take() {
            world.cancel(id);
        }
        // The parser may be what runs at the moment.
        if let Ok(mut parser) = self.parser.try_borrow_mut() {
            *parser = None;
        }
        self.feed.take();
        self.restore.set(None);
        self.parsing.set(false);
        self.opened.set(false);
        self.blocking.take();
        self.deferred.take();
        self.ordered.take();
        self.unordered.take();
        self.wanted.take();
        self.blobs.take();
    }

    pub fn has_work(&self, world: &World, window: &Window) -> bool {
        if self.is_progressing.get() {
            return false;
        }
        !self.wanted.borrow().is_empty()
            || !self.ordered.borrow().is_empty()
            || !self.unordered.borrow().is_empty()
            || !window.loads.is_empty()
            || window.view.is_importing()
            || !self.is_done(world, window)
    }

    pub fn is_done(&self, world: &World, window: &Window) -> bool {
        world.info(window.document.get()).ready.get() == ReadyState::Complete
    }

    pub fn is_parsing(&self) -> bool {
        self.parsing.get()
    }

    /// Whether the parser goes on once a script that is running is over: its
    /// "script nesting level".
    pub fn is_nested(&self) -> bool {
        let Ok(parser) = self.parser.try_borrow() else { return true };
        matches!(&*parser, Some(AnyParser::Html(parser)) if parser.has_insertion_point())
    }

    /// Forgets the input that `document.open()` replaces, and the scripts that
    /// its parser would have run:
    /// <https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser>
    pub(super) fn abandon(&self, world: &World) {
        if !self.is_parsing() {
            return;
        }
        if let Some(id) = self.frame_load.take() {
            world.cancel(id);
        }
        self.parser.take();
        self.feed.take();
        self.restore.set(None);
        self.parsing.set(false);
        self.blocking.take();
        self.deferred.take();
    }

    /// Give controls created by load handlers one last chance. Nothing left
    /// over may reach a later document or overwrite subsequent edits.
    fn fill_in(&self, cx: &mut Cx, document: NodeId, is_complete: bool) {
        let Some(mut controls) = self.restore.take() else { return };
        fill_in(&mut cx.world.document.borrow_mut(), document, &mut controls);
        super::selectedcontent::settle(cx);
        // A callback can stop the load, which clears this marker.
        self.restore.set(Some(Vec::new()));
        super::filled::restore_custom(cx, document, &mut controls);
        if self.restore.take().is_some()
            && !is_complete
            && !controls.is_empty()
            && cx.window().document.get() == document
            && self.can_restore_edits.get()
        {
            self.restore.set(Some(controls));
        }
    }
}

/// Marks a wanted module that a preload will bring.
const PRELOADING: &str = "\0preloading";

pub fn start(world: &World, window: &Window, parser: AnyParser) {
    let scripts = &window.scripts;
    *scripts.parser.borrow_mut() = Some(parser);
    scripts.parsing.set(true);
    let mut document = world.document.borrow_mut();
    document.note_created(true);
    scripts.noted.set(document.created().len());
}

/// Whether this is a `<script>` inside of an `<svg>`, which works the same.
pub fn is_svg(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    document.element(node).is_some_and(|e| e.name == "script" && e.namespace == Namespace::Svg)
}

/// Where the code of a script is, if not in the document.
fn address(cx: &Cx, node: NodeId) -> Option<String> {
    if is_svg(cx, node) { crate::svg::animated::address(cx, node) } else { mutation::attr(cx, node, "src") }
}

/// <https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element>
pub fn prepare(cx: &mut Cx, node: NodeId) {
    if let Some(window) = cx.world.window_for(node).filter(|w| w.scripts_run()) {
        cx.in_realm(window.realm, |cx| prepare_here(cx, node));
    }
}

fn prepare_here(cx: &mut Cx, node: NodeId) {
    let window = cx.window();
    let scripts = &window.scripts;
    let (text, parser_inserted, started) = {
        let document = cx.world.document.borrow();
        let extra = document.element(node).and_then(|e| e.extra.as_deref());
        let text: String = document.children(node).filter_map(|n| document.text(n)).collect();
        (text, extra.is_some_and(|e| e.parser_inserted), extra.is_some_and(|e| e.already_started))
    };
    if started || !super::is_shown(cx, node) {
        return;
    }
    // If it does not run now, it is no longer the parser's.
    if parser_inserted && let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().parser_inserted = false;
    }
    let Some(text) = trusted_types::script_text(cx, node, text, parser_inserted) else { return };
    let attr = |name: &str| mutation::attr(cx, node, name);
    let source = address(cx, node);
    if source.is_none() && text.is_empty() {
        return;
    }
    let language = attr("language").filter(|_| !is_svg(cx, node));
    let kind = match (attr("type"), language) {
        (Some(kind), _) if kind.is_empty() => "text/javascript".to_owned(),
        (Some(kind), _) => kind,
        (None, Some(language)) if !language.is_empty() => format!("text/{language}"),
        _ => "text/javascript".to_owned(),
    };
    let is_module = kind.eq_ignore_ascii_case("module");
    let is_map = kind.eq_ignore_ascii_case("importmap");
    let is_speculation = kind.eq_ignore_ascii_case("speculationrules");
    // Space around it is fine only in a type, and only in one of JavaScript.
    let is_classic = is_javascript(&kind) && (attr("type").is_some() || kind.trim_ascii() == kind);
    if !is_module && !is_map && !is_speculation && !is_classic {
        return;
    }
    let is_async = attr("async").is_some();
    let force_async = !parser_inserted && !scripts.in_order.borrow().contains(&node);
    let has_defer = attr("defer").is_some();
    let no_module = attr("nomodule").is_some();
    let for_other_event = attr("for").zip(attr("event")).is_some_and(|(target, event)| {
        !target.trim_ascii().eq_ignore_ascii_case("window")
            || !matches!(event.trim_ascii().to_ascii_lowercase().as_str(), "onload" | "onload()")
    });
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        let extra = element.extra_mut();
        extra.already_started = true;
        extra.trusted_text = None;
    }
    if no_module && !is_module && !is_map && !is_speculation {
        return;
    }
    // A file has lines of its own.
    let start = if parser_inserted && source.is_none() { scripts.parsed_at.get() } else { (0, 0) };
    let inline = if parser_inserted { Inline::Script } else { Inline::InsertedScript };
    if source.is_none() && !policy::allows_inline(cx, node, inline, &text) {
        return;
    }
    if for_other_event && !is_module && !is_map {
        return;
    }
    if source.is_some() && (is_map || is_speculation) {
        // Nobody can do this yet, which pages have to know.
        if let Ok(target) = cx.wrap(node) {
            cx.queue(vec![target], |cx, values| _ = events::fire(cx, values[0], "error", false, false));
        }
        return;
    }
    if is_speculation {
        return super::speculation::add(cx, node, &text);
    }
    let base = cx.world.base_url(node);
    let mut options = Options::of(cx, node, parser_inserted);
    if is_map {
        return add_import_map(cx, &text, &base);
    }
    let is_waited_for = parser_inserted && !is_module && !is_async && !has_defer && source.is_some();
    options.blocks_rendering = rendering::script_blocks(cx, node, is_waited_for);
    let script = Rc::new(Script {
        node,
        document: cx.world.info_document(node),
        is_module,
        is_external: source.is_some(),
        source: RefCell::new(match source {
            Some(_) => Source::Loading,
            None => Source::Ready(text, base.to_string()),
        }),
        graph: RefCell::default(),
        options: options.clone(),
        place: RefCell::new(Place { start, ..Place::default() }),
        is_async: source.is_some() && (is_async || force_async || has_defer),
    });
    if let Some(source) = &source {
        let url = Some(source).filter(|s| !s.trim().is_empty()).and_then(|s| cx.world.resolve(node, s));
        let Some(url) = url else {
            if let Ok(target) = cx.wrap(node) {
                cx.queue(vec![target], |cx, values| _ = events::fire(cx, values[0], "error", false, false));
            }
            return;
        };
        if is_module {
            *script.source.borrow_mut() = Source::Ready(String::new(), url.to_string());
            scripts.options.borrow_mut().insert(url.to_string(), options.clone());
            preload_module(cx, &url, options);
            load_graph(cx, &script, |vm| vm.load_graph(url.as_str()));
        } else {
            load(cx, script.clone(), url);
        }
    } else if is_module {
        scripts.options.borrow_mut().insert(base.to_string(), options);
        let place = script.place.borrow().clone();
        if let Source::Ready(text, _) = script.source.replace(Source::Ready(String::new(), base.to_string()))
        {
            load_graph(cx, &script, |vm| vm.load_graph_of(&text, base.as_str(), place));
        }
    }
    if is_module || source.is_some() {
        if is_async || force_async {
            scripts.unordered.borrow_mut().push(script);
        } else if !parser_inserted {
            scripts.ordered.borrow_mut().push_back(script);
        } else if has_defer || is_module {
            scripts.deferred.borrow_mut().push_back(script);
        } else {
            *scripts.blocking.borrow_mut() = Some(script);
        }
        rendering::script_added(cx, node, is_waited_for);
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    } else if parser_inserted
        && (cx.view().holds_scripts() || scripts.current.get().is_none() && gives_way(cx, &window, &script))
    {
        *scripts.blocking.borrow_mut() = Some(script);
    } else {
        run(cx, &script);
    }
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#fetch-the-descendants-of-and-link-a-module-script>
fn load_graph(cx: &mut Cx, script: &Script, load: impl FnOnce(&mut Vm) -> JsResult<ModuleGraph>) {
    match load(cx.vm) {
        Ok(graph) => _ = script.graph.replace(Some(graph)),
        Err(error) => _ = cx.check(Err(error)),
    }
    fetch_modules(cx);
}

fn load(cx: &Cx, script: Rc<Script>, url: Url) {
    let client = cx.world.info(script.node).client();
    script.place.borrow_mut().shown_as = Some(url.to_string());
    let mut request = Request::get(url, client);
    policy::describe(cx, script.node, &mut request);
    request.destination = Destination::Script;
    request.is_from_parser = script.options.is_from_parser;
    request.blocks_rendering = script.options.blocks_rendering;
    request.can_wait = script.is_async;
    if let Some(credentials) = script.options.credentials {
        request.mode = Mode::Cors;
        request.credentials = credentials;
    }
    let charset = mutation::attr(cx, script.node, "charset").and_then(|label| Encoding::from_label(&label));
    let encoding = charset.unwrap_or_else(|| cx.world.info(script.node).encoding.get());
    let blocks = true;
    let url = request.url.clone();
    cx.request(request, Vec::new(), blocks, move |cx, _, result| {
        if let Ok(response) = &result {
            let info = cx.world.info(script.node);
            reporting::script_came(cx, &info, &url, response);
        }
        *script.source.borrow_mut() = match result {
            Ok(response) if response.is_ok() => {
                script.place.borrow_mut().is_muted = response.kind == spook_net::ResponseKind::Opaque;
                Source::Ready(decode(&response, encoding), response.url.to_string())
            }
            _ => Source::Failed,
        };
    });
}

/// The source of a classic script, whose encoding is that of the document if
/// nothing tells another one.
fn decode(response: &Response, fallback: Encoding) -> String {
    let declared = response.charset().and_then(|label| Encoding::from_label(&label));
    spook_encoding::decode(&response.body, declared.unwrap_or(fallback))
}

/// The name and place of code that is only text in the document of the current
/// window, such as that of handlers. Errors say that they are from the document.
pub fn place_of_text(cx: &Cx) -> (String, Place) {
    let info = cx.world.info(cx.window().document.get());
    let name = info.url.borrow().to_string();
    // What it imports is relative to the base of the document by then.
    (name, Place { base: Some(String::new()), ..Place::default() })
}

/// <https://html.spec.whatwg.org/multipage/scripting.html#execute-the-script-element>
fn run(cx: &mut Cx, script: &Script) {
    let (text, address) = match &*script.source.borrow() {
        Source::Ready(text, address) => (text.clone(), address.clone()),
        _ => {
            events::fire_at(cx, script.node, "error", false, false);
            return;
        }
    };
    let Some(window) = cx.world.window_for(script.node) else { return };
    let in_shadow = {
        let document = cx.world.document.borrow();
        crate::dom::shadow::host_of(&document, document.root_of(script.node)).is_some()
    };
    let scripts = &window.scripts;
    scripts.options.borrow_mut().insert(address.clone(), script.options.clone());
    let outer = scripts.current.replace((!in_shadow).then_some(script.node));
    let could_write = scripts.no_writing.replace(script.is_async);
    let result =
        cx.vm.in_realm(window.realm, |vm| vm.run_script_at(&text, &address, script.place.borrow().clone()));
    // What promises do right after the script still belongs to it, but every
    // listener hears of an error before that.
    cx.as_script(|cx| cx.check(result));
    scripts.current.set(outer);
    scripts.no_writing.set(could_write);
    if script.is_external {
        events::fire_at(cx, script.node, "load", false, false);
    }
}

/// Lets a script get as far as it can. Returns whether it is finished.
fn advance(cx: &mut Cx, script: &Rc<Script>) -> bool {
    let has_moved = cx.world.info_document(script.node) != script.document;
    if !script.is_module {
        if matches!(*script.source.borrow(), Source::Loading) {
            return false;
        }
        if !has_moved {
            run(cx, script);
        }
        return true;
    }
    fetch_modules(cx);
    let Some(graph) = script.graph.borrow().clone() else { return true };
    // Others that load, such as those of `import()`, do not matter here.
    let Some(has_all) = graph.has_all() else { return false };
    if has_moved {
        return true;
    }
    if has_all {
        let window = cx.window();
        let could_write = window.scripts.no_writing.replace(true);
        match cx.vm.run_graph(&graph) {
            Ok(promise) => watch(cx, promise),
            Err(error) => _ = cx.check(Err(error)),
        }
        cx.checkpoint_if_done();
        window.scripts.no_writing.set(could_write);
        fetch_modules(cx);
    }
    if script.is_external || !has_all {
        events::fire_at(cx, script.node, if has_all { "load" } else { "error" }, false, false);
    }
    true
}

/// Reports what a module throws.
fn watch(cx: &mut Cx, promise: spook_js::ObjectId) {
    let report = cx.vm.new_function_from("", 1, move |vm, call| {
        let error = call.arg(vm, 0);
        if let Some(world) = crate::webidl::world_of(vm) {
            Cx::new(vm, &world).report(error);
        }
        Ok(Value::Undefined)
    });
    let key = cx.vm.key("then");
    let result = cx
        .vm
        .get(promise, key)
        .and_then(|then| cx.vm.call(then, promise.into(), &[Value::Undefined, report.into()]));
    cx.check(result);
}

/// Loads a module that will likely be imported.
pub fn preload_module(cx: &mut Cx, url: &Url, options: Options) {
    let address = url.to_string();
    let window = cx.window();
    let scripts = &window.scripts;
    if scripts.preloaded.borrow().contains_key(&address) || cx.vm.has_module(&address) {
        return;
    }
    scripts.preloaded.borrow_mut().insert(address.clone(), None);
    scripts.options.borrow_mut().insert(address.clone(), options);
    request_module(cx, address, None, true);
}

/// Whether a module that was preloaded arrived, or `None` if it is on its way.
pub fn module_state(cx: &Cx, url: &Url) -> Option<bool> {
    let window = cx.window();
    let scripts = &window.scripts;
    match scripts.preloaded.borrow().get(url.as_str()) {
        Some(source) => source.as_ref().map(|_| true),
        // Something imported it since, or it is not there.
        None => Some(!scripts.failed.borrow().contains(url.as_str())),
    }
}

fn request_module(cx: &mut Cx, address: String, kind: Option<String>, is_preload: bool) {
    let document = cx.window().document.get();
    let client = cx.world.info(document).client();
    let url = match Url::parse(&address) {
        Ok(url) => url,
        Err(error) => {
            let failed = ModuleSource::Failed(error.to_string());
            return cx.vm.provide_module(&address, kind.as_deref(), failed);
        }
    };
    let mut request = Request::get(url, client);
    request.cause = policy::cause(cx, None);
    request.mode = Mode::Cors;
    request.destination = match kind.as_deref() {
        Some("json") => Destination::Json,
        Some("text") => Destination::Text,
        _ if cx.world.is_worklet() => Destination::AudioWorklet,
        Some("css") => Destination::Style,
        _ => Destination::Script,
    };
    let options = cx.window().scripts.options_for(&address, &mut request);
    request.credentials = options.credentials.unwrap_or(Credentials::SameOrigin);
    request.referrer_policy = options.referrer_policy;
    request.nonce = options.nonce;
    if is_preload {
        request.initiator = "other";
    }
    let from_map = || cx.window().scripts.integrity_of(&address);
    request.integrity = options.integrity.unwrap_or_else(from_map);
    request.is_from_parser = options.is_from_parser;
    request.blocks_rendering = options.blocks_rendering;
    // The script of a worker may not come from anywhere else, and it is up to
    // whoever starts it.
    let is_worker = cx.world.inside().is_some_and(|inside| {
        request.credentials = inside.credentials;
        if inside.is_module && !cx.vm.has_module_run(&inside.address) {
            request.policies = Some(inside.creator_policies.clone());
            request.destination = inside.destination();
        }
        if inside.has_asked.replace(true) {
            return false;
        }
        request.mode = Mode::SameOrigin;
        request.referrer = Some(inside.creator.clone());
        true
    });
    let url = request.url.clone();
    let mut kept = service_workers::kept_module(&cx.world, &url);
    if let Some(blob) = cx.window().scripts.blobs.borrow_mut().remove(&address) {
        if request.policies.is_none() {
            request.policies = Some(cx.world.info(document).policies());
        }
        let is_allowed = spook_net::prepare(&mut request).map_err(|error| error.to_string());
        kept = Some(is_allowed.and(blob).map(BlobResponse::read));
    }
    if cx.world.inside().is_some_and(|inside| inside.service.is_some()) {
        request.cache = service_workers::cache_mode(&cx.world);
    }
    let asked = url.clone();
    let done = move |cx: &mut Cx, mut result: Result<Response, String>| {
        let place = result.as_ref().ok().map(|response| response.url.clone());
        if let Ok(response) = &result {
            if kind.is_none() {
                let info = cx.world.info(cx.window().document.get());
                reporting::script_came(cx, &info, &asked, response);
            }
            cx.window().scripts.answered(&address, response);
            if is_worker && matches!(response.url.scheme(), "http" | "https") {
                let policies = response.policies();
                let first_url = response.before.first().map_or(&response.url, |(url, _)| url);
                let is_allowed = cx.world.inside().is_none_or(|inside| {
                    inside.is_shared || inside.creator_policies.allows_worker(&policies, first_url)
                });
                if !is_allowed {
                    result = Err("the page does not allow workers with other policies".to_owned());
                } else {
                    cx.policies().replace(&policies);
                }
            }
        }
        let source = read_module(&address, kind.as_deref(), result);
        let window = cx.window();
        let scripts = &window.scripts;
        match &source {
            Ok(_) => _ = scripts.failed.borrow_mut().remove(&address),
            Err(_) => _ = scripts.failed.borrow_mut().insert(address.clone()),
        }
        let place = place.map_or(address.clone(), String::from);
        if is_preload {
            // Someone may be waiting already.
            let mut wanted = scripts.wanted.borrow_mut();
            let waiting = wanted.iter().position(|(a, k)| *a == address && k.as_deref() == Some(PRELOADING));
            let Some(waiting) = waiting else {
                let mut preloaded = scripts.preloaded.borrow_mut();
                // Whoever needs what is missing asks again.
                match source {
                    Ok(source) => _ = preloaded.insert(address, Some((source, place))),
                    Err(_) => _ = preloaded.remove(&address),
                }
                return;
            };
            wanted.remove(waiting);
            scripts.preloaded.borrow_mut().remove(&address);
        }
        let source = match (source, kind.as_deref()) {
            (Ok(Fetched::Text(text)), Some("css")) => {
                match crate::cssom::sheets::of_module(cx, &text, &place) {
                    Ok(sheet) => ModuleSource::Value(sheet),
                    Err(_) => ModuleSource::Failed(format!("Cannot make a style sheet of {address}")),
                }
            }
            (Ok(fetched), _) => {
                if let Ok(url) = Url::parse(&place)
                    && is_worker
                {
                    *cx.world.info(window.document.get()).url.borrow_mut() = url;
                }
                fetched.for_runtime(place)
            }
            (Err(error), _) => ModuleSource::Failed(error),
        };
        cx.vm.provide_module(&address, kind.as_deref(), source);
        cx.checkpoint_if_done();
        fetch_modules(cx);
    };
    match kept {
        Some(result) => cx.queue(Vec::new(), move |cx, _| done(cx, result)),
        None => {
            // Scripts of the document that wait for it hold back its `load`
            // event themselves.
            cx.request(request, Vec::new(), false, move |cx, _, result| {
                service_workers::keep_module(&cx.world, &url, &result);
                done(cx, result);
            });
        }
    }
}

/// A module as the network had it.
enum Fetched {
    Text(String),
    Wasm(Vec<u8>),
}

impl Fetched {
    fn for_runtime(self, address: String) -> ModuleSource {
        match self {
            Self::Text(text) => ModuleSource::Moved(text, address),
            Self::Wasm(bytes) => wasm::esm::parse(&bytes, address),
        }
    }
}

/// How errors begin that are about loading a module.
const NOT_LOADED: &str = "Cannot load the module";

/// Whether an error is about loading a module, not about what is in it.
pub fn is_about_loading(message: &str) -> bool {
    message.starts_with(NOT_LOADED)
}

fn read_module(
    address: &str,
    kind: Option<&str>,
    result: Result<Response, String>,
) -> Result<Fetched, String> {
    let response = result.map_err(|error| format!("{NOT_LOADED} {address}: {error}"))?;
    if !response.is_ok() {
        return Err(format!("{NOT_LOADED} {address}: status {}", response.status));
    }
    let found = response.mime_type();
    let fits = match kind {
        Some("json") => is_json(&found),
        Some("css") => found.eq_ignore_ascii_case("text/css"),
        Some(_) => true,
        None => is_javascript(&found),
    };
    if kind.is_none() && found.eq_ignore_ascii_case("application/wasm") {
        Ok(Fetched::Wasm(response.body))
    } else if fits {
        // Other marks at the start do not count here, only that of UTF-8.
        let text = response.body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&response.body);
        Ok(Fetched::Text(String::from_utf8_lossy(text).into_owned()))
    } else {
        Err(format!("{NOT_LOADED} {address}: it has the wrong type '{found}'"))
    }
}

/// <https://mimesniff.spec.whatwg.org/#json-mime-type>
fn is_json(kind: &str) -> bool {
    let is_token = |text: &str| {
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    };
    let kind = kind.to_ascii_lowercase();
    kind.split_once('/').is_some_and(|(group, name)| {
        is_token(group)
            && is_token(name)
            && (name.ends_with("+json") || name == "json" && matches!(group, "application" | "text"))
    })
}

/// Sends the requests for modules that the runtime asked for.
fn fetch_modules(cx: &mut Cx) {
    let mut wanted = cx.window().scripts.wanted.take();
    let is_preloading = |(_, kind): &(String, Option<String>)| kind.as_deref() == Some(PRELOADING);
    cx.window().scripts.wanted.borrow_mut().extend(wanted.iter().filter(|w| is_preloading(w)).cloned());
    wanted.retain(|w| !is_preloading(w));
    for (address, kind) in wanted {
        request_module(cx, address, kind, false);
    }
}

fn add_import_map(cx: &mut Cx, text: &str, base: &Url) {
    let parsed = cx.vm.builtin("JSON.parse").and_then(|parse| {
        let text = cx.vm.new_string(text);
        cx.vm.call(parse, Value::Undefined, &[text])
    });
    let Some(Value::Object(map)) = cx.check(parsed) else { return };
    let result = read_import_map(cx, map, base);
    if let Err(error) = result {
        cx.check(Err(error));
    }
}

fn read_import_map(cx: &mut Cx, map: spook_js::ObjectId, base: &Url) -> spook_js::JsResult<()> {
    let resolve = |text: &str| {
        let is_relative = ["/", "./", "../"].iter().any(|start| text.starts_with(start));
        if is_relative { base.join(text).ok() } else { Url::parse(text).ok() }
    };
    let entries = |cx: &mut Cx, object| -> spook_js::JsResult<Vec<(String, Value)>> {
        let keys = cx.vm.own_keys(object)?;
        keys.into_iter().map(|key| Ok((cx.vm.key_name(key).to_string(), cx.vm.get(object, key)?))).collect()
    };
    let read = |cx: &mut Cx, object| -> spook_js::JsResult<Vec<(String, Option<Url>)>> {
        let mut list = Vec::new();
        for (key, value) in entries(cx, object)? {
            let target = if let Value::String(_) = value { resolve(&cx.text(value)?) } else { None };
            list.push((resolve(&key).map_or(key, String::from), target));
        }
        // The longest name counts.
        list.sort_by(|(a, _), (b, _)| b.cmp(a));
        Ok(list)
    };
    let imports = match cx.member(Some(map), "imports")? {
        Some(Value::Object(object)) => read(cx, object)?,
        _ => Vec::new(),
    };
    let mut scopes = Vec::new();
    if let Some(Value::Object(object)) = cx.member(Some(map), "scopes")? {
        for (scope, value) in entries(cx, object)? {
            if let (Some(scope), Value::Object(object)) = (base.join(&scope).ok(), value) {
                scopes.push((scope.to_string(), read(cx, object)?));
            }
        }
    }
    let mut integrity = Vec::new();
    if let Some(Value::Object(object)) = cx.member(Some(map), "integrity")? {
        for (address, value) in entries(cx, object)? {
            if let (Some(address), Value::String(_)) = (resolve(&address), value) {
                integrity.push((address.to_string(), cx.text(value)?));
            }
        }
    }
    let window = cx.window();
    let mut known = window.scripts.import_map.borrow_mut();
    known.integrity.extend(integrity);
    known.imports.extend(imports);
    known.scopes.extend(scopes);
    known.scopes.sort_by(|(a, _), (b, _)| b.cmp(a));
    Ok(())
}

/// Goes on with parsing, and runs the scripts that are ready.
pub fn progress(cx: &mut Cx) {
    let window = cx.window();
    let scripts = &window.scripts;
    if scripts.is_progressing.replace(true) {
        return;
    }
    fetch_modules(cx);
    super::loads::progress(cx);
    crate::cssom::fonts::progress(cx);
    run_ready(cx);
    if scripts.parsing.get() {
        parse(cx);
    }
    if !scripts.parsing.get() && !scripts.opened.get() && !window.is_closed.get() {
        finish(cx);
    }
    scripts.is_progressing.set(false);
}

/// Whether a script that could run lets the page be seen before.
fn gives_way(cx: &Cx, window: &Window, script: &Script) -> bool {
    !matches!(*script.source.borrow(), Source::Loading)
        && !rendering::is_blocked(&cx.world, window)
        && window.view.waits_to_show()
}

/// Runs scripts that do not wait for the parser.
fn run_ready(cx: &mut Cx) {
    let window = cx.window();
    let scripts = &window.scripts;
    // They stay in there until they ran, as the first frame may wait for them.
    let waiting = scripts.unordered.borrow().clone();
    for script in waiting {
        if !gives_way(cx, &window, &script) && advance(cx, &script) {
            scripts.unordered.borrow_mut().retain(|other| !Rc::ptr_eq(other, &script));
        }
    }
    loop {
        let next = scripts.ordered.borrow().front().cloned();
        match next {
            Some(script) if !gives_way(cx, &window, &script) && advance(cx, &script) => {
                _ = scripts.ordered.borrow_mut().pop_front()
            }
            _ => return,
        }
    }
}

/// Abort the active document parser without running the normal EOF steps. A
/// document that was read, but is not loaded yet, gets no `load` event either.
pub fn abort_parser(cx: &mut Cx) {
    let window = cx.window();
    let scripts = &window.scripts;
    let document = window.document.get();
    if scripts.opened.get() || cx.world.info(document).ready.get() == ReadyState::Complete {
        return;
    }
    if scripts.is_parsing() {
        scripts.aborted.set(true);
        scripts.stop(&cx.world);
        window.view.look_ahead(None);
        if !cx.world.open_windows().iter().any(|other| other.scripts.is_parsing()) {
            cx.world.document.borrow_mut().note_created(false);
        }
        set_ready(cx, document, ReadyState::Interactive);
    } else if !scripts.content_loaded.get() {
        return;
    }
    set_ready(cx, document, ReadyState::Complete);
    // There will be no iframe load event to wake a waiting parent.
    if window.navigable.container.is_some() {
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    }
}

/// Runs the parser until it has to wait for something.
fn parse(cx: &mut Cx) {
    let window = cx.window();
    let scripts = &window.scripts;
    loop {
        let blocking = scripts.blocking.borrow().clone();
        if let Some(script) = blocking {
            let is_loading = matches!(*script.source.borrow(), Source::Loading);
            let is_waiting = is_loading || window.view.holds_scripts();
            if is_waiting {
                look_ahead(cx);
            }
            if is_waiting || gives_way(cx, &window, &script) {
                return;
            }
            *scripts.blocking.borrow_mut() = None;
            enter(cx, true);
            advance(cx, &script);
            enter(cx, false);
            // It may have written another one that has to run first.
            continue;
        }
        match step(cx) {
            Some(Step::Construct { node, parent, before, form }) => {
                construct(cx, node, parent, before, form);
            }
            Some(Step::Script(node)) => {
                let document = cx.world.info_document(node);
                let stream = scripts.rewrites.get();
                find_new(cx, document);
                cx.checkpoint_if_done();
                // An observer may have replaced the document with its scripts.
                if scripts.rewrites.get() != stream {
                    continue;
                }
                // Scripts may have moved it to another document before it ended.
                if cx.world.window_for(node).is_some_and(|own| Rc::ptr_eq(&own, &window)) {
                    enter(cx, true);
                    prepare(cx, node);
                    enter(cx, false);
                }
            }
            Some(Step::Choices) => {
                let changes = match &mut *scripts.parser.borrow_mut() {
                    Some(AnyParser::Html(parser)) => parser.take_choices(),
                    _ => Vec::new(),
                };
                super::selectedcontent::parser_stopped(cx, changes);
            }
            Some(Step::Moves(node)) => mutation::leaving(cx, node),
            Some(Step::Starved) => {
                if !read_more(cx) {
                    return;
                }
            }
            None => return,
            Some(Step::Done) => {
                let parser = scripts.parser.take();
                scripts.parsing.set(false);
                window.view.look_ahead(None);
                if matches!(parser, Some(AnyParser::Xml(_))) {
                    super::selectedcontent::parsed(cx, window.document.get(), true);
                }
                return;
            }
        }
    }
}

/// Takes the markup that is new, and whether that was all. Its encoding is that
/// of the document from then on.
fn take(cx: &Cx, window: &Window, feed: &Feed) -> (String, bool) {
    if let Some(encoding) = feed.take_encoding() {
        cx.world.info(window.document.get()).encoding.set(encoding);
        window.view.set_encoding(encoding);
    }
    feed.take()
}

/// Has the view ask for what comes after a script that the parser waits for:
/// <https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parsing>
fn look_ahead(cx: &Cx) {
    let window = cx.window();
    let scripts = &window.scripts;
    let feed = scripts.feed.borrow().clone();
    let ahead = {
        let mut parser = scripts.parser.borrow_mut();
        let Some(AnyParser::Html(parser)) = parser.as_mut() else { return };
        // The script that runs may write more. This comes again once it is over.
        if parser.has_insertion_point() {
            return;
        }
        if let Some(feed) = feed.filter(|_| !parser.is_known()) {
            // Whether that is all can wait until the parser gets there.
            let (text, _) = take(cx, &window, &feed);
            if !text.is_empty() {
                parser.append(&text);
            }
        }
        let document = cx.world.document.borrow();
        parser.look_ahead(&document)
    };
    if ahead.is_some() {
        window.view.look_ahead(ahead);
    }
}

/// The tree builder has finished the start tag and released both borrows.
/// An earlier script may have moved the intended parent to a different window.
fn construct(cx: &mut Cx, token: NodeId, parent: NodeId, before: Option<NodeId>, form: Option<NodeId>) {
    let parser = cx.window();
    let owner = cx.world.window_for(token).unwrap_or_else(|| parser.clone());
    let outer = parser.scripts.constructing.replace(Some(token));
    let previous = owner.scripts.constructing.replace(Some(token));
    find_new(cx, parser.document.get());
    cx.checkpoint_if_done();
    let node = cx.in_realm(owner.realm, |cx| custom_elements::from_token(cx, token));
    owner.scripts.constructing.set(previous);
    parser.scripts.constructing.set(outer);

    if node != token {
        match parser.scripts.parser.borrow_mut().as_mut() {
            Some(AnyParser::Html(html)) => html.constructed(token, node),
            Some(AnyParser::Xml(xml)) => xml.constructed(token, node),
            None => return,
        }
        cx.world.document.borrow_mut().remove(token);
    }
    // HTML insertion at the adjusted location stops if the element
    // acquired a parent during construction or an attribute reaction.
    // It stays on the open stack, so its following children still go there.
    if matches!(*parser.scripts.parser.borrow(), Some(AnyParser::Html(_)))
        && cx.world.document.borrow().parent(node).is_some()
    {
        return;
    }
    // Insertion has its own reaction queue. Connected callbacks see the
    // attributes, and can change the tree before the next token is read.
    custom_elements::enter(cx);
    if mutation::ensure_valid(cx, parent, node, mutation::Insertion::Before(before)).is_ok() {
        if let Some(form) = form {
            mutation::adopt(cx, node, parent);
            let mut tree = cx.world.document.borrow_mut();
            if tree.root_of(parent) == tree.root_of(form)
                && let Some(element) = tree.element_mut(node)
                && element.attr("form").is_none()
            {
                element.extra_mut().form = Some(form);
            }
        }
        mutation::insert(cx, parent, node, before, true);
    }
    custom_elements::leave(cx);
}

/// The elements in a document that the parser made since this was last called.
fn new_elements(cx: &Cx, document: NodeId) -> Vec<NodeId> {
    let window = cx.window();
    let tree = cx.world.document.borrow();
    let all = tree.created();
    let new = all.get(window.scripts.noted.replace(all.len())..).unwrap_or_default();
    new.iter().copied().filter(|n| tree.owner(*n) == document && tree.is_connected(*n)).collect()
}

/// Notices what the parser added.
fn find_new(cx: &mut Cx, document: NodeId) {
    let new = new_elements(cx, document);
    policy::find_new(cx, document, &new);
    // Queue image selection before the parser's pre-script checkpoint.
    // A following script can then resume a deferred lazy request without
    // turning it into a new load blocker. At EOF this remains idempotent.
    for &node in &new {
        if cx.world.document.borrow().element(node).is_some_and(|e| e.is_html("img")) {
            super::loads::image_connected(cx, node);
        }
    }
    super::custom_elements::upgrade_all(cx, &new);
    super::custom_elements::parser_added(cx, document, &new);
    super::navigable::find_containers(cx, &new);
    super::media::find_new(cx, &new);
    super::overlays::dialog::find_new(cx, &new);
    super::elements::find_details(cx, &new);
    super::media::tracks::find_new(cx, &new);
    super::handlers::find_body(cx, document);
    super::custom_elements::run_reactions(cx);
    new.iter().for_each(|node| rendering::sheet_added(cx, *node, true));
    rendering::look(cx);
}

/// Whether the parser may still add something to an element.
pub fn is_open(window: &Window, node: NodeId) -> bool {
    // While it runs, someone looks again soon.
    let Ok(parser) = window.scripts.parser.try_borrow() else { return true };
    match &*parser {
        Some(AnyParser::Html(parser)) => parser.is_open(node),
        Some(AnyParser::Xml(parser)) => parser.is_open(node),
        None => false,
    }
}

/// Gives the parser what arrived since it had nothing left. Returns whether it
/// can go on.
fn read_more(cx: &mut Cx) -> bool {
    let window = cx.window();
    let scripts = &window.scripts;
    let Some(feed) = scripts.feed.borrow().clone() else { return false };
    let (text, is_complete) = {
        let mut parser = scripts.parser.borrow_mut();
        // What a script writes now comes before the rest.
        let Some(AnyParser::Html(parser)) = parser.as_mut().filter(|_| scripts.current.get().is_none())
        else {
            return false;
        };
        if parser.has_insertion_point() {
            return false;
        }
        let (text, is_complete) = take(cx, &window, &feed);
        parser.append(&text);
        if is_complete {
            parser.close();
        }
        (text, is_complete)
    };
    if is_complete {
        scripts.feed.take();
        scripts.frame_load.set(None);
    }
    if text.is_empty() && !is_complete {
        // This is shown until more comes, so its policies have to count.
        let version = cx.world.document.borrow().version();
        if scripts.noticed.replace(version) != version {
            find_new(cx, window.document.get());
            cx.checkpoint_if_done();
        }
        return false;
    }
    true
}

/// Tells the parser that a script starts or ends.
fn enter(cx: &Cx, starts: bool) {
    if let Some(AnyParser::Html(parser)) = &mut *cx.window().scripts.parser.borrow_mut() {
        if starts { parser.enter_script() } else { parser.leave_script() }
    }
}

fn step(cx: &mut Cx) -> Option<Step> {
    let window = cx.window();
    let scripts = &window.scripts;
    let mut borrowed = scripts.parser.borrow_mut();
    let parser = borrowed.as_mut()?;
    let mut document = cx.world.document.borrow_mut();
    let outer = document.set_current(window.document.get());
    let watching = !cx.world.observers.is_empty();
    let (step, changes) = match parser {
        AnyParser::Html(parser) => parser.run_for_scripts(&mut document, watching),
        AnyParser::Xml(parser) => parser.run_for_scripts(&mut document, watching),
    };
    document.set_current(outer);
    if let AnyParser::Html(parser) = parser {
        scripts.parsed_at.set(parser.script_start());
    }
    drop(document);
    drop(borrowed);
    note_changes(cx, changes);
    Some(step)
}

/// Says what a parser changed.
pub fn note_changes(cx: &mut Cx, changes: spook_html::Changes) {
    if !changes.records.is_empty() {
        observer::parsed(cx, changes.records);
    }
    for (parent, child) in changes.slots {
        shadow::children_moved(cx, parent, &[child]);
        if cx.world.document.borrow().element(child).is_some_and(|e| e.is_html("slot")) {
            shadow::slots_moved(cx, child);
        }
    }
}

/// <https://html.spec.whatwg.org/multipage/parsing.html#the-end>
fn finish(cx: &mut Cx) {
    let window = cx.window();
    let scripts = &window.scripts;
    let document = window.document.get();
    let world = cx.world.clone();
    let info = world.info(document);
    if info.ready.get() == ReadyState::Complete {
        return;
    }
    parsed(cx, document);
    if !scripts.content_loaded.get() {
        loop {
            let next = scripts.deferred.borrow().front().cloned();
            let Some(script) = next else { break };
            if window.view.holds_scripts() || gives_way(cx, &window, &script) || !advance(cx, &script) {
                return;
            }
            scripts.deferred.borrow_mut().pop_front();
        }
        scripts.content_loaded.set(true);
        window.timeline.reached(performance::Step::ContentLoadedStart, window.now());
        events::fire_at(cx, document, "DOMContentLoaded", true, false);
        service_workers::start(&cx.world, &window);
        window.timeline.reached(performance::Step::ContentLoadedEnd, window.now());
    }
    // A listener can have stopped the page.
    if info.ready.get() == ReadyState::Complete {
        return;
    }
    let blocked = world.blocks_load(&window)
        || !scripts.ordered.borrow().is_empty()
        || !scripts.unordered.borrow().is_empty()
        || window.loads.delay_load()
        || world.players.delay_load(window.realm)
        || world.has_loading_children(&window.navigable)
        || window.navigable.is_about_to_leave(document);
    if blocked || window.is_closed.get() {
        return;
    }
    // Fonts that text needs only start to load once it is laid out.
    if !window.view.font_faces().is_empty() && !window.view.has_fonts_for_text() {
        return;
    }
    if !window.view.has_style_pictures() {
        return;
    }
    svg_loaded(cx, document);
    scripts.fill_in(cx, document, false);
    if window.document.get() != document {
        return;
    }
    // What the address points at is there by now, if it ever will be.
    let url = Some(info.url.borrow().clone()).filter(|url| url.fragment().is_some());
    if let Some(url) = url.filter(|_| !info.policies().starts_at_top()) {
        super::location::set_target(cx, document, &url);
    }
    window.timeline.reached(performance::Step::Complete, window.now());
    set_ready(cx, document, ReadyState::Complete);
    crate::svg::smil::start(&cx.world, document);
    window.timeline.reached(performance::Step::LoadStart, window.now());
    window.watch_view();
    let is_leaving = window.navigable.is_leaving();
    let load = events::create(cx, "Event", "load", [false; 3], &[]);
    events::dispatch_as(cx, window.this.into(), load, true);
    window.timeline.reached(performance::Step::LoadEnd, window.now());
    scripts.fill_in(cx, document, true);
    if window.document.get() != document {
        return;
    }
    performance::loaded(cx);
    window.view.page_loaded();
    // Every browser tells the element around it before `pageshow`, unlike HTML.
    let stream = scripts.rewrites.get();
    // Listeners may have stopped that just now.
    let is_leaving = is_leaving && window.navigable.is_leaving();
    super::navigable::loaded(cx, &window.navigable, is_leaving);
    if window.is_closed.get() || window.document.get() != document || scripts.rewrites.get() != stream {
        return;
    }
    let values = [("persisted", Value::FALSE)];
    let show = events::create(cx, "PageTransitionEvent", "pageshow", [true, true, false], &values);
    scripts.is_showing.set(true);
    events::dispatch_as(cx, window.this.into(), show, true);
    scripts.is_showing.set(false);
    super::refresh::start(cx, document);
}

/// There is nothing left to parse, which the document says before anything else
/// that comes at its end.
fn parsed(cx: &mut Cx, document: NodeId) {
    if cx.world.info(document).ready.get() != ReadyState::Loading {
        return;
    }
    find_new(cx, document);
    let is_parsing = |window: &Rc<Window>| window.scripts.parser.borrow().is_some();
    if !cx.world.open_windows().iter().any(is_parsing) {
        cx.world.document.borrow_mut().note_created(false);
    }
    watch_parsed(cx, document);
    let window = cx.window();
    window.timeline.reached(performance::Step::Interactive, window.now());
    set_ready(cx, document, ReadyState::Interactive);
}

/// <https://svgwg.org/svg2-draft/interact.html#EventLoad>
fn svg_loaded(cx: &mut Cx, document: NodeId) {
    let found: Vec<NodeId> = {
        let tree = cx.world.document.borrow();
        let is_outermost = |node: &NodeId| {
            tree.element(*node).is_some_and(|e| e.namespace == Namespace::Svg && e.name == "svg")
                && !tree
                    .parent(*node)
                    .and_then(|n| tree.element(n))
                    .is_some_and(|e| e.namespace == Namespace::Svg)
        };
        // Nothing can listen to the others.
        let matters = |node: &NodeId| {
            cx.world.wrapper(*node).is_some()
                || tree.element(*node).is_some_and(|e| e.attr("onload").is_some())
        };
        tree.descendants(document).filter(is_outermost).filter(matters).collect()
    };
    for node in found {
        events::fire_at(cx, node, "load", false, false);
    }
}

/// Pictures and style sheets from the markup send events too, and handlers of
/// the body are those of the window, which has them once the body has its object.
fn watch_parsed(cx: &mut Cx, document: NodeId) {
    let found: Vec<(NodeId, String)> = {
        let tree = cx.world.document.borrow();
        let window = cx.window();
        let mut watched = window.scripts.watched.borrow_mut();
        let html = tree.descendants(document).filter_map(|n| Some((n, tree.element(n)?)));
        html.filter(|(_, e)| {
            let is_html = e.namespace == Namespace::Html;
            super::loads::is_image(e)
                || super::loads::uses_document(e)
                || is_html && matches!(e.name.as_str(), "link" | "style" | "body" | "frameset")
                || e.namespace == Namespace::Svg && e.name == "style"
        })
        .filter(|(n, _)| watched.insert(*n))
        .map(|(n, e)| (n, e.name.clone()))
        .collect()
    };
    for (node, name) in found {
        match name.as_str() {
            "body" | "frameset" => _ = cx.wrap(node),
            // Those that a script made may be loading already.
            "img" | "image" | "feImage" | "use" | "input" => super::loads::image_connected(cx, node),
            "link" => super::loads::link_changed(cx, node),
            _ => super::loads::style_changed(cx, node),
        }
    }
}

fn set_ready(cx: &mut Cx, document: NodeId, state: ReadyState) {
    cx.world.info(document).ready.set(state);
    events::fire_at(cx, document, "readystatechange", false, false);
}

/// `document.write`, once the caller checked that it may.
pub fn write(cx: &mut Cx, text: &str) -> bool {
    let window = cx.window();
    let scripts = &window.scripts;
    let can_write = match &mut *scripts.parser.borrow_mut() {
        Some(AnyParser::Html(parser)) if parser.has_insertion_point() || scripts.opened.get() => {
            parser.write(text);
            true
        }
        _ => false,
    };
    // A script before this one has to run first.
    if can_write && scripts.blocking.borrow().is_none() {
        parse(cx);
    }
    if can_write {
        let document = window.document.get();
        find_new(cx, document);
        if scripts.opened.get() {
            // Nothing else says when this is over.
            watch_parsed(cx, document);
        }
    }
    can_write
}

pub fn may_write(cx: &Cx) -> bool {
    let window = cx.window();
    !window.scripts.aborted.get() && !window.scripts.no_writing.get()
}

/// Ends the input of a parser that `document.open()` made.
pub fn close(cx: &mut Cx) {
    let window = cx.window();
    let scripts = &window.scripts;
    if !scripts.opened.replace(false) {
        return;
    }
    if let Some(AnyParser::Html(parser)) = &mut *scripts.parser.borrow_mut() {
        parser.close();
    }
    parse(cx);
    scripts.content_loaded.set(false);
    // Callers can see that at once. The rest comes later.
    if !scripts.is_parsing() && !window.is_closed.get() {
        parsed(cx, window.document.get());
    }
    cx.world.embedder.wake_after(std::time::Duration::ZERO);
}
