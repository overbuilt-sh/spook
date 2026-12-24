//! Files that a worker reads and writes without waiting for promises:
//! <https://fs.spec.whatwg.org/#api-filesystemsyncaccesshandle>

use super::throw;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use spook_storage::{Content, Fault, Open, Unwritten};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

struct Access {
    key: String,
    /// None once it is closed.
    open: RefCell<Option<Open>>,
    at: Cell<u64>,
    mode: &'static str,
}

impl State for Access {}

pub fn create(cx: &mut Cx, key: String, open: Open, mode: &'static str) -> JsResult {
    let access = Access { key, open: RefCell::new(Some(open)), at: Cell::new(0), mode };
    cx.create("FileSystemSyncAccessHandle", access)
}

/// This, and what is in the file if it is still open.
fn this(cx: &mut Cx, writes: bool) -> JsResult<(Rc<Access>, Arc<Content>)> {
    let access = cx.state::<Access>()?;
    let content = access.open.borrow().as_ref().map(|open| open.content.clone());
    let Some(content) = content else { return cx.throw("InvalidStateError", "The file is closed") };
    if writes && access.mode == "read-only" {
        return cx.throw("NoModificationAllowedError", "The file is only open for reading");
    }
    Ok((access, content))
}

/// Where to read or write.
fn position(cx: &mut Cx, access: &Access) -> JsResult<u64> {
    let options = cx.dict(1)?;
    let at = cx.member(options, "at")?;
    Ok(at.map(|at| cx.whole(at)).transpose()?.map_or(access.at.get(), |at| at as u64))
}

fn failed<T>(cx: &mut Cx) -> JsResult<T> {
    cx.throw("InvalidStateError", "The system could not do this with the file")
}

fn check(cx: &mut Cx, result: Result<(), Unwritten>) -> JsResult<()> {
    match result {
        Ok(()) => Ok(()),
        Err(Unwritten::Quota) => throw(cx, Fault::Quota),
        Err(Unwritten::Failed(_)) => failed(cx),
    }
}

fn read(cx: &mut Cx) -> JsResult {
    let (access, content) = this(cx, false)?;
    let at = position(cx, &access)?;
    let Some((memory, start, length)) = cx.vm.buffer_source_range(cx.arg(0)) else {
        return cx.type_error("The argument is not a buffer");
    };
    let count = match memory.borrow_mut().get_mut(start..start + length) {
        Some(buffer) => content.read(buffer, at),
        None => Ok(0),
    };
    let Ok(count) = count else { return failed(cx) };
    // Beyond the end there is nothing to go on from.
    access.at.set(at.min(content.size()) + count as u64);
    Ok((count as f64).into())
}

fn write(cx: &mut Cx) -> JsResult {
    let (access, content) = this(cx, true)?;
    let at = position(cx, &access)?;
    let Some((memory, start, length)) = cx.vm.buffer_source_range(cx.arg(0)) else {
        return cx.type_error("The argument is not a buffer");
    };
    let most = cx.view().stores().most_for_files(&access.key);
    let result = match memory.borrow().get(start..start + length) {
        Some(bytes) => content.write(bytes, at, most),
        None => Ok(()),
    };
    check(cx, result)?;
    access.at.set(at + length as u64);
    Ok((length as f64).into())
}

pub const ACCESS_HANDLE: Interface =
    interface("FileSystemSyncAccessHandle").in_dedicated_workers().secure().members(&[
        Get("mode", |cx| {
            let mode = cx.state::<Access>()?.mode;
            cx.new_string(mode)
        }),
        Method("read", 1, read),
        Method("write", 1, write),
        Method("truncate", 1, |cx| {
            let size = cx.whole(cx.arg(0))? as u64;
            let (access, content) = this(cx, true)?;
            let most = cx.view().stores().most_for_files(&access.key);
            check(cx, content.truncate(size, most))?;
            access.at.set(access.at.get().min(size));
            Ok(Value::Undefined)
        }),
        Method("getSize", 0, |cx| {
            let size = this(cx, false)?.1.size();
            Ok((size as f64).into())
        }),
        Method("flush", 0, |cx| {
            let access = this(cx, true)?.0;
            let result = access.open.borrow().as_ref().map(Open::save);
            if let Some(Err(_)) = result { failed(cx) } else { Ok(Value::Undefined) }
        }),
        Method("close", 0, |cx| {
            let access = cx.state::<Access>()?;
            if let Some(open) = access.open.take() {
                open.close();
            }
            Ok(Value::Undefined)
        }),
    ]);
