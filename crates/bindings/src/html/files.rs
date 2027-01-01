//! Files that the user chose for `<input type=file>`:
//! <https://html.spec.whatwg.org/multipage/input.html#file-upload-state-(type=file)>

use super::activation::fire_input;
use crate::dom::events;
use crate::fetch::blob::{self, Blob};
use crate::webidl::Member::{ArrayLike, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::world::World;
use spook_dom::{Document, NodeId};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use spook_net::Contents;
use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::time::UNIX_EPOCH;

/// A control wants files, which the host answers with [`give`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileRequest {
    pub node: NodeId,
    /// Extensions with a dot, and MIME types, in lower case.
    pub accept: Vec<String>,
    pub is_multiple: bool,
}

/// A file from the user's disk.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ChosenFile {
    pub name: String,
    pub kind: String,
    /// Those on the disk are only read when a page wants them.
    pub bytes: Contents,
    /// In milliseconds since 1970.
    pub modified: f64,
}

/// Has the host ask the user, who has to have done something for that.
pub fn choose(cx: &mut Cx, node: NodeId) {
    if !cx.window().user.is_active() {
        return;
    }
    let request = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return };
        let accept = element.attr("accept").unwrap_or("").split(',');
        FileRequest {
            node,
            accept: accept.map(|a| a.trim().to_ascii_lowercase()).filter(|a| !a.is_empty()).collect(),
            is_multiple: is_multiple(&document, node),
        }
    };
    cx.world.embedder.choose_files(request);
}

impl ChosenFile {
    /// What is at a place on the disk now. That can also be a directory, which
    /// pages can look into if the user drops it.
    pub fn at(path: &Path) -> io::Result<Self> {
        let about = std::fs::metadata(path)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let kind = if about.is_dir() { "" } else { spook_net::kind_of_file(&name) }.to_owned();
        let modified = about.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        let modified = modified.map_or(0.0, |time| time.as_millis() as f64);
        Ok(Self { name, kind, bytes: Contents::file(path.to_owned(), &about), modified })
    }
}

impl From<ChosenFile> for Blob {
    fn from(file: ChosenFile) -> Self {
        Self { bytes: file.bytes, kind: file.kind, name: Some(file.name), modified: file.modified }
    }
}

/// Whether a node is a control for files that is there.
pub(super) fn is_control(document: &Document, node: NodeId) -> bool {
    document.is_connected(node)
        && document.element(node).is_some_and(|e| e.is_html("input") && e.input_type() == "file")
}

pub(super) fn is_multiple(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|e| e.attr("multiple").is_some())
}

/// Puts files into a control, after the user chose them. Without any, the user
/// changed nothing, which many pages wait for to go on.
pub fn give(vm: &mut Vm, world: &Rc<World>, node: NodeId, files: Vec<ChosenFile>) {
    if !is_control(&world.document.borrow(), node) {
        return;
    }
    world.task(vm, |cx| match files.is_empty() {
        true => _ = events::fire_at(cx, node, "cancel", true, false),
        false => put(cx, node, files.into_iter().map(Blob::from).collect()),
    });
}

pub(super) fn put(cx: &mut Cx, node: NodeId, files: Vec<Blob>) {
    let mut values = Vec::with_capacity(files.len());
    for file in files {
        let Ok(value) = blob::object(cx, file) else { return };
        cx.hold(&[value]);
        values.push(value);
    }
    let Ok(object) = cx.wrap(node) else { return };
    let Ok(list) = list_with(cx, values) else { return };
    assign(cx, node, object, list);
    fire_input(cx, node);
    events::fire_at(cx, node, "change", true, false);
}

/// The input's wrapper traces its list. A transfer can still change that list
/// after assignment; the reverse links update labels without rooting inputs.
#[derive(Default)]
struct FileList {
    files: RefCell<Vec<Value>>,
    controls: RefCell<HashSet<NodeId>>,
}

impl State for FileList {
    fn trace(&self, tracer: &mut Tracer) {
        self.files.borrow().iter().for_each(|file| tracer.value(*file));
    }
}

impl FileList {
    fn update_names(&self, cx: &Cx, node: NodeId) {
        let names =
            self.files.borrow().iter().filter_map(|v| cx.state_of::<Blob>(*v)?.name.clone()).collect();
        if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
            element.extra_mut().files = names;
        }
    }
}

fn cached(cx: &Cx, node: NodeId) -> Option<Value> {
    let object = cx.world.wrapper(node)?;
    let platform = cx.world.platform(cx.vm, object.into())?;
    platform.cache.borrow().iter().find(|(key, _)| *key == "files").map(|(_, value)| *value)
}

pub(super) fn selected(cx: &Cx, node: NodeId) -> Vec<Value> {
    cached(cx, node)
        .and_then(|list| cx.state_of::<FileList>(list))
        .map_or_else(Vec::new, |list| list.files.borrow().clone())
}

fn detach(cx: &Cx, node: NodeId) {
    let Some(object) = cx.world.wrapper(node) else { return };
    let Some(platform) = cx.world.platform(cx.vm, object.into()) else { return };
    platform.cache.retain(|(key, value)| {
        if *key != "files" {
            return true;
        }
        if let Some(list) = cx.state_of::<FileList>(*value) {
            list.controls.borrow_mut().remove(&node);
        }
        false
    });
}

fn assign(cx: &mut Cx, node: NodeId, object: Value, value: Value) {
    let Some(list) = cx.state_of::<FileList>(value) else { return };
    detach(cx, node);
    cx.set_cached_in(object, "files", value);
    list.controls.borrow_mut().insert(node);
    list.update_names(cx, node);
}

pub(super) fn clear(cx: &Cx, node: NodeId) {
    detach(cx, node);
    if let Some(extra) = cx.world.document.borrow_mut().element_mut(node).and_then(|e| e.extra.as_mut()) {
        extra.files = Box::default();
    }
}

/// Crossing into or out of filename mode resets the dirty value flag.
pub(super) fn type_changed(cx: &Cx, node: NodeId) {
    clear(cx, node);
    let mut document = cx.world.document.borrow_mut();
    if let Some(extra) = document.element_mut(node).and_then(|e| e.extra.as_mut()) {
        extra.value = None;
        extra.value_from_type = false;
        extra.user_edited = false;
        extra.selection = (0, 0);
        extra.selection_direction = Default::default();
        extra.composing = None;
    }
    cx.world.input.reset_edits(&document, node);
}

/// The files in a `FileList`.
pub(super) fn listed(cx: &Cx, value: Value) -> Option<Vec<Blob>> {
    let list = cx.state_of::<FileList>(value)?;
    let files = list.files.borrow();
    Some(files.iter().filter_map(|file| Some((*cx.state_of::<Blob>(*file)?).clone())).collect())
}

/// A list of `File` objects.
pub(super) fn list_with(cx: &mut Cx, files: Vec<Value>) -> JsResult {
    cx.create("FileList", FileList { files: RefCell::new(files), ..FileList::default() })
}

pub(super) fn change(cx: &Cx, value: Value, change: impl FnOnce(&mut Vec<Value>)) {
    let Some(list) = cx.state_of::<FileList>(value) else { return };
    change(&mut list.files.borrow_mut());
    list.controls.borrow_mut().retain(|node| {
        if cached(cx, *node) != Some(value) {
            return false;
        }
        list.update_names(cx, *node);
        true
    });
}

/// `input.files`
pub fn files(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let is_file = cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "file");
    if is_file { cx.cached("files", |cx| list_with(cx, Vec::new())) } else { Ok(Value::Null) }
}

/// `input.files = other.files`
pub fn set_files(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let value = cx.arg(0);
    if value.is_nullish() {
        return Ok(Value::Undefined);
    }
    if cx.state_of::<FileList>(value).is_none() {
        return cx.type_error("The selection must be a FileList");
    }
    let is_file = cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "file");
    if is_file {
        assign(cx, node, cx.this, value);
    }
    Ok(Value::Undefined)
}

/// What scripts see instead of the path, as some sites rely on one.
pub fn fake_path(cx: &Cx, node: NodeId) -> String {
    let document = cx.world.document.borrow();
    let first = document.element(node).and_then(|e| e.extra.as_ref()?.files.first().cloned());
    first.map(|name| format!("C:\\fakepath\\{name}")).unwrap_or_default()
}

pub const FILE_LIST: Interface = interface("FileList").everywhere().class(|| Rc::new(Indexed)).members(&[
    Get("length", |cx| Ok(cx.state::<FileList>()?.files.borrow().len().into())),
    Method("item", 1, |cx| {
        let index = cx.ulong(0)?;
        Ok(cx.state::<FileList>()?.files.borrow().get(index as usize).copied().unwrap_or(Value::Null))
    }),
    ArrayLike,
]);

struct Indexed;

fn list_of(vm: &mut Vm, object: ObjectId) -> Option<Rc<FileList>> {
    let world = world_of(vm)?;
    Cx::new(vm, &world).state_of::<FileList>(object.into())
}

impl HostClass for Indexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let file = list_of(vm, object).and_then(|list| list.files.borrow().get(index as usize).copied());
        Ok(file.map(|file| (file, Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0))))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let count = list_of(vm, object).map_or(0, |list| list.files.borrow().len());
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}
