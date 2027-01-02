//! <https://fetch.spec.whatwg.org/#body-mixin>

use super::arriving::Arriving;
use super::blob::{self, Blob};
use super::headers;
use super::request::RequestState;
use super::response::ResponseState;
use crate::html::encoding::{TextDecoder, new_bytes};
use crate::html::form_data::{Entry, FormData, to_multipart};
use crate::html::structured_clone::new_buffer;
use crate::streams::collect::{collect, forward};
use crate::streams::readable;
use crate::streams::transform::{self, Transformer};
use crate::url_api::Params;
use crate::webidl::Cx;
use crate::webidl::Member::{self, Async, Get, Method};
use spook_encoding::Encoding;
use spook_js::{Error, JsResult, Tracer, Value};
use spook_net::{Contents, MimeType, Writer};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// Bytes that are there already, or a stream. Neither if there is no body.
#[derive(Default)]
pub struct Body {
    bytes: RefCell<Option<Contents>>,
    /// Undefined until a script asks for it.
    stream: Cell<Value>,
    /// Whether the bytes were read without a stream.
    used: Cell<bool>,
    /// Whether a script made the stream, so that nobody knows what will come.
    pub is_from_script: bool,
    /// Where the bytes come from if they are not there yet.
    arriving: Option<Rc<Arriving>>,
}

impl Body {
    pub fn new(bytes: Option<Vec<u8>>) -> Rc<Self> {
        Self::of(bytes.map(Contents::from))
    }

    pub fn of_bytes(bytes: Option<Arc<[u8]>>) -> Rc<Self> {
        Self::of(bytes.map(Contents::from))
    }

    pub fn of(contents: Option<Contents>) -> Rc<Self> {
        Rc::new(Self { bytes: RefCell::new(contents), ..Self::default() })
    }

    pub fn arriving(body: Rc<Arriving>) -> Rc<Self> {
        Rc::new(Self { arriving: Some(body), ..Self::default() })
    }

    fn of_stream(stream: Value, is_from_script: bool) -> Rc<Self> {
        Rc::new(Self { stream: Cell::new(stream), is_from_script, ..Self::default() })
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.stream.get());
        self.arriving.iter().for_each(|arriving| arriving.trace(tracer));
        let contents = self.bytes.borrow();
        tracer.add_bytes(contents.as_ref().and_then(Contents::memory).map_or(0, |bytes| bytes.len()));
    }

    pub fn is_none(&self) -> bool {
        self.stream.get().is_undefined() && self.bytes.borrow().is_none() && self.arriving.is_none()
    }

    fn is_used(&self, cx: &Cx) -> bool {
        self.used.get() || readable::is_disturbed(cx, self.stream.get())
    }

    /// The stream, or undefined if there is none yet.
    pub fn known_stream(&self) -> Value {
        self.stream.get()
    }

    /// <https://fetch.spec.whatwg.org/#body-unusable>
    pub fn check_usable(&self, cx: &mut Cx) -> JsResult<()> {
        if self.is_used(cx) || readable::is_locked(cx, self.stream.get()) {
            return cx.type_error("The body was read already, or something else reads it");
        }
        Ok(())
    }

    /// The bytes, which are taken away, unless there is a stream.
    fn take(&self) -> Option<Contents> {
        let bytes = self.bytes.borrow_mut().as_mut().map(std::mem::take);
        self.used.set(bytes.is_some());
        bytes
    }

    fn stream(&self, cx: &mut Cx) -> JsResult {
        let bytes = self.bytes.take();
        if let Some(bytes) = bytes {
            let stream = blob::stream_of(cx, bytes)?;
            self.stream.set(stream);
            if self.used.get() {
                readable::use_up(cx, stream)?;
            }
        }
        if let Some(arriving) = self.arriving.as_ref().filter(|_| self.stream.get().is_undefined()) {
            // If it was read before, whoever did that gets all of it.
            let stream = if self.used.get() {
                let stream = readable::from_bytes(cx, Arc::default())?;
                readable::use_up(cx, stream)?;
                stream
            } else {
                arriving.stream(cx)?
            };
            self.stream.set(stream);
        }
        Ok(self.stream.get())
    }

    /// <https://fetch.spec.whatwg.org/#concept-body-clone>
    pub fn copy(&self, cx: &mut Cx) -> JsResult<Rc<Self>> {
        let whole = self.arriving.as_ref().and_then(|arriving| arriving.whole());
        if let Some(whole) = whole.filter(|_| self.stream.get().is_undefined()) {
            return Ok(Self::new(Some(whole)));
        }
        if self.arriving.is_some() {
            self.stream(cx)?;
        }
        if self.stream.get().is_undefined() {
            let bytes = self.bytes.borrow().clone();
            return Ok(Rc::new(Self { bytes: RefCell::new(bytes), ..Self::default() }));
        }
        let [first, second] = readable::tee(cx, self.stream.get(), true)?;
        self.stream.set(first);
        Ok(Self::of_stream(second, self.is_from_script))
    }

    /// A body with what is in this one, which cannot be used any more.
    /// <https://streams.spec.whatwg.org/#readablestream-create-a-proxy>
    pub fn proxy(&self, cx: &mut Cx) -> JsResult<Rc<Self>> {
        if self.arriving.is_some() {
            self.stream(cx)?;
        }
        let stream = self.stream.get();
        if stream.is_undefined() {
            return Ok(Rc::new(Self { bytes: RefCell::new(self.take()), ..Self::default() }));
        }
        let identity = transform::create(cx, Transformer::IDENTITY)?;
        let stream = readable::pipe_through(cx, stream, identity)?;
        Ok(Self::of_stream(stream, self.is_from_script))
    }

    /// Calls `f` with all of the bytes, now or later, or with an error. The values
    /// are kept until then.
    pub fn read(
        &self,
        cx: &mut Cx,
        values: Vec<Value>,
        f: impl FnOnce(&mut Cx, &[Value], Result<Vec<u8>, Value>) + 'static,
    ) -> JsResult<()> {
        let stream = self.stream.get();
        if let Some(arriving) = self.arriving.as_ref().filter(|_| stream.is_undefined()) {
            self.used.set(true);
            arriving.read(cx, values, f);
            return Ok(());
        }
        if stream.is_undefined() {
            let bytes = self.take().unwrap_or_default();
            blob::read(cx, &bytes, values, f);
            return Ok(());
        }
        collect(cx, stream, values, f)
    }

    /// The same for what is sent, for which files stay on the disk.
    pub fn read_contents(
        &self,
        cx: &mut Cx,
        values: Vec<Value>,
        f: impl FnOnce(&mut Cx, &[Value], Result<Contents, Value>) + 'static,
    ) -> JsResult<()> {
        if self.arriving.is_none() && self.stream.get().is_undefined() {
            let contents = self.take().unwrap_or_default();
            f(cx, &values, Ok(contents));
            return Ok(());
        }
        self.read(cx, values, |cx, values, bytes| f(cx, values, bytes.map(Contents::from)))
    }
}

impl Body {
    /// Nobody needs the rest any more.
    pub fn cancel(&self, cx: &mut Cx, reason: Value) {
        let stream = self.stream.get();
        if !stream.is_undefined() {
            readable::cancel(cx, stream, reason);
        } else if let Some(arriving) = &self.arriving {
            arriving.stop();
        }
    }

    /// Sends everything to `writer`, piece by piece, and calls `done` after that.
    pub fn write(&self, cx: &mut Cx, writer: Writer, done: impl FnOnce(&mut Cx) + 'static) {
        if self.bytes.borrow().as_ref().is_some_and(|contents| contents.memory().is_none()) {
            // The disk is read piece by piece.
            let stream = self.stream(cx);
            cx.check(stream);
        }
        let stream = self.stream.get();
        if let Some(arriving) = self.arriving.as_ref().filter(|_| stream.is_undefined()) {
            self.used.set(true);
            return arriving.write(cx, writer, done);
        }
        if stream.is_undefined() {
            let contents = self.take();
            if let Some(bytes) = contents.as_ref().and_then(Contents::memory).filter(|b| !b.is_empty()) {
                writer.push(bytes.to_vec());
            }
            writer.end();
            return done(cx);
        }
        let writer = Rc::new(RefCell::new(Some(writer)));
        let taker = writer.clone();
        let take = move |_: &mut Cx, _: &[Value], bytes| {
            taker.borrow().as_ref().is_some_and(|writer| writer.push(bytes))
        };
        let result = forward(cx, stream, Vec::new(), take, move |cx, _, result| {
            if let Some(writer) = writer.take() {
                match result {
                    Ok(_) => writer.end(),
                    Err(_) => writer.fail("the body of the response failed"),
                }
            }
            done(cx);
        });
        cx.check(result.map(|()| Value::Undefined));
    }
}

/// A body for a `BodyInit`, and what type it has by itself.
pub fn from_init(cx: &mut Cx, value: Value, keepalive: bool) -> JsResult<(Rc<Body>, Option<String>)> {
    if !readable::is_readable(cx, value) {
        let (bytes, kind) = extract(cx, value)?;
        return Ok((Body::of(Some(bytes)), kind));
    }
    if keepalive {
        return cx.type_error("A stream cannot go on without the page");
    }
    let body = Body::of_stream(value, true);
    body.check_usable(cx)?;
    Ok((body, None))
}

/// The bytes of a `BodyInit` that is no stream, and what type they have:
/// <https://fetch.spec.whatwg.org/#concept-bodyinit-extract>
pub fn extract(cx: &mut Cx, value: Value) -> JsResult<(Contents, Option<String>)> {
    if let Some(blob) = cx.state_of::<Blob>(value) {
        let kind = Some(blob.kind.clone()).filter(|k| !k.is_empty());
        return Ok((blob.bytes.clone(), kind));
    }
    if let Some(bytes) = cx.vm.buffer_source_bytes(value) {
        return Ok((bytes.into(), None));
    }
    if let Some(form) = cx.state_of::<FormData>(value) {
        let entries = form.0.borrow().clone();
        let (bytes, boundary) = to_multipart(cx, &entries, Encoding::Utf8);
        return Ok((bytes, Some(format!("multipart/form-data; boundary={boundary}"))));
    }
    if let Some(params) = cx.state_of::<Params>(value) {
        let kind = "application/x-www-form-urlencoded;charset=UTF-8";
        return Ok((params.text().into_bytes().into(), Some(kind.to_owned())));
    }
    Ok((cx.text(value)?.into_bytes().into(), Some("text/plain;charset=UTF-8".to_owned())))
}

/// The body of this request or response, and its type.
fn this_body(cx: &mut Cx) -> JsResult<(Rc<Body>, String)> {
    let (body, list) = if let Some(request) = cx.state_of::<RequestState>(cx.this) {
        (request.body.clone(), request.headers)
    } else {
        let response = cx.state::<ResponseState>()?;
        (response.body.clone(), response.headers)
    };
    let kind = MimeType::of(&headers::list(cx, list)).map(|kind| kind.to_string()).unwrap_or_default();
    Ok((body, kind))
}

/// <https://fetch.spec.whatwg.org/#concept-body-consume-body>
fn consume(cx: &mut Cx, convert: fn(&mut Cx, Vec<u8>, &str) -> JsResult) -> JsResult {
    let (body, kind) = this_body(cx)?;
    // Why it failed says more than that it was read.
    if let Some(reason) = body.arriving.as_ref().and_then(|arriving| arriving.failure()) {
        return Err(Error::Exception(reason));
    }
    body.check_usable(cx)?;
    let promise = cx.vm.new_host_promise();
    body.read(cx, vec![promise.into()], move |cx, values, result| {
        let result = result.map_err(Error::Exception).and_then(|bytes| convert(cx, bytes, &kind));
        settle(cx, values[0], result);
    })?;
    Ok(promise.into())
}

/// Leaves the promise pending if the script was stopped.
pub fn settle(cx: &mut Cx, promise: Value, result: JsResult) {
    let result = match result {
        Ok(value) => Ok(value),
        Err(Error::Exception(reason)) => Err(reason),
        Err(Error::Terminated) => return,
    };
    if let Value::Object(promise) = promise {
        cx.vm.settle_promise(promise, result);
    }
}

pub fn text_of(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn parse_json(cx: &mut Cx, bytes: &[u8]) -> JsResult {
    let text = cx.vm.new_string(&text_of(bytes));
    let parse = cx.vm.builtin("JSON.parse")?;
    cx.vm.call(parse, Value::Undefined, &[text])
}

pub const BODY: &[Member] = &[
    Get("body", |cx| {
        let body = this_body(cx)?.0;
        if body.is_none() { Ok(Value::Null) } else { body.stream(cx) }
    }),
    Get("bodyUsed", |cx| Ok(this_body(cx)?.0.is_used(cx).into())),
    Async("text", 0, |cx| consume(cx, |cx, bytes, _| cx.new_string(&text_of(&bytes)))),
    Async("json", 0, |cx| consume(cx, |cx, bytes, _| parse_json(cx, &bytes))),
    Async("arrayBuffer", 0, |cx| consume(cx, |cx, bytes, _| new_buffer(cx, bytes))),
    Async("bytes", 0, |cx| consume(cx, |cx, bytes, _| new_bytes(cx, bytes))),
    Async("blob", 0, |cx| {
        consume(cx, |cx, bytes, kind| {
            blob::object(cx, Blob { bytes: bytes.into(), kind: kind.to_owned(), ..Blob::default() })
        })
    }),
    Async("formData", 0, |cx| consume(cx, form_data)),
    Method("textStream", 0, |cx| {
        let body = this_body(cx)?.0;
        body.check_usable(cx)?;
        if body.is_none() {
            return readable::from_bytes(cx, Arc::default());
        }
        let stream = body.stream(cx)?;
        decoded(cx, stream)
    }),
];

/// The text of a stream of bytes, as a stream.
pub fn decoded(cx: &mut Cx, stream: Value) -> JsResult {
    let decoder = Rc::new(TextDecoder::new(Encoding::Utf8, false, false));
    let decoder = transform::create(cx, Transformer::Decode(decoder))?;
    readable::pipe_through(cx, stream, decoder)
}

fn form_data(cx: &mut Cx, bytes: Vec<u8>, kind: &str) -> JsResult {
    let kind = MimeType::parse(kind);
    let entries = match kind.as_ref().map_or("", |kind| &kind.essence) {
        "application/x-www-form-urlencoded" => {
            let pairs = url::form_urlencoded::parse(&bytes).into_owned();
            Some(pairs.map(|(name, value)| (name, Entry::Text(value))).collect())
        }
        "multipart/form-data" => match kind
            .as_ref()
            .and_then(|kind| kind.parameter("boundary"))
            .and_then(|boundary| parse_multipart(&bytes, boundary))
        {
            Some(parts) => {
                let mut entries = Vec::new();
                for part in parts {
                    let entry = match part.file {
                        Some(name) => {
                            let blob = Blob {
                                bytes: part.bytes.into(),
                                kind: part.kind,
                                name: Some(name),
                                ..Blob::default()
                            };
                            Entry::File(blob::object(cx, blob)?)
                        }
                        None => Entry::Text(String::from_utf8_lossy(&part.bytes).into_owned()),
                    };
                    entries.push((part.name, entry));
                }
                Some(entries)
            }
            None => None,
        },
        _ => None,
    };
    match entries {
        Some(entries) => cx.create("FormData", FormData(RefCell::new(entries))),
        None => cx.type_error("The body is not form data"),
    }
}

struct Part {
    name: String,
    file: Option<String>,
    kind: String,
    bytes: Vec<u8>,
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|window| window == what)
}

/// <https://www.rfc-editor.org/rfc/rfc7578>
fn parse_multipart(bytes: &[u8], boundary: &str) -> Option<Vec<Part>> {
    if boundary.is_empty() {
        return None;
    }
    let (start, separator) = (format!("--{boundary}"), format!("\r\n--{boundary}"));
    let mut rest = &bytes[find(bytes, start.as_bytes())? + start.len()..];
    let mut parts = Vec::new();
    // Spaces may follow a boundary.
    let trimmed = |bytes: &'_ [u8]| bytes.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
    loop {
        if let Some(end) = rest.strip_prefix(b"--") {
            let end = &end[trimmed(end)..];
            return (end.is_empty() || end.starts_with(b"\r\n")).then_some(parts);
        }
        rest = rest[trimmed(rest)..].strip_prefix(b"\r\n")?;
        let end = find(rest, b"\r\n\r\n")?;
        let (head, body) = (String::from_utf8_lossy(&rest[..end]).into_owned(), &rest[end + 4..]);
        let end = find(body, separator.as_bytes())?;
        let mut part = Part {
            name: String::new(),
            file: None,
            kind: "text/plain".to_owned(),
            bytes: body[..end].to_vec(),
        };
        let mut has_name = false;
        for line in head.split("\r\n") {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-type") {
                part.kind = value.trim().to_owned();
            } else if name.eq_ignore_ascii_case("content-disposition") {
                let parameter = |name: &str| {
                    let start = format!("{name}=");
                    let is_start = |at: &usize| value[..*at].trim_end().ends_with(';');
                    let from = value.match_indices(&start).map(|(at, _)| at).find(is_start)? + start.len();
                    let text = match value[from..].strip_prefix('"') {
                        Some(text) => &text[..text.find('"')?],
                        None => value[from..].split(';').next()?.trim(),
                    };
                    Some(text.replace("%0A", "\n").replace("%0D", "\r").replace("%22", "\""))
                };
                part.name = parameter("name")?;
                part.file = parameter("filename");
                has_name = true;
            }
        }
        if !has_name {
            return None;
        }
        parts.push(part);
        rest = &body[end + separator.len()..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_bodies_are_taken_apart() {
        let body = b"--x\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n--x\r\n\
            Content-Disposition: form-data; name=\"b\"; filename=\"c.txt\"\r\nContent-Type: text/css\r\n\r\n\
            2\r\n\r\n--x--\r\n";
        let parts = parse_multipart(body, "x").unwrap();
        assert_eq!((parts[0].name.as_str(), parts[0].bytes.as_slice()), ("a", &b"1"[..]));
        assert_eq!((parts[1].file.as_deref(), parts[1].bytes.as_slice()), (Some("c.txt"), &b"2\r\n"[..]));
        assert_eq!(parts[1].kind, "text/css");
        let body = b"--x \t\r\nContent-Disposition: form-data;name=a\r\n\r\n1\r\n--x--";
        assert_eq!(parse_multipart(body, "x").unwrap()[0].name, "a");
        assert!(parse_multipart(b"--x--x--\r\n", "x").is_none());
        assert!(parse_multipart(b"--x\r\n", "x").is_none());
    }
}
