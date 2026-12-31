use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use super::map::MapData;
use super::memory::Memory;
use super::shape::{Flags, ShapeId};
use super::{Atom, BigIntId, EnvironmentId, ObjectId, PropertyKey, Slots, StringId};
use crate::compiler::LazyCode;
use crate::hash::FastMap;
use crate::host::{HostClass, HostData};
use crate::regexp::Program;
use crate::string::JsString;
use crate::syntax::ast::MethodKind;
use crate::value::{Packed, Value};
use crate::vm::{NativeFunction, SavedFrame};

/// An element further than this from the others moves them all to a map, so
/// that holes never take much more memory than elements.
const MAX_GAP: usize = 256;

/// Properties whose key is an array index.
#[derive(Debug)]
pub enum Elements {
    /// Holes are empty. All elements share one set of flags.
    Dense(Vec<Packed>, Flags),
    Sparse(BTreeMap<u32, (Value, Flags)>),
}

impl Default for Elements {
    fn default() -> Self {
        Self::Dense(Vec::new(), Flags::ALL)
    }
}

impl Elements {
    pub fn from_vec(values: Vec<Packed>) -> Self {
        Self::Dense(values, Flags::ALL)
    }

    #[inline]
    pub fn get(&self, index: u32) -> Option<(Value, Flags)> {
        match self {
            Self::Dense(values, flags) => {
                values.get(index as usize).filter(|v| !v.is_empty()).map(|v| (v.get(), *flags))
            }
            Self::Sparse(map) => map.get(&index).copied(),
        }
    }

    /// Adds or replaces an element together with its flags.
    pub fn insert(&mut self, index: u32, value: Value, flags: Flags) {
        if let Self::Dense(values, dense_flags) = self {
            let at = index as usize;
            if (flags == *dense_flags || (values.is_empty() && !flags.is_accessor()))
                && at <= values.len() + MAX_GAP
            {
                *dense_flags = flags;
                if at >= values.len() {
                    values.resize(at, Packed::EMPTY);
                    values.push(value.into());
                } else {
                    values[at] = value.into();
                }
                return;
            }
        }
        self.sparse().insert(index, (value, flags));
    }

    /// Converts to the sparse form.
    pub fn sparse(&mut self) -> &mut BTreeMap<u32, (Value, Flags)> {
        if let Self::Dense(values, flags) = self {
            let flags = *flags;
            let present = values.iter().enumerate().filter(|(_, v)| !v.is_empty());
            let map = present.map(|(i, v)| (i as u32, (v.get(), flags))).collect();
            *self = Self::Sparse(map);
        }
        match self {
            Self::Sparse(map) => map,
            Self::Dense(..) => unreachable!("just converted"),
        }
    }

    pub fn remove(&mut self, index: u32) {
        match self {
            Self::Dense(values, _) => {
                if index as usize + 1 == values.len() {
                    values.pop();
                } else if let Some(value) = values.get_mut(index as usize) {
                    *value = Packed::EMPTY;
                }
            }
            Self::Sparse(map) => {
                map.remove(&index);
            }
        }
    }

    /// How many values the dense form has room for.
    pub fn dense_len(&self) -> usize {
        match self {
            Self::Dense(values, _) => values.len(),
            Self::Sparse(_) => 0,
        }
    }

    /// Present indices in ascending order.
    pub fn indices(&self) -> Vec<u32> {
        match self {
            Self::Dense(values, _) => {
                values.iter().enumerate().filter(|(_, v)| !v.is_empty()).map(|(i, _)| i as u32).collect()
            }
            Self::Sparse(map) => map.keys().copied().collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::Dense(values, _) => values.iter().all(|v| v.is_empty()),
            Self::Sparse(map) => map.is_empty(),
        }
    }
}

// Programs make millions of these.
const _: () = assert!(size_of::<Object>() <= 112);

#[derive(Debug)]
pub struct Object {
    pub shape: ShapeId,
    pub slots: Slots,
    pub elements: Elements,
    pub kind: Kind,
    pub extensible: bool,
    /// Some shape has this object as its prototype.
    pub is_prototype: bool,
    /// Scripts cannot give it another prototype.
    pub is_settled: bool,
}

impl Default for Object {
    fn default() -> Self {
        Self::new(ShapeId::DANGLING, Kind::Ordinary)
    }
}

impl Object {
    pub fn new(shape: ShapeId, kind: Kind) -> Self {
        Self {
            shape,
            slots: Slots::default(),
            elements: Elements::default(),
            kind,
            extensible: true,
            is_settled: false,
            is_prototype: false,
        }
    }

    /// Whether property lookups must go through the object's own rules, so that
    /// they cannot be cached.
    pub fn is_exotic(&self) -> bool {
        self.kind.is_exotic()
    }

    /// Whether names that are found are found as in any other object.
    pub fn has_usual_names(&self) -> bool {
        self.kind.rules() != Rules::Own
    }

    /// Whether nothing but index keys is special.
    pub fn has_only_usual_names(&self) -> bool {
        matches!(self.kind.rules(), Rules::Usual | Rules::OwnIndexes)
    }

    /// Whether it may still know names that are not found.
    pub fn answers_for_missing(&self) -> bool {
        self.kind.rules() == Rules::OwnMissing
    }

    pub fn is_callable(&self) -> bool {
        match &self.kind {
            Kind::Closure { .. } | Kind::Method { .. } | Kind::Native(_) | Kind::Bound(_) => true,
            Kind::Proxy(proxy) => proxy.callable,
            Kind::Host(host) => host.class.as_ref().is_some_and(|class| class.is_callable()),
            _ => false,
        }
    }
}

/// What an object is beyond its properties: its internal slots.
#[derive(Debug, Default)]
pub enum Kind {
    #[default]
    Ordinary,
    Array {
        length: u32,
        length_writable: bool,
    },
    /// Programs make these all the time, so they do without a box.
    Closure {
        realm: u32,
        code: Rc<LazyCode>,
        environment: Option<EnvironmentId>,
    },
    Method {
        realm: u32,
        code: Rc<LazyCode>,
        rest: Box<(Option<EnvironmentId>, Method)>,
    },
    Native(Box<Native>),
    Bound(Box<Bound>),
    /// With the functions that were running when it was made.
    Error(Rc<str>),
    Boolean(bool),
    Number(f64),
    String(StringId),
    Symbol(Atom),
    BigInt(BigIntId),
    Date(f64),
    RegExp(Box<RegExp>),
    Map(Box<MapData>),
    Set(Box<MapData>),
    WeakMap(Box<FastMap<WeakKey, Value>>),
    WeakSet(Box<FastMap<WeakKey, Value>>),
    WeakRef(Option<WeakKey>),
    FinalizationRegistry(Box<FinalizationRegistry>),
    Promise(Box<Promise>),
    Proxy(Proxy),
    Generator(Box<Coroutine>),
    ArrayBuffer(Box<Buffer>),
    TypedArray(Box<View>),
    DataView(Box<View>),
    /// Sloppy functions share parameters with `arguments`; others have no mapping.
    Arguments(Option<Box<MappedArguments>>),
    /// The getter and setter of one accessor property. Never visible to scripts.
    Accessor {
        get: Packed,
        set: Packed,
    },
    /// An imported variable. Never visible to scripts.
    Reference {
        environment: EnvironmentId,
        slot: u32,
    },
    Namespace(Box<Namespace>),
    ArrayIterator(Box<ArrayIterator>),
    StringIterator {
        string: StringId,
        position: usize,
    },
    MapIterator(MapIterator),
    RegExpStringIterator(Box<RegExpStringIterator>),
    ForIn(Box<ForIn>),
    /// An `Iterator.prototype` helper such as `map`.
    IteratorHelper(Box<IteratorHelper>),
    /// Wraps another iterator: its object and its `next` method.
    WrappedIterator {
        iterator: Packed,
        next: Packed,
    },
    AsyncFromSyncIterator {
        iterator: Packed,
        next: Packed,
    },
    DisposableStack(Box<DisposableStack>),
    /// What a class with decorators remembers. Never visible to scripts.
    Decorations(Box<Decorations>),
    /// An object of one of the constructors on `Intl`.
    Intl(Box<crate::intl::Object>),
    /// An object of one of the constructors on `Temporal`.
    Temporal(Box<crate::temporal::Object>),
    /// `JSON.rawJSON`
    RawJson,
    Host(Box<Host>),
}

impl Kind {
    #[inline(always)]
    pub fn closure(&self) -> Option<Closure<'_>> {
        match self {
            Self::Closure { realm, code, environment } => {
                let method = Method { home: None, instance_init: None };
                Some(Closure { code, environment: *environment, realm: *realm, method })
            }
            Self::Method { realm, code, rest } => {
                Some(Closure { code, environment: rest.0, realm: *realm, method: rest.1 })
            }
            _ => None,
        }
    }

    /// Changes what only some functions have.
    pub fn set_method(&mut self, change: impl FnOnce(&mut Method)) {
        if let Self::Closure { realm, code, environment } = self {
            let rest = Box::new((*environment, Method::default()));
            *self = Self::Method { realm: *realm, code: Rc::clone(code), rest };
        }
        if let Self::Method { rest, .. } = self {
            change(&mut rest.1);
        }
    }

    pub fn is_exotic(&self) -> bool {
        self.rules() != Rules::Usual
    }

    pub fn rules(&self) -> Rules {
        match self {
            Self::Proxy(_) | Self::Namespace(_) | Self::TypedArray(_) => Rules::Own,
            Self::Host(host) => host.rules,
            _ => Rules::Usual,
        }
    }
}

/// How the properties of an object are found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rules {
    /// As for any other object.
    Usual,
    /// Only index keys are special.
    OwnIndexes,
    /// Only index keys are special, and names that are not found.
    OwnMissing,
    Own,
}

/// What only some functions have: methods, and constructors of classes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Method {
    /// The object whose prototype `super` refers to.
    pub home: Option<ObjectId>,
    /// Runs on each new instance, for class constructors with fields.
    pub instance_init: Option<ObjectId>,
}

/// A function written in JavaScript.
#[derive(Clone, Copy)]
pub struct Closure<'a> {
    pub code: &'a Rc<LazyCode>,
    pub environment: Option<EnvironmentId>,
    pub realm: u32,
    pub method: Method,
}

pub struct Native {
    pub function: NativeFunction,
    pub is_constructor: bool,
    /// Values the function closes over.
    pub captures: Vec<Value>,
    pub realm: u32,
    pub forwards: Forwards,
}

/// Which of the two functions this is that do nothing but call another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forwards {
    No,
    Call,
    Apply,
}

impl std::fmt::Debug for Native {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Native").field("captures", &self.captures).finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct Bound {
    pub target: ObjectId,
    pub this: Value,
    pub arguments: Vec<Value>,
}

#[derive(Debug)]
pub struct RegExp {
    pub source: JsString,
    pub flags: JsString,
    pub program: Rc<Program>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WeakKey {
    Object(ObjectId),
    Symbol(Atom),
}

impl From<WeakKey> for Value {
    fn from(key: WeakKey) -> Self {
        match key {
            WeakKey::Object(id) => Self::Object(id),
            WeakKey::Symbol(atom) => Self::Symbol(atom),
        }
    }
}

#[derive(Debug)]
pub struct FinalizationRegistry {
    pub cleanup: Value,
    pub cells: Vec<FinalizationCell>,
    /// Held values of targets that are gone, waiting for the callback.
    pub ready: Vec<Value>,
}

#[derive(Debug)]
pub struct FinalizationCell {
    pub target: WeakKey,
    pub held: Value,
    pub token: Option<WeakKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

#[derive(Debug)]
pub struct Promise {
    pub state: PromiseState,
    pub result: Value,
    /// The host context belongs to the code that called `then` or `await`,
    /// even when a different task settles the promise.
    pub reactions: Vec<(Reaction, Option<ObjectId>)>,
    pub is_handled: bool,
}

/// `PromiseCapability`
#[derive(Clone, Copy, Debug)]
pub struct Capability {
    pub promise: Value,
    pub resolve: Value,
    pub reject: Value,
}

/// What to do when a promise settles.
#[derive(Clone, Copy, Debug)]
pub enum Reaction {
    Then {
        capability: Option<Capability>,
        on_fulfilled: Value,
        on_rejected: Value,
    },
    /// Resume an async function or generator.
    Await(ObjectId),
    /// Call a function of the host with the result and whether it is a
    /// rejection. What comes of that settles `derived`.
    Host {
        function: ObjectId,
        derived: ObjectId,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Proxy {
    /// `None` once revoked.
    pub parts: Option<(ObjectId, ObjectId)>,
    pub callable: bool,
    pub constructor: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoroutineState {
    Start,
    Suspended,
    Running,
    /// An async generator that is waiting before it answers a `return`.
    AwaitingReturn,
    Done,
}

/// The value sent into, or the way out of, a suspended function.
#[derive(Clone, Copy, Debug)]
pub enum Completion {
    Normal(Value),
    Throw(Value),
    Return(Value),
}

impl Completion {
    pub fn value(self) -> Value {
        match self {
            Self::Normal(v) | Self::Throw(v) | Self::Return(v) => v,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoroutineKind {
    Generator,
    Async,
    AsyncGenerator,
}

/// A generator, or the running state of an async function.
#[derive(Debug)]
pub struct Coroutine {
    pub kind: CoroutineKind,
    pub state: CoroutineState,
    pub frame: Option<Box<SavedFrame>>,
    /// The promise of an async function.
    pub promise: Option<ObjectId>,
    /// An async function that has not suspended yet: its caller gets the promise.
    pub returns_promise: bool,
    /// Requests to an async generator, oldest first.
    pub queue: VecDeque<(Completion, Capability)>,
}

#[derive(Debug)]
pub struct Buffer {
    /// `None` once detached.
    pub bytes: Option<Memory>,
    /// Set for resizable buffers.
    pub max_length: Option<usize>,
    /// Set for buffers that stay as they are if their memory grows.
    pub fixed_length: Option<usize>,
    pub is_shared: bool,
    pub is_immutable: bool,
    /// The host manages the memory, so scripts may not detach it.
    pub is_pinned: bool,
}

impl Buffer {
    pub fn length(&self) -> usize {
        self.fixed_length.unwrap_or_else(|| self.bytes.as_ref().map_or(0, Memory::size))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementType {
    I8,
    U8,
    U8Clamped,
    I16,
    U16,
    I32,
    U32,
    F16,
    F32,
    F64,
    I64,
    U64,
}

/// A typed array or `DataView`.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub buffer: ObjectId,
    pub offset: usize,
    /// In elements. `None` follows the length of a resizable buffer.
    pub length: Option<usize>,
    pub element: ElementType,
}

#[derive(Debug, Default)]
pub struct Decorations {
    /// The decorators of the class itself, with their receivers, until they ran.
    pub class: Vec<(Value, Value)>,
    pub class_name: Value,
    pub elements: Vec<ClassElement>,
    /// Functions from `addInitializer`, for all elements but fields.
    pub for_instances: Vec<Value>,
    pub for_statics: Vec<Value>,
    pub for_class: Vec<Value>,
    /// How many decorators have run.
    pub applied: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementKind {
    Field,
    Accessor,
    Method(MethodKind),
}

#[derive(Debug)]
pub struct ClassElement {
    pub kind: ElementKind,
    pub is_static: bool,
    /// A private name too.
    pub key: Value,
    /// The method, the getter or setter, or the getter of an `accessor`.
    pub value: Value,
    /// Of an `accessor`.
    pub setter: Value,
    pub decorators: Vec<(Value, Value)>,
    /// Functions that change the first value of a field.
    pub initializers: Vec<Value>,
    /// Functions from `addInitializer`, for a field.
    pub added: Vec<Value>,
}

impl ClassElement {
    pub fn new(kind: ElementKind, is_static: bool, key: Value) -> Self {
        let nothing = Value::Undefined;
        Self {
            kind,
            is_static,
            key,
            value: nothing,
            setter: nothing,
            decorators: Vec::new(),
            initializers: Vec::new(),
            added: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct MappedArguments {
    pub environment: EnvironmentId,
    /// The parameter slot of each argument that is still connected.
    pub slots: Vec<Option<u32>>,
}

#[derive(Debug)]
pub struct Namespace {
    pub module: u32,
    /// Whether looking at the exports evaluates the module, as for `import defer`.
    pub is_deferred: bool,
    /// Sorted by name.
    pub exports: Vec<(Atom, EnvironmentId, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IterationKind {
    Keys,
    Values,
    Entries,
}

#[derive(Clone, Copy, Debug)]
pub struct ArrayIterator {
    /// `None` once finished.
    pub target: Option<ObjectId>,
    pub index: u64,
    pub kind: IterationKind,
}

#[derive(Clone, Copy, Debug)]
pub struct MapIterator {
    pub map: Option<ObjectId>,
    /// Small, as every kind of object takes as much memory as the largest.
    pub position: u32,
    pub kind: IterationKind,
    pub is_set: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct RegExpStringIterator {
    pub regexp: ObjectId,
    pub string: StringId,
    pub global: bool,
    pub unicode: bool,
    pub done: bool,
}

/// The state of a `for-in` loop.
#[derive(Debug)]
pub struct ForIn {
    pub object: Option<ObjectId>,
    pub keys: Vec<super::PropertyKey>,
    pub position: usize,
    /// What the object inherits from had nothing to add when the loop began.
    pub is_alone: bool,
    /// The shape of the object at the start, if that is shared.
    pub shape: Option<ShapeId>,
    pub visited: crate::hash::FastSet<super::PropertyKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperKind {
    Map,
    Filter,
    Take,
    Drop,
    FlatMap,
    Concat,
    Zip,
    Chunks,
    Windows,
}

#[derive(Debug)]
pub struct IteratorHelper {
    pub kind: HelperKind,
    pub iterator: Value,
    pub next: Value,
    pub function: Value,
    /// Calls so far, what is left to take or drop, or the size of chunks and windows.
    pub counter: f64,
    /// The iterator `flatMap` or `concat` is inside of.
    pub inner: Option<(Value, Value)>,
    /// What `concat` still has to visit, as iterable and method pairs, the state of `zip`, or the
    /// chunk or window so far.
    pub rest: Vec<Value>,
    pub mode: u8,
    pub started: bool,
    pub running: bool,
    pub done: bool,
}

#[derive(Debug, Default)]
pub struct DisposableStack {
    pub is_async: bool,
    pub disposed: bool,
    pub resources: Vec<Resource>,
    /// An `await using` of null still has to wait once.
    pub needs_await: bool,
    pub has_awaited: bool,
}

/// One value to dispose of and how.
#[derive(Clone, Copy, Debug)]
pub struct Resource {
    pub value: Value,
    pub method: Value,
    pub is_async: bool,
    /// Pass the value as argument instead of as `this`.
    pub as_argument: bool,
    /// The method is a synchronous one used by an `await using`.
    pub ignores_result: bool,
}

/// An object the host defines, such as a DOM node.
#[derive(Clone)]
pub struct Host {
    /// Without one, properties work as they do for any object, and as fast.
    pub class: Option<Rc<dyn HostClass>>,
    /// What the class says about its properties, which never changes.
    pub rules: Rules,
    /// Whatever the host needs to find its side of the object.
    pub id: u64,
    pub data: Option<Rc<dyn HostData>>,
}

impl Host {
    pub fn new(class: Option<Rc<dyn HostClass>>, id: u64, data: Option<Rc<dyn HostData>>) -> Self {
        let rules = match &class {
            None => Rules::Usual,
            Some(class) if class.only_indexes() => Rules::OwnIndexes,
            Some(class) if class.only_missing() => Rules::OwnMissing,
            Some(_) => Rules::Own,
        };
        Self { class, rules, id, data }
    }

    /// The class, if it has a say in properties with this key.
    pub fn class_for(&self, key: PropertyKey) -> Option<&Rc<dyn HostClass>> {
        let is_asked = self.rules != Rules::OwnIndexes || matches!(key, PropertyKey::Index(_));
        self.class.as_ref().filter(|_| is_asked)
    }
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Host({})", self.id)
    }
}
