use super::*;
use crate::heap::AtomKind;

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let symbol = vm.constructor("Symbol", 0, construct, prototype);
    for (name, atom) in vm.names.symbols() {
        vm.constant(symbol, name, Value::Symbol(atom));
    }
    vm.methods(symbol, &[("for", 1, symbol_for), ("keyFor", 1, key_for)]);
    vm.methods(
        prototype,
        &[
            ("toString", 0, |vm, call| {
                let symbol = this_symbol(vm, call.this())?;
                let mut out = crate::string::StringBuilder::new();
                out.push_str("Symbol(");
                out.push(&vm.heap[symbol].text);
                out.push_str(")");
                Ok(vm.new_js_string(out.finish()))
            }),
            ("valueOf", 0, |vm, call| this_symbol(vm, call.this()).map(Value::Symbol)),
        ],
    );
    vm.getter(prototype, "description", |vm, call| {
        let symbol = this_symbol(vm, call.this())?;
        if !matches!(vm.heap[symbol].kind, AtomKind::Symbol { has_description: true, .. }) {
            return Ok(Value::Undefined);
        }
        let text = vm.heap[symbol].text.clone();
        Ok(vm.new_js_string(text))
    });
    let to_primitive = vm.names.sym_to_primitive;
    let function =
        vm.method(prototype, to_primitive, 1, |vm, call| this_symbol(vm, call.this()).map(Value::Symbol));
    vm.heap.put(prototype, to_primitive, function.into(), Flags::CONFIGURABLE);
    vm.tag(prototype, "Symbol");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.symbol = symbol;
    intrinsics.symbol_prototype = prototype;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    if call.is_construct() {
        return vm.throw_type("Symbol is not a constructor");
    }
    let description = call.arg(vm, 0);
    let text = if description.is_undefined() { None } else { Some(vm.to_js_string(description)?) };
    let kind = AtomKind::Symbol { has_description: text.is_some(), registered: false };
    Ok(Value::Symbol(vm.heap.new_symbol(text, kind)))
}

fn this_symbol(vm: &mut Vm, this: Value) -> JsResult<Atom> {
    match this {
        Value::Symbol(symbol) => return Ok(symbol),
        Value::Object(id) => {
            if let Kind::Symbol(symbol) = vm.heap[id].kind {
                return Ok(symbol);
            }
        }
        _ => {}
    }
    vm.wrong_receiver("Symbol.prototype.valueOf", this)
}

fn symbol_for(vm: &mut Vm, call: &Call) -> JsResult {
    let key = vm.to_js_string(call.arg(vm, 0))?;
    if let Some(symbol) = vm.heap.registry.get(&key) {
        return Ok(Value::Symbol(*symbol));
    }
    let kind = AtomKind::Symbol { has_description: true, registered: true };
    let symbol = vm.heap.new_symbol(Some(key.clone()), kind);
    vm.heap.registry.insert(key, symbol);
    Ok(Value::Symbol(symbol))
}

fn key_for(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Symbol(symbol) = call.arg(vm, 0) else {
        return vm.throw_type("Symbol.keyFor needs a symbol");
    };
    if !matches!(vm.heap[symbol].kind, AtomKind::Symbol { registered: true, .. }) {
        return Ok(Value::Undefined);
    }
    let text = vm.heap[symbol].text.clone();
    Ok(vm.new_js_string(text))
}
