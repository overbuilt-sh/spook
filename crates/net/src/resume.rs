//! Files to save go on where they were when their connection is lost.
//! <https://www.rfc-editor.org/rfc/rfc9110#name-range-requests>
//!
//! That is only possible if the server proves that the rest is one of the same
//! file. Without that, they start again from their first byte.

use crate::client::{Client, Content};
use crate::{Error, Files, Origin, Request, Response, control::Control, http, policy, types};
use hyper::body::Bytes;
use std::fmt;
use std::pin::Pin;
use std::time::Duration;

/// How often to ask in a row. Later attempts wait longer, half a minute
/// altogether, as a computer needs some time to find another network.
const MOST: u32 = 6;

/// What readers of a file get instead of its next bytes once it starts again. They
/// have to forget all that they have, as the bytes after this are the first ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartsAgain {
    /// How large it is now, if that is known.
    pub size: Option<u64>,
}

impl fmt::Display for StartsAgain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the file starts again")
    }
}

impl std::error::Error for StartsAgain {}

/// What comes next.
pub enum Next {
    Bytes(Bytes),
    Again(StartsAgain),
    End,
}

/// What a server answered to a question for more.
enum Found {
    Rest(Content),
    /// All of it, maybe of another version.
    Whole(File, Content),
    /// Nothing that helps, or what may be a part of something else.
    Other,
}

type Asking = Pin<Box<dyn Future<Output = Result<Found, Error>> + Send>>;

/// What is known about a file from the answer that began with its first byte.
struct File {
    /// Who sent it. The same address can lead to others later, whose names for
    /// versions say nothing about this file.
    origin: Origin,
    /// `None` if nothing could prove that something is a part of it.
    version: Option<Version>,
    size: Option<u64>,
    is_page: bool,
}

/// What is needed to ask for the rest of a file.
pub struct Resume {
    client: Client,
    request: Request,
    file: File,
    /// How much of it is there.
    had: u64,
    /// How often this asked since something came.
    tries: u32,
    /// How often it started again.
    starts: u32,
    /// Whether the next question is for all of it.
    wants_whole: bool,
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

    /// Whether an answer says that it is a part of this version. Some servers only
    /// look at the range, and never say that the file is another one.
    fn fits(&self, response: &Response) -> bool {
        response.header(self.0) == Some(&*self.1)
    }
}

fn is_packed(response: &Response) -> bool {
    response.header("content-encoding").is_some_and(|coding| !coding.eq_ignore_ascii_case("identity"))
}

impl File {
    fn of(response: &Response) -> Self {
        let is_packed = is_packed(response);
        let told = response.header("content-length").filter(|_| !is_packed);
        let size = told.and_then(|size| size.trim().parse().ok());
        Self {
            origin: response.url.origin(),
            version: Version::of(response).filter(|_| size.is_some()),
            size,
            is_page: response.mime_type() == "text/html",
        }
    }
}

impl Resume {
    /// `None` if a lost connection is the end of it.
    pub fn new(client: &Client, request: &Request, response: &Response, content: &Content) -> Option<Self> {
        let is_whole = response.status == 200
            && request.method == "GET"
            && !request.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("range"));
        if !is_whole || !matches!(content, Content::Arriving(..)) {
            return None;
        }
        let mut request = request.clone();
        // It came from the network before.
        request.controller = Control::Nobody;
        // What comes now is one as well, whatever its headers say.
        request.files = Files::Always;
        Some(Self {
            client: client.clone(),
            request,
            file: File::of(response),
            had: 0,
            tries: 0,
            starts: 0,
            wants_whole: false,
            asking: None,
        })
    }

    /// What comes next, from `content` or what takes its place. Nothing is lost if
    /// this is dropped before there is something.
    pub async fn next(&mut self, content: &mut Content) -> Result<Next, Error> {
        loop {
            let next = match &mut self.asking {
                None => content.next().await,
                Some(asking) => {
                    // The next answer may wait for the cache until this one lets go of it.
                    *content = Content::Whole(Bytes::new());
                    let answer = asking.await;
                    self.asking = None;
                    match answer {
                        Ok(Found::Rest(rest)) => {
                            *content = rest;
                            continue;
                        }
                        Ok(Found::Whole(..)) if self.starts >= MOST => {
                            let why = "the connection was lost each time";
                            return Err(Error::Network(why.to_owned()));
                        }
                        Ok(Found::Whole(file, whole)) => {
                            let size = file.size;
                            (*content, self.file) = (whole, file);
                            (self.had, self.wants_whole) = (0, false);
                            self.starts += 1;
                            return Ok(Next::Again(StartsAgain { size }));
                        }
                        Ok(Found::Other) => {
                            // That was only about a part the first time.
                            let waits = std::mem::replace(&mut self.wants_whole, true);
                            self.ask_again("the server does not send the file again", waits)?;
                            continue;
                        }
                        Err(error) => Err(error),
                    }
                }
            };
            let is_whole = self.file.size == Some(self.had);
            let is_short = self.file.size.is_some_and(|size| self.had < size);
            match next {
                Err(Error::Network(_)) if is_whole => return Ok(Next::End),
                Err(Error::Network(why)) => self.ask_again(&why, true)?,
                // Not every answer says how long it is.
                Ok(None) if is_short => self.ask_again("the file ends too early", true)?,
                Ok(None) => return Ok(Next::End),
                Ok(Some(bytes)) => {
                    self.had += bytes.len() as u64;
                    if self.file.size.is_some_and(|size| self.had > size) {
                        // Nobody knows which of it belongs to the file.
                        self.wants_whole = true;
                        self.ask_again("the file is longer than the server said", false)?;
                        continue;
                    }
                    // It is worth going on, but not without any pause.
                    self.tries = self.tries.min(1);
                    return Ok(Next::Bytes(bytes));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Asks for the rest, or for all of it, unless that was enough. `why` is what
    /// went wrong.
    fn ask_again(&mut self, why: &str, waits: bool) -> Result<(), Error> {
        self.wants_whole |= self.file.version.is_none();
        // Each start brings something, after which there are new tries. Without a
        // limit of their own, a file that is always cut off would go on forever.
        if self.tries >= MOST || self.wants_whole && self.starts >= MOST {
            return Err(Error::Network(why.to_owned()));
        }
        let wait = if waits && self.tries > 0 { 1 << (self.tries - 1) } else { 0 };
        self.tries += 1;
        let (client, mut request) = (self.client.clone(), self.request.clone());
        let known = self.file.version.clone().filter(|_| !self.wants_whole).zip(self.file.size);
        let part = known.map(|(version, size)| {
            request.version = Some(version.1.clone());
            request.headers.push(("range".to_owned(), format!("bytes={}-", self.had)));
            let range = format!("bytes {}-{}/{size}", self.had, size.saturating_sub(1));
            (version, self.file.origin.clone(), range)
        });
        let was_page = self.file.is_page;
        self.asking = Some(Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let (response, content) = http::fetch(&request, &client).await?;
            if response.status >= 500 {
                return Err(Error::Network("the server cannot answer now".to_owned()));
            }
            if let Some((version, origin, range)) = part
                && response.status == 206
                && response.url.origin() == origin
                && response
                    .header("content-range")
                    .is_some_and(|told| told.trim().eq_ignore_ascii_case(&range))
                && !is_packed(&response)
                && version.fits(&response)
            {
                return Ok(Found::Rest(content));
            }
            let file = File::of(&response);
            // Networks that want a login first answer everything with a page.
            if response.status != 200 || file.is_page && !was_page {
                return Ok(Found::Other);
            }
            types::check(&request, &response)?;
            policy::check(&request, &response)?;
            Ok(Found::Whole(file, content))
        }));
        Ok(())
    }
}
