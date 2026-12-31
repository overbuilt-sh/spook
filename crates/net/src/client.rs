//! Loading things: at once, or piece by piece while something else happens.

use crate::cache::{Cache, Entry, Key as CacheKey, Turn};
use crate::control::Pieces;
use crate::dictionaries::Dictionaries;
use crate::resume::{Next, Resume};
use crate::transport::{Body, Group, Key, Transport, runtime};
use crate::{
    Cookies, Error, Mode, Place, Request, Response, ResponseKind, Rest, Upload, Url, cors, data, file, http,
    policy, prepare, trace, types,
};
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use spook_policy::Space;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// What a browser session loads with. Everything in here is shared by those
/// pages that may know about each other, and by no others.
///
/// Clones share all of it.
#[derive(Clone, Default)]
pub struct Client {
    pub cookies: Arc<Cookies>,
    pub(crate) transport: Transport,
    pub(crate) cache: Arc<Cache>,
    pub(crate) preflights: Arc<cors::Answers>,
    pub(crate) dictionaries: Arc<Dictionaries>,
}

/// What happens while something loads, in this order.
#[derive(Debug, Serialize, Deserialize)]
pub enum Event {
    /// So many bytes of the body of the request are on their way. Only those hear
    /// this who watch it, see [`Request::asks_first`].
    Sent(usize),
    /// The answer has begun. Its body is empty here.
    Start(Box<Response>),
    /// Another piece of the body.
    Data(#[serde(with = "crate::wire::bytes")] Bytes),
    /// Nothing more comes, as that was all or as something went wrong.
    End(Result<(), Error>),
}

/// Tells tools what was loaded, and how long the first and all of it took.
fn note(request: &Request, start: Instant, answered: Instant, length: usize) {
    if trace::is_on() {
        let first = answered.duration_since(start).as_secs_f64() * 1000.0;
        let all = start.elapsed().as_secs_f64() * 1000.0;
        trace::note(format_args!("load {all:.0} first {first:.0} bytes {length} {}", request.url));
    }
}

/// Something that loads. Dropping this stops it.
pub struct Loading(Option<Box<dyn FnOnce() + Send>>);

impl Drop for Loading {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop();
        }
    }
}

impl Loading {
    pub(crate) fn of(work: impl Future<Output = ()> + Send + 'static) -> Self {
        runtime().spawn(work).into()
    }

    pub fn new(stop: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(stop)))
    }

    /// Lets it go on without anyone who could stop it.
    pub fn detach(mut self) {
        self.0 = None;
    }
}

impl From<JoinHandle<()>> for Loading {
    fn from(task: JoinHandle<()>) -> Self {
        Self::new(move || task.abort())
    }
}

impl std::fmt::Debug for Loading {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Loading")
    }
}

/// The body of a response.
pub(crate) enum Content {
    Whole(Bytes),
    Arriving(Box<Body>, Option<Box<Keeping>>),
    /// From a service worker.
    Made(Pieces),
    /// The start is there already.
    Begun(Bytes, Box<Content>),
}

/// Puts an answer into the cache once it is complete.
pub(crate) struct Keeping {
    cache: Arc<Cache>,
    key: CacheKey,
    entry: Entry,
    body: Vec<u8>,
    arrived: Arc<AtomicUsize>,
    /// Where it may go as well.
    dictionaries: Option<Arc<Dictionaries>>,
    /// Lets others go on once this is stored, or was given up.
    _turn: Option<Turn>,
}

impl Keeping {
    pub fn new(
        cache: Arc<Cache>,
        key: CacheKey,
        entry: Entry,
        arrived: Arc<AtomicUsize>,
        dictionaries: Option<Arc<Dictionaries>>,
        turn: Option<Turn>,
    ) -> Self {
        Self { cache, key, entry, body: Vec::new(), arrived, dictionaries, _turn: turn }
    }

    fn finish(mut self) {
        // It grew piece by piece, and is kept for long.
        self.body.shrink_to_fit();
        let arrived = self.arrived.load(Ordering::Relaxed);
        let entry = Entry { body: self.body.into(), arrived, ..self.entry };
        if let Some(dictionaries) = &self.dictionaries {
            dictionaries.add(&self.key, &entry);
        }
        self.cache.store(self.key, entry);
    }
}

impl Content {
    pub async fn next(&mut self) -> Result<Option<Bytes>, Error> {
        let (body, keeping) = match self {
            Self::Whole(bytes) => {
                return Ok(Some(std::mem::take(bytes)).filter(|bytes| !bytes.is_empty()));
            }
            Self::Made(pieces) => return pieces.next().await,
            Self::Begun(start, rest) => {
                let start = std::mem::take(start);
                *self = std::mem::replace(rest, Self::Whole(Bytes::new()));
                return Ok(Some(start));
            }
            Self::Arriving(body, keeping) => (body, keeping),
        };
        let next = body.next().await?;
        match &next {
            Some(bytes) => {
                if let Some(keeping) = keeping {
                    keeping.body.extend_from_slice(bytes);
                }
                // Films can be larger than anything that is kept.
                keeping.take_if(|keeping| keeping.body.len() as u64 > crate::MAX_BODY);
            }
            None => {
                if let Some(keeping) = keeping.take() {
                    keeping.finish();
                }
            }
        }
        Ok(next)
    }

    /// Leaves the body out, as nobody will see it.
    pub fn skip(self) {
        match self {
            Self::Arriving(body, keeping) => {
                if let Some(keeping) = keeping {
                    keeping.finish();
                }
                body.skip();
            }
            Self::Begun(_, rest) => rest.skip(),
            Self::Whole(_) | Self::Made(_) => {}
        }
    }
}

/// How long to say nothing about an upload after something was said:
/// <https://xhr.spec.whatwg.org/#the-send()-method>
const PAUSE: Duration = Duration::from_millis(50);

/// How long a [`Reader`] waits before it asks whether to go on.
const LOOK: Duration = Duration::from_millis(500);

/// Reads a body on another thread than the one that it arrives on. More only
/// comes once somebody wants it. While nothing arrives, reading is interrupted
/// now and then, so that whoever reads can stop.
struct Reader {
    content: Content,
    piece: Bytes,
    /// How to go on after the connection was lost.
    resume: Option<Resume>,
}

impl Reader {
    async fn next(&mut self) -> Result<Next, Error> {
        match &mut self.resume {
            Some(resume) => resume.next(&mut self.content).await,
            None => Ok(self.content.next().await?.map_or(Next::End, Next::Bytes)),
        }
    }
}

impl io::Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.piece.is_empty() {
            let next = async { tokio::time::timeout(LOOK, self.next()).await };
            match runtime().block_on(next) {
                Ok(Ok(Next::Bytes(piece))) => self.piece = piece,
                Ok(Ok(Next::End)) => return Ok(0),
                Ok(Ok(Next::Again(again))) => return Err(io::Error::other(again)),
                Ok(Err(error)) => return Err(io::Error::other(error.to_string())),
                Err(_) => return Err(io::ErrorKind::Interrupted.into()),
            }
        }
        let count = self.piece.len().min(buffer.len());
        buffer[..count].copy_from_slice(&self.piece.split_to(count));
        Ok(count)
    }
}

impl Client {
    pub fn new(cookies: Arc<Cookies>) -> Self {
        Self { cookies, ..Self::default() }
    }

    /// One that keeps answers in a directory, too, or only reads those there.
    pub fn with_cache(cookies: Arc<Cookies>, directory: &Path, may_write: bool) -> io::Result<Self> {
        Ok(Self { cookies, cache: Arc::new(Cache::open(directory, may_write)?), ..Self::default() })
    }

    /// Forgets answers by who they were for, which is the site of a page and
    /// maybe a word after it, and by where they came from.
    pub fn clear_cache(&self, is_unwanted: impl Fn(&str, &Url) -> bool + Send + Sync + 'static) {
        self.preflights.clear();
        self.dictionaries.clear(&is_unwanted);
        self.cache.clear(Arc::new(is_unwanted));
    }

    /// Waits until everything that is kept is on disk.
    pub fn finish(&self) {
        self.cache.finish();
    }

    /// Loads something, blocking until it is complete.
    pub fn fetch(&self, request: &Request) -> Result<Response, Error> {
        runtime().block_on(self.complete(request, None))
    }

    /// Loads something, and passes it on once it is complete, on another
    /// thread. That must not take long, as everything else waits for it.
    pub fn load(
        &self,
        request: Request,
        done: impl FnOnce(Result<Response, Error>) + Send + 'static,
    ) -> Loading {
        self.load_observed(request, None, done)
    }

    pub(crate) fn load_observed(
        &self,
        request: Request,
        prefix: Option<crate::Prefix>,
        done: impl FnOnce(Result<Response, Error>) + Send + 'static,
    ) -> Loading {
        let client = self.clone();
        runtime()
            .spawn(async move {
                let start = Instant::now();
                let result = client.complete(&request, prefix).await;
                note(&request, start, start, result.as_ref().map_or(0, |response| response.body.len()));
                done(result);
            })
            .into()
    }

    async fn complete(
        &self,
        request: &Request,
        mut prefix: Option<crate::Prefix>,
    ) -> Result<Response, Error> {
        let (mut response, mut content) = self.open(request).await?;
        while let Some(bytes) = content.next().await? {
            // Films may only be larger for those who take them in pieces.
            if bytes.len() as u64 > crate::MAX_BODY.saturating_sub(response.body.len() as u64) {
                return Err(Error::TooLarge);
            }
            response.body.extend_from_slice(&bytes);
            if prefix.as_ref().is_some_and(|(ready, _)| ready(&response.body))
                && let Some((_, inspect)) = prefix.take()
            {
                inspect(&response);
            }
        }
        Ok(response)
    }

    /// The same, but tells what happens as soon as it does.
    pub fn start(&self, mut request: Request, mut tell: impl FnMut(Event) + Send + 'static) -> Loading {
        let client = self.clone();
        request.upload = (request.asks_first && request.body.is_some()).then(Upload::default);
        let task = runtime().spawn(async move {
            let start = Instant::now();
            let (mut answered, mut length) = (start, 0);
            let load = async {
                let (response, mut content) = client.open_watched(&request, &mut tell).await?;
                answered = Instant::now();
                tell(Event::Start(Box::new(response)));
                while let Some(bytes) = content.next().await? {
                    length += bytes.len();
                    tell(Event::Data(bytes));
                }
                Ok(())
            };
            let result = load.await;
            note(&request, start, answered, length);
            tell(Event::End(result));
        });
        task.into()
    }

    /// Opens a connection to a server that a document will likely need.
    /// Requests without credentials use others than those with them.
    /// `reach` is how far into the network it may go.
    pub fn preconnect(&self, url: &Url, place: Option<&Place>, with_credentials: bool, reach: Space) {
        if let Some(key) = Self::server(url, place, with_credentials) {
            self.transport.preconnect(key, reach);
        }
    }

    /// Only finds out where the server is.
    pub fn prepare_name(&self, url: &Url, place: Option<&Place>) {
        if let Some(key) = Self::server(url, place, true) {
            self.transport.prepare_name(key);
        }
    }

    fn server(url: &Url, place: Option<&Place>, with_credentials: bool) -> Option<Key> {
        let partition = http::partition_of(&place.cloned().unwrap_or_else(|| Place::top(url)));
        let is_web = matches!(url.scheme(), "http" | "https");
        is_web.then(|| Key::new(url, Group { partition, with_credentials }).ok())?
    }

    /// Tells how much was sent until the answer begins.
    async fn open_watched(
        &self,
        request: &Request,
        mut tell: impl FnMut(Event) + Send,
    ) -> Result<(Response, Content), Error> {
        let mut open = std::pin::pin!(self.open(request));
        let Some(upload) = &request.upload else { return open.await };
        let mut told = 0;
        loop {
            let count = tokio::select! {
                biased;
                opened = &mut open => return opened,
                count = upload.more() => count,
            };
            if count > told {
                told = count;
                tell(Event::Sent(count));
            }
            tokio::select! {
                biased;
                opened = &mut open => return opened,
                () = tokio::time::sleep(PAUSE) => {}
            }
        }
    }

    /// <https://fetch.spec.whatwg.org/#main-fetch>
    pub(crate) async fn open(&self, request: &Request) -> Result<(Response, Content), Error> {
        let mut request = request.clone();
        prepare(&mut request)?;
        let (mut response, mut content) = self.answer(&request).await?;
        if request.files.include(&response) {
            types::check(&request, &response)?;
            policy::check(&request, &response)?;
            let resume = Resume::new(self, &request, &response, &content);
            response.rest = Some(Rest::new(Reader { content, piece: Bytes::new(), resume }));
            return Ok((response, Content::Whole(Bytes::new())));
        }
        if policy::expects_content(&request) {
            // Nobody may see any of it before all of it was checked.
            while let Some(bytes) = content.next().await? {
                response.body.extend_from_slice(&bytes);
            }
            types::check(&request, &response)?;
            policy::check(&request, &response)?;
            content = Content::Whole(std::mem::take(&mut response.body).into());
        } else if response.kind == ResponseKind::Opaque {
            // What a page cannot read may turn out to be what it may not even
            // have, which its start tells.
            while !types::tells_kind(&response.body) {
                let Some(bytes) = content.next().await? else { break };
                response.body.extend_from_slice(&bytes);
            }
            types::check(&request, &response)?;
            let start = std::mem::take(&mut response.body);
            if !start.is_empty() {
                content = Content::Begun(start.into(), Box::new(content));
            }
        } else {
            types::check(&request, &response)?;
        }
        Ok((response, content))
    }

    async fn answer(&self, request: &Request) -> Result<(Response, Content), Error> {
        let whole = |mut response: Response| {
            let body = std::mem::take(&mut response.body);
            (response, Content::Whole(body.into()))
        };
        match request.url.scheme() {
            "http" | "https" => {
                let (response, body) = http::fetch(request, self).await?;
                Ok((response, body))
            }
            "data" => data::fetch(&request.url).map(|mut response| {
                if request.method == "HEAD" {
                    response.body.clear();
                }
                whole(response)
            }),
            "file" => {
                if request.client.as_ref().is_some_and(|client| client.scheme() != "file") {
                    return Err(Error::LocalFileBlocked);
                }
                if matches!(request.mode, Mode::Cors | Mode::SameOrigin) {
                    return Err(Error::CrossOrigin("local files may not read each other".into()));
                }
                let url = request.url.clone();
                let read = tokio::task::spawn_blocking(move || file::fetch(&url)).await;
                let mut response = read.map_err(|error| Error::Network(error.to_string()))??;
                // A page that someone downloaded may show other files, but not
                // know what is in them.
                if request.mode == Mode::NoCors && request.client.is_some() {
                    response.kind = ResponseKind::Opaque;
                }
                Ok(whole(response))
            }
            scheme => Err(Error::UnsupportedScheme(scheme.to_owned())),
        }
    }
}
