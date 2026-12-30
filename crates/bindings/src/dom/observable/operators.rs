//! Operators subscribe upstream with their output Subscriber's signal. Closing
//! a branch thus promptly releases its input, without disturbing other branches.

use super::{End, Observable, Observer, Source, Subscriber, active, close, inspect, nested, subscribe};
use crate::webidl::Cx;
use spook_js::{Error, JsResult, Value};

#[derive(Clone, Copy)]
pub(super) enum Operator {
    Map(Value),
    Filter(Value),
    Take(u64),
    Drop(u64),
    Until(Value),
    Finally(Value),
    Inspect(Value, Option<u64>),
    Nested(nested::Mode, Value),
}

impl Operator {
    pub(super) fn value(self) -> Value {
        match self {
            Self::Map(v) | Self::Filter(v) | Self::Until(v) | Self::Finally(v) => v,
            Self::Inspect(v, _) | Self::Nested(_, v) => v,
            Self::Take(_) | Self::Drop(_) => Value::Undefined,
        }
    }
}

/// Web IDL unsigned long long, with truncation and reduction modulo 2^64.
pub(super) fn count(cx: &mut Cx) -> JsResult<u64> {
    let number = cx.vm.to_number(cx.arg(0))?.trunc();
    let magnitude = (number.abs() % 18_446_744_073_709_551_616.0) as u64;
    Ok(if number < 0.0 { magnitude.wrapping_neg() } else { magnitude })
}

pub(super) fn derive(cx: &mut Cx, op: Operator) -> JsResult {
    let mut depth = cx.state::<Observable>()?.depth;
    if let Operator::Until(notifier) = op {
        let Some(other) = cx.state_of::<Observable>(notifier) else {
            return cx.type_error("The notifier is not an Observable");
        };
        depth = depth.max(other.depth);
    }
    // As with stream tees, both subscription and delivery can synchronously
    // traverse the entire chain without entering the VM.
    if depth >= 64 {
        return cx.vm.throw_range("Too many nested Observable operators");
    }
    let mut observable = Observable::new(cx, Source::Transform(cx.this, op));
    observable.depth = depth + 1;
    cx.create("Observable", observable)
}

pub(super) fn start(cx: &mut Cx, out: Value, signal: Value, input: Value, mut op: Operator) -> JsResult<()> {
    match op {
        Operator::Take(0) => return close(cx, out, End::Complete),
        Operator::Until(notifier) => {
            subscribe(cx, notifier, Observer::Notifier(out), signal)?;
            if !active(cx, out) {
                return Ok(());
            }
        }
        Operator::Finally(callback) => {
            if let Some(subscriber) = cx.state_of::<Subscriber>(out) {
                subscriber.add_teardown(cx, callback)?;
            }
        }
        Operator::Inspect(inspector, _) => {
            let id = inspect::start(cx, inspector, signal)?;
            if !active(cx, out) {
                return Ok(());
            }
            op = Operator::Inspect(inspector, id);
        }
        Operator::Nested(mode, mapper) => return nested::start(cx, out, signal, input, mode, mapper),
        _ => {}
    }
    subscribe(cx, input, Observer::Transform(out, op), signal)
}

pub(super) fn next(cx: &mut Cx, out: Value, op: Operator, value: Value, index: u64) -> JsResult<()> {
    if !active(cx, out) {
        return Ok(());
    }
    match op {
        Operator::Map(callback) | Operator::Filter(callback) => {
            let result = cx.vm.call(callback, Value::Undefined, &[value, (index as f64).into()]);
            let mapped = match result {
                Ok(result) => result,
                Err(Error::Exception(reason)) => return close(cx, out, End::Error(reason)),
                Err(error) => return Err(error),
            };
            if matches!(op, Operator::Map(_)) {
                return super::next(cx, out, mapped);
            }
            if !cx.vm.to_boolean(mapped) {
                return Ok(());
            }
        }
        Operator::Take(count) => {
            // Reserve the last slot before notifying a reentrant observer.
            if index < count {
                super::next(cx, out, value)?;
                if index + 1 == count {
                    close(cx, out, End::Complete)?;
                }
            }
            return Ok(());
        }
        Operator::Drop(count) if index < count => return Ok(()),
        Operator::Inspect(inspector, id) => inspect::next(cx, out, inspector, id, value)?,
        _ => {}
    }
    super::next(cx, out, value)
}
