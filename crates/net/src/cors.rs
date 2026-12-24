//! What other origins allow: <https://fetch.spec.whatwg.org/#http-cors-protocol>

use crate::mime::is_token;
use crate::{Credentials, Error, Request, Response, Url};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Headers that need no permission from another origin:
/// <https://fetch.spec.whatwg.org/#cors-safelisted-request-header>
pub fn is_simple(name: &str, value: &str) -> bool {
    let is_unsafe = |b: u8| (b < 0x20 && b != b'\t') || b"\"():<>?@[\\]{}\x7f".contains(&b);
    value.len() <= 128
        && match name.to_ascii_lowercase().as_str() {
            "accept" => !value.bytes().any(is_unsafe),
            "accept-language" | "content-language" => {
                value.bytes().all(|b| b.is_ascii_alphanumeric() || b" *,-.;=".contains(&b))
            }
            "content-type" => {
                let essence = value.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                !value.bytes().any(is_unsafe)
                    && matches!(
                        essence.as_str(),
                        "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
                    )
            }
            "range" => is_simple_range(value),
            _ => false,
        }
}

/// Whether one part is asked for that says where it starts:
/// <https://fetch.spec.whatwg.org/#cors-safelisted-request-header>
fn is_simple_range(value: &str) -> bool {
    let Some((start, end)) = value.strip_prefix("bytes=").and_then(|range| range.split_once('-')) else {
        return false;
    };
    let is_number = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    // Numbers of any length.
    let [first, last] = [start, end].map(|number| number.trim_start_matches('0'));
    let is_ordered = end.is_empty() || (first.len(), first) <= (last.len(), last);
    !start.is_empty() && is_number(start) && is_number(end) && is_ordered
}

fn list(response: &Response, name: &str) -> Vec<String> {
    let values = response.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
    let items = values.flat_map(|(_, value)| value.split(',')).map(|item| item.trim().to_owned());
    items.filter(|item| !item.is_empty()).collect()
}

/// Names of the headers that need permission:
/// <https://fetch.spec.whatwg.org/#cors-unsafe-request-header-names>
fn unusual_headers(request: &Request) -> Vec<String> {
    // What is from us needs none. Scripts cannot set the first one.
    let is_from_page = |(name, _): &&(String, String)| {
        !name.eq_ignore_ascii_case("sec-purpose")
            && !(request.way.has_own_languages && name.eq_ignore_ascii_case("accept-language"))
    };
    let own = request.headers.iter().filter(is_from_page);
    let simple = own.clone().filter(|(name, value)| is_simple(name, value));
    // Many small ones could say as much as a large one.
    let is_much = simple.map(|(_, value)| value.len()).sum::<usize>() > 1024;
    let mut names: Vec<String> = own
        .filter(|(name, value)| is_much || !is_simple(name, value))
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    names.sort();
    names.dedup();
    names
}

pub fn needs_preflight(request: &Request) -> bool {
    let is_usual = matches!(request.method.as_str(), "GET" | "HEAD" | "POST");
    request.asks_first || !is_usual || !unusual_headers(request).is_empty()
}

/// The question whether a request may be sent.
/// <https://fetch.spec.whatwg.org/#cors-preflight-fetch>
pub fn preflight(request: &Request) -> Request {
    let mut headers = vec![
        ("Accept".to_owned(), "*/*".to_owned()),
        ("Access-Control-Request-Method".to_owned(), request.method.clone()),
    ];
    let unusual = unusual_headers(request);
    if !unusual.is_empty() {
        headers.push(("Access-Control-Request-Headers".to_owned(), unusual.join(",")));
    }
    Request { method: "OPTIONS".to_owned(), headers, body: None, ..request.clone() }
}

/// Whether the answer to a preflight allows the request.
pub fn allows(request: &Request, origin: &str, response: &Response) -> Result<(), Error> {
    check(request, origin, response)?;
    if !response.is_ok() {
        return Err(Error::CrossOrigin("the other origin did not answer the preflight request".into()));
    }
    let names = ["access-control-allow-methods", "access-control-allow-headers"];
    if !names.iter().all(|name| list(response, name).iter().all(|item| is_token(item))) {
        return Err(Error::CrossOrigin("the answer to the preflight request is not valid".into()));
    }
    let any =
        |items: &[String]| request.credentials != Credentials::Include && items.iter().any(|i| i == "*");
    let methods = list(response, "access-control-allow-methods");
    let method = &request.method;
    if !matches!(method.as_str(), "GET" | "HEAD" | "POST") && !methods.contains(method) && !any(&methods) {
        return Err(Error::CrossOrigin("the other origin does not allow this method".into()));
    }
    let headers = list(response, "access-control-allow-headers");
    let is_allowed = |name: &String| {
        headers.iter().any(|h| h.eq_ignore_ascii_case(name)) || (name != "authorization" && any(&headers))
    };
    if !unusual_headers(request).iter().all(is_allowed) {
        return Err(Error::CrossOrigin("the other origin does not allow these headers".into()));
    }
    Ok(())
}

/// Answers to preflights, so that not every request has to ask first:
/// <https://fetch.spec.whatwg.org/#concept-cache>
///
/// They are checked again for each request, just like new ones.
#[derive(Default)]
pub struct Answers(Mutex<HashMap<Asked, (Response, Instant)>>);

/// Who asked about what.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Asked {
    partition: String,
    origin: String,
    url: Url,
    with_credentials: bool,
}

impl Asked {
    /// None for those who cannot be told from others.
    pub fn new(partition: Option<String>, origin: &str, request: &Request) -> Option<Self> {
        let mut url = request.url.clone();
        url.set_fragment(None);
        let with_credentials = request.credentials == Credentials::Include;
        let origin = Some(origin).filter(|origin| !matches!(*origin, "" | "null"))?.to_owned();
        Some(Self { partition: partition?, origin, url, with_credentials })
    }
}

impl Answers {
    const MAX: usize = 1000;
    const LONGEST: Duration = Duration::from_secs(2 * 60 * 60);

    pub fn allow(&self, asked: &Asked, request: &Request) -> bool {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = all.get(asked).filter(|(_, end)| *end > Instant::now());
        answer.is_some_and(|(answer, _)| allows(request, &asked.origin, answer).is_ok())
    }

    pub fn keep(&self, asked: Asked, answer: Response) {
        let age = answer.header("access-control-max-age").and_then(|age| age.trim().parse().ok());
        let age = Duration::from_secs(age.unwrap_or(5)).min(Self::LONGEST);
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if all.len() >= Self::MAX {
            all.retain(|_, (_, end)| *end > now);
        }
        if all.len() < Self::MAX || all.contains_key(&asked) {
            all.insert(asked, (answer, now + age));
        }
    }

    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub fn forget(&self, asked: &Asked) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(asked);
    }
}

/// <https://fetch.spec.whatwg.org/#concept-cors-check>
pub fn check(request: &Request, origin: &str, response: &Response) -> Result<(), Error> {
    let get = |name: &str| {
        let values: Vec<&str> = response
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect();
        values.join(", ")
    };
    let allowed = get("access-control-allow-origin");
    let with_credentials = request.credentials == Credentials::Include;
    if allowed == "*" && !with_credentials {
        return Ok(());
    }
    if allowed != origin || (with_credentials && get("access-control-allow-credentials") != "true") {
        return Err(Error::CrossOrigin("the other origin does not allow reading this".into()));
    }
    Ok(())
}

/// Leaves out the headers that a page may not see:
/// <https://fetch.spec.whatwg.org/#concept-filtered-response-cors>
pub fn hide_headers(request: &Request, response: &mut Response) {
    const ALWAYS: [&str; 7] = [
        "cache-control",
        "content-language",
        "content-length",
        "content-type",
        "expires",
        "last-modified",
        "pragma",
    ];
    let shown = list(response, "access-control-expose-headers");
    let all = request.credentials != Credentials::Include && shown.iter().any(|name| name == "*");
    response.headers.retain(|(name, _)| {
        all || ALWAYS.iter().any(|n| n.eq_ignore_ascii_case(name))
            || shown.iter().any(|n| n.eq_ignore_ascii_case(name))
    });
}

/// Whether a server lets this origin know how long it took:
/// <https://fetch.spec.whatwg.org/#concept-tao-check>
pub fn shows_times(origin: &str, response: &Response) -> bool {
    lets_see_times(origin, &response.headers)
}

pub fn lets_see_times(origin: &str, headers: &[(String, String)]) -> bool {
    let own = headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("timing-allow-origin"));
    own.flat_map(|(_, value)| value.split(',')).map(str::trim).any(|value| value == "*" || value == origin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Url;

    fn request(method: &str, headers: &[(&str, &str)], credentials: Credentials) -> Request {
        let url = Url::parse("https://b.example/").unwrap();
        let client = Url::parse("https://a.example/").unwrap();
        let headers = headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect();
        Request { method: method.to_owned(), headers, credentials, ..Request::get(url, client) }
    }

    fn response(headers: &[(&str, &str)]) -> Response {
        let mut response = Response::found(Url::parse("https://b.example/").unwrap(), "", Vec::new());
        response.headers = headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect();
        response
    }

    const ORIGIN: &str = "https://a.example";

    #[test]
    fn reading_needs_permission() {
        let plain = request("GET", &[], Credentials::SameOrigin);
        let secret = request("GET", &[], Credentials::Include);
        assert!(check(&plain, ORIGIN, &response(&[])).is_err());
        assert!(check(&plain, ORIGIN, &response(&[("access-control-allow-origin", "*")])).is_ok());
        assert!(check(&secret, ORIGIN, &response(&[("access-control-allow-origin", "*")])).is_err());
        let named = ("access-control-allow-origin", ORIGIN);
        assert!(check(&secret, ORIGIN, &response(&[named])).is_err());
        assert!(
            check(&secret, ORIGIN, &response(&[named, ("access-control-allow-credentials", "true")])).is_ok()
        );
        assert!(check(&plain, ORIGIN, &response(&[named, named])).is_err());
    }

    #[test]
    fn unusual_requests_ask_first() {
        assert!(!needs_preflight(&request("POST", &[("Content-Type", "text/plain")], Credentials::Omit)));
        let early = [("Sec-Purpose", "prefetch")];
        assert!(!needs_preflight(&request("GET", &early, Credentials::Omit)));
        for (range, is_usual) in [
            ("bytes=0-", true),
            ("bytes=9-10", true),
            ("bytes=10-9", false),
            ("bytes=-5", false),
            ("bytes=0-1,3-4", false),
            ("bytes= 0-", false),
        ] {
            let part = request("GET", &[("Range", range)], Credentials::Omit);
            assert_eq!(needs_preflight(&part), !is_usual, "{range}");
        }
        let put = request("PUT", &[("X-B", "1"), ("X-A", "1")], Credentials::Omit);
        assert!(needs_preflight(&put));
        assert_eq!(preflight(&put).headers[2].1, "x-a,x-b");
        let much = [("Accept", "a".repeat(128)), ("Accept-Language", "b".to_owned())];
        let much: Vec<(&str, &str)> = much.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let headers = [&much[..1].repeat(8)[..], &much[1..]].concat();
        let mut many = request("GET", &headers, Credentials::Omit);
        assert_eq!(preflight(&many).headers[2].1, "accept,accept-language");
        many.way.has_own_languages = true;
        assert!(!needs_preflight(&many));
        let base = ("access-control-allow-origin", "*");
        let headers = ("access-control-allow-headers", "X-A, x-b");
        assert!(allows(&put, ORIGIN, &response(&[base, headers])).is_err());
        assert!(
            allows(&put, ORIGIN, &response(&[base, headers, ("access-control-allow-methods", "PUT")]))
                .is_ok()
        );
        assert!(allows(&put, ORIGIN, &response(&[base, ("access-control-allow-methods", "*")])).is_err());
    }

    #[test]
    fn only_exposed_headers_are_seen() {
        let mut seen = response(&[("content-type", "a/b"), ("x-a", "1"), ("x-b", "2")]);
        seen.headers.push(("Access-Control-Expose-Headers".to_owned(), "X-B".to_owned()));
        hide_headers(&request("GET", &[], Credentials::Omit), &mut seen);
        assert_eq!(seen.headers.len(), 2);
    }
}
