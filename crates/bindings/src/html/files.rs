//! Files that the user chose for `<input type=file>`:
//! <https://html.spec.whatwg.org/multipage/input.html#file-upload-state-(type=file)>

use super::activation::fire_input;
use crate::dom::events;
use crate::fetch::blob::{self, Blob};
use crate::webidl::Member::{ArrayLike, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::world::World;
use spook_dom::NodeId;
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::rc::Rc;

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
    #[serde(with = "spook_net::wire::vec")]
    pub bytes: Vec<u8>,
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
            is_multiple: element.attr("multiple").is_some(),
        }
    };
    cx.world.embedder.choose_files(request);
}

/// Puts files into a control, after the user chose them.
pub fn give(vm: &mut Vm, world: &Rc<World>, node: NodeId, files: Vec<ChosenFile>) {
    let is_file = |world: &World| {
        let document = world.document.borrow();
        document.is_connected(node)
            && document.element(node).is_some_and(|e| e.is_html("input") && e.input_type() == "file")
    };
    if !is_file(world) {
        return;
    }
    world.task(vm, |cx| {
        let new = |file: ChosenFile| Blob {
            bytes: file.bytes.into(),
            kind: file.kind,
            name: Some(file.name),
            modified: file.modified,
        };
        set(cx, node, files.into_iter().map(new).collect());
        fire_input(cx, node);
        events::fire_at(cx, node, "change", true, false);
    });
}

pub fn set(cx: &mut Cx, node: NodeId, files: Vec<Blob>) {
    let names = files.iter().map(|file| file.name.clone().unwrap_or_default()).collect();
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().files = names;
    }
    if files.is_empty() {
        cx.world.input.files.borrow_mut().remove(&node);
    } else {
        cx.world.input.files.borrow_mut().insert(node, files);
    }
    if let Ok(object) = cx.wrap(node)
        && let Ok(list) = list(cx, node)
    {
        cx.set_cached_in(object, "files", list);
    }
}

pub fn of(cx: &Cx, node: NodeId) -> Vec<Blob> {
    cx.world.input.files.borrow().get(&node).cloned().unwrap_or_default()
}

struct FileList(Vec<Value>);

impl State for FileList {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|file| tracer.value(*file));
    }
}

fn list(cx: &mut Cx, node: NodeId) -> JsResult {
    let mut files = Vec::new();
    for file in of(cx, node) {
        let file = blob::object(cx, file)?;
        cx.hold(&[file]);
        files.push(file);
    }
    cx.create("FileList", FileList(files))
}

/// A list of `File` objects.
pub fn list_with(cx: &mut Cx, files: Vec<Value>) -> JsResult {
    cx.create("FileList", FileList(files))
}

/// `input.files`
pub fn files(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let is_file = cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "file");
    if is_file { cx.cached("files", |cx| list(cx, node)) } else { Ok(Value::Null) }
}

/// `input.files = other.files`
pub fn set_files(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let is_file = cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "file");
    if let Some(list) = cx.state_of::<FileList>(cx.arg(0)).filter(|_| is_file) {
        let files = list.0.iter().filter_map(|file| cx.state_of::<Blob>(*file));
        let files = files.map(|file| Blob::clone(&file)).collect();
        set(cx, node, files);
    }
    Ok(Value::Undefined)
}

/// What scripts see instead of the path, as some sites rely on one.
pub fn fake_path(cx: &Cx, node: NodeId) -> String {
    let document = cx.world.document.borrow();
    let first = document.element(node).and_then(|e| e.extra.as_ref()?.files.first().cloned());
    first.map(|name| format!("C:\\fakepath\\{name}")).unwrap_or_default()
}

pub const FILE_LIST: Interface = interface("FileList").class(|| Rc::new(Indexed)).members(&[
    Get("length", |cx| Ok(cx.state::<FileList>()?.0.len().into())),
    Method("item", 1, |cx| {
        let index = cx.ulong(0)?;
        Ok(cx.state::<FileList>()?.0.get(index as usize).copied().unwrap_or(Value::Null))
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
        let file = list_of(vm, object).and_then(|list| list.0.get(index as usize).copied());
        Ok(file.map(|file| (file, Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0))))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let count = list_of(vm, object).map_or(0, |list| list.0.len());
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}
