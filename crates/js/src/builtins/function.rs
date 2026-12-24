use super::*;
use crate::heap::{AtomKind, Bound, Forwards, Native as NativeData};
use crate::value::Packed;
use crate::vm::{DynamicFunction, Slot};

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.intrinsics().function_prototype;
    let native = NativeData {
        function: NativeFunction::Pointer(|_, _| Ok(Value::Undefined)),
        is_constructor: false,
        captures: Vec::new(),
        realm: vm.realm,
        forwards: Forwards::No,
    };
    vm.heap[prototype].kind = Kind::Native(Box::new(native));
    let (length, name) = (vm.names.length, vm.names.name);
    vm.heap.put(prototype, length, Value::Number(0.0), Flags::CONFIGURABLE);
    let empty = vm.new_string("");
    vm.heap.put(prototype, name, empty, Flags::CONFIGURABLE);

    let thrower = vm.new_native(
        NativeFunction::Pointer(|vm, call| {
            // Old scripts look at these on ordinary functions.
            if let Value::Object(id) = call.this()
                && let Some(closure) = vm.heap[id].kind.closure()
                && closure.code.has_legacy_properties()
            {
                return Ok(if call.is_empty() { Value::Null } else { Value::Undefined });
            }
            vm.throw_type("'caller', 'callee', and 'arguments' properties may not be accessed")
        }),
        empty,
        0,
        false,
        Vec::new(),
    );
    vm.heap.put(thrower, length, Value::Number(0.0), Flags::NONE);
    vm.heap.put(thrower, name, empty, Flags::NONE);
    vm.heap[thrower].extensible = false;
    vm.intrinsics_mut().throw_type_error = thrower;
    let accessor = Kind::Accessor { get: Packed::object(thrower), set: Packed::object(thrower) };
    vm.intrinsics_mut().no_callee = vm.heap.new_object(None, accessor);
    for name in ["caller", "arguments"] {
        let key = vm.heap.intern(&JsString::from(name));
        vm.put_accessor(prototype, key, thrower.into(), thrower.into(), Flags::CONFIGURABLE);
    }

    let function = vm.constructor("Function", 1, |vm, call| construct(vm, call, false, false), prototype);
    vm.intrinsics_mut().function = function;
    vm.methods(
        prototype,
        &[
            ("apply", 2, |vm, call| {
                vm.require_callable(call.this())?;
                let list = call.arg(vm, 1);
                let arguments = if list.is_nullish() { Vec::new() } else { vm.list_from_array_like(list)? };
                vm.call(call.this(), call.arg(vm, 0), &arguments)
            }),
            ("bind", 1, bind),
            ("call", 1, |vm, call| {
                let arguments = call.args_from(vm, 1);
                vm.call(call.this(), call.arg(vm, 0), &arguments)
            }),
            ("toString", 0, to_string),
        ],
    );
    for (name, forwards) in [("call", Forwards::Call), ("apply", Forwards::Apply)] {
        let key = vm.heap.intern(&JsString::from(name));
        if let Some((slot, _)) = vm.heap.find_property(prototype, key)
            && let Some(function) = vm.heap[prototype].slots[slot].as_object()
            && let Kind::Native(native) = &mut vm.heap[function].kind
        {
            native.forwards = forwards;
        }
    }
    let has_instance = vm.names.sym_has_instance;
    let function = vm.method(prototype, has_instance, 1, |vm, call| {
        let value = call.arg(vm, 0);
        Ok(vm.ordinary_has_instance(call.this(), value)?.into())
    });
    vm.heap.put(prototype, has_instance, function.into(), Flags::NONE);
    vm.intrinsics_mut().function_has_instance = function;
}

/// `Function`, `AsyncFunction` and so on.
pub(super) fn construct(vm: &mut Vm, call: &Call, is_async: bool, is_generator: bool) -> JsResult {
    let new_target = if call.is_construct() { call.new_target() } else { call.callee.into() };
    let arguments = call.args(vm);
    vm.dynamic_function(DynamicFunction { is_async, is_generator }, &arguments, new_target)
}

fn bind(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Object(target) = call.this() else {
        return vm.wrong_receiver("Function.prototype.bind", call.this());
    };
    vm.require_callable(call.this())?;
    let arguments = call.args_from(vm, 1);
    let bound = arguments.len() as f64;
    let prototype = vm.get_prototype_of(target)?;
    let kind = Kind::Bound(Box::new(Bound { target, this: call.arg(vm, 0), arguments }));
    let function = vm.heap.new_object(prototype, kind);
    let mut length = 0.0;
    if vm.get_own_property(target, vm.names.length.into())?.is_some()
        && let Value::Number(n) = vm.get(target, vm.names.length)?
    {
        length = (n.trunc() - bound).max(0.0) + 0.0;
        if n.is_nan() {
            length = 0.0;
        }
    }
    vm.heap.put(function, vm.names.length, Value::Number(length), Flags::CONFIGURABLE);
    let name = match vm.get(target, vm.names.name)? {
        Value::String(name) => Value::String(name),
        _ => vm.new_string(""),
    };
    vm.name_function(function.into(), name, "bound ")?;
    Ok(function.into())
}

fn to_string(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Object(function) = call.this() else {
        return vm.wrong_receiver("Function.prototype.toString", call.this());
    };
    if let Some(closure) = vm.heap[function].kind.closure() {
        let code = closure.code;
        let text = code.source.slice(code.start, code.end);
        return Ok(vm.new_js_string(text));
    }
    if !vm.is_callable(call.this()) {
        return vm.wrong_receiver("Function.prototype.toString", call.this());
    }
    // Anything that is not a valid name would make the text invalid.
    let mut name = String::new();
    if let Kind::Native(_) = vm.heap[function].kind
        && let Some(property) = vm.ordinary_own_property(function, vm.names.name.into())
        && let Slot::Data(Value::String(text)) = property.slot
    {
        let text = vm.heap.string(text).to_string();
        let word = text.strip_prefix("get ").or(text.strip_prefix("set ")).unwrap_or(&text);
        let is_symbol = word.starts_with('[') && word.ends_with(']');
        let is_name = word.chars().all(crate::syntax::lexer::is_id_continue);
        if (is_symbol && word.len() > 2) || (is_name && !word.is_empty()) {
            name = format!(" {text}");
        }
    }
    let separator = if name.is_empty() { " " } else { "" };
    Ok(vm.new_string(&format!("function{name}{separator}() {{ [native code] }}")))
}

/// Whether a symbol can be a weak key: registered ones live forever.
pub(super) fn can_be_held_weakly(vm: &Vm, value: Value) -> bool {
    match value {
        Value::Object(_) => true,
        Value::Symbol(atom) => !matches!(vm.heap[atom].kind, AtomKind::Symbol { registered: true, .. }),
        _ => false,
    }
}
