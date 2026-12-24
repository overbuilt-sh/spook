//! <https://w3c.github.io/FileAPI/#reading-data-section>

use super::blob::Blob;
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
    /// How many reads there were, as those that were aborted have events queued.
    reads: Cell<u32>,
}

impl State for Reader {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.result.get());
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
fn package(cx: &mut Cx, blob: &Blob, form: Form) -> JsResult {
    match form {
        Form::Buffer => new_buffer(cx, blob.bytes.to_vec()),
        Form::Binary => Ok(cx.vm.new_js_string(spook_js::JsString::from_latin1(&blob.bytes))),
        Form::Text(encoding) => {
            let from_type = || {
                let parameters = blob.kind.split(';').skip(1);
                let label = parameters.filter_map(|p| p.trim().strip_prefix("charset=")).next()?;
                Encoding::from_label(label.trim_matches('"'))
            };
            let encoding = encoding.or_else(from_type).unwrap_or(Encoding::Utf8);
            cx.new_string(&spook_encoding::decode(&blob.bytes, encoding))
        }
        Form::Address => {
            let kind = if blob.kind.is_empty() { "application/octet-stream" } else { &blob.kind };
            cx.new_string(&format!("data:{kind};base64,{}", to_base64(&blob.bytes)))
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
    let read = reader.reads.get().wrapping_add(1);
    reader.reads.set(read);
    let size = blob.bytes.len();
    let events = if size > 0 { &["loadstart", "progress"][..] } else { &["loadstart"] };
    for kind in events {
        cx.queue(vec![this], move |cx, values| {
            if is_reading(cx, values[0], read) {
                progress(cx, values[0], kind, if *kind == "progress" { size } else { 0 }, size);
            }
        });
    }
    cx.queue(vec![this], move |cx, values| {
        let this = values[0];
        let Some(reader) = cx.state_of::<Reader>(this).filter(|_| is_reading(cx, this, read)) else { return };
        let result = package(cx, &blob, form);
        reader.state.set(DONE);
        reader.result.set(cx.check(result).unwrap_or(Value::Null));
        progress(cx, this, "load", size, size);
        // The event may have started another read.
        if reader.state.get() != LOADING {
            progress(cx, this, "loadend", size, size);
        }
    });
    Ok(Value::Undefined)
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
    .constructor(0, |cx| cx.construct(Reader { result: Cell::new(Value::Null), ..Reader::default() }))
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
        // What is in memory can always be read.
        Get("error", |cx| cx.state::<Reader>().map(|_| Value::Null)),
        Handler("onloadstart"),
        Handler("onprogress"),
        Handler("onload"),
        Handler("onabort"),
        Handler("onerror"),
        Handler("onloadend"),
    ]);

fn read_now(cx: &mut Cx, form: Form) -> JsResult {
    let blob = blob_of(cx)?;
    package(cx, &blob, form)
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
