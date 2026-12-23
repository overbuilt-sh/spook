//! <https://fetch.spec.whatwg.org/#body-mixin>

use super::blob::{self, Blob};
use super::headers;
use super::request::RequestState;
use super::response::ResponseState;
use crate::html::encoding::new_bytes;
use crate::html::form_data::{Entry, FormData, to_multipart};
use crate::html::structured_clone::new_buffer;
use crate::url_api::Params;
use crate::webidl::Cx;
use crate::webidl::Member::{self, Async, Get};
use spook_js::{JsResult, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Default)]
pub struct Body {
    bytes: RefCell<Option<Rc<[u8]>>>,
    used: Cell<bool>,
}

impl Body {
    pub fn new(bytes: Option<Vec<u8>>) -> Rc<Self> {
        Rc::new(Self { bytes: RefCell::new(bytes.map(Rc::from)), used: Cell::new(false) })
    }

    pub fn bytes(&self) -> Option<Vec<u8>> {
        self.bytes.borrow().as_ref().map(|b| b.to_vec())
    }

    pub fn is_used(&self) -> bool {
        self.used.get()
    }

    pub fn copy(&self) -> Rc<Self> {
        Rc::new(Self { bytes: RefCell::new(self.bytes.borrow().clone()), used: Cell::new(false) })
    }

    /// Gives the bytes to something else, after which nothing can read them here.
    pub fn take(&self) -> Option<Vec<u8>> {
        let bytes = self.bytes();
        self.used.set(bytes.is_some());
        bytes
    }
}

/// The bytes of a `BodyInit`, and what type they have by themselves:
/// <https://fetch.spec.whatwg.org/#concept-bodyinit-extract>
pub fn extract(cx: &mut Cx, value: Value) -> JsResult<(Vec<u8>, Option<String>)> {
    if let Some(blob) = cx.state_of::<Blob>(value) {
        let kind = Some(blob.kind.clone()).filter(|k| !k.is_empty());
        return Ok((blob.bytes.to_vec(), kind));
    }
    if let Some(bytes) = cx.vm.buffer_source_bytes(value) {
        return Ok((bytes, None));
    }
    if let Some(form) = cx.state_of::<FormData>(value) {
        let entries = form.0.borrow().clone();
        let (bytes, boundary) = to_multipart(cx, &entries, spook_encoding::Encoding::Utf8);
        return Ok((bytes, Some(format!("multipart/form-data; boundary={boundary}"))));
    }
    if let Some(params) = cx.state_of::<Params>(value) {
        let kind = "application/x-www-form-urlencoded;charset=UTF-8";
        return Ok((params.text().into_bytes(), Some(kind.to_owned())));
    }
    Ok((cx.text(value)?.into_bytes(), Some("text/plain;charset=UTF-8".to_owned())))
}

/// The body of this request or response, and its type.
fn this_body(cx: &mut Cx) -> JsResult<(Rc<Body>, String)> {
    let (body, list) = if let Some(request) = cx.state_of::<RequestState>(cx.this) {
        (request.body.clone(), request.headers)
    } else {
        let response = cx.state::<ResponseState>()?;
        (response.body.clone(), response.headers)
    };
    let kind = headers::get(&headers::list(cx, list), "content-type").unwrap_or_default();
    Ok((body, kind))
}

/// The bytes, which can be had only once.
fn consume(cx: &mut Cx) -> JsResult<(Vec<u8>, String)> {
    let (body, kind) = this_body(cx)?;
    if body.is_used() {
        return cx.type_error("The body was read already");
    }
    Ok((body.take().unwrap_or_default(), kind))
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
    // There are no streams yet.
    Get("body", |_| Ok(Value::Null)),
    Get("bodyUsed", |cx| Ok(this_body(cx)?.0.is_used().into())),
    Async("text", 0, |cx| {
        let (bytes, _) = consume(cx)?;
        cx.new_string(&text_of(&bytes))
    }),
    Async("json", 0, |cx| {
        let (bytes, _) = consume(cx)?;
        parse_json(cx, &bytes)
    }),
    Async("arrayBuffer", 0, |cx| {
        let (bytes, _) = consume(cx)?;
        new_buffer(cx, bytes)
    }),
    Async("bytes", 0, |cx| {
        let (bytes, _) = consume(cx)?;
        new_bytes(cx, bytes)
    }),
    Async("blob", 0, |cx| {
        let (bytes, kind) = consume(cx)?;
        blob::object(cx, Blob { bytes: bytes.into(), kind: blob::clean_type(&kind), ..Blob::default() })
    }),
    Async("formData", 0, |cx| {
        let (bytes, kind) = consume(cx)?;
        let essence = kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let entries = match essence.as_str() {
            "application/x-www-form-urlencoded" => {
                let pairs = url::form_urlencoded::parse(&bytes).into_owned();
                Some(pairs.map(|(name, value)| (name, Entry::Text(value))).collect())
            }
            "multipart/form-data" => match boundary_of(&kind).and_then(|b| parse_multipart(&bytes, &b)) {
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
    }),
];

fn boundary_of(kind: &str) -> Option<String> {
    kind.split(';').skip(1).find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        name.trim().eq_ignore_ascii_case("boundary").then(|| value.trim().trim_matches('"').to_owned())
    })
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
    while !rest.starts_with(b"--") {
        rest = rest.strip_prefix(b"\r\n")?;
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
                    let from = value.find(&format!("; {name}=\""))? + name.len() + 4;
                    let text = &value[from..][..value[from..].find('"')?];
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
    Some(parts)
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
        assert!(parse_multipart(b"--x\r\n", "x").is_none());
        assert_eq!(boundary_of("multipart/form-data; Boundary=\"ab\"").as_deref(), Some("ab"));
    }
}
