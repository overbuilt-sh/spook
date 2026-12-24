//! The standard library.

mod array;
mod atomics;
mod buffer;
mod collection;
mod date;
mod disposable;
mod error;
mod function;
mod generator;
mod global;
mod intl;
mod iterator;
mod json;
mod math;
mod module_source;
mod number;
mod object;
mod promise;
mod proxy;
mod reflect;
mod regexp;
mod string;
mod symbol;
mod temporal;
mod typed_array;
mod uint8;
mod weak;

use crate::heap::{Atom, Flags, Kind, ObjectId, PropertyKey};
use crate::string::JsString;
use crate::value::Value;
use crate::vm::{Call, JsResult, NativeFunction, Realm, Vm};
pub(crate) use temporal::temporal_of;

type Native = fn(&mut Vm, &Call) -> JsResult;

/// A method's name: text, or a well-known symbol.
enum Key {
    Name(&'static str),
    Symbol(Atom),
}

impl From<&'static str> for Key {
    fn from(name: &'static str) -> Self {
        Self::Name(name)
    }
}

impl From<Atom> for Key {
    fn from(symbol: Atom) -> Self {
        Self::Symbol(symbol)
    }
}

impl Vm {
    /// The property key and the function name for a built-in.
    fn builtin_key(&mut self, key: Key, prefix: &str) -> (PropertyKey, Value) {
        match key {
            Key::Name(name) => {
                let atom = self.heap.intern(&JsString::from(name));
                (atom.into(), self.new_string(&format!("{prefix}{name}")))
            }
            Key::Symbol(atom) => {
                let text = format!("{prefix}[{}]", self.heap[atom].text);
                (atom.into(), self.new_string(&text))
            }
        }
    }

    fn method(&mut self, object: ObjectId, key: impl Into<Key>, length: u32, function: Native) -> ObjectId {
        let (key, name) = self.builtin_key(key.into(), "");
        let function = self.new_native(NativeFunction::Pointer(function), name, length, false, Vec::new());
        self.heap.put(object, key, function.into(), Flags::HIDDEN);
        function
    }

    fn methods(&mut self, object: ObjectId, list: &[(&'static str, u32, Native)]) {
        for (name, length, function) in list {
            self.method(object, *name, *length, *function);
        }
    }

    fn getter(&mut self, object: ObjectId, key: impl Into<Key>, function: Native) -> ObjectId {
        let (key, name) = self.builtin_key(key.into(), "get ");
        let function = self.new_native(NativeFunction::Pointer(function), name, 0, false, Vec::new());
        self.put_accessor(object, key, function.into(), Value::Undefined, Flags::CONFIGURABLE);
        function
    }

    /// Adds a setter to the property that `getter` made.
    fn setter(&mut self, object: ObjectId, key: impl Into<Key>, function: Native) {
        let (key, name) = self.builtin_key(key.into(), "set ");
        let function = self.new_native(NativeFunction::Pointer(function), name, 1, false, Vec::new());
        if let PropertyKey::Atom(key) = key
            && let Some((slot, _)) = self.heap.find_property(object, key)
            && let Value::Object(pair) = self.heap[object].slots[slot].get()
            && let Kind::Accessor { set, .. } = &mut self.heap[pair].kind
        {
            *set = Value::Object(function).into();
        }
    }

    /// `SetterThatIgnoresPrototypeProperties`
    fn set_unless_home(
        &mut self,
        this: Value,
        home: ObjectId,
        key: PropertyKey,
        value: Value,
    ) -> JsResult<()> {
        let Value::Object(object) = this else { return self.throw_type("Receiver is not an object") };
        if object == home {
            return self.throw_type("Cannot assign to this property of a built-in prototype");
        }
        if self.get_own_property(object, key)?.is_none() {
            return self.create_property_or_throw(object, key, value);
        }
        self.set(object, key, value)
    }

    fn constant(&mut self, object: ObjectId, name: &'static str, value: Value) {
        let key = self.heap.intern(&JsString::from(name));
        self.heap.put(object, key, value, Flags::NONE);
    }

    fn tag(&mut self, object: ObjectId, tag: &str) {
        let value = self.new_string(tag);
        self.heap.put(object, self.names.sym_to_string_tag, value, Flags::CONFIGURABLE);
    }

    /// Makes a constructor for `prototype` and a global variable for it.
    fn constructor(
        &mut self,
        name: &'static str,
        length: u32,
        function: Native,
        prototype: ObjectId,
    ) -> ObjectId {
        let constructor = self.hidden_constructor(name, length, function, prototype);
        self.define_global(name, constructor.into());
        constructor
    }

    fn hidden_constructor(
        &mut self,
        name: &'static str,
        length: u32,
        function: Native,
        prototype: ObjectId,
    ) -> ObjectId {
        let text = self.new_string(name);
        let constructor = self.new_native(NativeFunction::Pointer(function), text, length, true, Vec::new());
        self.heap.put(constructor, self.names.prototype, prototype.into(), Flags::NONE);
        self.heap.put(prototype, self.names.constructor, constructor.into(), Flags::HIDDEN);
        constructor
    }

    fn define_global(&mut self, name: &'static str, value: Value) {
        let global = self.global();
        let key = self.heap.intern(&JsString::from(name));
        self.heap.put(global, key, value, Flags::HIDDEN);
    }

    /// A new ordinary object inheriting from `%Object.prototype%`.
    fn new_prototype(&mut self) -> ObjectId {
        self.new_object()
    }

    fn species_getter(&mut self, constructor: ObjectId) {
        self.getter(constructor, self.names.sym_species, return_this);
    }

    /// Throws because a method was called on something it does not work on.
    fn wrong_receiver<T>(&mut self, method: &str, this: Value) -> JsResult<T> {
        let what = self.describe(this);
        self.throw_type(&format!("Method {method} called on incompatible receiver {what}"))
    }

    fn require_new(&mut self, call: &Call, name: &str) -> JsResult<()> {
        if call.is_construct() {
            return Ok(());
        }
        self.throw_type(&format!("Constructor {name} requires 'new'"))
    }

    fn require_callable(&mut self, value: Value) -> JsResult<()> {
        if self.is_callable(value) {
            return Ok(());
        }
        let what = self.describe(value);
        self.throw_type(&format!("{what} is not a function"))
    }
}

fn return_this(_: &mut Vm, call: &Call) -> JsResult {
    Ok(call.this())
}

/// Fills the current realm with its global object and everything on it.
pub(crate) fn set_up_realm(vm: &mut Vm) {
    let object_prototype = vm.heap.new_object(None, Kind::Ordinary);
    vm.intrinsics_mut().object_prototype = object_prototype;
    let function_prototype = vm.heap.new_object(Some(object_prototype), Kind::Ordinary);
    vm.intrinsics_mut().function_prototype = function_prototype;
    let global = vm.heap.new_object(Some(object_prototype), Kind::Ordinary);
    let index = vm.realm as usize;
    let realm: &mut Realm = &mut vm.realms[index];
    realm.global = global;
    realm.global_this = global;

    function::set_up(vm);
    object::set_up(vm);
    symbol::set_up(vm);
    error::set_up(vm);
    iterator::set_up(vm);
    array::set_up(vm);
    string::set_up(vm);
    number::set_up(vm);
    math::set_up(vm);
    json::set_up(vm);
    date::set_up(vm);
    regexp::set_up(vm);
    collection::set_up(vm);
    weak::set_up(vm);
    promise::set_up(vm);
    generator::set_up(vm);
    proxy::set_up(vm);
    reflect::set_up(vm);
    buffer::set_up(vm);
    typed_array::set_up(vm);
    uint8::set_up(vm);
    atomics::set_up(vm);
    disposable::set_up(vm);
    intl::set_up(vm);
    // Made when it is first used, because it is large.
    vm.define_global("Temporal", Value::Empty);
    global::set_up(vm);
}
