//! `Clear-Site-Data`: <https://w3c.github.io/webappsec-clear-site-data/>
//!
//! Contexts are not loaded again.

use crate::cookies::{Cookies, is_secure, registrable};
use crate::site::Place;
use url::Url;

/// What a site wants to be rid of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Wanted {
    cookies: bool,
    storage: bool,
    cache: bool,
}

impl Wanted {
    /// Reads the values of the header, whose parts have to be in quotes.
    fn parse<'a>(values: impl Iterator<Item = &'a str>) -> Self {
        let mut wanted = Self::default();
        for part in values.flat_map(|value| value.split(',')) {
            match part.trim_matches([' ', '\t']) {
                "\"cookies\"" => wanted.cookies = true,
                "\"storage\"" => wanted.storage = true,
                "\"cache\"" => wanted.cache = true,
                "\"*\"" => wanted = Self { cookies: true, storage: true, cache: true },
                _ => {}
            }
        }
        wanted
    }
}

/// What is not in the cookie jar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rest {
    /// Everything that tells one user from another, as cookies do.
    pub cookies: bool,
    pub cache: bool,
}

/// Does what a response from an address asks for. Inside of other sites, this
/// only reaches what the site has there. Returns what else has to go.
pub fn clear<'a>(
    cookies: &Cookies,
    url: &Url,
    around: Option<&Place>,
    values: impl Iterator<Item = &'a str>,
) -> Rest {
    let wanted = Wanted::parse(values);
    if !is_secure(url) {
        return Rest::default();
    }
    let place = around.map_or_else(|| Place::top(url), |around| around.inside(url));
    if let Some(host) = url.host_str().filter(|_| wanted.cookies) {
        let (site, partition) = (registrable(host), place.partition(url));
        cookies.remove(|cookie| {
            registrable(&cookie.domain) == site
                && (cookie.partition == partition || cookie.partition.is_none() && !place.is_foreign)
        });
    }
    if let Some(key) = place.storage_key(&url.origin()).filter(|_| wanted.storage) {
        cookies.clear_storage(key);
    }
    Rest { cookies: wanted.cookies, cache: wanted.cache }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookies::Access;

    #[test]
    fn sites_can_clear_their_data() {
        let url = Url::parse("https://a.example.org/").unwrap();
        let jar = Cookies::default();
        let set = |place: &Place| {
            let access = Access::script(&url, place);
            assert!(jar.set(&url, "a=1; Domain=example.org; SameSite=None; Secure", &access));
            assert!(jar.set(&url, "b=1; SameSite=None; Secure; Partitioned; Path=/", &access));
        };
        let top = Place::top(&url);
        let inside = Place::top(&Url::parse("https://other.org/").unwrap()).inside(&url);
        set(&top);
        set(&inside);
        assert_eq!(jar.all().len(), 3);
        clear(&jar, &url, Some(&inside), ["\"storage\", cookies", "\"cookies\""].into_iter());
        assert_eq!(jar.all().len(), 2);
        assert_eq!(jar.storage_to_clear(&|_| true), ["https://a.example.org https://other.org"]);
        clear(&jar, &url, None, ["\"*\""].into_iter());
        assert!(jar.all().is_empty());
        assert_eq!(jar.storage_to_clear(&|_| true), ["https://a.example.org"]);
    }
}
