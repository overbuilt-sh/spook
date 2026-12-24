//! Loading a document, off the page's thread.

use crate::downloads::Download;
use crate::network::Network;
use crate::page::{Failure, realm};
use crate::sheets::{self, LoadedSheet};
use spook_bindings::{Markup, escape, read_markup};
use spook_dom::{Document, Element, NodeId};
use spook_encoding::Encoding;
use spook_net::policies::{Destination, Policies, ReferrerPolicy};
use spook_net::{Credentials, Mode, Place, Request, Url};
use std::sync::Arc;

pub struct Loaded {
    pub url: Option<Url>,
    pub content: Content,
    pub content_type: String,
    pub encoding: Encoding,
    pub referrer: String,
    pub last_modified: Option<String>,
    /// What a header says about going elsewhere.
    pub refresh: Option<String>,
    pub network: Network,
    /// The answers that led here.
    pub before: Vec<(Url, Vec<(String, String)>)>,
    /// Why this is an error instead of the document.
    pub failure: Option<Failure>,
    /// What the server wants a name and a password for.
    pub realm: Option<String>,
}

/// Where a navigation led.
pub enum Found {
    Page(Box<Loaded>),
    File(Download),
    /// The server has nothing to show, so the old page stays.
    Nothing,
}

pub enum Content {
    /// Nothing in there runs scripts, so it is complete.
    Static(Box<Document>, Vec<LoadedSheet>),
    /// The page has to parse this itself, as scripts run in between.
    Scripted(String),
}

pub fn load(request: &Request, network: Network) -> Found {
    let url = &request.url;
    if url.scheme() == "about" {
        return Found::Page(parse(String::new(), Some(url.clone()), Encoding::Utf8, network).into());
    }
    let loaded = match network.fetch(request) {
        // <https://html.spec.whatwg.org/multipage/browsing-the-web.html#populating-a-session-history-entry>
        Ok(response) if matches!(response.status, 204 | 205) => return Found::Nothing,
        Ok(response) if request.is_file.is_some_and(|is_file| response.is_ok() && is_file(&response)) => {
            return Found::File(Download::new(response, None));
        }
        Ok(response) => {
            let Markup { text, content_type, encoding } = read_markup(&response);
            let network = network.with(Arc::new(response.policies()));
            let mut loaded = {
                let refresh = response.header("refresh").map(str::to_owned);
                parse_as(text, Some(response.url.clone()), content_type, encoding, network, refresh)
            };
            loaded.referrer = response.referrer.as_ref().map(ToString::to_string).unwrap_or_default();
            loaded.before = response.before.clone();
            loaded.last_modified = response.header("last-modified").map(str::to_owned);
            loaded.realm = realm(&response);
            loaded
        }
        Err(error) => {
            let host = url.host_str().unwrap_or(url.as_str());
            let page = format!(
                "<title>Can’t open this page</title><style>{ERROR_STYLE}</style>\
                 <h1>Can’t open this page</h1><p>{}</p><p class=detail>{}</p>",
                escape(host),
                escape(&error.to_string()),
            );
            let failure = Some(Failure::new(url.clone(), &error));
            Loaded { failure, ..parse(page, Some(url.clone()), Encoding::Utf8, network) }
        }
    };
    Found::Page(loaded.into())
}

const ERROR_STYLE: &str = "body{font-family:system-ui;max-width:32em;margin:15vh auto;padding:0 24px;\
    color:#333}h1{font-size:22px}.detail{color:#888;font-size:14px}";

pub fn parse(html: String, url: Option<Url>, encoding: Encoding, network: Network) -> Loaded {
    parse_as(html, url, "text/html".to_owned(), encoding, network, None)
}

fn parse_as(
    markup: String,
    url: Option<Url>,
    content_type: String,
    encoding: Encoding,
    network: Network,
    refresh: Option<String>,
) -> Loaded {
    let network = network.at(url.as_ref().map(Place::top).unwrap_or_default());
    let document =
        if content_type == "text/html" { spook_html::parse(&markup) } else { spook_html::parse_xml(&markup) };
    let base = base(&document, document.root(), url.as_ref());
    network.set_client(url.clone());
    // Scripts and servers want to hear of what a policy did not allow.
    let preview = network.policies.preview();
    read_metas(&document, url.as_ref(), &preview);
    let content = if has_scripts(&document) || refresh.is_some() || preview.has_csp() {
        start_early(&document, base.as_ref(), preview, &network);
        Content::Scripted(markup)
    } else {
        network.policies.replace(&preview);
        let sheets = sheets::gather(&document, base.as_ref(), encoding, &network);
        Content::Static(document.into(), sheets)
    };
    let (referrer, last_modified) = (String::new(), None);
    let (before, failure) = (Vec::new(), None);
    Loaded {
        url,
        content,
        content_type,
        encoding,
        referrer,
        last_modified,
        refresh,
        network,
        before,
        failure,
        realm: None,
    }
}

/// Takes in the policies that the head of a document names.
fn read_metas(document: &Document, url: Option<&Url>, policies: &Policies) {
    let blank = || Url::parse("about:blank").expect("this is a valid address");
    for node in document.descendants(document.root()) {
        spook_bindings::read_meta(document, node, &url.cloned().unwrap_or_else(blank), policies);
    }
}

/// What addresses in a document are relative to.
pub fn base(document: &Document, root: NodeId, url: Option<&Url>) -> Option<Url> {
    let mut elements = document.descendants(root).filter_map(|n| document.element(n));
    let href = elements.find_map(|e| e.attr("href").filter(|_| e.name == "base"));
    href.and_then(|href| resolve(url, href)).or_else(|| url.cloned())
}

/// Whether anything in a document could run a script without the user, moves,
/// goes elsewhere after a while, or shows other documents, which may.
fn has_scripts(document: &Document) -> bool {
    let mut elements = document.descendants(document.root()).filter_map(|n| document.element(n));
    document.has_animations()
        || elements.any(|element| {
            (element.name == "script" && is_script(element))
                || matches!(element.name.as_str(), "iframe" | "frame")
                || element.attr("http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("refresh"))
                || element.attributes.iter().any(|a| a.name.starts_with("on") && !a.value.trim().is_empty())
        })
}

/// Whether this is a script and not data for one.
fn is_script(element: &Element) -> bool {
    let kind = element.attr("type").unwrap_or("").trim().to_ascii_lowercase();
    kind.is_empty() || kind == "module" || kind.contains("javascript") || kind.contains("ecmascript")
}

/// Asks for scripts and style sheets while the page is still being set up.
///
/// The document has the policies in its markup only once that is parsed, but
/// what they do not allow should not be sent either.
fn start_early(document: &Document, base: Option<&Url>, policies: Policies, network: &Network) {
    let policies = Arc::new(policies);
    let start = |element: &Element, url: Url, destination, mode, credentials| {
        let request = Request {
            mode,
            credentials,
            destination,
            referrer_policy: element
                .attr("referrerpolicy")
                .and_then(ReferrerPolicy::from_name)
                .unwrap_or_default(),
            nonce: spook_bindings::nonce_of(element).to_owned(),
            integrity: element.attr("integrity").unwrap_or("").to_owned(),
            is_from_parser: true,
            policies: Some(policies.clone()),
            ..network.request(url)
        };
        if request.is_allowed() {
            network.start_early(request);
        }
    };
    let is_web = |url: &Url| matches!(url.scheme(), "http" | "https");
    for (element, url) in sheets::addresses(document, base).filter(|(_, url)| is_web(url)) {
        let cors = element.attr("crossorigin").map(spook_bindings::credentials);
        let mode = if cors.is_some() { Mode::Cors } else { Mode::NoCors };
        start(element, url, Destination::Style, mode, cors.unwrap_or_default());
    }
    for element in document.descendants(document.root()).filter_map(|n| document.element(n)) {
        let is_module = element.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("module"));
        let (address, is_module) = match element.name.as_str() {
            "script" if is_script(element) => (element.attr("src"), is_module),
            "link" if element.attr("rel").is_some_and(|r| r.eq_ignore_ascii_case("modulepreload")) => {
                (element.attr("href"), true)
            }
            _ => continue,
        };
        let Some(url) = address.and_then(|a| resolve(base, a)).filter(is_web) else { continue };
        let cors = element.attr("crossorigin").map(spook_bindings::credentials);
        let cors = cors.or(is_module.then_some(Credentials::SameOrigin));
        let mode = if cors.is_some() { Mode::Cors } else { Mode::NoCors };
        start(element, url, Destination::Script, mode, cors.unwrap_or_default());
    }
}

pub fn resolve(base: Option<&Url>, href: &str) -> Option<Url> {
    let href = href.trim();
    match base {
        Some(base) => base.join(href).ok(),
        None => Url::parse(href).ok(),
    }
}
