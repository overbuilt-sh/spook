//! <https://xhr.spec.whatwg.org/#interface-formdata> and
//! <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-form-data-set>

use super::forms;
use crate::dom::{events, mutation};
use crate::fetch::blob::{self, Blob};
use crate::webidl::Member::{Iterable, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::NodeId;
use spook_encoding::Encoding;
use spook_js::{JsResult, Tracer, Value};
use spook_net::{Contents, ContentsBuilder};
use std::borrow::Cow;
use std::cell::RefCell;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone)]
pub enum Entry {
    Text(String),
    /// A `File` object.
    File(Value),
}

impl Entry {
    pub(super) fn trace(&self, tracer: &mut Tracer) {
        if let Self::File(file) = self {
            tracer.value(*file);
        }
    }
}

pub type Entries = Vec<(String, Entry)>;

pub struct FormData(pub RefCell<Entries>);

impl State for FormData {
    fn trace(&self, tracer: &mut Tracer) {
        for (_, entry) in self.0.borrow().iter() {
            entry.trace(tracer);
        }
    }
}

/// The second argument of `append` and `set`, with the file name after it.
fn entry_argument(cx: &mut Cx) -> JsResult<Entry> {
    let value = cx.arg(1);
    let Some(blob) = cx.state_of::<Blob>(value) else {
        if cx.arg_count() >= 3 {
            return cx.type_error("A filename requires a Blob or File");
        }
        return Ok(Entry::Text(cx.string(1)?));
    };
    if blob.name.is_some() && !cx.has(2) {
        return Ok(Entry::File(value));
    }
    let name = cx.string_or(2, "blob")?;
    let modified = if blob.name.is_some() { blob.modified } else { blob::modified_now() };
    Ok(Entry::File(blob::object(cx, Blob { name: Some(name), modified, ..(*blob).clone() })?))
}

/// The files, which have to be kept.
pub fn objects(entries: &Entries) -> Vec<Value> {
    let file = |(_, entry): &(String, Entry)| match entry {
        Entry::Text(_) => None,
        Entry::File(file) => Some(*file),
    };
    entries.iter().filter_map(file).collect()
}

fn value_of(cx: &mut Cx, entry: &Entry) -> Value {
    match entry {
        Entry::Text(text) => cx.vm.new_string(text),
        Entry::File(file) => *file,
    }
}

pub const FORM_DATA: Interface = interface("FormData")
    .everywhere()
    .constructor(0, |cx| {
        let submitter = cx.nullable_node(1)?;
        if submitter.is_some() && !cx.is(cx.arg(1), "HTMLElement") {
            return cx.type_error("The submitter must be an HTML element");
        }
        let entries = if cx.has(0) {
            let form = cx.node(0)?;
            if super::html_name(cx, form) != "form" {
                return cx.type_error("The argument is not a form");
            }
            forms::check_submitter(cx, form, submitter)?;
            match entry_list(cx, form, submitter, Encoding::Utf8) {
                Some(entries) => entries,
                None => return cx.throw("InvalidStateError", "The form is being read already"),
            }
        } else {
            Vec::new()
        };
        cx.construct(FormData(RefCell::new(entries)))
    })
    .members(&[
        Method("append", 2, |cx| {
            let (name, entry) = (cx.string(0)?, entry_argument(cx)?);
            cx.state::<FormData>()?.0.borrow_mut().push((name, entry));
            Ok(Value::Undefined)
        }),
        Method("delete", 1, |cx| {
            let name = cx.string(0)?;
            cx.state::<FormData>()?.0.borrow_mut().retain(|(n, _)| *n != name);
            Ok(Value::Undefined)
        }),
        Method("get", 1, |cx| {
            let name = cx.string(0)?;
            let found = cx.state::<FormData>()?.0.borrow().iter().find(|(n, _)| *n == name).cloned();
            Ok(found.map_or(Value::Null, |(_, entry)| value_of(cx, &entry)))
        }),
        Method("getAll", 1, |cx| {
            let name = cx.string(0)?;
            let entries = cx.state::<FormData>()?.0.borrow().clone();
            let values = entries.iter().filter(|(n, _)| *n == name).map(|(_, e)| value_of(cx, e)).collect();
            Ok(cx.vm.new_array(values).into())
        }),
        Method("has", 1, |cx| {
            let name = cx.string(0)?;
            Ok(cx.state::<FormData>()?.0.borrow().iter().any(|(n, _)| *n == name).into())
        }),
        Method("set", 2, |cx| {
            let (name, entry) = (cx.string(0)?, entry_argument(cx)?);
            let state = cx.state::<FormData>()?;
            let mut entries = state.0.borrow_mut();
            match entries.iter().position(|(n, _)| *n == name) {
                Some(at) => {
                    entries[at].1 = entry;
                    let mut index = 0;
                    entries.retain(|(n, _)| {
                        index += 1;
                        *n != name || index == at + 1
                    });
                }
                None => entries.push((name, entry)),
            }
            Ok(Value::Undefined)
        }),
        Iterable(|cx| {
            let entries = cx.state::<FormData>()?.0.borrow().clone();
            Ok(entries.iter().map(|(name, entry)| (cx.vm.new_string(name), value_of(cx, entry))).collect())
        }),
    ]);

/// What a form sends. `None` while its list is made already.
pub fn entry_list(
    cx: &mut Cx,
    form: NodeId,
    submitter: Option<NodeId>,
    charset: Encoding,
) -> Option<Entries> {
    if cx.world.input.collecting.borrow().contains(&form) {
        return None;
    }
    cx.world.input.collecting.borrow_mut().push(form);
    let entries = read(cx, form, submitter, charset);
    let object = cx.create("FormData", FormData(RefCell::new(entries))).unwrap_or_default();
    cx.hold(&[object]);
    if let Ok(target) = cx.wrap(form) {
        let event =
            events::create(cx, "FormDataEvent", "formdata", [true, false, false], &[("formData", object)]);
        events::dispatch(cx, target, event);
    }
    cx.world.input.collecting.borrow_mut().retain(|n| *n != form);
    let entries = cx.state_of::<FormData>(object).map(|data| data.0.borrow().clone());
    Some(entries.unwrap_or_default())
}

fn read(cx: &mut Cx, form: NodeId, submitter: Option<NodeId>, charset: Encoding) -> Entries {
    let mut entries = Vec::new();
    let controls = forms::listed_with_images(&cx.world.document.borrow(), form);
    for node in controls {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { continue };
        let in_list =
            document.ancestors(node).any(|n| document.element(n).is_some_and(|e| e.is_html("datalist")));
        if document.is_disabled(node) || in_list {
            continue;
        }
        let kind = if element.name == "input" { element.input_type() } else { element.name.as_str() };
        let is_button = matches!(kind, "submit" | "image" | "reset" | "button");
        if (is_button && submitter != Some(node))
            || (matches!(kind, "checkbox" | "radio") && !element.is_checked())
            || matches!(kind, "object" | "output" | "fieldset")
        {
            continue;
        }
        let name = element.attr("name").unwrap_or("").to_owned();
        if element.is_custom_control() {
            super::custom_elements::append_form_value(cx, node, name, &mut entries);
            continue;
        }
        if kind == "image" {
            let prefix = if name.is_empty() { String::new() } else { format!("{name}.") };
            let [x, y] = super::activation::selected_coordinate(cx, node);
            entries.push((format!("{prefix}x"), Entry::Text(x.to_string())));
            entries.push((format!("{prefix}y"), Entry::Text(y.to_string())));
            continue;
        }
        if name.is_empty() {
            continue;
        }
        // Read the control's HTML direction before wrapping its submission
        // copy. CSS direction and the form owner's direction are independent.
        let direction = element
            .attr("dirname")
            .filter(|key| !key.is_empty() && element.is_auto_directionality_control())
            .map(|key| {
                let dir = if document.is_rtl(node) { "rtl" } else { "ltr" };
                (key.to_owned(), Entry::Text(dir.to_owned()))
            });
        match kind {
            "select" => {
                for option in document.selected_options(node) {
                    if !document.is_disabled(option) {
                        entries.push((name.clone(), Entry::Text(forms::option_value(&document, option))));
                    }
                }
            }
            "checkbox" | "radio" => {
                let value = element.attr("value").unwrap_or("on").to_owned();
                entries.push((name, Entry::Text(value)));
            }
            "file" if element.extra.as_ref().is_some_and(|extra| !extra.files.is_empty()) => {
                drop(document);
                let files = super::files::selected(cx, node);
                cx.hold(&files);
                entries.extend(files.into_iter().map(|file| (name.clone(), Entry::File(file))));
            }
            "file" => {
                drop(document);
                let empty = Blob {
                    kind: "application/octet-stream".to_owned(),
                    name: Some(String::new()),
                    ..Blob::default()
                };
                if let Ok(file) = blob::object(cx, empty) {
                    cx.hold(&[file]);
                    entries.push((name, Entry::File(file)));
                }
            }
            "hidden" if name.eq_ignore_ascii_case("_charset_") => {
                entries.push((name, Entry::Text(charset.name().to_owned())));
            }
            _ => {
                let mut value = forms::value(&document, node);
                if kind == "textarea"
                    && element.attr("wrap").is_some_and(|wrap| wrap.eq_ignore_ascii_case("hard"))
                {
                    value = wrap_textarea(value, element.attr("cols"));
                }
                entries.push((name, Entry::Text(value)));
            }
        }
        entries.extend(direction);
    }
    entries
}

/// <https://html.spec.whatwg.org/multipage/form-elements.html#textarea-wrapping-transformation>
/// Count visible characters in the LF-normalized value without splitting a
/// combining sequence or a joined emoji, even in a one-column textarea.
fn wrap_textarea(value: String, cols: Option<&str>) -> String {
    let width = super::reflect::unsigned(cols).filter(|n| *n > 0).unwrap_or(20) as usize;
    if value.len() <= width {
        return value;
    }
    let mut wrapped = String::with_capacity(value.len());
    let mut column = 0;
    for cluster in value.graphemes(true) {
        if cluster == "\n" {
            column = 0;
        } else if column == width {
            wrapped.push('\n');
            column = 1;
        } else {
            column += 1;
        }
        wrapped.push_str(cluster);
    }
    wrapped
}

/// Entries as text only, files by their name.
fn pairs(cx: &Cx, entries: &Entries) -> Vec<(String, String)> {
    let text = |entry: &Entry| match entry {
        Entry::Text(text) => text.clone(),
        Entry::File(file) => cx.state_of::<Blob>(*file).and_then(|b| b.name.clone()).unwrap_or_default(),
    };
    let lines = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
    entries.iter().map(|(name, entry)| (lines(name), lines(&text(entry)))).collect()
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#picking-an-encoding-for-the-form>
pub fn charset_of(cx: &Cx, form: NodeId) -> Encoding {
    let encoding = match mutation::attr(cx, form, "accept-charset") {
        Some(labels) => labels.split_ascii_whitespace().find_map(Encoding::from_label).unwrap_or_default(),
        None => cx.world.info(form).encoding.get(),
    };
    encoding.for_output()
}

/// Characters that the encoding does not have become references.
fn encode(encoding: Encoding, text: &str) -> Vec<u8> {
    let replace = &mut |c: char, out: &mut Vec<u8>| out.extend(format!("&#{};", u32::from(c)).bytes());
    spook_encoding::encode(encoding, text, replace)
}

pub fn to_query(cx: &Cx, entries: &Entries, encoding: Encoding) -> String {
    let pairs = pairs(cx, entries);
    let encode: &dyn Fn(&str) -> Cow<'_, [u8]> = &|text| Cow::Owned(encode(encoding, text));
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.encoding_override(Some(encode)).extend_pairs(pairs).finish()
}

pub fn to_plain_text(cx: &Cx, entries: &Entries, encoding: Encoding) -> Vec<u8> {
    let lines = pairs(cx, entries).into_iter().map(|(name, value)| format!("{name}={value}\r\n"));
    encode(encoding, &lines.collect::<String>())
}

/// The mail-as-body steps use UTF-8 and the URL path percent-encode set.
pub fn mail_text(cx: &Cx, entries: &Entries) -> String {
    let mut body = String::new();
    for byte in to_plain_text(cx, entries, Encoding::Utf8) {
        if !(0x21..=0x7e).contains(&byte) || b"\"#<>?^`{}".contains(&byte) {
            body.push_str(&format!("%{byte:02X}"));
        } else {
            body.push(char::from(byte));
        }
    }
    body
}

// Escape bytes after encoding: even a non-ASCII character can produce 0x22.
fn multipart_name(body: &mut Vec<u8>, encoding: Encoding, name: &str) {
    for byte in encode(encoding, name) {
        match byte {
            b'\n' => body.extend(b"%0A"),
            b'\r' => body.extend(b"%0D"),
            b'"' => body.extend(b"%22"),
            _ => body.push(byte),
        }
    }
}

/// The body for `multipart/form-data` and what separates its parts:
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#multipart/form-data-encoding-algorithm>
pub fn to_multipart(cx: &mut Cx, entries: &Entries, encoding: Encoding) -> (Contents, String) {
    let mut random = [0; 12];
    // Without random numbers it is only easier to guess.
    _ = getrandom::fill(&mut random);
    let boundary: String = "----SpookFormBoundary"
        .chars()
        .chain(random.iter().flat_map(|b| format!("{b:02x}").into_bytes()).map(char::from))
        .collect();
    let lines = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
    let mut whole = ContentsBuilder::default();
    for (name, entry) in entries {
        let body = whole.bytes();
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"").bytes());
        multipart_name(body, encoding, &lines(name));
        body.push(b'"');
        match entry {
            Entry::Text(text) => body.extend(encode(encoding, &format!("\r\n\r\n{}", lines(text)))),
            Entry::File(file) => {
                let Some(blob) = cx.state_of::<Blob>(*file) else { continue };
                let kind = if blob.kind.is_empty() { "application/octet-stream" } else { &blob.kind };
                body.extend(b"; filename=\"");
                multipart_name(body, encoding, blob.name.as_deref().unwrap_or("blob"));
                body.extend(format!("\"\r\nContent-Type: {kind}\r\n\r\n").bytes());
                whole.add(&blob.bytes);
            }
        }
        whole.bytes().extend(b"\r\n");
    }
    whole.bytes().extend(format!("--{boundary}--\r\n").bytes());
    (whole.finish(), boundary)
}

/// Whether an element's `enctype` or `formenctype` is this one.
pub fn encoding_of(cx: &Cx, form: NodeId, submitter: Option<NodeId>) -> String {
    let own = submitter.and_then(|n| mutation::attr(cx, n, "formenctype"));
    own.or_else(|| mutation::attr(cx, form, "enctype")).unwrap_or_default().to_ascii_lowercase()
}
