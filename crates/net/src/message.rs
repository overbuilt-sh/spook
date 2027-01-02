//! Requests and responses.

use crate::MimeType;
use crate::metadata::Distance;
use crate::server_timing::{self, Metric};
use crate::wire::{count, moment, moment_or_none, names};
use crate::{Contents, Control, Files, Place, Upload};
use serde::{Deserialize, Serialize};
use spook_policy::{Cause, Destination, Policies, ReferrerPolicy, Space};
use std::fmt;
use std::io::Read;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

/// One of the names that [`names`] knows.
pub type Name = &'static str;

/// <https://fetch.spec.whatwg.org/#concept-request-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Credentials {
    Omit,
    SameOrigin,
    #[default]
    Include,
}

/// <https://fetch.spec.whatwg.org/#concept-request-redirect-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Redirect {
    #[default]
    Follow,
    Error,
    Manual,
}

/// What to do with answers from before:
/// <https://fetch.spec.whatwg.org/#concept-request-cache-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// What the address of a blob stood for at some time.
#[derive(Clone, Debug)]
pub struct KeptBlob {
    pub bytes: Contents,
    pub kind: String,
}

/// <https://fetch.spec.whatwg.org/#concept-request>
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub url: Url,
    /// What is at that address, if it is one of a blob and that is known already.
    /// Pages answer such requests by themselves.
    #[serde(skip)]
    pub blob: Option<KeptBlob>,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Contents>,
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
    ///
    /// This does not go to other processes, which hear of it separately.
    #[serde(skip)]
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
    #[serde(with = "names")]
    pub initiator: Name,
    /// Of the element that asks for this.
    pub nonce: String,
    /// Hashes of what the answer has to be.
    pub integrity: String,
    /// Whether the markup asks for this, and not a script.
    pub is_from_parser: bool,
    /// Whether the page is not drawn before this is there, as pages are told.
    pub blocks_rendering: bool,
    /// Whether this is a script that nothing on the page waits for. Those that
    /// are modules may lead to many others, so they should not wait.
    pub can_wait: bool,
    /// For how long an answer is good enough, whatever the server says.
    pub good_for: Duration,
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
    /// Whether other origins are asked before this is sent in any case, as the
    /// page watches how far it is.
    pub asks_first: bool,
    /// Counts what was sent of the body. Whoever sends it sets this.
    #[serde(skip)]
    pub upload: Option<Upload>,
    /// The last thing heard, if this is for a stream of messages, which can take
    /// as long as it wants. Without anything heard this is empty.
    pub events: Option<String>,
    /// Of which version of a file a part has to be: what the server said about
    /// it before. If there is another one by now, it sends all of that. Only the
    /// address asked for hears it, and no other that it leads to.
    pub version: Option<String>,
    /// Which answers are files to save. Their body is left in
    /// [`Response::rest`], as it can be of any size.
    pub files: Files,
    /// The number of an answer that is there already, as another process asked for
    /// it, see [`Error::Elsewhere`](crate::Error::Elsewhere).
    pub answer: Option<u64>,
    /// The number of a body that the browser has already, see
    /// [`Loads::leave_body`](crate::Loads::leave_body).
    pub left_body: Option<u64>,
}

impl Request {
    pub fn get(url: Url, client: impl Into<Option<Url>>) -> Self {
        let client = client.into();
        Self {
            url,
            blob: None,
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
            blocks_rendering: false,
            can_wait: false,
            good_for: Duration::ZERO,
            is_from_set: false,
            cause: Cause::default(),
            is_by_user: false,
            is_form: false,
            policies: None,
            around: None,
            asks_first: false,
            upload: None,
            events: None,
            version: None,
            files: Files::Never,
            answer: None,
            left_body: None,
            client,
        }
    }
}

/// Whether a navigation goes to a page that was there before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Revisit {
    #[default]
    No,
    Reload,
    /// Back or forward.
    History,
}

/// How much a page may know about a response:
/// <https://fetch.spec.whatwg.org/#concept-response-type>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Way {
    /// Whether a service worker passed it on, just as it was.
    pub is_passed: bool,
    /// Whether the languages it names are from the browser, not from a script.
    pub has_own_languages: bool,
    /// Whether another site redirected it, which that may have made up.
    pub(crate) was_elsewhere: bool,
    /// Whether nobody may know anymore who asked.
    pub(crate) hides_origin: bool,
    /// Whether the page may not know what is in the answer.
    pub(crate) hides_answer: bool,
    pub(crate) distance: Distance,
}

/// How a request was routed: <https://w3c.github.io/ServiceWorker/#get-router-source>
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Routed {
    /// What the route says, or nothing if there is none for the request.
    #[serde(with = "names")]
    pub matched: Name,
    /// Where the answer came from.
    #[serde(with = "names")]
    pub used: Name,
    #[serde(with = "moment")]
    pub began: Instant,
    /// When a cache was asked.
    #[serde(with = "moment_or_none")]
    pub looked_up: Option<Instant>,
}

/// When a server was asked and began to answer, if one was.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Times {
    /// When the last redirect was over.
    #[serde(with = "moment_or_none")]
    pub redirected: Option<Instant>,
    /// When a service worker was asked, if there was one.
    #[serde(with = "moment_or_none")]
    pub worker: Option<Instant>,
    /// How the routes of that worker were used, if it has any.
    pub routed: Option<Routed>,
    #[serde(with = "moment_or_none")]
    pub asked: Option<Instant>,
    /// When the server said something before its answer.
    #[serde(with = "moment_or_none")]
    pub hinted: Option<Instant>,
    #[serde(with = "moment_or_none")]
    pub answered: Option<Instant>,
    /// Whether the page may know any of this:
    /// <https://fetch.spec.whatwg.org/#concept-tao-check>
    pub is_open: bool,
    /// Which protocol the server spoke, by its name in ALPN.
    #[serde(with = "names")]
    pub protocol: Name,
    /// Whether this was known from before.
    pub is_cached: bool,
    /// Whether the server said that what was known is still right.
    pub is_renewed: bool,
    /// How many bytes of the body arrived by now, which may be compressed.
    #[serde(with = "count")]
    pub arrived: Option<Arc<AtomicUsize>>,
    /// How the body was compressed, by name.
    pub encoding: String,
    /// What the server measured.
    pub metrics: Vec<Metric>,
    /// Whether the page knows of this already, as it asked for it ahead.
    pub is_told: bool,
}

/// Something that was loaded for a page, whether it worked or not.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Load {
    pub url: Url,
    #[serde(with = "names")]
    pub initiator: Name,
    #[serde(with = "moment")]
    pub started: Instant,
    #[serde(with = "moment")]
    pub ended: Instant,
    /// Whether it is for something that does not belong to the page.
    pub is_shared: bool,
    /// Whether the page was not drawn before it was there.
    pub blocks_rendering: bool,
    pub response: Option<Loaded>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Loaded {
    pub status: u16,
    pub kind: ResponseKind,
    pub content_type: String,
    pub size: usize,
    /// Whether the connection was encrypted in the end.
    pub is_secure: bool,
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
            Destination::Embed => "embed",
            Destination::Object => "object",
            _ => "other",
        };
        let url = request.url.clone();
        let started = Instant::now();
        let is_shared = request.destination == Destination::SharedWorker;
        let blocks_rendering = request.blocks_rendering;
        Self { url, initiator, started, ended: started, is_shared, blocks_rendering, response: None }
    }

    /// The same, once it is over.
    pub fn end<E>(self, result: &Result<Response, E>) -> Self {
        match result {
            Ok(response) => self.answered(response),
            Err(_) => self.failed(),
        }
    }

    pub fn failed(self) -> Self {
        Self { ended: Instant::now(), ..self }
    }

    pub fn answered(self, response: &Response) -> Self {
        let kind = MimeType::of(&response.headers);
        // What is in a frame is not for the page around it.
        let is_hidden =
            matches!(self.initiator, "iframe" | "frame" | "embed" | "object") && !response.times.is_open;
        let loaded = Loaded {
            status: response.status,
            kind: if is_hidden { ResponseKind::Opaque } else { response.kind },
            content_type: kind.map(|kind| kind.minimized().to_owned()).unwrap_or_default(),
            size: response.body.len(),
            is_secure: response.url.scheme() == "https",
            times: response.times.clone(),
        };
        // Some things are on their way before anyone asks for them.
        let first = loaded.times.redirected.or(loaded.times.asked);
        let started = first.map_or(self.started, |first| first.min(self.started));
        Self { started, ended: Instant::now(), response: Some(loaded), ..self }
    }

    /// Whether it matters to pages: they are told of it, or what they were told
    /// before is not all.
    pub fn has_news(&self) -> bool {
        self.is_told() || self.blocks_rendering && !self.is_shared
    }

    /// Whether pages are told of it. What needs no server is not a load.
    pub fn is_told(&self) -> bool {
        matches!(self.url.scheme(), "http" | "https" | "file")
            && !self.is_shared
            && !self.response.as_ref().is_some_and(|response| response.times.is_told)
    }
}

impl Times {
    /// Keeps what is in headers that the page may not read.
    pub(crate) fn read(&mut self, headers: &[(String, String)]) {
        self.encoding = encoding_of(headers);
        self.metrics = server_timing::read(headers);
    }
}

/// <https://w3c.github.io/resource-timing/#dom-performanceresourcetiming-contentencoding>
fn encoding_of(headers: &[(String, String)]) -> String {
    let is_own = |(name, _): &&(String, String)| name.eq_ignore_ascii_case("content-encoding");
    let mut values = headers.iter().filter(is_own).map(|(_, value)| value.trim());
    let first = values.next().unwrap_or_default().to_ascii_lowercase();
    match first.as_str() {
        _ if values.next().is_some() || first.contains(',') => "multiple".to_owned(),
        "" | "br" | "dcb" | "dcz" | "deflate" | "gzip" | "zstd" => first,
        _ => "@unknown".to_owned(),
    }
}

/// A body that is still on its way.
#[derive(Clone)]
pub struct Rest(Arc<Mutex<Option<Box<dyn Read + Send>>>>);

impl Rest {
    pub fn new(body: impl Read + Send + 'static) -> Self {
        Self(Arc::new(Mutex::new(Some(Box::new(body)))))
    }

    /// It can only be read once. Files begin again after a [`crate::StartsAgain`].
    pub fn take(&self) -> Option<Box<dyn Read + Send>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl fmt::Debug for Rest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Rest")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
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
    /// What it says about the file that this is a part of, if parts were asked
    /// for. Scripts must not see it: `headers` has what they can.
    pub part: Vec<(String, String)>,
    /// The body, if this is a file that the request left to be read later.
    ///
    /// This does not go to other processes, which get it piece by piece.
    #[serde(skip)]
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
            part: Vec::new(),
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

    /// All that a header with a list says, which can come in parts.
    pub fn list(&self, name: &str) -> Option<String> {
        let own = self.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
        let parts: Vec<&str> = own.map(|(_, value)| value.as_str()).collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// The essence of the MIME type in lowercase, or nothing if it is unknown.
    pub fn mime_type(&self) -> String {
        MimeType::of(&self.headers).map(|kind| kind.essence).unwrap_or_default()
    }

    pub fn nosniff(&self) -> bool {
        crate::types::is_certain(self)
    }

    pub fn charset(&self) -> Option<String> {
        MimeType::of(&self.headers)?.parameter("charset").map(str::to_ascii_lowercase)
    }

    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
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
