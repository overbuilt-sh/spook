//! `navigator.plugins` and `navigator.mimeTypes`, which many scripts read
//! without asking whether they are there. Both are empty, as in every browser
//! that does not show PDF files itself:
//! <https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewing-support>

use crate::webidl::Member::{self, ArrayLike, Get, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Value};

const NOTHING: [Member; 4] = [
    Get("length", |_| Ok(0.0.into())),
    Method("item", 1, |_| Ok(Value::Null)),
    Method("namedItem", 1, |_| Ok(Value::Null)),
    ArrayLike,
];

pub const PLUGIN_ARRAY: Interface =
    interface("PluginArray").members(&[Method("refresh", 0, |_| Ok(Value::Undefined))]).mixins(&[&NOTHING]);

pub const MIME_TYPE_ARRAY: Interface = interface("MimeTypeArray").mixins(&[&NOTHING]);

fn plugins(cx: &mut Cx) -> JsResult {
    cx.cached("plugins", |cx| cx.create("PluginArray", ()))
}

fn mime_types(cx: &mut Cx) -> JsResult {
    cx.cached("mimeTypes", |cx| cx.create("MimeTypeArray", ()))
}

pub const OF_NAVIGATOR: &[Member] = &[Get("plugins", plugins), Get("mimeTypes", mime_types)];
