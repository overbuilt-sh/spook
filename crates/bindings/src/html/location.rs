//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface>

use crate::dom::events;
use crate::embedder::{Navigation, Request};
use crate::webidl::Member::{Attr, Method};
use crate::webidl::{Cx, Interface, interface};
use crate::window::Window;
use spook_js::{JsResult, Value};
use url::Url;

pub fn object(cx: &mut Cx, window: &Window) -> JsResult {
    let outer = std::mem::replace(&mut cx.this, window.global.into());
    let location = cx.cached("location", |cx| cx.create("Location", ()));
    cx.this = outer;
    location
}

fn url(cx: &Cx) -> Url {
    let document = cx.world.window(cx.vm).document.get();
    cx.world.info(document).url.borrow().clone()
}

fn part(cx: &mut Cx, name: &str) -> JsResult {
    let text = crate::url_api::part(&url(cx), name);
    cx.new_string(&text)
}

fn set_part(cx: &mut Cx, name: &str) -> JsResult {
    let (value, mut new) = (cx.string(0)?, url(cx));
    let old = new.clone();
    crate::url_api::set_part(&mut new, name, &value);
    if name == "hash" && new.fragment() == old.fragment() {
        return Ok(Value::Undefined);
    }
    navigate(cx, new, false);
    Ok(Value::Undefined)
}

macro_rules! part {
    ($name:literal) => {
        Attr($name, |cx| part(cx, $name), |cx| set_part(cx, $name))
    };
}

pub const LOCATION: Interface = interface("Location").members(&[
    Attr(
        "href",
        |cx| part(cx, "href"),
        |cx| {
            let address = cx.string(0)?;
            let window = cx.world.window(cx.vm);
            go(cx, &window, &address, false)
        },
    ),
    Method("toString", 0, |cx| part(cx, "href")),
    crate::webidl::Member::Get("origin", |cx| part(cx, "origin")),
    part!("protocol"),
    part!("host"),
    part!("hostname"),
    part!("port"),
    part!("pathname"),
    part!("search"),
    part!("hash"),
    Method("assign", 1, |cx| {
        let address = cx.string(0)?;
        let window = cx.world.window(cx.vm);
        go(cx, &window, &address, false)
    }),
    Method("replace", 1, |cx| {
        let address = cx.string(0)?;
        let window = cx.world.window(cx.vm);
        go(cx, &window, &address, true)
    }),
    Method("reload", 0, |cx| {
        cx.world.embedder.navigate(Navigation::Reload);
        Ok(Value::Undefined)
    }),
    crate::webidl::Member::Get("ancestorOrigins", |cx| Ok(cx.vm.new_array(Vec::new()).into())),
]);

/// Goes to an address relative to the window's document.
pub fn go(cx: &mut Cx, window: &Window, address: &str, replace: bool) -> JsResult {
    let Some(url) = cx.world.resolve(window.document.get(), address) else {
        return cx.throw("SyntaxError", &format!("'{address}' is not a valid address"));
    };
    navigate(cx, url, replace);
    Ok(Value::Undefined)
}

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate>
pub fn navigate(cx: &mut Cx, url: Url, replace: bool) {
    if url.scheme() == "javascript" {
        let source = url.as_str().strip_prefix("javascript:").unwrap_or("");
        let source = percent_decode(source);
        cx.world.queue(Vec::new(), move |cx, _| {
            let result = cx.vm.run_script(&source, "javascript:");
            cx.check(result);
        });
        return;
    }
    let current = self::url(cx);
    let without_fragment = |url: &Url| {
        let mut url = url.clone();
        url.set_fragment(None);
        url
    };
    if url.fragment().is_some() && without_fragment(&url) == without_fragment(&current) {
        // Loading what is shown already gets no entry of its own.
        let replace = replace || url == current;
        *cx.world.info(cx.world.window(cx.vm).document.get()).state.borrow_mut() = None;
        cx.world.embedder.navigate(Navigation::SameDocument { url: url.clone(), replace, state: None });
        moved(cx, url);
        return;
    }
    let mut request = Request::get(url, current);
    request.mode = crate::embedder::Mode::Navigate;
    // A page that goes elsewhere before it is loaded does not get an entry.
    let is_loading = {
        let document = cx.world.window(cx.vm).document.get();
        cx.world.info(document).ready.get() != super::script::ReadyState::Complete
    };
    cx.world.embedder.navigate(Navigation::To { request, replace: replace || is_loading });
}

/// The document has another address now, which may differ in its fragment.
pub fn moved(cx: &mut Cx, url: Url) {
    let window = cx.world.window(cx.vm);
    let document = window.document.get();
    let old = cx.world.info(document).url.replace(url.clone());
    set_target(cx, &url);
    if old.fragment() != url.fragment() {
        cx.world.queue(Vec::new(), move |cx, _| {
            let fields =
                [("oldURL", cx.vm.new_string(old.as_str())), ("newURL", cx.vm.new_string(url.as_str()))];
            let event = events::create(cx, "HashChangeEvent", "hashchange", [false; 3], &fields);
            let window = cx.world.window(cx.vm);
            events::dispatch(cx, window.global.into(), event);
        });
    }
}

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#scrolling-to-a-fragment>
fn set_target(cx: &Cx, url: &Url) {
    let root = cx.world.window(cx.vm).document.get();
    let mut document = cx.world.document.borrow_mut();
    let target = url.fragment().filter(|f| !f.is_empty()).and_then(|fragment| {
        document
            .element_by_id(root, fragment)
            .or_else(|| document.element_by_id(root, &percent_decode(fragment)))
    });
    let interaction = spook_dom::Interaction { target, ..document.interaction() };
    document.set_interaction(interaction);
}

pub fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let source = text.as_bytes();
    let mut at = 0;
    while let Some(byte) = source.get(at).copied() {
        let digit = |offset: usize| char::from(*source.get(at + offset)?).to_digit(16);
        match (byte, digit(1), digit(2)) {
            (b'%', Some(high), Some(low)) => {
                bytes.push((high * 16 + low) as u8);
                at += 3;
            }
            _ => {
                bytes.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
