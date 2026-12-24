//! Decorators of classes: <https://github.com/tc39/proposal-decorators>
//!
//! A class with decorators first collects its methods, accessors and decorated
//! fields in a hidden record, which its scope holds. Once all of them are
//! known, the decorators run and the results become members of the class.

use super::*;
use crate::heap::{ClassElement, Decorations, ElementKind};
use crate::syntax::ast::MethodKind;

/// Whose functions from `addInitializer` are meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Initializers {
    /// Of a field, by its index in the record.
    Element(u16),
    /// Of all other elements that instances get.
    Instance,
    Static,
    Class,
}

impl Vm {
    fn decorations(&mut self, record: Value) -> &mut Decorations {
        if let Value::Object(id) = record
            && let Kind::Decorations(decorations) = &mut self.heap[id].kind
        {
            return decorations;
        }
        unreachable!("the compiler loads the record of the class")
    }

    /// `(decorator receiver)... -> record`
    pub(crate) fn new_decorations(&mut self, count: usize) {
        let class = self.pop_decorators(count);
        let record = Decorations { class, ..Decorations::default() };
        let record = self.heap.new_object(None, Kind::Decorations(Box::new(record)));
        self.push(record.into());
    }

    fn pop_decorators(&mut self, count: usize) -> Vec<(Value, Value)> {
        let values = self.stack.split_off(self.stack.len() - 2 * count);
        values.as_chunks().0.iter().map(|[decorator, this]| (decorator.get(), this.get())).collect()
    }

    /// `constructor prototype (decorator receiver)... key value record -> constructor prototype`
    pub(crate) fn add_class_element(
        &mut self,
        kind: ElementKind,
        is_static: bool,
        count: usize,
    ) -> JsResult<()> {
        // They stay on the stack until the element holds them.
        let (key, value, record) = (self.peek_at(2), self.peek_at(1), self.peek());
        let home = self.peek_at(3 + 2 * count + usize::from(is_static));
        let mut element = ClassElement::new(kind, is_static, key);
        match kind {
            ElementKind::Field => {}
            ElementKind::Method(kind) => {
                self.name_function(value, key, kind.prefix())?;
                self.set_home(value, home);
                element.value = value;
            }
            ElementKind::Accessor => (element.value, element.setter) = self.accessor_functions(key, value)?,
        }
        self.stack.truncate(self.stack.len() - 3);
        element.decorators = self.pop_decorators(count);
        self.decorations(record).elements.push(element);
        Ok(())
    }

    /// `constructor prototype record -> constructor prototype`
    pub(crate) fn decorate_elements(&mut self) -> JsResult<()> {
        let (class, prototype, record) = (self.peek_at(2), self.peek_at(1), self.peek());
        if let Value::Object(id) = class {
            let name = self.get(id, self.names.name)?;
            self.decorations(record).class_name = name;
        }
        let count = self.decorations(record).elements.len();
        for (is_field, is_static) in [(false, true), (false, false), (true, true), (true, false)] {
            for index in 0..count {
                let element = &self.decorations(record).elements[index];
                if (element.kind == ElementKind::Field) == is_field && element.is_static == is_static {
                    self.decorate_element(record, index)?;
                    if !is_field {
                        self.define_element(if is_static { class } else { prototype }, record, index)?;
                    }
                }
            }
        }
        self.stack.pop();
        Ok(())
    }

    fn decorate_element(&mut self, record: Value, index: usize) -> JsResult<()> {
        let decorators = std::mem::take(&mut self.decorations(record).elements[index].decorators);
        // Nothing else holds them while they run.
        for (decorator, this) in &decorators {
            self.heap.recent.extend([*decorator, *this].map(Packed::new));
        }
        for (decorator, this) in decorators.into_iter().rev() {
            let element = &self.decorations(record).elements[index];
            let (kind, value, setter) = (element.kind, element.value, element.setter);
            let initializers = match (kind, element.is_static) {
                (ElementKind::Field | ElementKind::Accessor, _) => Initializers::Element(index as u16),
                (_, true) => Initializers::Static,
                (_, false) => Initializers::Instance,
            };
            let argument = match kind {
                ElementKind::Field => Value::Undefined,
                ElementKind::Method(_) => value,
                ElementKind::Accessor => {
                    let pair = self.new_object();
                    self.heap.put(pair, self.names.get, value, Flags::ALL);
                    self.heap.put(pair, self.names.set, setter, Flags::ALL);
                    pair.into()
                }
            };
            let context = self.decorator_context(record, Some(index), initializers);
            let result = self.apply_decorator(record, decorator, this, &[argument, context])?;
            match kind {
                ElementKind::Accessor => match result {
                    Value::Undefined => {}
                    Value::Object(object) => {
                        let get = self.accessor_part(object, self.names.get)?;
                        let set = self.accessor_part(object, self.names.set)?;
                        let init = self.accessor_part(object, self.names.init)?;
                        let element = &mut self.decorations(record).elements[index];
                        element.value = get.unwrap_or(value);
                        element.setter = set.unwrap_or(setter);
                        element.initializers.extend(init);
                    }
                    _ => return self.throw_type("An accessor decorator must return an object or undefined"),
                },
                _ if result.is_undefined() => {}
                _ if !self.is_function(result) => {
                    return self.throw_type("A decorator must return a function or undefined");
                }
                ElementKind::Field => self.decorations(record).elements[index].initializers.push(result),
                ElementKind::Method(_) => self.decorations(record).elements[index].value = result,
            }
        }
        Ok(())
    }

    /// A function that the result of an accessor decorator has.
    fn accessor_part(&mut self, object: ObjectId, name: crate::heap::Atom) -> JsResult<Option<Value>> {
        let value = self.get(object, name)?;
        if value.is_undefined() {
            return Ok(None);
        }
        if !self.is_function(value) {
            let name = self.heap[name].text.to_string();
            return self.throw_type(&format!("'{name}' of a decorated accessor must be a function"));
        }
        self.heap.recent.push(value.into());
        Ok(Some(value))
    }

    fn apply_decorator(
        &mut self,
        record: Value,
        decorator: Value,
        this: Value,
        arguments: &[Value],
    ) -> JsResult {
        let result = self.call(decorator, this, arguments);
        // From now on, its `addInitializer` throws.
        self.decorations(record).applied += 1;
        let result = result?;
        self.heap.recent.push(result.into());
        Ok(result)
    }

    /// `CreateDecoratorContextObject`
    fn decorator_context(
        &mut self,
        record: Value,
        index: Option<usize>,
        initializers: Initializers,
    ) -> Value {
        let context = self.new_object();
        let decorations = self.decorations(record);
        let (applied, class_name) = (decorations.applied, decorations.class_name);
        let element = index.map(|index| &decorations.elements[index]);
        let element = element.map(|element| (element.kind, element.is_static, element.key));
        let kind = match element {
            None => "class",
            Some((ElementKind::Field, ..)) => "field",
            Some((ElementKind::Accessor, ..)) => "accessor",
            Some((ElementKind::Method(MethodKind::Method), ..)) => "method",
            Some((ElementKind::Method(MethodKind::Get), ..)) => "getter",
            Some((ElementKind::Method(MethodKind::Set), ..)) => "setter",
        };
        let kind_value = self.new_string(kind);
        self.put_value(context, "kind", kind_value);
        let mut name = class_name;
        if let Some((_, is_static, key)) = element {
            let is_private = self.is_private_name(key);
            name = match key {
                Value::Symbol(atom) if is_private => {
                    let text = self.heap[atom].text.clone();
                    self.new_js_string(text)
                }
                Value::Number(number) => self.new_string(&crate::numeric::number_to_string(number)),
                key => key,
            };
            let access = self.new_object();
            self.define_access(access, "has", 1, access_has, key);
            if kind != "setter" {
                self.define_access(access, "get", 1, access_get, key);
            }
            if matches!(kind, "field" | "accessor" | "setter") {
                self.define_access(access, "set", 2, access_set, key);
            }
            self.put_value(context, "access", access.into());
            self.put_value(context, "static", is_static.into());
            self.put_value(context, "private", is_private.into());
        }
        self.put_value(context, "name", name);
        let place = match initializers {
            Initializers::Element(index) => f64::from(index),
            Initializers::Instance => -1.0,
            Initializers::Static => -2.0,
            Initializers::Class => -3.0,
        };
        let captures = vec![record, f64::from(applied).into(), place.into()];
        let add = self.new_closure(add_initializer, 1, captures);
        self.name_native(add, "addInitializer");
        self.put_value(context, "addInitializer", add);
        context.into()
    }

    fn define_access(
        &mut self,
        access: ObjectId,
        name: &'static str,
        length: u32,
        function: fn(&mut Vm, &Call) -> JsResult,
        key: Value,
    ) {
        let function = self.new_closure(function, length, vec![key]);
        self.name_native(function, name);
        self.put_value(access, name, function);
    }

    fn name_native(&mut self, function: Value, name: &str) {
        let name = self.new_string(name);
        if let Value::Object(function) = function {
            self.heap.put(function, self.names.name, name, Flags::CONFIGURABLE);
        }
    }

    fn is_private_name(&self, key: Value) -> bool {
        matches!(key, Value::Symbol(atom) if self.heap.is_private(atom))
    }

    /// Makes an element that is not a field a member, unless its name is
    /// private: then the class or its instances get it later.
    fn define_element(&mut self, target: Value, record: Value, index: usize) -> JsResult<()> {
        let element = &self.decorations(record).elements[index];
        let (kind, key, value, setter) = (element.kind, element.key, element.value, element.setter);
        let Value::Object(target) = target else { return Ok(()) };
        if self.is_private_name(key) {
            return Ok(());
        }
        let key = self.to_property_key(key)?;
        let accessor =
            Descriptor { enumerable: Some(false), configurable: Some(true), ..Descriptor::default() };
        let descriptor = match kind {
            ElementKind::Field => return Ok(()),
            ElementKind::Method(MethodKind::Method) => Descriptor::data(value, Flags::HIDDEN),
            ElementKind::Method(MethodKind::Get) => Descriptor { get: Some(value), ..accessor },
            ElementKind::Method(MethodKind::Set) => Descriptor { set: Some(value), ..accessor },
            ElementKind::Accessor => Descriptor { get: Some(value), set: Some(setter), ..accessor },
        };
        self.define_or_throw(target, key, descriptor)
    }

    /// What an element with a private name became: a function, or a hidden pair
    /// of them for an accessor. `record -> value`
    pub(crate) fn decorated_element(&mut self, index: u32) {
        let record = self.peek();
        let element = &self.decorations(record).elements[index as usize];
        let (kind, get, set) = (element.kind, element.value, element.setter);
        let value = match kind {
            ElementKind::Accessor => {
                self.heap.new_object(None, Kind::Accessor { get: get.into(), set: set.into() }).into()
            }
            _ => get,
        };
        self.stack.pop();
        self.push(value);
    }

    /// `constructor prototype record -> class prototype`
    pub(crate) fn decorate_class(&mut self) -> JsResult<()> {
        let record = self.peek();
        let decorators = std::mem::take(&mut self.decorations(record).class);
        for (decorator, this) in &decorators {
            self.heap.recent.extend([*decorator, *this].map(Packed::new));
        }
        let place = self.stack.len() - 3;
        for (decorator, this) in decorators.into_iter().rev() {
            let context = self.decorator_context(record, None, Initializers::Class);
            let result =
                self.apply_decorator(record, decorator, this, &[self.stack[place].get(), context])?;
            if self.is_function(result) {
                self.stack[place] = result.into();
            } else if !result.is_undefined() {
                return self.throw_type("A class decorator must return a function or undefined");
            }
        }
        let class = self.stack[place].get();
        for index in 0..self.decorations(record).elements.len() {
            let element = &self.decorations(record).elements[index];
            let (kind, key, is_static) = (element.kind, element.key, element.is_static);
            if !is_static || !self.is_private_name(key) {
                continue;
            }
            let kind = match kind {
                ElementKind::Field => continue,
                ElementKind::Method(kind) => kind,
                ElementKind::Accessor => MethodKind::Method,
            };
            self.push(record);
            self.decorated_element(index as u32);
            let value = self.peek();
            self.install_private(class, key, value, kind)?;
            self.stack.pop();
        }
        self.stack.pop();
        Ok(())
    }

    /// Lets decorators change the first value of a field. `this key value record -> this key value`
    pub(crate) fn initialize_element(&mut self, index: u32) -> JsResult<()> {
        let (this, record) = (self.peek_at(3), self.peek());
        let initializers = self.decorations(record).elements[index as usize].initializers.clone();
        let at = self.stack.len() - 2;
        // The outermost decorator comes first.
        for initializer in initializers.into_iter().rev() {
            let value = self.call(initializer, this, &[self.stack[at].get()])?;
            self.stack[at] = value.into();
        }
        self.stack.pop();
        Ok(())
    }

    /// Calls what decorators gave to `addInitializer`. `this record -> this`
    pub(crate) fn run_initializers(&mut self, which: Initializers) -> JsResult<()> {
        let (this, record) = (self.peek_at(1), self.peek());
        for initializer in self.decorations(record).added(which).clone() {
            self.call(initializer, this, &[])?;
        }
        self.stack.pop();
        Ok(())
    }
}

impl Decorations {
    fn added(&mut self, which: Initializers) -> &mut Vec<Value> {
        match which {
            Initializers::Element(index) => &mut self.elements[index as usize].added,
            Initializers::Instance => &mut self.for_instances,
            Initializers::Static => &mut self.for_statics,
            Initializers::Class => &mut self.for_class,
        }
    }
}

fn add_initializer(vm: &mut Vm, call: &Call) -> JsResult {
    let (record, applied, place) = (call.capture(vm, 0), call.capture(vm, 1), call.capture(vm, 2));
    if Some(f64::from(vm.decorations(record).applied)) != applied.as_number() {
        return vm.throw_type("addInitializer can only be called while the decorator runs");
    }
    let initializer = call.arg(vm, 0);
    if !vm.is_function(initializer) {
        return vm.throw_type("An initializer must be a function");
    }
    let which = match place.as_number().unwrap_or_default() {
        -1.0 => Initializers::Instance,
        -2.0 => Initializers::Static,
        -3.0 => Initializers::Class,
        index => Initializers::Element(index as u16),
    };
    vm.decorations(record).added(which).push(initializer);
    Ok(Value::Undefined)
}

fn access_has(vm: &mut Vm, call: &Call) -> JsResult {
    let key = call.capture(vm, 0);
    let Value::Object(object) = call.arg(vm, 0) else {
        return vm.throw_type("'has' needs an object");
    };
    if let Value::Symbol(name) = key
        && vm.heap.is_private(name)
    {
        return Ok(vm.heap.find_property(object, name).is_some().into());
    }
    let key = vm.to_property_key(key)?;
    Ok(vm.has_property(object, key)?.into())
}

fn access_get(vm: &mut Vm, call: &Call) -> JsResult {
    let (object, key) = (call.arg(vm, 0), call.capture(vm, 0));
    if vm.is_private_name(key) {
        return vm.get_private(object, key);
    }
    let key = vm.to_property_key(key)?;
    vm.get_value(object, key)
}

fn access_set(vm: &mut Vm, call: &Call) -> JsResult {
    let (object, value, key) = (call.arg(vm, 0), call.arg(vm, 1), call.capture(vm, 0));
    if vm.is_private_name(key) {
        vm.set_private(object, key, value)?;
        return Ok(Value::Undefined);
    }
    let key = vm.to_property_key(key)?;
    let Value::Object(object) = object else { return vm.throw_type("'set' needs an object") };
    vm.set(object, key, value)?;
    Ok(Value::Undefined)
}
