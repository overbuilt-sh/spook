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

/// Whether we can do something with a type of file.
fn is_usable(kind: &str, destination: Destination) -> bool {
    let kind = kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match destination {
        Destination::Font => kind.starts_with("font/") || kind.starts_with("application/"),
        Destination::Image => {
            let known = ["png", "jpeg", "jpg", "gif", "webp", "svg+xml", "bmp", "x-icon"];
            kind.strip_prefix("image/").is_some_and(|kind| known.contains(&kind))
        }
        Destination::Script => spook_net::is_javascript(&kind),
        Destination::Style => kind == "text/css",
        _ => true,
    }
}

/// Does what a new or changed `<link>` asks for ahead of time.
pub fn follow(cx: &mut Cx, node: NodeId, rel: &str) {
    let has = |word: &str| rel.split_ascii_whitespace().any(|own| own == word);
    let is_preload = has("preload");
    let is_prefetch = !is_preload && has("prefetch");
    if !is_preload && !is_prefetch && !has("preconnect") && !has("dns-prefetch") {
        return;
    }
    let address = mutation::attr(cx, node, "href").filter(|href| !href.trim().is_empty());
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
        if !is_preload && !is_prefetch {
            return view.connect(&url, Connect::of(element));
        }
        let applies = element.attr("media").is_none_or(|media| view.matches_media(media));
        let request = if is_prefetch {
            Some(prefetch_request(element, url, Some(client)))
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
