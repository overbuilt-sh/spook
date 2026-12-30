//! What is copied, pasted or dragged, as pages see it:
//! <https://html.spec.whatwg.org/multipage/dnd.html#the-datatransfer-interface>

use super::files;
use crate::fetch::blob::Blob;
use crate::webidl::Member::{ArrayLike, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_js::{Error, Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// One thing in it.
#[derive(Clone)]
enum Entry {
    /// A text and its type.
    Text(String, String),
    File(Value),
}

/// What a script may do with it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Change,
    Read,
    /// The event for it is over.
    None,
}

struct Transfer {
    entries: RefCell<Vec<Entry>>,
    file_list: Cell<Option<Value>>,
    access: Cell<Access>,
    drop_effect: RefCell<String>,
    effect_allowed: RefCell<String>,
}

impl State for Transfer {
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(list) = self.file_list.get() {
            tracer.value(list);
        }
        for entry in self.entries.borrow().iter() {
            if let Entry::File(file) = entry {
                tracer.value(*file);
            }
        }
    }
}

impl Transfer {
    fn new(entries: Vec<Entry>, access: Access) -> Self {
        Self {
            entries: RefCell::new(entries),
            file_list: Cell::new(None),
            access: Cell::new(access),
            drop_effect: RefCell::new("none".to_owned()),
            effect_allowed: RefCell::new("none".to_owned()),
        }
    }

    fn seen(&self) -> Vec<Entry> {
        if self.access.get() == Access::None { Vec::new() } else { self.entries.borrow().clone() }
    }

    fn text(&self, kind: &str) -> Option<String> {
        self.seen().into_iter().find_map(|entry| match entry {
            Entry::Text(known, text) if known == kind => Some(text),
            _ => None,
        })
    }

    fn files(&self) -> Vec<Value> {
        if self.access.get() == Access::None {
            return Vec::new();
        }
        self.entries
            .borrow()
            .iter()
            .filter_map(|entry| match entry {
                Entry::File(file) => Some(*file),
                Entry::Text(..) => None,
            })
            .collect()
    }

    fn clear(&self, cx: &Cx) {
        self.entries.borrow_mut().clear();
        if let Some(list) = self.file_list.get() {
            files::change(cx, list, Vec::clear);
        }
    }
}

/// Makes a `DataTransfer` of texts by their types, for an event.
pub fn new(cx: &mut Cx, can_change: bool, items: &[(String, String)]) -> Value {
    let entries = items.iter().map(|(kind, text)| Entry::Text(kind.clone(), text.clone())).collect();
    let access = if can_change { Access::Change } else { Access::Read };
    let transfer = Transfer::new(entries, access);
    transfer.effect_allowed.replace("uninitialized".to_owned());
    cx.create("DataTransfer", transfer).unwrap_or_default()
}

/// Ends what scripts can do with it, as its event is over.
pub fn close(cx: &Cx, transfer: Value) {
    if let Some(transfer) = cx.state_of::<Transfer>(transfer) {
        transfer.access.set(Access::None);
        transfer.clear(cx);
    }
}

/// The texts that a page put there.
pub fn items(cx: &Cx, transfer: Value) -> Vec<(String, String)> {
    let Some(transfer) = cx.state_of::<Transfer>(transfer) else { return Vec::new() };
    let texts = transfer.entries.borrow().clone().into_iter().filter_map(|entry| match entry {
        Entry::Text(kind, text) => Some((kind, text)),
        Entry::File(_) => None,
    });
    texts.collect()
}

fn format(cx: &mut Cx, index: usize) -> JsResult<(String, bool)> {
    let format = cx.string(index)?.to_ascii_lowercase();
    Ok(match format.as_str() {
        "text" => ("text/plain".to_owned(), false),
        "url" => ("text/uri-list".to_owned(), true),
        _ => (format, false),
    })
}

fn get_data(cx: &mut Cx) -> JsResult {
    let transfer = cx.state::<Transfer>()?;
    let (kind, is_address) = format(cx, 0)?;
    let text = transfer.text(&kind).unwrap_or_default();
    if is_address {
        let first = text.lines().find(|line| !line.starts_with('#')).unwrap_or_default();
        return cx.new_string(first);
    }
    cx.new_string(&text)
}

fn is_text(entry: &Entry, kind: &str) -> bool {
    matches!(entry, Entry::Text(known, _) if known == kind)
}

fn set_data(cx: &mut Cx) -> JsResult {
    let transfer = cx.state::<Transfer>()?;
    let ((kind, _), text) = (format(cx, 0)?, cx.string(1)?);
    if transfer.access.get() == Access::Change {
        let mut entries = transfer.entries.borrow_mut();
        entries.retain(|entry| !is_text(entry, &kind));
        entries.push(Entry::Text(kind, text));
    }
    Ok(Value::Undefined)
}

fn clear_data(cx: &mut Cx) -> JsResult {
    let transfer = cx.state::<Transfer>()?;
    let kind = if cx.has(0) { Some(format(cx, 0)?.0) } else { None };
    if transfer.access.get() == Access::Change {
        transfer.entries.borrow_mut().retain(|entry| match &kind {
            Some(kind) => !is_text(entry, kind),
            None => matches!(entry, Entry::File(_)),
        });
    }
    Ok(Value::Undefined)
}

fn types(cx: &mut Cx) -> JsResult {
    let transfer = cx.state::<Transfer>()?;
    let mut types: Vec<String> = Vec::new();
    for entry in transfer.seen() {
        if let Entry::Text(kind, _) = entry {
            types.push(kind);
        }
    }
    if !transfer.files().is_empty() {
        types.push("Files".to_owned());
    }
    super::reflect::frozen_strings(cx, "types", types)
}

/// Sets a word if it is one of those that are known.
fn set_word(cx: &mut Cx, words: &[&str], place: fn(&Transfer) -> &RefCell<String>) -> JsResult {
    let (transfer, word) = (cx.state::<Transfer>()?, cx.string(0)?);
    if words.contains(&word.as_str()) {
        place(&transfer).replace(word);
    }
    Ok(Value::Undefined)
}

pub const DATA_TRANSFER: Interface = interface("DataTransfer")
    .constructor(0, |cx| cx.construct(Transfer::new(Vec::new(), Access::Change)))
    .members(&[
        Attr(
            "dropEffect",
            |cx| {
                let effect = cx.state::<Transfer>()?.drop_effect.borrow().clone();
                cx.new_string(&effect)
            },
            |cx| set_word(cx, &["none", "copy", "link", "move"], |transfer| &transfer.drop_effect),
        ),
        Attr(
            "effectAllowed",
            |cx| {
                let effect = cx.state::<Transfer>()?.effect_allowed.borrow().clone();
                cx.new_string(&effect)
            },
            |cx| {
                const WORDS: &[&str] = &[
                    "none",
                    "copy",
                    "copyLink",
                    "copyMove",
                    "link",
                    "linkMove",
                    "move",
                    "all",
                    "uninitialized",
                ];
                set_word(cx, WORDS, |transfer| &transfer.effect_allowed)
            },
        ),
        Get("items", |cx| {
            let transfer = cx.this;
            cx.cached("items", |cx| cx.create("DataTransferItemList", ItemList(transfer)))
        }),
        Get("types", types),
        Get("files", |cx| {
            let transfer = cx.state::<Transfer>()?;
            if let Some(list) = transfer.file_list.get() {
                return Ok(list);
            }
            let list = files::list_with(cx, transfer.files())?;
            transfer.file_list.set(Some(list));
            Ok(list)
        }),
        Method("getData", 1, get_data),
        Method("setData", 2, set_data),
        Method("clearData", 0, clear_data),
        // Nothing can be dragged out of a page yet.
        Method("setDragImage", 3, |_| Ok(Value::Undefined)),
    ]);

/// `items` of a `DataTransfer`.
struct ItemList(Value);

impl State for ItemList {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

struct Item {
    entry: Entry,
    transfer: Value,
}

impl State for Item {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.transfer);
        if let Entry::File(file) = self.entry {
            tracer.value(file);
        }
    }
}

fn transfer_of(cx: &mut Cx) -> JsResult<Rc<Transfer>> {
    let list = cx.state::<ItemList>()?;
    match cx.state_of::<Transfer>(list.0) {
        Some(transfer) => Ok(transfer),
        None => cx.throw("InvalidStateError", "This list belongs to nothing"),
    }
}

fn add(cx: &mut Cx) -> JsResult {
    let transfer = transfer_of(cx)?;
    let entry = if cx.arg_count() == 1 {
        if !cx.is(cx.arg(0), "File") {
            return cx.type_error("A single argument must be a File");
        }
        Entry::File(cx.arg(0))
    } else {
        let (text, kind) = (cx.string(0)?, cx.string(1)?.to_ascii_lowercase());
        Entry::Text(kind, text)
    };
    if transfer.access.get() != Access::Change {
        return Ok(Value::Null);
    }
    if let Entry::Text(kind, _) = &entry
        && transfer.entries.borrow().iter().any(|known| is_text(known, kind))
    {
        return cx.throw("NotSupportedError", "There is a text of this type already");
    }
    transfer.entries.borrow_mut().push(entry.clone());
    if let Entry::File(file) = entry
        && let Some(list) = transfer.file_list.get()
    {
        files::change(cx, list, |files| files.push(file));
    }
    let transfer = cx.state::<ItemList>()?.0;
    cx.create("DataTransferItem", Item { entry, transfer })
}

pub const DATA_TRANSFER_ITEM_LIST: Interface =
    interface("DataTransferItemList").class(|| Rc::new(Indexed)).members(&[
        Get("length", |cx| Ok(transfer_of(cx)?.seen().len().into())),
        Method("add", 1, add),
        Method("remove", 1, |cx| {
            let (transfer, index) = (transfer_of(cx)?, cx.ulong(0)? as usize);
            if transfer.access.get() != Access::Change {
                return cx.throw("InvalidStateError", "This cannot be changed");
            }
            let mut entries = transfer.entries.borrow_mut();
            if index < entries.len()
                && let Entry::File(_) = entries.remove(index)
                && let Some(list) = transfer.file_list.get()
            {
                let at = entries[..index].iter().filter(|entry| matches!(entry, Entry::File(_))).count();
                files::change(cx, list, |files| {
                    files.remove(at);
                });
            }
            Ok(Value::Undefined)
        }),
        Method("clear", 0, |cx| {
            let transfer = transfer_of(cx)?;
            if transfer.access.get() == Access::Change {
                transfer.clear(cx);
            }
            Ok(Value::Undefined)
        }),
        ArrayLike,
    ]);

struct Indexed;

fn list_of(vm: &mut Vm, object: ObjectId) -> Option<(Value, Vec<Entry>)> {
    let world = world_of(vm)?;
    let cx = Cx::new(vm, &world);
    let transfer = cx.state_of::<ItemList>(object.into())?.0;
    Some((transfer, cx.state_of::<Transfer>(transfer)?.seen()))
}

impl HostClass for Indexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some((transfer, entries)) = list_of(vm, object) else { return Ok(None) };
        let Some(entry) = entries.get(index as usize).cloned() else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let item = Cx::new(vm, &world).create("DataTransferItem", Item { entry, transfer })?;
        Ok(Some((item, Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0))))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let count = list_of(vm, object).map_or(0, |(_, entries)| entries.len());
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}

/// Whether the event for it is not over yet.
fn is_open(cx: &Cx, item: &Item) -> bool {
    cx.state_of::<Transfer>(item.transfer).is_some_and(|transfer| transfer.access.get() != Access::None)
}

pub const DATA_TRANSFER_ITEM: Interface = interface("DataTransferItem").members(&[
    Get("kind", |cx| {
        let item = cx.state::<Item>()?;
        let kind = match &item.entry {
            _ if !is_open(cx, &item) => "",
            Entry::Text(..) => "string",
            Entry::File(_) => "file",
        };
        cx.new_string(kind)
    }),
    Get("type", |cx| {
        let item = cx.state::<Item>()?;
        let kind = match &item.entry {
            _ if !is_open(cx, &item) => String::new(),
            Entry::Text(kind, _) => kind.clone(),
            Entry::File(file) => {
                cx.state_of::<Blob>(*file).map(|file| file.kind.to_string()).unwrap_or_default()
            }
        };
        cx.new_string(&kind)
    }),
    Method("getAsString", 1, |cx| {
        let (item, callback) = (cx.state::<Item>()?, cx.arg(0));
        if let Entry::Text(_, text) = &item.entry
            && is_open(cx, &item)
            && callback.as_object().is_some()
        {
            let text = cx.vm.new_string(text);
            cx.queue(vec![callback, text], |cx, values| {
                if let Err(Error::Exception(error)) = cx.vm.call(values[0], Value::Undefined, &[values[1]]) {
                    cx.report(error);
                }
            });
        }
        Ok(Value::Undefined)
    }),
    Method("getAsFile", 0, |cx| {
        let item = cx.state::<Item>()?;
        Ok(match item.entry {
            Entry::File(file) if is_open(cx, &item) => file,
            _ => Value::Null,
        })
    }),
]);
