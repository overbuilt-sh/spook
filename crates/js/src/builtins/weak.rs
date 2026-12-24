//! `WeakMap`, `WeakSet`, `WeakRef` and `FinalizationRegistry`.

use super::function::can_be_held_weakly;
use super::*;
use crate::heap::{FinalizationCell, FinalizationRegistry, WeakKey};
use crate::vm::Error;

pub(super) fn set_up(vm: &mut Vm) {
    set_up_weak_map(vm);
    set_up_weak_set(vm);
    set_up_weak_ref(vm);
    set_up_registry(vm);
}

fn weak_key(vm: &Vm, value: Value) -> Option<WeakKey> {
    if !can_be_held_weakly(vm, value) {
        return None;
    }
    match value {
        Value::Object(id) => Some(WeakKey::Object(id)),
        Value::Symbol(atom) => Some(WeakKey::Symbol(atom)),
        _ => None,
    }
}

type WeakData = crate::hash::FastMap<WeakKey, Value>;

fn weak_data(vm: &mut Vm, this: Value, is_set: bool) -> JsResult<&mut WeakData> {
    let found = match this {
        Value::Object(id) => match vm.heap[id].kind {
            Kind::WeakMap(_) => !is_set,
            Kind::WeakSet(_) => is_set,
            _ => false,
        },
        _ => false,
    };
    if !found {
        let name = if is_set { "WeakSet.prototype.has" } else { "WeakMap.prototype.get" };
        return vm.wrong_receiver(name, this);
    }
    match this.as_object().map(|id| &mut vm.heap[id].kind) {
        Some(Kind::WeakMap(data) | Kind::WeakSet(data)) => Ok(data),
        _ => Err(Error::Terminated),
    }
}

fn insert(vm: &mut Vm, this: Value, key: Value, value: Value, is_set: bool) -> JsResult<()> {
    weak_data(vm, this, is_set)?;
    let Some(key) = weak_key(vm, key) else {
        let what = vm.describe(key);
        return vm.throw_type(&format!("Invalid value used as weak key: {what}"));
    };
    weak_data(vm, this, is_set)?.insert(key, value);
    vm.heap.allocated += 48;
    Ok(())
}

fn has(vm: &mut Vm, call: &Call, is_set: bool) -> JsResult {
    let key = weak_key(vm, call.arg(vm, 0));
    let data = weak_data(vm, call.this(), is_set)?;
    Ok(key.is_some_and(|k| data.contains_key(&k)).into())
}

fn delete(vm: &mut Vm, call: &Call, is_set: bool) -> JsResult {
    let key = weak_key(vm, call.arg(vm, 0));
    let data = weak_data(vm, call.this(), is_set)?;
    Ok(key.is_some_and(|k| data.remove(&k).is_some()).into())
}

fn set_up_weak_map(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let constructor = vm.constructor(
        "WeakMap",
        0,
        |vm, call| {
            vm.require_new(call, "WeakMap")?;
            let map =
                vm.create_from(call.new_target(), |i| i.weak_map_prototype, Kind::WeakMap(Box::default()))?;
            super::collection::fill(vm, map, call.arg(vm, 0), false)
        },
        prototype,
    );
    fn get(vm: &mut Vm, call: &Call) -> JsResult<Option<Value>> {
        let key = weak_key(vm, call.arg(vm, 0));
        let data = weak_data(vm, call.this(), false)?;
        Ok(key.and_then(|k| data.get(&k).copied()))
    }
    fn require_key(vm: &mut Vm, call: &Call) -> JsResult<()> {
        if weak_key(vm, call.arg(vm, 0)).is_none() {
            return vm.throw_type("Invalid value used as weak map key");
        }
        Ok(())
    }
    vm.methods(
        prototype,
        &[
            ("delete", 1, |vm, call| delete(vm, call, false)),
            ("get", 1, |vm, call| Ok(get(vm, call)?.unwrap_or_default())),
            ("getOrInsert", 2, |vm, call| {
                let found = get(vm, call)?;
                require_key(vm, call)?;
                if let Some(value) = found {
                    return Ok(value);
                }
                let value = call.arg(vm, 1);
                insert(vm, call.this(), call.arg(vm, 0), value, false)?;
                Ok(value)
            }),
            ("getOrInsertComputed", 2, |vm, call| {
                let found = get(vm, call)?;
                require_key(vm, call)?;
                vm.require_callable(call.arg(vm, 1))?;
                if let Some(value) = found {
                    return Ok(value);
                }
                let value = vm.call(call.arg(vm, 1), Value::Undefined, &[call.arg(vm, 0)])?;
                insert(vm, call.this(), call.arg(vm, 0), value, false)?;
                Ok(value)
            }),
            ("has", 1, |vm, call| has(vm, call, false)),
            ("set", 2, |vm, call| {
                insert(vm, call.this(), call.arg(vm, 0), call.arg(vm, 1), false)?;
                Ok(call.this())
            }),
        ],
    );
    vm.tag(prototype, "WeakMap");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.weak_map = constructor;
    intrinsics.weak_map_prototype = prototype;
}

fn set_up_weak_set(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let constructor = vm.constructor(
        "WeakSet",
        0,
        |vm, call| {
            vm.require_new(call, "WeakSet")?;
            let set =
                vm.create_from(call.new_target(), |i| i.weak_set_prototype, Kind::WeakSet(Box::default()))?;
            super::collection::fill(vm, set, call.arg(vm, 0), true)
        },
        prototype,
    );
    vm.methods(
        prototype,
        &[
            ("add", 1, |vm, call| {
                insert(vm, call.this(), call.arg(vm, 0), Value::Undefined, true)?;
                Ok(call.this())
            }),
            ("delete", 1, |vm, call| delete(vm, call, true)),
            ("has", 1, |vm, call| has(vm, call, true)),
        ],
    );
    vm.tag(prototype, "WeakSet");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.weak_set = constructor;
    intrinsics.weak_set_prototype = prototype;
}

fn set_up_weak_ref(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let constructor = vm.constructor(
        "WeakRef",
        1,
        |vm, call| {
            vm.require_new(call, "WeakRef")?;
            let Some(target) = weak_key(vm, call.arg(vm, 0)) else {
                return vm.throw_type("WeakRef: target must be an object or symbol");
            };
            let kind = Kind::WeakRef(Some(target));
            Ok(vm.create_from(call.new_target(), |i| i.weak_ref_prototype, kind)?.into())
        },
        prototype,
    );
    vm.methods(
        prototype,
        &[("deref", 0, |vm, call| {
            if let Value::Object(id) = call.this()
                && let Kind::WeakRef(target) = vm.heap[id].kind
            {
                // Once seen, the target has to stay until the current job ends.
                let value = target.map_or(Value::Undefined, Value::from);
                return Ok(vm.keep(value));
            }
            vm.wrong_receiver("WeakRef.prototype.deref", call.this())
        })],
    );
    vm.tag(prototype, "WeakRef");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.weak_ref = constructor;
    intrinsics.weak_ref_prototype = prototype;
}

fn registry(vm: &mut Vm, this: Value) -> JsResult<&mut FinalizationRegistry> {
    if !matches!(this, Value::Object(id) if matches!(vm.heap[id].kind, Kind::FinalizationRegistry(_))) {
        return vm.wrong_receiver("FinalizationRegistry.prototype.register", this);
    }
    match this.as_object().map(|id| &mut vm.heap[id].kind) {
        Some(Kind::FinalizationRegistry(registry)) => Ok(registry),
        _ => Err(Error::Terminated),
    }
}

fn set_up_registry(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let constructor = vm.constructor(
        "FinalizationRegistry",
        1,
        |vm, call| {
            vm.require_new(call, "FinalizationRegistry")?;
            let cleanup = call.arg(vm, 0);
            vm.require_callable(cleanup)?;
            let registry = FinalizationRegistry { cleanup, cells: Vec::new(), ready: Vec::new() };
            let kind = Kind::FinalizationRegistry(Box::new(registry));
            Ok(vm.create_from(call.new_target(), |i| i.finalization_registry_prototype, kind)?.into())
        },
        prototype,
    );
    vm.methods(
        prototype,
        &[
            ("register", 2, |vm, call| {
                registry(vm, call.this())?;
                let (value, held, token) = (call.arg(vm, 0), call.arg(vm, 1), call.arg(vm, 2));
                let Some(target) = weak_key(vm, value) else {
                    return vm.throw_type("FinalizationRegistry.prototype.register: invalid target");
                };
                if vm.same_value(value, held) {
                    return vm.throw_type("The target and the held value must not be the same");
                }
                let key = weak_key(vm, token);
                if key.is_none() && !token.is_undefined() {
                    return vm.throw_type("Invalid unregister token");
                }
                registry(vm, call.this())?.cells.push(FinalizationCell { target, held, token: key });
                Ok(Value::Undefined)
            }),
            ("unregister", 1, |vm, call| {
                registry(vm, call.this())?;
                let Some(token) = weak_key(vm, call.arg(vm, 0)) else {
                    return vm.throw_type("Invalid unregister token");
                };
                let cells = &mut registry(vm, call.this())?.cells;
                let before = cells.len();
                cells.retain(|c| c.token != Some(token));
                let removed = cells.len() < before;
                Ok(removed.into())
            }),
        ],
    );
    vm.tag(prototype, "FinalizationRegistry");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.finalization_registry = constructor;
    intrinsics.finalization_registry_prototype = prototype;
}
