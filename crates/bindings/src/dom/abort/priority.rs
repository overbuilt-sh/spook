//! Task signals share the abort state of AbortSignal. Their priority can
//! follow a different source and keeps changing even after an abort.
//! <https://wicg.github.io/scheduling-apis/#sec-task-signal>

use super::{Controller, Signal, events};
use crate::webidl::Member::{Field, Get, Handler, Method, Static};
use crate::webidl::{Cx, Interface, Platform, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const NAMES: &[&str] = &["user-blocking", "user-visible", "background"];

#[derive(Clone, Copy, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum Priority {
    Blocking,
    #[default]
    Visible,
    Background,
}

impl Priority {
    fn name(self) -> &'static str {
        NAMES[self as usize]
    }

    pub fn parse(cx: &mut Cx, value: Value) -> JsResult<Self> {
        match cx.text(value)?.as_str() {
            "user-blocking" => Ok(Self::Blocking),
            "user-visible" => Ok(Self::Visible),
            "background" => Ok(Self::Background),
            _ => cx.type_error("Unknown task priority"),
        }
    }
}

#[derive(Default)]
pub(super) struct TaskSignal {
    priority: Cell<Priority>,
    changing: Cell<bool>,
    /// Composite signals follow the original source in creation order.
    source: Option<Value>,
    dependents: RefCell<Vec<(Value, Weak<Platform>)>>,
}

impl TaskSignal {
    fn new(priority: Priority, source: Option<Value>) -> Box<Self> {
        Box::new(Self { priority: Cell::new(priority), source, ..Self::default() })
    }

    pub(super) fn trace(&self, tracer: &mut Tracer) {
        if let Some(source) = self.source {
            tracer.value(source);
        }
        // A listener can observe the event even if the page has dropped the
        // signal itself. Otherwise a long-lived controller need not retain it.
        for (value, dependent) in self.dependents.borrow().iter() {
            if dependent.upgrade().is_some_and(|p| !p.listeners.borrow().is_empty()) {
                tracer.value(*value);
            }
        }
    }
}

pub fn get(cx: &Cx, signal: Value) -> Option<Priority> {
    Some(cx.state_of::<Signal>(signal)?.task.as_ref()?.priority.get())
}

fn change(cx: &mut Cx, signal: Value, priority: Priority) -> JsResult {
    let state = cx.state_of::<Signal>(signal).expect("the controller's signal");
    let Some(task) = &state.task else { return cx.type_error("Expected a TaskSignal") };
    if task.changing.get() {
        return cx.throw("NotAllowedError", "Priority is already changing");
    }
    if task.priority.get() == priority {
        return Ok(Value::Undefined);
    }
    task.changing.set(true);
    let mut signals = vec![signal];
    task.dependents.borrow_mut().retain(|(value, platform)| {
        if platform.strong_count() == 0 {
            return false;
        }
        signals.push(*value);
        true
    });
    cx.hold(&signals);
    for signal in signals {
        let Some(state) = cx.state_of::<Signal>(signal) else { continue };
        let Some(task) = &state.task else { continue };
        let previous = task.priority.replace(priority);
        cx.world.scheduler.reprioritize(signal, priority);
        let fields = [("previousPriority", cx.vm.new_string(previous.name()))];
        let event = events::create(cx, "TaskPriorityChangeEvent", "prioritychange", [false; 3], &fields);
        events::dispatch(cx, signal, event);
    }
    task.changing.set(false);
    Ok(Value::Undefined)
}

pub const CONTROLLER: Interface = interface("TaskController")
    .everywhere()
    .extends("AbortController")
    .constructor(0, |cx| {
        let options = cx.dict(0)?;
        let priority = match cx.member(options, "priority")? {
            None => Priority::default(),
            Some(value) => Priority::parse(cx, value)?,
        };
        let task = Some(TaskSignal::new(priority, None));
        let signal = cx.create("TaskSignal", Signal { task, ..Signal::default() })?;
        cx.construct(Controller(signal))
    })
    .members(&[Method("setPriority", 1, |cx| {
        let signal = cx.state::<Controller>()?.0;
        let priority = Priority::parse(cx, cx.arg(0))?;
        change(cx, signal, priority)
    })]);

pub const SIGNAL: Interface = interface("TaskSignal").everywhere().extends("AbortSignal").members(&[
    Static("any", 1, |cx| {
        let sources = super::sources(cx)?;
        let options = cx.dict(1)?;
        let (priority, source) = match cx.member(options, "priority")? {
            None => (Priority::default(), None),
            Some(value) => match cx.state_of::<Signal>(value).and_then(|s| s.task.as_ref().map(|t| t.source))
            {
                Some(source) => {
                    let root = source.unwrap_or(value);
                    (get(cx, root).unwrap_or_default(), Some(root))
                }
                None => (Priority::parse(cx, value)?, None),
            },
        };
        let signal = super::any(cx, sources, Some(TaskSignal::new(priority, source)))?;
        if let Some(root) = source.and_then(|value| cx.state_of::<Signal>(value))
            && let Some(task) = &root.task
            && let Some(platform) = cx.world.platform(cx.vm, signal)
        {
            task.dependents.borrow_mut().push((signal, Rc::downgrade(&platform)));
        }
        Ok(signal)
    }),
    Get("priority", |cx| match get(cx, cx.this) {
        Some(priority) => cx.new_string(priority.name()),
        None => cx.type_error("Expected a TaskSignal"),
    }),
    Handler("onprioritychange"),
]);

pub const CHANGE: Interface = events::event(
    "TaskPriorityChangeEvent",
    &[Field("previousPriority", crate::webidl::Field::RequiredOneOf(NAMES))],
)
.constructor(2, events::construct)
.everywhere();
