//! Requests and responses.

use crate::metadata::Distance;
use crate::{Control, Place};
use spook_policy::{Cause, Destination, Policies, ReferrerPolicy, Space};
use std::fmt;
use std::io::Read;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;
use url::Url;

/// <https://fetch.spec.whatwg.org/#concept-request-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    NoCors,
    Cors,
    SameOrigin,
    Navigate,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::NoCors => "no-cors",
            Self::Cors => "cors",
            Self::SameOrigin => "same-origin",
            Self::Navigate => "navigate",
        }
    }
}

/// <https://fetch.spec.whatwg.org/#concept-request-credentials-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Credentials {
    Omit,
    SameOrigin,
    #[default]
    Include,
}

/// <https://fetch.spec.whatwg.org/#concept-request-redirect-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Redirect {
    #[default]
    Follow,
    Error,
    Manual,
}

/// What to do with answers from before:
/// <https://fetch.spec.whatwg.org/#concept-request-cache-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CacheMode {
    /// Use them as long as they are fresh.
    #[default]
    Default,
    /// Neither use nor change them.
    NoStore,
    /// Replace them.
    Reload,
    /// Ask whether they are still right.
    NoCache,
    /// Use them however old they are.
    ForceCache,
    /// The same, but do without if there are none.
    OnlyIfCached,
}

/// What a page says about how much it needs something:
/// <https://fetch.spec.whatwg.org/#request-priority>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    High,
    Low,
    #[default]
    Auto,
}

impl Priority {
    /// What a `fetchpriority` attribute says.
    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "high" => Self::High,
            "low" => Self::Low,
            _ => Self::Auto,
        }
    }
}

/// <https://fetch.spec.whatwg.org/#concept-request>
#[derive(Clone, Debug)]
pub struct Request {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub mode: Mode,
    pub credentials: Credentials,
    pub redirect: Redirect,
    pub cache: CacheMode,
    pub priority: Priority,
    /// Whether this goes on after the page is gone.
    pub keepalive: bool,
    /// Whether this goes to where the user was already.
    pub revisit: Revisit,
    /// Who may answer this instead of a server.
    pub controller: Control,
    /// What happened to it before a service worker passed it on.
    pub way: Way,
    /// Which client of service workers a new document takes the place of.
    pub replaces: Option<String>,
    /// The document that asks, or `None` if it is the user.
    pub client: Option<Url>,
    /// Where that document is or, for one that will be inside of others, where
    /// the one around it is. A navigation without it is that of a whole page.
    pub place: Option<Place>,
    /// What to send as the referrer, as far as the policy allows.
    pub referrer: Option<Url>,
    pub referrer_policy: ReferrerPolicy,
    pub destination: Destination,
    /// What asks for it, as pages are told. Without it, the destination says.
    pub initiator: &'static str,
    /// Of the element that asks for this.
    pub nonce: String,
    /// Hashes of what the answer has to be.
    pub integrity: String,
    /// Whether the markup asks for this, and not a script.
    pub is_from_parser: bool,
    /// Whether this is one of several pictures that an element could show.
    pub is_from_set: bool,
    /// Who asks, for reports about it.
    pub cause: Cause,
    /// Whether the user just did something in the document that asks.
    pub is_by_user: bool,
    /// Whether this is what a form sends.
    pub is_form: bool,
    /// What whoever asks allows itself.
    pub policies: Option<Arc<Policies>>,
    /// What the document allows that will show the answer inside.
    pub around: Option<Arc<Policies>>,
    /// The last thing heard, if this is for a stream of messages, which can take
    /// as long as it wants. Without anything heard this is empty.
    pub events: Option<String>,
    /// Which answers are files to save. Their body is left in
    /// [`Response::rest`], as it can be of any size.
    pub is_file: Option<fn(&Response) -> bool>,
}

impl Request {
    pub fn get(url: Url, client: impl Into<Option<Url>>) -> Self {
        let client = client.into();
        Self {
            url,
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            mode: Mode::NoCors,
            credentials: Credentials::Include,
            redirect: Redirect::Follow,
            place: None,
            cache: CacheMode::Default,
            priority: Priority::Auto,
            keepalive: false,
            revisit: Revisit::No,
            controller: Control::Unknown,
            way: Way::default(),
            replaces: None,
            referrer: client.clone(),
            referrer_policy: ReferrerPolicy::Unset,
            destination: Destination::Empty,
            initiator: "",
            nonce: String::new(),
            integrity: String::new(),
            is_from_parser: false,
            is_from_set: false,
            cause: Cause::default(),
            is_by_user: false,
            is_form: false,
            policies: None,
            around: None,
            events: None,
            is_file: None,
            client,
        }
    }
}

/// Whether a navigation goes to a page that was there before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Revisit {
    #[default]
    No,
    Reload,
    /// Back or forward.
    History,
}

/// How much a page may know about a response:
/// <https://fetch.spec.whatwg.org/#concept-response-type>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResponseKind {
    #[default]
    Basic,
    Cors,
    Opaque,
    OpaqueRedirect,
    /// A script made it.
    Made,
}

/// What a request has behind it. Servers are told, and it counts for cookies, even
/// if a service worker passes the request on as if it was its own.
#[derive(Clone, Copy, Debug, Default)]
pub struct Way {
    /// Whether a service worker passed it on, just as it was.
    pub is_passed: bool,
    /// Whether another site redirected it, which that may have made up.
    pub(crate) was_elsewhere: bool,
    /// Whether nobody may know anymore who asked.
    pub(crate) hides_origin: bool,
    pub(crate) distance: Distance,
}

/// When a server was asked and began to answer, if one was.
#[derive(Clone, Debug, Default)]
pub struct Times {
    /// When the last redirect was over.
    pub redirected: Option<Instant>,
    /// When a service worker was asked, if there was one.
    pub worker: Option<Instant>,
    pub asked: Option<Instant>,
    pub answered: Option<Instant>,
    /// Whether the page may know any of this:
    /// <https://fetch.spec.whatwg.org/#concept-tao-check>
    pub is_open: bool,
    /// Which protocol the server spoke, by its name in ALPN.
    pub protocol: &'static str,
    /// Whether this was known from before.
    pub is_cached: bool,
    /// Whether the page knows of this already, as it asked for it ahead.
    pub is_told: bool,
}

/// Something that was loaded for a page, whether it worked or not.
#[derive(Clone, Debug)]
pub struct Load {
    pub url: Url,
    pub initiator: &'static str,
    pub started: Instant,
    pub ended: Instant,
    pub response: Option<Loaded>,
}

#[derive(Clone, Debug)]
pub struct Loaded {
    pub status: u16,
    pub kind: ResponseKind,
    pub content_type: String,
    pub size: usize,
    pub times: Times,
}

impl Load {
    pub fn start(request: &Request) -> Self {
        let initiator = match request.destination {
            _ if !request.initiator.is_empty() => request.initiator,
            Destination::Script => "script",
            Destination::Style => "link",
            Destination::Image => "img",
            Destination::Font => "css",
            Destination::Iframe => "iframe",
            Destination::Frame => "frame",
            _ => "other",
        };
        let mut url = request.url.clone();
        url.set_fragment(None);
        let started = Instant::now();
        Self { url, initiator, started, ended: started, response: None }
    }

    /// The same, once it is over.
    pub fn end<E>(self, result: &Result<Response, E>) -> Self {
        let response = result.as_ref().ok().map(|response| {
            let kind = response.header("content-type").unwrap_or_default();
            // What is in a frame is not for the page around it.
            let is_hidden = matches!(self.initiator, "iframe" | "frame") && !response.times.is_open;
            Loaded {
                status: response.status,
                kind: if is_hidden { ResponseKind::Opaque } else { response.kind },
                content_type: kind.split(';').next().unwrap_or_default().trim().to_ascii_lowercase(),
                size: response.body.len(),
                times: response.times.clone(),
            }
        });
        // Some things are on their way before anyone asks for them.
        let first = response.as_ref().and_then(|response| response.times.redirected.or(response.times.asked));
        let started = first.map_or(self.started, |first| first.min(self.started));
        Self { started, ended: Instant::now(), response, ..self }
    }

    /// Whether pages are told of it. What needs no server is not a load.
    pub fn is_told(&self) -> bool {
        matches!(self.url.scheme(), "http" | "https" | "file")
            && !self.response.as_ref().is_some_and(|response| response.times.is_told)
    }
}

/// A body that is still on its way.
#[derive(Clone)]
pub struct Rest(Arc<Mutex<Option<Box<dyn Read + Send>>>>);

impl Rest {
    pub fn new(body: impl Read + Send + 'static) -> Self {
        Self(Arc::new(Mutex::new(Some(Box::new(body)))))
    }

    /// It can only be read once.
    pub fn take(&self) -> Option<Box<dyn Read + Send>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl fmt::Debug for Rest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Rest")
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    pub url: Url,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub kind: ResponseKind,
    /// What the request told about where it came from in the end.
    pub referrer: Option<Url>,
    pub times: Times,
    /// Those that led here, with the address and headers of each.
    pub before: Vec<(Url, Vec<(String, String)>)>,
    /// Where the server is.
    pub space: Space,
    /// Whether the server answered without knowing who asks.
    pub is_anonymous: bool,
    /// The body, if this is a file that the request left to be read later.
    pub rest: Option<Rest>,
}

impl Response {
    /// Something that is there without asking a server.
    pub fn found(url: Url, kind: &str, body: Vec<u8>) -> Self {
        let headers =
            if kind.is_empty() { Vec::new() } else { vec![("content-type".to_owned(), kind.to_owned())] };
        Self {
            url,
            redirected: false,
            status: 200,
            status_text: "OK".to_owned(),
            headers,
            body,
            kind: ResponseKind::Basic,
            referrer: None,
            times: Times::default(),
            before: Vec::new(),
            space: Space::default(),
            is_anonymous: false,
            rest: None,
        }
    }

    /// Those that the document or worker has which is made of this.
    pub fn policies(&self) -> Policies {
        let policies = Policies::from_response(&self.url, self.status, &self.headers);
        policies.set_space(self.space);
        policies
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The essence of the MIME type in lowercase, or nothing if it is unknown.
    pub fn mime_type(&self) -> String {
        self.content_type().0
    }

    pub fn charset(&self) -> Option<String> {
        self.content_type().1
    }

    /// The MIME type and charset. If there are several, the last one counts:
    /// <https://fetch.spec.whatwg.org/#concept-header-extract-mime-type>
    fn content_type(&self) -> (String, Option<String>) {
        let mut found = (String::new(), None);
        let headers = self.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        for value in headers.flat_map(|(_, value)| split_unquoted(value)) {
            let mut parts = value.split(';');
            let essence = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            let is_known = essence.split_once('/').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
            if !is_known || essence == "*/*" {
                continue;
            }
            let mut pairs = parts.filter_map(|part| part.split_once('='));
            let charset = pairs.find(|(name, _)| name.trim().eq_ignore_ascii_case("charset"));
            let charset = charset.map(|(_, name)| name.trim().trim_matches('"').to_ascii_lowercase());
            // The same type again keeps the charset that was given before.
            found = if found.0 == essence { (essence, charset.or(found.1)) } else { (essence, charset) };
        }
        found
    }

    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// The parts between commas that are not in quotes.
fn split_unquoted(text: &str) -> impl Iterator<Item = &str> {
    let mut is_quoted = false;
    text.split(move |c| {
        is_quoted ^= c == '"';
        c == ',' && !is_quoted
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_content_type_counts() {
        let url = Url::parse("https://example.org/").unwrap();
        let kind = |values: &[&str]| {
            let mut response = Response::found(url.clone(), "", Vec::new());
            response.headers = values.iter().map(|v| ("Content-Type".to_owned(), (*v).to_owned())).collect();
            (response.mime_type(), response.charset())
        };
        assert_eq!(kind(&["application/json", "text/html; charset=UTF-8"]).0, "text/html");
        assert_eq!(kind(&["text/html;charset=a, text/html, x"]), ("text/html".into(), Some("a".into())));
        assert_eq!(kind(&["text/html;charset=a, text/css"]), ("text/css".into(), None));
        assert_eq!(kind(&["text/html;x=\",b/c\""]), ("text/html".into(), None));
        assert_eq!(kind(&[]), (String::new(), None));
    }
}
