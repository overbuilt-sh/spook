//! Generators, async functions and the async iterators behind them.

use super::*;
use crate::heap::{Capability, Completion, CoroutineKind, Reaction};
use crate::vm::{Error, IteratorRecord};

pub(super) fn set_up(vm: &mut Vm) {
    set_up_async_iterator(vm);
    let iterator_prototype = vm.intrinsics().iterator_prototype;
    let async_iterator_prototype = vm.intrinsics().async_iterator_prototype;

    let generator_prototype = vm.heap.new_object(Some(iterator_prototype), Kind::Ordinary);
    vm.methods(
        generator_prototype,
        &[
            ("next", 1, |vm, call| resume(vm, call, Completion::Normal)),
            ("return", 1, |vm, call| resume(vm, call, Completion::Return)),
            ("throw", 1, |vm, call| resume(vm, call, Completion::Throw)),
        ],
    );
    vm.tag(generator_prototype, "Generator");
    let (function, prototype) =
        function_kind(vm, "GeneratorFunction", |vm, call| super::function::construct(vm, call, false, true));
    link(vm, prototype, generator_prototype);
    let intrinsics = vm.intrinsics_mut();
    intrinsics.generator_prototype = generator_prototype;
    intrinsics.generator_function = function;
    intrinsics.generator_function_prototype = prototype;

    let generator_prototype = vm.heap.new_object(Some(async_iterator_prototype), Kind::Ordinary);
    vm.methods(
        generator_prototype,
        &[
            ("next", 1, |vm, call| {
                let value = call.arg(vm, 0);
                vm.enqueue_async_generator(call.this(), Completion::Normal(value))
            }),
            ("return", 1, |vm, call| {
                let value = call.arg(vm, 0);
                vm.enqueue_async_generator(call.this(), Completion::Return(value))
            }),
            ("throw", 1, |vm, call| {
                let value = call.arg(vm, 0);
                vm.enqueue_async_generator(call.this(), Completion::Throw(value))
            }),
        ],
    );
    vm.tag(generator_prototype, "AsyncGenerator");
    let (function, prototype) = function_kind(vm, "AsyncGeneratorFunction", |vm, call| {
        super::function::construct(vm, call, true, true)
    });
    link(vm, prototype, generator_prototype);
    let intrinsics = vm.intrinsics_mut();
    intrinsics.async_generator_prototype = generator_prototype;
    intrinsics.async_generator_function = function;
    intrinsics.async_generator_function_prototype = prototype;

    let (function, prototype) =
        function_kind(vm, "AsyncFunction", |vm, call| super::function::construct(vm, call, true, false));
    let intrinsics = vm.intrinsics_mut();
    intrinsics.async_function = function;
    intrinsics.async_function_prototype = prototype;
}

/// A constructor like `Function` and the prototype of the functions it makes.
fn function_kind(vm: &mut Vm, name: &'static str, construct: Native) -> (ObjectId, ObjectId) {
    let (function, parent) = (vm.intrinsics().function, vm.intrinsics().function_prototype);
    let prototype = vm.heap.new_object(Some(parent), Kind::Ordinary);
    let constructor = vm.hidden_constructor(name, 1, construct, prototype);
    vm.heap.set_prototype(constructor, Some(function));
    vm.heap.put(prototype, vm.names.constructor, constructor.into(), Flags::CONFIGURABLE);
    vm.tag(prototype, name);
    (constructor, prototype)
}

fn link(vm: &mut Vm, functions: ObjectId, generators: ObjectId) {
    vm.heap.put(functions, vm.names.prototype, generators.into(), Flags::CONFIGURABLE);
    vm.heap.put(generators, vm.names.constructor, functions.into(), Flags::CONFIGURABLE);
}

fn resume(vm: &mut Vm, call: &Call, completion: fn(Value) -> Completion) -> JsResult {
    let value = call.arg(vm, 0);
    match call.this() {
        Value::Object(id) if vm.coroutine(id).is_some_and(|c| c.kind == CoroutineKind::Generator) => {
            vm.resume_generator(id, completion(value))
        }
        this => vm.wrong_receiver("next", this),
    }
}

fn set_up_async_iterator(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let (iterator, dispose) = (vm.names.sym_async_iterator, vm.names.sym_async_dispose);
    vm.method(prototype, iterator, 0, return_this);
    vm.method(prototype, dispose, 0, async_dispose);
    vm.intrinsics_mut().async_iterator_prototype = prototype;

    let wrapper = vm.heap.new_object(Some(prototype), Kind::Ordinary);
    vm.methods(
        wrapper,
        &[
            ("next", 1, |vm, call| {
                let (record, capability) = begin(vm, call)?;
                let arguments = call.args(vm);
                let result = vm.call(record.next, record.iterator, &arguments[..arguments.len().min(1)]);
                let result = result.and_then(|result| go_on(vm, result, record, &capability, true));
                vm.or_reject(&capability, result)
            }),
            ("return", 1, |vm, call| {
                let (record, capability) = begin(vm, call)?;
                let result = forward(vm, call, record, &capability, false);
                vm.or_reject(&capability, result)
            }),
            ("throw", 1, |vm, call| {
                let (record, capability) = begin(vm, call)?;
                let result = forward(vm, call, record, &capability, true);
                vm.or_reject(&capability, result)
            }),
        ],
    );
    vm.intrinsics_mut().async_from_sync_iterator_prototype = wrapper;
}

/// `%AsyncIteratorPrototype%[Symbol.asyncDispose]`
fn async_dispose(vm: &mut Vm, call: &Call) -> JsResult {
    let constructor = vm.intrinsics().promise;
    let capability = vm.new_capability(constructor.into())?;
    let result = (|| {
        let name = vm.names.return_;
        let method = vm.get_method(call.this(), name)?;
        if method.is_undefined() {
            return vm.call(capability.resolve, Value::Undefined, &[Value::Undefined]);
        }
        let result = vm.call(method, call.this(), &[])?;
        let promise = vm.promise_resolve(constructor, result)?;
        let on_fulfilled = vm.new_closure(|_, _| Ok(Value::Undefined), 1, Vec::new());
        let reaction =
            Reaction::Then { capability: Some(capability), on_fulfilled, on_rejected: Value::Undefined };
        vm.add_reaction(promise, reaction);
        Ok(Value::Undefined)
    })();
    vm.or_reject(&capability, result)?;
    Ok(capability.promise)
}

fn begin(vm: &mut Vm, call: &Call) -> JsResult<(IteratorRecord, Capability)> {
    let record = match call.this() {
        Value::Object(id) => match vm.heap[id].kind {
            Kind::AsyncFromSyncIterator { iterator, next } => {
                Some(IteratorRecord { iterator: iterator.get(), next: next.get() })
            }
            _ => None,
        },
        _ => None,
    };
    let Some(record) = record else { return vm.wrong_receiver("next", call.this()) };
    let constructor = vm.intrinsics().promise.into();
    Ok((record, vm.new_capability(constructor)?))
}

/// `return` and `throw` of the wrapper around a synchronous iterator.
fn forward(
    vm: &mut Vm,
    call: &Call,
    record: IteratorRecord,
    capability: &Capability,
    throws: bool,
) -> JsResult {
    let name = if throws { vm.names.throw } else { vm.names.return_ };
    let method = vm.get_method(record.iterator, name)?;
    if method.is_undefined() {
        if throws {
            vm.iterator_close(record.iterator)?;
            return vm.throw_type("The iterator does not provide a 'throw' method");
        }
        let result = vm.iterator_object(call.arg(vm, 0), true);
        vm.call(capability.resolve, Value::Undefined, &[result])?;
        return Ok(capability.promise);
    }
    let arguments = call.args(vm);
    let result = vm.call(method, record.iterator, &arguments[..arguments.len().min(1)])?;
    go_on(vm, result, record, capability, throws)
}

/// `AsyncFromSyncIteratorContinuation`: waits for the value of a result.
fn go_on(
    vm: &mut Vm,
    result: Value,
    record: IteratorRecord,
    capability: &Capability,
    closes: bool,
) -> JsResult {
    let Value::Object(result) = result else { return vm.throw_type("Iterator result is not an object") };
    let done = vm.get(result, vm.names.done)?;
    let done = vm.to_boolean(done);
    let value = vm.get(result, vm.names.value)?;
    let constructor = vm.intrinsics().promise;
    let promise = match vm.promise_resolve(constructor, value) {
        Err(error) if !done && closes => return vm.close_after_error(record.iterator, error),
        promise => promise?,
    };
    let unwrap: fn(&mut Vm, &Call) -> JsResult = if done {
        |vm, call| Ok(vm.iterator_object(call.arg(vm, 0), true))
    } else {
        |vm, call| Ok(vm.iterator_object(call.arg(vm, 0), false))
    };
    let on_fulfilled = vm.new_closure(unwrap, 1, Vec::new());
    let on_rejected = if done || !closes {
        Value::Undefined
    } else {
        let close = |vm: &mut Vm, call: &Call| {
            let error = Error::Exception(call.arg(vm, 0));
            vm.close_after_error(call.capture(vm, 0), error)
        };
        vm.new_closure(close, 1, vec![record.iterator])
    };
    vm.add_reaction(promise, Reaction::Then { capability: Some(*capability), on_fulfilled, on_rejected });
    Ok(capability.promise)
}
