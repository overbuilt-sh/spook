//! Looking ahead in a document, to ask for what the page will need while its
//! scripts still run or wait: <https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parsing>

use crate::link_header;
use crate::loader::{resolve, resolve_in};
use crate::network::Network;
use crate::responsive::{self, Screen};
use crate::sheets;
use spook_bindings::{
    Connect, PictureChoice, PictureSource, credentials, dictionary_request, is_for_image, nonce_of,
    preload_request, read_meta,
};
use spook_css::imports;
use spook_dom::{Document, Element, Namespace, NodeId};
use spook_encoding::Encoding;
use spook_html::{Options, Parser, Step};
use spook_net::policies::{Destination, Inline, Policies, ReferrerPolicy};
use spook_net::{Credentials, Mode, Priority, Request, Response, Url};
use std::sync::Arc;

/// Pictures that are asked for before a layout shows whether they are visible.
const MAX_IMAGES: usize = 32;
/// How much is asked for early at all, as each answer is kept until something
/// uses it. The page asks for the rest itself.
const MAX_REQUESTS: usize = 500;

/// Whether the page has asked for a picture already.
type IsKnown<'a> = &'a dyn Fn(&PictureSource) -> bool;

/// How much was asked for early.
#[derive(Clone, Copy, Default)]
pub struct Spent {
    images: usize,
    requests: usize,
}

/// What the addresses in a document are relative to.
#[derive(Clone)]
pub struct Bases {
    /// What counts without a `<base>`, and for the first one.
    pub fallback: Option<Url>,
    pub now: Option<Url>,
    /// Whether there was a `<base>`. Others do not count then.
    pub is_final: bool,
}

/// A document that is parsed without running anything. If there is nothing to
/// run, it is the one to show.
pub struct Lookahead {
    document: Document,
    /// Nothing for XML, which comes at once.
    parser: Option<Parser>,
    client: Option<Url>,
    bases: Bases,
    /// That of the document.
    encoding: Encoding,
    /// What the document allows itself as far as it was read. The page finds
    /// out by itself, but what is not allowed should not be sent either.
    policies: Arc<Policies>,
    network: Network,
    /// See [`Document::created_since`].
    mark: usize,
    /// A `<style>` that more text may come for.
    open_style: Option<NodeId>,
    spent: Spent,
    has_scripts: bool,
}

impl Lookahead {
    pub fn new(client: Option<Url>, encoding: Encoding, network: Network) -> Self {
        let document = Document::new();
        // What is in a `<noscript>` is text, and not something to load.
        let options = Options { shadow_roots: true, scripting: true };
        let mut parser = Parser::new("", document.root(), options);
        parser.keep_open();
        // Scripts and servers want to hear of what a policy did not allow.
        let policies = Arc::new(network.policies.preview());
        Self {
            document,
            parser: Some(parser),
            bases: Bases { fallback: client.clone(), now: client.clone(), is_final: false },
            client,
            encoding,
            policies,
            network,
            mark: 0,
            open_style: None,
            spent: Spent::default(),
            has_scripts: false,
        }
    }

    pub fn of_xml(document: Document, client: Option<Url>, encoding: Encoding, network: Network) -> Self {
        let mut ahead = Self { document, parser: None, ..Self::new(client, encoding, network) };
        ahead.look(&|_| false);
        ahead
    }

    /// One for what comes after a script that the parser of a page waits for.
    /// See [`spook_html::Ahead`].
    pub fn behind(
        (document, parser): (Document, Parser),
        bases: Bases,
        encoding: Encoding,
        network: Network,
    ) -> Self {
        // The page itself sees to the elements that are open.
        let (_, mark) = document.created_since(usize::MAX);
        let parser = Some(parser);
        Self { document, parser, bases, mark, ..Self::new(network.client(), encoding, network) }
    }

    /// Sets the encoding of a document that has only now told it.
    pub fn set_encoding(&mut self, encoding: Encoding) {
        self.encoding = encoding;
    }

    /// Reads what there is and then more, without asking for much more than was
    /// `spent` already.
    pub fn go_on(&mut self, text: &str, screen: Option<Screen>, spent: &mut Spent, is_known: IsKnown) {
        self.network.screen = screen;
        self.spent = *spent;
        self.read(text, is_known);
        *spent = self.spent;
    }

    /// Looks at what a response names before its content does:
    /// <https://html.spec.whatwg.org/multipage/semantics.html#processing-link-headers>
    pub fn links(&mut self, response: &Response) {
        for (_, value) in response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("link")) {
            for attributes in link_header::parse(value) {
                let mut scratch = Document::new();
                let node = scratch.create_element("link", attributes);
                let element = scratch.element(node).expect("this was just made");
                if !sheets::is_external(element) {
                    self.link(element);
                    self.dictionary(element);
                }
            }
        }
    }

    /// Has something loaded once the page is there that answers can be compressed
    /// with. The page itself sees to those in the markup.
    fn dictionary(&self, element: &Element) {
        let url = element.attr("href").and_then(|address| self.resolve(address));
        let Some(request) = url.and_then(|url| dictionary_request(element, url, self.client.clone())) else {
            return;
        };
        // Whether others apply is up to the page, which knows its size.
        if element.attr("media").is_none() {
            let policies = Some(self.network.policies.clone());
            self.network.start_late(Request { policies, ..request });
        }
    }

    /// Reads more of the document.
    pub fn push(&mut self, text: &str) {
        self.read(text, &|_| false);
    }

    fn read(&mut self, text: &str, is_known: IsKnown) {
        if let Some(parser) = &mut self.parser {
            parser.append(text);
        }
        self.run(is_known);
    }

    fn run(&mut self, is_known: IsKnown) {
        if let Some(parser) = &mut self.parser {
            while let Step::Script(_) = parser.run(&mut self.document) {}
        }
        self.look(is_known);
    }

    /// Whether the page has to parse this itself, as scripts run in between or
    /// something moves.
    pub fn needs_page(&self) -> bool {
        self.has_scripts || self.document.has_animations() || self.policies.has_csp()
    }

    /// The document, what its addresses are relative to, its policies, and
    /// whether the page has to parse it again.
    pub fn finish(mut self) -> (Document, Option<Url>, Arc<Policies>, bool) {
        if let Some(parser) = &mut self.parser {
            parser.close();
        }
        self.run(&|_| false);
        // The parser also changes what it made before, such as the body.
        let mut elements = self.document.descendants(self.document.root());
        let has_scripts = elements.any(|n| self.document.element(n).is_some_and(may_run));
        let needs_page = has_scripts || self.needs_page();
        (self.document, self.bases.now, self.policies, needs_page)
    }

    /// Finds what is new.
    fn look(&mut self, is_known: IsKnown) {
        let document = std::mem::take(&mut self.document);
        let (created, mark) = document.created_since(self.mark);
        self.mark = mark;
        let is_open = |node| self.parser.as_ref().is_some_and(|parser| parser.is_open(node));
        let is_style =
            |node: &NodeId| document.element(*node).is_some_and(|e| e.name == "style" && sheets::is_css(e));
        let mut styles: Vec<_> = self.open_style.take().into_iter().collect();
        styles.extend(created.iter().copied().filter(is_style));
        // Only the last one can be. Its first rules may still lack their end.
        self.open_style = styles.pop_if(|node| is_open(*node));
        let mut styles = styles.into_iter().peekable();
        for node in created {
            // In order, as a `<base>` only counts for what follows.
            while let Some(style) = styles.next_if(|style| style.index() <= node.index()) {
                self.style(&document, style);
            }
            let Some(element) = document.element(node) else { continue };
            let may_run = may_run(element);
            let matters = matches!(
                element.name.as_str(),
                "base" | "meta" | "link" | "script" | "img" | "image" | "video"
            );
            // Templates have theirs elsewhere, unless that is a shadow root.
            if (matters || may_run) && document.shadow_including_root(node) == document.root() {
                self.has_scripts |= may_run;
                self.found(&document, node, element, is_known);
            }
        }
        for style in styles {
            self.style(&document, style);
        }
        self.document = document;
    }

    /// Asks for what the rules in a `<style>` import. The page only gets to that
    /// after all style sheets and scripts before it.
    fn style(&mut self, document: &Document, node: NodeId) {
        let Some(element) = document.element(node) else { return };
        let is_known = matches!(element.namespace, Namespace::Html | Namespace::Svg);
        if !is_known || document.shadow_including_root(node) != document.root() {
            return;
        }
        let css = document.text_content(node);
        let found = imports(&css);
        let allows =
            |policies: &Policies| policies.would_allow_inline(Inline::Style, nonce_of(element), &css);
        if found.is_empty() || !allows(&self.network.policies) || !allows(&self.policies) {
            return;
        }
        for import in found.iter().filter(|import| !import.url.trim().is_empty()) {
            let url = resolve(self.bases.now.as_ref(), &import.url);
            if let Some(url) = url.filter(|url| matches!(url.scheme(), "http" | "https")) {
                self.start(Request { destination: Destination::Style, ..self.network.request(url) });
            }
        }
    }

    fn found(&mut self, document: &Document, node: NodeId, element: &Element, is_known: IsKnown) {
        let (is_html, is_svg) = (element.namespace == Namespace::Html, element.namespace == Namespace::Svg);
        // What is in a shadow tree says nothing about the document.
        let is_in_tree = document.root_of(node) == document.root();
        match element.name.as_str() {
            "base" if is_html && is_in_tree && !self.bases.is_final => {
                if let Some(href) = element.attr("href") {
                    let is_allowed = |url: &Url| {
                        !matches!(url.scheme(), "data" | "javascript") && self.policies.would_allow_base(url)
                    };
                    let fallback = self.bases.fallback.as_ref();
                    let base = resolve_in(self.encoding, fallback, href).filter(is_allowed);
                    self.bases.now = base.or(self.bases.fallback.clone());
                    self.bases.is_final = true;
                }
            }
            "meta" if is_html && is_in_tree => {
                let blank = || Url::parse("about:blank").expect("this is a valid address");
                let url = self.client.clone().unwrap_or_else(blank);
                read_meta(document, node, &url, &self.policies);
            }
            "link" if is_html => self.link(element),
            "script" if is_script(element) => {
                let is_module = element.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("module"));
                let address = match element.namespace {
                    Namespace::Html => element.attr("src"),
                    Namespace::Svg => spook_svg::href(element),
                    _ => None,
                };
                self.script(element, address, is_module);
            }
            "img" if is_html => {
                let is_lazy = responsive::is_lazy(element);
                let has_choice = responsive::has_choice(document, node, element);
                let choice = match self.network.screen {
                    _ if is_lazy => None,
                    Some(screen) => responsive::choose(document, node, screen, None),
                    // Only the page knows then.
                    None if has_choice => None,
                    None => responsive::plain(element),
                };
                if let Some(choice) = choice {
                    self.picture(element, &choice, is_known);
                }
            }
            "image" if is_svg => {
                // Others are elements of the page.
                let address = spook_svg::href(element).filter(|address| !address.trim().starts_with('#'));
                self.only_picture(element, address, is_known);
            }
            "video" if is_html && !responsive::is_lazy(element) => {
                self.only_picture(element, element.attr("poster"), is_known);
            }
            _ => {}
        }
    }

    /// A picture without any others to choose from.
    fn only_picture(&mut self, element: &Element, address: Option<&str>, is_known: IsKnown) {
        if let Some(address) = address {
            let choice = PictureChoice { address: address.to_owned(), density: 1.0, is_from_set: false };
            self.picture(element, &choice, is_known);
        }
    }

    fn picture(&mut self, element: &Element, choice: &PictureChoice, is_known: IsKnown) {
        if self.spent.images >= MAX_IMAGES {
            return;
        }
        let Some(url) = self.resolve(&choice.address) else { return };
        let source = PictureSource::chosen(element, url.clone(), choice);
        // Nothing would use another answer.
        if !is_known(&source) && self.start(source.request(self.network.request(url))) {
            self.spent.images += 1;
        }
    }

    fn link(&mut self, element: &Element) {
        let rel = element.attr("rel").unwrap_or("").to_ascii_lowercase();
        let has = |word: &str| rel.split_ascii_whitespace().any(|own| own == word);
        let set = element.attr("imagesrcset").filter(|_| has("preload") && is_for_image(element));
        let choice = match (set, self.network.screen) {
            (Some(set), Some(screen)) => {
                let sizes = element.attr("imagesizes").unwrap_or("");
                responsive::choose_set(set, sizes, element.attr("href"), screen).map(|choice| choice.address)
            }
            (Some(_), None) => return,
            (None, _) => element.attr("href").map(str::to_owned),
        };
        let Some(url) = choice.and_then(|address| self.resolve(&address)) else { return };
        if sheets::is_external(element) {
            let cors = element.attr("crossorigin").map(credentials);
            self.start(self.request(element, url, Destination::Style, cors));
        } else if has("modulepreload") {
            self.script(element, element.attr("href"), true);
        } else if has("preload") {
            // Whether others apply is up to the page, which knows its size.
            if element.attr("media").is_none()
                && let Some(request) = preload_request(element, url, self.client.clone())
            {
                self.start(request);
            }
        } else if has("preconnect") || has("dns-prefetch") {
            let how = Connect::of(element);
            self.network.connect(&url, Some(&self.network.place), how);
        }
    }

    fn script(&mut self, element: &Element, address: Option<&str>, is_module: bool) {
        // Those that are only for old browsers are not run.
        if !is_module && element.attr("nomodule").is_some() {
            return;
        }
        let Some(url) = address.and_then(|address| self.resolve(address)) else { return };
        let cors = element.attr("crossorigin").map(credentials);
        let cors = cors.or(is_module.then_some(Credentials::SameOrigin));
        let mut request = self.request(element, url, Destination::Script, cors);
        // Nothing waits for these.
        if element.attr("async").is_some() && request.priority == Priority::Auto {
            request.priority = Priority::Low;
        }
        request.can_wait = !is_module && element.attr("defer").is_some();
        self.start(request);
    }

    fn request(
        &self,
        element: &Element,
        url: Url,
        destination: Destination,
        cors: Option<Credentials>,
    ) -> Request {
        Request {
            mode: if cors.is_some() { Mode::Cors } else { Mode::NoCors },
            credentials: cors.unwrap_or_default(),
            destination,
            priority: element.attr("fetchpriority").map(Priority::from_name).unwrap_or_default(),
            referrer_policy: element
                .attr("referrerpolicy")
                .and_then(ReferrerPolicy::from_name)
                .unwrap_or_default(),
            nonce: nonce_of(element).to_owned(),
            integrity: element.attr("integrity").unwrap_or("").to_owned(),
            ..self.network.request(url)
        }
    }

    fn resolve(&self, address: &str) -> Option<Url> {
        if address.trim().is_empty() {
            return None;
        }
        resolve_in(self.encoding, self.bases.now.as_ref(), address)
            .filter(|url| matches!(url.scheme(), "http" | "https"))
    }

    /// Returns whether this is the first to ask for it.
    fn start(&mut self, request: Request) -> bool {
        if self.spent.requests >= MAX_REQUESTS {
            return false;
        }
        // Scripts may have added a policy to the page that is not in the markup.
        let policies = Some(self.network.policies.clone());
        let request = Request { is_from_parser: true, policies, ..request };
        if !request.is_allowed() {
            return false;
        }
        let request = Request { policies: Some(self.policies.clone()), ..request };
        let is_new = request.is_allowed() && self.network.start_early(request);
        self.spent.requests += usize::from(is_new);
        is_new
    }
}

/// Whether an element could run a script without the user, plays something,
/// shows another document, which may do so, goes elsewhere after a while, takes
/// the focus, or has rules or pictures that only the page's thread follows.
fn may_run(element: &Element) -> bool {
    let has_rules =
        || element.attr("type").is_some_and(|t| t.trim().eq_ignore_ascii_case("speculationrules"));
    (element.name == "script" && (is_script(element) || has_rules()))
        || matches!(element.name.as_str(), "iframe" | "frame" | "audio" | "video")
        || element.object_document().is_some()
        || element.attr("autofocus").is_some()
        || responsive::is_lazy(element)
        || element.attr("http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("refresh"))
        || element.attributes.iter().any(|a| a.name.starts_with("on") && !a.value.trim().is_empty())
}

/// Whether this is a script and not data for one.
fn is_script(element: &Element) -> bool {
    let kind = element.attr("type").unwrap_or("").trim().to_ascii_lowercase();
    kind.is_empty() || kind == "module" || kind.contains("javascript") || kind.contains("ecmascript")
}
