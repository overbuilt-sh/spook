use super::*;
use crate::heap::{Capability, Reaction};
use crate::vm::Error;

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let promise = vm.constructor("Promise", 1, construct, prototype);
    vm.species_getter(promise);
    vm.methods(
        promise,
        &[
            ("all", 1, |vm, call| combine(vm, call, Combinator::All)),
            ("allKeyed", 1, |vm, call| combine_keyed(vm, call, Combinator::All)),
            ("allSettled", 1, |vm, call| combine(vm, call, Combinator::AllSettled)),
            ("allSettledKeyed", 1, |vm, call| combine_keyed(vm, call, Combinator::AllSettled)),
            ("any", 1, |vm, call| combine(vm, call, Combinator::Any)),
            ("race", 1, |vm, call| combine(vm, call, Combinator::Race)),
            ("reject", 1, |vm, call| {
                require_object(vm, call.this())?;
                let capability = vm.new_capability(call.this())?;
                vm.call(capability.reject, Value::Undefined, &[call.arg(vm, 0)])?;
                Ok(capability.promise)
            }),
            ("try", 1, |vm, call| {
                require_object(vm, call.this())?;
                let constructor = vm.to_object(call.this())?;
                let arguments = call.args_from(vm, 1);
                match vm.call(call.arg(vm, 0), Value::Undefined, &arguments) {
                    Ok(value) => Ok(vm.promise_resolve(constructor, value)?.into()),
                    error => {
                        let capability = vm.new_capability(call.this())?;
                        vm.or_reject(&capability, error)?;
                        Ok(capability.promise)
                    }
                }
            }),
            ("withResolvers", 0, |vm, call| {
                let capability = vm.new_capability(call.this())?;
                let result = vm.new_object();
                for (name, value) in [
                    (vm.names.promise, capability.promise),
                    (vm.names.resolve, capability.resolve),
                    (vm.names.reject, capability.reject),
                ] {
                    vm.heap.put(result, name, value, Flags::ALL);
                }
                Ok(result.into())
            }),
        ],
    );
    let resolve = vm.method(promise, "resolve", 1, |vm, call| {
        let constructor = require_object(vm, call.this())?;
        Ok(vm.promise_resolve(constructor, call.arg(vm, 0))?.into())
    });
    let then = vm.method(prototype, "then", 2, then);
    vm.methods(
        prototype,
        &[
            ("catch", 1, |vm, call| {
                let name = vm.names.then;
                vm.invoke(call.this(), name, &[Value::Undefined, call.arg(vm, 0)])
            }),
            ("finally", 1, finally),
        ],
    );
    vm.tag(prototype, "Promise");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.promise = promise;
    intrinsics.promise_prototype = prototype;
    intrinsics.promise_then = then;
    intrinsics.promise_resolve = resolve;
}

fn require_object(vm: &mut Vm, value: Value) -> JsResult<ObjectId> {
    match value {
        Value::Object(object) => Ok(object),
        _ => vm.throw_type("PromiseResolve called on non-object"),
    }
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "Promise")?;
    let executor = call.arg(vm, 0);
    if !vm.is_callable(executor) {
        let what = vm.describe(executor);
        return vm.throw_type(&format!("Promise resolver {what} is not a function"));
    }
    let promise = vm.create_from(call.new_target(), |i| i.promise_prototype, Vm::pending_promise())?;
    let (resolve, reject) = vm.resolving_functions(promise);
    if let Err(error) = vm.call(executor, Value::Undefined, &[resolve, reject]) {
        let Error::Exception(value) = error else { return Err(error) };
        vm.keep(value);
        vm.call(reject, Value::Undefined, &[value])?;
    }
    Ok(promise.into())
}

fn then(vm: &mut Vm, call: &Call) -> JsResult {
    let promise = match call.this() {
        Value::Object(id) if vm.promise(id).is_some() => id,
        this => return vm.wrong_receiver("Promise.prototype.then", this),
    };
    let default = vm.intrinsics().promise;
    let constructor = vm.species(promise, default)?;
    let capability = vm.new_capability(constructor)?;
    let (on_fulfilled, on_rejected) = (call.arg(vm, 0), call.arg(vm, 1));
    vm.add_reaction(promise, Reaction::Then { capability: Some(capability), on_fulfilled, on_rejected });
    Ok(capability.promise)
}

fn finally(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Object(promise) = call.this() else {
        return vm.wrong_receiver("Promise.prototype.finally", call.this());
    };
    let default = vm.intrinsics().promise;
    let constructor = vm.species(promise, default)?;
    let callback = call.arg(vm, 0);
    let (mut on_fulfilled, mut on_rejected) = (callback, callback);
    if vm.is_callable(callback) {
        on_fulfilled =
            vm.new_closure(|vm, call| settle_finally(vm, call, false), 1, vec![constructor, callback]);
        on_rejected =
            vm.new_closure(|vm, call| settle_finally(vm, call, true), 1, vec![constructor, callback]);
    }
    let name = vm.names.then;
    vm.invoke(call.this(), name, &[on_fulfilled, on_rejected])
}

/// Runs a `finally` callback, waits for its result, then carries on with the
/// original outcome.
fn settle_finally(vm: &mut Vm, call: &Call, rejected: bool) -> JsResult {
    let outcome = call.arg(vm, 0);
    let (constructor, callback) = (call.capture(vm, 0), call.capture(vm, 1));
    let result = vm.call(callback, Value::Undefined, &[])?;
    let constructor = require_object(vm, constructor)?;
    let promise = vm.promise_resolve(constructor, result)?;
    let next = if rejected {
        vm.new_closure(|vm, call| Err(Error::Exception(call.capture(vm, 0))), 0, vec![outcome])
    } else {
        vm.new_closure(|vm, call| Ok(call.capture(vm, 0)), 0, vec![outcome])
    };
    let name = vm.names.then;
    vm.invoke(promise.into(), name, &[next])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Combinator {
    All,
    AllSettled,
    Any,
    Race,
}

fn combine(vm: &mut Vm, call: &Call, combinator: Combinator) -> JsResult {
    let capability = vm.new_capability(call.this())?;
    let result = combine_inner(vm, call, combinator, &capability);
    vm.or_reject(&capability, result)
}

/// `Promise.allKeyed` and `Promise.allSettledKeyed`
fn combine_keyed(vm: &mut Vm, call: &Call, combinator: Combinator) -> JsResult {
    let capability = vm.new_capability(call.this())?;
    let result = combine_keyed_inner(vm, call, combinator, &capability);
    vm.or_reject(&capability, result)
}

fn combine_keyed_inner(
    vm: &mut Vm,
    call: &Call,
    combinator: Combinator,
    capability: &Capability,
) -> JsResult {
    let constructor = require_object(vm, call.this())?;
    let resolve = vm.get(constructor, vm.names.resolve)?;
    vm.require_callable(resolve)?;
    let Value::Object(promises) = call.arg(vm, 0) else {
        return vm.throw_type("The promises must be the properties of an object");
    };
    let values = vm.heap.new_object(None, Kind::Ordinary);
    vm.keep(values.into());
    let remaining = vm.heap.new_object(None, Kind::Number(1.0));
    vm.keep(remaining.into());
    for key in vm.own_keys(promises)? {
        vm.tick()?;
        if !vm.get_own_property(promises, key)?.is_some_and(|p| p.flags.enumerable()) {
            continue;
        }
        let value = vm.get(promises, key)?;
        vm.heap.put(values, key, Value::Undefined, Flags::ALL);
        let promise = vm.call(resolve, call.this(), &[value])?;
        let key = vm.heap.key_value(key);
        let handlers = handlers(vm, combinator, capability, [values.into(), remaining.into(), key]);
        add_remaining(vm, remaining, 1.0);
        let name = vm.names.then;
        vm.invoke(promise, name, &handlers)?;
    }
    if add_remaining(vm, remaining, -1.0) == 0.0 {
        finish_all(vm, values, capability.resolve, false)?;
    }
    Ok(capability.promise)
}

// The functions made for each element close over: the array or object of
// results, an object that counts what is missing, what to call at the end, the
// index or key, and whether it was called already.
const VALUES: usize = 0;
const REMAINING: usize = 1;
const FINISH: usize = 2;
const INDEX: usize = 3;
const CALLED: usize = 4;

fn combine_inner(vm: &mut Vm, call: &Call, combinator: Combinator, capability: &Capability) -> JsResult {
    let constructor = require_object(vm, call.this())?;
    let resolve = vm.get(constructor, vm.names.resolve)?;
    vm.require_callable(resolve)?;
    let record = vm.get_iterator(call.arg(vm, 0))?;
    let values = vm.new_array(Vec::new());
    let remaining = vm.heap.new_object(None, Kind::Number(1.0));
    let finish = if combinator == Combinator::Any { capability.reject } else { capability.resolve };
    let mut index = 0u32;
    vm.iterate(record, |vm, value| {
        let promise = vm.call(resolve, call.this(), &[value])?;
        let name = vm.names.then;
        if combinator == Combinator::Race {
            vm.invoke(promise, name, &[capability.resolve, capability.reject])?;
            return Ok(());
        }
        vm.heap.put(values, index, Value::Undefined, Flags::ALL);
        if let Kind::Array { length, .. } = &mut vm.heap[values].kind {
            *length = index + 1;
        }
        let own = [values.into(), remaining.into(), Value::from(index)];
        let handlers = handlers(vm, combinator, capability, own);
        add_remaining(vm, remaining, 1.0);
        index += 1;
        vm.invoke(promise, name, &handlers)?;
        Ok(())
    })?;
    if combinator != Combinator::Race && add_remaining(vm, remaining, -1.0) == 0.0 {
        finish_all(vm, values, finish, combinator == Combinator::Any)?;
    }
    Ok(capability.promise)
}

/// What an element calls when it is fulfilled or rejected.
fn handlers(
    vm: &mut Vm,
    combinator: Combinator,
    capability: &Capability,
    [values, remaining, index]: [Value; 3],
) -> [Value; 2] {
    // Shared between the two functions of `allSettled`.
    let called = vm.heap.new_object(None, Kind::Boolean(false));
    let finish = if combinator == Combinator::Any { capability.reject } else { capability.resolve };
    let captures = vec![values, remaining, finish, index, called.into()];
    match combinator {
        Combinator::All => {
            [vm.new_closure(|vm, call| element(vm, call, |_, v| v, false), 1, captures), capability.reject]
        }
        Combinator::Any => {
            [capability.resolve, vm.new_closure(|vm, call| element(vm, call, |_, v| v, true), 1, captures)]
        }
        _ => [
            vm.new_closure(
                |vm, call| element(vm, call, |vm, v| settled(vm, v, true), false),
                1,
                captures.clone(),
            ),
            vm.new_closure(|vm, call| element(vm, call, |vm, v| settled(vm, v, false), false), 1, captures),
        ],
    }
}

fn add_remaining(vm: &mut Vm, counter: ObjectId, by: f64) -> f64 {
    let Kind::Number(count) = &mut vm.heap[counter].kind else { return 1.0 };
    *count += by;
    *count
}

fn finish_all(vm: &mut Vm, values: ObjectId, finish: Value, as_errors: bool) -> JsResult<()> {
    let mut result = values;
    if as_errors {
        result = vm.new_error(crate::vm::ErrorKind::Aggregate, "All promises were rejected");
        vm.heap.put(result, vm.names.errors, values.into(), Flags::HIDDEN);
    }
    vm.call(finish, Value::Undefined, &[result.into()])?;
    Ok(())
}

fn element(vm: &mut Vm, call: &Call, convert: fn(&mut Vm, Value) -> Value, as_errors: bool) -> JsResult {
    let captured = |i| call.capture(vm, i);
    let (Value::Object(values), Value::Object(remaining), Value::Object(called)) =
        (captured(VALUES), captured(REMAINING), captured(CALLED))
    else {
        return Ok(Value::Undefined);
    };
    let (finish, index) = (captured(FINISH), captured(INDEX));
    if let Kind::Boolean(called) = &mut vm.heap[called].kind
        && std::mem::replace(called, true)
    {
        return Ok(Value::Undefined);
    }
    let value = convert(vm, call.arg(vm, 0));
    let key = vm.to_property_key(index)?;
    vm.heap.put(values, key, value, Flags::ALL);
    if add_remaining(vm, remaining, -1.0) == 0.0 {
        finish_all(vm, values, finish, as_errors)?;
    }
    Ok(Value::Undefined)
}

fn settled(vm: &mut Vm, value: Value, fulfilled: bool) -> Value {
    let object = vm.new_object();
    let names = vm.names;
    let status = vm.new_string(if fulfilled { "fulfilled" } else { "rejected" });
    vm.heap.put(object, names.status, status, Flags::ALL);
    vm.heap.put(object, if fulfilled { names.value } else { names.reason }, value, Flags::ALL);
    object.into()
}
