//! Calls in both directions:
//! <https://webassembly.github.io/spec/js-api/#exported-functions>

use super::value::{any_bits, check_visible, to_script, to_wasm};
use super::{Exported, HostKind, Machine, error, esm, exception, memory, strings, throw};
use spook_js::{Call, Error, JsResult, ObjectId, Value, Vm};
use spook_wasm::{AtomicKind, AtomicWait, Func, FuncType, Outcome, Reached, Trap};
use std::rc::Rc;

/// The function that scripts get for one of the store's, always the same.
/// <https://webassembly.github.io/spec/js-api/#a-new-exported-function>
pub fn function(vm: &mut Vm, machine: &Rc<Machine>, func: Func) -> Value {
    let reached = Reached::Func(func);
    if let Some(function) = machine.object(vm, reached) {
        return function;
    }
    let (ty, name) = {
        let store = machine.store.borrow();
        let name = match store.host_id(func) {
            Some(id) => machine.functions.borrow()[id as u32].index,
            None => store.func_index(func),
        };
        (store.func_type(func).clone(), name)
    };
    let function = new_function(vm, machine, func, &name.to_string(), ty);
    let prototype = machine.prototypes.borrow().get(&vm.current_realm()).copied();
    if prototype.is_some() {
        vm.set_prototype(function, prototype);
    }
    machine.set_object(reached, function.into());
    function.into()
}

pub fn new_function(vm: &mut Vm, machine: &Rc<Machine>, func: Func, name: &str, ty: FuncType) -> ObjectId {
    let data = Exported { machine: machine.clone(), func };
    let data = vm.new_host_object(None, 0, Some(Rc::new(data)), None);
    let (length, owner) = (ty.params.len() as u32, machine.clone());
    vm.new_function_with(name, length, data.into(), move |vm, call| {
        owner.scope(|| call_exported(vm, &owner, func, &ty, call))
    })
}

/// <https://webassembly.github.io/spec/js-api/#call-an-exported-function>
fn call_exported(vm: &mut Vm, machine: &Rc<Machine>, func: Func, ty: &FuncType, call: &Call) -> JsResult {
    check_visible(vm, &ty.params)?;
    check_visible(vm, &ty.results)?;
    // Most have few parameters.
    let (mut few, mut many) = ([0; 8], Vec::new());
    let count = ty.params.len();
    let arguments = if count <= few.len() {
        &mut few[..count]
    } else {
        many.resize(count, 0);
        &mut many[..]
    };
    for (index, (argument, ty)) in arguments.iter_mut().zip(&ty.params).enumerate() {
        *argument = to_wasm(vm, machine, call.arg(vm, index), *ty)?;
    }
    run(vm, machine, func, arguments)?;
    let result = |vm: &mut Vm, bits: u64, ty| to_script(vm, machine, bits, ty);
    match &*ty.results {
        [] => Ok(Value::Undefined),
        [ty] => {
            let bits = machine.store.borrow().results(1)[0];
            Ok(result(vm, bits, *ty))
        }
        types => {
            let slots = machine.store.borrow().results(types.len()).to_vec();
            let values = slots.into_iter().zip(types).map(|(bits, ty)| result(vm, bits, *ty)).collect();
            Ok(vm.new_array(values).into())
        }
    }
}

/// Runs a function to its end, with everything it asks for on the way. The
/// store has the results after.
pub fn run(vm: &mut Vm, machine: &Rc<Machine>, func: Func, arguments: &[u64]) -> JsResult<()> {
    let values = vm.value_count();
    let mut outcome = machine.store.borrow_mut().call(func, arguments);
    loop {
        if machine.store.borrow().has_grown() {
            memory::refresh_grown(vm, machine);
        }
        if !machine.live.borrow().is_empty() {
            esm::refresh_exports(vm, machine);
        }
        let result = match outcome {
            Outcome::Done => return Ok(()),
            Outcome::Trap(trap) => return Err(trap_error(vm, trap)),
            Outcome::Exception(bits) => return Err(exception::to_error(vm, machine, bits)),
            Outcome::Call { func, id } => call_host(vm, machine, func, id as u32),
            Outcome::Atomic(wait) => wait_or_notify(vm, machine, wait).map(|bits| Answer::Slot(bits.into())),
            Outcome::Collect => {
                machine.collect(vm);
                vm.check_budget().map(|()| Answer::GoOn)
            }
            Outcome::Interrupt => vm.check_budget().map(|()| Answer::GoOn),
        };
        if result.is_ok() {
            // What the script made is in the store now, or garbage.
            vm.forget_values(values);
        }
        let mut store = machine.store.borrow_mut();
        outcome = match result {
            Ok(Answer::GoOn) => store.resume(),
            Ok(Answer::Slot(bits)) => store.finish_call(&[bits]),
            Ok(Answer::Slots(slots)) => store.finish_call(&slots),
            Ok(Answer::Throw(bits)) => store.throw(bits),
            Err(error) => {
                store.abandon();
                return Err(error);
            }
        };
    }
}

/// What the interpreter goes on with.
enum Answer {
    GoOn,
    Slot(u64),
    Slots(Vec<u64>),
    Throw(u64),
}

fn trap_error(vm: &mut Vm, trap: Trap) -> Error {
    match trap {
        // The same as for a script that calls itself too often.
        Trap::StackOverflow => error(vm, "RangeError", "Maximum call stack size exceeded"),
        trap => error(vm, "RuntimeError", &trap.to_string()),
    }
}

/// An error ends the activation; exceptions that code may catch do not.
fn call_host(vm: &mut Vm, machine: &Rc<Machine>, func: Func, id: u32) -> JsResult<Answer> {
    // The arguments are on the store's stack, so nothing gets lost.
    vm.give_way()?;
    let function = Rc::clone(&machine.functions.borrow()[id]);
    let script = match function.kind {
        HostKind::Builtin(builtin) => {
            let mut arguments = [0; 3];
            let count = function.ty.params.len();
            arguments[..count].copy_from_slice(machine.store.borrow().arguments(func));
            return match strings::run(vm, machine, builtin, arguments) {
                Ok(bits) => Ok(Answer::Slot(bits)),
                Err(message) => throw(vm, "RuntimeError", message),
            };
        }
        HostKind::Script(script) => script,
    };
    let held = machine.held.borrow().len();
    let result = call_script(vm, machine, func, script, &function.ty);
    machine.held.borrow_mut().truncate(held);
    match result {
        Err(Error::Exception(value)) => Ok(Answer::Throw(exception::from_script(vm, machine, value))),
        result => result,
    }
}

/// <https://webassembly.github.io/spec/js-api/#run-a-host-function>
fn call_script(
    vm: &mut Vm,
    machine: &Rc<Machine>,
    func: Func,
    script: Value,
    ty: &FuncType,
) -> JsResult<Answer> {
    check_visible(vm, &ty.params)?;
    check_visible(vm, &ty.results)?;
    let slots = machine.store.borrow().arguments(func).to_vec();
    let arguments: Vec<Value> =
        slots.into_iter().zip(&ty.params).map(|(bits, ty)| to_script(vm, machine, bits, *ty)).collect();
    let result = vm.call(script, Value::Undefined, &arguments)?;
    match &*ty.results {
        [] => Ok(Answer::Slots(Vec::new())),
        [ty] => Ok(Answer::Slot(to_wasm(vm, machine, result, *ty)?)),
        types => {
            let values = vm.values_of(result)?;
            if values.len() != types.len() {
                return vm.throw_type("The function returned another number of values than it should");
            }
            let slots = values.into_iter().zip(types).map(|(value, ty)| to_wasm(vm, machine, value, *ty));
            Ok(Answer::Slots(slots.collect::<JsResult<_>>()?))
        }
    }
}

/// No other thread has the memory, so nobody can wake this one, and only
/// promises of `Atomics.waitAsync` may wait to be woken.
fn wait_or_notify(vm: &mut Vm, machine: &Rc<Machine>, wait: AtomicWait) -> JsResult<u32> {
    match wait.kind {
        AtomicKind::Notify(count) => {
            let bytes = Rc::clone(machine.store.borrow().memory_bytes(wait.memory));
            Ok(vm.wake(&bytes, wait.address as usize, f64::from(count)) as u32)
        }
        AtomicKind::Wait(_) if !vm.can_block() => Err(trap_error(vm, Trap::CannotWait)),
        AtomicKind::Wait(nanoseconds) => {
            let limit = if nanoseconds < 0 { f64::INFINITY } else { nanoseconds as f64 / 1e6 };
            vm.sleep(limit)?;
            // As told by the specification: the time is over.
            Ok(2)
        }
    }
}

impl Machine {
    /// Looks for garbage because the store wants that.
    fn collect(&self, vm: &mut Vm) {
        vm.collect_garbage();
    }

    /// A function of the store for one of a script's.
    pub fn import_script(
        self: &Rc<Self>,
        vm: &mut Vm,
        function: Value,
        ty: spook_wasm::TypeId,
        index: u32,
    ) -> Func {
        let signature = self.store.borrow().types().func(ty).cloned().unwrap_or_default();
        let id = self.add_function(vm, HostKind::Script(function), signature, index);
        self.store.borrow_mut().new_host_function_of(ty, id)
    }

    /// The exception that code catches when a script throws a value.
    pub fn script_exception(self: &Rc<Self>, vm: &mut Vm, value: Value) -> u64 {
        let payload = if value == Value::Null { 0 } else { any_bits(vm, self, value) };
        let tag = self.script_tag();
        self.store.borrow_mut().new_exception(tag, &[payload]).to_bits()
    }
}
