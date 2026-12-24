//! <https://dom.spec.whatwg.org/#aborting-ongoing-activities>

use super::events;
use crate::html::scheduler::Priority;
use crate::webidl::Member::{Get, Handler, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Default)]
struct Signal {
    /// The reason, once aborted.
    reason: Cell<Option<Value>>,
    /// What to do then, with the values it needs.
    algorithms: RefCell<Vec<(u64, Vec<Value>, crate::world::Action)>>,
    /// How many of these there were.
    count: Cell<u64>,
    dependents: RefCell<Vec<Value>>,
    /// Signals that abort this one.
    sources: RefCell<Vec<Value>>,
    /// What only a `TaskSignal` has.
    priority: Option<Rc<Priority>>,
}

impl State for Signal {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.reason.get().unwrap_or_default());
        self.algorithms.borrow().iter().flat_map(|(_, values, _)| values).for_each(|v| tracer.value(*v));
        self.dependents.borrow().iter().for_each(|v| tracer.value(*v));
        self.sources.borrow().iter().for_each(|v| tracer.value(*v));
        if let Some(priority) = &self.priority {
            priority.trace(tracer);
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
        let sources = list(cx)?;
        any(cx, &sources, None)
    }),
    Get("aborted", |cx| Ok(cx.state::<Signal>()?.reason.get().is_some().into())),
    Get("reason", |cx| Ok(cx.state::<Signal>()?.reason.get().unwrap_or_default())),
    Method("throwIfAborted", 0, |cx| match cx.state::<Signal>()?.reason.get() {
        Some(reason) => Err(spook_js::Error::Exception(reason)),
        None => Ok(Value::Undefined),
    }),
    Handler("onabort"),
]);

/// The signals in the first argument.
pub fn list(cx: &mut Cx) -> JsResult<Vec<Value>> {
    let sources = cx.vm.values_of(cx.arg(0))?;
    if sources.iter().any(|s| cx.state_of::<Signal>(*s).is_none()) {
        return cx.type_error("The argument is not a list of signals");
    }
    Ok(sources)
}

/// A signal that aborts with the first of others.
pub fn any(cx: &mut Cx, sources: &[Value], priority: Option<Rc<Priority>>) -> JsResult {
    let aborted = sources.iter().find_map(|s| cx.state_of::<Signal>(*s)?.reason.get());
    let interface = if priority.is_some() { "TaskSignal" } else { "AbortSignal" };
    let state = Signal { reason: Cell::new(aborted), priority, ..Signal::default() };
    if aborted.is_none() {
        state.sources.borrow_mut().extend(sources);
    }
    let signal = cx.create(interface, state)?;
    for source in sources.iter().filter(|_| aborted.is_none()) {
        if let Some(source) = cx.state_of::<Signal>(*source) {
            source.dependents.borrow_mut().push(signal);
        }
    }
    Ok(signal)
}

pub fn new_task_signal(cx: &mut Cx, priority: Rc<Priority>) -> JsResult {
    cx.create("TaskSignal", Signal { priority: Some(priority), ..Signal::default() })
}

/// What a signal that is a `TaskSignal` has.
pub fn priority(cx: &Cx, signal: Value) -> Option<Rc<Priority>> {
    cx.state_of::<Signal>(signal)?.priority.clone()
}

pub fn controller(signal: Value) -> impl State {
    Controller(signal)
}

/// The signal of this controller.
pub fn controlled(cx: &mut Cx) -> JsResult {
    Ok(cx.state::<Controller>()?.0)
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
    let id = signal.count.get();
    signal.count.set(id + 1);
    signal.algorithms.borrow_mut().push((id, values, Box::new(run)));
    Some(id)
}

/// Says that something need not run any more.
pub fn forget(cx: &Cx, signal: Value, id: u64) {
    if let Some(signal) = cx.state_of::<Signal>(signal) {
        signal.algorithms.borrow_mut().retain(|(known, ..)| *known != id);
    }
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
        all.extend(state.dependents.take());
    }
    cx.hold(&all);
    cx.hold(&[reason]);
    for signal in all {
        let Some(state) = cx.state_of::<Signal>(signal) else { continue };
        for (_, values, run) in state.algorithms.take() {
            cx.hold(&values);
            run(cx, &values);
        }
        events::fire(cx, signal, "abort", false, false);
    }
}
