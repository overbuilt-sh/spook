//! The clipboard of the system: <https://w3c.github.io/clipboard-apis/>.
//! Pages can use it after the user did something, and the host asks before one
//! gets to read what is there.

use crate::embedder::Clip;
use crate::fetch::blob::{self, Blob};
use crate::fetch::body;
use crate::jobs;
use crate::streams::{new_promise, react, reject};
use crate::webidl::Member::{self, Async, Get, Method, Secure, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::{Document, NodeData, NodeId};
use spook_js::{Error, JsResult, Tracer, Value};
use spook_net::MimeType;
use spook_net::policies::Feature;

const REFUSED: &str = "The user did nothing to ask for this, or a policy forbids it";

/// Whether a script may do it now.
///
/// A hidden page has no clipboard, and a frame of another site only has one
/// when the page around it says it may: <https://w3c.github.io/clipboard-apis/#security>.
fn may(cx: &Cx, feature: Feature) -> bool {
    !cx.world.embedder.is_hidden() && cx.window().user.is_active() && cx.policies().permits(feature, None)
}

/// Takes the text for a page, or nothing if it does not get any.
pub type Tell = Box<dyn FnOnce(Option<String>) + Send>;

fn read_text(cx: &mut Cx) -> JsResult {
    if !may(cx, Feature::CLIPBOARD_READ) {
        return cx.throw("NotAllowedError", REFUSED);
    }
    let promise = cx.vm.new_host_promise().into();
    let tell = jobs::expect(cx, vec![promise], |cx, values, text: Option<String>| {
        let result = match text {
            Some(text) => cx.new_string(&text),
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
        return cx.throw("NotAllowedError", REFUSED);
    }
    cx.world.embedder.copy(Clip { text, html: None });
    Ok(Value::Undefined)
}

/// Whether a script may do what copies or cuts.
pub fn can_write(cx: &Cx) -> bool {
    may(cx, Feature::CLIPBOARD_WRITE)
}

/// Puts texts into the clipboard, by their types.
pub fn put(cx: &mut Cx, items: Vec<(String, String)>) {
    let mut clip = Clip::default();
    for (kind, text) in items {
        match kind.as_str() {
            "text/plain" => clip.text = text,
            "text/html" => clip.html = Some(text),
            _ => {}
        }
    }
    cx.world.embedder.copy(clip);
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

/// One data format of an item: its type and a promise of a `Blob` or text.
struct Rep {
    kind: Kind,
    data: Value,
}

struct Item {
    reps: Vec<Rep>,
    types: Vec<String>,
    style: String,
}

impl State for Item {
    fn trace(&self, tracer: &mut Tracer) {
        self.reps.iter().for_each(|rep| tracer.value(rep.data));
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
        types.push(kind.name());
        reps.push(Rep { kind, data });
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
    cx.construct(Item { reps, types, style })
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
    let name = rep.kind.name();
    let promise = react(cx, rep.data, &[], move |cx, _, result| match result {
        Ok(value) => blob_of(cx, &name, value),
        Err(reason) => Err(Error::Exception(reason)),
    });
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

/// What is not taken over from other pages, as it does something or changes
/// how the rest of this one looks.
const UNWANTED: &[&str] = &[
    "applet", "base", "embed", "frame", "frameset", "iframe", "link", "meta", "noscript", "object", "script",
    "style", "template", "title",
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
            name.starts_with("on")
                || matches!(name.as_str(), "srcdoc" | "formaction" | "autofocus" | "contenteditable" | "is")
                || value.to_ascii_lowercase().starts_with("javascript:")
                || matches!(name.as_str(), "from" | "to" | "by" | "values") && value.contains(':')
        };
        let names: Vec<_> =
            element.attributes.iter().filter(|a| is_unwanted(&a.name, &a.value)).cloned().collect();
        if let Some(element) = document.element_mut(node).filter(|_| !names.is_empty()) {
            element.attributes.retain(|attribute| !names.contains(attribute));
        }
    }
}

pub const CLIPBOARD: Interface = interface("Clipboard")
    .extends("EventTarget")
    .secure()
    .members(&[Async("readText", 0, read_text), Async("writeText", 1, write_text)]);

/// `navigator.clipboard`
pub const OF_NAVIGATOR: Member =
    Secure(&Get("clipboard", |cx| cx.cached("clipboard", |cx| cx.create("Clipboard", ()))));
