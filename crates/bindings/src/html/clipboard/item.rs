//! `ClipboardItem`, and what `read()` and `write()` do with it:
//! <https://w3c.github.io/clipboard-apis/#clipboard-item-interface>
//!
//! Only text, markup and PNG pictures are known. Markup is cleaned and pictures
//! are drawn again, both when pages write and when they read, so that neither
//! side gets more than what can be seen.
//!
//! Known gap: `read({ unsanitized })` gets clean markup as well.

use super::{REFUSED, check_read, clean, may, started};
use crate::embedder::{Clip, ClipItem};
use crate::fetch::blob::{self, Blob};
use crate::fetch::body;
use crate::jobs;
use crate::streams;
use crate::webidl::Member::{Async, Get, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::{Document, NodeId};
use spook_graphics::Bitmap;
use spook_html::{Options, Parser, Step};
use spook_js::{Error, JsResult, Tracer, Value};
use spook_net::MimeType;
use spook_net::policies::Feature;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a page can take to come up with what it promised to write. After
/// that, the user does not expect the clipboard to change any more.
const PATIENCE: Duration = Duration::from_secs(60);

/// How often markup is read again to see that it stays the same.
const MOST_ROUNDS: usize = 4;

const NO_PICTURES: &str = "Pictures cannot be put into the clipboard here yet";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Text,
    Html,
    Png,
}

impl Part {
    /// Types with the prefix `web` have no part.
    fn of(kind: &str) -> Option<Self> {
        match kind.split(';').next()? {
            "text/plain" => Some(Self::Text),
            "text/html" => Some(Self::Html),
            "image/png" => Some(Self::Png),
            _ => None,
        }
    }

    /// How many bytes it can have.
    fn most(self) -> usize {
        match self {
            Self::Text => super::MOST_TEXT,
            Self::Html => 16 << 20,
            Self::Png => 64 << 20,
        }
    }
}

/// What was given of each part so far.
type Parts = Vec<(Part, Option<Arc<[u8]>>)>;

struct Item {
    style: &'static str,
    /// The types, and promises for a text or a `Blob` each.
    data: Vec<(String, Value)>,
}

impl State for Item {
    fn trace(&self, tracer: &mut Tracer) {
        self.data.iter().for_each(|(_, value)| tracer.value(*value));
    }
}

/// A type the way that it is compared, with the prefix for those that only
/// pages know.
fn type_of(cx: &mut Cx, text: &str) -> JsResult<String> {
    let (prefix, rest) = match text.strip_prefix("web ") {
        Some(rest) => ("web ", rest),
        None => ("", text),
    };
    match MimeType::parse(rest) {
        Some(kind) => Ok(format!("{prefix}{kind}")),
        None => cx.type_error("This is not a type of data"),
    }
}

fn new_item(cx: &mut Cx) -> JsResult {
    let Value::Object(given) = cx.arg(0) else { return cx.type_error("The data is not an object") };
    let mut data: Vec<(String, Value)> = Vec::new();
    for key in cx.vm.own_keys(given)? {
        if !cx.vm.has_enumerable(given, key)? {
            continue;
        }
        if cx.vm.is_symbol(key) {
            return cx.type_error("A symbol cannot be a type");
        }
        let kind = cx.vm.key_name(key).to_string();
        let value = cx.vm.get(given, key)?;
        let promise = streams::resolved(cx, value);
        // Nobody may ever ask for this one.
        streams::set_handled(cx, promise);
        cx.hold(&[promise]);
        data.push((kind, promise));
    }
    let options = cx.dict(1)?;
    let style = match cx.member_string(options, "presentationStyle")?.as_deref() {
        None | Some("unspecified") => "unspecified",
        Some("inline") => "inline",
        Some("attachment") => "attachment",
        Some(_) => return cx.type_error("There is no such style"),
    };
    if data.is_empty() {
        return cx.type_error("There is no data");
    }
    let mut known: Vec<(String, Value)> = Vec::with_capacity(data.len());
    for (kind, promise) in data {
        let kind = type_of(cx, &kind)?;
        if known.iter().any(|(other, _)| *other == kind) {
            return cx.type_error("There are two of one type");
        }
        known.push((kind, promise));
    }
    cx.construct(Item { style, data: known })
}

fn types(cx: &mut Cx) -> JsResult {
    let item = cx.state::<Item>()?;
    cx.cached("types", |cx| {
        let mut types = Vec::with_capacity(item.data.len());
        for (kind, _) in &item.data {
            let kind = cx.new_string(kind)?;
            cx.hold(&[kind]);
            types.push(kind);
        }
        let types = cx.vm.new_array(types);
        cx.freeze(types)?;
        Ok(types.into())
    })
}

fn get_type(cx: &mut Cx) -> JsResult {
    let item = cx.state::<Item>()?;
    let kind = cx.string(0)?;
    let kind = type_of(cx, &kind)?;
    let Some((_, promise)) = item.data.iter().find(|(known, _)| *known == kind) else {
        return cx.throw("NotFoundError", "The item has no data of this type");
    };
    Ok(streams::react(cx, *promise, &[], move |cx, _, result| match result {
        Ok(value) if cx.state_of::<Blob>(value).is_some() => Ok(value),
        Ok(value) => {
            let text = cx.text(value)?;
            let bytes = text.into_bytes().into();
            blob::object(cx, Blob { bytes, kind: kind.clone(), ..Blob::default() })
        }
        Err(_) => cx.throw("NotFoundError", "The data did not arrive"),
    }))
}

/// Something that a page writes, of which parts may still have to arrive.
struct Writing {
    number: u64,
    since: Instant,
    realm: u32,
    parts: RefCell<Parts>,
    is_over: Cell<bool>,
}

impl Writing {
    /// Takes one part, and says whether that was the last one.
    fn take(&self, cx: &mut Cx, index: usize, value: Value) -> JsResult<bool> {
        let part = self.parts.borrow()[index].0;
        let bytes: Arc<[u8]> = if let Some(blob) = cx.state_of::<Blob>(value) {
            if Part::of(&blob.kind) != Some(part) {
                return cx.throw("NotAllowedError", "The data has another type than the item says");
            }
            blob::now(cx, &blob.bytes)?
        } else if part == Part::Png {
            return cx.type_error("A picture has to be a Blob");
        } else {
            cx.text(value)?.into_bytes().into()
        };
        if bytes.len() > part.most() {
            return cx.throw("DataError", super::TOO_LARGE);
        }
        let mut parts = self.parts.borrow_mut();
        parts[index].1 = Some(bytes);
        Ok(parts.iter().all(|(_, bytes)| bytes.is_some()))
    }

    /// Whether the user still expects this.
    fn check(&self, cx: &mut Cx) -> JsResult<()> {
        if self.number != cx.world.clips.get() {
            return cx.throw("AbortError", "Something else was copied in the meantime");
        }
        let is_late = self.since.elapsed() > PATIENCE || cx.world.embedder.is_hidden();
        if is_late || !cx.policies().permits(Feature::CLIPBOARD_WRITE, None) {
            return cx.throw("NotAllowedError", "The user does not expect this any more");
        }
        Ok(())
    }

    fn arrived(self: &Rc<Self>, cx: &mut Cx, promise: Value) -> JsResult<()> {
        self.check(cx)?;
        let parts = self.parts.take();
        let writing = self.clone();
        let work = move || prepare(parts);
        jobs::start(cx, vec![promise], work, move |cx, values, item| {
            let result = match item.flatten() {
                // It can have changed while the work was done.
                Some(item) => writing.check(cx).map(|()| {
                    publish(cx, item);
                    Value::Undefined
                }),
                None => cx.throw("DataError", "This is not a PNG picture that can be shown"),
            };
            body::settle(cx, values[0], result);
        });
        Ok(())
    }
}

fn publish(cx: &Cx, item: ClipItem) {
    if item.png.is_some() {
        cx.world.embedder.copy_item(item);
    } else {
        cx.world.embedder.copy(Clip { text: item.text.unwrap_or_default(), html: item.html });
    }
}

/// Nothing if a part is broken.
fn prepare(parts: Parts) -> Option<ClipItem> {
    let mut item = ClipItem::default();
    for (part, bytes) in parts {
        let bytes = bytes?;
        match part {
            Part::Text => item.text = Some(body::text_of(&bytes)),
            Part::Html => item.html = Some(clean_markup(&body::text_of(&bytes))),
            Part::Png => item.png = Some(clean_picture(&bytes)?),
        }
    }
    Some(item)
}

/// The same picture without anything else that its file says, such as where it
/// was taken.
fn clean_picture(bytes: &[u8]) -> Option<Vec<u8>> {
    Bitmap::png_size(bytes)?;
    Bitmap::decode(bytes)?.to_png()
}

fn body_of(document: &Document) -> Option<NodeId> {
    let is_body = |node: &NodeId| document.element(*node).is_some_and(|e| e.is_html("body"));
    document.descendants(document.root()).find(is_body)
}

/// Markup without what could run. Some markup is something else when it is read
/// again, so this goes on until it stays the same, and gives up on what never
/// does.
fn clean_markup(markup: &str) -> String {
    let mut markup = markup.to_owned();
    for _ in 0..MOST_ROUNDS {
        let mut document = Document::new();
        let root = document.root();
        let mut parser = Parser::new(&markup, root, Options { shadow_roots: false, scripting: false });
        while parser.run(&mut document) != Step::Done {}
        clean(&mut document, root);
        let Some(body) = body_of(&document) else { return String::new() };
        let next = spook_html::serialize_children(&document, body, &|_| false, &|_| false, &|_| false);
        if next == markup {
            return next;
        }
        markup = next;
    }
    String::new()
}

/// `navigator.clipboard.write(items)`
pub fn write(cx: &mut Cx) -> JsResult {
    let list = cx.arg(0);
    if !list.is_object() {
        return cx.type_error("The items are not a list");
    }
    let mut items = Vec::new();
    for value in cx.vm.values_of(list)? {
        let Some(item) = cx.state_of::<Item>(value) else {
            return cx.type_error("This is not a ClipboardItem");
        };
        cx.hold(&[value]);
        items.push(item);
    }
    if !may(cx, Feature::CLIPBOARD_WRITE) {
        return cx.throw("NotAllowedError", REFUSED);
    }
    let item = match items.as_slice() {
        [] => return Ok(Value::Undefined),
        [item] => item.clone(),
        _ => return cx.throw("NotAllowedError", "The clipboard only has room for one item"),
    };
    let mut parts = Parts::new();
    for (kind, _) in &item.data {
        let Some(part) = Part::of(kind) else {
            return cx.throw("NotAllowedError", "Data of this type cannot be put into the clipboard");
        };
        if part == Part::Png && !cx.world.embedder.has_clip_items() {
            return cx.throw("NotAllowedError", NO_PICTURES);
        }
        if parts.iter().any(|(known, _)| *known == part) {
            return cx.throw("NotAllowedError", "There are two of one type");
        }
        parts.push((part, None));
    }
    let promise = streams::new_promise(cx);
    cx.hold(&[promise]);
    let writing = Rc::new(Writing {
        number: started(cx),
        since: Instant::now(),
        realm: cx.window().realm,
        parts: RefCell::new(parts),
        is_over: Cell::new(false),
    });
    for (index, (_, value)) in item.data.iter().enumerate() {
        let writing = writing.clone();
        streams::react(cx, *value, &[promise], move |cx, values, result| {
            // The window can be gone by now, and then nobody waits.
            if writing.is_over.get() || cx.world.window_in(writing.realm).is_none() {
                return Ok(Value::Undefined);
            }
            cx.in_realm(writing.realm, |cx| {
                let result = match result {
                    Ok(value) => writing.take(cx, index, value),
                    Err(reason) => Err(Error::Exception(reason)),
                };
                let result = match result {
                    Ok(false) => return,
                    Ok(true) => writing.arrived(cx, values[0]),
                    Err(error) => Err(error),
                };
                writing.is_over.set(true);
                if let Err(error) = result {
                    body::settle(cx, values[0], Err(error));
                }
            });
            Ok(Value::Undefined)
        });
    }
    Ok(promise)
}

/// `navigator.clipboard.read()`
pub fn read(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    if let Some(list) = cx.member(options, "unsanitized")? {
        if !list.is_object() {
            return cx.type_error("The types are not a list");
        }
        for kind in cx.vm.values_of(list)? {
            cx.text(kind)?;
        }
    }
    check_read(cx)?;
    let promise = streams::new_promise(cx);
    let tell = jobs::expect(cx, vec![promise], |cx, values, item: Option<ClipItem>| {
        let Some(item) = item else {
            let refused = cx.throw("NotAllowedError", "The user does not want this");
            return body::settle(cx, values[0], refused);
        };
        jobs::start(
            cx,
            values.to_vec(),
            move || readable(item),
            |cx, values, item| {
                let items = new_items(cx, item.unwrap_or_default());
                body::settle(cx, values[0], items);
            },
        );
    });
    cx.world.embedder.read_clip_item(Box::new(tell));
    Ok(promise)
}

/// What a page gets of something from any program. Parts that are broken or too
/// large are left out.
fn readable(item: ClipItem) -> ClipItem {
    let fits = |part: Part, size: usize| (1..=part.most()).contains(&size);
    ClipItem {
        text: item.text.filter(|text| fits(Part::Text, text.len())),
        html: item
            .html
            .filter(|html| fits(Part::Html, html.len()))
            .map(|html| clean_markup(&html))
            .filter(|html| !html.is_empty()),
        png: item.png.filter(|png| fits(Part::Png, png.len())).and_then(|png| clean_picture(&png)),
    }
}

/// A list with an item, or with none if the clipboard has nothing for pages.
fn new_items(cx: &mut Cx, item: ClipItem) -> JsResult {
    let parts = [
        ("text/plain", item.text.map(String::into_bytes)),
        ("text/html", item.html.map(String::into_bytes)),
        ("image/png", item.png),
    ];
    let mut data = Vec::new();
    for (kind, bytes) in parts {
        let Some(bytes) = bytes else { continue };
        let blob = blob::object(cx, Blob { bytes: bytes.into(), kind: kind.to_owned(), ..Blob::default() })?;
        cx.hold(&[blob]);
        let promise = streams::resolved(cx, blob);
        cx.hold(&[promise]);
        data.push((kind.to_owned(), promise));
    }
    let mut items = Vec::new();
    if !data.is_empty() {
        let item = cx.create("ClipboardItem", Item { style: "unspecified", data })?;
        cx.hold(&[item]);
        items.push(item);
    }
    Ok(cx.vm.new_array(items).into())
}

pub const CLIPBOARD_ITEM: Interface =
    interface("ClipboardItem").secure().constructor(1, new_item).members(&[
        Get("presentationStyle", |cx| {
            let item = cx.state::<Item>()?;
            cx.new_string(item.style)
        }),
        Get("types", types),
        Async("getType", 1, get_type),
        Static("supports", 1, |cx| {
            let kind = cx.string(0)?;
            let is_known = match kind.as_str() {
                "text/plain" | "text/html" => true,
                "image/png" => cx.world.embedder.has_clip_items(),
                _ => false,
            };
            Ok(is_known.into())
        }),
    ]);

#[cfg(test)]
mod tests {
    use super::{clean_markup, clean_picture};

    #[test]
    fn markup_that_changes_when_it_is_read_again_is_cleaned_as_well() {
        let markup = "<form><math><mtext></form><form><mglyph><xmp></math><img src=x onerror=run()></xmp>";
        let clean = clean_markup(markup);
        assert!(!clean.contains("<img") || !clean.contains("onerror"), "{clean}");
        assert_eq!(clean_markup(&clean), clean);
    }

    #[test]
    fn what_can_run_is_not_in_clean_markup() {
        let markup = "<title>T</title><script>a()</script><p onclick=b() style='color: red'>Some \
                      <a href='javascript:c()'>words</a></p><template><b>x</b></template>";
        assert_eq!(clean_markup(markup), "<p style=\"color: red\">Some <a>words</a></p>");
        assert_eq!(clean_markup("<iframe srcdoc=x></iframe>"), "");
    }

    #[test]
    fn only_pictures_are_pictures() {
        assert_eq!(clean_picture(b"not a picture"), None);
        assert_eq!(clean_picture(b"\x89PNG\r\n\x1a\n"), None);
    }
}
