//! `for await (const chunk of stream)`:
//! <https://streams.spec.whatwg.org/#rs-asynciterator> and
//! <https://webidl.spec.whatwg.org/#js-asynchronous-iterable>

use super::readable::cancel;
use super::reader::{self, END, ReadRequest, Reader};
use super::{data, is_pending, new_promise, new_result, promise_of, react, resolved};
use crate::webidl::{Cx, define, world_of};
use spook_js::{Error, Flags, HostData, JsResult, ObjectId, Tracer, Value, Vm};
use std::cell::Cell;
use std::rc::Rc;

struct AsyncIterator {
    reader: Value,
    prevent_cancel: bool,
    /// The promise of the last call, for the next one to wait for.
    ongoing: Cell<Value>,
    finished: Cell<bool>,
}

impl HostData for AsyncIterator {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.reader);
        tracer.value(self.ongoing.get());
    }
}

/// The method `values`
pub fn values(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let prevent_cancel = cx.member_bool(options, "preventCancel")?;
    let reader = reader::acquire(cx, cx.this, false)?;
    let prototype = prototype(cx);
    let iterator = AsyncIterator {
        reader,
        prevent_cancel,
        ongoing: Cell::new(Value::Undefined),
        finished: Cell::new(false),
    };
    Ok(cx.vm.new_host_object(None, 0, Some(Rc::new(iterator)), Some(prototype)).into())
}

fn prototype(cx: &mut Cx) -> ObjectId {
    let key = cx.world.interface_id("ReadableStream");
    if let Some(prototype) = cx.window().iterators.borrow().get(&key) {
        return *prototype;
    }
    let base = cx.vm.async_iterator_prototype();
    let prototype = cx.vm.new_object_with_prototype(Some(base));
    define(cx.vm, prototype, "next", 0, |vm, call| {
        method(vm, call.this(), Value::Undefined, |cx, iterator, _| next(cx, iterator))
    });
    define(cx.vm, prototype, "return", 1, |vm, call| {
        let value = call.arg(vm, 0);
        method(vm, call.this(), value, finish)
    });
    let tag = cx.vm.new_string("ReadableStream AsyncIterator");
    let tag_key = cx.vm.symbol_to_string_tag();
    cx.vm.define_value(prototype, tag_key, tag, Flags::CONFIGURABLE);
    cx.window().iterators.borrow_mut().insert(key, prototype);
    prototype
}

/// Runs a step now, or after the one before.
fn method(vm: &mut Vm, this: Value, value: Value, step: fn(&mut Cx, Value, Value) -> Value) -> JsResult {
    let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
    let cx = &mut Cx::new(vm, &world);
    let Some(state) = cx.vm.host_object_data::<AsyncIterator>(this) else {
        let error = cx.type_error("Illegal invocation");
        return Ok(promise_of(cx, error));
    };
    let before = state.ongoing.get();
    let promise = if is_pending(cx, before) {
        react(cx, before, &[this, value], move |cx, values, _| Ok(step(cx, values[0], values[1])))
    } else {
        step(cx, this, value)
    };
    state.ongoing.set(promise);
    Ok(promise)
}

fn next(cx: &mut Cx, iterator: Value) -> Value {
    let Some(state) = cx.vm.host_object_data::<AsyncIterator>(iterator) else { return Value::Undefined };
    if state.finished.get() {
        let result = new_result(cx, Value::Undefined, true);
        return resolved(cx, result);
    }
    let chunk = new_promise(cx);
    reader::read(cx, state.reader, ReadRequest::Next(chunk, state.reader));
    react(cx, chunk, &[iterator], |cx, values, result| {
        let is_end = !matches!(result, Ok(chunk) if chunk != END);
        if let Some(state) = cx.vm.host_object_data::<AsyncIterator>(values[0]).filter(|_| is_end) {
            state.finished.set(true);
        }
        match result {
            Ok(END) => Ok(new_result(cx, Value::Undefined, true)),
            Ok(chunk) => Ok(new_result(cx, chunk, false)),
            Err(reason) => Err(Error::Exception(reason)),
        }
    })
}

fn finish(cx: &mut Cx, iterator: Value, value: Value) -> Value {
    let Some(state) = cx.vm.host_object_data::<AsyncIterator>(iterator) else { return Value::Undefined };
    let mut done = resolved(cx, Value::Undefined);
    if !state.finished.replace(true) {
        let stream = data::<Reader>(cx, state.reader).stream.get();
        if !state.prevent_cancel {
            done = cancel(cx, stream, value);
        }
        reader::release(cx, state.reader);
    }
    react(cx, done, &[value], |cx, values, result| match result {
        Ok(_) => Ok(new_result(cx, values[0], true)),
        Err(reason) => Err(Error::Exception(reason)),
    })
}
