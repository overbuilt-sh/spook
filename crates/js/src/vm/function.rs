//! Functions and classes as objects: creation, names, `super` and private members.

use super::*;
use crate::compiler::LazyCode;
use crate::heap::{Atom, AtomKind, Closure, Layout, PropertyKey};
use crate::syntax::ast::{FunctionKind, MethodKind};

impl Vm {
    /// A function object without any properties, to run a program's top level.
    pub(crate) fn bare_closure(&mut self, code: Rc<Code>, environment: Option<EnvironmentId>) -> Value {
        let code = Rc::new(LazyCode::from(code));
        let closure = Closure { code, environment, home: None, instance_init: None, realm: self.realm };
        self.heap.new_object(None, Kind::Closure(Box::new(closure))).into()
    }

    pub(crate) fn new_function(
        &mut self,
        code: Rc<LazyCode>,
        environment: Option<EnvironmentId>,
    ) -> ObjectId {
        let intrinsics = self.intrinsics();
        let (prototype, layout) = match (code.is_generator, code.is_async) {
            (false, false) if code.is_constructor() => (intrinsics.function_prototype, Layout::Constructor),
            (false, false) => (intrinsics.function_prototype, Layout::Function),
            (false, true) => (intrinsics.async_function_prototype, Layout::AsyncFunction),
            (true, false) => (intrinsics.generator_function_prototype, Layout::Generator),
            (true, true) => (intrinsics.async_generator_function_prototype, Layout::AsyncGenerator),
        };
        let has_prototype = code.is_generator || code.is_constructor();
        let (length, name) = (code.length, code.name);
        let closure = Closure { code, environment, home: None, instance_init: None, realm: self.realm };
        let name = self.heap.key_value(name.into());
        let properties = [
            (self.names.length, Value::from(length), Flags::CONFIGURABLE),
            (self.names.name, name, Flags::CONFIGURABLE),
            // Most functions never need it, so it is made on first use.
            (self.names.prototype, Value::Empty, Flags::WRITABLE),
        ];
        let properties = &properties[..if has_prototype { 3 } else { 2 }];
        self.heap.new_object_of(layout, prototype, Kind::Closure(Box::new(closure)), properties)
    }

    /// Creates a class from its constructor. Returns it and its `prototype`.
    pub(crate) fn new_class(
        &mut self,
        code: Rc<LazyCode>,
        environment: Option<EnvironmentId>,
        parent: Value,
        prototype_parent: Value,
    ) -> [Value; 2] {
        let names = self.names;
        let prototype = self.heap.new_object(prototype_parent.as_object(), Kind::Ordinary);
        let (length, name) = (code.length, code.name);
        let closure =
            Closure { code, environment, home: Some(prototype), instance_init: None, realm: self.realm };
        let class = self.heap.new_object(parent.as_object(), Kind::Closure(Box::new(closure)));
        self.heap.add_property(class, names.length, Value::from(length), Flags::CONFIGURABLE);
        let name = self.heap.key_value(name.into());
        self.heap.add_property(class, names.name, name, Flags::CONFIGURABLE);
        self.heap.add_property(class, names.prototype, prototype.into(), Flags::NONE);
        self.heap.add_property(prototype, names.constructor, class.into(), Flags::HIDDEN);
        [class.into(), prototype.into()]
    }

    /// Checks what follows `extends`. Returns the parent of the new prototype.
    pub(crate) fn class_parent(&mut self, parent: Value) -> JsResult {
        if parent == Value::Null {
            return Ok(Value::Null);
        }
        let Value::Object(object) = parent else { return self.bad_parent(parent) };
        if !self.is_constructor(parent) {
            return self.bad_parent(parent);
        }
        let prototype = self.get(object, self.names.prototype)?;
        if prototype.is_object() || prototype == Value::Null {
            return Ok(prototype);
        }
        self.throw_type("Class extends value does not have valid prototype property")
    }

    fn bad_parent(&mut self, parent: Value) -> JsResult {
        let what = self.describe(parent);
        self.throw_type(&format!("Class extends value {what} is not a constructor or null"))
    }

    /// `SetFunctionName`
    pub(crate) fn name_function(&mut self, function: Value, key: Value, prefix: &str) -> JsResult<()> {
        let Value::Object(function) = function else { return Ok(()) };
        let name = match key {
            Value::Symbol(atom) => {
                let text = self.heap[atom].text.clone();
                match self.heap[atom].kind {
                    AtomKind::Symbol { has_description: true, .. } => {
                        let mut out = crate::string::StringBuilder::new();
                        out.push_str("[");
                        out.push(&text);
                        out.push_str("]");
                        out.finish()
                    }
                    AtomKind::Symbol { .. } => JsString::empty(),
                    _ => text,
                }
            }
            key => self.to_js_string(key)?,
        };
        let name = if prefix.is_empty() {
            name
        } else {
            let mut out = crate::string::StringBuilder::new();
            out.push_str(prefix);
            out.push(&name);
            out.finish()
        };
        let name = self.new_js_string(name);
        self.heap.put(function, self.names.name, name, Flags::CONFIGURABLE);
        Ok(())
    }

    /// Sets the object whose prototype `super` refers to.
    pub(crate) fn set_home(&mut self, function: Value, home: Value) {
        if let Value::Object(function) = function
            && let Kind::Closure(closure) = &mut self.heap[function].kind
        {
            closure.home = home.as_object();
        }
    }

    /// `caller` and `arguments` of a function, which only old code has and
    /// reads. Their getter is `%ThrowTypeError%` for all functions.
    pub(crate) fn legacy_property(&mut self, get: Value, key: PropertyKey, function: Value) -> Option<Value> {
        let is_thrower = |realm: &Realm| get == Value::Object(realm.intrinsics.throw_type_error);
        let Kind::Closure(closure) = &self.heap[function.as_object()?].kind else { return None };
        if !closure.code.has_legacy_properties() || !self.realms.iter().any(is_thrower) {
            return None;
        }
        let function_of = |frame: &Frame| self.stack[frame.base - 2].get();
        let Some(index) = self.frames.iter().rposition(|frame| function_of(frame) == function) else {
            return Some(Value::Null);
        };
        if key == PropertyKey::Atom(self.names.arguments) {
            let frame = &self.frames[index];
            if !frame.code.keeps_arguments {
                return Some(Value::Null);
            }
            let arguments = frame.arguments.clone();
            return Some(self.new_arguments(arguments, function));
        }
        // Code of `eval` belongs to the function around it.
        let mut callers = self.frames[..index].iter().rev();
        let caller = callers.find(|frame| frame.code.kind != FunctionKind::Eval);
        let realm = closure.realm;
        let caller = caller.map(function_of).filter(|caller| {
            let kind = caller.as_object().map(|caller| &self.heap[caller].kind);
            matches!(kind, Some(Kind::Closure(c)) if c.realm == realm && c.code.can_be_caller())
        });
        Some(caller.unwrap_or(Value::Null))
    }

    fn new_arguments(&mut self, arguments: Vec<Packed>, callee: Value) -> Value {
        let intrinsics = self.intrinsics();
        let (prototype, values) = (intrinsics.object_prototype, intrinsics.array_values);
        let object = self.heap.new_object(Some(prototype), Kind::Arguments(None));
        self.heap.put(object, self.names.length, Value::from(arguments.len()), Flags::HIDDEN);
        self.heap[object].elements = crate::heap::Elements::from_vec(arguments);
        self.heap.put(object, self.names.sym_iterator, values.into(), Flags::HIDDEN);
        self.heap.put(object, self.names.callee, callee, Flags::HIDDEN);
        object.into()
    }

    // `super`.

    /// `GetSuperBase`
    pub(crate) fn home_prototype(&mut self, function: Value) -> JsResult<Option<ObjectId>> {
        let home = match function {
            Value::Object(f) => match &self.heap[f].kind {
                Kind::Closure(closure) => closure.home,
                _ => None,
            },
            _ => None,
        };
        home.map_or(Ok(None), |home| self.get_prototype_of(home))
    }

    pub(crate) fn get_super(&mut self, this: Value, key: Value, base: Value) -> JsResult {
        let key = self.to_property_key(key)?;
        match base {
            Value::Object(prototype) => self.get_with(prototype, key, this),
            _ => self.get_value(Value::Null, key),
        }
    }

    pub(crate) fn set_super(
        &mut self,
        this: Value,
        key: Value,
        base: Value,
        value: Value,
        strict: bool,
    ) -> JsResult<()> {
        let key = self.to_property_key(key)?;
        let Value::Object(prototype) = base else {
            return self.throw_type("Cannot set properties of null");
        };
        if !self.set_with(prototype, key, value, this)? && strict {
            return self.throw_read_only(key, this);
        }
        Ok(())
    }

    /// The constructor that `super()` calls in `function`.
    pub(crate) fn super_constructor(&mut self, function: Value) -> JsResult {
        let parent = match function {
            Value::Object(function) => self.get_prototype_of(function)?,
            _ => None,
        };
        Ok(parent.into())
    }

    pub(crate) fn check_super_constructor(&mut self, parent: Value) -> JsResult<()> {
        if !self.is_constructor(parent) {
            return self.throw_type("Super constructor is not a constructor");
        }
        Ok(())
    }

    // Private members are properties whose keys scripts cannot get hold of.

    fn private_member(&mut self, object: Value, name: Value) -> JsResult<(ObjectId, Atom, usize, Flags)> {
        let Value::Symbol(name) = name else { return self.throw_type("Not a private name") };
        if let Value::Object(object) = object
            && let Some((slot, flags)) = self.heap.find_property(object, name)
        {
            return Ok((object, name, slot, flags));
        }
        let name = self.heap[name].text.to_string();
        self.throw_type(&format!(
            "Cannot access private member {name} of an object whose class did not declare it"
        ))
    }

    pub(crate) fn get_private(&mut self, object: Value, name: Value) -> JsResult {
        let (id, name, slot, flags) = self.private_member(object, name)?;
        let value = self.heap[id].slots[slot].get();
        if !flags.is_accessor() {
            return Ok(value);
        }
        if let Value::Object(pair) = value
            && let Kind::Accessor { get, .. } = self.heap[pair].kind
            && get != Packed::UNDEFINED
        {
            return self.call(get.get(), object, &[]);
        }
        let name = self.heap[name].text.to_string();
        self.throw_type(&format!("'{name}' was defined without a getter"))
    }

    pub(crate) fn set_private(&mut self, object: Value, name: Value, value: Value) -> JsResult<()> {
        let (id, name, slot, flags) = self.private_member(object, name)?;
        if flags.writable() {
            self.heap[id].slots[slot] = value.into();
            return Ok(());
        }
        if flags.is_accessor()
            && let Value::Object(pair) = self.heap[id].slots[slot].get()
            && let Kind::Accessor { set, .. } = self.heap[pair].kind
            && set != Packed::UNDEFINED
        {
            self.call(set.get(), object, &[value])?;
            return Ok(());
        }
        let name = self.heap[name].text.to_string();
        self.throw_type(&format!("Private member '{name}' is not writable"))
    }

    pub(crate) fn add_private(
        &mut self,
        object: Value,
        name: Value,
        value: Value,
        flags: Flags,
    ) -> JsResult<()> {
        let (Value::Object(object), Value::Symbol(name)) = (object, name) else { return Ok(()) };
        if self.heap.find_property(object, name).is_some() {
            return self.throw_type("Cannot initialize the same private member twice on one object");
        }
        if !self.heap[object].extensible {
            return self.throw_type("Cannot add a private member to an object that is not extensible");
        }
        self.heap.add_property(object, name, value, flags);
        Ok(())
    }

    pub(crate) fn add_private_method(
        &mut self,
        object: Value,
        name: Value,
        function: Value,
        kind: MethodKind,
    ) -> JsResult<()> {
        self.name_function(function, name, kind.prefix())?;
        self.set_home_if_unset(function, object);
        self.install_private(object, name, function, kind)
    }

    /// Gives an object a private method or a half of an accessor. A method can
    /// also be a hidden pair of functions, for a whole accessor.
    pub(crate) fn install_private(
        &mut self,
        object: Value,
        name: Value,
        function: Value,
        kind: MethodKind,
    ) -> JsResult<()> {
        if let Value::Object(pair) = function
            && let Kind::Accessor { .. } = self.heap[pair].kind
        {
            return self.add_private(object, name, function, Flags::ACCESSOR);
        }
        let new = match kind {
            MethodKind::Method => return self.add_private(object, name, function, Flags::NONE),
            MethodKind::Get => (function, Value::Undefined),
            MethodKind::Set => (Value::Undefined, function),
        };
        let (Value::Object(id), Value::Symbol(atom)) = (object, name) else { return Ok(()) };
        // The other half may be there already.
        if let Some((slot, _)) = self.heap.find_property(id, atom)
            && let Value::Object(pair) = self.heap[id].slots[slot].get()
            && let Kind::Accessor { get, set } = &mut self.heap[pair].kind
        {
            let half = if kind == MethodKind::Get { get } else { set };
            if *half == Packed::UNDEFINED {
                *half = function.into();
                return Ok(());
            }
        }
        let pair = self.heap.new_object(None, Kind::Accessor { get: new.0.into(), set: new.1.into() });
        self.add_private(object, name, pair.into(), Flags::ACCESSOR)
    }

    fn set_home_if_unset(&mut self, function: Value, home: Value) {
        if let Value::Object(id) = function
            && let Kind::Closure(closure) = &self.heap[id].kind
            && closure.home.is_none()
        {
            self.set_home(function, home);
        }
    }

    /// The getter and setter of an `accessor` field.
    pub(crate) fn accessor_functions(&mut self, key: Value, storage: Value) -> JsResult<(Value, Value)> {
        let get = self.new_closure(accessor_get, 0, vec![storage]);
        let set = self.new_closure(accessor_set, 1, vec![storage]);
        self.name_function(get, key, "get ")?;
        self.name_function(set, key, "set ")?;
        Ok((get, set))
    }

    /// Defines the getter and setter of an `accessor` field.
    pub(crate) fn define_accessor_field(
        &mut self,
        target: Value,
        key: Value,
        storage: Value,
    ) -> JsResult<()> {
        let Value::Object(object) = target else { return Ok(()) };
        let (get, set) = self.accessor_functions(key, storage)?;
        let key = self.to_property_key(key)?;
        self.put_accessor(object, key, get, set, Flags::CONFIGURABLE);
        Ok(())
    }
}

fn accessor_get(vm: &mut Vm, call: &Call) -> JsResult {
    vm.get_private(call.this, call.capture(vm, 0))
}

fn accessor_set(vm: &mut Vm, call: &Call) -> JsResult {
    let value = call.arg(vm, 0);
    vm.set_private(call.this, call.capture(vm, 0), value)?;
    Ok(Value::Undefined)
}
