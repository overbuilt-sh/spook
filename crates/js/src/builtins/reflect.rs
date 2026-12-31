use super::*;

pub(super) fn set_up(vm: &mut Vm) {
    let reflect = vm.new_object();
    vm.methods(
        reflect,
        &[
            ("apply", 3, |vm, call| {
                let function = call.arg(vm, 0);
                vm.require_callable(function)?;
                let arguments = vm.list_from_array_like(call.arg(vm, 2))?;
                vm.call(function, call.arg(vm, 1), &arguments)
            }),
            ("construct", 2, |vm, call| {
                let target = call.arg(vm, 0);
                let new_target = if call.len() > 2 { call.arg(vm, 2) } else { target };
                for value in [target, new_target] {
                    if !vm.is_constructor(value) {
                        let what = vm.describe(value);
                        return vm.throw_type(&format!("{what} is not a constructor"));
                    }
                }
                let arguments = vm.list_from_array_like(call.arg(vm, 1))?;
                vm.construct(target, &arguments, new_target)
            }),
            ("defineProperty", 3, |vm, call| {
                let object = target(vm, call)?;
                let key = vm.to_property_key(call.arg(vm, 1))?;
                let descriptor = vm.to_descriptor(call.arg(vm, 2))?;
                Ok(vm.define_own_property(object, key, descriptor)?.into())
            }),
            ("deleteProperty", 2, |vm, call| {
                let object = target(vm, call)?;
                let key = vm.to_property_key(call.arg(vm, 1))?;
                Ok(vm.delete(object, key)?.into())
            }),
            ("get", 2, |vm, call| {
                let object = target(vm, call)?;
                let key = vm.to_property_key(call.arg(vm, 1))?;
                let receiver = if call.len() > 2 { call.arg(vm, 2) } else { object.into() };
                vm.get_with(object, key, receiver)
            }),
            ("getOwnPropertyDescriptor", 2, |vm, call| {
                let object = target(vm, call)?;
                let key = vm.to_property_key(call.arg(vm, 1))?;
                Ok(match vm.describe_property(object, key)? {
                    Some(property) => vm.from_descriptor(property.into()),
                    None => Value::Undefined,
                })
            }),
            ("getPrototypeOf", 1, |vm, call| {
                let object = target(vm, call)?;
                Ok(vm.get_prototype_of(object)?.into())
            }),
            ("has", 2, |vm, call| {
                let object = target(vm, call)?;
                let key = vm.to_property_key(call.arg(vm, 1))?;
                Ok(vm.has_property(object, key)?.into())
            }),
            ("isExtensible", 1, |vm, call| {
                let object = target(vm, call)?;
                Ok(vm.is_extensible(object)?.into())
            }),
            ("ownKeys", 1, |vm, call| {
                let object = target(vm, call)?;
                let keys = vm.own_keys(object)?.into_iter().map(|key| vm.heap.key_value(key)).collect();
                Ok(vm.new_array(keys).into())
            }),
            ("preventExtensions", 1, |vm, call| {
                let object = target(vm, call)?;
                Ok(vm.prevent_extensions(object)?.into())
            }),
            ("set", 3, |vm, call| {
                let object = target(vm, call)?;
                let key = vm.to_property_key(call.arg(vm, 1))?;
                let receiver = if call.len() > 3 { call.arg(vm, 3) } else { object.into() };
                Ok(vm.set_with(object, key, call.arg(vm, 2), receiver)?.into())
            }),
            ("setPrototypeOf", 2, |vm, call| {
                let object = target(vm, call)?;
                let prototype = call.arg(vm, 1);
                if !prototype.is_object() && prototype != Value::Null {
                    return vm.throw_type("Object prototype may only be an Object or null");
                }
                Ok(vm.set_prototype_of(object, prototype.as_object())?.into())
            }),
        ],
    );
    vm.tag(reflect, "Reflect");
    vm.define_global("Reflect", reflect.into());
    vm.intrinsics_mut().reflect = reflect;
}

fn target(vm: &mut Vm, call: &Call) -> JsResult<ObjectId> {
    match call.arg(vm, 0) {
        Value::Object(object) => Ok(object),
        _ => vm.throw_type("Reflect method called on non-object"),
    }
}
