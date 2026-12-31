//! Files to save go on where they were when their connection is lost.
//! <https://www.rfc-editor.org/rfc/rfc9110#name-range-requests>

use crate::client::{Client, Content};
use crate::{Error, Files, Origin, Request, Response, control::Control, http};
use hyper::body::Bytes;
use std::pin::Pin;
use std::time::Duration;

/// How often to ask in a row. Later attempts wait longer, half a minute
/// altogether, as a computer needs some time to find another network.
const MOST: u32 = 6;

/// The rest of a file, or `None` if the server does not send it.
type Asking = Pin<Box<dyn Future<Output = Result<Option<Content>, Error>> + Send>>;

/// What is needed to ask for the rest of a file.
pub struct Resume {
    client: Client,
    request: Request,
    /// Who sent the start. The same address can lead to others later, whose names
    /// for versions say nothing about this file.
    origin: Origin,
    version: Version,
    size: u64,
    /// How much of it is there.
    had: u64,
    tries: u32,
    asking: Option<Asking>,
}

/// The header that says which version of a file this is, and what it says.
#[derive(Clone)]
struct Version(&'static str, String);

impl Version {
    /// Only what changes with every byte is good enough.
    fn of(response: &Response) -> Option<Self> {
        if let Some(tag) = response.header("etag") {
            return tag.starts_with('"').then(|| Self("etag", tag.to_owned()));
        }
        let date = |name| httpdate::parse_http_date(response.header(name)?.trim()).ok();
        // It could have changed twice in a second.
        let age = date("date")?.duration_since(date("last-modified")?).ok()?;
        let modified = response.header("last-modified")?;
        (age >= Duration::from_secs(1)).then(|| Self("last-modified", modified.to_owned()))
    }

    /// Whether an answer to a question for this version is a part of it. Servers
    /// may leave out the date, but not the tag. After redirects, they did not
    /// hear which version it has to be.
    fn fits(&self, response: &Response) -> bool {
        let is_known = self.0 == "last-modified" && response.before.is_empty();
        response.header(self.0).map_or(is_known, |other| other == self.1)
    }
}

fn is_packed(response: &Response) -> bool {
    response.header("content-encoding").is_some_and(|coding| !coding.eq_ignore_ascii_case("identity"))
}

impl Resume {
    /// `None` if a lost connection is the end of it.
    pub fn new(client: &Client, request: &Request, response: &Response, content: &Content) -> Option<Self> {
        let is_whole = response.status == 200
            && request.method == "GET"
            && !request.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("range"));
        if !is_whole || is_packed(response) || !matches!(content, Content::Arriving(..)) {
            return None;
        }
        let size = response.header("content-length")?.trim().parse().ok()?;
        let version = Version::of(response)?;
        let mut request = request.clone();
        // It came from the network before.
        request.controller = Control::Nobody;
        request.version = Some(version.1.clone());
        // The rest is one as well, whatever its headers say.
        request.files = Files::Always;
        let (client, origin) = (client.clone(), response.url.origin());
        Some(Self { client, request, origin, version, size, had: 0, tries: 0, asking: None })
    }

    /// The next piece of the file, from `content` or what takes its place.
    /// Nothing is lost if this is dropped before there is one.
    pub async fn next(&mut self, content: &mut Content) -> Result<Option<Bytes>, Error> {
        loop {
            let next = match &mut self.asking {
                None => content.next().await,
                Some(asking) => {
                    let answer = asking.await;
                    self.asking = None;
                    match answer {
                        Ok(Some(rest)) => {
                            *content = rest;
                            continue;
                        }
                        Ok(None) => {
                            let why = "the connection was lost, and the server does not send the rest";
                            return Err(Error::Network(why.to_owned()));
                        }
                        Err(error) => Err(error),
                    }
                }
            };
            let is_whole = self.had == self.size;
            match next {
                Err(Error::Network(_)) if is_whole => return Ok(None),
                // Not every answer says how long it is.
                Err(Error::Network(_)) | Ok(None) if !is_whole && self.tries < MOST => self.ask(),
                Ok(None) if !is_whole => {
                    return Err(Error::Network("the file ends too early".to_owned()));
                }
                Ok(Some(bytes)) => {
                    self.had += bytes.len() as u64;
                    if self.had > self.size {
                        return Err(Error::Network("the file is longer than the server said".to_owned()));
                    }
                    // It is worth going on, but not without any pause.
                    self.tries = self.tries.min(1);
                    return Ok(Some(bytes));
                }
                other => return other,
            }
        }
    }

    fn ask(&mut self) {
        let wait = Duration::from_secs(if self.tries == 0 { 0 } else { 1 << (self.tries - 1) });
        self.tries += 1;
        let (client, mut request) = (self.client.clone(), self.request.clone());
        let (origin, version) = (self.origin.clone(), self.version.clone());
        request.headers.push(("range".to_owned(), format!("bytes={}-", self.had)));
        let part = format!("bytes {}-{}/{}", self.had, self.size.saturating_sub(1), self.size);
        self.asking = Some(Box::pin(async move {
            tokio::time::sleep(wait).await;
            let (response, content) = http::fetch(&request, &client).await?;
            if response.status >= 500 {
                return Err(Error::Network("the server cannot answer now".to_owned()));
            }
            let is_rest = response.status == 206
                && response.url.origin() == origin
                && response
                    .header("content-range")
                    .is_some_and(|told| told.trim().eq_ignore_ascii_case(&part))
                && !is_packed(&response)
                && version.fits(&response);
            Ok(is_rest.then_some(content))
        }));
    }
}
