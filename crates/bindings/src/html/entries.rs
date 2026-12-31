//! Files and directories that the user drops, as a tree in which pages look
//! around: <https://wicg.github.io/entries-api/>

use super::files::ChosenFile;
use crate::fetch::blob::{self, Blob};
use crate::jobs;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, JsResult, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// How many entries scripts get at once, as in others.
const BATCH: usize = 100;

/// The name and the text of an exception.
type Failure = (&'static str, &'static str);

const NOT_FOUND: Failure = ("NotFoundError", "There is no such file or directory");
const WRONG_KIND: Failure = ("TypeMismatchError", "This is something else than what was asked for");
const READ_ONLY: Failure = ("SecurityError", "Nothing can be created here");
const UNREADABLE: Failure = ("NotReadableError", "This could not be read");
const BUSY: Failure = ("InvalidStateError", "The reader is busy");

/// Something in the tree, whether or not it is still there.
#[derive(Clone)]
struct Place {
    /// What was dropped together, which is what the topmost directory has.
    roots: Arc<[Blob]>,
    /// One of these, and the names from there on. Without, it is the topmost
    /// directory.
    at: Option<(usize, Vec<String>)>,
    is_directory: bool,
}

impl State for Place {}

enum Found {
    Directory,
    File(Blob),
}

/// The entry for one of the files that were dropped together.
pub(super) fn entry(cx: &mut Cx, files: Vec<Blob>, index: usize) -> JsResult {
    object(cx, Place::root(&files.into(), index))
}

fn object(cx: &mut Cx, place: Place) -> JsResult {
    cx.create(if place.is_directory { "FileSystemDirectoryEntry" } else { "FileSystemFileEntry" }, place)
}

fn root_name(root: &Blob) -> &str {
    root.name.as_deref().unwrap_or_default()
}

impl Place {
    fn top(roots: &Arc<[Blob]>) -> Self {
        Self { roots: roots.clone(), at: None, is_directory: true }
    }

    fn root(roots: &Arc<[Blob]>, index: usize) -> Self {
        let is_directory = roots[index].bytes.directory().is_some();
        Self { roots: roots.clone(), at: Some((index, Vec::new())), is_directory }
    }

    /// The names from the topmost directory to this.
    fn names(&self) -> Vec<&str> {
        let Some((root, rest)) = &self.at else { return Vec::new() };
        std::iter::once(root_name(&self.roots[*root])).chain(rest.iter().map(String::as_str)).collect()
    }

    fn parent(&self) -> Self {
        let mut at = self.at.clone();
        if at.as_mut().is_some_and(|(_, rest)| rest.pop().is_none()) {
            at = None;
        }
        Self { at, is_directory: true, ..self.clone() }
    }

    /// <https://wicg.github.io/entries-api/#resolve-a-relative-path>
    fn resolve(&self, path: &str) -> Option<Self> {
        let is_absolute = path.starts_with('/');
        let mut names = if is_absolute { Vec::new() } else { self.names() };
        let mut root = self.at.as_ref().map(|(root, _)| *root).filter(|_| !is_absolute);
        for name in path.split('/') {
            match name {
                "" | "." => {}
                ".." => _ = names.pop(),
                _ => {
                    names.push(name);
                    if names.len() == 1 {
                        root = self.roots.iter().position(|root| root_name(root) == name);
                    }
                }
            }
        }
        let at = match names.split_first() {
            Some((_, rest)) => Some((root?, rest.iter().map(|name| (*name).to_owned()).collect())),
            None => None,
        };
        Some(Self { at, ..self.clone() })
    }

    /// Where it is on the disk, if it is in a directory or one of those that were
    /// dropped. Links could lead to what the user did not mean to give away.
    fn on_disk(&self) -> Option<(PathBuf, Metadata)> {
        let (root, rest) = self.at.as_ref()?;
        let mut path = self.roots[*root].bytes.directory()?.to_owned();
        let mut about = fs::metadata(&path).ok()?;
        for name in rest {
            let mut parts = Path::new(name).components();
            if !matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) {
                return None;
            }
            path.push(name);
            about = fs::symlink_metadata(&path).ok()?;
            if about.is_symlink() {
                return None;
            }
        }
        Some((path, about))
    }

    /// What is there now. This waits for the disk.
    fn find(&self) -> Option<Found> {
        let Some((root, rest)) = &self.at else { return Some(Found::Directory) };
        let root = &self.roots[*root];
        if root.bytes.directory().is_none() {
            return rest.is_empty().then(|| Found::File(root.clone()));
        }
        let (path, about) = self.on_disk()?;
        if about.is_dir() {
            return Some(Found::Directory);
        }
        let file = about.is_file().then(|| ChosenFile::at(&path))?;
        Some(Found::File(file.ok()?.into()))
    }

    /// What is in this directory. This waits for the disk.
    fn list(&self) -> Result<VecDeque<Self>, Failure> {
        let Some((root, rest)) = &self.at else {
            return Ok((0..self.roots.len()).map(|index| Self::root(&self.roots, index)).collect());
        };
        let (path, _) = self.on_disk().ok_or(NOT_FOUND)?;
        let mut known = Vec::new();
        for entry in fs::read_dir(path).map_err(|_| UNREADABLE)? {
            let entry = entry.map_err(|_| UNREADABLE)?;
            let (Ok(name), Ok(kind)) = (entry.file_name().into_string(), entry.file_type()) else { continue };
            if kind.is_dir() || kind.is_file() {
                known.push((name, kind.is_dir()));
            }
        }
        known.sort();
        let place = |(name, is_directory)| {
            let names = rest.iter().cloned().chain([name]).collect();
            Self { roots: self.roots.clone(), at: Some((*root, names)), is_directory }
        };
        Ok(known.into_iter().map(place).collect())
    }
}

/// A callback that scripts may leave out.
fn callback(cx: &mut Cx, index: usize) -> JsResult {
    if cx.arg(index).is_nullish() { Ok(Value::Undefined) } else { cx.function(index) }
}

/// Calls the first of these with what there is, or the second one with the reason
/// why there is nothing.
fn answer(cx: &mut Cx, callbacks: &[Value], result: Result<JsResult, Failure>) {
    let (callback, value) = match result {
        Ok(value) => match cx.check(value) {
            Some(value) => (callbacks[0], value),
            None => return,
        },
        Err((name, text)) => (callbacks[1], cx.new_exception(name, text)),
    };
    if callback.is_undefined() {
        return;
    }
    if let Err(Error::Exception(error)) = cx.vm.call(callback, Value::Undefined, &[value]) {
        cx.report(error);
    }
}

fn get_parent(cx: &mut Cx) -> JsResult {
    let parent = cx.state::<Place>()?.parent();
    let callbacks = vec![callback(cx, 0)?, callback(cx, 1)?];
    cx.queue(callbacks, move |cx, values| {
        let parent = object(cx, parent);
        answer(cx, values, Ok(parent));
    });
    Ok(Value::Undefined)
}

/// `getFile` and `getDirectory`
fn enter(cx: &mut Cx, is_directory: bool) -> JsResult {
    let place = cx.state::<Place>()?;
    let path = if cx.arg(0).is_nullish() { String::new() } else { cx.string(0)? };
    let options = cx.dict(1)?;
    let creates = cx.member_bool(options, "create")?;
    let callbacks = vec![callback(cx, 2)?, callback(cx, 3)?];
    let target = if path.contains(['\0', '\\']) {
        Err(WRONG_KIND)
    } else if creates {
        Err(READ_ONLY)
    } else {
        place.resolve(&path).ok_or(NOT_FOUND)
    };
    let work = move || -> Result<Place, Failure> {
        let place = target?;
        match place.find().ok_or(NOT_FOUND)? {
            Found::Directory if is_directory => Ok(Place { is_directory, ..place }),
            Found::File(_) if !is_directory => Ok(Place { is_directory, ..place }),
            _ => Err(WRONG_KIND),
        }
    };
    jobs::start(cx, callbacks, work, |cx, values, result| {
        let result = result.unwrap_or(Err(UNREADABLE)).map(|place| object(cx, place));
        answer(cx, values, result);
    });
    Ok(Value::Undefined)
}

fn file(cx: &mut Cx) -> JsResult {
    let place = Place::clone(&*cx.state::<Place>()?);
    let callbacks = vec![cx.function(0)?, callback(cx, 1)?];
    let work = move || match place.find() {
        Some(Found::File(file)) => Ok(file),
        Some(Found::Directory) => Err(WRONG_KIND),
        None => Err(NOT_FOUND),
    };
    jobs::start(cx, callbacks, work, |cx, values, result| {
        let result = result.unwrap_or(Err(UNREADABLE)).map(|file| blob::object(cx, file));
        answer(cx, values, result);
    });
    Ok(Value::Undefined)
}

struct Reader {
    of: Place,
    /// What scripts did not get yet, once that was read.
    rest: RefCell<Option<VecDeque<Place>>>,
    is_reading: Cell<bool>,
}

impl State for Reader {}

/// <https://wicg.github.io/entries-api/#dom-filesystemdirectoryreader-readentries>
fn read_entries(cx: &mut Cx) -> JsResult {
    let (reader, this) = (cx.state::<Reader>()?, cx.this);
    let values = vec![cx.function(0)?, callback(cx, 1)?, this];
    if reader.is_reading.replace(true) {
        cx.queue(values, |cx, values| answer(cx, values, Err(BUSY)));
        return Ok(Value::Undefined);
    }
    if reader.rest.borrow().is_some() {
        cx.queue(values, |cx, values| hand_out(cx, values, Ok(())));
        return Ok(Value::Undefined);
    }
    let place = reader.of.clone();
    jobs::start(
        cx,
        values,
        move || place.list(),
        |cx, values, list| {
            let list = list.unwrap_or(Err(UNREADABLE));
            let list = list.map(|list| {
                if let Some(reader) = cx.state_of::<Reader>(values[2]) {
                    reader.rest.replace(Some(list));
                }
            });
            hand_out(cx, values, list);
        },
    );
    Ok(Value::Undefined)
}

/// Gives scripts some of what is left, or nothing at the end.
fn hand_out(cx: &mut Cx, values: &[Value], list: Result<(), Failure>) {
    let Some(reader) = cx.state_of::<Reader>(values[2]) else { return };
    reader.is_reading.set(false);
    let result = list.map(|()| -> JsResult {
        let some: Vec<Place> = match &mut *reader.rest.borrow_mut() {
            Some(rest) => rest.drain(..rest.len().min(BATCH)).collect(),
            None => Vec::new(),
        };
        let mut entries = Vec::with_capacity(some.len());
        for place in some {
            let entry = object(cx, place)?;
            cx.hold(&[entry]);
            entries.push(entry);
        }
        Ok(cx.vm.new_array(entries).into())
    });
    answer(cx, values, result);
}

/// Everything that was dropped together.
struct System(Arc<[Blob]>);

impl State for System {}

pub const FILE_SYSTEM: Interface = interface("FileSystem").members(&[
    // No other one can be reached from here.
    Get("name", |cx| {
        cx.state::<System>()?;
        cx.new_string("dropped")
    }),
    Get("root", |cx| {
        let top = Place::top(&cx.state::<System>()?.0);
        cx.cached("root", |cx| object(cx, top))
    }),
]);

pub const ENTRY: Interface = interface("FileSystemEntry").members(&[
    Get("isFile", |cx| Ok((!cx.state::<Place>()?.is_directory).into())),
    Get("isDirectory", |cx| Ok(cx.state::<Place>()?.is_directory.into())),
    Get("name", |cx| {
        let place = cx.state::<Place>()?;
        cx.new_string(place.names().last().copied().unwrap_or_default())
    }),
    Get("fullPath", |cx| {
        let place = cx.state::<Place>()?;
        cx.new_string(&format!("/{}", place.names().join("/")))
    }),
    Get("filesystem", |cx| {
        let roots = cx.state::<Place>()?.roots.clone();
        cx.cached("filesystem", |cx| cx.create("FileSystem", System(roots)))
    }),
    Method("getParent", 0, get_parent),
]);

pub const DIRECTORY_ENTRY: Interface =
    interface("FileSystemDirectoryEntry").extends("FileSystemEntry").members(&[
        Method("createReader", 0, |cx| {
            let of = Place::clone(&*cx.state::<Place>()?);
            let reader = Reader { of, rest: RefCell::default(), is_reading: Cell::default() };
            cx.create("FileSystemDirectoryReader", reader)
        }),
        Method("getFile", 0, |cx| enter(cx, false)),
        Method("getDirectory", 0, |cx| enter(cx, true)),
    ]);

pub const FILE_ENTRY: Interface =
    interface("FileSystemFileEntry").extends("FileSystemEntry").members(&[Method("file", 1, file)]);

pub const DIRECTORY_READER: Interface =
    interface("FileSystemDirectoryReader").members(&[Method("readEntries", 1, read_entries)]);
