//! <https://w3c.github.io/FileAPI/>

use super::arriving::Arriving;
use super::body::{decoded, settle, text_of};
use super::headers;
use crate::embedder::{Destination, Policies, Request, Response, ResponseKind};
use crate::html::encoding::new_bytes;
use crate::html::structured_clone::new_buffer;
use crate::jobs;
use crate::post::Post;
use crate::streams::readable;
use crate::webidl::Member::{Async, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, JsResult, ObjectId, Value};
use spook_net::{Contents, ContentsBuilder, ContentsReader, KeptBlob, MimeType};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// The data of a `Blob`, or of a `File` if it has a name.
#[derive(Clone, Debug, Default)]
pub struct Blob {
    /// Files that the user chose stay on the disk.
    pub bytes: Contents,
    pub kind: String,
    pub name: Option<String>,
    /// In milliseconds since 1970.
    pub modified: f64,
}

impl State for Blob {}

pub fn object(cx: &mut Cx, blob: Blob) -> JsResult {
    cx.create(if blob.name.is_some() { "File" } else { "Blob" }, blob)
}

fn unreadable(cx: &mut Cx) -> Value {
    cx.new_exception("NotReadableError", "The file was changed or is gone, or it is too large")
}

/// All of it at once, for what cannot wait for the disk.
pub fn now(cx: &mut Cx, contents: &Contents) -> JsResult<Arc<[u8]>> {
    if let Some(bytes) = contents.memory() {
        return Ok(bytes.clone());
    }
    contents.read().map(Arc::from).map_err(|_| Error::Exception(unreadable(cx)))
}

/// Calls `f` with all of it, and with values that are kept until then: now if it
/// is in memory, or in a task once another thread has read it.
pub fn read(
    cx: &mut Cx,
    contents: &Contents,
    values: Vec<Value>,
    f: impl FnOnce(&mut Cx, &[Value], Result<Vec<u8>, Value>) + 'static,
) {
    if let Some(bytes) = contents.memory() {
        return f(cx, &values, Ok(bytes.to_vec()));
    }
    let contents = contents.clone();
    let work = move || contents.read().ok();
    jobs::start(cx, values, work, move |cx, values, bytes| {
        let bytes = bytes.flatten().ok_or_else(|| unreadable(cx));
        f(cx, values, bytes);
    });
}

/// What `make` makes of the bytes of this blob, or a promise for that.
fn read_as(cx: &mut Cx, make: fn(&mut Cx, &[u8]) -> JsResult) -> JsResult {
    let contents = cx.state::<Blob>()?.bytes.clone();
    if let Some(bytes) = contents.memory() {
        return make(cx, bytes);
    }
    let promise = cx.vm.new_host_promise();
    read(cx, &contents, vec![promise.into()], move |cx, values, bytes| {
        let result = bytes.map_err(Error::Exception).and_then(|bytes| make(cx, &bytes));
        settle(cx, values[0], result);
    });
    Ok(promise.into())
}

/// A type in lower case, or nothing if it has other characters than it should.
pub fn clean_type(kind: &str) -> String {
    if kind.bytes().all(|b| (0x20..=0x7E).contains(&b)) { kind.to_ascii_lowercase() } else { String::new() }
}

/// Something that a blob is made of.
enum Part {
    Blob(Contents),
    Bytes(Vec<u8>),
    Text(String),
}

/// The first argument of `new Blob(parts, options)`. Each part is read before
/// the list is asked for the next one.
fn parts(cx: &mut Cx) -> JsResult<Vec<Part>> {
    if !cx.has(0) {
        return Ok(Vec::new());
    }
    let (list, world) = (cx.arg(0), cx.world.clone());
    if !list.is_object() {
        return cx.type_error("The parts are not a list");
    }
    cx.vm.convert_sequence(list, |vm, part| {
        let mut cx = Cx::new(vm, &world);
        if let Some(blob) = cx.state_of::<Blob>(part) {
            return Ok(Part::Blob(blob.bytes.clone()));
        }
        Ok(match cx.vm.buffer_source_bytes(part) {
            Some(bytes) => Part::Bytes(bytes),
            None => Part::Text(cx.text(part)?),
        })
    })
}

/// Puts the parts together in the way that the options say.
fn joined(cx: &mut Cx, parts: Vec<Part>, options: Option<ObjectId>) -> JsResult<Blob> {
    let native = match cx.member_string(options, "endings")?.as_deref() {
        None | Some("transparent") => false,
        Some("native") => true,
        Some(_) => return cx.type_error("The endings are neither 'transparent' nor 'native'"),
    };
    let kind = cx.member_string(options, "type")?.unwrap_or_default();
    let mut all = ContentsBuilder::default();
    for part in parts {
        let bytes = all.bytes();
        match part {
            Part::Blob(part) => all.add(&part),
            Part::Bytes(part) => bytes.extend(part),
            Part::Text(text) if native => {
                bytes.extend(text.replace("\r\n", "\n").replace('\r', "\n").into_bytes());
            }
            Part::Text(text) => bytes.extend(text.into_bytes()),
        }
    }
    Ok(Blob { bytes: all.finish(), kind: clean_type(&kind), ..Blob::default() })
}

pub const BLOB: Interface = interface("Blob")
    .everywhere()
    .constructor(0, |cx| {
        let parts = parts(cx)?;
        let options = cx.dict(1)?;
        let blob = joined(cx, parts, options)?;
        cx.construct(blob)
    })
    .members(&[
        Get("size", |cx| Ok(cx.state::<Blob>()?.bytes.len().into())),
        Get("type", |cx| {
            let blob = cx.state::<Blob>()?;
            cx.new_string(&blob.kind)
        }),
        Method("slice", 0, |cx| {
            let blob = cx.state::<Blob>()?;
            let length = blob.bytes.len() as f64;
            let mut ends = [0.0, length];
            for (index, end) in ends.iter_mut().enumerate() {
                if cx.has(index) {
                    let given = cx.vm.to_number(cx.arg(index))?;
                    // Half of a byte goes to the even one next to it.
                    let given = if given.is_nan() { 0.0 } else { given.round_ties_even() };
                    *end = if given < 0.0 { (length + given).max(0.0) } else { given.min(length) };
                }
            }
            let (start, end) = (ends[0] as usize, ends[1].max(ends[0]) as usize);
            let kind = clean_type(&cx.string_or(2, "")?);
            object(cx, Blob { bytes: blob.bytes.slice(start..end), kind, ..Blob::default() })
        }),
        Method("stream", 0, |cx| {
            let contents = cx.state::<Blob>()?.bytes.clone();
            stream_of(cx, contents)
        }),
        Method("textStream", 0, |cx| {
            let contents = cx.state::<Blob>()?.bytes.clone();
            let stream = stream_of(cx, contents)?;
            decoded(cx, stream)
        }),
        Async("text", 0, |cx| read_as(cx, |cx, bytes| cx.new_string(&text_of(bytes)))),
        Async("arrayBuffer", 0, |cx| read_as(cx, |cx, bytes| new_buffer(cx, bytes.to_vec()))),
        Async("bytes", 0, |cx| read_as(cx, |cx, bytes| new_bytes(cx, bytes.to_vec()))),
    ]);

/// How much a stream of a file reads at once.
const PIECE: usize = 1 << 18;

/// A byte stream, for which only as much is read from the disk as somebody wants.
pub fn stream_of(cx: &mut Cx, contents: Contents) -> JsResult {
    if let Some(bytes) = contents.memory() {
        return readable::from_bytes(cx, bytes.clone());
    }
    let reader = Rc::new(Cell::new(Some(contents.reader())));
    Arriving::on_demand(move |cx, body| read_on(cx, body, reader.clone())).stream(cx)
}

/// Lets a body hear the next piece of a file, unless that is on its way.
fn read_on(cx: &mut Cx, body: Rc<Arriving>, reader: Rc<Cell<Option<ContentsReader>>>) {
    let Some(mut own) = reader.take() else { return };
    let work = move || {
        let piece = own.next_piece(PIECE);
        (own, piece)
    };
    // This also keeps what the stream is made of.
    let stream = body.known_stream();
    jobs::start(cx, vec![stream], work, move |cx, _, result| match result {
        Some((own, Ok(Some(bytes)))) => {
            reader.set(Some(own));
            body.hear(cx, &bytes);
        }
        Some((_, Ok(None))) => body.finish(cx, Ok(())),
        Some((_, Err(_))) | None => {
            let reason = unreadable(cx);
            body.finish(cx, Err(reason));
        }
    });
}

pub(crate) fn modified_now() -> f64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0.0, |d| d.as_millis() as f64)
}

pub const FILE: Interface = interface("File")
    .everywhere()
    .extends("Blob")
    .constructor(2, |cx| {
        let (parts, name) = (parts(cx)?, cx.string(1)?);
        let options = cx.dict(2)?;
        // What it has of every blob comes first.
        let blob = joined(cx, parts, options)?;
        let modified = match cx.member(options, "lastModified")? {
            Some(time) => cx.vm.to_number(time)?.trunc(),
            None => modified_now(),
        };
        cx.construct(Blob { name: Some(name), modified, ..blob })
    })
    .members(&[
        Get("name", |cx| {
            let blob = cx.state::<Blob>()?;
            cx.new_string(blob.name.as_deref().unwrap_or(""))
        }),
        Get("lastModified", |cx| Ok(cx.state::<Blob>()?.modified.into())),
        Get("webkitRelativePath", |cx| cx.new_string("")),
    ]);

/// Blobs that have an address: <https://w3c.github.io/FileAPI/#blob-url-store>
#[derive(Default)]
pub struct Blobs(Mutex<HashMap<String, Entry>>);

/// An origin and its storage key, as far as it has one.
pub type Owner = (url::Origin, Option<String>);

struct Entry {
    owner: Owner,
    /// The thread that made it. The address is good for as long as that is there.
    post: Weak<Post>,
    /// What a document that is made of it is held to.
    policies: Arc<Policies>,
    blob: Blob,
}

/// The URL has already been checked and can now be revoked. Keep the shared
/// bytes until delivery: many tracks can queue the very same file in one turn.
pub struct BlobResponse {
    response: Response,
    shared: Option<Contents>,
}

impl BlobResponse {
    /// Whether [`Self::read`] waits for the disk.
    pub fn is_on_disk(&self) -> bool {
        self.shared.as_ref().is_some_and(|contents| contents.memory().is_none())
    }

    pub fn read(mut self) -> Result<Response, String> {
        if let Some(contents) = self.shared {
            self.response.body = contents.read().map_err(|error| error.to_string())?;
        }
        Ok(self.response)
    }
}

impl Blobs {
    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pages of other origins share this, so the address must be hard to guess.
    pub fn add(&self, post: &Arc<Post>, owner: Owner, policies: Policies, blob: Blob) -> Option<String> {
        let id = crate::crypto::random_uuid()?;
        let address = format!("blob:{}/{id}", owner.0.ascii_serialization());
        let entry = Entry { owner, post: Arc::downgrade(post), policies: Arc::new(policies), blob };
        self.known().insert(address.clone(), entry);
        Some(address)
    }

    /// Forgets what a thread made.
    pub fn close(&self, post: &Arc<Post>) {
        self.known().retain(|_, entry| !std::ptr::eq(entry.post.as_ptr(), Arc::as_ptr(post)));
    }

    /// Whose scripts made an address.
    pub fn owner(&self, address: &url::Url) -> Option<Owner> {
        let mut address = address.clone();
        address.set_fragment(None);
        self.known().get(address.as_str()).map(|entry| entry.owner.clone())
    }

    pub fn policies(&self, address: &url::Url) -> Option<Arc<Policies>> {
        let mut address = address.clone();
        address.set_fragment(None);
        self.known().get(address.as_str()).map(|entry| entry.policies.clone())
    }

    /// What is at an address now, for a request that may only be sent once the
    /// address is taken back.
    pub fn keep(&self, address: &url::Url, owner: &Owner) -> Option<KeptBlob> {
        if address.scheme() != "blob" {
            return None;
        }
        let mut address = address.clone();
        address.set_fragment(None);
        let known = self.known();
        let entry = known.get(address.as_str()).filter(|entry| entry.owner == *owner)?;
        Some(KeptBlob { bytes: entry.blob.bytes.clone(), kind: entry.blob.kind.clone() })
    }

    /// Only those who made an address may take it back.
    pub fn remove(&self, address: &str, owner: &Owner) {
        let mut known = self.known();
        if known.get(address).is_some_and(|entry| entry.owner == *owner) {
            known.remove(address);
        }
    }

    pub fn respond(&self, request: &Request) -> Result<BlobResponse, String> {
        let mut address = request.url.clone();
        address.set_fragment(None);
        let known = |address: &str| self.known().get(address).map(|entry| entry.blob.clone());
        let found = match &request.blob {
            Some(KeptBlob { bytes, kind }) => Some((bytes.clone(), kind.clone())),
            None => known(address.as_str()).map(|blob| (blob.bytes, blob.kind)),
        };
        let found = found.filter(|_| request.method == "GET");
        let (bytes, kind) = found.ok_or_else(|| "there is no such blob".to_owned())?;
        let (size, wanted) = (bytes.len(), headers::get(&request.headers, "range"));
        if request.destination == Destination::Track && size > spook_html::webvtt::MAX_FILE_BYTES {
            return Err("the text track is too large".to_owned());
        }
        let range = match &wanted {
            Some(wanted) => part_of(wanted, size).ok_or_else(|| "the range is not valid".to_owned())?,
            None => 0..size,
        };
        let mut headers = vec![("Content-Length".to_owned(), range.len().to_string())];
        let kind = if MimeType::parse(&kind).is_some() { kind } else { String::new() };
        headers.push(("Content-Type".to_owned(), kind));
        let (mut status, mut status_text) = (200, "OK");
        if wanted.is_some() {
            (status, status_text) = (206, "Partial Content");
            let said = format!("bytes {}-{}/{size}", range.start, range.end - 1);
            headers.push(("Content-Range".to_owned(), said));
        }
        // A request for a byte range should not keep the entire blob alive.
        let is_shared = request.destination == Destination::Track && wanted.is_none();
        let (body, shared) = match bytes.memory() {
            Some(bytes) if !is_shared => (bytes[range].to_vec(), None),
            _ => (Vec::new(), Some(bytes.slice(range))),
        };
        let response = Response {
            before: Vec::new(),
            url: request.url.clone(),
            redirected: false,
            status,
            status_text: status_text.to_owned(),
            headers,
            body,
            kind: ResponseKind::Basic,
            referrer: None,
            times: spook_net::Times::default(),
            space: spook_net::policies::Space::default(),
            is_anonymous: false,
            part: Vec::new(),
            rest: None,
        };
        Ok(BlobResponse { response, shared })
    }
}

/// The part of so many bytes that a `Range` header asks for:
/// <https://fetch.spec.whatwg.org/#simple-range-header-value>
fn part_of(wanted: &str, size: usize) -> Option<Range<usize>> {
    let trim = |text: &'_ str| text.trim_matches(['\t', ' ']).to_owned();
    let (unit, range) = wanted.split_once('=')?;
    let (first, last) = range.split_once('-')?;
    let number = |text: &str| {
        let text = trim(text);
        let is_number = text.bytes().all(|byte| byte.is_ascii_digit());
        // What is larger than any size is after the end as well.
        is_number.then(|| (!text.is_empty()).then(|| text.parse().unwrap_or(usize::MAX)))
    };
    let range = match (number(first)?, number(last)?) {
        (Some(first), Some(last)) if first > last => return None,
        (Some(first), last) => first..last.map_or(size, |last| size.min(last.saturating_add(1))),
        (None, Some(last)) => size.saturating_sub(last)..size,
        (None, None) => return None,
    };
    (unit.trim_end_matches(['\t', ' ']) == "bytes" && !range.is_empty()).then_some(range)
}
