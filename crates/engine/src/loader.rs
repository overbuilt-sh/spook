//! Loading a document, off the page's thread.

use crate::network::Network;
use crate::sheets::{self, LoadedSheet};
use spook_dom::{Document, Element};
use spook_encoding::Encoding;
use spook_net::{Mode, Request, Response, Url};

pub struct Loaded {
    pub url: Option<Url>,
    pub content: Content,
    pub content_type: String,
    pub encoding: Encoding,
    pub referrer: String,
    pub last_modified: Option<String>,
    pub network: Network,
}

pub enum Content {
    /// Nothing in there runs scripts, so it is complete.
    Static(Document, Vec<LoadedSheet>),
    /// The page has to parse this itself, as scripts run in between.
    Scripted(String),
}

pub fn load(request: &Request, network: Network) -> Loaded {
    let url = &request.url;
    if url.scheme() == "about" {
        return parse(String::new(), Some(url.clone()), Encoding::Utf8, network);
    }
    match network.fetch(request) {
        Ok(response) => {
            let is_xml = is_xml(&response.mime_type());
            let mut loaded = if is_xml {
                let (text, encoding) = spook_html::decode_xml(&response.body, response.charset().as_deref());
                parse_as(text, Some(response.url.clone()), response.mime_type(), encoding, network)
            } else {
                let encoding = encoding_of(&response);
                parse(to_html(&response, encoding), Some(response.url.clone()), encoding, network)
            };
            loaded.referrer = request.referrer.as_ref().map(ToString::to_string).unwrap_or_default();
            loaded.last_modified = response.header("last-modified").map(str::to_owned);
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
            parse(page, Some(url.clone()), Encoding::Utf8, network)
        }
    }
}

const ERROR_STYLE: &str = "body{font-family:system-ui;max-width:32em;margin:15vh auto;padding:0 24px;\
    color:#333}h1{font-size:22px}.detail{color:#888;font-size:14px}";

fn is_xml(mime_type: &str) -> bool {
    matches!(mime_type, "text/xml" | "application/xml") || mime_type.ends_with("+xml")
}

fn encoding_of(response: &Response) -> Encoding {
    let declared = response.charset();
    let found = if matches!(response.mime_type().as_str(), "" | "text/html") {
        spook_html::encoding(&response.body, declared.as_deref())
    } else {
        declared.as_deref().and_then(Encoding::from_label)
    };
    // The web relies on pages that forgot to say so not being UTF-8. Nobody
    // can say so for files.
    let is_utf8 = || {
        let is_new = response.url.scheme() == "file" || response.mime_type() == "application/json";
        is_new && std::str::from_utf8(&response.body).is_ok()
    };
    found.unwrap_or_else(|| if is_utf8() { Encoding::Utf8 } else { Encoding::WINDOWS_1252 })
}

fn to_html(response: &Response, encoding: Encoding) -> String {
    let text = spook_encoding::decode(&response.body, encoding);
    match response.mime_type().as_str() {
        "" | "text/html" => text,
        kind if kind.starts_with("text/") || kind == "application/json" => {
            format!("<pre>\n{}</pre>", escape(&text))
        }
        kind => format!("<p>Spook can’t show this kind of file yet ({}).", escape(kind)),
    }
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

pub fn parse(html: String, url: Option<Url>, encoding: Encoding, network: Network) -> Loaded {
    parse_as(html, url, "text/html".to_owned(), encoding, network)
}

fn parse_as(
    markup: String,
    url: Option<Url>,
    content_type: String,
    encoding: Encoding,
    network: Network,
) -> Loaded {
    let document =
        if content_type == "text/html" { spook_html::parse(&markup) } else { spook_html::parse_xml(&markup) };
    let base = base(&document, url.as_ref());
    let content = if has_scripts(&document) {
        start_early(&document, url.as_ref(), base.as_ref(), &network);
        Content::Scripted(markup)
    } else {
        let sheets = sheets::gather(&document, base.as_ref(), url.as_ref(), encoding, &network);
        Content::Static(document, sheets)
    };
    Loaded { url, content, content_type, encoding, referrer: String::new(), last_modified: None, network }
}

/// What addresses in a document are relative to.
pub fn base(document: &Document, url: Option<&Url>) -> Option<Url> {
    let mut elements = document.descendants(document.root()).filter_map(|n| document.element(n));
    let href = elements.find_map(|e| e.attr("href").filter(|_| e.name == "base"));
    href.and_then(|href| resolve(url, href)).or_else(|| url.cloned())
}

/// Whether anything in a document could run a script without the user.
fn has_scripts(document: &Document) -> bool {
    document.descendants(document.root()).filter_map(|n| document.element(n)).any(|element| {
        (element.name == "script" && is_script(element))
            || element.attributes.iter().any(|a| a.name.starts_with("on") && !a.value.trim().is_empty())
    })
}

/// Whether this is a script and not data for one.
fn is_script(element: &Element) -> bool {
    let kind = element.attr("type").unwrap_or("").trim().to_ascii_lowercase();
    kind.is_empty() || kind == "module" || kind.contains("javascript") || kind.contains("ecmascript")
}

/// Asks for scripts and style sheets while the page is still being set up.
fn start_early(document: &Document, client: Option<&Url>, base: Option<&Url>, network: &Network) {
    let get = |url: Url| Request::get(url, client.cloned());
    let is_web = |url: &Url| matches!(url.scheme(), "http" | "https");
    sheets::addresses(document, base).filter(is_web).for_each(|url| network.start_early(get(url)));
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
        let with_cors = is_module || element.attr("crossorigin").is_some();
        // Whether to send cookies elsewhere depends on more.
        if with_cors && client.is_none_or(|client| client.origin() != url.origin()) {
            continue;
        }
        let mode = if with_cors { Mode::Cors } else { Mode::NoCors };
        network.start_early(Request { mode, ..get(url) });
    }
}

pub fn resolve(base: Option<&Url>, href: &str) -> Option<Url> {
    let href = href.trim();
    match base {
        Some(base) => base.join(href).ok(),
        None => Url::parse(href).ok(),
    }
}
