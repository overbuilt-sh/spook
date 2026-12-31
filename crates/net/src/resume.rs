//! Files to save go on where they were when their connection is lost.
//! <https://www.rfc-editor.org/rfc/rfc9110#name-range-requests>

use crate::client::{Client, Content};
use crate::{Error, Request, Response, control::Control, http};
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

    /// Whether an answer to a question for this version is a part of it. After
    /// redirects, the server did not hear which one it has to be.
    fn fits(&self, response: &Response) -> bool {
        response.header(self.0).map_or(response.before.is_empty(), |other| other == self.1)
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
        Some(Self { client: client.clone(), request, version, size, had: 0, tries: 0, asking: None })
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
            match next {
                Err(Error::Network(_)) if self.tries < MOST => self.ask(),
                Ok(Some(bytes)) => {
                    self.had += bytes.len() as u64;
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
        let (client, mut request, version) =
            (self.client.clone(), self.request.clone(), self.version.clone());
        request.headers.push(("range".to_owned(), format!("bytes={}-", self.had)));
        let part = format!("bytes {}-{}/{}", self.had, self.size.saturating_sub(1), self.size);
        self.asking = Some(Box::pin(async move {
            tokio::time::sleep(wait).await;
            let (response, content) = http::fetch(&request, &client).await?;
            if response.status >= 500 {
                return Err(Error::Network("the server cannot answer now".to_owned()));
            }
            let is_rest = response.status == 206
                && response
                    .header("content-range")
                    .is_some_and(|told| told.trim().eq_ignore_ascii_case(&part))
                && !is_packed(&response)
                && version.fits(&response);
            Ok(is_rest.then_some(content))
        }));
    }
}
