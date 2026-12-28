//! <https://webassembly.github.io/spec/js-api/#globals>

use super::value::{default_value, is_hidden, parse_type, to_script, to_wasm};
use super::{Machine, address, count, esm};
use crate::webidl::Member::{Attr, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use spook_wasm::{Global, GlobalType, Reached};
use std::rc::Rc;

pub struct GlobalState {
    machine: Rc<Machine>,
    pub global: Global,
}

impl State for GlobalState {
    fn trace(&self, tracer: &mut Tracer) {
        self.machine.trace(Reached::Global(self.global), tracer);
    }
}

pub fn object(cx: &mut Cx, global: Global) -> JsResult {
    let machine = cx.world.wasm.clone();
    let reached = Reached::Global(global);
    if let Some(object) = machine.object(cx.vm, reached) {
        return Ok(object);
    }
    let object = cx.create("Global", GlobalState { machine: machine.clone(), global })?;
    machine.set_object(reached, object);
    Ok(object)
}

fn construct(cx: &mut Cx) -> JsResult {
    let descriptor = address::descriptor(cx)?;
    let mutable = cx.member_bool(Some(descriptor), "mutable")?;
    let Some(ty) = cx.member(Some(descriptor), "value")? else {
        return cx.type_error("The descriptor has no 'value'");
    };
    let value = parse_type(cx.vm, ty)?;
    if is_hidden(value) {
        return cx.type_error("Scripts cannot make globals of this type");
    }
    let machine = cx.world.wasm.clone();
    machine.scope(|| {
        let bits = if cx.has(1) {
            to_wasm(cx.vm, &machine, cx.arg(1), value)?
        } else {
            default_value(cx.vm, &machine, value)?
        };
        let global = machine.store.borrow_mut().new_global(GlobalType { value, mutable }, [bits, 0]);
        count(cx.vm, 64);
        machine.hold(Reached::Global(global));
        let object = cx.construct(GlobalState { machine: machine.clone(), global })?;
        machine.set_object(Reached::Global(global), object);
        Ok(object)
    })
}

fn this(cx: &mut Cx) -> JsResult<(Rc<GlobalState>, GlobalType)> {
    let state = cx.state::<GlobalState>()?;
    let ty = state.machine.store.borrow().global_type(state.global);
    if is_hidden(ty.value) {
        return cx.type_error("Scripts cannot use values of this type");
    }
    Ok((state, ty))
}

/// <https://webassembly.github.io/spec/js-api/#getglobalvalue>
fn get(cx: &mut Cx) -> JsResult {
    let (state, ty) = this(cx)?;
    let bits = state.machine.store.borrow().global_get(state.global)[0];
    Ok(to_script(cx.vm, &state.machine, bits, ty.value))
}

pub const GLOBAL: Interface =
    interface("Global").in_namespace("WebAssembly").constructor(1, construct).members(&[
        Method("valueOf", 0, get),
        // <https://github.com/WebAssembly/js-types>
        Method("type", 0, |cx| {
            let state = cx.state::<GlobalState>()?;
            let ty = state.machine.store.borrow().global_type(state.global);
            let object = cx.vm.new_object();
            cx.put(object, "mutable", ty.mutable.into());
            let value = cx.vm.new_string(&ty.value.to_string());
            cx.put(object, "value", value);
            Ok(object.into())
        }),
        Attr("value", get, |cx| {
            let (state, ty) = this(cx)?;
            if !ty.mutable {
                return cx.type_error("The global is not mutable");
            }
            let machine = &state.machine;
            machine.scope(|| {
                let bits = to_wasm(cx.vm, machine, cx.arg(0), ty.value)?;
                machine.store.borrow_mut().global_set(state.global, [bits, 0]);
                esm::refresh_exports(cx.vm, machine);
                Ok(Value::Undefined)
            })
        }),
    ]);
