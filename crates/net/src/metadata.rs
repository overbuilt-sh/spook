//! What servers are told about why something is asked for:
//! <https://w3c.github.io/webappsec-fetch-metadata/>

use crate::{Mode, Request, is_same_site};
use serde::{Deserialize, Serialize};
use spook_policy::{Destination, is_trustworthy};
use url::Url;

/// How far a request goes from who asks, counting everything on the way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Distance {
    #[default]
    SameOrigin,
    SameSite,
    CrossSite,
}

impl Distance {
    pub fn between(client: &Url, url: &Url) -> Self {
        if client.origin() == url.origin() {
            Self::SameOrigin
        } else if is_same_site(client, url) {
            Self::SameSite
        } else {
            Self::CrossSite
        }
    }
}

/// The headers for a request, unless others could read them on the way.
pub fn headers(
    request: &Request,
    mode: &'static str,
    distance: Distance,
) -> Vec<(&'static str, &'static str)> {
    if !is_trustworthy(&request.url) {
        return Vec::new();
    }
    let destination = match request.destination {
        Destination::Empty => "empty",
        destination => destination.name(),
    };
    let site = match distance {
        // The user did this.
        _ if request.client.is_none() => "none",
        Distance::SameOrigin => "same-origin",
        Distance::SameSite => "same-site",
        Distance::CrossSite => "cross-site",
    };
    let mut headers =
        vec![("Sec-Fetch-Dest", destination), ("Sec-Fetch-Mode", mode), ("Sec-Fetch-Site", site)];
    if request.mode == Mode::Navigate && (request.is_by_user || request.client.is_none()) {
        headers.push(("Sec-Fetch-User", "?1"));
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_know_who_asks() {
        let url = |url: &str| Url::parse(url).unwrap();
        let page = url("https://a.example.org/");
        let site = |to: &str| Distance::between(&page, &url(to));
        assert_eq!(site("https://a.example.org/x"), Distance::SameOrigin);
        assert_eq!(site("https://b.example.org/"), Distance::SameSite);
        assert_eq!(site("http://b.example.org/"), Distance::CrossSite);
        let mut request = Request::get(url("https://b.example.org/"), page.clone());
        let expected =
            [("Sec-Fetch-Dest", "empty"), ("Sec-Fetch-Mode", "cors"), ("Sec-Fetch-Site", "same-site")];
        assert_eq!(headers(&request, "cors", Distance::SameSite), expected);
        request.client = None;
        request.mode = Mode::Navigate;
        let headers_of_user = headers(&request, "navigate", Distance::default());
        assert!(headers_of_user.contains(&("Sec-Fetch-Site", "none")));
        assert!(headers_of_user.contains(&("Sec-Fetch-User", "?1")));
        request.url = url("http://example.org/");
        assert!(headers(&request, "navigate", Distance::default()).is_empty());
    }
}
