//! <https://streams.spec.whatwg.org/#abstract-opdef-readablestreamfromiterable>

use super::source::Source;
use super::{controller, promise_of, react, readable, resolved};
use crate::webidl::Cx;
use spook_js::{JsResult, Value};

pub fn from(cx: &mut Cx, iterable: Value) -> JsResult {
    if !iterable.is_object() {
        return cx.type_error("The argument is not an object");
    }
    let (iterator, next) = cx.vm.async_iterator(iterable)?;
    readable::create(cx, Source::Iterator(iterator, next), 0.0, Value::Undefined, Value::Undefined)
}

pub fn pull(cx: &mut Cx, controller: Value, iterator: Value, next: Value) -> Value {
    let result = cx.vm.call(next, iterator, &[]);
    let result = promise_of(cx, result);
    react(cx, result, &[controller], |cx, values, result| {
        let Value::Object(result) = result.map_err(spook_js::Error::Exception)? else {
            return cx.type_error("The iterator returned something that is not an object");
        };
        let done = cx.vm.key("done");
        let done = cx.vm.get(result, done)?;
        if cx.vm.to_boolean(done) {
            controller::close(cx, values[0]);
        } else {
            let value = cx.vm.key("value");
            let value = cx.vm.get(result, value)?;
            controller::enqueue(cx, values[0], value)?;
        }
        Ok(Value::Undefined)
    })
}

/// <https://webidl.spec.whatwg.org/#async-sequence-close>
pub fn cancel(cx: &mut Cx, iterator: Value, reason: Value) -> Value {
    let returned = close(cx, iterator, reason);
    let Some(returned) = returned.transpose() else { return resolved(cx, Value::Undefined) };
    let returned = promise_of(cx, returned);
    react(cx, returned, &[], |cx, _, result| match result.map_err(spook_js::Error::Exception)? {
        Value::Object(_) => Ok(Value::Undefined),
        _ => cx.type_error("The iterator returned something that is not an object"),
    })
}

fn close(cx: &mut Cx, iterator: Value, reason: Value) -> JsResult<Option<Value>> {
    let Value::Object(object) = iterator else { return Ok(None) };
    let key = cx.vm.key("return");
    let method = cx.vm.get(object, key)?;
    if method.is_nullish() {
        return Ok(None);
    }
    cx.vm.call(method, iterator, &[reason]).map(Some)
}
