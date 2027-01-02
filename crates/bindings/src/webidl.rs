//! <https://webidl.spec.whatwg.org/>
//!
//! Every interface is a table of its members. This installs them with the
//! property descriptors, brand checks and argument counts the specification
//! asks for, and converts values.

use crate::dom::exception::DomException;
use crate::html::custom_elements;
use crate::world::World;
use spook_dom::NodeId;
use spook_js::{Call, Error, Flags, HostClass, HostData, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Native = dyn Fn(&mut Vm, &Call) -> JsResult;

/// The functions of an unforgeable member, which all objects of a realm share.
pub enum Own {
    /// With a getter and a setter.
    Attr(&'static str, Value, Value),
    Method(&'static str, Value),
}

impl Own {
    fn new(vm: &mut Vm, member: &'static Member, id: u16) -> Option<Self> {
        Some(match *member {
            Member::Get(name, op) => {
                let get = getter(vm, name, move |vm, call| invoke_attribute(vm, call, id, op));
                Self::Attr(name, get, Value::Undefined)
            }
            Member::Attr(name, get, set) => {
                let get = getter(vm, name, move |vm, call| invoke_attribute(vm, call, id, get));
                let set = setter(vm, name, move |vm, call| invoke_attribute(vm, call, id, set));
                Self::Attr(name, get, set)
            }
            Member::Method(name, length, op) => {
                let method =
                    vm.new_function_from(name, length, move |vm, call| invoke(vm, call, id, length, op));
                Self::Method(name, method.into())
            }
            _ => return None,
        })
    }

    fn put(&self, vm: &mut Vm, object: ObjectId) {
        match *self {
            Self::Attr(name, get, set) => {
                let key = vm.key(name);
                vm.define_accessor(object, key, get, set, Flags::ENUMERABLE);
            }
            Self::Method(name, method) => {
                let key = vm.key(name);
                vm.define_value(object, key, method, Flags::ENUMERABLE);
            }
        }
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        match *self {
            Self::Attr(_, get, set) => {
                tracer.value(get);
                tracer.value(set);
            }
            Self::Method(_, method) => tracer.value(method),
        }
    }
}

/// Gives a new object the unforgeable members of an interface.
pub fn add_unforgeable(vm: &mut Vm, world: &World, object: ObjectId, id: u16, realm: u32) {
    let window = world.window_of(realm);
    let known = window.unforgeable.borrow().get(&id).cloned();
    let members = known.unwrap_or_else(|| {
        let own = |vm: &mut Vm| -> Rc<[Own]> {
            let members = world.interface(id).members.iter();
            let found = members.filter_map(|member| match member {
                Member::Unforgeable(inside) => Own::new(vm, inside, id),
                _ => None,
            });
            found.collect()
        };
        let made = vm.in_realm(window.realm, own);
        window.unforgeable.borrow_mut().insert(id, made.clone());
        made
    });
    members.iter().for_each(|member| member.put(vm, object));
}

/// The implementation of an attribute or operation.
pub type Op = fn(&mut Cx) -> JsResult;
/// What `for (const [key, value] of object)` goes through.
pub type Pairs = fn(&mut Cx) -> JsResult<Vec<(Value, Value)>>;
/// Read just one entry of a live iterable. The final argument is true when
/// only the key is needed and the value may be left undefined.
pub type PairAt = fn(&mut Cx, usize, bool) -> JsResult<Option<(Value, Value)>>;
/// A collection can advance a cursor in insertion order even if a callback
/// deletes the previous entry. It need not copy the collection for each step.
pub type NextPair = fn(&mut Cx, &mut usize) -> JsResult<Option<(Value, Value)>>;

pub enum Member {
    Const(&'static str, f64),
    Get(&'static str, Op),
    /// A getter and a setter, which finds the value in its first argument.
    Attr(&'static str, Op, Op),
    /// With the number of required arguments.
    Method(&'static str, u32, Op),
    /// A method that returns a promise, also for what goes wrong.
    Async(&'static str, u32, Op),
    AsyncGet(&'static str, Op),
    Static(&'static str, u32, Op),
    StaticGet(&'static str, Op),
    /// An attribute that shows a content attribute.
    Reflect(&'static str, &'static str, Reflect),
    /// An attribute of an SVG element, as an object that shows it.
    Animated(&'static str, &'static str, crate::svg::animated::Kind),
    /// An event handler such as `onclick`.
    Handler(&'static str),
    /// A value of an event that its constructor's dictionary sets.
    Field(&'static str, Field),
    /// Indexed, so `for` works on it.
    ArrayLike,
    /// `iterable<T>` on something indexed.
    IterableList,
    Iterable(Pairs),
    IterableAt(PairAt),
    /// `for await` works on it, by calling this as `values`.
    AsyncIterable(Op),
    /// The same with the methods `entries`, `keys` and `values`, of which it calls
    /// the first.
    AsyncPairs(Op, Op, Op),
    /// Like `Iterable`, but of single values.
    SetLike(Pairs),
    OrderedSet(NextPair),
    OrderedMap(NextPair),
    /// A member that workers do not have.
    InWindows(&'static Member),
    /// A member that only dedicated workers have.
    InDedicatedWorkers(&'static Member),
    /// A member that service workers and worklets do not have.
    Lasting(&'static Member),
    /// A member that windows and service workers have, but no other workers.
    WithServiceWorkers(&'static Member),
    /// A member that only secure contexts have.
    Secure(&'static Member),
    /// An attribute or method that every object has itself, and that no script
    /// can replace: <https://webidl.spec.whatwg.org/#LegacyUnforgeable>
    Unforgeable(&'static Member),
}

const SERVICE: &str = "ServiceWorkerGlobalScope";
pub const WORKLET: &str = "AudioWorkletGlobalScope";

/// What worklets have of all that windows and workers share, which is what the
/// standards expose everywhere. Most interfaces are only for those two.
const IN_WORKLETS: &[&str] = &[
    "AbortController",
    "AbortSignal",
    "ByteLengthQueuingStrategy",
    "CompressionStream",
    "CountQueuingStrategy",
    "CustomEvent",
    "DOMException",
    "DecompressionStream",
    "ErrorEvent",
    "Event",
    "EventTarget",
    "MessageEvent",
    "MessagePort",
    "Observable",
    "PromiseRejectionEvent",
    "QuotaExceededError",
    "ReadableByteStreamController",
    "ReadableStream",
    "ReadableStreamBYOBReader",
    "ReadableStreamBYOBRequest",
    "ReadableStreamDefaultController",
    "ReadableStreamDefaultReader",
    "Subscriber",
    "TextDecoder",
    "TextDecoderStream",
    "TextEncoder",
    "TextEncoderStream",
    "TransformStream",
    "TransformStreamDefaultController",
    "URL",
    "URLSearchParams",
    "WritableStream",
    "WritableStreamDefaultController",
    "WritableStreamDefaultWriter",
];

impl Member {
    /// The member itself, if a global object of this kind has it.
    fn unwrap(&'static self, scope: &str, is_secure: bool) -> Option<&'static Self> {
        match self {
            Self::InWindows(inside) => inside.unwrap(scope, is_secure).filter(|_| scope == "Window"),
            Self::InDedicatedWorkers(inside) => {
                inside.unwrap(scope, is_secure).filter(|_| scope == "DedicatedWorkerGlobalScope")
            }
            Self::Lasting(inside) => {
                inside.unwrap(scope, is_secure).filter(|_| !matches!(scope, SERVICE | WORKLET))
            }
            Self::WithServiceWorkers(inside) => {
                inside.unwrap(scope, is_secure).filter(|_| matches!(scope, "Window" | SERVICE))
            }
            Self::Secure(inside) => inside.unwrap(scope, is_secure).filter(|_| is_secure),
            member => Some(member),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Reflect {
    Str,
    /// Takes null as nothing, not as a word:
    /// <https://webidl.spec.whatwg.org/#LegacyNullToEmptyString>
    EmptyStr,
    /// Null without the attribute.
    NullableStr,
    Bool,
    Long(i32),
    /// Unsigned, with a default.
    ULong(u32),
    /// Unsigned and at least 1, with a default.
    Positive(u32),
    /// A `long` that cannot be negative; -1 or another default without it.
    NonNegative(i32),
    Clamped(u32, u32, u32),
    Double(f64),
    Url,
    /// The known values, what it is without the attribute, and with an unknown value.
    Enum(&'static [&'static str], &'static str, &'static str),
    /// Like `Enum`, but null without the attribute.
    NullableEnum(&'static [&'static str], &'static str),
    /// The element that an ID names, or that a script gave instead.
    Element,
    /// A frozen array of such elements.
    Elements,
}

#[derive(Clone, Copy)]
pub enum Field {
    Bool,
    Long(i32),
    Double(f64),
    /// A number or null.
    Time,
    Str(&'static str),
    /// One of these words, the first if none is given.
    OneOf(&'static [&'static str]),
    /// One of these words, with no default in the event initializer.
    RequiredOneOf(&'static [&'static str]),
    Any,
    /// Anything, which is undefined if not given.
    Undefined,
    /// Its getter only returns promises, also for what goes wrong.
    Promise,
    /// An object, or null.
    Object,
    /// An object with this interface, or null.
    Of(&'static str),
    /// An object that has to be given.
    Required,
    /// An object with this interface that has to be given.
    RequiredOf(&'static str),
}

pub enum Constructor {
    None,
    New(u32, Op),
}

pub struct Interface {
    pub name: &'static str,
    pub parent: Option<&'static str>,
    pub constructor: Constructor,
    pub members: &'static [Member],
    /// Members that several interfaces have.
    pub mixins: &'static [&'static [Member]],
    pub unscopable: &'static [&'static str],
    pub class: Option<fn() -> Rc<dyn HostClass>>,
    /// Other names for the interface object in windows.
    pub aliases: &'static [&'static str],
    /// A function that `new` can be used with too, such as `Image`:
    /// <https://webidl.spec.whatwg.org/#LegacyFactoryFunction>
    pub factory: Option<(&'static str, Op)>,
    pub exposed: Exposed,
    /// Whether only secure contexts have it:
    /// <https://webidl.spec.whatwg.org/#SecureContext>
    pub needs_security: bool,
}

/// Whose scripts see the name of an interface:
/// <https://webidl.spec.whatwg.org/#Exposed>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exposed {
    Window,
    Worker,
    DedicatedWorker,
    /// In windows and workers of one page.
    WithDedicatedWorkers,
    /// Only where it is the interface of the global object.
    Itself,
    /// Everywhere but in service workers.
    Lasting,
    /// Windows and service workers.
    WithServiceWorkers,
    /// In workers that are no service workers.
    LastingWorker,
    Everywhere,
    /// Only where this is the interface of the global object.
    Within(&'static str),
    /// Everywhere, as a property of a namespace object.
    Namespace(&'static str),
}

pub const fn interface(name: &'static str) -> Interface {
    Interface {
        name,
        parent: None,
        constructor: Constructor::None,
        members: &[],
        mixins: &[],
        unscopable: &[],
        class: None,
        aliases: &[],
        factory: None,
        exposed: Exposed::Window,
        needs_security: false,
    }
}

impl Interface {
    pub const fn extends(self, parent: &'static str) -> Self {
        Self { parent: Some(parent), ..self }
    }

    pub const fn constructor(self, length: u32, op: Op) -> Self {
        Self { constructor: Constructor::New(length, op), ..self }
    }

    pub const fn members(self, members: &'static [Member]) -> Self {
        Self { members, ..self }
    }

    pub const fn mixins(self, mixins: &'static [&'static [Member]]) -> Self {
        Self { mixins, ..self }
    }

    pub const fn unscopable(self, unscopable: &'static [&'static str]) -> Self {
        Self { unscopable, ..self }
    }

    pub const fn class(self, class: fn() -> Rc<dyn HostClass>) -> Self {
        Self { class: Some(class), ..self }
    }

    pub const fn everywhere(self) -> Self {
        Self { exposed: Exposed::Everywhere, ..self }
    }

    /// Everywhere but in service workers.
    pub const fn lasting(self) -> Self {
        Self { exposed: Exposed::Lasting, ..self }
    }

    /// In windows and service workers.
    pub const fn with_service_workers(self) -> Self {
        Self { exposed: Exposed::WithServiceWorkers, ..self }
    }

    /// In workers that are no service workers.
    pub const fn in_lasting_workers(self) -> Self {
        Self { exposed: Exposed::LastingWorker, ..self }
    }

    pub const fn in_namespace(self, name: &'static str) -> Self {
        Self { exposed: Exposed::Namespace(name), ..self }
    }

    pub const fn secure(self) -> Self {
        Self { needs_security: true, ..self }
    }

    pub const fn in_itself(self) -> Self {
        Self { exposed: Exposed::Itself, ..self }
    }

    pub const fn within(self, scope: &'static str) -> Self {
        Self { exposed: Exposed::Within(scope), ..self }
    }

    pub const fn in_workers(self) -> Self {
        Self { exposed: Exposed::Worker, ..self }
    }

    pub const fn in_dedicated_workers(self) -> Self {
        Self { exposed: Exposed::DedicatedWorker, ..self }
    }

    /// In windows and workers of one page.
    pub const fn with_dedicated_workers(self) -> Self {
        Self { exposed: Exposed::WithDedicatedWorkers, ..self }
    }

    pub const fn factory(self, name: &'static str, op: Op) -> Self {
        Self { factory: Some((name, op)), ..self }
    }

    pub const fn aliases(self, aliases: &'static [&'static str]) -> Self {
        Self { aliases, ..self }
    }
}

/// What an object holds besides its properties.
pub trait State: Any {
    fn trace(&self, _tracer: &mut Tracer) {}

    /// Whether the values in here are the same from when the object is made on.
    fn is_fixed(&self) -> bool {
        false
    }

    /// Set for sources of modules; see `HostData`.
    fn module_source_name(&self) -> Option<&'static str> {
        None
    }

    /// Set for errors; see `HostData`.
    fn error(&self) -> Option<(&str, &str)> {
        None
    }

    /// Where events go after this, if it is not a node:
    /// <https://dom.spec.whatwg.org/#get-the-parent>
    fn event_parent(&self) -> Option<Value> {
        None
    }
}

impl State for () {
    fn is_fixed(&self) -> bool {
        true
    }
}

pub struct Listener {
    pub kind: Rc<str>,
    pub callback: Value,
    pub capture: bool,
    pub once: bool,
    pub passive: Option<bool>,
    pub removed: Cell<bool>,
    /// Whether this is an event handler such as `onclick`.
    pub handler: bool,
    /// The source of an event handler that has not been compiled yet.
    pub source: RefCell<Option<Rc<str>>>,
    /// The signal and its abort algorithm, cleared when the algorithm goes away.
    pub signal: Cell<Option<(ObjectId, u64)>>,
    pub current: Current,
}

/// What an event handler is set to at the moment.
pub struct Current(Cell<Value>);

impl Current {
    pub fn new(value: Value) -> Self {
        Self(Cell::new(value))
    }

    pub fn get(&self) -> Value {
        self.0.get()
    }

    pub fn set(&self, world: &World, value: Value) {
        world.hold_new(value);
        self.0.set(value);
    }
}

/// Values that an object of the platform holds. The collector looks only once
/// for those in old objects, so whatever comes in is reported to the world.
pub struct Held<T>(RefCell<Vec<T>>);

impl<T> Default for Held<T> {
    fn default() -> Self {
        Self(RefCell::default())
    }
}

impl<T> Held<T> {
    pub fn borrow(&self) -> std::cell::Ref<'_, Vec<T>> {
        self.0.borrow()
    }

    pub fn retain(&self, keep: impl FnMut(&T) -> bool) {
        self.0.borrow_mut().retain(keep);
    }

    pub fn remove(&self, index: usize) -> T {
        self.0.borrow_mut().remove(index)
    }

    pub fn take(&self) -> Vec<T> {
        self.0.take()
    }
}

impl Held<Rc<Listener>> {
    pub fn push(&self, world: &World, listener: Rc<Listener>) {
        world.hold_new(listener.callback);
        world.hold_new(listener.current.get());
        self.0.borrow_mut().push(listener);
    }
}

impl Held<(&'static str, Value)> {
    pub fn push(&self, world: &World, name: &'static str, value: Value) {
        world.hold_new(value);
        self.0.borrow_mut().push((name, value));
    }
}

/// An object that implements an interface.
pub struct Platform {
    pub world: Rc<World>,
    /// The object's original realm, even if another document adopts its node.
    pub realm: u32,
    pub interface: u16,
    pub node: Option<NodeId>,
    pub listeners: Held<Rc<Listener>>,
    /// Objects that have to be the same whenever they are asked for.
    pub cache: Held<(&'static str, Value)>,
    pub state: Rc<dyn State>,
}

impl HostData for Platform {
    fn trace(&self, tracer: &mut Tracer) {
        for listener in self.listeners.borrow().iter() {
            tracer.value(listener.callback);
            tracer.value(listener.current.get());
        }
        self.cache.borrow().iter().for_each(|(_, value)| tracer.value(*value));
        self.state.trace(tracer);
        if let Some(node) = self.node {
            self.world.trace_tree(node, tracer);
        }
    }

    fn reports_values(&self) -> bool {
        self.state.is_fixed()
    }

    fn module_source_name(&self) -> Option<&'static str> {
        self.state.module_source_name()
    }

    fn error(&self) -> Option<(&str, &str)> {
        self.state.error()
    }
}

/// What an implementation works with: the runtime, the world around the
/// document, and how it was called.
pub struct Cx<'a> {
    pub vm: &'a mut Vm,
    pub world: Rc<World>,
    pub this: Value,
    pub call: Option<Call>,
    /// The interface of a constructor.
    interface: u16,
    /// Whether this is in a realm that was chosen, whatever `this` is.
    is_elsewhere: bool,
}

/// The world that the runtime's functions belong to.
pub fn world_of(vm: &mut Vm) -> Option<Rc<World>> {
    vm.host_data::<Rc<World>>().cloned()
}

/// The object that a member was called on, if it has that member.
fn receiver(vm: &mut Vm, world: &Rc<World>, call: &Call, interface: u16) -> JsResult {
    if let Some(platform) = vm.host_object::<Platform>(call.this())
        && world.inherits(platform.interface, interface)
    {
        // Windows are others, and only those can be out of reach.
        return Ok(call.this());
    }
    let this = if call.this().is_nullish() { vm.global_this().into() } else { call.this() };
    if !world.is_a(vm, this, interface) {
        return vm.throw_type("Illegal invocation");
    }
    if !world.may_use(vm, this) {
        return Cx::new(vm, world).throw("SecurityError", "The window has another origin");
    }
    Ok(this)
}

/// Attributes of a window are about the one that they are asked of, whatever
/// window the function is from.
fn invoke_attribute(vm: &mut Vm, call: &Call, interface: u16, op: Op) -> JsResult {
    let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
    let this = receiver(vm, &world, call, interface)?;
    let window = match this {
        Value::Object(object) if vm.host_object::<Platform>(this).is_none() => world.window_by(vm, object),
        _ => None,
    };
    match window.filter(|window| window.realm != vm.current_realm()) {
        Some(window) => vm.in_realm(window.realm, |vm| enter(vm, world, call, this, interface, 0, op)),
        None => enter(vm, world, call, this, interface, 0, op),
    }
}

fn invoke(vm: &mut Vm, call: &Call, interface: u16, length: u32, op: Op) -> JsResult {
    let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
    let this = receiver(vm, &world, call, interface)?;
    enter(vm, world, call, this, interface, length, op)
}

pub fn enter(
    vm: &mut Vm,
    world: Rc<World>,
    call: &Call,
    this: Value,
    id: u16,
    length: u32,
    op: Op,
) -> JsResult {
    if (call.len() as u32) < length {
        let count = call.len();
        return vm.throw_type(&format!("{length} arguments required, but only {count} present"));
    }
    let depth = world.depth.get();
    world.depth.set(depth + 1);
    let mut cx = Cx { vm, world, this, call: Some(*call), interface: id, is_elsewhere: false };
    custom_elements::enter(&cx);
    let result = op(&mut cx);
    custom_elements::leave(&mut cx);
    cx.world.depth.set(depth);
    result
}

/// Makes the prototypes and interface objects of the current realm, whose global
/// object has the interface `scope`.
pub fn install(
    vm: &mut Vm,
    interfaces: &'static [&'static Interface],
    parents: &[Option<u16>],
    scope: &str,
    is_secure: bool,
) -> (Vec<ObjectId>, Vec<Value>) {
    let global = vm.global();
    let mut prototypes: Vec<ObjectId> = Vec::with_capacity(interfaces.len());
    let mut constructors: Vec<Value> = Vec::with_capacity(interfaces.len());
    let error_prototype = vm.builtin("Error.prototype").ok().and_then(Value::as_object);
    for (id, interface) in interfaces.iter().enumerate() {
        let id = id as u16;
        let parent = parents[usize::from(id)].map(usize::from);
        let parent_prototype = match parent {
            Some(parent) => prototypes.get(parent).copied(),
            None if interface.name == "DOMException" => error_prototype,
            None => vm.builtin("Object.prototype").ok().and_then(Value::as_object),
        };
        let prototype = vm.new_object_with_prototype(parent_prototype);
        prototypes.push(prototype);
        if let Some((name, op)) = interface.factory.filter(|_| scope == "Window") {
            let factory = vm.new_constructor(name, 0, prototype, move |vm, call| {
                let (true, Some(world)) = (call.is_construct(), world_of(vm)) else {
                    return vm.throw_type("This needs 'new'");
                };
                enter(vm, world, call, Value::Undefined, id, 0, op)
            });
            let key = vm.key(name);
            vm.define_value(global, key, factory.into(), Flags::HIDDEN);
        }
        let (length, construct) = match interface.constructor {
            Constructor::None => (0, None),
            Constructor::New(length, op) => (length, Some(op)),
        };
        let constructor = vm.new_constructor(interface.name, length, prototype, move |vm, call| {
            let (Some(op), true, Some(world)) = (construct, call.is_construct(), world_of(vm)) else {
                return vm.throw_type("Illegal constructor");
            };
            enter(vm, world, call, Value::Undefined, id, length, op)
        });
        if let Some(Value::Object(parent)) = parent.and_then(|p| constructors.get(p)) {
            vm.set_prototype(constructor, Some(*parent));
        }
        constructors.push(constructor.into());
        // The members of a global object are its own.
        let target = if interface.name == scope { global } else { prototype };
        for member in interface.members.iter().chain(interface.mixins.iter().copied().flatten()) {
            let Some(member) = member.unwrap(scope, is_secure) else { continue };
            match member {
                // Other objects get these as they are made.
                Member::Unforgeable(inside) => {
                    if target == global
                        && let Some(own) = Own::new(vm, inside, id)
                    {
                        own.put(vm, global);
                    }
                }
                _ => install_member(vm, member, id, target, constructor, prototype),
            }
        }
        let tag = match interface.exposed {
            Exposed::Namespace(namespace) => vm.new_string(&format!("{namespace}.{}", interface.name)),
            _ => vm.new_string(interface.name),
        };
        let key = vm.symbol_to_string_tag();
        vm.define_value(prototype, key, tag, Flags::CONFIGURABLE);
        if !interface.unscopable.is_empty() {
            let list = vm.new_object_with_prototype(None);
            for name in interface.unscopable {
                let key = vm.key(name);
                vm.define_value(list, key, Value::TRUE, Flags::ALL);
            }
            let key = vm.symbol_unscopables();
            vm.define_value(prototype, key, list.into(), Flags::CONFIGURABLE);
        }
        let is_hidden = match interface.exposed {
            Exposed::Window => scope != "Window",
            Exposed::Worker => scope == "Window",
            Exposed::DedicatedWorker => scope != "DedicatedWorkerGlobalScope",
            Exposed::WithDedicatedWorkers => !matches!(scope, "Window" | "DedicatedWorkerGlobalScope"),
            Exposed::Lasting => scope == SERVICE,
            Exposed::WithServiceWorkers => !matches!(scope, "Window" | SERVICE),
            Exposed::LastingWorker => matches!(scope, "Window" | SERVICE),
            Exposed::Itself => scope != interface.name,
            Exposed::Within(name) => scope != name,
            Exposed::Everywhere => false,
            Exposed::Namespace(_) => true,
        };
        let is_own = matches!(interface.exposed, Exposed::Itself | Exposed::Within(_));
        let is_hidden = is_hidden || (scope == WORKLET && !is_own && !IN_WORKLETS.contains(&interface.name));
        if is_hidden || (interface.needs_security && !is_secure) {
            continue;
        }
        let aliases = if scope == "Window" { interface.aliases } else { &[] };
        for name in std::iter::once(&interface.name).chain(aliases) {
            let key = vm.key(name);
            vm.define_value(global, key, constructor.into(), Flags::HIDDEN);
        }
    }
    (prototypes, constructors)
}

const ACCESSOR: Flags = Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0);

pub fn define(
    vm: &mut Vm,
    target: ObjectId,
    name: &str,
    length: u32,
    f: impl Fn(&mut Vm, &Call) -> JsResult + 'static,
) {
    let function = vm.new_function_from(name, length, f);
    let key = vm.key(name);
    vm.define_value(target, key, function.into(), Flags::ALL);
}

pub fn accessor(
    vm: &mut Vm,
    target: ObjectId,
    name: &str,
    flags: Flags,
    get: impl Fn(&mut Vm, &Call) -> JsResult + 'static,
    set: Option<Rc<Native>>,
) {
    let getter = getter(vm, name, get);
    let setter = set.map_or(Value::Undefined, |set| setter(vm, name, move |vm, call| set(vm, call)));
    let key = vm.key(name);
    vm.define_accessor(target, key, getter, setter, flags);
}

fn getter(vm: &mut Vm, name: &str, get: impl Fn(&mut Vm, &Call) -> JsResult + 'static) -> Value {
    vm.new_function_from(&format!("get {name}"), 0, get).into()
}

fn setter(vm: &mut Vm, name: &str, set: impl Fn(&mut Vm, &Call) -> JsResult + 'static) -> Value {
    let set = move |vm: &mut Vm, call: &Call| set(vm, call).map(|_| Value::Undefined);
    vm.new_function_from(&format!("set {name}"), 1, set).into()
}

/// Lets `for await` call one of the methods.
fn iterate_with(vm: &mut Vm, target: ObjectId, name: &str) {
    let key = vm.key(name);
    if let Ok(function) = vm.get(target, key) {
        let key = vm.symbol_async_iterator();
        vm.define_value(target, key, function, Flags::HIDDEN);
    }
}

fn install_member(
    vm: &mut Vm,
    member: &'static Member,
    id: u16,
    target: ObjectId,
    constructor: ObjectId,
    prototype: ObjectId,
) {
    let is_global = target == vm.global();
    match *member {
        Member::Const(name, value) => {
            let key = vm.key(name);
            for object in [constructor, prototype] {
                vm.define_value(object, key, value.into(), Flags::ENUMERABLE);
            }
        }
        Member::Get(name, op) if is_global => {
            accessor(vm, target, name, ACCESSOR, move |vm, call| invoke_attribute(vm, call, id, op), None);
        }
        Member::Attr(name, get, set) if is_global => {
            let set: Rc<Native> = Rc::new(move |vm, call| invoke_attribute(vm, call, id, set));
            let get = move |vm: &mut Vm, call: &Call| invoke_attribute(vm, call, id, get);
            accessor(vm, target, name, ACCESSOR, get, Some(set));
        }
        Member::Get(name, op) => {
            accessor(vm, target, name, ACCESSOR, move |vm, call| invoke(vm, call, id, 0, op), None)
        }
        Member::Attr(name, get, set) => {
            let set: Rc<Native> = Rc::new(move |vm, call| invoke(vm, call, id, 0, set));
            accessor(vm, target, name, ACCESSOR, move |vm, call| invoke(vm, call, id, 0, get), Some(set));
        }
        Member::Method(name, length, op) => {
            define(vm, target, name, length, move |vm, call| invoke(vm, call, id, length, op));
        }
        Member::Async(name, length, op) => {
            define(vm, target, name, length, move |vm, call| {
                let result = invoke(vm, call, id, length, op);
                promise_for(vm, result)
            });
        }
        Member::AsyncGet(name, op) => {
            let get = move |vm: &mut Vm, call: &Call| {
                let result = invoke(vm, call, id, 0, op);
                promise_for(vm, result)
            };
            accessor(vm, target, name, ACCESSOR, get, None);
        }
        Member::Static(name, length, op) => {
            define(vm, constructor, name, length, move |vm, call| {
                let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
                enter(vm, world, call, call.this(), id, length, op)
            });
        }
        Member::StaticGet(name, op) => {
            let get = move |vm: &mut Vm, call: &Call| {
                let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
                enter(vm, world, call, call.this(), id, 0, op)
            };
            accessor(vm, constructor, name, ACCESSOR, get, None);
        }
        Member::Reflect(name, attribute, kind) => {
            let get = move |vm: &mut Vm, call: &Call| {
                let mut cx = method_context(vm, call, id)?;
                crate::html::reflect::get(&mut cx, attribute, kind)
            };
            let set = move |vm: &mut Vm, call: &Call| {
                let mut cx = method_context(vm, call, id)?;
                custom_elements::enter(&cx);
                let result = crate::html::reflect::set(&mut cx, attribute, kind);
                custom_elements::leave(&mut cx);
                result
            };
            accessor(vm, target, name, ACCESSOR, get, Some(Rc::new(set)));
        }
        Member::Animated(name, attribute, kind) => {
            let get = move |vm: &mut Vm, call: &Call| {
                let mut cx = method_context(vm, call, id)?;
                crate::svg::animated::member(&mut cx, name, attribute, kind)
            };
            accessor(vm, target, name, ACCESSOR, get, None);
        }
        Member::Handler(name) => {
            let get = move |vm: &mut Vm, call: &Call| {
                let mut cx = method_context(vm, call, id)?;
                crate::html::handlers::get(&mut cx, &name[2..])
            };
            let set = move |vm: &mut Vm, call: &Call| {
                let mut cx = method_context(vm, call, id)?;
                crate::html::handlers::set(&mut cx, &name[2..])
            };
            accessor(vm, target, name, ACCESSOR, get, Some(Rc::new(set)));
        }
        Member::Field(name, Field::Promise) => {
            let get = move |vm: &mut Vm, call: &Call| {
                let value =
                    method_context(vm, call, id).and_then(|mut cx| crate::dom::events::field(&mut cx, name));
                promise_for(vm, value)
            };
            accessor(vm, target, name, ACCESSOR, get, None);
        }
        Member::Field(name, _) => {
            let get = move |vm: &mut Vm, call: &Call| {
                let mut cx = method_context(vm, call, id)?;
                crate::dom::events::field(&mut cx, name)
            };
            accessor(vm, target, name, ACCESSOR, get, None);
        }
        Member::ArrayLike | Member::IterableList => {
            let mut copy = |from: &str, to: PropertyKey, flags| {
                if let Ok(function) = vm.builtin(&format!("Array.prototype.{from}")) {
                    vm.define_value(target, to, function, flags);
                }
            };
            copy(
                "values",
                SYMBOL_ITERATOR.with(|key| key.get()).unwrap_or(PropertyKey::Index(0)),
                Flags::HIDDEN,
            );
            if matches!(member, Member::IterableList) {
                for name in ["entries", "forEach", "keys", "values"] {
                    if let Ok(function) = vm.builtin(&format!("Array.prototype.{name}")) {
                        let key = vm.key(name);
                        vm.define_value(target, key, function, Flags::ALL);
                    }
                }
            }
        }
        Member::AsyncIterable(op) => {
            define(vm, target, "values", 0, move |vm, call| invoke(vm, call, id, 0, op));
            iterate_with(vm, target, "values");
        }
        Member::AsyncPairs(entries, keys, values) => {
            for (name, op) in [("entries", entries), ("keys", keys), ("values", values)] {
                define(vm, target, name, 0, move |vm, call| invoke(vm, call, id, 0, op));
            }
            iterate_with(vm, target, "entries");
        }
        // Unwrapped before, or not for prototypes.
        Member::Unforgeable(_)
        | Member::InWindows(_)
        | Member::InDedicatedWorkers(_)
        | Member::Lasting(_)
        | Member::WithServiceWorkers(_)
        | Member::Secure(_) => {}
        Member::Iterable(pairs) | Member::SetLike(pairs) => {
            install_iterable(vm, id, target, Entries::All(pairs), matches!(member, Member::SetLike(_)));
        }
        Member::OrderedMap(next) | Member::OrderedSet(next) => {
            install_iterable(vm, id, target, Entries::Ordered(next), matches!(member, Member::OrderedSet(_)));
        }
        Member::IterableAt(at) => install_iterable(vm, id, target, Entries::At(at), false),
    }
}

thread_local! {
    /// Set before installing, as the closure above cannot ask the runtime.
    static SYMBOL_ITERATOR: Cell<Option<PropertyKey>> = const { Cell::new(None) };
}

pub fn prepare(vm: &Vm) {
    SYMBOL_ITERATOR.with(|key| key.set(Some(vm.symbol_iterator())));
}

fn method_context<'a>(vm: &'a mut Vm, call: &Call, interface: u16) -> JsResult<Cx<'a>> {
    let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
    let this = receiver(vm, &world, call, interface)?;
    Ok(Cx { vm, world, this, call: Some(*call), interface, is_elsewhere: false })
}

/// A promise for the result of something that may have failed right away.
pub fn promise_for(vm: &mut Vm, result: JsResult) -> JsResult {
    let result = match result {
        Ok(value) if vm.is_promise(value) => return Ok(value),
        Ok(value) => Ok(value),
        Err(Error::Exception(error)) => Err(error),
        Err(error) => return Err(error),
    };
    let promise = vm.new_host_promise();
    vm.settle_promise(promise, result);
    Ok(promise.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Keys,
    Values,
    Entries,
}

#[derive(Clone, Copy)]
enum Entries {
    All(Pairs),
    At(PairAt),
    Ordered(NextPair),
}

impl Entries {
    fn next(self, cx: &mut Cx, index: &mut usize, part: Part) -> JsResult<Option<(Value, Value)>> {
        let pair = match self {
            Self::All(pairs) => pairs(cx)?.get(*index).copied(),
            Self::At(at) => at(cx, *index, part == Part::Keys)?,
            Self::Ordered(_) if *index == usize::MAX => return Ok(None),
            Self::Ordered(next) => {
                let pair = next(cx, index)?;
                if pair.is_none() {
                    *index = usize::MAX;
                }
                return Ok(pair);
            }
        };
        *index += 1;
        Ok(pair)
    }
}

fn install_iterable(vm: &mut Vm, id: u16, target: ObjectId, pairs: Entries, is_set: bool) {
    let parts = [("entries", Part::Entries), ("keys", Part::Keys), ("values", Part::Values)];
    for (name, part) in parts {
        if is_set && part == Part::Keys {
            continue;
        }
        define(vm, target, name, 0, move |vm, call| {
            let cx = method_context(vm, call, id)?;
            let this = cx.this;
            pair_iterator(cx.vm, this, id, pairs, part)
        });
    }
    let main = vm.key(if is_set { "values" } else { "entries" });
    if let Ok(function) = vm.get(target, main) {
        // https://webidl.spec.whatwg.org/#es-setlike-keys
        if is_set {
            let key = vm.key("keys");
            vm.define_value(target, key, function, Flags::ALL);
        }
        let key = vm.symbol_iterator();
        vm.define_value(target, key, function, Flags::HIDDEN);
    }
    define(vm, target, "forEach", 1, move |vm, call| {
        let mut cx = method_context(vm, call, id)?;
        let callback = cx.function(0)?;
        let (this, receiver) = (cx.this, cx.arg(1));
        let mut index = 0;
        while let Some((key, value)) = pairs.next(&mut cx, &mut index, Part::Entries)? {
            cx.vm.call(callback, receiver, &[value, key, this])?;
        }
        Ok(Value::Undefined)
    });
}

struct PairIterator {
    object: Value,
    index: Cell<usize>,
    pairs: Entries,
    interface: u16,
    part: Part,
}

impl HostData for PairIterator {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.object);
    }
}

fn pair_iterator(vm: &mut Vm, object: Value, interface: u16, pairs: Entries, part: Part) -> JsResult {
    let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
    let window = world.window(vm);
    let known = window.iterators.borrow().get(&interface).copied();
    let prototype = match known {
        Some(prototype) => prototype,
        None => {
            let array = vm.new_array(Vec::new());
            let method = vm.iterator_method(array.into())?;
            let sample = vm.call(method, array.into(), &[])?.as_object();
            // %IteratorPrototype%
            let base = sample.and_then(|s| vm.prototype(s)).and_then(|p| vm.prototype(p));
            let prototype = vm.new_object_with_prototype(base);
            define(vm, prototype, "next", 0, |vm, call| {
                let Some(iterator) = vm.host_object_data::<PairIterator>(call.this()) else {
                    return vm.throw_type("Illegal invocation");
                };
                let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
                let mut cx = Cx {
                    vm,
                    world,
                    this: iterator.object,
                    call: None,
                    interface: iterator.interface,
                    is_elsewhere: false,
                };
                let mut index = iterator.index.get();
                let pair = iterator.pairs.next(&mut cx, &mut index, iterator.part)?;
                iterator.index.set(index);
                let value = match (pair, iterator.part) {
                    (None, _) => Value::Undefined,
                    (Some((key, _)), Part::Keys) => key,
                    (Some((_, value)), Part::Values) => value,
                    (Some((key, value)), Part::Entries) => cx.vm.new_array(vec![key, value]).into(),
                };
                let result = cx.vm.new_object();
                cx.put(result, "value", value);
                cx.put(result, "done", pair.is_none().into());
                Ok(result.into())
            });
            let tag = vm.new_string(&format!("{} Iterator", world.interface(interface).name));
            let tag_key = vm.symbol_to_string_tag();
            vm.define_value(prototype, tag_key, tag, Flags::CONFIGURABLE);
            window.iterators.borrow_mut().insert(interface, prototype);
            prototype
        }
    };
    let data = PairIterator { object, index: Cell::new(0), pairs, interface, part };
    Ok(vm.new_host_object(None, 0, Some(Rc::new(data)), Some(prototype)).into())
}

impl<'a> Cx<'a> {
    /// A context that no script called into.
    pub fn new(vm: &'a mut Vm, world: &Rc<World>) -> Self {
        Self {
            vm,
            world: world.clone(),
            this: Value::Undefined,
            call: None,
            interface: 0,
            is_elsewhere: false,
        }
    }

    // Arguments.

    pub fn arg(&self, index: usize) -> Value {
        self.call.map_or(Value::Undefined, |call| call.arg(self.vm, index))
    }

    pub fn args(&self) -> Vec<Value> {
        self.call.map_or_else(Vec::new, |call| call.args(self.vm))
    }

    pub fn arg_count(&self) -> usize {
        self.call.map_or(0, |call| call.len())
    }

    /// Whether an argument is given and not undefined.
    pub fn has(&self, index: usize) -> bool {
        !self.arg(index).is_undefined()
    }

    pub fn text(&mut self, value: Value) -> JsResult<String> {
        Ok(String::from(&self.vm.to_js_string(value)?))
    }

    pub fn string(&mut self, index: usize) -> JsResult<String> {
        let value = self.arg(index);
        self.text(value)
    }

    pub fn string_or(&mut self, index: usize, default: &str) -> JsResult<String> {
        if self.has(index) { self.string(index) } else { Ok(default.to_owned()) }
    }

    /// Null for null and undefined.
    pub fn nullable_string(&mut self, index: usize) -> JsResult<Option<String>> {
        if self.arg(index).is_nullish() { Ok(None) } else { self.string(index).map(Some) }
    }

    /// Null becomes an empty string.
    pub fn string_not_null(&mut self, index: usize) -> JsResult<String> {
        if self.arg(index) == Value::Null { Ok(String::new()) } else { self.string(index) }
    }

    pub fn bool(&self, index: usize) -> bool {
        self.vm.to_boolean(self.arg(index))
    }

    pub fn long(&mut self, index: usize) -> JsResult<i32> {
        let value = self.arg(index);
        self.vm.to_int32(value)
    }

    pub fn ulong(&mut self, index: usize) -> JsResult<u32> {
        let value = self.arg(index);
        self.vm.to_uint32(value)
    }

    pub fn double(&mut self, index: usize) -> JsResult<f64> {
        let value = self.arg(index);
        self.finite(value)
    }

    pub fn finite(&mut self, value: Value) -> JsResult<f64> {
        let number = self.vm.to_number(value)?;
        if number.is_finite() { Ok(number) } else { self.type_error("The value is not a finite number") }
    }

    /// `[EnforceRange] unsigned long long`
    pub fn whole(&mut self, value: Value) -> JsResult<usize> {
        let number = self.finite(value)?.trunc();
        if (0.0..=9_007_199_254_740_991.0).contains(&number) {
            Ok(number as usize)
        } else {
            self.type_error("The number is out of range")
        }
    }

    pub fn function(&mut self, index: usize) -> JsResult {
        let value = self.arg(index);
        if self.vm.is_function(value) { Ok(value) } else { self.type_error("The callback is not a function") }
    }

    /// The node an argument stands for.
    pub fn node(&mut self, index: usize) -> JsResult<NodeId> {
        match self.node_of(self.arg(index)) {
            Some(node) => Ok(node),
            None => self.type_error("The argument is not a Node"),
        }
    }

    pub fn nullable_node(&mut self, index: usize) -> JsResult<Option<NodeId>> {
        if self.arg(index).is_nullish() { Ok(None) } else { self.node(index).map(Some) }
    }

    pub fn node_of(&self, value: Value) -> Option<NodeId> {
        // Windows are the only others with a platform object, and no nodes.
        self.vm.host_object::<Platform>(value)?.node
    }

    /// The object of a dictionary argument, if there is one.
    pub fn dict(&mut self, index: usize) -> JsResult<Option<ObjectId>> {
        self.to_dict(self.arg(index))
    }

    pub fn to_dict(&mut self, value: Value) -> JsResult<Option<ObjectId>> {
        match value {
            Value::Object(object) => Ok(Some(object)),
            Value::Undefined | Value::Null => Ok(None),
            _ => self.type_error("The options are not an object"),
        }
    }

    /// A member of a dictionary, or `None` if it is not there.
    pub fn member(&mut self, dict: Option<ObjectId>, name: &str) -> JsResult<Option<Value>> {
        let Some(dict) = dict else { return Ok(None) };
        let key = self.vm.key(name);
        Ok(Some(self.vm.get(dict, key)?).filter(|v| !v.is_undefined()))
    }

    pub fn member_bool(&mut self, dict: Option<ObjectId>, name: &str) -> JsResult<bool> {
        Ok(self.member(dict, name)?.is_some_and(|v| self.vm.to_boolean(v)))
    }

    pub fn member_string(&mut self, dict: Option<ObjectId>, name: &str) -> JsResult<Option<String>> {
        self.member(dict, name)?.map(|v| self.text(v)).transpose()
    }

    // This object.

    pub fn platform(&self) -> Option<Rc<Platform>> {
        self.world.platform(self.vm, self.this)
    }

    /// The node that this object is.
    pub fn this_node(&mut self) -> JsResult<NodeId> {
        match self.node_of(self.this) {
            Some(node) => Ok(node),
            None => self.type_error("Illegal invocation"),
        }
    }

    pub fn state<T: State>(&mut self) -> JsResult<Rc<T>> {
        match self.state_of(self.this) {
            Some(state) => Ok(state),
            None => self.type_error("Illegal invocation"),
        }
    }

    pub fn state_of<T: State>(&self, value: Value) -> Option<Rc<T>> {
        let state: Rc<dyn Any> = match self.vm.host_object::<Platform>(value) {
            Some(platform) => platform.state.clone(),
            None => self.world.platform(self.vm, value)?.state.clone(),
        };
        state.downcast().ok()
    }

    pub fn is(&self, value: Value, interface: &str) -> bool {
        self.world.is_a(self.vm, value, self.world.interface_id(interface))
    }

    /// An object that this one always returns for a name.
    pub fn cached(&mut self, name: &'static str, make: impl FnOnce(&mut Self) -> JsResult) -> JsResult {
        let Some(platform) = self.platform() else { return make(self) };
        if let Some((_, value)) = platform.cache.borrow().iter().find(|(known, _)| *known == name) {
            return Ok(*value);
        }
        let value = make(self)?;
        platform.cache.push(&self.world, name, value);
        Ok(value)
    }

    pub fn set_cached(&mut self, name: &'static str, value: Value) {
        self.set_cached_in(self.this, name, value);
    }

    pub fn set_cached_in(&mut self, object: Value, name: &'static str, value: Value) {
        if let Some(platform) = self.world.platform(self.vm, object) {
            platform.cache.retain(|(known, _)| *known != name);
            platform.cache.push(&self.world, name, value);
        }
    }

    /// <https://webidl.spec.whatwg.org/#dfn-create-frozen-array>
    pub fn freeze(&mut self, array: ObjectId) -> JsResult<()> {
        self.vm.freeze(array)
    }

    // Results.

    pub fn new_string(&mut self, text: &str) -> JsResult {
        Ok(self.vm.new_string(text))
    }

    pub fn nullable(&mut self, text: Option<&str>) -> JsResult {
        Ok(text.map_or(Value::Null, |text| self.vm.new_string(text)))
    }

    /// The object for a node, always the same one.
    pub fn wrap(&mut self, node: NodeId) -> JsResult {
        if let Some(object) = self.world.wrapper(node) {
            return Ok(self.vm.keep(object.into()));
        }
        let world = self.world.clone();
        // Nodes know where they are from, whoever asks.
        match world.home_of(node) {
            Some(_) => Ok(world.wrap_new(self.vm, node)),
            None => Ok(self.in_own_realm(|cx| world.wrap_new(cx.vm, node))),
        }
    }

    pub fn wrap_opt(&mut self, node: Option<NodeId>) -> JsResult {
        node.map_or(Ok(Value::Null), |node| self.wrap(node))
    }

    /// A new object that implements an interface.
    pub fn create(&mut self, interface: &str, state: impl State) -> JsResult {
        let id = self.world.interface_id(interface);
        Ok(self.in_own_realm(|cx| cx.world.clone().create(cx.vm, id, None, Rc::new(state), None).into()))
    }

    /// The object that `new` makes, with the prototype that a subclass has.
    pub fn construct(&mut self, state: impl State) -> JsResult {
        let id = self.interface;
        let prototype = self.new_prototype(id)?;
        Ok(self.world.clone().create(self.vm, id, None, Rc::new(state), Some(prototype)).into())
    }

    /// The interface whose constructor is running.
    pub fn constructed_interface(&self) -> u16 {
        self.interface
    }

    pub fn new_target(&self) -> Value {
        self.call.map_or(Value::Undefined, |call| call.new_target())
    }

    pub fn new_prototype(&mut self, interface: u16) -> JsResult<ObjectId> {
        let target = self.new_target();
        let realm = self.vm.realm_of(target).unwrap_or(self.vm.current_realm());
        let default = self.world.window_of(realm).prototype(interface);
        self.vm.prototype_from(target, default)
    }

    pub fn put(&mut self, object: ObjectId, name: &str, value: Value) {
        let key = self.vm.key(name);
        self.vm.define_value(object, key, value, Flags::ALL);
    }

    pub fn resolved(&mut self, value: Value) -> JsResult {
        let promise = self.vm.new_host_promise();
        self.vm.settle_promise(promise, Ok(value));
        Ok(promise.into())
    }

    // Exceptions.

    pub fn type_error<T>(&mut self, message: &str) -> JsResult<T> {
        self.vm.throw_type(message)
    }

    pub fn new_exception(&mut self, name: &str, message: &str) -> Value {
        let object = DomException::new(name, message).make(self).unwrap_or_default();
        self.add_stack(object, name, message);
        object
    }

    /// Tells an error where it was made, as others know that.
    fn add_stack(&mut self, error: Value, name: &str, message: &str) {
        let Value::Object(id) = error else { return };
        let title = if message.is_empty() { name.to_owned() } else { format!("{name}: {message}") };
        let stack = self.vm.trace_stack();
        let stack = self.vm.new_string(&format!("{title}\n{stack}"));
        let key = self.vm.key("stack");
        self.vm.define_value(id, key, stack, Flags::HIDDEN);
    }

    /// What the constructor of an error returns.
    pub fn construct_error(&mut self, error: DomException) -> JsResult {
        let (name, message) = (error.name.clone(), error.message.clone());
        let object = self.construct(error)?;
        self.add_stack(object, &name, &message);
        Ok(object)
    }

    /// Throws a `DOMException`.
    pub fn throw<T>(&mut self, name: &str, message: &str) -> JsResult<T> {
        Err(Error::Exception(self.new_exception(name, message)))
    }

    /// Runs `f` in the realm of an object, so that what it makes belongs there.
    pub fn in_realm<T>(&mut self, realm: u32, f: impl FnOnce(&mut Cx) -> T) -> T {
        let (world, this, call, interface) = (self.world.clone(), self.this, self.call, self.interface);
        self.vm.in_realm(realm, |vm| f(&mut Cx { vm, world, this, call, interface, is_elsewhere: true }))
    }

    /// Runs `f` in the realm of the object that a member was called on. What a
    /// member makes belongs there, even if the function is from elsewhere:
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-realm>
    pub fn in_own_realm<T>(&mut self, f: impl FnOnce(&mut Cx) -> T) -> T {
        if self.is_elsewhere || self.world.has_one_realm() {
            return f(self);
        }
        let current = self.vm.current_realm();
        let own = self.vm.host_object::<Platform>(self.this).map(|platform| platform.realm);
        match own.filter(|own| *own != current) {
            Some(own) => {
                self.world.home_lookups.set(self.world.home_lookups.get() + 1);
                self.in_realm(own, f)
            }
            None => f(self),
        }
    }
}
