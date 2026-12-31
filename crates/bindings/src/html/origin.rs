//! Origins as objects that scripts can compare:
//! <https://html.spec.whatwg.org/multipage/browsers.html#the-origin-interface>

use super::html_name;
use crate::dom::events::Event;
use crate::webidl::Member::{Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use std::rc::Rc;
use url::{Origin, Url};

struct OriginState(Origin);
impl State for OriginState {}

/// <https://html.spec.whatwg.org/multipage/browsers.html#extract-an-origin>
fn extract(cx: &mut Cx, value: Value) -> Option<Origin> {
    let object = value.as_object()?;
    if let Some(state) = cx.state_of::<OriginState>(value) {
        return Some(state.0.clone());
    }
    if let Some(url) = crate::url_api::address_of(cx, value) {
        return Some(url.origin());
    }
    if let Some(event) = cx.state_of::<Event>(value) {
        return event.sender.borrow().clone();
    }
    // Others may not know more than that they cannot look inside.
    if let Some(window) = cx.world.window_by(cx.vm, object) {
        return Some(window.origin.clone()).filter(|origin| *origin == cx.window().origin);
    }
    let node = cx.node_of(value)?;
    if !matches!(html_name(cx, node).as_str(), "a" | "area") {
        return None;
    }
    let address = crate::svg::animated::address(cx, node)?;
    cx.world.resolve(node, &address).map(|url| url.origin())
}

fn from(cx: &mut Cx) -> JsResult {
    let value = cx.arg(0);
    let origin = match value {
        Value::Object(_) => extract(cx, value),
        _ => {
            let text = cx.text(value)?;
            Url::parse(&text).ok().map(|url| url.origin())
        }
    };
    match origin {
        Some(origin) => cx.create("Origin", OriginState(origin)),
        None => cx.type_error("This has no origin"),
    }
}

/// The origin that a method is called on, and the one that it gets.
fn both(cx: &mut Cx) -> JsResult<[Rc<OriginState>; 2]> {
    let own = cx.state::<OriginState>()?;
    match cx.state_of::<OriginState>(cx.arg(0)) {
        Some(other) => Ok([own, other]),
        None => cx.type_error("This is not an origin"),
    }
}

/// <https://html.spec.whatwg.org/multipage/browsers.html#same-site>
fn is_same_site(a: &Origin, b: &Origin) -> bool {
    match (a, b) {
        (Origin::Tuple(scheme, ..), Origin::Tuple(other, ..)) => {
            scheme == other && spook_net::site_of(a) == spook_net::site_of(b)
        }
        _ => a == b,
    }
}

pub const ORIGIN: Interface = interface("Origin")
    .everywhere()
    .constructor(0, |cx| cx.construct(OriginState(Origin::new_opaque())))
    .members(&[
        Static("from", 1, from),
        Get("opaque", |cx| Ok((!cx.state::<OriginState>()?.0.is_tuple()).into())),
        Method("isSameOrigin", 1, |cx| {
            let [own, other] = both(cx)?;
            Ok((own.0 == other.0).into())
        }),
        Method("isSameSite", 1, |cx| {
            let [own, other] = both(cx)?;
            Ok(is_same_site(&own.0, &other.0).into())
        }),
    ]);
