//! The files of a site: <https://fs.spec.whatwg.org/>

mod access;
mod iterator;
mod writable;

pub use access::ACCESS_HANDLE;
pub use writable::{WRITABLE_FILE_STREAM, Writing};

use crate::caches::ask;
use crate::fetch::blob::{self, Blob};
use crate::webidl::Member::{Async, AsyncPairs, Get, InDedicatedWorkers};
use crate::webidl::{Cx, Interface, State, interface};
use spook_databases::Error as Problem;
use spook_js::{JsResult, Value};
use spook_storage::{Fault, FilePath, Lock, Origin, Tree};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

/// What a handle says about where a file or directory is, or may be one day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locator {
    /// Whose it is.
    pub key: String,
    pub path: FilePath,
    pub is_directory: bool,
}

struct Handle(RefCell<Locator>);

impl State for Handle {}

pub fn locator(cx: &Cx, value: Value) -> Option<Locator> {
    Some(cx.state_of::<Handle>(value)?.0.borrow().clone())
}

fn object(cx: &mut Cx, locator: Locator) -> JsResult {
    let interface = if locator.is_directory { "FileSystemDirectoryHandle" } else { "FileSystemFileHandle" };
    cx.create(interface, Handle(RefCell::new(locator)))
}

/// <https://fs.spec.whatwg.org/#filesystemhandle>, "deserialization steps"
pub fn restore(cx: &mut Cx, locator: &Locator) -> JsResult {
    let window = cx.window();
    // The same origin inside of another site has other files.
    if !window.is_secure || window.storage_key().as_ref() != Some(&locator.key) {
        return cx.throw("DataCloneError", "These files belong to someone else");
    }
    object(cx, locator.clone())
}

/// `navigator.storage.getDirectory()`
pub fn root(cx: &mut Cx) -> JsResult {
    let Some(key) = cx.window().storage_key() else {
        return cx.throw("SecurityError", "This document has no origin to store anything for");
    };
    object(cx, Locator { key, path: FilePath::new(), is_directory: true })
}

fn throw<T>(cx: &mut Cx, fault: Fault) -> JsResult<T> {
    let (name, message) = match fault {
        Fault::Missing => ("NotFoundError", "There is no such file or directory"),
        Fault::Mismatch => ("TypeMismatchError", "There is something else with this name"),
        Fault::NotEmpty => ("InvalidModificationError", "The directory is not empty"),
        Fault::Locked => ("NoModificationAllowedError", "The file is open"),
        Fault::Quota => ("QuotaExceededError", "There is no more room"),
        Fault::Inside => ("InvalidModificationError", "A directory cannot be inside of itself"),
    };
    cx.throw(name, message)
}

type Files = Arc<Origin<Tree>>;

/// A promise for what `make` makes of the result of `work`.
fn work<T: Send + 'static>(
    cx: &mut Cx,
    key: &str,
    work: impl FnOnce(&mut Tree, &Files) -> Result<Result<T, Fault>, Problem> + Send + 'static,
    make: impl FnOnce(&mut Cx, T) -> JsResult + 'static,
) -> JsResult {
    let files = cx.view().stores().files.origin(key);
    let own = files.clone();
    ask(
        cx,
        &files,
        move |tree| work(tree, &own),
        move |cx, result| match result {
            Ok(result) => make(cx, result),
            Err(fault) => throw(cx, fault),
        },
    )
}

/// The handle that a method was called on, which has to be of this kind.
fn this(cx: &mut Cx, is_directory: bool) -> JsResult<Locator> {
    let locator = cx.state::<Handle>()?.0.borrow().clone();
    if locator.is_directory != is_directory {
        return cx.type_error("Illegal invocation");
    }
    Ok(locator)
}

/// A name that a file or directory may have.
/// <https://fs.spec.whatwg.org/#valid-file-name>
fn valid(cx: &mut Cx, name: String) -> JsResult<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return cx.type_error("A file or directory cannot have this name");
    }
    Ok(name)
}

fn enter(cx: &mut Cx, is_directory: bool) -> JsResult {
    let parent = this(cx, true)?;
    let name = cx.string(0)?;
    let options = cx.dict(1)?;
    let creates = cx.member_bool(options, "create")?;
    let name = valid(cx, name)?;
    let most = cx.view().stores().most_for_files(&parent.key);
    let mut child = Locator { is_directory, ..parent.clone() };
    child.path.push(name.clone());
    let (key, path) = (parent.key, parent.path);
    work(
        cx,
        &key,
        move |tree, _| tree.enter(&path, &name, is_directory, creates, most),
        |cx, ()| object(cx, child),
    )
}

fn get_file(cx: &mut Cx) -> JsResult {
    let Locator { key, path, .. } = this(cx, false)?;
    let name = path.last().cloned().unwrap_or_default();
    work(
        cx,
        &key,
        move |tree, _| tree.read(&path),
        |cx, (bytes, modified)| {
            let modified = modified.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis());
            let kind = spook_net::kind_of(&name).to_owned();
            blob::object(cx, Blob { bytes: bytes.into(), kind, name: Some(name), modified: modified as f64 })
        },
    )
}

/// The lock that the option `mode` asks for.
fn mode<const N: usize>(cx: &mut Cx, known: [(&'static str, Lock); N]) -> JsResult<(&'static str, Lock)> {
    let options = cx.dict(0)?;
    let Some(given) = cx.member_string(options, "mode")? else { return Ok(known[0]) };
    match known.into_iter().find(|(name, _)| *name == given) {
        Some(mode) => Ok(mode),
        None => cx.type_error(&format!("'{given}' is not one of the known values")),
    }
}

fn create_writable(cx: &mut Cx) -> JsResult {
    let Locator { key, path, .. } = this(cx, false)?;
    let options = cx.dict(0)?;
    let keeps = cx.member_bool(options, "keepExistingData")?;
    let (name, lock) = mode(cx, [("siloed", Lock::Siloed), ("exclusive", Lock::Exclusive)])?;
    let most = cx.view().stores().most_for_files(&key);
    work(
        cx,
        &key.clone(),
        move |tree, files| tree.open_for(files, &path, lock, keeps, most),
        move |cx, open| writable::create(cx, key, open, name),
    )
}

fn create_access_handle(cx: &mut Cx) -> JsResult {
    let Locator { key, path, .. } = this(cx, false)?;
    let modes =
        [("readwrite", Lock::ReadWrite), ("read-only", Lock::ReadOnly), ("readwrite-unsafe", Lock::Unsafe)];
    let (name, lock) = mode(cx, modes)?;
    work(
        cx,
        &key.clone(),
        move |tree, files| tree.open_for(files, &path, lock, true, u64::MAX),
        move |cx, open| access::create(cx, key, open, name),
    )
}

/// `move(name)`, `move(directory)` and `move(directory, name)`
fn move_to(cx: &mut Cx) -> JsResult {
    let handle = cx.state::<Handle>()?;
    let from = handle.0.borrow().clone();
    let (first, own) = (cx.arg(0), from.path.last().cloned());
    let (mut to, name) = match locator(cx, first) {
        Some(to) if to.is_directory => (to, if cx.has(1) { Some(cx.string(1)?) } else { own }),
        Some(_) => return cx.type_error("The first argument is not a directory"),
        None => {
            let name = cx.string(0)?;
            let mut parent = from.clone();
            parent.path.pop();
            (parent, Some(name))
        }
    };
    let name = valid(cx, name.unwrap_or_default())?;
    if to.key != from.key {
        return cx.throw("SecurityError", "The directory belongs to someone else");
    }
    let (parent, key, is_directory) = (to.path.clone(), from.key.clone(), from.is_directory);
    to.path.push(name.clone());
    to.is_directory = is_directory;
    work(
        cx,
        &key,
        move |tree, _| tree.move_entry(&from.path, is_directory, &parent, &name),
        move |_, ()| {
            *handle.0.borrow_mut() = to;
            Ok(Value::Undefined)
        },
    )
}

/// The option `recursive`.
fn is_deep(cx: &mut Cx, index: usize) -> JsResult<bool> {
    let options = cx.dict(index)?;
    cx.member_bool(options, "recursive")
}

pub const HANDLE: Interface = interface("FileSystemHandle").everywhere().secure().members(&[
    Get("kind", |cx| {
        let is_directory = cx.state::<Handle>()?.0.borrow().is_directory;
        cx.new_string(if is_directory { "directory" } else { "file" })
    }),
    Get("name", |cx| {
        let handle = cx.state::<Handle>()?;
        let name = handle.0.borrow().path.last().cloned();
        cx.new_string(&name.unwrap_or_default())
    }),
    Async("isSameEntry", 1, |cx| {
        let own = cx.state::<Handle>()?;
        match locator(cx, cx.arg(0)) {
            Some(other) => Ok((*own.0.borrow() == other).into()),
            None => cx.type_error("The argument is not a FileSystemHandle"),
        }
    }),
    Async("getUniqueId", 0, |cx| {
        let Locator { key, path, is_directory } = cx.state::<Handle>()?.0.borrow().clone();
        work(
            cx,
            &key,
            move |tree, _| tree.unique_id(&path, is_directory),
            |cx, id| {
                // The bits that say that this is a random UUID.
                let id = id & !(0xf << 76) & !(0x3 << 62) | 0x4 << 76 | 0x2 << 62;
                let digits = format!("{id:032x}");
                let parts = [&digits[..8], &digits[8..12], &digits[12..16], &digits[16..20], &digits[20..]];
                cx.new_string(&parts.join("-"))
            },
        )
    }),
    Async("move", 1, move_to),
    Async("remove", 0, |cx| {
        let Locator { key, path, is_directory } = cx.state::<Handle>()?.0.borrow().clone();
        let is_deep = is_deep(cx, 0)?;
        work(
            cx,
            &key,
            move |tree, _| tree.remove_entry(&path, Some(is_directory), is_deep),
            |_, ()| Ok(Value::Undefined),
        )
    }),
]);

pub const FILE_HANDLE: Interface =
    interface("FileSystemFileHandle").extends("FileSystemHandle").everywhere().secure().members(&[
        Async("getFile", 0, get_file),
        Async("createWritable", 0, create_writable),
        InDedicatedWorkers(&Async("createSyncAccessHandle", 0, create_access_handle)),
    ]);

pub const DIRECTORY_HANDLE: Interface =
    interface("FileSystemDirectoryHandle").extends("FileSystemHandle").everywhere().secure().members(&[
        Async("getFileHandle", 1, |cx| enter(cx, false)),
        Async("getDirectoryHandle", 1, |cx| enter(cx, true)),
        Async("removeEntry", 1, |cx| {
            let Locator { key, mut path, .. } = this(cx, true)?;
            let name = cx.string(0)?;
            let is_deep = is_deep(cx, 1)?;
            path.push(valid(cx, name)?);
            work(
                cx,
                &key,
                move |tree, _| tree.remove_entry(&path, None, is_deep),
                |_, ()| Ok(Value::Undefined),
            )
        }),
        Async("resolve", 1, |cx| {
            let own = this(cx, true)?;
            let Some(other) = locator(cx, cx.arg(0)) else {
                return cx.type_error("The argument is not a FileSystemHandle");
            };
            let inside = other.path.strip_prefix(own.path.as_slice());
            let Some(names) = inside.filter(|names| {
                // A file is not the directory that has its name.
                other.key == own.key && (!names.is_empty() || other.is_directory)
            }) else {
                return Ok(Value::Null);
            };
            let names = names.iter().map(|name| cx.vm.new_string(name)).collect();
            Ok(cx.vm.new_array(names).into())
        }),
        AsyncPairs(iterator::entries, iterator::keys, iterator::values),
    ]);
