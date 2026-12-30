//! Inspection observes the lifecycle without changing the values. Its abort
//! callback is for cancellation only; detach it before forwarding a terminal
//! notification or an exception from the inspector itself.

use super::{End, Operator, Subscriber, abort, active, callback, close, notify, operators};
use crate::webidl::Cx;
use spook_js::{Error, HostData, JsResult, Tracer, Value};
use std::rc::Rc;

#[derive(Default)]
struct Inspector {
    next: Value,
    complete: Value,
    error: Value,
    subscribe: Value,
    abort: Value,
}

impl HostData for Inspector {
    fn trace(&self, tracer: &mut Tracer) {
        for value in [self.next, self.complete, self.error, self.subscribe, self.abort] {
            tracer.value(value);
        }
    }
}

pub(super) fn derive(cx: &mut Cx) -> JsResult {
    let inspector = if cx.vm.is_function(cx.arg(0)) {
        Inspector { next: cx.arg(0), ..Inspector::default() }
    } else {
        let dict = cx.dict(0)?;
        Inspector {
            complete: callback(cx, dict, "complete")?,
            error: callback(cx, dict, "error")?,
            next: callback(cx, dict, "next")?,
            abort: callback(cx, dict, "abort")?,
            subscribe: callback(cx, dict, "subscribe")?,
        }
    };
    let object = cx.vm.new_host_object(None, 0, Some(Rc::new(inspector)), None);
    operators::derive(cx, Operator::Inspect(object.into(), None))
}

pub(super) fn start(cx: &mut Cx, object: Value, signal: Value) -> JsResult<Option<u64>> {
    let Some(inspector) = cx.vm.host_object_data::<Inspector>(object) else { return Ok(None) };
    if !inspector.subscribe.is_undefined() {
        cx.vm.call(inspector.subscribe, Value::Undefined, &[])?;
    }
    if inspector.abort.is_undefined() || abort::is_aborted(cx, signal) {
        return Ok(None);
    }
    Ok(abort::on_abort(cx, signal, vec![inspector.abort, signal], |cx, values| {
        let reason = abort::reason(cx, values[1]).unwrap_or_default();
        let _ = notify(cx, values[0], &[reason]);
    }))
}

fn detach(cx: &Cx, out: Value, id: Option<u64>) {
    if let (Some(subscriber), Some(id)) = (cx.state_of::<Subscriber>(out), id) {
        abort::forget(cx, subscriber.signal, id);
    }
}

pub(super) fn next(cx: &mut Cx, out: Value, object: Value, id: Option<u64>, value: Value) -> JsResult<()> {
    let Some(inspector) = cx.vm.host_object_data::<Inspector>(object) else { return Ok(()) };
    if !inspector.next.is_undefined() {
        match cx.vm.call(inspector.next, Value::Undefined, &[value]) {
            Err(Error::Exception(error)) => {
                detach(cx, out, id);
                return close(cx, out, End::Error(error));
            }
            result => result?,
        };
    }
    Ok(())
}

pub(super) fn finish(cx: &mut Cx, out: Value, object: Value, id: Option<u64>, end: End) -> JsResult<()> {
    let Some(inspector) = cx.vm.host_object_data::<Inspector>(object) else { return Ok(()) };
    if !active(cx, out) {
        return Ok(());
    }
    detach(cx, out, id);
    let result = match end {
        End::Complete if !inspector.complete.is_undefined() => {
            cx.vm.call(inspector.complete, Value::Undefined, &[])
        }
        End::Error(error) if !inspector.error.is_undefined() => {
            cx.vm.call(inspector.error, Value::Undefined, &[error])
        }
        _ => Ok(Value::Undefined),
    };
    match result {
        Ok(_) => close(cx, out, end),
        Err(Error::Exception(error)) => close(cx, out, End::Error(error)),
        Err(error) => Err(error),
    }
}
