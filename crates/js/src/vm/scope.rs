//! Globals, `with` and `eval` scopes, `for-in`, and other run-time support
//! for compiled code.

use super::property::Slot;
use super::*;
use crate::compiler::{Cache, Dynamic, FINALLY_THROW, Site};
use crate::heap::{Atom, AtomKind, DisposableStack, ForIn, PropertyKey, RegExp, Resource, ShapeId};
use crate::regexp::Program;

/// Marks a cache as holding the index of a lexical variable.
const LEXICAL: u32 = u32::MAX;

impl Vm {
    // Global variables.

    #[inline(always)]
    pub(crate) fn cached_global(&self, site: &Site) -> Option<Packed> {
        let cache = site.cache.get();
        let realm = &self.realms[self.realm as usize];
        if cache.epoch == LEXICAL {
            let value = realm.lexicals[cache.slot as usize].value;
            return (!value.is_empty()).then(|| value.into());
        }
        let global = &self.heap.objects[realm.global];
        let value = (global.shape == cache.shape).then(|| global.slots[cache.slot as usize]);
        value.filter(|v| !v.is_empty())
    }

    /// The value of a global variable, or `None` if there is no such thing.
    pub(crate) fn load_global(&mut self, site: &Site) -> JsResult<Option<Value>> {
        let name = site.key;
        let realm = &self.realms[self.realm as usize];
        let global = realm.global;
        if let Some(index) = realm.lexical_names.get(&name).copied() {
            let value = realm.lexicals[index as usize].value;
            if value.is_empty() {
                self.throw_uninitialized(name)?;
            }
            site.cache.set(Cache { slot: index, epoch: LEXICAL, ..Cache::EMPTY });
            return Ok(Some(value));
        }
        // Only its indexes can be special, see `Vm::set_global_class`.
        debug_assert!(self.heap[global].has_only_usual_names());
        if let Some((slot, flags)) = self.heap.find_property(global, name)
            && !flags.is_accessor()
        {
            site.cache.set(Cache { shape: self.heap[global].shape, slot: slot as u32, ..Cache::EMPTY });
            let value = self.heap[global].slots[slot].get();
            return Ok(Some(if value.is_empty() { self.materialize(global, slot) } else { value }));
        }
        if !self.has_property(global, name)? {
            return Ok(None);
        }
        self.get(global, name).map(Some)
    }

    pub(crate) fn store_global(&mut self, name: Atom, value: Value, strict: bool) -> JsResult<()> {
        let realm = &mut self.realms[self.realm as usize];
        if let Some(index) = realm.lexical_names.get(&name) {
            let lexical = &mut realm.lexicals[*index as usize];
            if lexical.value.is_empty() {
                return self.throw_uninitialized(name);
            }
            if lexical.is_constant {
                return self.throw_type("Assignment to constant variable.");
            }
            lexical.value = value;
            return Ok(());
        }
        let global = realm.global;
        debug_assert!(self.heap[global].has_only_usual_names());
        if let Some((slot, flags)) = self.heap.find_property(global, name)
            && flags.writable()
        {
            self.heap[global].slots[slot] = value.into();
            return Ok(());
        }
        if strict && !self.has_property(global, name)? {
            return self.throw_undefined(name);
        }
        if !self.set_with(global, name.into(), value, global.into())? && strict {
            return self.throw_read_only(name.into(), global.into());
        }
        Ok(())
    }

    #[cold]
    pub(crate) fn throw_undefined<T>(&mut self, name: Atom) -> JsResult<T> {
        let name = self.heap[name].text.to_string();
        self.throw_reference(&format!("{name} is not defined"))
    }

    /// `CreateGlobalFunctionBinding`
    pub(crate) fn declare_global_function(
        &mut self,
        name: Atom,
        function: Value,
        deletable: bool,
    ) -> JsResult<()> {
        let global = self.global();
        let existing = self.get_own_property(global, name.into())?;
        let descriptor = if existing.is_none_or(|p| p.flags.configurable()) {
            Descriptor::data(function, Flags::ALL.with(Flags::CONFIGURABLE, deletable))
        } else {
            Descriptor { value: Some(function), ..Descriptor::default() }
        };
        self.define_or_throw(global, name.into(), descriptor)?;
        self.set(global, name, function)
    }

    // `with` and variables made by `eval`.

    fn dynamic_scope(&self, environment: Option<EnvironmentId>, depth: u16) -> Option<ObjectId> {
        let id = self.environment_at(environment, depth);
        self.heap.environments[id].slots.first().and_then(|v| v.as_object())
    }

    pub(crate) fn resolve_dynamic(
        &mut self,
        code: &Code,
        index: usize,
        environment: Option<EnvironmentId>,
    ) -> JsResult {
        let dynamic = &code.dynamic[index];
        for (depth, is_with) in &dynamic.scopes {
            let Some(object) = self.dynamic_scope(environment, *depth) else { continue };
            if !self.has_property(object, dynamic.name)? {
                continue;
            }
            if *is_with {
                let unscopables = self.get(object, self.names.sym_unscopables)?;
                if let Value::Object(unscopables) = unscopables {
                    let blocked = self.get(unscopables, dynamic.name)?;
                    if self.to_boolean(blocked) {
                        continue;
                    }
                }
            }
            return Ok(object.into());
        }
        if dynamic.assigns_global {
            let realm = &self.realms[self.realm as usize];
            let global = realm.global;
            if !realm.lexical_names.contains_key(&dynamic.name) && !self.has_property(global, dynamic.name)? {
                return Ok(Value::Undefined);
            }
        }
        Ok(Value::Empty)
    }

    pub(crate) fn is_eval_vars(
        &self,
        object: ObjectId,
        environment: Option<EnvironmentId>,
        dynamic: &Dynamic,
    ) -> bool {
        let mut scopes = dynamic.scopes.iter().filter(|(_, is_with)| !is_with);
        scopes.any(|(depth, _)| self.dynamic_scope(environment, *depth) == Some(object))
    }

    pub(crate) fn load_dynamic(&mut self, object: Value, name: Atom, strict: bool) -> JsResult {
        let Value::Object(object) = object else { return self.throw_undefined(name) };
        if !self.has_property(object, name)? {
            return if strict { self.throw_undefined(name) } else { Ok(Value::Undefined) };
        }
        self.get(object, name)
    }

    pub(crate) fn store_dynamic(
        &mut self,
        object: Value,
        name: Atom,
        value: Value,
        strict: bool,
    ) -> JsResult<()> {
        let Value::Object(id) = object else { return self.throw_undefined(name) };
        if !self.has_property(id, name)? && strict {
            return self.throw_undefined(name);
        }
        if !self.set_with(id, name.into(), value, object)? && strict {
            return self.throw_read_only(name.into(), object);
        }
        Ok(())
    }

    // `for-in`.

    pub(crate) fn new_for_in(&mut self, value: Value) -> JsResult {
        let object = if value.is_nullish() { None } else { Some(self.to_object(value)?) };
        let is_alone = object.is_some_and(|object| !self.inherits_enumerable(object));
        let shape = object.map(|object| self.heap[object].shape);
        let shape = shape.filter(|shape| is_alone && self.heap.shapes[*shape].is_shared);
        let keys = match (object, shape) {
            (Some(object), Some(shape)) => match self.listed_keys(object, shape) {
                Some(keys) => keys,
                None => {
                    let mut keys = self.own_keys(object)?;
                    // What a shared shape says stays true.
                    let shape = &self.heap.shapes[shape];
                    keys.retain(|key| match key {
                        PropertyKey::Atom(name) => {
                            shape.find(*name).is_some_and(|(_, flags)| flags.enumerable())
                                && !self.heap.is_symbol(*key)
                        }
                        PropertyKey::Index(_) => true,
                    });
                    keys
                }
            },
            (Some(object), None) => self.own_keys(object)?,
            (None, _) => Vec::new(),
        };
        let state = ForIn { object, keys, position: 0, is_alone, shape, visited: Default::default() };
        Ok(self.heap.new_object(None, Kind::ForIn(Box::new(state))).into())
    }

    /// The properties that a loop over a plain object goes through, which its
    /// elements and its shape say in the right order. `None` for other objects.
    fn listed_keys(&self, object: ObjectId, shape: ShapeId) -> Option<Vec<PropertyKey>> {
        let data = &self.heap[object];
        if !matches!(data.kind, Kind::Ordinary | Kind::Array { .. }) {
            return None;
        }
        let shape = &self.heap.shapes[shape];
        let indices = data.elements.indices();
        let mut keys = Vec::with_capacity(indices.len() + shape.entries.len());
        keys.extend(indices.into_iter().map(PropertyKey::Index));
        let names = shape.keys().filter(|(_, _, flags)| flags.enumerable());
        let names = names.filter(|(name, ..)| matches!(self.heap[*name].kind, AtomKind::String));
        keys.extend(names.map(|(name, ..)| PropertyKey::Atom(name)));
        Some(keys)
    }

    /// Whether a loop over the properties of an object has to look for more
    /// than its own ones.
    fn inherits_enumerable(&self, object: ObjectId) -> bool {
        let mut next = Some(object);
        while let Some(id) = next {
            let data = &self.heap[id];
            let is_plain = match &data.kind {
                Kind::Ordinary
                | Kind::Array { .. }
                | Kind::Closure { .. }
                | Kind::Method { .. }
                | Kind::Native(_) => true,
                _ => id == object && !data.is_exotic(),
            };
            let has_some = || {
                !data.elements.is_empty()
                    || self.heap.shapes[data.shape].keys().any(|(_, _, flags)| flags.enumerable())
            };
            if !is_plain || (id != object && has_some()) {
                return true;
            }
            next = self.heap.prototype(id);
        }
        false
    }

    pub(crate) fn step_for_in(&mut self, iterator: Value) -> JsResult<Option<Value>> {
        let Value::Object(id) = iterator else { return Ok(None) };
        loop {
            self.tick()?;
            let Kind::ForIn(state) = &mut self.heap[id].kind else { return Ok(None) };
            let Some(object) = state.object else { return Ok(None) };
            let Some(key) = state.keys.get(state.position).copied() else {
                if state.is_alone {
                    state.object = None;
                    return Ok(None);
                }
                // On to the prototype, whose properties count unless hidden.
                let visited = std::mem::take(&mut state.keys);
                state.visited.extend(visited);
                let next = self.get_prototype_of(object)?;
                let keys = next.map_or(Ok(Vec::new()), |o| self.own_keys(o))?;
                if let Kind::ForIn(state) = &mut self.heap[id].kind {
                    state.object = next;
                    state.keys = keys;
                    state.position = 0;
                }
                continue;
            };
            state.position += 1;
            let (shape, is_alone) = (state.shape, state.is_alone);
            if let PropertyKey::Atom(_) = key
                && is_alone
                && shape == Some(self.heap[object].shape)
            {
                return Ok(Some(self.heap.key_value(key)));
            }
            let Kind::ForIn(state) = &self.heap[id].kind else { return Ok(None) };
            let is_hidden = !is_alone && state.visited.contains(&key);
            if is_hidden || self.heap.is_symbol(key) {
                continue;
            }
            if self.own_property_flags(object, key)?.is_some_and(Flags::enumerable) {
                return Ok(Some(self.heap.key_value(key)));
            }
        }
    }

    // Literals.

    pub(crate) fn template_object(&mut self, code: &Rc<Code>, index: usize) -> Value {
        let template = &code.templates[index];
        if let Some((realm, object)) = template.object.get()
            && realm == self.realm
        {
            return object.into();
        }
        let frozen = |vm: &mut Self, values: &[Value]| {
            let array = vm.new_array(values.to_vec());
            if let crate::heap::Elements::Dense(_, flags) = &mut vm.heap[array].elements {
                *flags = Flags::ENUMERABLE;
            }
            if let Kind::Array { length_writable, .. } = &mut vm.heap[array].kind {
                *length_writable = false;
            }
            array
        };
        let raw = frozen(self, &template.raw);
        self.heap[raw].extensible = false;
        let object = frozen(self, &template.cooked);
        self.heap.put(object, self.names.raw, raw.into(), Flags::NONE);
        self.heap[object].extensible = false;
        template.object.set(Some((self.realm, object)));
        code.is_old.set(false);
        self.new_code.push(Rc::clone(code));
        object.into()
    }

    pub(crate) fn new_regexp(&mut self, source: JsString, flags: JsString, program: Rc<Program>) -> ObjectId {
        let prototype = self.intrinsics().regexp_prototype;
        let kind = Kind::RegExp(Box::new(RegExp { source, flags, program }));
        let regexp = self.heap.new_object(Some(prototype), kind);
        self.heap.add_property(regexp, self.names.last_index, Value::Number(0.0), Flags::WRITABLE);
        regexp
    }

    // `using`.

    pub(crate) fn new_disposable_stack(&mut self) -> Value {
        self.heap.new_object(None, Kind::DisposableStack(Box::default())).into()
    }

    /// `CreateDisposableResource`: remembers how to dispose of `value`.
    pub(crate) fn add_disposable(&mut self, stack: Value, value: Value, is_async: bool) -> JsResult<()> {
        let mut resource =
            Resource { value, method: Value::Undefined, is_async, as_argument: false, ignores_result: false };
        if value.is_nullish() {
            if !is_async {
                return Ok(());
            }
        } else {
            if !value.is_object() {
                return self.throw_type("Only objects, null and undefined can be disposed");
            }
            if is_async {
                resource.method = self.get_method(value, self.names.sym_async_dispose)?;
            }
            if resource.method.is_undefined() {
                resource.method = self.get_method(value, self.names.sym_dispose)?;
                resource.ignores_result = is_async;
            }
            if resource.method.is_undefined() {
                return self.throw_type("The value has no dispose method");
            }
        }
        if let Value::Object(stack) = stack
            && let Kind::DisposableStack(stack) = &mut self.heap[stack].kind
        {
            stack.resources.push(resource);
        }
        Ok(())
    }

    /// Disposes until something has to be awaited, which is returned, or until
    /// there is nothing left, which gives `Empty`.
    ///
    /// The stack slots from `at` hold the resources and the completion so far.
    pub(crate) fn dispose_step(&mut self, at: usize) -> JsResult {
        let Value::Object(id) = self.stack[at].get() else { return Ok(Value::Empty) };
        loop {
            self.tick()?;
            let Kind::DisposableStack(stack) = &mut self.heap[id].kind else { return Ok(Value::Empty) };
            let DisposableStack { resources, needs_await, has_awaited, .. } = &mut **stack;
            let is_next_async = resources.last().is_some_and(|r| r.is_async);
            if *needs_await && !*has_awaited && !is_next_async {
                *needs_await = false;
                return Ok(Value::Undefined);
            }
            let Some(resource) = resources.pop() else { return Ok(Value::Empty) };
            if resource.method.is_undefined() {
                *needs_await = true;
                continue;
            }
            *has_awaited |= resource.is_async;
            let result = if resource.as_argument {
                self.call(resource.method, Value::Undefined, &[resource.value])
            } else {
                self.call(resource.method, resource.value, &[])
            };
            match result {
                Ok(value) if resource.is_async => {
                    return Ok(if resource.ignores_result { Value::Undefined } else { value });
                }
                Ok(_) => {}
                Err(Error::Exception(error)) => self.dispose_error(at, error),
                Err(error) => return Err(error),
            }
        }
    }

    /// Combines an error while disposing with the completion so far.
    pub(crate) fn dispose_error(&mut self, at: usize, error: Value) {
        let throws = Value::from(FINALLY_THROW);
        let error = if self.stack[at + 1].get() == throws {
            self.suppressed_error(error, self.stack[at + 2].get()).into()
        } else {
            error
        };
        self.stack[at + 1] = throws.into();
        self.stack[at + 2] = error.into();
    }

    pub(crate) fn suppressed_error(&mut self, error: Value, suppressed: Value) -> ObjectId {
        self.keep(error);
        let object = self.new_error(ErrorKind::Suppressed, "An error was suppressed during disposal");
        self.heap.put(object, self.names.error, error, Flags::HIDDEN);
        self.heap.put(object, self.names.suppressed, suppressed, Flags::HIDDEN);
        object
    }

    /// The names a global declaration may not use, or the error it causes.
    pub(crate) fn can_declare_function(&mut self, name: Atom) -> JsResult<bool> {
        let global = self.global();
        Ok(match self.get_own_property(global, PropertyKey::Atom(name))? {
            None => self.is_extensible(global)?,
            Some(property) => {
                property.flags.configurable()
                    || (matches!(property.slot, Slot::Data(_))
                        && property.flags.writable()
                        && property.flags.enumerable())
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits, NoHooks};

    #[test]
    fn loops_over_plain_objects_list_names_once() {
        let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
        let source = "Object.assign([7, 8], { a: 1, [Symbol()]: 1, b: 2 })";
        let Ok(value) = vm.run_script(source, "test.js") else { panic!("no object") };
        let Ok(Value::Object(list)) = vm.new_for_in(value) else { panic!("no loop") };
        let Kind::ForIn(state) = &vm.heap[list].kind else { panic!("no loop") };
        assert_eq!(state.keys.len(), 4);
        // Room for the symbol too, and none that came from growing.
        assert_eq!(state.keys.capacity(), 5);
    }

    #[test]
    fn computed_names_are_looked_up_once() {
        let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
        for source in ["({ a: 1 })", "[1]", "(() => 1)", "new Date(0)"] {
            let Ok(Value::Object(object)) = vm.run_script(source, "test.js") else { panic!("no object") };
            let key = vm.new_js_string("missing".into());
            assert_eq!(vm.get_index(object.into(), key).ok(), Some(Value::Undefined));
            let Ok(PropertyKey::Atom(name)) = vm.to_property_key(key) else { panic!("no name") };
            assert!(vm.loads.find(vm.heap[object].shape, name).is_some(), "{source}");
        }
    }
}
