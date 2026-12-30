//! Looking ahead in a document, to ask for what the page will need while its
//! scripts still run or wait: <https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parsing>

use crate::link_header;
use crate::loader::resolve_in;
use crate::network::Network;
use crate::responsive;
use crate::sheets;
use spook_bindings::{
    Connect, PictureSource, credentials, is_for_image, nonce_of, preload_request, read_meta,
};
use spook_dom::{Document, Element, NodeId};
use spook_encoding::Encoding;
use spook_html::{Options, Parser, Step};
use spook_net::policies::{Destination, Policies, ReferrerPolicy};
use spook_net::{Credentials, Mode, Priority, Request, Response, Url};
use std::sync::Arc;

/// Pictures that are asked for before a layout shows whether they are visible.
const MAX_IMAGES: usize = 32;

/// A document that is parsed without running anything. If there is nothing to
/// run, it is the one to show.
pub struct Lookahead {
    document: Document,
    /// Nothing for XML, which comes at once.
    parser: Option<Parser>,
    client: Option<Url>,
    base: Option<Url>,
    has_base: bool,
    encoding: Encoding,
    /// What the document allows itself as far as it was read. The page finds
    /// out by itself, but what is not allowed should not be sent either.
    policies: Arc<Policies>,
    network: Network,
    /// See [`Document::created_since`].
    mark: usize,
    images: usize,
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
            base: client.clone(),
            client,
            has_base: false,
            encoding,
            policies,
            network,
            mark: 0,
            images: 0,
            has_scripts: false,
        }
    }

    pub fn of_xml(document: Document, client: Option<Url>, encoding: Encoding, network: Network) -> Self {
        let mut ahead = Self { document, parser: None, ..Self::new(client, encoding, network) };
        ahead.look();
        ahead
    }

    /// Sets the encoding of a document that has only now told it.
    pub fn set_encoding(&mut self, encoding: Encoding) {
        self.encoding = encoding;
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
                }
            }
        }
    }

    /// Reads more of the document.
    pub fn push(&mut self, text: &str) {
        if let Some(parser) = &mut self.parser {
            parser.append(text);
        }
        self.run();
    }

    fn run(&mut self) {
        if let Some(parser) = &mut self.parser {
            while let Step::Script(_) = parser.run(&mut self.document) {}
        }
        self.look();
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
        self.run();
        // The parser also changes what it made before, such as the body.
        let mut elements = self.document.descendants(self.document.root());
        let has_scripts = elements.any(|n| self.document.element(n).is_some_and(may_run));
        let needs_page = has_scripts || self.needs_page();
        (self.document, self.base, self.policies, needs_page)
    }

    /// Finds what is new.
    fn look(&mut self) {
        let document = std::mem::take(&mut self.document);
        let (created, mark) = document.created_since(self.mark);
        self.mark = mark;
        for node in created {
            let Some(element) = document.element(node) else { continue };
            let may_run = may_run(element);
            let matters = matches!(element.name.as_str(), "base" | "meta" | "link" | "script" | "img");
            // Templates have theirs elsewhere.
            if (matters || may_run) && document.root_of(node) == document.root() {
                self.has_scripts |= may_run;
                self.found(&document, node, element);
            }
        }
        self.document = document;
    }

    fn found(&mut self, document: &Document, node: NodeId, element: &Element) {
        match element.name.as_str() {
            "base" if !self.has_base => {
                if let Some(href) = element.attr("href") {
                    self.base = resolve_in(self.encoding, self.client.as_ref(), href).or(self.base.take());
                    self.has_base = true;
                }
            }
            "meta" => {
                let blank = || Url::parse("about:blank").expect("this is a valid address");
                let url = self.client.clone().unwrap_or_else(blank);
                read_meta(document, node, &url, &self.policies);
            }
            "link" => self.link(element),
            "script" if is_script(element) => {
                let is_module = element.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("module"));
                self.script(element, "src", is_module);
            }
            "img" => {
                let is_lazy = responsive::is_lazy(element);
                let has_choice = responsive::has_choice(document, node, element);
                let choice = match self.network.screen {
                    _ if is_lazy => None,
                    Some(screen) => responsive::choose(document, node, screen, None),
                    // Only the page knows then.
                    None if has_choice => None,
                    None => responsive::plain(element),
                };
                let Some(choice) = choice else { return };
                let Some(url) = self.resolve(&choice.address) else { return };
                self.images += 1;
                if self.images <= MAX_IMAGES {
                    let source = PictureSource::chosen(element, url.clone(), &choice);
                    self.start(source.request(self.network.request(url)));
                }
            }
            _ => {}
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
            self.script(element, "href", true);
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

    fn script(&self, element: &Element, attribute: &str, is_module: bool) {
        // Those that are only for old browsers are not run.
        if attribute == "src" && !is_module && element.attr("nomodule").is_some() {
            return;
        }
        let Some(url) = element.attr(attribute).and_then(|address| self.resolve(address)) else { return };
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
        resolve_in(self.encoding, self.base.as_ref(), address)
            .filter(|url| matches!(url.scheme(), "http" | "https"))
    }

    fn start(&self, request: Request) {
        let request = Request { is_from_parser: true, policies: Some(self.policies.clone()), ..request };
        if request.is_allowed() {
            self.network.start_early(request);
        }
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
