//! <https://fs.spec.whatwg.org/#api-filesystemwritablefilestream>

use super::{throw, work};
use crate::fetch::blob::{self, Blob};
use crate::streams::writable::{self, Sink};
use crate::streams::{promise_of, resolved, writer};
use crate::webidl::Member::{Async, Get};
use crate::webidl::{Cx, Interface, interface};
use spook_databases::Error as Problem;
use spook_js::{JsResult, Value};
use spook_storage::{Fault, Open, Unwritten};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The copy that a stream writes to, and where.
pub struct Writing {
    key: String,
    /// None once it is done.
    open: RefCell<Option<Open>>,
    at: Cell<u64>,
}

pub fn create(cx: &mut Cx, key: String, open: Open, mode: &str) -> JsResult {
    let writing = Writing { key, open: RefCell::new(Some(open)), at: Cell::new(0) };
    let ready = resolved(cx, Value::Undefined);
    let sink = Sink::File(Rc::new(writing));
    let stream = writable::create_as(cx, "FileSystemWritableFileStream", sink, 1.0, Value::Undefined, ready)?;
    let mode = cx.vm.new_string(mode);
    cx.set_cached_in(stream, "mode", mode);
    Ok(stream)
}

enum Command {
    Write(Vec<u8>, Option<u64>),
    Seek(u64),
    Truncate(u64),
}

/// The bytes of what is no dictionary.
fn data(cx: &mut Cx, value: Value) -> JsResult<Option<Vec<u8>>> {
    if let Some(blob) = cx.state_of::<Blob>(value) {
        return Ok(Some(blob::now(cx, &blob.bytes)?.to_vec()));
    }
    if let Some(bytes) = cx.vm.buffer_source_bytes(value) {
        return Ok(Some(bytes));
    }
    if value.is_object() || value.is_nullish() {
        return Ok(None);
    }
    Ok(Some(cx.text(value)?.into_bytes()))
}

/// <https://fs.spec.whatwg.org/#write-a-chunk>
fn command(cx: &mut Cx, chunk: Value) -> JsResult<Command> {
    if let Some(bytes) = data(cx, chunk)? {
        return Ok(Command::Write(bytes, None));
    }
    let given = cx.to_dict(chunk)?;
    let content = cx.member(given, "data")?;
    let content = match content {
        Some(Value::Null) => Some(None),
        Some(content) => Some(match data(cx, content)? {
            Some(bytes) => Some(bytes),
            None => Some(cx.text(content)?.into_bytes()),
        }),
        None => None,
    };
    let mut number = |name: &str| {
        let value = cx.member(given, name)?.filter(|value| *value != Value::Null);
        value.map(|value| cx.whole(value)).transpose()
    };
    let position = number("position")?.map(|position| position as u64);
    let size = number("size")?.map(|size| size as u64);
    match cx.member_string(given, "type")?.as_deref() {
        Some("write") => match content {
            Some(Some(bytes)) => Ok(Command::Write(bytes, position)),
            Some(None) => cx.type_error("There is nothing to write"),
            None => cx.throw("SyntaxError", "The member 'data' is missing"),
        },
        Some("seek") => match position {
            Some(position) => Ok(Command::Seek(position)),
            None => cx.throw("SyntaxError", "The member 'position' is missing"),
        },
        Some("truncate") => match size {
            Some(size) => Ok(Command::Truncate(size)),
            None => cx.throw("SyntaxError", "The member 'size' is missing"),
        },
        _ => cx.type_error("The member 'type' is not one of the known values"),
    }
}

/// Tells what went wrong like everything else that is done with files.
fn outcome(result: Result<(), Unwritten>) -> Result<Result<(), Fault>, Problem> {
    match result {
        Ok(()) => Ok(Ok(())),
        Err(Unwritten::Quota) => Ok(Err(Fault::Quota)),
        Err(Unwritten::Failed(error)) => Err(Problem::Io(error)),
    }
}

impl Writing {
    pub fn write(self: &Rc<Self>, cx: &mut Cx, chunk: Value) -> Value {
        let result = command(cx, chunk).and_then(|command| self.follow(cx, command));
        if result.is_err() {
            // The stream has failed, so others can have the file.
            self.open.take();
        }
        promise_of(cx, result)
    }

    fn follow(self: &Rc<Self>, cx: &mut Cx, command: Command) -> JsResult {
        let Some(content) = self.open.borrow().as_ref().map(|open| open.content.clone()) else {
            return throw(cx, Fault::Missing);
        };
        let most = cx.view().stores().most_for_files(&self.key);
        let (own, at) = (self.clone(), self.at.get());
        let (then, change): (u64, Box<dyn FnOnce() -> Result<(), Unwritten> + Send>) = match command {
            Command::Seek(position) => {
                self.at.set(position);
                return Ok(Value::Undefined);
            }
            Command::Write(bytes, position) => {
                let at = position.unwrap_or(at);
                let end = at.saturating_add(bytes.len() as u64);
                (end, Box::new(move || content.write(&bytes, at, most)))
            }
            Command::Truncate(size) => (at.min(size), Box::new(move || content.truncate(size, most))),
        };
        let failing = self.clone();
        let done = move |cx: &mut Cx, result: Result<(), Fault>| match result {
            Ok(()) => {
                own.at.set(then);
                Ok(Value::Undefined)
            }
            Err(fault) => {
                failing.open.take();
                throw(cx, fault)
            }
        };
        work(cx, &self.key, move |_, _| outcome(change()).map(Ok), done)
    }

    pub fn close(&self, cx: &mut Cx) -> Value {
        let result = match self.open.take() {
            // The file is closed by the time that this is done.
            Some(open) => work(cx, &self.key, move |tree, _| tree.keep(&open), |_, ()| Ok(Value::Undefined)),
            None => throw(cx, Fault::Missing),
        };
        promise_of(cx, result)
    }

    pub fn abort(&self, cx: &mut Cx) -> Value {
        self.open.take();
        resolved(cx, Value::Undefined)
    }
}

/// Writes one chunk to the stream.
fn write(cx: &mut Cx, chunk: Value) -> JsResult {
    let writer = writer::acquire(cx, cx.this)?;
    let result = writer::write(cx, writer, chunk);
    writer::release(cx, writer);
    Ok(result)
}

/// Writes a command with one number.
fn write_command(cx: &mut Cx, kind: &str, member: &str) -> JsResult {
    let number = cx.whole(cx.arg(0))?;
    let command = cx.vm.new_object();
    let kind = cx.vm.new_string(kind);
    cx.put(command, "type", kind);
    cx.put(command, member, (number as f64).into());
    write(cx, command.into())
}

pub const WRITABLE_FILE_STREAM: Interface =
    interface("FileSystemWritableFileStream").extends("WritableStream").everywhere().secure().members(&[
        Get("mode", |cx| cx.cached("mode", |cx| cx.new_string("siloed"))),
        Async("write", 1, |cx| write(cx, cx.arg(0))),
        Async("seek", 1, |cx| write_command(cx, "seek", "position")),
        Async("truncate", 1, |cx| write_command(cx, "truncate", "size")),
    ]);
