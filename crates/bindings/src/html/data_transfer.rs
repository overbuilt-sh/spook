//! What is copied, pasted or dragged, as pages see it:
//! <https://html.spec.whatwg.org/multipage/dnd.html#the-datatransfer-interface>

use super::entries;
use super::files;
use super::input::Carried;
use crate::fetch::blob::{self, Blob};
use crate::webidl::Member::{ArrayLike, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_dom::NodeId;
use spook_js::{Error, Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// One thing in it.
enum Entry {
    /// A text and its type.
    Text(String, String),
    File(Value),
}

/// The store owns the data; the script-facing item observes it weakly.
/// Removing an entry disables precisely that item, even for duplicate files.
struct Stored {
    data: Entry,
    item: Cell<Option<Value>>,
}

impl Stored {
    fn new(data: Entry) -> Rc<Self> {
        Rc::new(Self { data, item: Cell::new(None) })
    }

    fn object(self: &Rc<Self>, cx: &mut Cx, transfer: Value) -> JsResult {
        if let Some(item) = self.item.get() {
            return Ok(item);
        }
        let item = cx.create("DataTransferItem", Item { entry: Rc::downgrade(self), transfer })?;
        self.item.set(Some(item));
        Ok(item)
    }
}

/// What a script may do with it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Change,
    Read,
    /// It only says what types there are, while something is dragged around.
    Kinds,
    /// The event for it is over.
    None,
}

struct Transfer {
    entries: RefCell<Vec<Rc<Stored>>>,
    file_list: Cell<Option<Value>>,
    types: Cell<Option<Value>>,
    access: Cell<Access>,
    drop_effect: RefCell<String>,
    effect_allowed: RefCell<String>,
    /// The element that shows what is dragged, and where the mouse is in it.
    image: Cell<Option<(Value, [f64; 2])>>,
}

impl State for Transfer {
    fn trace(&self, tracer: &mut Tracer) {
        if let Some((element, _)) = self.image.get() {
            tracer.value(element);
        }
        if let Some(list) = self.file_list.get() {
            tracer.value(list);
        }
        if let Some(types) = self.types.get() {
            tracer.value(types);
        }
        for entry in self.entries.borrow().iter() {
            if let Entry::File(file) = entry.data {
                tracer.value(file);
            }
            if let Some(item) = entry.item.get() {
                tracer.value(item);
            }
        }
    }
}

impl Transfer {
    fn new(entries: Vec<Rc<Stored>>, access: Access) -> Self {
        Self {
            entries: RefCell::new(entries),
            file_list: Cell::new(None),
            types: Cell::new(None),
            access: Cell::new(access),
            drop_effect: RefCell::new("none".to_owned()),
            effect_allowed: RefCell::new("none".to_owned()),
            image: Cell::new(None),
        }
    }

    fn text(&self, kind: &str) -> Option<String> {
        self.entries.borrow().iter().find_map(|entry| match &entry.data {
            Entry::Text(known, text) if known == kind => Some(text.clone()),
            _ => None,
        })
    }

    fn files(&self) -> Vec<Value> {
        if matches!(self.access.get(), Access::Kinds | Access::None) {
            return Vec::new();
        }
        self.entries
            .borrow()
            .iter()
            .filter_map(|entry| match entry.data {
                Entry::File(file) => Some(file),
                Entry::Text(..) => None,
            })
            .collect()
    }

    fn clear(&self, cx: &Cx) {
        if self.entries.borrow().is_empty() {
            return;
        }
        self.entries.borrow_mut().clear();
        self.types.set(None);
        if let Some(list) = self.file_list.get() {
            files::change(cx, list, Vec::clear);
        }
    }
}

/// Makes a `DataTransfer` of texts by their types, for an event.
pub fn new(cx: &mut Cx, can_change: bool, items: &[(String, String)]) -> Value {
    let entries =
        items.iter().map(|(kind, text)| Stored::new(Entry::Text(kind.clone(), text.clone()))).collect();
    let access = if can_change { Access::Change } else { Access::Read };
    let transfer = Transfer::new(entries, access);
    transfer.effect_allowed.replace("uninitialized".to_owned());
    cx.create("DataTransfer", transfer).unwrap_or_default()
}

pub fn add_files(cx: &mut Cx, object: Value, files: &[Blob]) {
    let Some(transfer) = cx.state_of::<Transfer>(object) else { return };
    for file in files {
        if let Ok(file) = blob::object(cx, file.clone()) {
            transfer.entries.borrow_mut().push(Stored::new(Entry::File(file)));
        }
    }
}

/// The same as [`new`] for what is dragged, with what may happen to it and what would.
pub fn for_drag(
    cx: &mut Cx,
    access: Access,
    Carried { items, files, allowed }: Carried,
    effect: &str,
) -> Value {
    let object = new(cx, false, items);
    cx.hold(&[object]);
    if access == Access::Read {
        add_files(cx, object, files);
    } else {
        // Nobody can open them yet, and what is in them can be large.
        let empty = |file: &Blob| Blob { bytes: Blob::default().bytes, ..file.clone() };
        add_files(cx, object, &files.iter().map(empty).collect::<Vec<_>>());
    }
    if let Some(transfer) = cx.state_of::<Transfer>(object) {
        transfer.access.set(access);
        transfer.effect_allowed.replace(allowed.to_owned());
        transfer.drop_effect.replace(effect.to_owned());
    }
    object
}

/// What a page says may happen to it, and what would.
pub fn effects(cx: &Cx, transfer: Value) -> (String, String) {
    let Some(transfer) = cx.state_of::<Transfer>(transfer) else { return Default::default() };
    (transfer.effect_allowed.borrow().clone(), transfer.drop_effect.borrow().clone())
}

/// The element that a page wants to show for what is dragged, and where the mouse
/// is in it.
pub fn image(cx: &Cx, transfer: Value) -> Option<(NodeId, [f64; 2])> {
    let (element, at) = cx.state_of::<Transfer>(transfer)?.image.get()?;
    Some((cx.node_of(element)?, at))
}

/// <https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-setdragimage>
fn set_drag_image(cx: &mut Cx) -> JsResult {
    let node = cx.node(0)?;
    if cx.world.document.borrow().element(node).is_none() {
        return cx.type_error("The argument is not an Element");
    }
    let at = [cx.long(1)?, cx.long(2)?].map(f64::from);
    let transfer = cx.state::<Transfer>()?;
    if transfer.access.get() == Access::Change {
        transfer.image.set(Some((cx.arg(0), at)));
    }
    Ok(Value::Undefined)
}

/// Ends what scripts can do with it, as its event is over.
pub fn close(cx: &Cx, transfer: Value) {
    if let Some(transfer) = cx.state_of::<Transfer>(transfer) {
        transfer.access.set(Access::None);
        transfer.image.set(None);
        transfer.clear(cx);
    }
}

/// The texts that a page put there.
pub fn items(cx: &Cx, transfer: Value) -> Vec<(String, String)> {
    let Some(transfer) = cx.state_of::<Transfer>(transfer) else { return Vec::new() };
    let entries = transfer.entries.borrow();
    let texts = entries.iter().filter_map(|entry| match &entry.data {
        Entry::Text(kind, text) => Some((kind.clone(), text.clone())),
        Entry::File(_) => None,
    });
    texts.collect()
}

fn format(cx: &mut Cx, index: usize) -> JsResult<(String, bool)> {
    let format = cx.string(index)?.trim_ascii().to_ascii_lowercase();
    Ok(match format.as_str() {
        "text" => ("text/plain".to_owned(), false),
        "url" => ("text/uri-list".to_owned(), true),
        _ => (format, false),
    })
}

fn get_data(cx: &mut Cx) -> JsResult {
    let transfer = cx.state::<Transfer>()?;
    let (kind, is_address) = format(cx, 0)?;
    if transfer.access.get() == Access::Kinds {
        return cx.new_string("");
    }
    // Preserve an explicit parameterized format. A clipboard may also
    // advertise just the underlying text format, without the charset.
    let text = transfer
        .text(&kind)
        .or_else(|| {
            let (essence, _) = kind.split_once(';')?;
            essence.starts_with("text/").then(|| transfer.text(essence.trim_ascii_end()))?
        })
        .unwrap_or_default();
    if is_address {
        let first = text.lines().find(|line| !line.is_empty() && !line.starts_with('#')).unwrap_or_default();
        return cx.new_string(first);
    }
    cx.new_string(&text)
}

fn is_text(entry: &Stored, kind: &str) -> bool {
    matches!(&entry.data, Entry::Text(known, _) if known == kind)
}

fn set_data(cx: &mut Cx) -> JsResult {
    let transfer = cx.state::<Transfer>()?;
    let ((kind, _), text) = (format(cx, 0)?, cx.string(1)?);
    if transfer.access.get() == Access::Change {
        let mut entries = transfer.entries.borrow_mut();
        entries.retain(|entry| !is_text(entry, &kind));
        entries.push(Stored::new(Entry::Text(kind, text)));
        transfer.types.set(None);
    }
    Ok(Value::Undefined)
}

fn clear_data(cx: &mut Cx) -> JsResult {
    let transfer = cx.state::<Transfer>()?;
    let kind = if cx.has(0) { Some(format(cx, 0)?.0) } else { None };
    if transfer.access.get() == Access::Change {
        let mut entries = transfer.entries.borrow_mut();
        let before = entries.len();
        entries.retain(|entry| match &kind {
            Some(kind) => !is_text(entry, kind),
            None => matches!(entry.data, Entry::File(_)),
        });
        if entries.len() != before {
            transfer.types.set(None);
        }
    }
    Ok(Value::Undefined)
}

fn types(cx: &mut Cx) -> JsResult {
    let transfer = cx.state::<Transfer>()?;
    if let Some(types) = transfer.types.get() {
        return Ok(types);
    }
    let mut types = Vec::new();
    let mut files = false;
    for entry in transfer.entries.borrow().iter() {
        match &entry.data {
            Entry::Text(kind, _) => types.push(cx.vm.new_string(kind)),
            Entry::File(_) => files = true,
        }
    }
    if files {
        types.push(cx.vm.new_string("Files"));
    }
    let array = cx.vm.new_array(types);
    cx.freeze(array)?;
    transfer.types.set(Some(array.into()));
    Ok(array.into())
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
        Method("setDragImage", 3, set_drag_image),
    ]);

/// `items` of a `DataTransfer`.
struct ItemList(Value);

impl State for ItemList {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

struct Item {
    entry: Weak<Stored>,
    transfer: Value,
}

impl State for Item {
    fn trace(&self, tracer: &mut Tracer) {
        if self.entry.strong_count() > 0 {
            tracer.value(self.transfer);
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
    let entry = Stored::new(entry);
    transfer.entries.borrow_mut().push(entry.clone());
    transfer.types.set(None);
    if let Entry::File(file) = entry.data
        && let Some(list) = transfer.file_list.get()
    {
        files::change(cx, list, |files| files.push(file));
    }
    let transfer = cx.state::<ItemList>()?.0;
    entry.object(cx, transfer)
}

pub const DATA_TRANSFER_ITEM_LIST: Interface =
    interface("DataTransferItemList").class(|| Rc::new(Indexed)).members(&[
        Get("length", |cx| Ok(transfer_of(cx)?.entries.borrow().len().into())),
        Method("add", 1, add),
        Method("remove", 1, |cx| {
            let (transfer, index) = (transfer_of(cx)?, cx.ulong(0)? as usize);
            if transfer.access.get() != Access::Change {
                return cx.throw("InvalidStateError", "This cannot be changed");
            }
            let mut entries = transfer.entries.borrow_mut();
            if index >= entries.len() {
                return Ok(Value::Undefined);
            }
            transfer.types.set(None);
            if let Entry::File(_) = entries.remove(index).data
                && let Some(list) = transfer.file_list.get()
            {
                let at = entries[..index].iter().filter(|entry| matches!(entry.data, Entry::File(_))).count();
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

fn list_of(vm: &mut Vm, object: ObjectId) -> Option<(Value, Rc<Transfer>)> {
    let world = world_of(vm)?;
    let cx = Cx::new(vm, &world);
    let transfer = cx.state_of::<ItemList>(object.into())?.0;
    Some((transfer, cx.state_of::<Transfer>(transfer)?))
}

impl HostClass for Indexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some((transfer, store)) = list_of(vm, object) else { return Ok(None) };
        let Some(entry) = store.entries.borrow().get(index as usize).cloned() else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let item = entry.object(&mut Cx::new(vm, &world), transfer)?;
        Ok(Some((item, Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0))))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let count = list_of(vm, object).map_or(0, |(_, store)| store.entries.borrow().len());
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}

pub const DATA_TRANSFER_ITEM: Interface = interface("DataTransferItem").members(&[
    Get("kind", |cx| {
        let item = cx.state::<Item>()?;
        let kind = match item.entry.upgrade().as_deref().map(|entry| &entry.data) {
            None => "",
            Some(Entry::Text(..)) => "string",
            Some(Entry::File(_)) => "file",
        };
        cx.new_string(kind)
    }),
    Get("type", |cx| {
        let item = cx.state::<Item>()?;
        let kind = match item.entry.upgrade().as_deref().map(|entry| &entry.data) {
            None => String::new(),
            Some(Entry::Text(kind, _)) => kind.clone(),
            Some(Entry::File(file)) => {
                cx.state_of::<Blob>(*file).map(|file| file.kind.to_string()).unwrap_or_default()
            }
        };
        cx.new_string(&kind)
    }),
    Method("getAsString", 1, |cx| {
        let (item, callback) = (cx.state::<Item>()?, cx.arg(0));
        // Without an entry, nothing keeps the rest of it either.
        if let Some(entry) = item.entry.upgrade()
            && cx.state_of::<Transfer>(item.transfer).is_some_and(|t| t.access.get() != Access::Kinds)
            && let Entry::Text(_, text) = &entry.data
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
    Method("webkitGetAsEntry", 0, |cx| {
        let item = cx.state::<Item>()?;
        let entry = item.entry.upgrade().zip(cx.state_of::<Transfer>(item.transfer));
        let Some((entry, transfer)) = entry else { return Ok(Value::Null) };
        let Entry::File(own) = entry.data else { return Ok(Value::Null) };
        // There are none while the files are only dragged around.
        let files = transfer.files();
        let Some(index) = files.iter().position(|file| *file == own) else { return Ok(Value::Null) };
        let files =
            files.into_iter().filter_map(|file| cx.state_of::<Blob>(file).map(|file| (*file).clone()));
        let files: Vec<_> = files.collect();
        entries::entry(cx, files, index)
    }),
    Method("getAsFile", 0, |cx| {
        let item = cx.state::<Item>()?;
        let is_readable =
            cx.state_of::<Transfer>(item.transfer).is_some_and(|t| t.access.get() != Access::Kinds);
        Ok(match item.entry.upgrade().as_deref().map(|entry| &entry.data) {
            Some(Entry::File(file)) if is_readable => *file,
            _ => Value::Null,
        })
    }),
]);
