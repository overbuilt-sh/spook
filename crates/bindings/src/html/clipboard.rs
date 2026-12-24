//! The clipboard of the system: <https://w3c.github.io/clipboard-apis/>.
//! Pages can use it after the user did something, and the host asks before one
//! gets to read what is there.

use crate::embedder::Clip;
use crate::fetch::blob::{self, Blob};
use crate::fetch::body;
use crate::html::parsing;
use crate::html::permission_status::Permit;
use crate::jobs;
use crate::streams::{new_promise, react, reject, resolve};
use crate::webidl::Member::{self, Async, Get, Method, Secure, Static};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_dom::{Document, NodeData, NodeId};
use spook_js::{Error, JsResult, Tracer, Value};
use spook_net::MimeType;
use spook_net::policies::Feature;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

const REFUSED: &str = "The user did nothing to ask for this, or a policy forbids it";

/// Whether a script may do it now.
///
/// A hidden page has no clipboard, and a frame of another site only has one
/// when the page around it says it may: <https://w3c.github.io/clipboard-apis/#security>.
fn may(cx: &Cx, feature: Feature) -> bool {
    let is_write = feature == Feature::CLIPBOARD_WRITE;
    if cx.world.embedder.is_hidden() || !cx.policies().permits(feature, None) {
        return false;
    }
    match cx.world.embedder.clipboard_permission(is_write) {
        Permit::Denied => false,
        Permit::Granted => true,
        Permit::Ask => cx.window().user.is_active(),
    }
}

/// Takes what is in the clipboard for a page, or nothing if the user minds that.
pub type Tell = Box<dyn FnOnce(Option<Clip>) + Send>;

fn read_text(cx: &mut Cx) -> JsResult {
    // The user is asked about the site of the page, not about others in frames.
    let is_own = cx.world.open_windows().first().is_some_and(|top| top.origin == cx.window().origin);
    if !is_own || !may(cx, Feature::CLIPBOARD_READ) {
        return Ok(refused_dom(cx, "NotAllowedError", REFUSED));
    }
    let promise = cx.vm.new_host_promise().into();
    let tell = jobs::expect(cx, vec![promise], |cx, values, clip: Option<Clip>| {
        let result = match clip {
            Some(clip) if clip.has_text => cx.new_string(&clip.text),
            Some(_) => cx.throw("NotFoundError", "There is no text in the clipboard"),
            None => cx.throw("NotAllowedError", "The user does not want this"),
        };
        body::settle(cx, values[0], result);
    });
    cx.world.embedder.read_clipboard(Box::new(tell));
    Ok(promise)
}

fn write_text(cx: &mut Cx) -> JsResult {
    let text = cx.string(0)?;
    if !may(cx, Feature::CLIPBOARD_WRITE) {
        return Ok(refused_dom(cx, "NotAllowedError", REFUSED));
    }
    cancel_writes(cx);
    copied(cx, Clip { text, has_text: true, ..Clip::default() });
    Ok(Value::Undefined)
}

/// Puts something into the clipboard, which makes what was read before stale.
fn copied(cx: &mut Cx, clip: Clip) {
    let window = cx.window();
    window.clipboard_changes.set(window.clipboard_changes.get().wrapping_add(1));
    cx.world.embedder.copy(clip);
}

/// Whether a script may do what copies or cuts.
pub fn can_write(cx: &Cx) -> bool {
    may(cx, Feature::CLIPBOARD_WRITE)
}

/// Stops the clipboard writes that wait, as a newer one or a copy took their
/// place: <https://w3c.github.io/clipboard-apis/#dom-clipboard-write>.
fn cancel_writes(cx: &mut Cx) {
    let window = cx.window();
    let pending = std::mem::take(&mut *window.clipboard_writes.borrow_mut());
    for (promise, token) in pending {
        token.set(true);
        let error = cx.new_exception("NotAllowedError", "A newer clipboard request took its place");
        reject(cx, promise, error);
    }
}

fn write_done(window: &Weak<Window>, out: Value) {
    if let Some(window) = window.upgrade() {
        window.clipboard_writes.borrow_mut().retain(|(promise, _)| *promise != out);
    }
}

/// Puts texts into the clipboard, by their types.
pub fn put(cx: &mut Cx, items: Vec<(String, String)>) {
    cancel_writes(cx);
    let mut clip = Clip::default();
    for (kind, text) in items {
        match kind.as_str() {
            "text/plain" => {
                clip.text = text;
                clip.has_text = true;
            }
            "text/html" => clip.html = Some(text),
            _ => {}
        }
    }
    copied(cx, clip);
}

/// Where a type came from, and whether it is one of the formats with the
/// `"web "` prefix that only this site reads:
/// <https://w3c.github.io/clipboard-apis/#mandatory-data-types>.
#[derive(Clone)]
struct Kind {
    mime: MimeType,
    custom: bool,
}

impl Kind {
    /// Reads a type of a `ClipboardItem`, or nothing when it is not a MIME
    /// type: <https://w3c.github.io/clipboard-apis/#dom-clipboarditem-gettype>.
    fn parse(text: &str) -> Option<Self> {
        let (custom, rest) = match text.strip_prefix("web ") {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        Some(Self { mime: MimeType::parse(rest)?, custom })
    }

    /// The type as the clipboard spells it, with the prefix for custom ones.
    fn name(&self) -> String {
        match self.custom {
            true => format!("web {}", self.mime),
            false => self.mime.to_string(),
        }
    }
}

/// Whether a type is one that `ClipboardItem.supports` knows:
/// <https://w3c.github.io/clipboard-apis/#dom-clipboarditem-supports>.
fn supports(kind: &str) -> bool {
    const KNOWN: [&str; 5] = ["text/plain", "text/html", "image/png", "text/uri-list", "image/svg+xml"];
    if KNOWN.contains(&kind) {
        return true;
    }
    let Some(rest) = kind.strip_prefix("web ") else { return false };
    MimeType::parse(rest).is_some_and(|mime| mime.to_string() == mime.essence)
}

/// Whether a `ClipboardItem` holds data for a `Blob` that is not made yet, or
/// the bytes that a read gave.
enum Source {
    Promise(Value),
    Bytes(Arc<[u8]>),
}

/// One data format of an item: its type and where its data comes from.
struct Rep {
    kind: Kind,
    data: Source,
}

struct Item {
    reps: Vec<Rep>,
    types: Vec<String>,
    style: String,
    /// The clipboard change count when it was read, if it was read.
    read_at: Option<u64>,
}

impl State for Item {
    fn trace(&self, tracer: &mut Tracer) {
        for rep in &self.reps {
            if let Source::Promise(promise) = rep.data {
                tracer.value(promise);
            }
        }
    }
}

/// A promise that is already refused for a reason that is known now.
fn refused(cx: &mut Cx, reason: Value) -> Value {
    let promise = new_promise(cx);
    reject(cx, promise, reason);
    promise
}

fn type_error(cx: &mut Cx, message: &str) -> Value {
    cx.vm.new_error_named("TypeError", message).into()
}

fn refused_type(cx: &mut Cx, message: &str) -> Value {
    let error = type_error(cx, message);
    refused(cx, error)
}

fn refused_dom(cx: &mut Cx, name: &str, message: &str) -> Value {
    let error = cx.new_exception(name, message);
    refused(cx, error)
}

fn construct_item(cx: &mut Cx) -> JsResult {
    let Some(items) = cx.dict(0)? else {
        return cx.type_error("The items are required");
    };
    let keys = cx.vm.own_keys(items)?;
    let mut reps = Vec::new();
    let mut types = Vec::new();
    for key in keys {
        if cx.vm.is_symbol(key) || !cx.vm.has_enumerable(items, key)? {
            continue;
        }
        let name = cx.vm.key_name(key).to_string();
        let value = cx.vm.get(items, key)?;
        cx.hold(&[value]);
        let Some(kind) = Kind::parse(&name) else {
            return cx.type_error("A type of the item is not a MIME type");
        };
        if reps.iter().any(|rep: &Rep| rep.kind.mime == kind.mime && rep.kind.custom == kind.custom) {
            return cx.type_error("The item has that type twice");
        }
        let data = cx.vm.promise_for(value)?.into();
        cx.hold(&[data]);
        types.push(kind.name());
        reps.push(Rep { kind, data: Source::Promise(data) });
    }
    if reps.is_empty() {
        return cx.type_error("An item needs at least one type");
    }
    let options = cx.dict(1)?;
    let style = match cx.member_string(options, "presentationStyle")? {
        Some(style) if matches!(style.as_str(), "unspecified" | "inline" | "attachment") => style,
        Some(_) => return cx.type_error("That is not a presentation style"),
        None => "unspecified".to_owned(),
    };
    cx.construct(Item { reps, types, style, read_at: None })
}

/// A value that a promise of an item gave, as a `Blob` of this type.
fn blob_of(cx: &mut Cx, name: &str, value: Value) -> JsResult {
    if cx.state_of::<Blob>(value).is_some() {
        return Ok(value);
    }
    let text = cx.text(value)?;
    let bytes = text.into_bytes();
    blob::object(cx, Blob { bytes: bytes.into(), kind: name.to_owned(), ..Blob::default() })
}

/// A promise for the data of a representation, also when it is there already.
fn rep_promise(cx: &mut Cx, rep: &Rep) -> JsResult<Value> {
    match &rep.data {
        Source::Promise(promise) => Ok(*promise),
        Source::Bytes(bytes) => {
            let blob =
                blob::object(cx, Blob { bytes: bytes.clone(), kind: rep.kind.name(), ..Blob::default() })?;
            cx.resolved(blob)
        }
    }
}

fn get_type(cx: &mut Cx) -> JsResult {
    let item = cx.state::<Item>()?;
    let text = cx.string(0)?;
    let Some(kind) = Kind::parse(&text) else {
        let error = type_error(cx, "That is not a MIME type");
        return Ok(refused(cx, error));
    };
    let found = item.reps.iter().find(|rep| rep.kind.mime == kind.mime && rep.kind.custom == kind.custom);
    let Some(rep) = found else {
        let error = cx.new_exception("NotFoundError", "The item has no such type");
        return Ok(refused(cx, error));
    };
    if item.read_at.is_some_and(|at| at != cx.window().clipboard_changes.get()) {
        let error = cx.new_exception("InvalidStateError", "The clipboard has changed since it was read");
        return Ok(refused(cx, error));
    }
    let name = rep.kind.name();
    let promise = match &rep.data {
        Source::Bytes(bytes) => {
            let promise = new_promise(cx);
            let blob = blob::object(cx, Blob { bytes: bytes.clone(), kind: name, ..Blob::default() })?;
            resolve(cx, promise, blob);
            promise
        }
        Source::Promise(data) => {
            let data = *data;
            react(cx, data, &[data], move |cx, _, result| match result {
                Ok(value) => blob_of(cx, &name, value),
                Err(reason) => Err(Error::Exception(reason)),
            })
        }
    };
    Ok(promise)
}

fn supports_type(cx: &mut Cx) -> JsResult {
    let text = cx.string(0)?;
    Ok(supports(&text).into())
}

pub const CLIPBOARD_ITEM: Interface =
    interface("ClipboardItem").secure().constructor(1, construct_item).members(&[
        Get("presentationStyle", |cx| {
            let style = cx.state::<Item>()?.style.clone();
            cx.new_string(&style)
        }),
        Get("types", |cx| {
            let types = cx.state::<Item>()?.types.clone();
            cx.cached("types", |cx| {
                let values: Vec<Value> = types.iter().map(|kind| cx.vm.new_string(kind)).collect();
                let array = cx.vm.new_array(values);
                cx.freeze(array)?;
                Ok(array.into())
            })
        }),
        Method("getType", 1, get_type),
        Static("supports", 1, supports_type),
    ]);

/// Whether bytes start as a PNG does: <https://www.w3.org/TR/png/#5PNG-file-signature>.
fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// What waits while all the data of a write is made ready.
struct Waiting {
    pending: usize,
    clip: Clip,
    failed: bool,
}

/// Takes what a representation holds into the clip of a write.
fn collect(cx: &mut Cx, kind: &Kind, value: Value, clip: &mut Clip) -> JsResult<()> {
    let (bytes, was_blob) = match cx.state_of::<Blob>(value) {
        Some(blob) => {
            let expected = kind.name();
            let alike = blob.kind.eq_ignore_ascii_case(&expected)
                || (kind.custom && blob.kind.eq_ignore_ascii_case(&kind.mime.to_string()));
            if !alike {
                return cx.throw("NotAllowedError", "The type of the data is not the type of the item");
            }
            (blob.bytes.clone(), true)
        }
        None => {
            let text = cx.text(value)?;
            let bytes: Arc<[u8]> = text.into_bytes().into();
            (bytes, false)
        }
    };
    if kind.custom {
        clip.custom.push((kind.name(), bytes));
        return Ok(());
    }
    match kind.mime.essence.as_str() {
        "text/plain" => {
            clip.text = String::from_utf8_lossy(&bytes).into_owned();
            clip.has_text = true;
        }
        "text/html" => {
            let html = String::from_utf8_lossy(&bytes);
            clip.html = Some(clean_markup(cx, &html)?);
        }
        "image/png" => {
            if !was_blob {
                return Err(Error::Exception(type_error(cx, "An image must be a Blob")));
            }
            if !is_png(&bytes) {
                return cx.throw("DataError", "The bytes are not a PNG image");
            }
            clip.image = Some(bytes);
        }
        "text/uri-list" | "image/svg+xml" => clip.custom.push((kind.name(), bytes)),
        _ => return cx.throw("NotAllowedError", "That type cannot go into the clipboard"),
    }
    Ok(())
}

fn write(cx: &mut Cx) -> JsResult {
    let arg = cx.arg(0);
    if arg.as_object().is_none() {
        return Ok(refused_type(cx, "Expected a list of ClipboardItems"));
    }
    let values = match cx.vm.values_of(arg) {
        Ok(values) => values,
        Err(Error::Exception(error)) => return Ok(refused(cx, error)),
        Err(error) => return Err(error),
    };
    let mut items = Vec::new();
    for value in values {
        let Some(item) = cx.state_of::<Item>(value) else {
            return Ok(refused_type(cx, "Expected a list of ClipboardItems"));
        };
        items.push(item);
    }
    if items.len() > 1 {
        let error = cx.new_exception("NotAllowedError", "Only one clipboard item can be written at a time");
        return Ok(refused(cx, error));
    }
    let Some(item) = items.into_iter().next() else {
        let error = cx.new_exception("NotAllowedError", "There is nothing to write");
        return Ok(refused(cx, error));
    };
    if item.reps.iter().filter(|rep| rep.kind.custom).count() > 100 {
        let error = cx.new_exception("NotAllowedError", "There are too many web custom formats");
        return Ok(refused(cx, error));
    }
    if !may(cx, Feature::CLIPBOARD_WRITE) {
        return Ok(refused_dom(cx, "NotAllowedError", REFUSED));
    }
    let mut promises = Vec::with_capacity(item.reps.len());
    for rep in &item.reps {
        let promise = rep_promise(cx, rep)?;
        promises.push((rep.kind.clone(), promise));
    }
    cancel_writes(cx);
    let out = new_promise(cx);
    let token = Rc::new(Cell::new(false));
    let window = cx.window();
    window.clipboard_writes.borrow_mut().push((out, token.clone()));
    let weak = Rc::downgrade(&window);
    let state =
        Rc::new(RefCell::new(Waiting { pending: promises.len(), clip: Clip::default(), failed: false }));
    for (kind, data) in promises {
        let state = state.clone();
        let token = token.clone();
        let weak = weak.clone();
        react(cx, data, &[data, out], move |cx, values, result| {
            let out = values[1];
            if token.get() {
                return Ok(Value::Undefined);
            }
            let outcome = {
                let mut waiting = state.borrow_mut();
                if waiting.failed {
                    return Ok(Value::Undefined);
                }
                let outcome = match result {
                    Ok(value) => collect(cx, &kind, value, &mut waiting.clip),
                    Err(_) => Err(Error::Exception(
                        cx.new_exception("NotAllowedError", "The clipboard data was refused"),
                    )),
                };
                match &outcome {
                    Err(Error::Exception(_)) => waiting.failed = true,
                    Err(Error::Terminated) => {
                        waiting.failed = true;
                        return Err(Error::Terminated);
                    }
                    Ok(()) => waiting.pending -= 1,
                }
                outcome
            };
            match outcome {
                Err(Error::Exception(error)) => {
                    write_done(&weak, out);
                    reject(cx, out, error);
                }
                Err(Error::Terminated) => unreachable!(),
                Ok(()) => {
                    let finished = {
                        let mut waiting = state.borrow_mut();
                        if waiting.pending > 0 {
                            None
                        } else {
                            waiting.failed = true;
                            Some(std::mem::take(&mut waiting.clip))
                        }
                    };
                    if let Some(clip) = finished {
                        write_done(&weak, out);
                        if !token.get() {
                            if let Some(window) = weak.upgrade() {
                                window.clipboard_changes.set(window.clipboard_changes.get().wrapping_add(1));
                            }
                            cx.world.embedder.copy(clip);
                            resolve(cx, out, Value::Undefined);
                        }
                    }
                }
            }
            Ok(Value::Undefined)
        });
    }
    Ok(out)
}

/// Makes the one `ClipboardItem` that `read()` gives from the clipboard.
fn read_item(cx: &mut Cx, clip: Clip) -> JsResult<Value> {
    let mut reps = Vec::new();
    let mut types = Vec::new();
    let add = |kind: Option<Kind>, bytes: Arc<[u8]>, reps: &mut Vec<Rep>, types: &mut Vec<String>| {
        if let Some(kind) = kind {
            types.push(kind.name());
            reps.push(Rep { kind, data: Source::Bytes(bytes) });
        }
    };
    if clip.has_text {
        let bytes: Arc<[u8]> = clip.text.into_bytes().into();
        add(Kind::parse("text/plain"), bytes, &mut reps, &mut types);
    }
    if let Some(html) = clip.html {
        let clean = clean_markup(cx, &html)?;
        let bytes: Arc<[u8]> = clean.into_bytes().into();
        add(Kind::parse("text/html"), bytes, &mut reps, &mut types);
    }
    if let Some(image) = clip.image {
        add(Kind::parse("image/png"), image, &mut reps, &mut types);
    }
    for (name, bytes) in clip.custom {
        add(Kind::parse(&name), bytes, &mut reps, &mut types);
    }
    let read_at = Some(cx.window().clipboard_changes.get());
    let item = cx.create("ClipboardItem", Item { reps, types, style: "unspecified".to_owned(), read_at })?;
    let array = cx.vm.new_array(vec![item]);
    Ok(array.into())
}

fn read(cx: &mut Cx) -> JsResult {
    // The user is asked about the site of the page, not about others in frames.
    let is_own = cx.world.open_windows().first().is_some_and(|top| top.origin == cx.window().origin);
    if !is_own || !may(cx, Feature::CLIPBOARD_READ) {
        return Ok(refused_dom(cx, "NotAllowedError", REFUSED));
    }
    let promise = cx.vm.new_host_promise().into();
    let tell = jobs::expect(cx, vec![promise], |cx, values, clip: Option<Clip>| {
        let result = match clip {
            Some(clip) => read_item(cx, clip),
            None => cx.throw("NotAllowedError", "The user does not want this"),
        };
        body::settle(cx, values[0], result);
    });
    cx.world.embedder.read_clipboard(Box::new(tell));
    Ok(promise)
}

/// What is not taken over from other pages, as it does something or changes
/// how the rest of this one looks.
const UNWANTED: &[&str] = &[
    "applet",
    "audio",
    "base",
    "button",
    "embed",
    "form",
    "frame",
    "frameset",
    "iframe",
    "input",
    "link",
    "listing",
    "marquee",
    "math",
    "meta",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "option",
    "plaintext",
    "script",
    "select",
    "source",
    "style",
    "svg",
    "template",
    "textarea",
    "title",
    "track",
    "video",
    "xmp",
];

/// Removes from pasted markup what could run in the page that gets it.
pub fn clean(document: &mut Document, fragment: NodeId) {
    let nodes: Vec<NodeId> = document.descendants(fragment).filter(|node| *node != fragment).collect();
    for node in nodes {
        if matches!(document.data(node), Some(NodeData::Comment(_))) {
            document.detach(node);
            continue;
        }
        let Some(element) = document.element(node) else { continue };
        if UNWANTED.contains(&element.name.to_ascii_lowercase().as_str()) {
            document.detach(node);
            continue;
        }
        let is_unwanted = |name: &str, value: &str| {
            let name = name.to_ascii_lowercase();
            let value: String =
                value.chars().filter(|c| !c.is_ascii_whitespace() && !c.is_control()).collect();
            let lower = value.to_ascii_lowercase();
            name.starts_with("on")
                || matches!(name.as_str(), "srcdoc" | "formaction" | "autofocus" | "contenteditable" | "is")
                || lower.starts_with("javascript:")
                || lower.starts_with("vbscript:")
                || lower.starts_with("data:text/html")
                || matches!(name.as_str(), "from" | "to" | "by" | "values") && value.contains(':')
        };
        let names: Vec<_> =
            element.attributes.iter().filter(|a| is_unwanted(&a.name, &a.value)).cloned().collect();
        if let Some(element) = document.element_mut(node).filter(|_| !names.is_empty()) {
            element.attributes.retain(|attribute| !names.contains(attribute));
        }
    }
}

/// Cleans markup as this document would parse it, and writes it out again.
/// <https://w3c.github.io/clipboard-apis/#dom-clipboard-read>
pub fn clean_markup(cx: &mut Cx, markup: &str) -> JsResult<String> {
    if markup.is_empty() {
        return Ok(String::new());
    }
    let document = cx.window().document.get();
    let context = {
        let tree = cx.world.document.borrow();
        crate::dom::document::body(&tree, document).unwrap_or(document)
    };
    let fragment = parsing::parse_fragment(cx, context, markup, false)?;
    clean(&mut cx.world.document.borrow_mut(), fragment);
    let html = parsing::serialize_children(cx, fragment)?;
    cx.world.document.borrow_mut().remove(fragment);
    Ok(html)
}

pub const CLIPBOARD: Interface = interface("Clipboard").extends("EventTarget").secure().members(&[
    Async("read", 0, read),
    Async("readText", 0, read_text),
    Async("write", 1, write),
    Async("writeText", 1, write_text),
]);

/// `navigator.clipboard`
pub const OF_NAVIGATOR: Member =
    Secure(&Get("clipboard", |cx| cx.cached("clipboard", |cx| cx.create("Clipboard", ()))));
