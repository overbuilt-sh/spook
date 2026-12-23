//! Resource loading.
//!
//! Everything received here is untrusted. Responses are bounded in size and
//! time, and a page from the network can never read local files.
//!
//! Reference: <https://fetch.spec.whatwg.org/>

use std::fmt;
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;
use ureq::ResponseExt;
pub use url::Url;

/// The largest response body accepted.
const MAX_BODY: u64 = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct Response {
    /// Where the content came from, after redirects.
    pub url: Url,
    pub status: u16,
    /// Lowercase, without parameters. Empty if unknown.
    pub mime_type: String,
    pub charset: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub enum Error {
    UnsupportedScheme(String),
    /// A page from the network asked for a local file.
    LocalFileBlocked,
    TooLarge,
    File(std::io::Error),
    Network(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedScheme(scheme) => write!(f, "“{scheme}:” addresses are not supported"),
            Self::LocalFileBlocked => f.write_str("a web page may not open local files"),
            Self::TooLarge => f.write_str("the response is too large"),
            Self::File(error) => error.fmt(f),
            Self::Network(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

/// Loads `url`, blocking until it is complete. `initiator` is the page asking,
/// or `None` if it was the user.
pub fn fetch(url: &Url, initiator: Option<&Url>) -> Result<Response, Error> {
    match url.scheme() {
        "http" | "https" => http(url),
        "data" => data(url),
        "file" if initiator.is_none_or(|i| i.scheme() == "file") => file(url),
        "file" => Err(Error::LocalFileBlocked),
        scheme => Err(Error::UnsupportedScheme(scheme.to_owned())),
    }
}

/// <https://fetch.spec.whatwg.org/#data-urls>
fn data(url: &Url) -> Result<Response, Error> {
    let invalid = || Error::Network("this data is broken".to_owned());
    let (kind, body) = url.path().split_once(',').ok_or_else(invalid)?;
    let query = url.query().map(|query| format!("?{query}")).unwrap_or_default();
    let body = percent_decode(body.as_bytes().iter().chain(query.as_bytes()).copied());
    let mut parts = kind.split(';').map(|part| part.trim().to_ascii_lowercase());
    let mime_type = parts.next().filter(|kind| !kind.is_empty()).unwrap_or_else(|| "text/plain".to_owned());
    let (mut charset, mut encoded) = (None, false);
    for part in parts {
        encoded = part == "base64";
        charset = part.strip_prefix("charset=").map(str::to_owned).or(charset);
    }
    let body = if encoded { base64(&body).ok_or_else(invalid)? } else { body };
    Ok(Response { url: url.clone(), status: 200, mime_type, charset, body })
}

fn percent_decode(mut bytes: impl Iterator<Item = u8> + Clone) -> Vec<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let mut out = Vec::new();
    while let Some(byte) = bytes.next() {
        let mut ahead = bytes.clone();
        if byte == b'%'
            && let (Some(high), Some(low)) = (ahead.next().and_then(digit), ahead.next().and_then(digit))
        {
            out.push((high * 16 + low) as u8);
            bytes = ahead;
        } else {
            out.push(byte);
        }
    }
    out
}

fn base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in text.iter().filter(|b| !b.is_ascii_whitespace() && **b != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = buffer << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn read_bounded(reader: impl Read) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    reader.take(MAX_BODY + 1).read_to_end(&mut body).map_err(|e| Error::Network(e.to_string()))?;
    if body.len() as u64 > MAX_BODY { Err(Error::TooLarge) } else { Ok(body) }
}

fn file(url: &Url) -> Result<Response, Error> {
    let not_found = || Error::File(std::io::ErrorKind::NotFound.into());
    let path = url.to_file_path().map_err(|()| not_found())?;
    let mime_type = match path.extension().and_then(|e| e.to_str()) {
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("svg") => "image/svg+xml",
        Some("txt" | "md") => "text/plain",
        _ => "",
    };
    let file = std::fs::File::open(&path).map_err(Error::File)?;
    // Reading a device or pipe could block forever.
    if !file.metadata().map_err(Error::File)?.is_file() {
        return Err(not_found());
    }
    Ok(Response {
        url: url.clone(),
        status: 200,
        mime_type: mime_type.to_owned(),
        charset: None,
        body: read_bounded(file)?,
    })
}

fn http(url: &Url) -> Result<Response, Error> {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(concat!("Mozilla/5.0 (compatible; Spook/", env!("CARGO_PKG_VERSION"), ")"))
            .build()
            .into()
    });
    let network = |e: ureq::Error| Error::Network(e.to_string());
    let response =
        agent.get(url.as_str()).header("Accept", "text/html,text/css,*/*;q=0.8").call().map_err(network)?;
    let final_url = Url::parse(&response.get_uri().to_string()).unwrap_or_else(|_| url.clone());
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut parts = content_type.split(';').map(str::trim);
    let mime_type = parts.next().unwrap_or("").to_owned();
    let charset = parts.find_map(|p| p.strip_prefix("charset=")).map(|c| c.trim_matches('"').to_owned());
    Ok(Response {
        url: final_url,
        status: response.status().as_u16(),
        mime_type,
        charset,
        body: read_bounded(response.into_body().into_reader())?,
    })
}
