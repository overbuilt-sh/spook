//! <https://w3c.github.io/FileAPI/#reading-data-section>

use super::blob::{self, Blob};
use super::xhr::progress;
use crate::html::encoding::to_base64;
use crate::html::structured_clone::new_buffer;
use crate::webidl::Member::{Const, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_encoding::Encoding;
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;

const EMPTY: u8 = 0;
const LOADING: u8 = 1;
const DONE: u8 = 2;

#[derive(Default)]
struct Reader {
    state: Cell<u8>,
    result: Cell<Value>,
    error: Cell<Value>,
    /// How many reads there were, as those that were aborted have events queued.
    reads: Cell<u32>,
}

impl State for Reader {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.result.get());
        tracer.value(self.error.get());
    }
}

#[derive(Clone, Copy)]
enum Form {
    Buffer,
    /// A character for each byte.
    Binary,
    Text(Option<Encoding>),
    Address,
}

/// <https://w3c.github.io/FileAPI/#blob-package-data>
fn package(cx: &mut Cx, bytes: &[u8], kind: &str, form: Form) -> JsResult {
    match form {
        Form::Buffer => new_buffer(cx, bytes.to_vec()),
        Form::Binary => Ok(cx.vm.new_js_string(spook_js::JsString::from_latin1(bytes))),
        Form::Text(encoding) => {
            let from_type = || {
                let parameters = kind.split(';').skip(1);
                let label = parameters.filter_map(|p| p.trim().strip_prefix("charset=")).next()?;
                Encoding::from_label(label.trim_matches('"'))
            };
            let encoding = encoding.or_else(from_type).unwrap_or(Encoding::Utf8);
            cx.new_string(&spook_encoding::decode(bytes, encoding))
        }
        Form::Address => {
            let kind = if kind.is_empty() { "application/octet-stream" } else { kind };
            cx.new_string(&format!("data:{kind};base64,{}", to_base64(bytes)))
        }
    }
}

fn blob_of(cx: &mut Cx) -> JsResult<Blob> {
    match cx.state_of::<Blob>(cx.arg(0)) {
        Some(blob) => Ok((*blob).clone()),
        None => cx.type_error("This is not a blob"),
    }
}

fn text_form(cx: &mut Cx) -> JsResult<Form> {
    let label = if cx.has(1) { cx.string(1)? } else { String::new() };
    Ok(Form::Text(Encoding::from_label(&label)))
}

fn read(cx: &mut Cx, form: Form) -> JsResult {
    let (reader, blob, this) = (cx.state::<Reader>()?, blob_of(cx)?, cx.this);
    if reader.state.get() == LOADING {
        return cx.throw("InvalidStateError", "The reader is busy");
    }
    reader.state.set(LOADING);
    reader.result.set(Value::Null);
    reader.error.set(Value::Null);
    let read = reader.reads.get().wrapping_add(1);
    reader.reads.set(read);
    let size = blob.bytes.len();
    let tell = move |cx: &mut Cx, this: Value, kind: &str, loaded: usize| {
        if is_reading(cx, this, read) {
            progress(cx, this, kind, loaded, size);
        }
    };
    cx.queue(vec![this], move |cx, values| tell(cx, values[0], "loadstart", 0));
    let Some(bytes) = blob.bytes.memory().cloned() else {
        let kind = blob.kind;
        blob::read(cx, &blob.bytes, vec![this], move |cx, values, bytes| {
            if bytes.is_ok() && size > 0 {
                tell(cx, values[0], "progress", size);
            }
            finish(cx, values[0], read, bytes.as_deref().map_err(|reason| *reason), &kind, form);
        });
        return Ok(Value::Undefined);
    };
    if size > 0 {
        cx.queue(vec![this], move |cx, values| tell(cx, values[0], "progress", size));
    }
    cx.queue(vec![this], move |cx, values| finish(cx, values[0], read, Ok(&bytes), &blob.kind, form));
    Ok(Value::Undefined)
}

fn finish(cx: &mut Cx, this: Value, read: u32, bytes: Result<&[u8], Value>, kind: &str, form: Form) {
    let Some(reader) = cx.state_of::<Reader>(this).filter(|_| is_reading(cx, this, read)) else { return };
    let (event, size) = match bytes {
        Ok(bytes) => {
            let result = package(cx, bytes, kind, form);
            reader.result.set(cx.check(result).unwrap_or(Value::Null));
            ("load", bytes.len())
        }
        Err(reason) => {
            reader.error.set(reason);
            ("error", 0)
        }
    };
    reader.state.set(DONE);
    progress(cx, this, event, size, size);
    // The event may have started another read.
    if reader.state.get() != LOADING {
        progress(cx, this, "loadend", size, size);
    }
}

fn is_reading(cx: &Cx, reader: Value, read: u32) -> bool {
    let reader = cx.state_of::<Reader>(reader);
    reader.is_some_and(|reader| reader.state.get() == LOADING && reader.reads.get() == read)
}

fn abort(cx: &mut Cx) -> JsResult {
    let (reader, this) = (cx.state::<Reader>()?, cx.this);
    reader.result.set(Value::Null);
    if reader.state.get() == LOADING {
        reader.state.set(DONE);
        progress(cx, this, "abort", 0, 0);
        if reader.state.get() != LOADING {
            progress(cx, this, "loadend", 0, 0);
        }
    }
    Ok(Value::Undefined)
}

pub const FILE_READER: Interface = interface("FileReader")
    .everywhere()
    .extends("EventTarget")
    .constructor(0, |cx| {
        let null = || Cell::new(Value::Null);
        cx.construct(Reader { result: null(), error: null(), ..Reader::default() })
    })
    .members(&[
        Const("EMPTY", EMPTY as f64),
        Const("LOADING", LOADING as f64),
        Const("DONE", DONE as f64),
        Method("readAsArrayBuffer", 1, |cx| read(cx, Form::Buffer)),
        Method("readAsBinaryString", 1, |cx| read(cx, Form::Binary)),
        Method("readAsText", 1, |cx| {
            let form = text_form(cx)?;
            read(cx, form)
        }),
        Method("readAsDataURL", 1, |cx| read(cx, Form::Address)),
        Method("abort", 0, abort),
        Get("readyState", |cx| Ok(u32::from(cx.state::<Reader>()?.state.get()).into())),
        Get("result", |cx| Ok(cx.state::<Reader>()?.result.get())),
        Get("error", |cx| Ok(cx.state::<Reader>()?.error.get())),
        Handler("onloadstart"),
        Handler("onprogress"),
        Handler("onload"),
        Handler("onabort"),
        Handler("onerror"),
        Handler("onloadend"),
    ]);

fn read_now(cx: &mut Cx, form: Form) -> JsResult {
    let blob = blob_of(cx)?;
    let bytes = blob::now(cx, &blob.bytes)?;
    package(cx, &bytes, &blob.kind, form)
}

pub const FILE_READER_SYNC: Interface =
    interface("FileReaderSync").in_lasting_workers().constructor(0, |cx| cx.construct(())).members(&[
        Method("readAsArrayBuffer", 1, |cx| read_now(cx, Form::Buffer)),
        Method("readAsBinaryString", 1, |cx| read_now(cx, Form::Binary)),
        Method("readAsText", 1, |cx| {
            let form = text_form(cx)?;
            read_now(cx, form)
        }),
        Method("readAsDataURL", 1, |cx| read_now(cx, Form::Address)),
    ]);
