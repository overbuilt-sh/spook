//! Sizes and positions of memories and tables, which are numbers or BigInts:
//! <https://webassembly.github.io/spec/js-api/#addressvaluetou64>

use crate::webidl::Cx;
use spook_js::{JsResult, ObjectId, Value, Vm};
use spook_wasm::Limits;

pub fn read(cx: &mut Cx, value: Value, is_64: bool) -> JsResult<u64> {
    if is_64 {
        return match cx.vm.to_big_uint64(value)? {
            Some(value) => Ok(value),
            None => cx.type_error("The BigInt is out of range"),
        };
    }
    let number = cx.whole(value)?;
    if number > u32::MAX as usize {
        return cx.type_error("The number is out of range");
    }
    Ok(number as u64)
}

pub fn write(vm: &mut Vm, value: u64, is_64: bool) -> Value {
    if is_64 { vm.new_big_int(value) } else { Value::Number(value as f64) }
}

/// The `address` of a descriptor: whether it is "i64".
pub fn is_64(cx: &mut Cx, descriptor: ObjectId) -> JsResult<bool> {
    match cx.member_string(Some(descriptor), "address")?.as_deref() {
        None | Some("i32") => Ok(false),
        Some("i64") => Ok(true),
        Some(_) => cx.type_error("The address type is not 'i32' or 'i64'"),
    }
}

/// The `initial` and `maximum` of a descriptor.
pub fn limits(cx: &mut Cx, descriptor: ObjectId, is_64: bool) -> JsResult<Limits> {
    let mut member = |name| {
        let value = cx.member(Some(descriptor), name)?;
        value.map(|value| read(cx, value, is_64)).transpose()
    };
    let (initial, max, minimum) = (member("initial")?, member("maximum")?, member("minimum")?);
    match (initial, minimum) {
        // Another name from <https://github.com/WebAssembly/js-types>.
        (Some(min), None) | (None, Some(min)) => Ok(Limits { min, max }),
        (None, None) => cx.type_error("The descriptor has no 'initial'"),
        (Some(_), Some(_)) => cx.type_error("The descriptor has both 'initial' and 'minimum'"),
    }
}

/// What `type()` says about limits.
pub fn limits_object(cx: &mut Cx, limits: Limits, is_64: bool) -> ObjectId {
    let object = cx.vm.new_object();
    let address = cx.vm.new_string(if is_64 { "i64" } else { "i32" });
    cx.put(object, "address", address);
    let min = write(cx.vm, limits.min, is_64);
    cx.put(object, "minimum", min);
    if let Some(max) = limits.max {
        let max = write(cx.vm, max, is_64);
        cx.put(object, "maximum", max);
    }
    object
}

/// The first argument of a constructor.
pub fn descriptor(cx: &mut Cx) -> JsResult<ObjectId> {
    match cx.arg(0) {
        Value::Object(descriptor) => Ok(descriptor),
        _ => cx.type_error("The descriptor is not an object"),
    }
}
