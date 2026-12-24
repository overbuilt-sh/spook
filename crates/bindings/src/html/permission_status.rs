//! `navigator.permissions`: <https://w3c.github.io/permissions/>. Little here
//! needs a permission yet, and what does not exist is denied.

use super::storage_access;
use crate::webidl::Member::{Async, Get, Handler};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::JsResult;

const NAMES: &[&str] = &[
    "accelerometer",
    "ambient-light-sensor",
    "background-fetch",
    "background-sync",
    "bluetooth",
    "camera",
    "display-capture",
    "geolocation",
    "gyroscope",
    "magnetometer",
    "microphone",
    "midi",
    "nfc",
    "notifications",
    "persistent-storage",
    "push",
    "screen-wake-lock",
    "speaker-selection",
    "storage-access",
    "xr-spatial-tracking",
];

struct Status {
    name: String,
    state: &'static str,
}

impl State for Status {}

fn query(cx: &mut Cx) -> JsResult {
    let descriptor = cx.dict(0)?;
    let Some(name) = cx.member_string(descriptor, "name")? else {
        return cx.type_error("The permission has no name");
    };
    let state = match name.as_str() {
        // The user has to click first, but is not asked.
        "clipboard-write" => "granted",
        // What the user said before is up to the host.
        "clipboard-read" => "prompt",
        "storage-access" if storage_access::may_ask(cx, &cx.window()) => "granted",
        name if NAMES.contains(&name) => "denied",
        _ => return cx.type_error("There is no permission with this name"),
    };
    cx.create("PermissionStatus", Status { name, state })
}

pub const PERMISSIONS: Interface = interface("Permissions").members(&[Async("query", 1, query)]);

pub const PERMISSION_STATUS: Interface = interface("PermissionStatus").extends("EventTarget").members(&[
    Get("name", |cx| {
        let status = cx.state::<Status>()?;
        cx.new_string(&status.name)
    }),
    Get("state", |cx| {
        let status = cx.state::<Status>()?;
        cx.new_string(status.state)
    }),
    Handler("onchange"),
]);

pub fn permissions(cx: &mut Cx) -> JsResult {
    cx.cached("permissions", |cx| cx.create("Permissions", ()))
}
