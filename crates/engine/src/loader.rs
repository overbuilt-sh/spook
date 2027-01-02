//! Loading a document, off the page's thread.

use crate::downloads::Download;
use crate::lookahead::Lookahead;
use crate::network::Network;
use crate::page::{Failure, FailureKind, realm};
use crate::prefetch::Arriving;
use crate::sheets::{self, LoadedSheet};
use crate::source::{self, page_of};
use spook_bindings::{Decoding, Feed, Markup, encoding_so_far, escape, read_markup};
use spook_dom::{Document, Element, NodeId};
use spook_encoding::Encoding;
use spook_net::{Error, Event, Files, Navigated, Place, Request, Response, Url};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long a document that runs nothing so far may take to be complete, until
/// it is shown in parts. Those that are shown at once need less.
const PATIENCE: Duration = Duration::from_millis(50);
/// Yield to decoding between batches, even when the producer never falls behind.
const BATCH: usize = 64 * 1024;

pub struct Loaded {
    /// Whether it may go to text that its address names.
    pub allows_text: bool,
    /// Text that a redirect named, in place of what was asked for.
    pub text: Option<String>,
    pub url: Option<Url>,
    pub content: Content,
    pub content_type: String,
    pub encoding: Encoding,
    pub referrer: String,
    pub last_modified: Option<String>,
    pub wishes: Wishes,
    /// The language that a header names.
    pub language: Option<String>,
    pub network: Network,
    /// The answers that led here.
    pub before: Vec<(Url, Vec<(String, String)>)>,
    /// Why this is an error instead of the document.
    pub failure: Option<Failure>,
    /// What the server wants a name and a password for.
    pub realm: Option<String>,
    /// How it was loaded, if a server had it.
    pub navigated: Option<Navigated>,
}

/// What headers ask for that only a page with scripts can do.
#[derive(Clone, Default)]
pub struct Wishes {
    /// Going elsewhere after a while.
    pub refresh: Option<String>,
    /// Where rules are for what to load ahead.
    pub speculation: Option<String>,
}

impl Wishes {
    fn of(response: &Response) -> Self {
        let refresh = response.header("refresh").map(str::to_owned);
        Self { refresh, speculation: response.list("speculation-rules") }
    }

    fn has_any(&self) -> bool {
        self.refresh.is_some() || self.speculation.is_some()
    }
}

/// Where a navigation led.
pub enum Found {
    Page(Box<Loaded>),
    File(Download),
    /// The server has nothing to show, so the old page stays.
    Nothing,
    /// It is for another process, which gets the answer by asking for this.
    Elsewhere(Box<Request>),
}

pub enum Content {
    /// Nothing in there runs scripts, so it is complete.
    Static(Box<Document>, Vec<LoadedSheet>),
    /// The page has to parse this itself, as scripts run in between.
    Scripted(String),
    /// The same, but more is on its way.
    Arriving(Feed),
}

/// Loads a document and passes it to `show`, which returns whether anyone still
/// wants it. What arrives later wakes the page with `wake`.
/// `ahead` is the same document if it is on its way already.
pub fn load(
    request: &Request,
    ahead: Option<Arriving>,
    network: Network,
    show: impl Fn(Found) -> bool,
    wake: impl Fn(),
) {
    let find = show;
    let show = |loaded: Loaded| find(Found::Page(loaded.into()));
    let url = &request.url;
    let began = Instant::now();
    if url.scheme() == "about" {
        show(parse(String::new(), Some(url.clone()), Encoding::Utf8, network));
        return;
    }
    if let Some(page) = page_of(url) {
        let request = Request { url: page.clone(), files: Files::Never, ..request.clone() };
        let arriving = Arriving::start(&request, &network);
        let result = match arriving.events.recv() {
            Ok(Event::Start(response)) => complete(*response, &arriving.events),
            Ok(Event::End(Err(error))) => Err(error),
            _ => Err(Error::Network("loading failed".to_owned())),
        };
        show(match result {
            Ok(response) => {
                let is_markup = is_html(&response) || response.mime_type().ends_with("html");
                let text = match is_markup {
                    true => read_markup(&response).text,
                    false => String::from_utf8_lossy(&response.body).into_owned(),
                };
                parse(source::html(&page, &text), Some(url.clone()), Encoding::Utf8, network)
            }
            Err(Error::Elsewhere(number)) => {
                find(elsewhere(&Request { url: url.clone(), ..request }, number));
                return;
            }
            Err(error) => failed(&page, &error, network),
        });
        return;
    }
    // What did not work out ahead has its chance now.
    let ahead = ahead.and_then(|arriving| match arriving.events.recv() {
        // Files are only read bit by bit if that was clear from the start.
        Ok(Event::Start(mut response)) if response.is_ok() && !request.files.include(&response) => {
            // The way there may name another part of it.
            response.url.set_fragment(url.fragment());
            Some((Ok(Event::Start(response)), arriving))
        }
        _ => None,
    });
    let was_ahead = ahead.is_some();
    // A streamed page takes ownership of the load when it becomes visible.
    let (mut first, arriving) = ahead.unwrap_or_else(|| {
        let arriving = Arriving::start(request, &network);
        (arriving.events.recv(), arriving)
    });
    // A redirect can supply a new fragment, which then is all that counts.
    // Never expose directives in timing, document or history URLs.
    let (mut text, mut goes_elsewhere) = (None, false);
    if let Ok(Event::Start(response)) = &mut first {
        text = take_directives(&mut response.url);
        let own = response.url.fragment();
        goes_elsewhere = text.is_none() && own.is_some() && own != url.fragment();
        for (url, _) in &mut response.before {
            take_directives(url);
        }
    }
    let show = |loaded: Loaded| {
        let allows_text = loaded.allows_text && !goes_elsewhere;
        show(Loaded { allows_text, text: text.clone(), ..loaded })
    };
    let result = match first {
        // <https://html.spec.whatwg.org/multipage/browsing-the-web.html#populating-a-session-history-entry>
        Ok(Event::Start(response)) if matches!(response.status, 204 | 205) => {
            find(Found::Nothing);
            return;
        }
        Ok(Event::Start(response)) if response.rest.is_some() => {
            find(Found::File(Download::new(*response, None)));
            return;
        }
        Ok(Event::Start(response))
            if is_html(&response)
                || (response.mime_type() == "text/plain" && response.url.scheme() != "file") =>
        {
            let navigated = Navigated { was_ahead, ..Navigated::new(request, began, &response) };
            return stream(*response, navigated, arriving, &network, show, wake);
        }
        Ok(Event::Start(response)) => complete(*response, &arriving.events),
        Ok(Event::End(Err(Error::Elsewhere(number)))) => {
            find(elsewhere(request, number));
            return;
        }
        Ok(Event::End(Err(error))) => Err(error),
        _ => Err(Error::Network("loading failed".to_owned())),
    };
    match result {
        Ok(response) => {
            let Markup { text, content_type, encoding } = read_markup(&response);
            let network = network.with(Arc::new(response.policies()));
            let wishes = Wishes::of(&response);
            let url = Some(response.url.clone());
            let failure = says_nothing(&response, response.body.is_empty());
            let loaded = parse_as(text, url, content_type, encoding, network, wishes);
            let navigated = Navigated { was_ahead, ..Navigated::new(request, began, &response) };
            navigated.ended(response.body.len());
            show(describe(Loaded { failure, ..loaded }, &response, navigated));
        }
        Err(error) => _ = show(failed(url, &error, network)),
    }
}

/// Takes out what an address says about text to go to. Split before decoding:
/// an escaped delimiter belongs to the anchor or phrase.
pub(crate) fn take_directives(url: &mut Url) -> Option<String> {
    let (anchor, directives) = url.fragment()?.split_once(":~:")?;
    let (anchor, directives) = (anchor.to_owned(), directives.to_owned());
    url.set_fragment(Some(anchor.as_str()).filter(|anchor| !anchor.is_empty()));
    Some(directives)
}

fn elsewhere(request: &Request, number: u64) -> Found {
    // What it sent was sent.
    Found::Elsewhere(Box::new(Request { body: None, answer: Some(number), ..request.clone() }))
}

fn is_html(response: &Response) -> bool {
    // Files tell their encoding only as a whole.
    matches!(response.mime_type().as_str(), "" | "text/html") && response.url.scheme() != "file"
}

pub(crate) fn complete(mut response: Response, events: &Receiver<Event>) -> Result<Response, Error> {
    loop {
        match events.recv() {
            Ok(Event::Data(bytes)) => response.body.extend_from_slice(&bytes),
            Ok(Event::Sent(_)) => {}
            Ok(Event::End(result)) => return result.map(|()| response),
            Ok(Event::Start(_)) | Err(_) => return Err(Error::Network("loading failed".to_owned())),
        }
    }
}

/// What is wrong if a server only sends the number of an error. Those that want
/// a password are asked for in another way.
fn says_nothing(response: &Response, is_empty: bool) -> Option<Failure> {
    (is_empty && response.status >= 400 && realm(response).is_none()).then(|| Failure {
        kind: FailureKind::Empty,
        url: response.url.clone(),
        detail: format!("HTTP {}", response.status),
    })
}

/// Adds what the response says about the document.
fn describe(loaded: Loaded, response: &Response, navigated: Navigated) -> Loaded {
    let has_server = matches!(response.url.scheme(), "http" | "https");
    Loaded {
        allows_text: response.is_ok()
            && matches!(response.mime_type().as_str(), "text/html" | "text/plain")
            && !loaded.network.policies.starts_at_top(),
        navigated: has_server.then_some(navigated),
        referrer: response.referrer.as_ref().map(ToString::to_string).unwrap_or_default(),
        last_modified: response.header("last-modified").map(str::to_owned),
        language: response.header("content-language").map(str::to_owned),
        before: response.before.clone(),
        realm: realm(response),
        ..loaded
    }
}

/// Wait for the first event only. Leave the next batch (including any EOF)
/// in the channel so the page can see this prefix before it is complete.
fn read_batch(
    events: &Receiver<Event>,
    body: &mut Vec<u8>,
    started: Option<Instant>,
) -> Option<Result<(), Error>> {
    let mut next = match started {
        Some(start) => events.recv_timeout(PATIENCE.saturating_sub(start.elapsed())),
        None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
    };
    loop {
        match next {
            Ok(Event::Data(bytes)) => body.extend_from_slice(&bytes),
            Ok(Event::Sent(_)) => {}
            Ok(Event::End(result)) => return Some(result),
            Err(RecvTimeoutError::Timeout) => return None,
            Ok(Event::Start(_)) | Err(RecvTimeoutError::Disconnected) => {
                return Some(Err(Error::Network("loading failed".to_owned())));
            }
        }
        if body.len() >= BATCH || started.is_some_and(|start| start.elapsed() >= PATIENCE) {
            return None;
        }
        next = Ok(events.try_recv().ok()?);
    }
}

#[test]
fn queued_input_yields_before_eof_and_disconnect_is_not_success() {
    let (send, events) = std::sync::mpsc::channel();
    send.send(Event::Data(vec![b'a'; BATCH].into())).unwrap();
    send.send(Event::Data(vec![b'b'].into())).unwrap();
    send.send(Event::End(Ok(()))).unwrap();
    drop(send);
    let mut body = Vec::new();
    assert!(read_batch(&events, &mut body, None).is_none());
    assert_eq!(body.len(), BATCH);
    body.clear();
    assert!(matches!(read_batch(&events, &mut body, None), Some(Ok(()))));
    assert_eq!(body, b"b");
    assert!(matches!(read_batch(&events, &mut body, None), Some(Err(_))));
}

#[test]
fn the_display_deadline_applies_even_with_data_queued() {
    let (send, events) = std::sync::mpsc::channel();
    let mut body = Vec::new();
    let expired = Some(Instant::now() - PATIENCE);
    assert!(read_batch(&events, &mut body, expired).is_none());
    send.send(Event::Data(vec![b'x'].into())).unwrap();
    send.send(Event::End(Ok(()))).unwrap();
    assert!(read_batch(&events, &mut body, expired).is_none());
    assert_eq!(body, b"x");
    assert!(matches!(read_batch(&events, &mut body, None), Some(Ok(()))));
}

/// Reads a document while it arrives.
fn stream(
    mut response: Response,
    navigated: Navigated,
    arriving: Arriving,
    network: &Network,
    show: impl Fn(Loaded) -> bool,
    wake: impl Fn(),
) {
    let Arriving { events, loading } = arriving;
    let mut loading = Some(loading);
    let network = network.with(Arc::new(response.policies())).at(Place::top(&response.url));
    network.set_document(Some(response.url.clone()));
    let wishes = Wishes::of(&response);
    let plain = response.mime_type() == "text/plain";
    let content_type = if plain { "text/plain" } else { "text/html" };
    let mut ahead = Lookahead::new(Some(response.url.clone()), Encoding::Utf8, network.clone());
    ahead.links(&response);
    let mut decoding: Option<Decoding> = None;
    // What was read before anyone needed it.
    let mut markup = String::new();
    let mut feed: Option<Feed> = None;
    let mut started = None;
    let mut end = None;
    let mut size = 0;
    while end.is_none() {
        let before = response.body.len();
        end = read_batch(&events, &mut response.body, started.filter(|_| feed.is_none()));
        size += response.body.len() - before;
        if end.is_some() {
            navigated.ended(size);
        }
        // Without any of it, there is nothing to show but the error.
        if let (Some(Err(error)), None) = (&end, &feed) {
            show(failed(&response.url, error, network));
            return;
        }
        let first = decoding.is_none();
        if first && encoding_so_far(&response, end.is_some()).is_some() {
            let new = decoding.insert(Decoding::new(&mut response, None));
            ahead.set_encoding(new.encoding);
        }
        let Some(decoding) = &mut decoding else { continue };
        started = started.or_else(|| Some(Instant::now()));
        let encoding = decoding.encoding;
        let (mut text, is_all) = decoding.decode(&response.body, end.is_some(), feed.is_none());
        if is_all {
            markup.clear();
            ahead = Lookahead::new(Some(response.url.clone()), decoding.encoding, network.clone());
        }
        if decoding.encoding != encoding {
            ahead.set_encoding(decoding.encoding);
            if let Some(feed) = &feed {
                feed.set_encoding(decoding.encoding);
            }
        }
        response.body.clear();
        // Both the speculative parser and the live one must see only literal
        // text, even when a tag or character reference spans several reads.
        if plain {
            text = escape(&text);
            if first {
                text.insert_str(0, "<pre>\n");
            }
            if end.is_some() {
                text += "</pre>";
            }
        }
        if feed.as_ref().is_some_and(|feed| !feed.is_read()) {
            return;
        }
        ahead.push(&text);
        match &feed {
            Some(feed) => {
                feed.push(&text);
                wake();
            }
            None => markup += &text,
        }
        let is_late = started.is_some_and(|start| start.elapsed() >= PATIENCE);
        if feed.is_none() && end.is_none() && (ahead.needs_page() || wishes.has_any() || is_late) {
            let new = Feed::default();
            new.push(&std::mem::take(&mut markup));
            let loaded = Loaded {
                allows_text: false,
                text: None,
                url: Some(response.url.clone()),
                content: Content::Arriving(new.reader(loading.take().expect("first show"))),
                content_type: content_type.to_owned(),
                encoding: decoding.encoding,
                referrer: String::new(),
                last_modified: None,
                wishes: wishes.clone(),
                language: None,
                network: network.clone(),
                before: Vec::new(),
                failure: None,
                realm: None,
                navigated: None,
            };
            if !show(describe(loaded, &response, navigated.clone())) {
                return;
            }
            feed = Some(new);
        }
    }
    match feed {
        // What is missing at the end does not make the rest worthless.
        Some(feed) => {
            feed.close();
            wake();
        }
        None => {
            let encoding = decoding.map_or(Encoding::Utf8, |decoding| decoding.encoding);
            let url = Some(response.url.clone());
            let failure = says_nothing(&response, if plain { size == 0 } else { markup.is_empty() });
            let loaded = finish(ahead, markup, url, content_type.to_owned(), encoding, network, wishes);
            show(describe(Loaded { failure, ..loaded }, &response, navigated));
        }
    }
}

fn failed(url: &Url, error: &Error, network: Network) -> Loaded {
    let host = url.host_str().unwrap_or(url.as_str());
    let page = format!(
        "<title>Can’t open this page</title><style>{ERROR_STYLE}</style>\
         <h1>Can’t open this page</h1><p>{}</p><p class=detail>{}</p>",
        escape(host),
        escape(&error.to_string()),
    );
    let failure = Some(Failure::new(url.clone(), error));
    Loaded { failure, ..parse(page, Some(url.clone()), Encoding::Utf8, network) }
}

const ERROR_STYLE: &str = "body{font-family:system-ui;max-width:32em;margin:15vh auto;padding:0 24px;\
    color:#333}h1{font-size:22px}.detail{color:#888;font-size:14px}";

pub fn parse(html: String, url: Option<Url>, encoding: Encoding, network: Network) -> Loaded {
    parse_as(html, url, "text/html".to_owned(), encoding, network, Wishes::default())
}

fn parse_as(
    markup: String,
    url: Option<Url>,
    content_type: String,
    encoding: Encoding,
    network: Network,
    wishes: Wishes,
) -> Loaded {
    let network = network.at(url.as_ref().map(Place::top).unwrap_or_default());
    network.set_document(url.clone());
    let ahead = if content_type == "text/html" {
        let mut ahead = Lookahead::new(url.clone(), encoding, network.clone());
        ahead.push(&markup);
        ahead
    } else {
        Lookahead::of_xml(spook_html::parse_xml(&markup), url.clone(), encoding, network.clone())
    };
    finish(ahead, markup, url, content_type, encoding, network, wishes)
}

/// What to show of a document that is all there.
fn finish(
    ahead: Lookahead,
    markup: String,
    url: Option<Url>,
    content_type: String,
    encoding: Encoding,
    network: Network,
    wishes: Wishes,
) -> Loaded {
    let (document, base, policies, needs_page) = ahead.finish();
    let content = if needs_page || wishes.has_any() {
        Content::Scripted(markup)
    } else {
        network.policies.replace(&policies);
        let sheets = sheets::gather(&document, base.as_ref(), encoding, &network);
        Content::Static(document.into(), sheets)
    };
    let (referrer, last_modified) = (String::new(), None);
    let (before, failure) = (Vec::new(), None);
    Loaded {
        url,
        content,
        content_type,
        encoding,
        referrer,
        last_modified,
        wishes,
        language: None,
        network,
        before,
        failure,
        realm: None,
        navigated: None,
        allows_text: false,
        text: None,
    }
}

/// What addresses in a document are relative to.
pub fn base(document: &Document, root: NodeId, url: Option<&Url>, encoding: Encoding) -> Option<Url> {
    document.base(root).and_then(|href| resolve_in(encoding, url, href)).or_else(|| url.cloned())
}

/// What the addresses of an image are relative to, if that is not the same as for
/// the rest of the document.
pub fn picture_base(element: &Element) -> Option<Url> {
    Url::parse(element.picture_base()?).ok()
}

/// An address in an attribute, whose query is in the document's encoding.
pub fn resolve_in(encoding: Encoding, base: Option<&Url>, href: &str) -> Option<Url> {
    spook_bindings::resolve_in(encoding, base, href.trim())
}

/// An address in a style sheet, which is in UTF-8 whatever the document is in.
pub fn resolve(base: Option<&Url>, href: &str) -> Option<Url> {
    let href = href.trim();
    match base {
        Some(base) => base.join(href).ok(),
        None => Url::parse(href).ok(),
    }
}
