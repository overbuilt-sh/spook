//! <https://streams.spec.whatwg.org/>
//!
//! Streams, their controllers, readers and writers are objects that refer to
//! each other by their JavaScript values, so that the collector sees all of it.
//! What the specification calls algorithms are the variants of [`source::Source`],
//! [`writable::Sink`], [`transform::Transformer`] and [`reader::ReadRequest`].

pub mod byob;
pub mod bytes;
pub mod collect;
pub mod controller;
mod iterable;
pub mod iterator;
mod pipe;
pub mod readable;
pub mod reader;
pub mod source;
pub mod strategy;
mod tee;
pub mod text;
pub mod transform;
pub mod writable;
pub mod writer;

use crate::webidl::{Cx, State, world_of};
use spook_js::{Error, HostData, JsResult, ObjectId, Value};
use std::rc::Rc;

/// What an object of this kind holds. Any other value is like an object that
/// nothing uses.
fn data<T: State + Default>(cx: &Cx, object: Value) -> Rc<T> {
    cx.state_of(object).unwrap_or_default()
}

/// The same for objects that scripts never see.
fn hidden<T: HostData + Default>(cx: &Cx, object: Value) -> Rc<T> {
    cx.vm.host_object_data(object).unwrap_or_default()
}

fn new_hidden(cx: &mut Cx, data: impl HostData) -> Value {
    cx.vm.new_host_object(None, 0, Some(Rc::new(data)), None).into()
}

// Promises.

fn new_promise(cx: &mut Cx) -> Value {
    cx.vm.new_host_promise().into()
}

fn resolve(cx: &mut Cx, promise: Value, value: Value) {
    if let Value::Object(promise) = promise {
        cx.vm.settle_promise(promise, Ok(value));
    }
}

fn reject(cx: &mut Cx, promise: Value, reason: Value) {
    if let Value::Object(promise) = promise {
        cx.vm.settle_promise(promise, Err(reason));
    }
}

fn resolved(cx: &mut Cx, value: Value) -> Value {
    let promise = new_promise(cx);
    resolve(cx, promise, value);
    promise
}

fn rejected(cx: &mut Cx, reason: Value) -> Value {
    let promise = new_promise(cx);
    reject(cx, promise, reason);
    promise
}

fn rejected_type(cx: &mut Cx, message: &str) -> Value {
    let error = new_type_error(cx, message);
    rejected(cx, error)
}

/// A promise for a result. It stays pending if the script was stopped.
fn promise_of(cx: &mut Cx, result: JsResult) -> Value {
    match result {
        Ok(value) => resolved(cx, value),
        Err(Error::Exception(error)) => rejected(cx, error),
        Err(Error::Terminated) => new_promise(cx),
    }
}

fn is_pending(cx: &mut Cx, promise: Value) -> bool {
    promise.as_object().is_some_and(|promise| cx.vm.promise_result(promise).is_none())
}

/// Says that nobody has to hear of it if the promise is rejected.
fn set_handled(cx: &mut Cx, promise: Value) {
    if let Value::Object(promise) = promise {
        cx.vm.set_handled(promise);
    }
}

/// Runs `f` once a promise is settled, with values that are kept until then.
fn react(
    cx: &mut Cx,
    promise: Value,
    values: &[Value],
    f: impl Fn(&mut Cx, &[Value], Result<Value, Value>) -> JsResult + 'static,
) -> Value {
    let Value::Object(promise) = promise else { return Value::Undefined };
    let run = move |vm: &mut spook_js::Vm, values: &[Value], result| match world_of(vm) {
        Some(world) => f(&mut Cx::new(vm, &world), values, result),
        None => Ok(Value::Undefined),
    };
    cx.vm.react(promise, values.to_vec(), run).into()
}

/// The promise again, but fulfilled with undefined.
fn without_value(cx: &mut Cx, promise: Value) -> Value {
    react(cx, promise, &[], |_, _, result| match result {
        Ok(_) => Ok(Value::Undefined),
        Err(reason) => Err(Error::Exception(reason)),
    })
}

fn queue_microtask(cx: &mut Cx, values: Vec<Value>, f: impl Fn(&mut Cx, &[Value]) + 'static) {
    let run = cx.vm.new_function_from("", 0, move |vm, call| {
        let values = call.args(vm);
        if let Some(world) = world_of(vm) {
            f(&mut Cx::new(vm, &world), &values);
        }
        Ok(Value::Undefined)
    });
    cx.vm.queue_job(run.into(), values);
}

// Values.

fn new_type_error(cx: &mut Cx, message: &str) -> Value {
    cx.vm.new_error_named("TypeError", message).into()
}

fn range_error<T>(cx: &mut Cx, message: &str) -> JsResult<T> {
    Err(Error::Exception(cx.vm.new_error_named("RangeError", message).into()))
}

/// `{ value, done }`
fn new_result(cx: &mut Cx, value: Value, done: bool) -> Value {
    let result = cx.vm.new_object();
    cx.put(result, "value", value);
    cx.put(result, "done", done.into());
    result.into()
}

fn number_or_null(number: Option<f64>) -> Value {
    number.map_or(Value::Null, Value::Number)
}

/// An argument of the type `object`, or `None` without one.
fn object_argument(cx: &mut Cx, index: usize) -> JsResult<Option<ObjectId>> {
    match cx.arg(index) {
        Value::Object(object) => Ok(Some(object)),
        Value::Undefined => Ok(None),
        _ => cx.type_error("The argument is not an object"),
    }
}

/// A member of a dictionary that is a function, or undefined.
fn callback(cx: &mut Cx, dict: Option<ObjectId>, name: &str) -> JsResult {
    match cx.member(dict, name)? {
        Some(function) if cx.vm.is_function(function) => {
            // A getter may have made it just now.
            cx.hold(&[function]);
            Ok(function)
        }
        Some(_) => cx.type_error(&format!("The member '{name}' is not a function")),
        None => Ok(Value::Undefined),
    }
}

/// Calls a method of what a script gave. Without it, there is nothing to wait for.
fn invoke(cx: &mut Cx, function: Value, object: Value, arguments: &[Value]) -> Value {
    if function.is_undefined() {
        return resolved(cx, Value::Undefined);
    }
    let result = cx.vm.call(function, object, arguments);
    promise_of(cx, result)
}

/// `[EnforceRange] unsigned long long`
fn whole_number(cx: &mut Cx, value: Value) -> JsResult<usize> {
    let number = cx.finite(value)?.trunc();
    if (0.0..=9_007_199_254_740_991.0).contains(&number) {
        Ok(number as usize)
    } else {
        cx.type_error("The number is out of range")
    }
}
