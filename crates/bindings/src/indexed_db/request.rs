//! <https://w3c.github.io/IndexedDB/#request-api>

use crate::dom::events::{self, Event};
use crate::webidl::Member::{Get, Handler};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;

/// The state of an `IDBRequest`.
#[derive(Default)]
pub struct Request {
    /// Null if this opens or deletes a database.
    pub source: Value,
    pub transaction: Cell<Value>,
    pub result: Cell<Value>,
    pub error: Cell<Value>,
    pub is_done: Cell<bool>,
}

impl State for Request {
    fn trace(&self, tracer: &mut Tracer) {
        let own = [self.transaction.get(), self.result.get(), self.error.get()];
        own.into_iter().chain([self.source]).for_each(|value| tracer.value(value));
    }

    fn event_parent(&self) -> Option<Value> {
        // Requests to open one have a transaction for some time only.
        self.source.is_object().then(|| self.transaction.get())
    }
}

impl Request {
    pub fn new(source: Value, transaction: Value) -> Self {
        let (error, transaction) = (Cell::new(Value::Null), Cell::new(transaction));
        Self { source, transaction, error, ..Self::default() }
    }

    pub fn finish(&self, result: Result<Value, Value>) {
        self.is_done.set(true);
        self.result.set(result.unwrap_or_default());
        self.error.set(result.err().unwrap_or(Value::Null));
    }
}

/// Whether a listener canceled an event, or did not work.
#[derive(Clone, Copy, Debug, Default)]
pub struct Outcome {
    pub is_canceled: bool,
    pub has_thrown: bool,
}

pub fn dispatch(cx: &mut Cx, target: Value, event: Value) -> Outcome {
    let is_canceled = !events::dispatch(cx, target, event);
    let has_thrown = cx.state_of::<Event>(event).is_some_and(|event| event.has_thrown.get());
    Outcome { is_canceled, has_thrown }
}

/// Tells a request how it went.
pub fn tell(cx: &mut Cx, request: Value, result: Result<Value, Value>) -> Outcome {
    let Some(state) = cx.state_of::<Request>(request) else { return Outcome::default() };
    state.finish(result);
    let (kind, goes_up) = if result.is_ok() { ("success", false) } else { ("error", true) };
    let event = events::create(cx, "Event", kind, [goes_up, goes_up, false], &[]);
    dispatch(cx, request, event)
}

fn once_done(cx: &mut Cx, value: fn(&Request) -> Value) -> JsResult {
    let request = cx.state::<Request>()?;
    if !request.is_done.get() {
        return cx.throw("InvalidStateError", "The request is not finished");
    }
    Ok(value(&request))
}

pub const REQUEST: Interface = interface("IDBRequest").everywhere().extends("EventTarget").members(&[
    Get("result", |cx| once_done(cx, |request| request.result.get())),
    Get("error", |cx| once_done(cx, |request| request.error.get())),
    Get("source", |cx| Ok(cx.state::<Request>()?.source)),
    Get("transaction", |cx| Ok(cx.state::<Request>()?.transaction.get())),
    Get("readyState", |cx| {
        let is_done = cx.state::<Request>()?.is_done.get();
        cx.new_string(if is_done { "done" } else { "pending" })
    }),
    Handler("onsuccess"),
    Handler("onerror"),
]);

pub const OPEN_REQUEST: Interface = interface("IDBOpenDBRequest")
    .everywhere()
    .extends("IDBRequest")
    .members(&[Handler("onblocked"), Handler("onupgradeneeded")]);
