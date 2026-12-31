//! `Proxy`: every internal method calls a trap and checks what it answers.

use super::*;
use crate::heap::Proxy;
use crate::vm::{Descriptor, Property, Slot};

pub(super) fn set_up(vm: &mut Vm) {
    let name = vm.new_string("Proxy");
    let construct = NativeFunction::Pointer(|vm, call| {
        vm.require_new(call, "Proxy")?;
        create(vm, call)
    });
    let proxy = vm.new_native(construct, name, 2, true, Vec::new());
    vm.define_global("Proxy", proxy.into());
    vm.methods(
        proxy,
        &[("revocable", 2, |vm, call| {
            let proxy = create(vm, call)?;
            let revoke = |vm: &mut Vm, call: &Call| {
                if let Value::Object(id) = call.capture(vm, 0)
                    && let Kind::Proxy(proxy) = &mut vm.heap[id].kind
                {
                    proxy.parts = None;
                }
                call.set_capture(vm, 0, Value::Null);
                Ok(Value::Undefined)
            };
            let revoke = vm.new_closure(revoke, 0, vec![proxy]);
            let result = vm.new_object();
            vm.heap.put(result, vm.names.proxy, proxy, Flags::ALL);
            vm.heap.put(result, vm.names.revoke, revoke, Flags::ALL);
            Ok(result.into())
        })],
    );
    vm.intrinsics_mut().proxy = proxy;
}

fn create(vm: &mut Vm, call: &Call) -> JsResult {
    let (Value::Object(target), Value::Object(handler)) = (call.arg(vm, 0), call.arg(vm, 1)) else {
        return vm.throw_type("Cannot create proxy with a non-object as target or handler");
    };
    let callable = vm.is_callable(target.into());
    let constructor = vm.is_constructor(target.into());
    let kind = Kind::Proxy(Proxy { parts: Some((target, handler)), callable, constructor });
    Ok(vm.heap.new_object(None, kind).into())
}

/// The target, the handler and the trap, which is undefined if there is none.
struct Trap {
    target: ObjectId,
    handler: Value,
    function: Value,
}

impl Vm {
    fn proxy_trap(&mut self, proxy: ObjectId, name: Atom) -> JsResult<Trap> {
        self.check_native_stack()?;
        let Kind::Proxy(Proxy { parts: Some((target, handler)), .. }) = self.heap[proxy].kind else {
            let name = self.heap[name].text.to_string();
            return self.throw_type(&format!("Cannot perform '{name}' on a proxy that has been revoked"));
        };
        self.keep(target.into());
        let handler = self.keep(handler.into());
        let function = self.get_method(handler, name)?;
        Ok(Trap { target, handler, function })
    }

    fn call_trap(&mut self, trap: &Trap, arguments: &[Value]) -> JsResult {
        let mut all = [Value::Undefined; 4];
        all[0] = trap.target.into();
        // No trap gets more than three things besides the target.
        all[1..=arguments.len()].copy_from_slice(arguments);
        self.call(trap.function, trap.handler, &all[..=arguments.len()])
    }

    /// Whether a trap can say what it wants about a property of the target, as
    /// that is not there or can still change.
    fn is_free(&self, target: ObjectId, key: PropertyKey) -> bool {
        let PropertyKey::Atom(name) = key else { return false };
        // Arrays and strings have a length that is not in their shape.
        name != self.names.length
            && self.heap[target].has_only_usual_names()
            && self.heap.find_property(target, name).is_none_or(|(_, flags)| flags.configurable())
    }

    fn call_trap_for_bool(&mut self, trap: &Trap, arguments: &[Value]) -> JsResult<bool> {
        let result = self.call_trap(trap, arguments)?;
        Ok(self.to_boolean(result))
    }

    /// Throws because a trap's answer contradicts the target.
    fn throw_invariant<T>(&mut self, trap: Atom, key: Option<PropertyKey>) -> JsResult<T> {
        let trap = self.heap[trap].text.to_string();
        let key = key.map_or(String::new(), |k| format!(" for property '{}'", self.heap.key_text(k)));
        self.throw_type(&format!("'{trap}' on proxy: the trap result{key} is inconsistent with the target"))
    }

    pub(crate) fn proxy_get_own_property(
        &mut self,
        proxy: ObjectId,
        key: PropertyKey,
    ) -> JsResult<Option<Property>> {
        let name = self.names.get_own_property_descriptor;
        if self.is_private_key(key) {
            return Ok(self.ordinary_own_property(proxy, key));
        }
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.get_own_property(trap.target, key);
        }
        let key_value = self.heap.key_value(key);
        let result = self.call_trap(&trap, &[key_value])?;
        if !result.is_object() && !result.is_undefined() {
            return self.throw_invariant(name, Some(key));
        }
        let current = self.get_own_property(trap.target, key)?;
        if result.is_undefined() {
            let Some(current) = current else { return Ok(None) };
            if !current.flags.configurable() || !self.is_extensible(trap.target)? {
                return self.throw_invariant(name, Some(key));
            }
            return Ok(None);
        }
        let extensible = self.is_extensible(trap.target)?;
        let mut descriptor = self.to_descriptor(result)?;
        // `CompletePropertyDescriptor`
        if descriptor.is_accessor() {
            descriptor.get.get_or_insert_default();
            descriptor.set.get_or_insert_default();
        } else {
            descriptor.value.get_or_insert_default();
            descriptor.writable.get_or_insert_default();
        }
        descriptor.enumerable.get_or_insert_default();
        let configurable = *descriptor.configurable.get_or_insert_default();
        if !self.is_compatible(extensible, &descriptor, current) {
            return self.throw_invariant(name, Some(key));
        }
        if !configurable {
            let is_wrong = match current {
                None => true,
                Some(current) => {
                    current.flags.configurable()
                        || (descriptor.writable == Some(false) && current.flags.writable())
                }
            };
            if is_wrong {
                return self.throw_invariant(name, Some(key));
            }
        }
        let flags = Flags::NONE
            .with(Flags::ENUMERABLE, descriptor.enumerable == Some(true))
            .with(Flags::CONFIGURABLE, configurable)
            .with(Flags::WRITABLE, descriptor.writable == Some(true));
        let slot = match (descriptor.get, descriptor.set) {
            (Some(get), Some(set)) => Slot::Accessor { get, set },
            _ => Slot::Data(descriptor.value.unwrap_or_default()),
        };
        Ok(Some(Property { slot, flags }))
    }

    pub(crate) fn is_private_key(&self, key: PropertyKey) -> bool {
        matches!(key, PropertyKey::Atom(atom) if self.heap.is_private(atom))
    }

    /// `IsCompatiblePropertyDescriptor`
    fn is_compatible(&mut self, extensible: bool, new: &Descriptor, current: Option<Property>) -> bool {
        let Some(current) = current else { return extensible };
        // Trying it on a scratch object gives the same answer.
        let scratch = self.heap.new_object(None, Kind::Ordinary);
        let key = self.names.value;
        match current.slot {
            Slot::Data(value) => self.heap.put(scratch, key, value, current.flags),
            Slot::Accessor { get, set } => self.put_accessor(scratch, key, get, set, current.flags),
        }
        self.ordinary_define(scratch, key.into(), *new)
    }

    pub(crate) fn proxy_define(
        &mut self,
        proxy: ObjectId,
        key: PropertyKey,
        descriptor: Descriptor,
    ) -> JsResult<bool> {
        if self.is_private_key(key) {
            return Ok(self.ordinary_define(proxy, key, descriptor));
        }
        let name = self.names.define_property;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.define_own_property(trap.target, key, descriptor);
        }
        let key_value = self.heap.key_value(key);
        let object = self.from_descriptor(descriptor);
        if !self.call_trap_for_bool(&trap, &[key_value, object])? {
            return Ok(false);
        }
        let current = self.get_own_property(trap.target, key)?;
        let extensible = self.is_extensible(trap.target)?;
        let makes_fixed = descriptor.configurable == Some(false);
        let is_wrong = match current {
            None => !extensible || makes_fixed,
            Some(property) => {
                let flags = property.flags;
                !self.is_compatible(extensible, &descriptor, current)
                    || (makes_fixed && flags.configurable())
                    || (matches!(property.slot, Slot::Data(_))
                        && !flags.configurable()
                        && flags.writable()
                        && descriptor.writable == Some(false))
            }
        };
        if is_wrong { self.throw_invariant(name, Some(key)) } else { Ok(true) }
    }

    pub(crate) fn proxy_has(&mut self, proxy: ObjectId, key: PropertyKey) -> JsResult<bool> {
        let name = self.names.has;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.has_property(trap.target, key);
        }
        let key_value = self.heap.key_value(key);
        let result = self.call_trap_for_bool(&trap, &[key_value])?;
        if !result
            && let Some(property) = self.get_own_property(trap.target, key)?
            && (!property.flags.configurable() || !self.is_extensible(trap.target)?)
        {
            return self.throw_invariant(name, Some(key));
        }
        Ok(result)
    }

    pub(crate) fn proxy_get(&mut self, proxy: ObjectId, key: PropertyKey, receiver: Value) -> JsResult {
        let name = self.names.get;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.get_with(trap.target, key, receiver);
        }
        let key_value = self.heap.key_value(key);
        let result = self.call_trap(&trap, &[key_value, receiver])?;
        if self.is_free(trap.target, key) {
            return Ok(result);
        }
        if let Some(property) = self.get_own_property(trap.target, key)?
            && !property.flags.configurable()
        {
            let is_wrong = match property.slot {
                Slot::Data(value) => !property.flags.writable() && !self.same_value(value, result),
                Slot::Accessor { get, .. } => get.is_undefined() && !result.is_undefined(),
            };
            if is_wrong {
                return self.throw_invariant(name, Some(key));
            }
        }
        Ok(result)
    }

    pub(crate) fn proxy_set(
        &mut self,
        proxy: ObjectId,
        key: PropertyKey,
        value: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        let name = self.names.set;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.set_with(trap.target, key, value, receiver);
        }
        let key_value = self.heap.key_value(key);
        if !self.call_trap_for_bool(&trap, &[key_value, value, receiver])? {
            return Ok(false);
        }
        if self.is_free(trap.target, key) {
            return Ok(true);
        }
        if let Some(property) = self.get_own_property(trap.target, key)?
            && !property.flags.configurable()
        {
            let is_wrong = match property.slot {
                Slot::Data(current) => !property.flags.writable() && !self.same_value(current, value),
                Slot::Accessor { set, .. } => set.is_undefined(),
            };
            if is_wrong {
                return self.throw_invariant(name, Some(key));
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_delete(&mut self, proxy: ObjectId, key: PropertyKey) -> JsResult<bool> {
        let name = self.names.delete_property;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.delete(trap.target, key);
        }
        let key_value = self.heap.key_value(key);
        if !self.call_trap_for_bool(&trap, &[key_value])? {
            return Ok(false);
        }
        if let Some(property) = self.get_own_property(trap.target, key)?
            && (!property.flags.configurable() || !self.is_extensible(trap.target)?)
        {
            return self.throw_invariant(name, Some(key));
        }
        Ok(true)
    }

    pub(crate) fn proxy_own_keys(&mut self, proxy: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let name = self.names.own_keys;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.own_keys(trap.target);
        }
        let result = self.call_trap(&trap, &[])?;
        let mut keys = Vec::new();
        let mut seen = crate::hash::FastSet::default();
        for value in self.list_from_array_like(result)? {
            if !matches!(value, Value::String(_) | Value::Symbol(_)) {
                let what = self.describe(value);
                return self.throw_type(&format!("{what} is not a valid property name"));
            }
            let key = self.to_property_key(value)?;
            if !seen.insert(key) {
                return self.throw_invariant(name, Some(key));
            }
            keys.push(key);
        }
        let extensible = self.is_extensible(trap.target)?;
        let target_keys = self.own_keys(trap.target)?;
        for key in &target_keys {
            let property = self.get_own_property(trap.target, *key)?;
            let is_fixed = property.is_some_and(|p| !p.flags.configurable());
            if (is_fixed || !extensible) && !seen.contains(key) {
                return self.throw_invariant(name, Some(*key));
            }
        }
        if !extensible && keys.len() != target_keys.len() {
            return self.throw_invariant(name, None);
        }
        Ok(keys)
    }

    pub(crate) fn proxy_get_prototype_of(&mut self, proxy: ObjectId) -> JsResult<Option<ObjectId>> {
        let name = self.names.get_prototype_of;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.get_prototype_of(trap.target);
        }
        let prototype = match self.call_trap(&trap, &[])? {
            Value::Object(prototype) => Some(prototype),
            Value::Null => None,
            _ => return self.throw_invariant(name, None),
        };
        if !self.is_extensible(trap.target)? && self.get_prototype_of(trap.target)? != prototype {
            return self.throw_invariant(name, None);
        }
        Ok(prototype)
    }

    pub(crate) fn proxy_set_prototype_of(
        &mut self,
        proxy: ObjectId,
        prototype: Option<ObjectId>,
    ) -> JsResult<bool> {
        let name = self.names.set_prototype_of;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.set_prototype_of(trap.target, prototype);
        }
        if !self.call_trap_for_bool(&trap, &[prototype.into()])? {
            return Ok(false);
        }
        if !self.is_extensible(trap.target)? && self.get_prototype_of(trap.target)? != prototype {
            return self.throw_invariant(name, None);
        }
        Ok(true)
    }

    pub(crate) fn proxy_is_extensible(&mut self, proxy: ObjectId) -> JsResult<bool> {
        let name = self.names.is_extensible;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.is_extensible(trap.target);
        }
        let result = self.call_trap_for_bool(&trap, &[])?;
        if result != self.is_extensible(trap.target)? {
            return self.throw_invariant(name, None);
        }
        Ok(result)
    }

    pub(crate) fn proxy_prevent_extensions(&mut self, proxy: ObjectId) -> JsResult<bool> {
        let name = self.names.prevent_extensions;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.prevent_extensions(trap.target);
        }
        let result = self.call_trap_for_bool(&trap, &[])?;
        if result && self.is_extensible(trap.target)? {
            return self.throw_invariant(name, None);
        }
        Ok(result)
    }

    pub(crate) fn proxy_call(&mut self, proxy: ObjectId, this: Value, arguments: &[Value]) -> JsResult {
        let name = self.names.apply;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.call(trap.target.into(), this, arguments);
        }
        let list = self.new_array(arguments.to_vec());
        self.call_trap(&trap, &[this, list.into()])
    }

    pub(crate) fn proxy_construct(
        &mut self,
        proxy: ObjectId,
        arguments: &[Value],
        new_target: Value,
    ) -> JsResult {
        let name = self.names.construct;
        let trap = self.proxy_trap(proxy, name)?;
        if trap.function.is_undefined() {
            return self.construct(trap.target.into(), arguments, new_target);
        }
        let list = self.new_array(arguments.to_vec());
        let result = self.call_trap(&trap, &[list.into(), new_target])?;
        if !result.is_object() {
            return self.throw_type("proxy [[Construct]] must return an object");
        }
        Ok(result)
    }
}
