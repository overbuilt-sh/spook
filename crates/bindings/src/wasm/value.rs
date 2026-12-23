//! Values on their way between scripts and WebAssembly:
//! <https://webassembly.github.io/spec/js-api/#tojsvalue>

use super::{Exported, Machine, exception};
use crate::webidl::Cx;
use spook_js::{HostData, JsResult, ObjectId, Tracer, Value, Vm};
use spook_wasm::{Func, Heap, Reached, Ref, RefType, ValType};
use std::rc::Rc;

/// What scripts get for a structure or an array. It has no properties.
struct GcObject {
    machine: Rc<Machine>,
    index: u32,
}

impl HostData for GcObject {
    fn trace(&self, tracer: &mut Tracer) {
        self.machine.trace(Reached::Object(self.index), tracer);
    }
}

/// Whether scripts can never see values of a type.
pub fn is_hidden(ty: ValType) -> bool {
    matches!(ty, ValType::V128 | ValType::Ref(RefType { heap: Heap::Exn | Heap::NoExn, .. }))
}

pub fn check_visible(vm: &mut Vm, types: &[ValType]) -> JsResult<()> {
    if types.iter().any(|ty| is_hidden(*ty)) {
        return vm.throw_type("Values of type v128 and exnref cannot be passed to or from scripts");
    }
    Ok(())
}

/// <https://webassembly.github.io/spec/js-api/#tovaluetype>
pub fn parse_type(cx: &mut Cx, value: Value) -> JsResult<ValType> {
    let name = cx.text(value)?;
    Ok(match name.as_str() {
        "i32" => ValType::I32,
        "i64" => ValType::I64,
        "f32" => ValType::F32,
        "f64" => ValType::F64,
        "v128" => ValType::V128,
        "externref" => ValType::EXTERN,
        "anyfunc" | "funcref" => ValType::FUNC,
        _ => return cx.type_error(&format!("'{name}' is not a WebAssembly type")),
    })
}

/// A list of types in a descriptor.
pub fn parse_types(cx: &mut Cx, descriptor: ObjectId, name: &str) -> JsResult<Vec<ValType>> {
    let list = match cx.member(Some(descriptor), name)? {
        Some(list) if list.is_object() => cx.vm.values_of(list)?,
        _ => return cx.type_error(&format!("The descriptor has no list of '{name}'")),
    };
    list.into_iter().map(|ty| parse_type(cx, ty)).collect()
}

/// A list of types for scripts.
pub fn type_names(vm: &mut Vm, types: &[ValType]) -> Value {
    let names = types.iter().map(|ty| vm.new_string(&ty.to_string())).collect();
    vm.new_array(names).into()
}

/// A value for a slot. Types are those of the store. What it refers to is held
/// until the end of the machine's scope.
#[inline]
pub fn to_wasm(vm: &mut Vm, machine: &Rc<Machine>, value: Value, ty: ValType) -> JsResult<u64> {
    Ok(match ty {
        ValType::I32 => u64::from(vm.to_int32(value)? as u32),
        ValType::I64 => vm.to_big_int64(value)? as u64,
        ValType::F32 => u64::from((vm.to_number(value)? as f32).to_bits()),
        ValType::F64 => vm.to_number(value)?.to_bits(),
        ValType::Ref(ty) => return to_reference(vm, machine, value, ty),
        ValType::V128 | ValType::Bottom => return vm.throw_type("This type has no values in scripts"),
    })
}

/// <https://webassembly.github.io/spec/js-api/#towebassemblyvalue>
fn to_reference(vm: &mut Vm, machine: &Rc<Machine>, value: Value, ty: RefType) -> JsResult<u64> {
    if value == Value::Null && ty.nullable {
        return Ok(0);
    }
    let is_function = machine.store.borrow().types().heap_matches(ty.heap, Heap::Func);
    let bits = match value {
        Value::Null => None,
        _ if is_function => func_of(vm, value).map(|func| func.to_ref().to_bits()),
        _ => Some(any_bits(vm, machine, value)),
    };
    if let Some(bits) = bits {
        machine.held.borrow_mut().extend(Reached::from_bits(bits));
        if machine.store.borrow().ref_is(bits, ty) {
            return Ok(bits);
        }
    }
    let what = vm.describe(value);
    vm.throw_type(&format!("{what} is not of the WebAssembly type that is expected here"))
}

/// Any value but null as an `anyref` or `externref`.
pub fn any_bits(vm: &mut Vm, machine: &Rc<Machine>, value: Value) -> u64 {
    if let Value::Number(number) = value {
        let small = number as i32;
        // Minus zero is not among these.
        if f64::from(small).to_bits() == number.to_bits() && (-1 << 30..1 << 30).contains(&small) {
            return Ref::I31(small as u32 & 0x7fff_ffff).to_bits();
        }
    }
    if let Some(object) = vm.host_object_data::<GcObject>(value) {
        return Ref::Object(object.index).to_bits();
    }
    vm.add_external_bytes(32);
    let index = machine.values.borrow_mut().add(value);
    Ref::Extern(index).to_bits()
}

/// <https://webassembly.github.io/spec/js-api/#defaultvalue>
pub fn default_value(vm: &mut Vm, machine: &Rc<Machine>, ty: ValType) -> JsResult<u64> {
    match ty {
        ValType::EXTERN => to_wasm(vm, machine, Value::Undefined, ty),
        _ if ty.has_default() => Ok(0),
        _ => vm.throw_type("This type has no default value"),
    }
}

/// The value in a slot, for a script.
#[inline]
pub fn to_script(vm: &mut Vm, machine: &Rc<Machine>, bits: u64, ty: ValType) -> Value {
    match ty {
        ValType::I32 => Value::Number(f64::from(bits as i32)),
        ValType::I64 => vm.new_big_int(bits as i64),
        ValType::F32 => Value::Number(f64::from(f32::from_bits(bits as u32))),
        ValType::F64 => Value::Number(f64::from_bits(bits)),
        ValType::Ref(_) | ValType::V128 | ValType::Bottom => reference_to_script(vm, machine, bits),
    }
}

pub fn reference_to_script(vm: &mut Vm, machine: &Rc<Machine>, bits: u64) -> Value {
    match Ref::from_bits(bits) {
        None => Value::Null,
        // From 31 bits with a sign.
        Some(Ref::I31(value)) => Value::Number(f64::from((value << 1) as i32 >> 1)),
        Some(Ref::Extern(index)) => {
            let value = machine.values.borrow().get(index).copied().unwrap_or_default();
            vm.keep(value)
        }
        Some(Ref::Func(_)) => match Func::from_ref(bits) {
            Some(func) => super::call::function(vm, machine, func),
            None => Value::Null,
        },
        Some(Ref::Object(index)) => {
            let reached = Reached::Object(index);
            if let Some(object) = machine.object(vm, reached) {
                return object;
            }
            let data = GcObject { machine: machine.clone(), index };
            let object = vm.new_host_object(None, 0, Some(Rc::new(data)), None);
            vm.set_prototype(object, None);
            _ = vm.prevent_extensions(object);
            machine.set_object(reached, object.into());
            object.into()
        }
        Some(Ref::Exception(_)) => exception::object(vm, machine, bits),
    }
}

/// The function of the store that a script has.
pub fn func_of(vm: &Vm, value: Value) -> Option<Func> {
    let data = vm.function_data(value)?;
    Some(vm.host_object_data::<Exported>(data)?.func)
}
