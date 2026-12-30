//! <https://wicg.github.io/observable/>
//!
//! An Observable describes how to start a producer. While running, that producer
//! has one Subscriber and any number of independently cancellable observers.
//! Operators and promise consumers subscribe through the same path as scripts.

mod consume;
mod from;
mod inspect;
mod nested;
mod operators;

use super::{abort, events};
use crate::webidl::Member::{Async, Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::window::Window;
use consume::Kind;
use nested::Mode;
use operators::Operator;
use spook_js::{Error, JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

pub const OBSERVABLE: Interface = interface("Observable")
    .everywhere()
    .constructor(1, |cx| {
        let producer = cx.function(0)?;
        let observable = Observable::new(cx, Source::Script(producer));
        cx.construct(observable)
    })
    .members(&[
        Method("subscribe", 0, |cx| {
            let observer = script_observer(cx)?;
            let signal = options(cx, 1)?;
            subscribe(cx, cx.this, observer, signal)?;
            Ok(Value::Undefined)
        }),
        Static("from", 1, from::convert),
        Method("map", 1, |cx| {
            let mapper = cx.function(0)?;
            operators::derive(cx, Operator::Map(mapper))
        }),
        Method("filter", 1, |cx| {
            let predicate = cx.function(0)?;
            operators::derive(cx, Operator::Filter(predicate))
        }),
        Method("flatMap", 1, |cx| nested::derive(cx, Mode::Flat)),
        Method("switchMap", 1, |cx| nested::derive(cx, Mode::Switch)),
        Method("take", 1, |cx| {
            let count = operators::count(cx)?;
            operators::derive(cx, Operator::Take(count))
        }),
        Method("drop", 1, |cx| {
            let count = operators::count(cx)?;
            operators::derive(cx, Operator::Drop(count))
        }),
        Method("takeUntil", 1, |cx| operators::derive(cx, Operator::Until(cx.arg(0)))),
        Method("inspect", 0, inspect::derive),
        Method("catch", 1, |cx| nested::derive(cx, Mode::Catch)),
        Method("finally", 1, |cx| {
            let callback = cx.function(0)?;
            operators::derive(cx, Operator::Finally(callback))
        }),
        Async("toArray", 0, |cx| consume::start(cx, Kind::Array)),
        Async("forEach", 1, |cx| consume::start(cx, Kind::Each)),
        Async("first", 0, |cx| consume::start(cx, Kind::First)),
        Async("last", 0, |cx| consume::start(cx, Kind::Last)),
        Async("some", 1, |cx| consume::start(cx, Kind::Some)),
        Async("every", 1, |cx| consume::start(cx, Kind::Every)),
        Async("find", 1, |cx| consume::start(cx, Kind::Find)),
        Async("reduce", 1, |cx| consume::start(cx, Kind::Reduce)),
    ]);

pub const SUBSCRIBER: Interface = interface("Subscriber").everywhere().members(&[
    Get("active", |cx| Ok(cx.state::<Subscriber>()?.active.get().into())),
    Get("signal", |cx| Ok(cx.state::<Subscriber>()?.signal)),
    Method("next", 1, |cx| {
        next(cx, cx.this, cx.arg(0))?;
        Ok(Value::Undefined)
    }),
    Method("error", 1, |cx| {
        close(cx, cx.this, End::Error(cx.arg(0)))?;
        Ok(Value::Undefined)
    }),
    Method("complete", 0, |cx| {
        close(cx, cx.this, End::Complete)?;
        Ok(Value::Undefined)
    }),
    Method("addTeardown", 1, |cx| {
        let callback = cx.function(0)?;
        cx.state::<Subscriber>()?.add_teardown(cx, callback)?;
        Ok(Value::Undefined)
    }),
]);

struct Observable {
    source: Source,
    home: Weak<Window>,
    current: Cell<Value>,
    /// The longest path of synchronous operator calls to a producer.
    depth: u32,
}

enum Source {
    Script(Value),
    Event { target: Value, kind: String, capture: bool, passive: Option<bool> },
    From(Value, from::Input),
    Transform(Value, Operator),
}

impl State for Observable {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.current.get());
        match &self.source {
            Source::Script(callback) | Source::From(callback, _) => tracer.value(*callback),
            Source::Event { target, kind, .. } => {
                tracer.value(*target);
                tracer.add_bytes(kind.capacity());
            }
            Source::Transform(input, op) => {
                tracer.value(*input);
                tracer.value(op.value());
            }
        }
    }
}

impl Observable {
    fn new(cx: &Cx, source: Source) -> Self {
        Self { source, home: Rc::downgrade(&cx.window()), current: Cell::default(), depth: 0 }
    }

    fn create(cx: &mut Cx, source: Source) -> JsResult {
        cx.create("Observable", Self::new(cx, source))
    }
}

struct Subscriber {
    owner: Weak<Observable>,
    active: Cell<bool>,
    signal: Value,
    teardowns: RefCell<Vec<Value>>,
    observers: RefCell<BTreeMap<u64, Entry>>,
    count: Cell<u64>,
}

struct Entry {
    observer: Observer,
    /// A separate index for each consumer, even if it joined midstream.
    index: u64,
    abort: Option<(Value, u64)>,
}

#[derive(Clone, Copy)]
enum Observer {
    Script { next: Value, error: Value, complete: Value },
    Transform(Value, Operator),
    Notifier(Value),
    Consumer(Value),
}

impl Observer {
    /// Also used to root a snapshot before a callback can remove its entry.
    fn values(self) -> [Value; 3] {
        match self {
            Self::Script { next, error, complete } => [next, error, complete],
            Self::Transform(output, op) => [output, op.value(), Value::Undefined],
            Self::Notifier(output) | Self::Consumer(output) => [output, Value::Undefined, Value::Undefined],
        }
    }
}

impl State for Subscriber {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.signal);
        let teardowns = self.teardowns.borrow();
        tracer.add_bytes(teardowns.capacity() * size_of::<Value>());
        teardowns.iter().for_each(|value| tracer.value(*value));
        let observers = self.observers.borrow();
        tracer.add_bytes(observers.len() * size_of::<Entry>());
        for entry in observers.values() {
            entry.observer.values().into_iter().for_each(|value| tracer.value(value));
            if let Some((signal, _)) = entry.abort {
                tracer.value(signal);
            }
        }
    }
}

fn callback(cx: &mut Cx, dict: Option<ObjectId>, key: &str) -> JsResult {
    match cx.member(dict, key)? {
        Some(value) if cx.vm.is_function(value) => Ok(cx.vm.keep(value)),
        Some(_) => cx.type_error(&format!("The observer's {key} member is not a function")),
        None => Ok(Value::Undefined),
    }
}

fn script_observer(cx: &mut Cx) -> JsResult<Observer> {
    let value = cx.arg(0);
    if cx.vm.is_function(value) {
        return Ok(Observer::Script { next: value, error: Value::Undefined, complete: Value::Undefined });
    }
    let dict = cx.to_dict(value)?;
    // Dictionary conversion is observable, including its order and getters.
    let complete = callback(cx, dict, "complete")?;
    let error = callback(cx, dict, "error")?;
    let next = callback(cx, dict, "next")?;
    Ok(Observer::Script { next, error, complete })
}

fn options(cx: &mut Cx, index: usize) -> JsResult<Value> {
    let dict = cx.dict(index)?;
    match cx.member(dict, "signal")? {
        Some(signal) if abort::is_signal(cx, signal) => Ok(cx.vm.keep(signal)),
        Some(_) => cx.type_error("The signal is not an AbortSignal"),
        None => Ok(Value::Undefined),
    }
}

/// Exceptions from observers and teardown callbacks are reported independently.
/// A host interruption, on the other hand, must stop the producer.
fn notify(cx: &mut Cx, callback: Value, args: &[Value]) -> JsResult<()> {
    if !callback.is_undefined() && cx.call_back(callback, Value::Undefined, args).is_none() {
        cx.vm.check_budget()?;
    }
    Ok(())
}

impl Subscriber {
    fn add_teardown(&self, cx: &mut Cx, callback: Value) -> JsResult<()> {
        if self.active.get() {
            cx.vm.add_external_bytes(size_of::<Value>());
            self.teardowns.borrow_mut().push(callback);
            Ok(())
        } else {
            notify(cx, callback, &[])
        }
    }

    fn add(&self, cx: &mut Cx, object: Value, observer: Observer, signal: Value) {
        let id = self.count.get();
        self.count.set(id + 1);
        let abort = if signal.is_undefined() {
            None
        } else {
            // A script can chain arbitrarily many subscriptions by passing one
            // Subscriber's signal to another. Enter through the VM for its native
            // stack check, and resume on a fresh stack if that check trips.
            let cancel = cx.vm.new_function_from("", 2, move |vm, call| {
                let (object, signal) = (call.arg(vm, 0), call.arg(vm, 1));
                if let Some(world) = world_of(vm) {
                    let cx = &mut Cx::new(vm, &world);
                    let reason = abort::reason(cx, signal).unwrap_or_default();
                    unsubscribe(cx, object, id, Err(reason))?;
                }
                Ok(Value::Undefined)
            });
            let values = vec![cancel.into(), object, signal];
            let run = |cx: &mut Cx, values: &[Value]| {
                let result = cx.vm.call(values[0], Value::Undefined, &values[1..]);
                if let Err(Error::Exception(_)) = result {
                    cx.vm.queue_job(values[0], values[1..].to_vec());
                }
            };
            abort::on_abort(cx, signal, values, run).map(|key| (signal, key))
        };
        cx.vm.add_external_bytes(size_of::<Entry>());
        self.observers.borrow_mut().insert(id, Entry { observer, index: 0, abort });
    }
}

fn subscribe(cx: &mut Cx, input: Value, observer: Observer, signal: Value) -> JsResult<()> {
    let Some(source) = cx.state_of::<Observable>(input) else {
        return cx.type_error("Expected an Observable");
    };
    let Some(home) = source.home.upgrade().filter(|window| !window.is_closed.get() && !window.is_stopped())
    else {
        return Ok(());
    };
    let reason = abort::reason(cx, signal);
    let current = source.current.get();
    if let Some(subscriber) = cx.state_of::<Subscriber>(current) {
        if reason.is_none() {
            subscriber.add(cx, current, observer, signal);
        }
        return Ok(());
    }
    cx.hold(&[input, signal]);
    cx.hold(&observer.values());
    cx.in_realm(home.realm, |cx| {
        let inner = abort::new_signal(cx)?;
        let subscriber = Subscriber {
            owner: Rc::downgrade(&source),
            signal: inner,
            active: Cell::new(true),
            teardowns: RefCell::default(),
            observers: RefCell::default(),
            count: Cell::default(),
        };
        let object = cx.create("Subscriber", subscriber)?;
        cx.hold(&[object]);
        source.current.set(object);
        if let Some(reason) = reason {
            // The producer still receives an already-inactive Subscriber.
            close(cx, object, End::Abort(reason))?;
        } else if let Some(subscriber) = cx.state_of::<Subscriber>(object) {
            subscriber.add(cx, object, observer, signal);
        }
        let result = match &source.source {
            Source::Script(callback) => cx.vm.call(*callback, Value::Undefined, &[object]).map(|_| ()),
            _ if reason.is_some() => Ok(()),
            Source::Event { target, kind, capture, passive } => {
                listen(cx, object, inner, *target, kind, *capture, *passive)
            }
            Source::From(value, kind) => from::start(cx, object, inner, *value, *kind),
            Source::Transform(input, op) => operators::start(cx, object, inner, *input, *op),
        };
        match result {
            Err(Error::Exception(error)) => close(cx, object, End::Error(error)),
            other => other,
        }
    })
}

fn unsubscribe(cx: &mut Cx, object: Value, id: u64, result: Result<Value, Value>) -> JsResult<()> {
    let Some(subscriber) = cx.state_of::<Subscriber>(object) else { return Ok(()) };
    let Some(entry) = subscriber.observers.borrow_mut().remove(&id) else { return Ok(()) };
    if let Some((signal, key)) = entry.abort {
        abort::forget(cx, signal, key);
    }
    let reason = result.err().unwrap_or_default();
    if let Observer::Consumer(consumer) = entry.observer {
        // Queue reactions before the producer's abort handlers and teardowns.
        // Resolving can itself run a then getter, so detach the entry first.
        cx.hold(&[consumer, result.unwrap_or(reason)]);
        consume::settle(cx, consumer, result);
    }
    if subscriber.observers.borrow().is_empty() {
        close(cx, object, End::Abort(reason))?;
    }
    Ok(())
}

fn active(cx: &Cx, object: Value) -> bool {
    cx.state_of::<Subscriber>(object).is_some_and(|s| s.active.get())
}

/// Some observers have no script callback, so even a single notification can
/// do considerable work without reaching the interpreter's interrupt check.
fn give_way(cx: &mut Cx, count: usize) -> JsResult<()> {
    if count.is_multiple_of(256) {
        cx.vm.check_budget()?;
        cx.vm.give_way()?;
    }
    Ok(())
}

/// Only observers present at the start participate. Never hold the map across
/// a callback: it can remove itself, subscribe again, or synchronously finish.
fn next(cx: &mut Cx, object: Value, value: Value) -> JsResult<()> {
    let Some(subscriber) = cx.state_of::<Subscriber>(object) else { return Ok(()) };
    if !subscriber.active.get() {
        return Ok(());
    }
    let mark = cx.vm.value_count();
    cx.hold(&[object, value]);
    let end = subscriber.count.get();
    let mut cursor = 0;
    for count in 1.. {
        let (id, observer, index) = {
            let mut observers = subscriber.observers.borrow_mut();
            let Some((&id, entry)) = observers.range_mut(cursor..end).next() else { break };
            let index = entry.index;
            entry.index = index.saturating_add(1);
            (id, entry.observer, index)
        };
        cursor = id + 1;
        let before = cx.vm.value_count();
        cx.hold(&observer.values());
        match observer {
            Observer::Script { next, .. } => notify(cx, next, &[value])?,
            Observer::Transform(out, op) => operators::next(cx, out, op, value, index)?,
            Observer::Notifier(out) => close(cx, out, End::Complete)?,
            Observer::Consumer(consumer) => consume::next(cx, consumer, object, id, value, index)?,
        }
        cx.vm.forget_values(before);
        give_way(cx, count)?;
    }
    cx.vm.forget_values(mark);
    Ok(())
}

#[derive(Clone, Copy)]
enum End {
    Complete,
    Error(Value),
    Abort(Value),
}

/// Close before running *any* script. A subscription made by an abort listener,
/// a teardown or a terminal observer must start a fresh producer.
fn close(cx: &mut Cx, object: Value, end: End) -> JsResult<()> {
    let Some(subscriber) = cx.state_of::<Subscriber>(object) else { return Ok(()) };
    if !subscriber.active.replace(false) {
        if let End::Error(error) = end {
            cx.report(error);
        }
        return Ok(());
    }
    if let Some(owner) = subscriber.owner.upgrade() {
        owner.current.set(Value::Undefined);
    }
    let mark = cx.vm.value_count();
    cx.hold(&[object]);
    let entries = subscriber.observers.take();
    for entry in entries.values() {
        cx.hold(&entry.observer.values());
        if let Some((signal, key)) = entry.abort {
            abort::forget(cx, signal, key);
        }
    }
    let reason = match end {
        End::Error(reason) | End::Abort(reason) if !reason.is_undefined() => reason,
        _ => cx.new_exception("AbortError", "The subscription ended"),
    };
    abort::abort(cx, subscriber.signal, reason);
    let teardowns = subscriber.teardowns.take();
    cx.hold(&teardowns);
    let before = cx.vm.value_count();
    for (index, callback) in teardowns.into_iter().rev().enumerate() {
        notify(cx, callback, &[])?;
        cx.vm.forget_values(before);
        give_way(cx, index + 1)?;
    }
    for (index, entry) in entries.into_values().enumerate() {
        match (entry.observer, end) {
            (_, End::Abort(_)) => break,
            (Observer::Script { complete, .. }, End::Complete) => notify(cx, complete, &[])?,
            (Observer::Script { error, .. }, End::Error(value)) => {
                if error.is_undefined() {
                    cx.report(value);
                } else {
                    notify(cx, error, &[value])?;
                }
            }
            (Observer::Transform(out, Operator::Inspect(inspector, id)), _) => {
                inspect::finish(cx, out, inspector, id, end)?;
            }
            (Observer::Transform(out, _), _) => close(cx, out, end)?,
            (Observer::Notifier(out), End::Error(_)) => close(cx, out, End::Complete)?,
            (Observer::Notifier(_), End::Complete) => {}
            (Observer::Consumer(consumer), End::Complete) => consume::complete(cx, consumer),
            (Observer::Consumer(consumer), End::Error(value)) => consume::settle(cx, consumer, Err(value)),
        }
        cx.vm.forget_values(before);
        give_way(cx, index + 1)?;
    }
    cx.vm.forget_values(mark);
    Ok(())
}

pub(super) fn when(cx: &mut Cx) -> JsResult {
    let kind = cx.string(0)?;
    let options = cx.dict(1)?;
    let capture = cx.member_bool(options, "capture")?;
    let passive = cx.member(options, "passive")?.map(|v| cx.vm.to_boolean(v));
    Observable::create(cx, Source::Event { target: cx.this, kind, capture, passive })
}

fn listen(
    cx: &mut Cx,
    subscriber: Value,
    signal: Value,
    target: Value,
    kind: &str,
    capture: bool,
    passive: Option<bool>,
) -> JsResult<()> {
    // A WindowProxy may have navigated since when() was called.
    if !cx.world.may_use(cx.vm, target) {
        return cx.throw("SecurityError", "The window has another origin");
    }
    let callback = cx.vm.new_function_with("", 1, subscriber, |vm, call| {
        let subscriber = vm.function_data(call.callee.into()).unwrap_or_default();
        let event = call.arg(vm, 0);
        if let Some(world) = world_of(vm) {
            next(&mut Cx::new(vm, &world), subscriber, event)?;
        }
        Ok(Value::Undefined)
    });
    let mut cx = Cx::new(cx.vm, &cx.world);
    cx.this = target;
    events::listen(&mut cx, kind.to_owned(), callback.into(), capture, false, passive, signal.as_object())?;
    Ok(())
}
