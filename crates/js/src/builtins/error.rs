use std::rc::Rc;

use super::*;
use crate::vm::{Error, ErrorKind, Intrinsics, PreferredType, with_title};

/// Name, prototype and arguments of an error constructor.
type Default = fn(&Intrinsics) -> ObjectId;

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let error =
        vm.constructor("Error", 1, |vm, call| construct(vm, call, |i| i.error_prototype, 0), prototype);
    finish(vm, "Error", prototype);
    vm.methods(
        error,
        &[
            ("captureStackTrace", 2, |vm, call| {
                if let Value::Object(object) = call.arg(vm, 0) {
                    let title = title(vm, object)?;
                    vm.add_stack(object, &title);
                }
                Ok(Value::Undefined)
            }),
            ("isError", 1, |vm, call| {
                let Value::Object(object) = call.arg(vm, 0) else { return Ok(false.into()) };
                let is_error = match &vm.heap[object].kind {
                    Kind::Error(_) => true,
                    Kind::Host(host) => host.data.as_ref().is_some_and(|data| data.error().is_some()),
                    _ => false,
                };
                Ok(is_error.into())
            }),
        ],
    );
    vm.methods(prototype, &[("toString", 0, to_string)]);
    vm.getter(prototype, "stack", |vm, call| {
        let Value::Object(error) = call.this() else {
            return vm.wrong_receiver("Error.prototype.stack", call.this());
        };
        let Kind::Error(trace) = &vm.heap[error].kind else { return Ok(Value::Undefined) };
        let trace = Rc::clone(trace);
        let title = title(vm, error)?;
        Ok(vm.new_js_string(with_title(&title, &trace)))
    });
    vm.setter(prototype, "stack", |vm, call| {
        let (Value::Object(_), Value::String(_)) = (call.this(), call.arg(vm, 0)) else {
            return vm.throw_type("Error.prototype.stack can only be set to a string on an object");
        };
        let home = vm.intrinsics().error_prototype;
        vm.set_unless_home(call.this(), home, vm.names.stack.into(), call.arg(vm, 0))?;
        Ok(Value::Undefined)
    });
    let intrinsics = vm.intrinsics_mut();
    intrinsics.error = error;
    intrinsics.error_prototype = prototype;

    macro_rules! native_error {
        ($name:literal, $length:literal, $constructor:ident, $prototype:ident, $first:literal, $make:ident) => {{
            let parent = vm.intrinsics().error_prototype;
            let prototype = vm.heap.new_object(Some(parent), Kind::Ordinary);
            let constructor =
                vm.$make($name, $length, |vm, call| construct(vm, call, |i| i.$prototype, $first), prototype);
            vm.heap.set_prototype(constructor, Some(error));
            finish(vm, $name, prototype);
            let intrinsics = vm.intrinsics_mut();
            intrinsics.$constructor = constructor;
            intrinsics.$prototype = prototype;
        }};
    }
    native_error!("TypeError", 1, type_error, type_error_prototype, 0, constructor);
    native_error!("RangeError", 1, range_error, range_error_prototype, 0, constructor);
    native_error!("SyntaxError", 1, syntax_error, syntax_error_prototype, 0, constructor);
    native_error!("ReferenceError", 1, reference_error, reference_error_prototype, 0, constructor);
    native_error!("EvalError", 1, eval_error, eval_error_prototype, 0, constructor);
    native_error!("URIError", 1, uri_error, uri_error_prototype, 0, constructor);
    native_error!("AggregateError", 2, aggregate_error, aggregate_error_prototype, 1, constructor);
    native_error!("SuppressedError", 3, suppressed_error, suppressed_error_prototype, 2, constructor);
    // <https://webassembly.github.io/spec/js-api/#error-objects>
    native_error!("CompileError", 1, compile_error, compile_error_prototype, 0, hidden_constructor);
    native_error!("LinkError", 1, link_error, link_error_prototype, 0, hidden_constructor);
    native_error!("RuntimeError", 1, runtime_error, runtime_error_prototype, 0, hidden_constructor);
    native_error!("SuspendError", 1, suspend_error, suspend_error_prototype, 0, hidden_constructor);
}

fn finish(vm: &mut Vm, name: &'static str, prototype: ObjectId) {
    let (name, empty) = (vm.new_string(name), vm.new_string(""));
    vm.heap.put(prototype, vm.names.name, name, Flags::HIDDEN);
    vm.heap.put(prototype, vm.names.message, empty, Flags::HIDDEN);
}

/// The first line of `stack`: what `toString` says. Scripts skip it, or look for
/// the message in it.
fn title(vm: &mut Vm, error: ObjectId) -> JsResult<JsString> {
    match described(vm, error) {
        Err(Error::Exception(_)) => Ok(JsString::from("Error")),
        title => title,
    }
}

/// `first` arguments come before the message.
fn construct(vm: &mut Vm, call: &Call, default: Default, first: usize) -> JsResult {
    let new_target = if call.is_construct() { call.new_target() } else { call.callee.into() };
    let trace = vm.stack_trace().into();
    let error = vm.create_from(new_target, default, Kind::Error(trace))?;
    let message = call.arg(vm, first);
    if !message.is_undefined() {
        let message = vm.to_string_id(message)?;
        vm.heap.put(error, vm.names.message, message.into(), Flags::HIDDEN);
    }
    if first < 2
        && let Value::Object(options) = call.arg(vm, first + 1)
        && vm.has_property(options, vm.names.cause)?
    {
        let cause = vm.get(options, vm.names.cause)?;
        vm.heap.put(error, vm.names.cause, cause, Flags::HIDDEN);
    }
    if first == 1 {
        let errors = vm.collect_iterable(call.arg(vm, 0))?;
        let errors = vm.new_array(errors);
        vm.heap.put(error, vm.names.errors, errors.into(), Flags::HIDDEN);
    } else if first == 2 {
        let (reason, suppressed) = (call.arg(vm, 0), call.arg(vm, 1));
        vm.heap.put(error, vm.names.error, reason, Flags::HIDDEN);
        vm.heap.put(error, vm.names.suppressed, suppressed, Flags::HIDDEN);
    }
    Ok(error.into())
}

fn to_string(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Object(error) = call.this() else {
        return vm.wrong_receiver("Error.prototype.toString", call.this());
    };
    let text = described(vm, error)?;
    Ok(vm.new_js_string(text))
}

fn described(vm: &mut Vm, error: ObjectId) -> JsResult<JsString> {
    let name = vm.get(error, vm.names.name)?;
    let name = if name.is_undefined() { JsString::from("Error") } else { vm.to_js_string(name)? };
    let message = vm.get(error, vm.names.message)?;
    let message = if message.is_undefined() { JsString::empty() } else { vm.to_js_string(message)? };
    if name.is_empty() || message.is_empty() {
        return Ok(if name.is_empty() { message } else { name });
    }
    let mut out = crate::string::StringBuilder::new();
    out.push(&name);
    out.push_str(": ");
    out.push(&message);
    Ok(out.finish())
}

impl Vm {
    pub(super) fn throw_uri<T>(&mut self) -> JsResult<T> {
        self.throw(ErrorKind::Uri, "URI malformed")
    }

    /// `ToPrimitive` with the preference for numbers, as most built-ins want.
    pub(super) fn to_number_primitive(&mut self, value: Value) -> JsResult {
        self.to_primitive(value, PreferredType::Number)
    }
}
