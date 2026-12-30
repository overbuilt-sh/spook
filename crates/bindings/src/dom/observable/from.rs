//! Observable.from chooses a protocol at conversion. Each new subscription
//! acquires its own iterator and pulls only while the Subscriber is active.

use super::{End, Observable, Source, abort, active, close, next};
use crate::streams::react;
use crate::webidl::Cx;
use spook_js::{Error, Flags, JsResult, Value};

#[derive(Clone, Copy)]
pub(super) enum Input {
    Iterable,
    AsyncIterable,
    Promise,
}

fn async_method(cx: &mut Cx, value: Value) -> JsResult {
    let key = cx.vm.symbol_async_iterator();
    let method = cx.vm.get_value(value, key)?;
    if method.is_nullish() || cx.vm.is_function(method) {
        Ok(method)
    } else {
        cx.type_error("The async iterator method is not a function")
    }
}

pub(super) fn convert(cx: &mut Cx) -> JsResult {
    of(cx, cx.arg(0))
}

pub(super) fn of(cx: &mut Cx, value: Value) -> JsResult {
    if !value.is_object() {
        return cx.type_error("An Observable source must be an object");
    }
    if cx.state_of::<Observable>(value).is_some() {
        return Ok(value);
    }
    let kind = if !async_method(cx, value)?.is_nullish() {
        Input::AsyncIterable
    } else if !cx.vm.iterator_method(value)?.is_undefined() {
        Input::Iterable
    } else if cx.vm.is_promise(value) {
        Input::Promise
    } else {
        return cx.type_error("Expected an Observable, iterable, async iterable or Promise");
    };
    Observable::create(cx, Source::From(value, kind))
}

fn rejected(cx: &mut Cx, error: Value) -> Value {
    let promise = cx.vm.new_host_promise();
    cx.vm.settle_promise(promise, Err(error));
    promise.into()
}

fn observe_promise(cx: &mut Cx, subscriber: Value, promise: Value) -> JsResult<()> {
    react(cx, promise, &[subscriber], |cx, values, result| {
        match result {
            Ok(value) => {
                next(cx, values[0], value)?;
                close(cx, values[0], End::Complete)?;
            }
            Err(error) => close(cx, values[0], End::Error(error))?,
        }
        Ok(Value::Undefined)
    });
    Ok(())
}

/// GetIterator(async) falls back to CreateAsyncFromSyncIterator if the async
/// method has disappeared. Give the VM the iterator we just acquired, without
/// looking up either of the source's protocol methods a second time.
fn async_from_sync(cx: &mut Cx, iterator: Value) -> JsResult<(Value, Value)> {
    let source = cx.vm.new_object_with_prototype(None);
    let method = cx.vm.new_function_with("", 0, iterator, |vm, call| {
        Ok(vm.function_data(call.callee.into()).unwrap_or_default())
    });
    let key = cx.vm.symbol_iterator();
    cx.vm.define_value(source, key, method.into(), Flags::ALL);
    cx.vm.async_iterator(source.into())
}

pub(super) fn start(
    cx: &mut Cx,
    subscriber: Value,
    signal: Value,
    value: Value,
    kind: Input,
) -> JsResult<()> {
    let method = match kind {
        Input::Promise => return observe_promise(cx, subscriber, value),
        Input::Iterable => cx.vm.iterator_method(value)?,
        Input::AsyncIterable => async_method(cx, value)?,
    };
    let asynchronous = matches!(kind, Input::AsyncIterable);
    let fallback = asynchronous && method.is_nullish();
    let method = if fallback { cx.vm.iterator_method(value)? } else { method };
    if method.is_undefined() {
        return cx.type_error("The source is no longer iterable");
    }
    let iterator = cx.vm.call(method, value, &[])?;
    if !iterator.is_object() {
        return cx.type_error("The iterator is not an object");
    }
    let (iterator, advance) = if fallback {
        async_from_sync(cx, iterator)?
    } else {
        let key = cx.vm.key("next");
        match cx.vm.get_value(iterator, key) {
            Ok(advance) => (iterator, advance),
            // The factory can fail synchronously. A failure getting the
            // async next method is delivered like a failed first pull.
            Err(Error::Exception(error)) if asynchronous => {
                let promise = rejected(cx, error);
                return observe_promise(cx, subscriber, promise);
            }
            Err(error) => return Err(error),
        }
    };
    // Acquisition may have aborted the subscription. Finish validating the
    // record first; no pull or close algorithm has been started yet.
    if !active(cx, subscriber) {
        return Ok(());
    }
    let id = abort::on_abort(cx, signal, vec![iterator, signal], move |cx, values| {
        let result = return_iterator(cx, values[0], values[1], asynchronous);
        if let Err(Error::Exception(error)) = result {
            if asynchronous {
                // Async close has no caller to await the rejected promise.
                rejected(cx, error);
            } else {
                cx.report(error);
            }
        }
    });
    let Some(id) = id else { return Ok(()) };
    if asynchronous {
        return pull(cx, [subscriber, signal, iterator, advance], id);
    }
    let result = iterate(cx, subscriber, iterator, advance);
    // Iterator exhaustion and errors thrown by next() are not cancellation.
    abort::forget(cx, signal, id);
    result?;
    close(cx, subscriber, End::Complete)
}

fn item(cx: &mut Cx, result: Value) -> JsResult<Option<Value>> {
    let Value::Object(object) = result else {
        return cx.type_error("The iterator result is not an object");
    };
    let done = cx.vm.key("done");
    let done = cx.vm.get(object, done)?;
    if cx.vm.to_boolean(done) {
        return Ok(None);
    }
    let value = cx.vm.key("value");
    cx.vm.get(object, value).map(Some)
}

fn iterate(cx: &mut Cx, subscriber: Value, iterator: Value, advance: Value) -> JsResult<()> {
    cx.hold(&[iterator, advance]);
    let mark = cx.vm.value_count();
    let mut steps = 0u32;
    while active(cx, subscriber) {
        if steps.is_multiple_of(256) {
            cx.vm.check_budget()?;
        }
        steps = steps.wrapping_add(1);
        cx.vm.give_way()?;
        let result = cx.vm.call(advance, iterator, &[])?;
        let Some(value) = item(cx, result)? else { break };
        next(cx, subscriber, value)?;
        // In particular, an iterator can yield an unbounded stream of objects.
        cx.vm.forget_values(mark);
    }
    Ok(())
}

/// Exactly one asynchronous next() is outstanding. The reaction traces the
/// whole iterator record, not just the promise that is currently pending.
fn pull(cx: &mut Cx, values: [Value; 4], id: u64) -> JsResult<()> {
    let [_, _, iterator, advance] = values;
    let request = cx.vm.call(advance, iterator, &[]).and_then(|result| cx.vm.promise_for(result));
    let promise = match request {
        Ok(promise) => promise.into(),
        Err(Error::Exception(error)) => rejected(cx, error),
        Err(error) => return Err(error),
    };
    react(cx, promise, &values, move |cx, values, result| {
        let (subscriber, signal) = (values[0], values[1]);
        // An outstanding pull still observes done and value after cancellation.
        // The inactive subscriber ignores delivery; only a new pull is gated.
        let end = match result.map_err(Error::Exception).and_then(|step| item(cx, step)) {
            Ok(Some(value)) => {
                next(cx, subscriber, value)?;
                if active(cx, subscriber) {
                    pull(cx, [subscriber, signal, values[2], values[3]], id)?;
                }
                return Ok(Value::Undefined);
            }
            Ok(None) => End::Complete,
            Err(Error::Exception(reason)) => End::Error(reason),
            Err(error) => return Err(error),
        };
        abort::forget(cx, signal, id);
        close(cx, subscriber, end)?;
        Ok(Value::Undefined)
    });
    Ok(())
}

fn return_iterator(cx: &mut Cx, iterator: Value, signal: Value, asynchronous: bool) -> JsResult<()> {
    const INVALID_RESULT: &str = "Iterator return() must return an Object";
    let key = cx.vm.key("return");
    let method = cx.vm.get_value(iterator, key)?;
    if method.is_nullish() {
        return Ok(());
    }
    if asynchronous {
        let reason = abort::reason(cx, signal).unwrap_or_default();
        let result = cx.vm.call(method, iterator, &[reason])?;
        let promise = cx.vm.promise_for(result)?;
        react(cx, promise.into(), &[], |cx, _, result| {
            if !result.map_err(Error::Exception)?.is_object() {
                return cx.type_error(INVALID_RESULT);
            }
            Ok(Value::Undefined)
        });
    } else if !cx.vm.call(method, iterator, &[])?.is_object() {
        return cx.type_error(INVALID_RESULT);
    }
    Ok(())
}
