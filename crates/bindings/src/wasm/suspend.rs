//! Code that waits for promises:
//! <https://webassembly.github.io/js-promise-integration/js-api/#jspi>

use super::call::{Awaited, call_with, catch, give, go_on, results, returned, trap_error};
use super::value::func_of;
use super::{HostFunction, Machine, count};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, HostData, JsResult, ObjectId, Tracer, Value, Vm};
use spook_wasm::{FuncType, Suspension};
use std::cell::RefCell;
use std::rc::Rc;

pub struct SuspendingState {
    pub function: Value,
}

impl State for SuspendingState {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.function);
    }
}

pub const SUSPENDING: Interface = interface("Suspending").in_namespace("WebAssembly").constructor(1, |cx| {
    let function = cx.arg(0);
    if !cx.vm.is_function(function) {
        return cx.type_error("The argument is not a function");
    }
    cx.construct(SuspendingState { function })
});

/// An activation that waits for a promise.
struct Waiting {
    machine: Rc<Machine>,
    /// Until it goes on.
    suspension: RefCell<Option<Suspension>>,
    /// What it called, and the type of what a script called.
    function: Rc<HostFunction>,
    ty: Rc<FuncType>,
}

impl HostData for Waiting {
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(suspension) = &*self.suspension.borrow() {
            self.machine.mark(tracer, |store, visit| store.mark_suspension(suspension, visit));
        }
    }
}

/// `WebAssembly.promising(function)`
pub fn promising(cx: &mut Cx) -> JsResult {
    let function = cx.arg(0);
    let Some(func) = func_of(cx.vm, function) else {
        return cx.type_error("The argument is not a function that WebAssembly exports");
    };
    let machine = cx.world.wasm.clone();
    let ty = Rc::new(machine.store.borrow().func_type(func).clone());
    let promising = cx.vm.new_function_with("", 1, function, move |vm, call| {
        machine.scope(|| {
            let promise = vm.new_host_promise();
            let result = call_with(vm, &machine, func, &ty, call, true);
            settle(vm, &machine, &ty, promise, result)?;
            Ok(promise.into())
        })
    });
    Ok(promising.into())
}

/// Settles the promise that a script got, or waits for another one first.
fn settle(
    vm: &mut Vm,
    machine: &Rc<Machine>,
    ty: &Rc<FuncType>,
    promise: ObjectId,
    result: JsResult<Option<Awaited>>,
) -> JsResult<()> {
    let result = match result {
        Ok(Some(awaited)) => {
            wait(vm, machine, ty, promise, awaited);
            return Ok(());
        }
        Ok(None) => results(vm, machine, ty),
        Err(error) => Err(error),
    };
    match result {
        Ok(value) => vm.settle_promise(promise, Ok(value)),
        Err(Error::Exception(error)) => vm.settle_promise(promise, Err(error)),
        Err(error) => return Err(error),
    }
    Ok(())
}

fn wait(vm: &mut Vm, machine: &Rc<Machine>, ty: &Rc<FuncType>, promise: ObjectId, awaited: Awaited) {
    let suspension = machine.store.borrow_mut().suspend();
    count(vm, suspension.as_ref().map_or(0, Suspension::size));
    let waiting = Rc::new(Waiting {
        machine: Rc::clone(machine),
        suspension: RefCell::new(suspension),
        function: awaited.function,
        ty: Rc::clone(ty),
    });
    let object = vm.new_host_object(None, 0, Some(waiting.clone()), None);
    vm.react(awaited.promise, vec![object.into(), promise.into()], move |vm, values, result| {
        if let Some(promise) = values[1].as_object() {
            waiting.machine.scope(|| {
                let result = waiting.go_on(vm, result);
                settle(vm, &waiting.machine, &waiting.ty, promise, result)
            })?;
        }
        Ok(Value::Undefined)
    });
}

impl Waiting {
    fn go_on(&self, vm: &mut Vm, result: Result<Value, Value>) -> JsResult<Option<Awaited>> {
        let machine = &self.machine;
        let Some(suspension) = self.suspension.take() else { return Ok(None) };
        let restored = machine.store.borrow_mut().restore(suspension);
        restored.map_err(|trap| trap_error(vm, trap))?;
        let answer = catch(vm, machine, |vm| {
            returned(vm, machine, result.map_err(Error::Exception)?, &self.function.ty)
        });
        let outcome = give(machine, answer)?;
        go_on(vm, machine, outcome, true)
    }
}
