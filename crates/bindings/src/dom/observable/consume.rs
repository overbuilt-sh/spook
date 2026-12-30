//! Promise-returning consumers. Each subscription owns its promise, callback
//! and accumulated value, including the distinction between no value and
//! an explicitly supplied `undefined`.

use super::{Observer, abort, options, subscribe, unsubscribe};
use crate::streams::new_result;
use crate::webidl::{Cx, Member, world_of};
use spook_js::{Error, Flags, HostData, JsResult, ObjectId, PropertyKey, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Array,
    Each,
    First,
    Last,
    Some,
    Every,
    Find,
    Reduce,
}

struct Consumer {
    kind: Kind,
    promise: ObjectId,
    callback: Value,
    result: Cell<Option<Value>>,
}

impl HostData for Consumer {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.object(self.promise);
        tracer.value(self.callback);
        tracer.value(self.result.get().unwrap_or_default());
    }
}

/// Consumers that can stop early follow the caller via a dependent signal.
/// That signal's algorithms run after the caller's abort event. Each consumer
/// still removes only its own registration when it stops early.
fn dependent(cx: &mut Cx) -> JsResult {
    // Use the native AbortSignal.any operation with a private one-item
    // iterable. Neither the global method nor Array's iterator is trusted.
    let any = abort::ABORT_SIGNAL.members.iter().find_map(|member| match *member {
        Member::Static("any", _, op) => Some(op),
        _ => None,
    });
    let Some(any) = any else { return cx.type_error("AbortSignal.any is unavailable") };
    let sources = cx.vm.new_object_with_prototype(None);
    let key = cx.vm.symbol_iterator();
    let iterator = cx.vm.new_function_from("", 0, |_, call| Ok(call.this()));
    cx.vm.define_value(sources, key, iterator.into(), Flags::NONE);
    let used = Cell::new(false);
    let next = cx.vm.new_function_with("", 0, cx.this, move |vm, call| {
        let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
        let value = vm.function_data(call.callee.into()).unwrap_or_default();
        Ok(new_result(&mut Cx::new(vm, &world), value, used.replace(true)))
    });
    cx.put(sources, "next", next.into());
    let create = cx.vm.new_function_from("", 1, move |vm, call| {
        let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
        let mut cx = Cx::new(vm, &world);
        cx.call = Some(*call);
        any(&mut cx)
    });
    cx.vm.call(create.into(), Value::Undefined, &[sources.into()])
}

pub(super) fn start(cx: &mut Cx, kind: Kind) -> JsResult {
    let (callback, signal) = match kind {
        Kind::Array | Kind::First | Kind::Last => (Value::Undefined, options(cx, 0)?),
        Kind::Reduce => (cx.function(0)?, options(cx, 2)?),
        _ => (cx.function(0)?, options(cx, 1)?),
    };
    if let Some(reason) = abort::reason(cx, signal) {
        return Err(Error::Exception(reason));
    }
    let signal = match kind {
        Kind::Array | Kind::Last => signal,
        _ if signal.is_undefined() => signal,
        _ => {
            // A source signal retains its dependents. Share this private one
            // so repeated short-lived consumers leave bounded state behind.
            let mut source = Cx::new(cx.vm, &cx.world);
            source.this = signal;
            source.cached("Observable consumer signal", dependent)?
        }
    };
    let result = match kind {
        Kind::Array => Some(cx.vm.new_array(Vec::new()).into()),
        Kind::Reduce if cx.arg_count() > 1 => Some(cx.arg(1)),
        _ => None,
    };
    let promise = cx.vm.new_host_promise();
    cx.hold(&[promise.into()]);
    let state = Consumer { kind, promise, callback, result: Cell::new(result) };
    let consumer = cx.vm.new_host_object(None, 0, Some(Rc::new(state)), None);
    subscribe(cx, cx.this, Observer::Consumer(consumer.into()), signal)?;
    Ok(promise.into())
}

impl Consumer {
    /// Some means this value decides the result, so the source can be released.
    fn accept(&self, cx: &mut Cx, value: Value, index: u64) -> JsResult<Option<Value>> {
        let position = (index as f64).into();
        match self.kind {
            Kind::First => return Ok(Some(value)),
            Kind::Last => self.result.set(Some(value)),
            Kind::Array => {
                if index >= u64::from(u32::MAX) {
                    return cx.vm.throw_range("The array is too large");
                }
                if let Some(Value::Object(array)) = self.result.get() {
                    cx.vm.define_value(array, PropertyKey::Index(index as u32), value, Flags::ALL);
                }
            }
            Kind::Reduce => {
                let result = match self.result.get() {
                    Some(previous) => {
                        cx.vm.call(self.callback, Value::Undefined, &[previous, value, position])?
                    }
                    None => value,
                };
                self.result.set(Some(result));
            }
            kind => {
                let result = cx.vm.call(self.callback, Value::Undefined, &[value, position])?;
                let matches = cx.vm.to_boolean(result);
                match kind {
                    Kind::Some if matches => return Ok(Some(Value::TRUE)),
                    Kind::Every if !matches => return Ok(Some(Value::FALSE)),
                    Kind::Find if matches => return Ok(Some(value)),
                    _ => {}
                }
            }
        }
        Ok(None)
    }
}

pub(super) fn next(
    cx: &mut Cx,
    consumer: Value,
    subscriber: Value,
    id: u64,
    value: Value,
    index: u64,
) -> JsResult<()> {
    let Some(state) = cx.vm.host_object_data::<Consumer>(consumer) else { return Ok(()) };
    let result = match state.accept(cx, value, index) {
        Ok(None) => return Ok(()),
        Ok(Some(result)) => Ok(result),
        Err(Error::Exception(reason)) => Err(reason),
        Err(error) => return Err(error),
    };
    // The predicate or reducer may already have aborted or completed the source.
    unsubscribe(cx, subscriber, id, result)
}

pub(super) fn settle(cx: &mut Cx, consumer: Value, result: Result<Value, Value>) {
    if let Some(state) = cx.vm.host_object_data::<Consumer>(consumer) {
        cx.vm.settle_promise(state.promise, result);
    }
}

pub(super) fn complete(cx: &mut Cx, consumer: Value) {
    let Some(state) = cx.vm.host_object_data::<Consumer>(consumer) else { return };
    let result = match state.kind {
        Kind::Some => Ok(Value::FALSE),
        Kind::Every => Ok(Value::TRUE),
        Kind::Find | Kind::Each => Ok(Value::Undefined),
        _ => state.result.get().ok_or_else(|| {
            let name = if matches!(state.kind, Kind::Reduce) { "TypeError" } else { "RangeError" };
            cx.vm.new_error_named(name, "The Observable completed without a value").into()
        }),
    };
    cx.vm.settle_promise(state.promise, result);
}
