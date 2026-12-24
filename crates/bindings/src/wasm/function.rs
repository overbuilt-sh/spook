//! `WebAssembly.Function`: <https://github.com/WebAssembly/js-types>

use super::call::new_function;
use super::value::{func_of, parse_types, type_names};
use super::{HostKind, Machine, address, is_given};
use crate::webidl::{Cx, world_of};
use spook_js::{Flags, JsResult, ObjectId, Value, Vm};
use spook_wasm::{FuncType, Reached};

/// Its functions are real ones, so it cannot be an interface like the others.
pub fn constructor(vm: &mut Vm, machine: &Machine) -> ObjectId {
    let parent = vm.builtin("Function.prototype").ok().and_then(Value::as_object);
    let prototype = vm.new_object_with_prototype(parent);
    machine.prototypes.borrow_mut().insert(vm.current_realm(), prototype);
    vm.define_function(prototype, "type", 0, |vm, call| {
        let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
        let Some(func) = func_of(vm, call.this()) else {
            return vm.throw_type("This is not a function of WebAssembly");
        };
        let ty = world.wasm.store.borrow().func_type(func).clone();
        let object = vm.new_object();
        for (name, types) in [("parameters", &ty.params), ("results", &ty.results)] {
            let (key, types) = (vm.key(name), type_names(vm, types));
            vm.define_value(object, key, types, Flags::ALL);
        }
        Ok(object.into())
    });
    let tag = vm.new_string("WebAssembly.Function");
    let key = vm.symbol_to_string_tag();
    vm.define_value(prototype, key, tag, Flags::CONFIGURABLE);
    vm.new_constructor("Function", 2, prototype, move |vm, call| {
        let (true, Some(world)) = (call.is_construct(), world_of(vm)) else {
            return vm.throw_type("WebAssembly.Function needs 'new'");
        };
        let mut cx = Cx::new(vm, &world);
        cx.call = Some(*call);
        construct(&mut cx, prototype)
    })
}

fn construct(cx: &mut Cx, prototype: ObjectId) -> JsResult {
    if !is_given(cx, 1) {
        return cx.type_error("WebAssembly.Function needs a type and a function");
    }
    let descriptor = address::descriptor(cx)?;
    let params = parse_types(cx, descriptor, "parameters")?;
    let results = parse_types(cx, descriptor, "results")?;
    let script = cx.arg(1);
    if !cx.vm.is_function(script) {
        return cx.type_error("The second argument is not a function");
    }
    let prototype = cx.vm.prototype_from(cx.new_target(), prototype)?;
    let ty = FuncType { params: params.into(), results: results.into() };
    let machine = cx.world.wasm.clone();
    machine.scope(|| {
        let id = machine.add_function(cx.vm, HostKind::Script(script), ty.clone(), 0);
        let func = machine.store.borrow_mut().new_host_function(ty.clone(), id);
        machine.hold(Reached::Func(func));
        let function = new_function(cx.vm, &machine, func, "", ty);
        cx.vm.set_prototype(function, Some(prototype));
        machine.set_object(Reached::Func(func), function.into());
        Ok(function.into())
    })
}
