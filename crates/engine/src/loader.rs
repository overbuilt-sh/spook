//! Loading a document and its style sheets, off the page's thread.

use spook_dom::Document;
use spook_net::{Response, Url, fetch};
use std::thread;

/// Style sheets loaded per page. More are ignored.
const MAX_STYLESHEETS: usize = 64;

pub struct Loaded {
    pub url: Option<Url>,
    pub document: Document,
    /// Author style sheets in document order.
    pub stylesheets: Vec<String>,
}

pub fn load(url: &Url, initiator: Option<&Url>) -> Loaded {
    if url.scheme() == "about" {
        return parse("", Some(url.clone()));
    }
    match fetch(url, initiator) {
        Ok(response) => {
            let loaded = if is_xml(&response.mime_type) {
                let text = spook_html::decode(&response.body, response.charset.as_deref());
                gather(spook_html::parse_xml(&text), Some(response.url))
            } else {
                parse(&to_html(&response), Some(response.url))
            };
            if needs_scripts(&loaded.document) { explain_scripts(loaded) } else { loaded }
        }
        Err(error) => {
            let host = url.host_str().unwrap_or(url.as_str());
            let page = format!(
                "<title>Can’t open this page</title><style>{ERROR_STYLE}</style>\
                 <h1>Can’t open this page</h1><p>{}</p><p class=detail>{}</p>",
                escape(host),
                escape(&error.to_string()),
            );
            parse(&page, Some(url.clone()))
        }
    }
}

/// Whether a page is empty until its scripts fill it in.
fn needs_scripts(document: &Document) -> bool {
    let mut scripts = false;
    for node in document.descendants(document.root()) {
        if let Some(element) = document.element(node) {
            match element.name.as_str() {
                "script" => scripts = true,
                "img" | "svg" | "input" | "button" | "iframe" | "video" | "canvas" => return false,
                _ => {}
            }
        } else if document.text(node).is_some_and(|t| !t.trim().is_empty()) {
            let parent = document.parent(node).and_then(|p| document.element(p));
            let hidden = ["script", "style", "title", "noscript", "template"];
            if parent.is_none_or(|p| !hidden.contains(&p.name.as_str())) {
                return false;
            }
        }
    }
    scripts
}

/// Stands in for a page that would otherwise be blank. Scripts are not
/// supported yet.
fn explain_scripts(loaded: Loaded) -> Loaded {
    let title = loaded
        .document
        .descendants(loaded.document.root())
        .find(|n| loaded.document.element(*n).is_some_and(|e| e.name == "title"))
        .map(|n| loaded.document.text_content(n))
        .unwrap_or_default();
    let host = loaded.url.as_ref().and_then(Url::host_str).unwrap_or("This page");
    let page = format!(
        "<title>{}</title><style>{ERROR_STYLE}</style><h1>This page needs JavaScript</h1>\
         <p>{} loaded, but it is empty until its scripts run, and Spook can’t run scripts yet.</p>",
        escape(&title),
        escape(host),
    );
    parse(&page, loaded.url)
}

const ERROR_STYLE: &str = "body{font-family:system-ui;max-width:32em;margin:15vh auto;padding:0 24px;\
    color:#333}h1{font-size:22px}.detail{color:#888;font-size:14px}";

fn is_xml(mime_type: &str) -> bool {
    matches!(mime_type, "text/xml" | "application/xml") || mime_type.ends_with("+xml")
}

fn to_html(response: &Response) -> String {
    let text = spook_html::decode(&response.body, response.charset.as_deref());
    match response.mime_type.as_str() {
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

pub fn parse(html: &str, url: Option<Url>) -> Loaded {
    gather(spook_html::parse(html), url)
}

/// Loads the style sheets a document asks for.
fn gather(document: Document, url: Option<Url>) -> Loaded {
    let base = document
        .descendants(document.root())
        .filter_map(|n| document.element(n))
        .find(|e| e.name == "base")
        .and_then(|e| resolve(url.as_ref(), e.attr("href")?))
        .or_else(|| url.clone());

    enum Sheet {
        Inline(String),
        External(Option<thread::JoinHandle<Option<String>>>),
    }
    let mut sheets = Vec::new();
    for node in document.descendants(document.root()) {
        let Some(element) = document.element(node) else { continue };
        if sheets.len() == MAX_STYLESHEETS {
            break;
        }
        let media = element.attr("media").unwrap_or("").to_owned();
        match element.name.as_str() {
            "style" => sheets.push(Sheet::Inline(with_media(document.text_content(node), &media))),
            "link" if is_stylesheet(element) => {
                let Some(target) = element.attr("href").and_then(|h| resolve(base.as_ref(), h)) else {
                    continue;
                };
                let initiator = url.clone();
                let task = move || {
                    let response = fetch(&target, initiator.as_ref()).ok()?;
                    let is_css = matches!(response.mime_type.as_str(), "" | "text/css");
                    (response.status < 400 && is_css).then(|| {
                        with_media(spook_html::decode(&response.body, response.charset.as_deref()), &media)
                    })
                };
                sheets.push(Sheet::External(thread::Builder::new().spawn(task).ok()));
            }
            _ => {}
        }
    }
    let stylesheets = sheets
        .into_iter()
        .filter_map(|sheet| match sheet {
            Sheet::Inline(css) => Some(css),
            Sheet::External(task) => task?.join().ok()?,
        })
        .collect();
    Loaded { url, document, stylesheets }
}

fn is_stylesheet(element: &spook_dom::Element) -> bool {
    let has = |word: &str| {
        element.attr("rel").unwrap_or("").split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case(word))
    };
    has("stylesheet") && !has("alternate") && element.attr("disabled").is_none()
}

fn with_media(css: String, media: &str) -> String {
    if media.trim().is_empty() || media.contains(['{', '}', ';']) {
        return css;
    }
    format!("@media {media} {{\n{css}\n}}")
}

pub fn resolve(base: Option<&Url>, href: &str) -> Option<Url> {
    let href = href.trim();
    match base {
        Some(base) => base.join(href).ok(),
        None => Url::parse(href).ok(),
    }
}
