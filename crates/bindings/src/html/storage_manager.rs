//! `navigator.storage`: <https://storage.spec.whatwg.org/#storagemanager>

use crate::caches;
use crate::webidl::Member::{self, Async, Get, InWindows, Secure};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Value};
use spook_storage::{QUOTA, Store};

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
    let databases = stores.databases.origin(&key).size();
    caches::ask(cx, &stores.caches.origin(&key), Store::size, move |cx, caches| {
        let (estimate, details) = (cx.vm.new_object(), cx.vm.new_object());
        for (name, usage) in [("indexedDB", databases), ("caches", caches)] {
            if usage > 0 {
                cx.put(details, name, (usage as f64).into());
            }
        }
        cx.put(estimate, "usage", ((databases + caches) as f64).into());
        cx.put(estimate, "quota", (QUOTA as f64).into());
        cx.put(estimate, "usageDetails", details.into());
        Ok(estimate.into())
    })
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
]);

/// `navigator.storage`
pub const STORAGE: Member =
    Secure(&Get("storage", |cx| cx.cached("storageManager", |cx| cx.create("StorageManager", ()))));
