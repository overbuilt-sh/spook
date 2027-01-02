//! <https://html.spec.whatwg.org/multipage/structured-data.html>

mod paths;
mod saved;

pub use paths::{DEEPEST, Found, MOST_KEYS};

use super::canvas::{self, pixels};
use super::policy;
use crate::crypto::CryptoKey;
use crate::cssom::geometry;
use crate::dom::exception::DomException;
use crate::fetch::blob::{self, Blob};
use crate::files;
use crate::wasm::ModuleState;
use crate::webcodecs::Media;
use crate::webidl::Cx;
use spook_js::{JsResult, JsString, ObjectId, PropertyKey, Shape, SharedMemory, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::vec::IntoIter;

/// A string that may go to another thread.
#[derive(Clone, Debug)]
pub enum Text {
    Latin1(Box<[u8]>),
    Utf16(Box<[u16]>),
}

impl From<JsString> for Text {
    fn from(text: JsString) -> Self {
        match text {
            JsString::Latin1(bytes) => Self::Latin1((&*bytes).into()),
            JsString::Utf16(units) => Self::Utf16((&*units).into()),
        }
    }
}

impl Text {
    pub fn make(&self) -> JsString {
        match self {
            Self::Latin1(bytes) => JsString::from_latin1(bytes),
            Self::Utf16(units) => JsString::from_units(units),
        }
    }
}

/// A value that no runtime holds.
#[derive(Clone, Debug)]
enum Part {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(Text),
    BigInt(String),
    /// The place of an object in `Stored::objects`.
    Object(usize),
}

#[derive(Clone, Debug)]
enum Object {
    Plain(Vec<(Text, Part)>),
    Array(u32, Vec<(Text, Part)>),
    /// A primitive in its object.
    Boxed(Part),
    Date(f64),
    RegExp(Text, Text),
    Map(Vec<(Part, Part)>),
    Set(Vec<Part>),
    Error {
        name: String,
        message: Option<Text>,
        cause: Option<Part>,
    },
    /// With how long it can become, if scripts can resize it.
    Buffer(Vec<u8>, Option<usize>),
    /// With the agent cluster that may have it.
    Shared(Arc<SharedMemory>, String),
    View {
        kind: &'static str,
        buffer: usize,
        offset: usize,
        length: Option<usize>,
    },
    Exception(DomException),
    Blob(Blob),
    /// Those in a `FileList`.
    Files(Vec<Blob>),
    Key(Arc<spook_crypto::Key>),
    /// A handle of a file or directory.
    File(files::Locator),
    Image(pixels::Pixels),
    Bitmap(canvas::Bitmap),
    Geometry(geometry::Stored),
    /// With the agent cluster that may have it.
    Media(Media, String),
    /// With the agent cluster that may have it.
    Module(ModuleState, String),
    /// An object that moves to the other side: its place in the list of those.
    Moved(usize),
    /// Not filled in yet.
    Open,
}

impl Object {
    /// Whether worklets do not know its interface.
    fn is_for_windows_and_workers(&self) -> bool {
        matches!(
            self,
            Self::Blob(_)
                | Self::Files(_)
                | Self::Key(_)
                | Self::File(_)
                | Self::Image(_)
                | Self::Bitmap(_)
                | Self::Geometry(_)
                | Self::Media(..)
        )
    }
}

/// A copy of values that does not depend on a runtime.
#[derive(Clone, Debug)]
pub struct Stored {
    root: Part,
    objects: Vec<Object>,
}

/// How many objects one copy may have.
const MOST: usize = 1 << 20;

/// Copies a value. Objects in `moved` are not copied but move along.
pub fn store(cx: &mut Cx, value: Value, moved: &[Value]) -> JsResult<Stored> {
    let writer = Writer { known: HashMap::new(), objects: Vec::new(), work: Vec::new(), for_storage: false };
    writer.store(cx, value, moved)
}

/// Copies a value that may outlive the page.
/// <https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializeforstorage>
pub fn store_for_storage(cx: &mut Cx, value: Value) -> JsResult<Stored> {
    let writer = Writer { known: HashMap::new(), objects: Vec::new(), work: Vec::new(), for_storage: true };
    writer.store(cx, value, &[])
}

/// Which windows and workers can share memory with this one.
/// <https://tc39.es/ecma262/#sec-agent-clusters>
pub fn cluster(cx: &Cx) -> String {
    let origin = &cx.window().origin;
    let site = url::Url::parse(&origin.ascii_serialization()).ok().and_then(|url| spook_net::site(&url));
    let site = match site {
        Some(_) if crate::window::is_keyed(cx) => origin.ascii_serialization(),
        Some(site) => site,
        None => format!("{origin:?}"),
    };
    // Shared workers are on their own.
    if cx.world.inside().is_some_and(|inside| inside.is_shared) {
        return format!("{site} {:p}", std::sync::Arc::as_ptr(&cx.world.post));
    }
    site
}

struct Writer {
    known: HashMap<ObjectId, usize>,
    objects: Vec<Object>,
    work: Vec<Work>,
    for_storage: bool,
}

/// Resume the parent only after the child has been serialized. This keeps
/// getter side effects and errors in specification order without recursion.
enum Work {
    Open(ObjectId, usize),
    Properties(ObjectId, usize, IntoIter<Key>),
    Map(usize, IntoIter<(Value, Value)>),
    MapValue(usize, Part, Value),
    Set(usize, IntoIter<Value>),
}

/// A getter can delete a later property and release its interned name.
/// Keep the text alive across script calls, without formatting array indices.
enum Key {
    Index(u32),
    Name(JsString),
}

impl Writer {
    fn store(mut self, cx: &mut Cx, value: Value, moved: &[Value]) -> JsResult<Stored> {
        for (index, value) in moved.iter().enumerate() {
            if let Value::Object(object) = value
                && !matches!(cx.vm.shape(*object), Shape::ArrayBuffer)
            {
                self.known.insert(*object, self.objects.len());
                self.objects.push(Object::Moved(index));
            }
        }
        let root = self.part(cx, value)?;
        while let Some(work) = self.work.pop() {
            self.visit(cx, work)?;
        }
        Ok(Stored { root, objects: self.objects })
    }

    fn visit(&mut self, cx: &mut Cx, work: Work) -> JsResult<()> {
        match work {
            Work::Open(object, at) => {
                let stored = self.object(cx, object, at)?;
                self.objects[at] = stored;
            }
            Work::Properties(object, at, mut keys) => {
                // Enumerability was captured up front. A previous getter may
                // have deleted a key, in which case never read its prototype.
                let key = keys.find_map(|key| {
                    let key = match key {
                        Key::Index(index) => PropertyKey::Index(index),
                        Key::Name(name) => cx.vm.js_key(&name),
                    };
                    cx.vm.plain_property(object, key).map(|_| key)
                });
                let Some(key) = key else { return Ok(()) };
                self.work.push(Work::Properties(object, at, keys));
                let name = cx.vm.key_name(key);
                let value = cx.vm.get(object, key)?;
                let part = self.part(cx, value)?;
                let (Object::Plain(properties) | Object::Array(_, properties)) = &mut self.objects[at] else {
                    unreachable!()
                };
                properties.push((name.into(), part));
            }
            Work::Map(at, mut entries) => {
                let Some((key, value)) = entries.next() else { return Ok(()) };
                self.work.push(Work::Map(at, entries));
                // Insert the value below any work queued to copy its key.
                let resume = self.work.len();
                let key = self.part(cx, key)?;
                self.work.insert(resume, Work::MapValue(at, key, value));
            }
            Work::MapValue(at, key, value) => {
                let value = self.part(cx, value)?;
                let Object::Map(pairs) = &mut self.objects[at] else { unreachable!() };
                pairs.push((key, value));
            }
            Work::Set(at, mut values) => {
                let Some(value) = values.next() else { return Ok(()) };
                self.work.push(Work::Set(at, values));
                let part = self.part(cx, value)?;
                let Object::Set(entries) = &mut self.objects[at] else { unreachable!() };
                entries.push(part);
            }
        }
        Ok(())
    }

    fn part(&mut self, cx: &mut Cx, value: Value) -> JsResult<Part> {
        Ok(match value {
            Value::Undefined | Value::Empty => Part::Undefined,
            Value::Null => Part::Null,
            Value::Bool(b) => Part::Bool(b),
            Value::Number(n) => Part::Number(n),
            Value::String(_) => Part::String(cx.vm.to_js_string(value)?.into()),
            Value::BigInt(_) => Part::BigInt(cx.vm.to_js_string(value)?.to_string()),
            Value::Symbol(_) => return cx.throw("DataCloneError", "Symbols cannot be cloned"),
            Value::Object(object) => {
                if let Some(at) = self.known.get(&object) {
                    return Ok(Part::Object(*at));
                }
                let at = self.objects.len();
                if at > MOST {
                    return cx.throw("DataCloneError", "The value has too many objects");
                }
                self.known.insert(object, at);
                self.objects.push(Object::Open);
                self.work.push(Work::Open(object, at));
                cx.hold(&[value]);
                Part::Object(at)
            }
        })
    }

    fn object(&mut self, cx: &mut Cx, object: ObjectId, at: usize) -> JsResult<Object> {
        let value = Value::Object(object);
        if cx.vm.is_function(value) {
            return cx.throw("DataCloneError", "Functions cannot be cloned");
        }
        if cx.vm.is_detached(value) {
            return cx.throw("DataCloneError", "Detached buffers and views cannot be cloned");
        }
        Ok(match cx.vm.shape(object) {
            Shape::Ordinary => Object::Plain(self.properties(cx, object, at)?),
            Shape::Array(length) => Object::Array(length, self.properties(cx, object, at)?),
            Shape::Boolean(b) => Object::Boxed(Part::Bool(b)),
            Shape::Number(n) => Object::Boxed(Part::Number(n)),
            Shape::String(value) | Shape::BigInt(value) => Object::Boxed(self.part(cx, value)?),
            Shape::Date(time) => Object::Date(time),
            Shape::RegExp(source, flags) => Object::RegExp(source.into(), flags.into()),
            Shape::Map(entries) => {
                // A getter in a key can clear the map before we visit its values.
                for &(key, value) in &entries {
                    cx.hold(&[key, value]);
                }
                self.work.push(Work::Map(at, entries.into_iter()));
                Object::Map(Vec::new())
            }
            Shape::Set(values) => {
                cx.hold(&values);
                self.work.push(Work::Set(at, values.into_iter()));
                Object::Set(Vec::new())
            }
            Shape::Error => {
                let key = cx.vm.key("name");
                let name = cx.vm.get(object, key)?;
                let name = if name.is_undefined() { "Error".to_owned() } else { cx.text(name)? };
                let key = cx.vm.key("message");
                let message = cx.vm.plain_property(object, key).map(|(value, _)| cx.vm.to_js_string(value));
                let message = message.transpose()?.map(Text::from);
                let key = cx.vm.key("cause");
                let cause = cx.vm.plain_property(object, key).map(|(value, _)| self.part(cx, value));
                Object::Error { name, message, cause: cause.transpose()? }
            }
            // <https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializeinternal>
            Shape::ArrayBuffer if value.as_object().is_some_and(|id| cx.vm.is_shared_buffer(id)) => {
                if self.for_storage || !crate::window::is_isolated(cx) {
                    return cx.throw("DataCloneError", "This page may not share memory");
                }
                // That of WebAssembly stays in one thread for now.
                let Some(memory) = cx.vm.shared_memory(value) else {
                    return cx.throw("DataCloneError", "This memory cannot be shared");
                };
                Object::Shared(memory, cluster(cx))
            }
            Shape::ArrayBuffer => {
                let bytes = cx.vm.buffer_source_bytes(value).unwrap_or_default();
                Object::Buffer(bytes, cx.vm.max_length_of(object))
            }
            Shape::View(..) if cx.vm.is_out_of_bounds(object) => {
                return cx.throw("DataCloneError", "Views beyond the end of their buffer cannot be cloned");
            }
            Shape::View(kind, buffer, offset, length) => match self.part(cx, buffer.into())? {
                Part::Object(buffer) => Object::View { kind, buffer, offset, length },
                _ => Object::Open,
            },
            Shape::Host => {
                if let Some(exception) = cx.state_of::<DomException>(value) {
                    Object::Exception((*exception).clone())
                } else if let Some(blob) = cx.state_of::<Blob>(value) {
                    Object::Blob((*blob).clone())
                } else if let Some(files) = super::files::listed(cx, value) {
                    Object::Files(files)
                } else if let Some(key) = cx.state_of::<CryptoKey>(value) {
                    Object::Key(key.0.clone())
                } else if let Some(file) = files::locator(cx, value) {
                    Object::File(file)
                } else if let Some(pixels) = pixels::read(cx, value) {
                    Object::Image(pixels)
                } else if let Some(bitmap) = canvas::bitmap_of(cx, value).filter(|bitmap| bitmap.is_clean) {
                    Object::Bitmap(bitmap)
                } else if let Some(stored) = geometry::store(cx, value) {
                    Object::Geometry(stored)
                } else if let Some(media) = Media::of(cx, value)? {
                    if self.for_storage {
                        return cx.throw("DataCloneError", "Pictures and sound of codecs cannot be stored");
                    }
                    Object::Media(media, cluster(cx))
                } else if let Some(module) = cx.state_of::<ModuleState>(value) {
                    // <https://webassembly.github.io/spec/web-api/#serialization>
                    if self.for_storage {
                        return cx.throw("DataCloneError", "WebAssembly modules cannot be stored");
                    }
                    Object::Module((*module).clone(), cluster(cx))
                } else {
                    return cx.throw("DataCloneError", "This object cannot be cloned");
                }
            }
            Shape::Other => return cx.throw("DataCloneError", "This object cannot be cloned"),
        })
    }

    fn properties(&mut self, cx: &mut Cx, object: ObjectId, at: usize) -> JsResult<Vec<(Text, Part)>> {
        let mut keys = Vec::new();
        for key in cx.vm.own_keys(object)? {
            if !cx.vm.is_symbol(key)
                && cx.vm.plain_property(object, key).is_some_and(|(_, flags)| flags.enumerable())
            {
                keys.push(match key {
                    PropertyKey::Index(index) => Key::Index(index),
                    PropertyKey::Atom(_) => Key::Name(cx.vm.key_name(key)),
                });
            }
        }
        self.work.push(Work::Properties(object, at, keys.into_iter()));
        Ok(Vec::new())
    }
}

/// Makes the values again, in the current realm. Null if that fails.
pub fn load(cx: &mut Cx, stored: &Stored) -> JsResult {
    load_with(cx, stored, &[])
}

pub fn load_with(cx: &mut Cx, stored: &Stored, moved: &[Value]) -> JsResult {
    // First every object, then what is in them, as they may form circles.
    let mut made: Vec<Value> = Vec::with_capacity(stored.objects.len());
    let construct = |cx: &mut Cx, name: &str, arguments: &[Value]| {
        let constructor = cx.vm.builtin(name)?;
        cx.vm.construct_object(constructor, arguments)
    };
    let is_worklet = cx.world.is_worklet();
    for object in &stored.objects {
        if is_worklet && object.is_for_windows_and_workers() {
            return cx.throw("DataCloneError", "Worklets do not have this kind of object");
        }
        let value = match object {
            Object::Plain(_) => cx.vm.new_object().into(),
            Object::Array(length, _) => {
                let array = cx.vm.new_array(Vec::new());
                let key = cx.vm.key("length");
                cx.vm.set(array, key, (*length).into())?;
                array.into()
            }
            Object::Boxed(part) => {
                let value = primitive(cx, part)?;
                cx.vm.to_object(value)?.into()
            }
            Object::Date(time) => construct(cx, "Date", &[(*time).into()])?,
            Object::RegExp(source, flags) => {
                let arguments = [source, flags].map(|text| cx.vm.new_js_string(text.make()));
                construct(cx, "RegExp", &arguments)?
            }
            Object::Map(_) => construct(cx, "Map", &[])?,
            Object::Set(_) => construct(cx, "Set", &[])?,
            Object::Error { name, message, .. } => {
                let error = cx.vm.new_error_named(name, "");
                let key = cx.vm.key("message");
                match message {
                    Some(message) => {
                        let message = cx.vm.new_js_string(message.make());
                        cx.vm.define_value(error, key, message, spook_js::Flags::HIDDEN);
                    }
                    None => _ = cx.vm.delete(error, key)?,
                }
                error.into()
            }
            Object::Buffer(bytes, max_length) => {
                let buffer = new_buffer(cx, bytes.clone())?;
                if let (Value::Object(buffer), Some(max_length)) = (buffer, max_length) {
                    cx.vm.make_resizable(buffer, *max_length);
                }
                buffer
            }
            Object::View { .. } | Object::Open => Value::Null,
            Object::Exception(exception) => exception.clone().make(cx)?,
            Object::Blob(data) => blob::object(cx, data.clone())?,
            Object::Files(files) => {
                let mut list = Vec::with_capacity(files.len());
                for file in files {
                    let file = blob::object(cx, file.clone())?;
                    cx.hold(&[file]);
                    list.push(file);
                }
                super::files::list_with(cx, list)?
            }
            Object::Key(key) => key_object(cx, key)?,
            Object::File(file) => files::restore(cx, file)?,
            Object::Image(pixels) => pixels::image(cx, pixels.clone())?,
            Object::Bitmap(bitmap) => canvas::bitmap_object(cx, bitmap.clone())?,
            Object::Geometry(stored) => geometry::load(cx, stored)?,
            Object::Media(media, home) => media.clone().open(cx, home)?,
            Object::Shared(memory, home) => {
                if *home != cluster(cx) {
                    return cx.throw("DataCloneError", "Memory cannot be shared with other sites");
                }
                cx.vm.new_shared_array_buffer(memory.clone()).into()
            }
            Object::Module(module, home) => {
                if *home != cluster(cx) || !policy::allows_wasm(cx) {
                    return cx.throw("DataCloneError", "WebAssembly modules cannot go this far");
                }
                cx.create("Module", module.clone())?
            }
            Object::Moved(index) => moved.get(*index).copied().unwrap_or(Value::Null),
        };
        cx.hold(&[value]);
        made.push(value);
    }
    for (at, object) in stored.objects.iter().enumerate() {
        if let Object::View { kind, buffer, offset, length } = object {
            let mut arguments = vec![made[*buffer], (*offset).into()];
            arguments.extend(length.map(Value::from));
            made[at] = construct(cx, kind, &arguments)?;
            cx.hold(&[made[at]]);
        }
    }
    let value_of = |cx: &mut Cx, part: &Part| match part {
        Part::Object(at) => Ok(made[*at]),
        other => primitive(cx, other),
    };
    for (at, object) in stored.objects.iter().enumerate() {
        let Value::Object(target) = made[at] else { continue };
        match object {
            Object::Plain(properties) | Object::Array(_, properties) => {
                for (name, part) in properties {
                    let value = value_of(cx, part)?;
                    let name = cx.vm.new_js_string(name.make());
                    let key = cx.vm.to_property_key(name)?;
                    cx.vm.define_value(target, key, value, spook_js::Flags::ALL);
                }
            }
            Object::Error { cause: Some(cause), .. } => {
                let (key, value) = (cx.vm.key("cause"), value_of(cx, cause)?);
                cx.vm.define_value(target, key, value, spook_js::Flags::HIDDEN);
            }
            Object::Map(entries) => {
                let set = cx.vm.builtin("Map.prototype.set")?;
                for (key, value) in entries {
                    let pair = [value_of(cx, key)?, value_of(cx, value)?];
                    cx.vm.call(set, target.into(), &pair)?;
                }
            }
            Object::Set(values) => {
                let add = cx.vm.builtin("Set.prototype.add")?;
                for value in values {
                    let value = value_of(cx, value)?;
                    cx.vm.call(add, target.into(), &[value])?;
                }
            }
            _ => {}
        }
    }
    value_of(cx, &stored.root)
}

fn primitive(cx: &mut Cx, part: &Part) -> JsResult {
    Ok(match part {
        Part::Undefined => Value::Undefined,
        Part::Null | Part::Object(_) => Value::Null,
        Part::Bool(b) => (*b).into(),
        Part::Number(n) => (*n).into(),
        Part::String(text) => cx.vm.new_js_string(text.make()),
        Part::BigInt(digits) => {
            let digits = cx.vm.new_string(digits);
            let make = cx.vm.builtin("BigInt")?;
            cx.vm.call(make, Value::Undefined, &[digits])?
        }
    })
}

/// <https://w3c.github.io/webcrypto/#cryptokey-interface-clone>
fn key_object(cx: &mut Cx, key: &Arc<spook_crypto::Key>) -> JsResult {
    if !cx.window().is_secure {
        return cx.throw("DataCloneError", "Only secure pages can have keys");
    }
    cx.create("CryptoKey", CryptoKey(key.clone()))
}

/// An `ArrayBuffer` with these bytes.
pub fn new_buffer(cx: &mut Cx, bytes: Vec<u8>) -> JsResult {
    cx.vm.add_external_bytes(bytes.len());
    Ok(cx.vm.new_array_buffer(bytes).into())
}
