//! `PerformanceObserver`

use super::entries::{Entry, Kind, SUPPORTED};
use super::events::{LEAST, SLOW};
use super::{filter, select};
use crate::webidl::Member::{Method, StaticGet};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};

struct Observer {
    callback: Value,
    /// Whether it asks for one type at a time, once it asked for anything.
    is_single: Cell<Option<bool>>,
    types: RefCell<Vec<String>>,
    news: RefCell<Vec<Value>>,
    /// How long an event has to take to matter to it.
    threshold: Cell<f64>,
    /// Whether it still has to hear how many entries there is no trace of.
    is_new: Cell<bool>,
}

impl State for Observer {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.callback);
        self.news.borrow().iter().for_each(|entry| tracer.value(*entry));
    }
}

struct List(Vec<Value>);

impl State for List {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|entry| tracer.value(*entry));
    }
}

impl Observer {
    fn wants(&self, kind: Kind) -> bool {
        self.types.borrow().iter().any(|own| own == kind.name())
    }
}

fn has_observer(cx: &Cx, test: impl Fn(&Observer) -> bool) -> bool {
    let window = cx.window();
    let observers = window.timeline.observers.borrow();
    observers.iter().any(|observer| cx.state_of::<Observer>(*observer).is_some_and(|state| test(&state)))
}

/// Whether an observer asks for any of these.
pub fn wants(cx: &Cx, kinds: &[Kind]) -> bool {
    has_observer(cx, |state| kinds.iter().any(|kind| state.wants(*kind)))
}

/// Whether an observer asks for events that take this long.
pub fn wants_event(cx: &Cx, duration: f64) -> bool {
    has_observer(cx, |state| duration >= state.threshold.get() && state.wants(Kind::Event))
}

/// Has frames look for the largest content only as long as somebody asks.
fn look_for_largest(cx: &Cx) {
    let window = cx.window();
    let is_new = window.timeline.largest.observe(wants(cx, &[Kind::Largest]));
    if is_new && window.view.painted()[1].is_some() {
        // There may be no other frame.
        window.view.wake_for_frame();
    }
}

/// Keeps an entry for an observer, if that wants it.
pub fn offer(cx: &Cx, observer: Value, object: Value) -> bool {
    let (Some(state), Some(entry)) = (cx.state_of::<Observer>(observer), cx.state_of::<Entry>(object)) else {
        return false;
    };
    let is_wanted = state.types.borrow().iter().any(|kind| kind == entry.kind.name())
        && (entry.kind != Kind::Event || entry.takes(state.threshold.get()));
    if is_wanted {
        state.news.borrow_mut().push(object);
    }
    is_wanted
}

/// <https://w3c.github.io/performance-timeline/#queue-the-performanceobserver-task>
pub fn queue(cx: &mut Cx) {
    if cx.window().timeline.is_queued.replace(true) {
        return;
    }
    cx.queue(Vec::new(), |cx, _| {
        let window = cx.window();
        window.timeline.is_queued.set(false);
        let observers = window.timeline.observers.borrow().clone();
        cx.hold(&observers);
        for observer in observers {
            let Some(state) = cx.state_of::<Observer>(observer) else { continue };
            let news = state.news.take();
            if news.is_empty() {
                continue;
            }
            cx.hold(&news);
            let Ok(list) = cx.create("PerformanceObserverEntryList", List(news)) else { return };
            let options = cx.vm.new_object();
            if state.is_new.replace(false) {
                let is_for_loads = state.types.borrow().iter().any(|kind| kind == "resource");
                let dropped = if is_for_loads { window.timeline.dropped.get() } else { 0 };
                cx.put(options, "droppedEntriesCount", dropped.into());
            }
            cx.call_back(state.callback, observer, &[list, observer, options.into()]);
        }
    });
}

pub const OBSERVER: Interface = interface("PerformanceObserver")
    .everywhere()
    .constructor(1, |cx| {
        let callback = cx.function(0)?;
        cx.construct(Observer {
            callback,
            is_single: Cell::new(None),
            types: RefCell::default(),
            news: RefCell::default(),
            threshold: Cell::new(SLOW),
            is_new: Cell::new(true),
        })
    })
    .members(&[
        StaticGet("supportedEntryTypes", |cx| {
            super::once(cx, "entry types", |cx| {
                let is_worker = cx.world.is_worker();
                let names = SUPPORTED
                    .iter()
                    .filter(|name| !is_worker || matches!(**name, "mark" | "measure" | "resource"));
                let names = names.map(|name| cx.new_string(name)).collect::<JsResult<Vec<_>>>()?;
                let list = cx.vm.new_array(names);
                cx.freeze(list)?;
                Ok(list.into())
            })
        }),
        Method("observe", 0, |cx| {
            let options = cx.dict(0)?;
            let is_buffered = cx.member(options, "buffered")?;
            let many = cx.member(options, "entryTypes")?;
            let one = cx.member_string(options, "type")?;
            let is_single = match (&many, &one) {
                (None, None) => return cx.type_error("There is neither a type nor entryTypes"),
                (Some(_), None) => false,
                (None, Some(_)) => true,
                (Some(_), Some(_)) => return cx.type_error("entryTypes goes with nothing else"),
            };
            if !is_single && is_buffered.is_some() {
                return cx.type_error("entryTypes goes with nothing else");
            }
            let threshold = match cx.member(options, "durationThreshold")? {
                Some(threshold) => Some(cx.finite(threshold)?),
                None => None,
            };
            if !is_single && threshold.is_some() {
                return cx.type_error("entryTypes goes with nothing else");
            }
            let state = cx.state::<Observer>()?;
            if state.is_single.get().is_some_and(|known| known != is_single) {
                let text = "An observer uses either type or entryTypes";
                return cx.throw("InvalidModificationError", text);
            }
            state.is_single.set(Some(is_single));
            state.is_new.set(true);
            let mut kinds: Vec<String> = Vec::new();
            if let Some(many) = many {
                if many.as_object().is_none() {
                    return cx.type_error("entryTypes is not a list");
                }
                for kind in cx.vm.values_of(many)? {
                    kinds.push(cx.text(kind)?);
                }
            }
            kinds.extend(one);
            kinds.retain(|kind| SUPPORTED.contains(&kind.as_str()));
            if kinds.is_empty() {
                return Ok(Value::Undefined);
            }
            super::collect(cx);
            if kinds.iter().any(|kind| kind == Kind::Event.name()) {
                state.threshold.set(threshold.unwrap_or(SLOW).max(LEAST));
            }
            if !is_single {
                *state.types.borrow_mut() = kinds;
            } else if !state.types.borrow().contains(&kinds[0]) {
                state.types.borrow_mut().push(kinds[0].clone());
            }
            let (window, observer) = (cx.window(), cx.this);
            if !window.timeline.observers.borrow().contains(&observer) {
                window.timeline.observers.borrow_mut().push(observer);
            }
            look_for_largest(cx);
            if is_single && is_buffered.is_some_and(|value| cx.vm.to_boolean(value)) {
                let kind = state.types.borrow().last().cloned();
                let known = match kind.as_deref() {
                    Some("event") => cx.window().timeline.events.borrow().clone(),
                    Some("largest-contentful-paint") => cx.window().timeline.largest_entries.borrow().clone(),
                    _ => super::all(cx)?,
                };
                for object in known {
                    let Some(entry) = cx.state_of::<Entry>(object) else { continue };
                    // The one of the document comes once that is loaded.
                    if Some(entry.kind.name()) == kind.as_deref()
                        && entry.is_over(cx)
                        && (entry.kind != Kind::Event || entry.takes(state.threshold.get()))
                    {
                        state.news.borrow_mut().push(object);
                    }
                }
                queue(cx);
            }
            Ok(Value::Undefined)
        }),
        Method("disconnect", 0, |cx| {
            let state = cx.state::<Observer>()?;
            state.types.borrow_mut().clear();
            state.news.borrow_mut().clear();
            let (window, observer) = (cx.window(), cx.this);
            window.timeline.observers.borrow_mut().retain(|known| *known != observer);
            look_for_largest(cx);
            Ok(Value::Undefined)
        }),
        Method("takeRecords", 0, |cx| {
            let news = cx.state::<Observer>()?.news.take();
            Ok(cx.vm.new_array(news).into())
        }),
    ]);

pub const LIST: Interface = interface("PerformanceObserverEntryList").everywhere().members(&[
    Method("getEntries", 0, |cx| {
        let ([name, kind], list) = (filter(cx)?, cx.state::<List>()?);
        Ok(select(cx, &list.0, name.as_deref(), kind.as_deref()))
    }),
    Method("getEntriesByType", 1, |cx| {
        let (kind, list) = (cx.string(0)?, cx.state::<List>()?);
        Ok(select(cx, &list.0, None, Some(&kind)))
    }),
    Method("getEntriesByName", 1, |cx| {
        let (name, kind) = (cx.string(0)?, if cx.has(1) { Some(cx.string(1)?) } else { None });
        let list = cx.state::<List>()?;
        Ok(select(cx, &list.0, Some(&name), kind.as_deref()))
    }),
]);
