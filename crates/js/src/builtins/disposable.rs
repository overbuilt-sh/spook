//! `DisposableStack` and `AsyncDisposableStack`.

use super::*;
use crate::heap::{DisposableStack, Resource};
use crate::vm::Error;

pub(super) fn set_up(vm: &mut Vm) {
    for is_async in [false, true] {
        let prototype = vm.new_prototype();
        let (name, dispose_name): (_, &'static str) =
            if is_async { ("AsyncDisposableStack", "disposeAsync") } else { ("DisposableStack", "dispose") };
        let construct: Native = if is_async {
            |vm, call| {
                vm.require_new(call, "AsyncDisposableStack")?;
                let kind = new_stack(true);
                Ok(vm.create_from(call.new_target(), |i| i.async_disposable_stack_prototype, kind)?.into())
            }
        } else {
            |vm, call| {
                vm.require_new(call, "DisposableStack")?;
                Ok(vm
                    .create_from(call.new_target(), |i| i.disposable_stack_prototype, new_stack(false))?
                    .into())
            }
        };
        let constructor = vm.constructor(name, 0, construct, prototype);
        let methods: &[(&'static str, u32, Native)] = if is_async {
            &[
                ("adopt", 2, |vm, call| adopt(vm, call, true)),
                ("defer", 1, |vm, call| defer(vm, call, true)),
                ("move", 0, |vm, call| move_all(vm, call, true)),
                ("use", 1, |vm, call| use_value(vm, call, true)),
            ]
        } else {
            &[
                ("adopt", 2, |vm, call| adopt(vm, call, false)),
                ("defer", 1, |vm, call| defer(vm, call, false)),
                ("move", 0, |vm, call| move_all(vm, call, false)),
                ("use", 1, |vm, call| use_value(vm, call, false)),
            ]
        };
        vm.methods(prototype, methods);
        let dispose = vm.method(prototype, dispose_name, 0, if is_async { dispose_async } else { dispose });
        let symbol = if is_async { vm.names.sym_async_dispose } else { vm.names.sym_dispose };
        vm.heap.put(prototype, symbol, dispose.into(), Flags::HIDDEN);
        let is_disposed: Native = if is_async {
            |vm, call| Ok(stack(vm, call.this(), true)?.disposed.into())
        } else {
            |vm, call| Ok(stack(vm, call.this(), false)?.disposed.into())
        };
        vm.getter(prototype, "disposed", is_disposed);
        vm.tag(prototype, name);
        let intrinsics = vm.intrinsics_mut();
        if is_async {
            intrinsics.async_disposable_stack = constructor;
            intrinsics.async_disposable_stack_prototype = prototype;
        } else {
            intrinsics.disposable_stack = constructor;
            intrinsics.disposable_stack_prototype = prototype;
        }
    }
}

fn new_stack(is_async: bool) -> Kind {
    Kind::DisposableStack(Box::new(DisposableStack { is_async, ..DisposableStack::default() }))
}

fn stack(vm: &mut Vm, this: Value, is_async: bool) -> JsResult<&mut DisposableStack> {
    let found = matches!(this, Value::Object(id)
        if matches!(&vm.heap[id].kind, Kind::DisposableStack(s) if s.is_async == is_async));
    if !found {
        return vm.wrong_receiver("DisposableStack.prototype method", this);
    }
    match this.as_object().map(|id| &mut vm.heap[id].kind) {
        Some(Kind::DisposableStack(stack)) => Ok(stack),
        _ => Err(Error::Terminated),
    }
}

fn pending(vm: &mut Vm, this: Value, is_async: bool) -> JsResult<&mut DisposableStack> {
    if stack(vm, this, is_async)?.disposed {
        return vm.throw(crate::vm::ErrorKind::Reference, "The stack was already disposed");
    }
    stack(vm, this, is_async)
}

fn use_value(vm: &mut Vm, call: &Call, is_async: bool) -> JsResult {
    pending(vm, call.this(), is_async)?;
    let value = call.arg(vm, 0);
    vm.add_disposable(call.this(), value, is_async)?;
    Ok(value)
}

fn adopt(vm: &mut Vm, call: &Call, is_async: bool) -> JsResult {
    pending(vm, call.this(), is_async)?;
    let (value, method) = (call.arg(vm, 0), call.arg(vm, 1));
    vm.require_callable(method)?;
    let resource = Resource { value, method, is_async, as_argument: true, ignores_result: false };
    pending(vm, call.this(), is_async)?.resources.push(resource);
    Ok(value)
}

fn defer(vm: &mut Vm, call: &Call, is_async: bool) -> JsResult {
    pending(vm, call.this(), is_async)?;
    let method = call.arg(vm, 0);
    vm.require_callable(method)?;
    let resource =
        Resource { value: Value::Undefined, method, is_async, as_argument: false, ignores_result: false };
    pending(vm, call.this(), is_async)?.resources.push(resource);
    Ok(Value::Undefined)
}

fn move_all(vm: &mut Vm, call: &Call, is_async: bool) -> JsResult {
    let old = pending(vm, call.this(), is_async)?;
    old.disposed = true;
    let resources = std::mem::take(&mut old.resources);
    let intrinsics = vm.intrinsics();
    let prototype = if is_async {
        intrinsics.async_disposable_stack_prototype
    } else {
        intrinsics.disposable_stack_prototype
    };
    let new = DisposableStack { is_async, resources, ..DisposableStack::default() };
    Ok(vm.heap.new_object(Some(prototype), Kind::DisposableStack(Box::new(new))).into())
}

fn run(vm: &mut Vm, resource: Resource) -> JsResult {
    for value in [resource.value, resource.method] {
        vm.keep(value);
    }
    if resource.as_argument {
        return vm.call(resource.method, Value::Undefined, &[resource.value]);
    }
    vm.call(resource.method, resource.value, &[])
}

fn dispose(vm: &mut Vm, call: &Call) -> JsResult {
    let state = stack(vm, call.this(), false)?;
    if std::mem::replace(&mut state.disposed, true) {
        return Ok(Value::Undefined);
    }
    let mut failure = None;
    while let Some(resource) = stack(vm, call.this(), false)?.resources.pop() {
        vm.tick()?;
        match run(vm, resource) {
            Ok(_) => {}
            Err(Error::Exception(error)) => {
                failure = Some(match failure {
                    Some(earlier) => vm.suppressed_error(error, earlier).into(),
                    None => vm.keep(error),
                });
            }
            Err(error) => return Err(error),
        }
    }
    match failure {
        Some(error) => Err(Error::Exception(error)),
        None => Ok(Value::Undefined),
    }
}

/// `step` disposes of one resource and returns a function that gives what to
/// wait for, undefined for a value that has nothing to do, or null at the end.
const DISPOSE_ASYNC: &str = "(async function (step, suppress) {
    let failed = false, failure, skipped = false, waited = false;
    while (true) {
        try {
            const result = step();
            if (result === null) break;
            if (result === undefined) { skipped = true; continue; }
            waited = true;
            await result();
        } catch (error) {
            failure = failed ? suppress(error, failure) : error;
            failed = true;
        }
    }
    if (skipped && !waited) await undefined;
    if (failed) throw failure;
})";

fn dispose_async(vm: &mut Vm, call: &Call) -> JsResult {
    let constructor = vm.intrinsics().promise.into();
    let state = match stack(vm, call.this(), true) {
        Ok(state) => state,
        Err(error) => {
            let capability = vm.new_capability(constructor)?;
            return vm.or_reject(&capability, Err(error));
        }
    };
    if std::mem::replace(&mut state.disposed, true) {
        let constructor = vm.intrinsics().promise;
        return Ok(vm.promise_resolve(constructor, Value::Undefined)?.into());
    }
    let function = vm.scripted(DISPOSE_ASYNC)?;
    let step: Native = |vm, call| {
        let Some(resource) = stack(vm, call.capture(vm, 0), true)?.resources.pop() else {
            return Ok(Value::Null);
        };
        if resource.method.is_undefined() {
            return Ok(Value::Undefined);
        }
        let result = run(vm, resource)?;
        let result = if resource.ignores_result { Value::Undefined } else { result };
        Ok(vm.new_closure(|vm, call| Ok(call.capture(vm, 0)), 0, vec![result]))
    };
    let step = vm.new_closure(step, 0, vec![call.this()]);
    let suppress: Native = |vm, call| Ok(vm.suppressed_error(call.arg(vm, 0), call.arg(vm, 1)).into());
    let suppress = vm.new_closure(suppress, 2, Vec::new());
    vm.call(function, Value::Undefined, &[step, suppress])
}
