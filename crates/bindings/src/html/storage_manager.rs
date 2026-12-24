//! `navigator.storage`: <https://storage.spec.whatwg.org/#storagemanager>

use crate::fetch::body;
use crate::webidl::Member::{self, Async, Get, InWindows, Secure};
use crate::webidl::{Cx, Interface, interface};
use crate::{files, jobs};
use spook_js::{JsResult, Value};
use spook_storage::{QUOTA, Stores};

/// Fails for documents that have nowhere to store anything.
fn key(cx: &mut Cx) -> JsResult<String> {
    match cx.window().storage_key() {
        Some(key) => Ok(key),
        None => cx.type_error("This document has no origin to store anything for"),
    }
}

/// How much there is and may be, without the areas of `localStorage`, which
/// have a small quota of their own.
fn estimate(cx: &mut Cx) -> JsResult {
    let (key, stores) = (key(cx)?, cx.view().stores());
    let promise = cx.vm.new_host_promise().into();
    let tell = jobs::expect(cx, vec![promise], |cx, values, usages: Vec<(&str, u64)>| {
        let (estimate, details) = (cx.vm.new_object(), cx.vm.new_object());
        for (name, usage) in usages.iter().filter(|(_, usage)| *usage > 0) {
            cx.put(details, name, (*usage as f64).into());
        }
        let all: u64 = usages.iter().map(|(_, usage)| usage).sum();
        cx.put(estimate, "usage", (all as f64).into());
        cx.put(estimate, "quota", (QUOTA as f64).into());
        cx.put(estimate, "usageDetails", details.into());
        body::settle(cx, values[0], Ok(estimate.into()));
    });
    Stores::usages(&stores, &key, tell);
    Ok(promise)
}

/// Nothing is thrown away on its own yet, but people can clear everything, so
/// nothing is promised either.
fn is_persisted(cx: &mut Cx) -> JsResult {
    key(cx)?;
    Ok(Value::FALSE)
}

pub const STORAGE_MANAGER: Interface = interface("StorageManager").everywhere().secure().members(&[
    Async("persisted", 0, is_persisted),
    InWindows(&Async("persist", 0, is_persisted)),
    Async("estimate", 0, estimate),
    Async("getDirectory", 0, files::root),
]);

/// `navigator.storage`
pub const STORAGE: Member =
    Secure(&Get("storage", |cx| cx.cached("storageManager", |cx| cx.create("StorageManager", ()))));
