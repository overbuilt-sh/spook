//! What a page says it will need:
//! <https://html.spec.whatwg.org/multipage/links.html#link-type-preload>

use super::{loads, policy};
use crate::dom::mutation;
use crate::embedder::{
    Connect, Credentials, Destination, Mode, Priority, ReferrerPolicy, Request, credentials,
};
use crate::webidl::Cx;
use spook_dom::{Element, NodeId};
use url::Url;

impl Connect {
    /// What a `<link>` for that asks for.
    pub fn of(element: &Element) -> Self {
        let rel = element.attr("rel").unwrap_or("");
        if !rel.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("preconnect")) {
            return Self::OnlyName;
        }
        let cors = element.attr("crossorigin").map(credentials);
        Self::Fully { with_credentials: cors != Some(Credentials::SameOrigin) }
    }
}

/// What `<link rel=preload>` asks for, if it is something we could use.
pub fn preload_request(element: &Element, url: Url, client: Option<Url>) -> Option<Request> {
    let destination = match element.attr("as")?.to_ascii_lowercase().as_str() {
        "fetch" => Destination::Empty,
        "font" => Destination::Font,
        "image" => Destination::Image,
        "script" => Destination::Script,
        "style" => Destination::Style,
        "track" => Destination::Track,
        _ => return None,
    };
    if element.attr("type").is_some_and(|kind| !kind.is_empty() && !is_usable(kind, destination)) {
        return None;
    }
    let cors = element.attr("crossorigin").map(credentials);
    Some(Request {
        mode: if cors.is_some() { Mode::Cors } else { Mode::NoCors },
        credentials: cors.unwrap_or_default(),
        destination,
        initiator: "link",
        priority: element.attr("fetchpriority").map(Priority::from_name).unwrap_or_default(),
        referrer_policy: element
            .attr("referrerpolicy")
            .and_then(ReferrerPolicy::from_name)
            .unwrap_or_default(),
        nonce: element.nonce().to_owned(),
        integrity: element.attr("integrity").unwrap_or("").to_owned(),
        ..Request::get(url, client)
    })
}

/// What `<link rel=prefetch>` asks for, which another page may need.
fn prefetch_request(element: &Element, url: Url, client: Option<Url>) -> Request {
    let cors = element.attr("crossorigin").map(credentials);
    Request {
        mode: if cors.is_some() { Mode::Cors } else { Mode::NoCors },
        credentials: cors.unwrap_or_default(),
        initiator: "link",
        headers: vec![("Sec-Purpose".to_owned(), "prefetch".to_owned())],
        priority: Priority::Low,
        referrer_policy: element
            .attr("referrerpolicy")
            .and_then(ReferrerPolicy::from_name)
            .unwrap_or_default(),
        integrity: element.attr("integrity").unwrap_or("").to_owned(),
        ..Request::get(url, client)
    }
}

/// What `<link rel=compression-dictionary>` asks for, if it is one. Later answers
/// can be compressed with that: <https://github.com/whatwg/html/pull/11620>
pub fn dictionary_request(element: &Element, url: Url, client: Option<Url>) -> Option<Request> {
    let mut words = element.attr("rel")?.split_ascii_whitespace();
    if !words.any(|word| word.eq_ignore_ascii_case("compression-dictionary")) {
        return None;
    }
    Some(Request {
        mode: Mode::Cors,
        credentials: element.attr("crossorigin").map_or(Credentials::SameOrigin, credentials),
        destination: Destination::CompressionDictionary,
        initiator: "link",
        priority: Priority::Low,
        referrer_policy: element
            .attr("referrerpolicy")
            .and_then(ReferrerPolicy::from_name)
            .unwrap_or_default(),
        ..Request::get(url, client)
    })
}

/// Whether an element is a `<link>` for that.
pub fn is_for_dictionary(cx: &Cx, node: NodeId) -> bool {
    let rel = mutation::attr(cx, node, "rel").unwrap_or_default();
    rel.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("compression-dictionary"))
}

/// Whether a type of file is a picture that we can show.
pub fn is_picture_type(kind: &str) -> bool {
    is_usable(kind, Destination::Image)
}

/// Whether we can do something with a type of file.
fn is_usable(kind: &str, destination: Destination) -> bool {
    let kind = kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match destination {
        Destination::Font => kind.starts_with("font/") || kind.starts_with("application/"),
        Destination::Image => spook_css::is_picture_type(&kind),
        Destination::Script => spook_net::is_javascript(&kind),
        Destination::Style => kind == "text/css",
        _ => true,
    }
}

/// Whether a `<link>` is about a picture, which then may have an
/// `imagesrcset`.
pub fn is_for_image(element: &Element) -> bool {
    element.attr("as").is_some_and(|kind| kind.eq_ignore_ascii_case("image"))
}

/// The best address that a `<link>` for a picture offers.
fn chosen_image(cx: &Cx, node: NodeId) -> Option<String> {
    let (set, sizes, plain) = {
        let document = cx.world.document.borrow();
        let element = document.element(node).filter(|element| is_for_image(element))?;
        let attr = |name| element.attr(name).map(str::to_owned);
        (attr("imagesrcset")?, attr("imagesizes").unwrap_or_default(), attr("href"))
    };
    let choice = cx.view_of(node).choose_picture(&set, &sizes, plain.as_deref())?;
    Some(choice.address)
}

/// Does what a new or changed `<link>` asks for ahead of time.
pub fn follow(cx: &mut Cx, node: NodeId, rel: &str) {
    let has = |word: &str| rel.split_ascii_whitespace().any(|own| own == word);
    let is_preload = has("preload");
    let is_prefetch = !is_preload && has("prefetch");
    let is_dictionary = !is_preload && !is_prefetch && has("compression-dictionary");
    if !is_preload && !is_prefetch && !is_dictionary && !has("preconnect") && !has("dns-prefetch") {
        return;
    }
    let chosen = if is_preload { chosen_image(cx, node) } else { None };
    let address = chosen.or_else(|| mutation::attr(cx, node, "href")).filter(|href| !href.trim().is_empty());
    let Some(url) = address.and_then(|href| cx.world.resolve(node, &href)) else { return };
    let is_far = matches!(url.scheme(), "http" | "https");
    if !is_far && !(is_preload && url.scheme() == "data") {
        return;
    }
    let client = cx.world.info(node).client();
    let view = cx.view_of(node);
    let (request, cause) = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return };
        if !is_preload && !is_prefetch && !is_dictionary {
            return view.connect(&url, Connect::of(element));
        }
        let applies = element.attr("media").is_none_or(|media| view.matches_media(media));
        let request = if is_prefetch {
            Some(prefetch_request(element, url, Some(client)))
        } else if is_dictionary {
            dictionary_request(element, url, Some(client))
        } else {
            preload_request(element, url, Some(client))
        };
        (request.filter(|_| applies), policy::cause(cx, None))
    };
    let Some(mut request) = request else { return };
    request.cause = cause;
    request.policies = Some(cx.world.info(node).policies());
    view.preload(request.clone());
    loads::wait_for(cx, node, request);
}
