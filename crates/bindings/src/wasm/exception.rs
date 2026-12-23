//! <https://webassembly.github.io/spec/js-api/#tags>, and exceptions

use super::value::{
    check_visible, is_hidden, parse_types, reference_to_script, to_script, to_wasm, type_names,
};
use super::{Machine, address, argument, count, state_of};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_js::{Error, JsResult, Tracer, Value, Vm};
use spook_wasm::{Reached, Ref, Tag};
use std::rc::Rc;

pub struct TagState {
    machine: Rc<Machine>,
    pub tag: Tag,
}

impl State for TagState {
    fn trace(&self, tracer: &mut Tracer) {
        self.machine.trace(Reached::Tag(self.tag), tracer);
    }
}

pub fn tag_object(cx: &mut Cx, tag: Tag) -> JsResult {
    let machine = cx.world.wasm.clone();
    let reached = Reached::Tag(tag);
    if let Some(object) = machine.object(cx.vm, reached) {
        return Ok(object);
    }
    let object = cx.create("Tag", TagState { machine: machine.clone(), tag })?;
    machine.set_object(reached, object);
    Ok(object)
}

pub const TAG: Interface = interface("Tag")
    .in_namespace("WebAssembly")
    .constructor(1, |cx| {
        let descriptor = address::descriptor(cx)?;
        let params = parse_types(cx, descriptor, "parameters")?;
        let machine = cx.world.wasm.clone();
        machine.scope(|| {
            let tag = machine.store.borrow_mut().new_tag(&params);
            count(cx.vm, 64);
            machine.hold(Reached::Tag(tag));
            let object = cx.construct(TagState { machine: machine.clone(), tag })?;
            machine.set_object(Reached::Tag(tag), object);
            Ok(object)
        })
    })
    .members(&[
        // <https://github.com/WebAssembly/js-types>
        Method("type", 0, |cx| {
            let state = cx.state::<TagState>()?;
            let types = state.machine.store.borrow().tag_params(state.tag).to_vec();
            let object = cx.vm.new_object();
            let parameters = type_names(cx.vm, &types);
            cx.put(object, "parameters", parameters);
            Ok(object.into())
        }),
    ]);

pub struct ExceptionState {
    machine: Rc<Machine>,
    /// The reference to it.
    bits: u64,
    index: u32,
    /// Where it was made, if the script asked for that.
    stack: Option<String>,
}

impl State for ExceptionState {
    fn trace(&self, tracer: &mut Tracer) {
        self.machine.trace(Reached::Exception(self.index), tracer);
    }
}

/// The object for an exception that WebAssembly threw.
pub fn object(vm: &mut Vm, machine: &Rc<Machine>, bits: u64) -> Value {
    let Some(Ref::Exception(index)) = Ref::from_bits(bits) else { return Value::Undefined };
    let reached = Reached::Exception(index);
    if let Some(object) = machine.object(vm, reached) {
        return object;
    }
    let Some(world) = world_of(vm) else { return Value::Undefined };
    let state = ExceptionState { machine: machine.clone(), bits, index, stack: None };
    let object = Cx::new(vm, &world).create("Exception", state).unwrap_or_default();
    machine.set_object(reached, object);
    object
}

/// What scripts catch when WebAssembly did not.
pub fn to_error(vm: &mut Vm, machine: &Rc<Machine>, bits: u64) -> Error {
    if let Some(Ref::Exception(index)) = Ref::from_bits(bits) {
        let payload = {
            let (tag, store) = (machine.script_tag(), machine.store.borrow());
            store.exception(index).filter(|(of, _)| *of == tag).map(|(_, values)| values[0])
        };
        if let Some(payload) = payload {
            return Error::Exception(reference_to_script(vm, machine, payload));
        }
    }
    Error::Exception(object(vm, machine, bits))
}

/// What WebAssembly catches when a script threw a value.
pub fn from_script(vm: &mut Vm, machine: &Rc<Machine>, value: Value) -> u64 {
    match state_of::<ExceptionState>(vm, value) {
        Some(exception) => exception.bits,
        None => machine.script_exception(vm, value),
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let tag = argument::<TagState>(cx, 0, "Tag")?.tag;
    if !cx.arg(1).is_object() {
        return cx.type_error("The payload is not a list");
    }
    let payload = cx.vm.values_of(cx.arg(1))?;
    let options = cx.dict(2)?;
    let has_stack = cx.member_bool(options, "traceStack")?;
    let machine = cx.world.wasm.clone();
    if tag == machine.script_tag() {
        return cx.type_error("Scripts throw values with this tag by throwing them");
    }
    let types = machine.store.borrow().tag_params(tag).to_vec();
    if types.len() != payload.len() {
        return cx.type_error("The tag has another number of parameters");
    }
    check_visible(cx.vm, &types)?;
    machine.scope(|| {
        let slots = payload.into_iter().zip(types).map(|(value, ty)| to_wasm(cx.vm, &machine, value, ty));
        let slots = slots.collect::<JsResult<Vec<_>>>()?;
        let exception = machine.store.borrow_mut().new_exception(tag, &slots);
        let (bits, Ref::Exception(index)) = (exception.to_bits(), exception) else {
            return Ok(Value::Undefined);
        };
        count(cx.vm, 64 + slots.len() * 8);
        machine.hold(Reached::Exception(index));
        let stack = has_stack.then(|| cx.vm.trace_stack());
        let object = cx.construct(ExceptionState { machine: machine.clone(), bits, index, stack })?;
        machine.set_object(Reached::Exception(index), object);
        Ok(object)
    })
}

/// Whether the exception has the tag of the first argument.
fn has_tag(cx: &mut Cx, state: &ExceptionState) -> JsResult<bool> {
    let tag = argument::<TagState>(cx, 0, "Tag")?.tag;
    let store = state.machine.store.borrow();
    Ok(store.exception(state.index).is_some_and(|(of, _)| of == tag))
}

pub const EXCEPTION: Interface =
    interface("Exception").in_namespace("WebAssembly").constructor(2, construct).members(&[
        Method("getArg", 2, |cx| {
            let state = cx.state::<ExceptionState>()?;
            let has_tag = has_tag(cx, &state)?;
            let index = address::read(cx, cx.arg(1), false)? as usize;
            if !has_tag {
                return cx.type_error("The exception has another tag");
            }
            let value = {
                let store = state.machine.store.borrow();
                store.exception(state.index).and_then(|(tag, values)| {
                    let types = store.tag_params(tag);
                    let slot = types.iter().take(index).map(|ty| ty.slots() as usize).sum::<usize>();
                    Some((*types.get(index)?, *values.get(slot)?))
                })
            };
            match value {
                None => cx.vm.throw_range("The exception has no such value"),
                Some((ty, _)) if is_hidden(ty) => cx.type_error("Scripts cannot use values of this type"),
                Some((ty, bits)) => Ok(to_script(cx.vm, &state.machine, bits, ty)),
            }
        }),
        Method("is", 1, |cx| {
            let state = cx.state::<ExceptionState>()?;
            Ok(has_tag(cx, &state)?.into())
        }),
        Get("stack", |cx| {
            let state = cx.state::<ExceptionState>()?;
            match &state.stack {
                Some(stack) => cx.new_string(stack),
                None => Ok(Value::Undefined),
            }
        }),
    ]);
