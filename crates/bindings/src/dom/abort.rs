//! <https://dom.spec.whatwg.org/#aborting-ongoing-activities>

use super::events;
use crate::webidl::Member::{Get, Handler, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

pub mod priority;

#[derive(Default)]
struct Signal {
    /// The reason, once aborted.
    reason: Cell<Option<Value>>,
    /// What to do then, with the values it needs.
    algorithms: RefCell<BTreeMap<u64, (Vec<Value>, crate::world::Action)>>,
    /// Registration order, including dependencies that have since ended.
    count: Cell<u64>,
    dependents: RefCell<BTreeMap<u64, Value>>,
    /// Signals that abort this one.
    sources: RefCell<Vec<Value>>,
    task: Option<Box<priority::TaskSignal>>,
}

impl Signal {
    fn next_id(&self) -> u64 {
        let id = self.count.get();
        self.count.set(id + 1);
        id
    }

    fn add_dependent(&self, signal: Value) -> u64 {
        let id = self.next_id();
        self.dependents.borrow_mut().insert(id, signal);
        id
    }
}

impl State for Signal {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.reason.get().unwrap_or_default());
        self.algorithms.borrow().values().flat_map(|(values, _)| values).for_each(|v| tracer.value(*v));
        self.dependents.borrow().values().for_each(|v| tracer.value(*v));
        self.sources.borrow().iter().for_each(|v| tracer.value(*v));
        if let Some(task) = &self.task {
            task.trace(tracer);
        }
    }
}

struct Controller(Value);

impl State for Controller {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

pub const ABORT_CONTROLLER: Interface = interface("AbortController")
    .everywhere()
    .constructor(0, |cx| {
        let signal = cx.create("AbortSignal", Signal::default())?;
        cx.construct(Controller(signal))
    })
    .members(&[
        Get("signal", |cx| Ok(cx.state::<Controller>()?.0)),
        Method("abort", 0, |cx| {
            let signal = cx.state::<Controller>()?.0;
            let reason = reason_argument(cx);
            abort(cx, signal, reason);
            Ok(Value::Undefined)
        }),
    ]);

pub const ABORT_SIGNAL: Interface = interface("AbortSignal").everywhere().extends("EventTarget").members(&[
    Static("abort", 0, |cx| {
        let reason = reason_argument(cx);
        cx.create("AbortSignal", Signal { reason: Cell::new(Some(reason)), ..Signal::default() })
    }),
    Static("timeout", 1, |cx| {
        let delay = cx.double(0)?;
        if !(0.0..=9_007_199_254_740_991.0).contains(&delay) {
            return cx.type_error("The delay is out of range");
        }
        let signal = cx.create("AbortSignal", Signal::default())?;
        let expire = cx.vm.new_function_from("", 0, |vm, call| {
            let signal = call.arg(vm, 0);
            if let Some(world) = crate::webidl::world_of(vm) {
                let cx = &mut Cx::new(vm, &world);
                let reason = cx.new_exception("TimeoutError", "The time is up");
                abort(cx, signal, reason);
            }
            Ok(Value::Undefined)
        });
        crate::html::timers::start(cx, expire.into(), vec![signal], delay, false);
        Ok(signal)
    }),
    Static("any", 1, |cx| {
        let sources = sources(cx)?;
        any(cx, sources, None)
    }),
    Get("aborted", |cx| Ok(cx.state::<Signal>()?.reason.get().is_some().into())),
    Get("reason", |cx| Ok(cx.state::<Signal>()?.reason.get().unwrap_or_default())),
    Method("throwIfAborted", 0, |cx| match cx.state::<Signal>()?.reason.get() {
        Some(reason) => Err(spook_js::Error::Exception(reason)),
        None => Ok(Value::Undefined),
    }),
    Handler("onabort"),
]);

fn sources(cx: &mut Cx) -> JsResult<Vec<Value>> {
    let sources = cx.vm.values_of(cx.arg(0))?;
    if sources.iter().any(|s| !is_signal(cx, *s)) {
        return cx.type_error("The argument is not a list of signals");
    }
    Ok(sources)
}

fn any(cx: &mut Cx, sources: Vec<Value>, task: Option<Box<priority::TaskSignal>>) -> JsResult {
    let aborted = sources.iter().find_map(|s| reason(cx, *s));
    let interface = if task.is_some() { "TaskSignal" } else { "AbortSignal" };
    let state = Signal { reason: Cell::new(aborted), task, ..Signal::default() };
    if aborted.is_none() {
        state.sources.borrow_mut().extend(&sources);
    }
    let signal = cx.create(interface, state)?;
    for source in sources.iter().filter(|_| aborted.is_none()) {
        if let Some(source) = cx.state_of::<Signal>(*source) {
            source.add_dependent(signal);
        }
    }
    Ok(signal)
}

/// A private dependent can stop following its source once its operation ends.
pub(super) struct Dependency(Weak<Signal>, u64);

impl Drop for Dependency {
    fn drop(&mut self) {
        if let Some(source) = self.0.upgrade() {
            source.dependents.borrow_mut().remove(&self.1);
        }
    }
}

/// Follow a single, already validated, live signal in the same order as `any`.
pub(super) fn follow(cx: &mut Cx, signal: Value) -> JsResult<(Value, Dependency)> {
    let Some(source) = cx.state_of::<Signal>(signal) else { return cx.type_error("Expected an AbortSignal") };
    let state = Signal { sources: RefCell::new(vec![signal]), ..Signal::default() };
    let dependent = cx.create("AbortSignal", state)?;
    let link = Dependency(Rc::downgrade(&source), source.add_dependent(dependent));
    Ok((dependent, link))
}

fn reason_argument(cx: &mut Cx) -> Value {
    if cx.has(0) { cx.arg(0) } else { cx.new_exception("AbortError", "The operation was aborted") }
}

pub fn is_signal(cx: &Cx, value: Value) -> bool {
    cx.state_of::<Signal>(value).is_some()
}

pub fn is_aborted(cx: &Cx, signal: Value) -> bool {
    reason(cx, signal).is_some()
}

pub fn reason(cx: &Cx, signal: Value) -> Option<Value> {
    cx.state_of::<Signal>(signal)?.reason.get()
}

/// Runs something once the signal aborts, with values that stay alive until then.
/// Returns a number for [`forget`].
pub fn on_abort(
    cx: &Cx,
    signal: Value,
    values: Vec<Value>,
    run: impl FnOnce(&mut Cx, &[Value]) + 'static,
) -> Option<u64> {
    let signal = cx.state_of::<Signal>(signal)?;
    let id = signal.next_id();
    signal.algorithms.borrow_mut().insert(id, (values, Box::new(run)));
    Some(id)
}

/// Says that something need not run any more.
pub fn forget(cx: &Cx, signal: Value, id: u64) {
    if let Some(signal) = cx.state_of::<Signal>(signal) {
        signal.algorithms.borrow_mut().remove(&id);
    }
}

/// A queued operation can be discarded without a JavaScript context, e.g.
/// when a frame closes but another window still owns the controller.
pub struct Registration(Weak<Signal>, u64);

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(signal) = self.0.upgrade() {
            signal.algorithms.borrow_mut().remove(&self.1);
        }
    }
}

pub fn while_queued(cx: &Cx, signal: Value, run: impl FnOnce(&mut Cx) + 'static) -> Option<Registration> {
    let state = cx.state_of::<Signal>(signal)?;
    let id = on_abort(cx, signal, Vec::new(), move |cx, _| run(cx))?;
    Some(Registration(Rc::downgrade(&state), id))
}

/// A signal that only the browser aborts.
pub fn new_signal(cx: &mut Cx) -> JsResult {
    cx.create("AbortSignal", Signal::default())
}

/// <https://dom.spec.whatwg.org/#abortsignal-signal-abort>
pub fn abort(cx: &mut Cx, signal: Value, reason: Value) {
    let mut all = vec![signal];
    let mut next = 0;
    // First every signal knows, then each tells others.
    while let Some(signal) = all.get(next).copied() {
        next += 1;
        let Some(state) = cx.state_of::<Signal>(signal) else { continue };
        if state.reason.get().is_some() {
            all.remove(next - 1);
            next -= 1;
            continue;
        }
        state.reason.set(Some(reason));
        all.extend(state.dependents.take().into_values());
    }
    cx.hold(&all);
    cx.hold(&[reason]);
    for signal in all {
        let Some(state) = cx.state_of::<Signal>(signal) else { continue };
        // Once detached, none of the algorithms are traced by the signal. Even
        // the first callback can run script and collect the last one's values.
        let algorithms = state.algorithms.take();
        for (values, _) in algorithms.values() {
            cx.hold(values);
        }
        for (values, run) in algorithms.into_values() {
            run(cx, &values);
        }
        events::fire(cx, signal, "abort", false, false);
    }
}
