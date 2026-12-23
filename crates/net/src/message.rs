//! Requests and responses.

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

/// <https://fetch.spec.whatwg.org/#concept-request-credentials-mode>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    /// The document that asks, or `None` if it is the user.
    pub client: Option<Url>,
    /// What to send as the referrer, if anything.
    pub referrer: Option<Url>,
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
            referrer: client.clone(),
            client,
        }
    }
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
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The essence of the MIME type in lowercase, or nothing if it is unknown.
    pub fn mime_type(&self) -> String {
        let kind = self.header("content-type").unwrap_or("");
        kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
    }

    pub fn charset(&self) -> Option<String> {
        let parameters = self.header("content-type")?.split(';').skip(1);
        let mut pairs = parameters.filter_map(|p| p.split_once('='));
        let (_, charset) = pairs.find(|(name, _)| name.trim().eq_ignore_ascii_case("charset"))?;
        Some(charset.trim().trim_matches('"').to_ascii_lowercase())
    }

    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}
