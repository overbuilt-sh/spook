//! The entries of a timeline, and marks that others are measured from.

use super::events::Processed;
use super::largest::Content;
use super::{SOON, Step, Timeline, all};
use crate::html::reflect::parse_float;
use crate::html::structured_clone;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, Op, State, interface};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_net::{Load, Metric, ResponseKind, Revisit, Routed};
use std::sync::atomic::Ordering;

/// What there are entries of, in the order of the alphabet.
pub const SUPPORTED: &[&str] = &[
    "event",
    "first-input",
    "largest-contentful-paint",
    "mark",
    "measure",
    "navigation",
    "paint",
    "resource",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Event,
    FirstInput,
    Largest,
    Mark,
    Measure,
    Navigation,
    Paint,
    Resource,
}

impl Kind {
    pub fn name(self) -> &'static str {
        SUPPORTED[self as usize]
    }
}

pub struct Entry {
    pub kind: Kind,
    name: String,
    pub start: f64,
    duration: f64,
    /// What the script adds to a mark or measure.
    detail: Value,
    load: Option<Box<Loaded>>,
    /// What it knows of an event.
    pub(super) input: Option<Box<Processed>>,
    /// What it knows of a text or picture.
    pub(super) content: Option<Box<Content>>,
}

/// What is known of a load, in the time of the page.
struct Loaded {
    load: Load,
    /// Whether it was on its way before the user went there.
    was_ahead: bool,
    start: f64,
    /// Those that never happened are 0.
    redirected: f64,
    worker: f64,
    /// When the routes of a worker were looked at, and a cache then.
    routed: f64,
    looked_up: f64,
    fetch: f64,
    asked: f64,
    hinted: f64,
    answered: f64,
    end: f64,
}

impl Loaded {
    fn new(timeline: &Timeline, load: Load) -> Self {
        let time = |at| timeline.time_of(at);
        let (start, end) = (time(load.started), time(load.ended));
        let times = load.response.as_ref().map(|response| response.times.clone()).unwrap_or_default();
        let is_open = times.is_open;
        let known = |at: Option<_>| at.filter(|_| is_open).map_or(0.0, |at| time(at).max(SOON));
        // It starts once there is a worker.
        let fetch = times.worker.or(times.redirected).filter(|_| is_open).map_or(start, time).max(SOON);
        Self {
            was_ahead: false,
            start,
            redirected: known(times.redirected),
            worker: known(times.worker),
            routed: known(times.routed.as_ref().map(|routed| routed.began)),
            looked_up: known(times.routed.as_ref().and_then(|routed| routed.looked_up)),
            fetch,
            asked: known(times.asked),
            hinted: known(times.hinted),
            answered: known(times.answered),
            end,
            load,
        }
    }

    /// When it was sent somewhere else the first time.
    fn redirect(&self) -> f64 {
        if self.redirected > 0.0 { self.start.max(SOON) } else { 0.0 }
    }

    /// Where it came from, if not from a server just now:
    /// <https://w3c.github.io/resource-timing/#dom-performanceresourcetiming-deliverytype>
    fn delivery(&self) -> &'static str {
        let times = self.load.response.as_ref().map(|response| &response.times);
        match times {
            _ if self.was_ahead => "navigational-prefetch",
            Some(times) if times.routed.as_ref().is_some_and(|routed| routed.used == "cache") => {
                "cache-storage"
            }
            Some(times) if times.is_cached => "cache",
            _ => "",
        }
    }

    fn is_open(&self) -> bool {
        self.load.response.as_ref().is_some_and(|response| response.times.is_open)
    }
}

impl State for Entry {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.detail);
    }
}

/// <https://w3c.github.io/navigation-timing/#the-performancetiming-interface>
const EVENTS: [&str; 21] = [
    "navigationStart",
    "unloadEventStart",
    "unloadEventEnd",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

/// When an event of `performance.timing` was, unless it never happened.
fn event(cx: &Cx, name: &str) -> Option<f64> {
    let load = document_load(cx);
    let load = |get: fn(&Loaded) -> f64| load.as_ref().map(get);
    let happened = |time: f64| Some(time).filter(|time| *time > 0.0);
    match name {
        "unloadEventStart" => happened(step(cx, Step::UnloadStart)),
        "unloadEventEnd" => happened(step(cx, Step::UnloadEnd)),
        "redirectStart" => load(Loaded::redirect).and_then(happened),
        "redirectEnd" => load(|l| l.redirected).and_then(happened),
        "secureConnectionStart" if cx.window().address.scheme() != "https" => None,
        "requestStart" => load(|l| l.asked).or(Some(0.0)),
        "responseStart" => load(|l| l.answered).or(Some(0.0)),
        "responseEnd" => match load(|l| l.end) {
            Some(end) => happened(end),
            None => Some(0.0),
        },
        "domLoading" => Some(step(cx, Step::Loading)),
        "domInteractive" => happened(step(cx, Step::Interactive)),
        "domContentLoadedEventStart" => happened(step(cx, Step::ContentLoadedStart)),
        "domContentLoadedEventEnd" => happened(step(cx, Step::ContentLoadedEnd)),
        "domComplete" => happened(step(cx, Step::Complete)),
        "loadEventStart" => happened(step(cx, Step::LoadStart)),
        "loadEventEnd" => happened(step(cx, Step::LoadEnd)),
        "navigationStart" => Some(0.0),
        // Those of the connection are not known, so they are when the fetch began.
        _ => load(|loaded| loaded.fetch).or(Some(0.0)),
    }
}

/// What is known of how the document was loaded by now.
fn document_load(cx: &Cx) -> Option<Loaded> {
    let window = cx.window();
    let document = window.timeline.document.borrow();
    let navigated = document.1.as_ref()?;
    let mut load = navigated.load.clone();
    let end = navigated.end.get();
    if let (Some(response), Some((_, size))) = (&mut load.response, end) {
        response.size = *size;
    }
    let mut loaded = Loaded::new(&window.timeline, load);
    loaded.was_ahead = navigated.was_ahead;
    loaded.end = end.map_or(0.0, |(at, _)| window.timeline.time_of(*at));
    Some(loaded)
}

pub fn redirects(cx: &Cx) -> f64 {
    let window = cx.window();
    let document = window.timeline.document.borrow();
    document.1.as_ref().map_or(0.0, |navigated| navigated.redirects as f64)
}

pub fn revisit(cx: &Cx) -> Revisit {
    let window = cx.window();
    let document = window.timeline.document.borrow();
    document.1.as_ref().map(|navigated| navigated.revisit).unwrap_or_default()
}

fn step(cx: &Cx, step: Step) -> f64 {
    cx.window().timeline.at(step)
}

impl Entry {
    fn new(kind: Kind, name: String, start: f64, duration: f64, detail: Value) -> Self {
        Self { kind, name, start, duration, detail, load: None, input: None, content: None }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn of_paint(name: &str, start: f64) -> Self {
        Self::new(Kind::Paint, name.to_owned(), start, 0.0, Value::Null)
    }

    /// Whether it took at least this long.
    pub fn takes(&self, time: f64) -> bool {
        self.duration >= time
    }

    pub fn of_event(is_first: bool, name: &str, [start, duration]: [f64; 2], input: Processed) -> Self {
        let kind = if is_first { Kind::FirstInput } else { Kind::Event };
        let entry = Self::new(kind, name.to_owned(), start, duration, Value::Null);
        Self { input: Some(Box::new(input)), ..entry }
    }

    pub fn of_content(start: f64, content: Content) -> Self {
        let entry = Self::new(Kind::Largest, String::new(), start, 0.0, Value::Null);
        Self { content: Some(Box::new(content)), ..entry }
    }

    pub fn of_document(name: String) -> Self {
        Self::new(Kind::Navigation, name, 0.0, 0.0, Value::Null)
    }

    /// Whether what it is about came to an end.
    pub fn is_over(&self, cx: &Cx) -> bool {
        self.kind != Kind::Navigation || step(cx, Step::LoadEnd) > 0.0
    }

    pub fn of_load(cx: &Cx, load: Load) -> Self {
        let window = cx.window();
        let start = window.timeline.time_of(load.started);
        let loaded = Loaded::new(&window.timeline, load);
        let (name, duration) = (loaded.load.url.to_string(), loaded.end - start);
        let entry = Self::new(Kind::Resource, name, start, duration, Value::Null);
        Self { load: Some(Box::new(loaded)), ..entry }
    }

    /// <https://w3c.github.io/user-timing/#dom-performancemark-constructor>
    pub fn mark(cx: &mut Cx) -> JsResult<Self> {
        let (name, options) = (cx.string(0)?, cx.dict(1)?);
        let detail = cx.member(options, "detail")?;
        let start = match cx.member(options, "startTime")? {
            Some(start) => cx.finite(start)?,
            None => cx.window().now(),
        };
        if !cx.world.is_worker() && EVENTS.contains(&name.as_str()) {
            return cx.throw("SyntaxError", "That is the name of an event of the document");
        }
        if start < 0.0 {
            return cx.type_error("A mark cannot be before the start");
        }
        let detail = copy(cx, detail)?;
        Ok(Self::new(Kind::Mark, name, start, 0.0, detail))
    }

    /// <https://w3c.github.io/user-timing/#dom-performance-measure>
    pub fn measure(cx: &mut Cx) -> JsResult<Self> {
        let (name, from) = (cx.string(0)?, cx.arg(1));
        let end_mark = if cx.has(2) { Some(cx.string(2)?) } else { None };
        let options = from.as_object();
        let (mut start, mut end, mut duration) = (None, None, None);
        let mut detail = None;
        if options.is_some() {
            detail = cx.member(options, "detail")?;
            start = moment(cx, options, "start")?;
            duration = cx.member(options, "duration")?.map(|value| cx.finite(value)).transpose()?;
            end = moment(cx, options, "end")?;
            let is_used = detail.is_some() || start.is_some() || end.is_some() || duration.is_some();
            if is_used && end_mark.is_some() {
                return cx.type_error("The end is given twice");
            }
            if is_used && start.is_none() && end.is_none() {
                return cx.type_error("There is neither a start nor an end");
            }
            if start.is_some() && end.is_some() && duration.is_some() {
                return cx.type_error("Two of start, end and duration are enough");
            }
        } else if !from.is_nullish() {
            start = Some(Moment::Mark(cx.text(from)?));
        }
        let end = match (end_mark.map(Moment::Mark).or(end), &start, duration) {
            (Some(end), ..) => end.time(cx)?,
            (None, Some(start), Some(duration)) => start.time(cx)? + duration,
            _ => cx.window().now(),
        };
        let start = match (start, duration) {
            (Some(start), _) => start.time(cx)?,
            (None, Some(duration)) => end - duration,
            (None, None) => 0.0,
        };
        let detail = copy(cx, detail)?;
        Ok(Self::new(Kind::Measure, name, start, end - start, detail))
    }
}

fn copy(cx: &mut Cx, detail: Option<Value>) -> JsResult {
    let Some(detail) = detail else { return Ok(Value::Null) };
    let stored = structured_clone::store(cx, detail, &[])?;
    structured_clone::load(cx, &stored)
}

/// Where a measure starts or ends.
#[derive(Clone)]
enum Moment {
    At(f64),
    Mark(String),
}

fn moment(cx: &mut Cx, options: Option<ObjectId>, name: &str) -> JsResult<Option<Moment>> {
    let Some(value) = cx.member(options, name)? else { return Ok(None) };
    let moment = match value.as_number() {
        Some(_) => Moment::At(cx.finite(value)?),
        None => Moment::Mark(cx.text(value)?),
    };
    Ok(Some(moment))
}

impl Moment {
    /// <https://w3c.github.io/user-timing/#convert-a-mark-to-a-timestamp>
    fn time(&self, cx: &mut Cx) -> JsResult<f64> {
        let name = match self {
            Self::At(time) if *time < 0.0 => return cx.type_error("That is before the start"),
            Self::At(time) => return Ok(*time),
            Self::Mark(name) => name,
        };
        if !cx.world.is_worker() && EVENTS.contains(&name.as_str()) {
            return match event(cx, name) {
                Some(time) => Ok(time),
                None => cx.throw("InvalidAccessError", "That has not happened"),
            };
        }
        let all = all(cx)?;
        let marks = all.iter().rev().filter_map(|object| cx.state_of::<Entry>(*object));
        match marks.into_iter().find(|entry| entry.kind == Kind::Mark && entry.name == *name) {
            Some(mark) => Ok(mark.start),
            None => cx.throw("SyntaxError", "There is no such mark"),
        }
    }
}

/// An object with some attributes of this one.
pub(super) fn to_json(cx: &mut Cx, names: &[&[&str]]) -> JsResult {
    let (object, this) = (cx.vm.new_object(), cx.this);
    for name in names.iter().copied().flatten() {
        let key = cx.vm.key(name);
        let value = cx.vm.get_value(this, key)?;
        cx.put(object, name, value);
    }
    Ok(object.into())
}

pub(super) const OWN: &[&str] = &["name", "entryType", "startTime", "duration"];

pub const ENTRY: Interface = interface("PerformanceEntry").everywhere().members(&[
    Get("name", |cx| {
        let entry = cx.state::<Entry>()?;
        cx.new_string(&entry.name)
    }),
    Get("entryType", |cx| {
        let kind = cx.state::<Entry>()?.kind;
        cx.new_string(kind.name())
    }),
    Get("startTime", |cx| Ok(cx.state::<Entry>()?.start.into())),
    Get("duration", |cx| {
        let entry = cx.state::<Entry>()?;
        let is_document = entry.kind == Kind::Navigation;
        Ok(if is_document { step(cx, Step::LoadEnd) } else { entry.duration }.into())
    }),
    Method("toJSON", 0, |cx| to_json(cx, &[OWN])),
]);

pub const MARK: Interface = interface("PerformanceMark")
    .everywhere()
    .extends("PerformanceEntry")
    .constructor(1, |cx| {
        let mark = Entry::mark(cx)?;
        cx.construct(mark)
    })
    .members(&[
        Get("detail", |cx| Ok(cx.state::<Entry>()?.detail)),
        Method("toJSON", 0, |cx| to_json(cx, &[OWN, &["detail"]])),
    ]);

pub const MEASURE: Interface =
    interface("PerformanceMeasure").everywhere().extends("PerformanceEntry").members(&[
        Get("detail", |cx| Ok(cx.state::<Entry>()?.detail)),
        Method("toJSON", 0, |cx| to_json(cx, &[OWN, &["detail"]])),
    ]);

/// Something about a load, which goes on if it is that of the document.
fn about<T>(cx: &mut Cx, get: impl FnOnce(Option<&Loaded>) -> T) -> JsResult<T> {
    let entry = cx.state::<Entry>()?;
    Ok(match entry.kind {
        Kind::Navigation => get(document_load(cx).as_ref()),
        _ => get(entry.load.as_deref()),
    })
}

fn of_load(cx: &mut Cx, get: fn(&Loaded) -> f64) -> JsResult {
    Ok(about(cx, |loaded| loaded.map_or(0.0, get))?.into())
}

/// The same, if the server lets the page know.
fn if_open(cx: &mut Cx, get: fn(&Loaded) -> f64) -> JsResult {
    Ok(about(cx, |loaded| loaded.filter(|loaded| loaded.is_open()).map_or(0.0, get))?.into())
}

/// Who answered, if a service worker has routes and the page may know.
fn source(cx: &mut Cx, get: fn(&Routed) -> &'static str) -> JsResult {
    let name = about(cx, |loaded| {
        let load = loaded.filter(|loaded| loaded.is_open());
        load.and_then(|loaded| loaded.load.response.as_ref()?.times.routed.as_ref()).map_or("", get)
    })?;
    cx.new_string(name)
}

/// Something about the body, which pages know of what they may read.
fn if_read(cx: &mut Cx, get: fn(&Loaded) -> f64) -> JsResult {
    let may_read = |loaded: &&Loaded| {
        loaded.load.response.as_ref().is_some_and(|response| response.kind != ResponseKind::Opaque)
    };
    Ok(about(cx, |loaded| loaded.filter(may_read).map_or(0.0, get))?.into())
}

/// How large the body was on its way.
fn arrived(loaded: &Loaded) -> f64 {
    let times = loaded.load.response.as_ref().map(|response| &response.times);
    let count = times.and_then(|times| times.arrived.as_ref());
    count.map_or_else(|| size(loaded), |count| count.load(Ordering::Relaxed) as f64)
}

/// What arrived for this load. As the specification has it, 300 stands for the
/// headers.
fn transferred(loaded: &Loaded) -> f64 {
    let is_renewed = loaded.load.response.as_ref().is_some_and(|response| response.times.is_renewed);
    match loaded.delivery() {
        "" if is_renewed => 300.0,
        "" => arrived(loaded) + 300.0,
        _ => 0.0,
    }
}

fn size(loaded: &Loaded) -> f64 {
    loaded.load.response.as_ref().map_or(0.0, |response| response.size as f64)
}

const FETCH: Op = |cx| of_load(cx, |loaded| loaded.fetch);
/// No connection has a time of its own: these are when the fetch began, as far as
/// known.
const CONNECT: Op = |cx| if_open(cx, |loaded| loaded.fetch);

const LOAD: &[&str] = &[
    "initiatorType",
    "nextHopProtocol",
    "workerStart",
    "workerRouterEvaluationStart",
    "workerCacheLookupStart",
    "workerMatchedSourceType",
    "workerFinalSourceType",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "firstInterimResponseStart",
    "responseStart",
    "finalResponseHeadersStart",
    "responseEnd",
    "transferSize",
    "encodedBodySize",
    "decodedBodySize",
    "responseStatus",
    "renderBlockingStatus",
    "contentType",
    "contentEncoding",
    "deliveryType",
    "serverTiming",
];

pub const RESOURCE: Interface =
    interface("PerformanceResourceTiming").everywhere().extends("PerformanceEntry").members(&[
        Get("initiatorType", |cx| {
            let entry = cx.state::<Entry>()?;
            cx.new_string(entry.load.as_ref().map_or("navigation", |loaded| loaded.load.initiator))
        }),
        Get("nextHopProtocol", |cx| {
            let name = about(cx, |loaded| {
                let response = loaded.filter(|loaded| loaded.is_open())?.load.response.as_ref()?;
                Some(response.times.protocol)
            })?;
            cx.new_string(name.unwrap_or_default())
        }),
        Get("workerStart", |cx| of_load(cx, |l| l.worker)),
        Get("workerRouterEvaluationStart", |cx| of_load(cx, |l| l.routed)),
        Get("workerCacheLookupStart", |cx| of_load(cx, |l| l.looked_up)),
        Get("workerMatchedSourceType", |cx| source(cx, |routed| routed.matched)),
        Get("workerFinalSourceType", |cx| source(cx, |routed| routed.used)),
        Get("redirectStart", |cx| of_load(cx, Loaded::redirect)),
        Get("redirectEnd", |cx| of_load(cx, |l| l.redirected)),
        Get("fetchStart", FETCH),
        Get("domainLookupStart", CONNECT),
        Get("domainLookupEnd", CONNECT),
        Get("connectStart", CONNECT),
        Get("connectEnd", CONNECT),
        Get("secureConnectionStart", |cx| {
            if_open(cx, |l| {
                let is_secure = l.load.response.as_ref().is_some_and(|response| response.is_secure);
                if is_secure { l.fetch } else { 0.0 }
            })
        }),
        Get("requestStart", |cx| of_load(cx, |l| l.asked)),
        Get("firstInterimResponseStart", |cx| of_load(cx, |l| l.hinted)),
        Get("responseStart", |cx| of_load(cx, |l| if l.hinted > 0.0 { l.hinted } else { l.answered })),
        Get("finalResponseHeadersStart", |cx| of_load(cx, |l| l.answered)),
        Get("responseEnd", |cx| of_load(cx, |l| l.end)),
        Get("transferSize", |cx| if_open(cx, transferred)),
        Get("encodedBodySize", |cx| if_read(cx, arrived)),
        Get("decodedBodySize", |cx| if_read(cx, size)),
        Get("responseStatus", |cx| {
            of_load(cx, |l| {
                let response = l.load.response.as_ref();
                response.filter(|r| r.kind != ResponseKind::Opaque).map_or(0.0, |r| f64::from(r.status))
            })
        }),
        Get("contentType", |cx| {
            let kind = about(cx, |loaded| {
                let response = loaded?.load.response.as_ref()?;
                (response.kind != ResponseKind::Opaque).then(|| response.content_type.clone())
            })?;
            cx.new_string(&kind.unwrap_or_default())
        }),
        Get("renderBlockingStatus", |cx| {
            let entry = cx.state::<Entry>()?;
            let blocks =
                entry.kind == Kind::Resource && cx.window().timeline.blocking.borrow().contains(&entry.name);
            cx.new_string(if blocks { "blocking" } else { "non-blocking" })
        }),
        Get("deliveryType", |cx| {
            let name =
                about(cx, |loaded| loaded.filter(|loaded| loaded.is_open()).map_or("", Loaded::delivery))?;
            cx.new_string(name)
        }),
        Get("contentEncoding", |cx| {
            let name = about(cx, |loaded| {
                let response = loaded?.load.response.as_ref()?;
                (response.kind != ResponseKind::Opaque).then(|| response.times.encoding.clone())
            })?;
            cx.new_string(&name.unwrap_or_default())
        }),
        Get("serverTiming", |cx| {
            cx.cached("serverTiming", |cx| {
                let metrics = about(cx, |loaded| {
                    let response = loaded.filter(|loaded| loaded.is_open())?.load.response.as_ref()?;
                    Some(response.times.metrics.clone())
                })?;
                let mut list = Vec::new();
                for metric in metrics.unwrap_or_default() {
                    let metric = cx.create("PerformanceServerTiming", ServerTiming(metric))?;
                    cx.hold(&[metric]);
                    list.push(metric);
                }
                let list = cx.vm.new_array(list);
                cx.freeze(list)?;
                Ok(list.into())
            })
        }),
        Method("toJSON", 0, |cx| to_json(cx, &[OWN, LOAD])),
    ]);

/// Something that a server measured.
struct ServerTiming(Metric);

impl State for ServerTiming {}

pub const SERVER_TIMING: Interface = interface("PerformanceServerTiming").everywhere().members(&[
    Get("name", |cx| {
        let metric = cx.state::<ServerTiming>()?;
        cx.new_string(&metric.0.name)
    }),
    Get("duration", |cx| {
        let metric = cx.state::<ServerTiming>()?;
        Ok(parse_float(&metric.0.duration).unwrap_or(0.0).into())
    }),
    Get("description", |cx| {
        let metric = cx.state::<ServerTiming>()?;
        cx.new_string(&metric.0.description)
    }),
    Method("toJSON", 0, |cx| to_json(cx, &[&["name", "duration", "description"]])),
]);

const DOCUMENT: &[&str] = &[
    "unloadEventStart",
    "unloadEventEnd",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
    "type",
    "redirectCount",
];

pub const NAVIGATION: Interface =
    interface("PerformanceNavigationTiming").extends("PerformanceResourceTiming").members(&[
        Get("unloadEventStart", |cx| Ok(step(cx, Step::UnloadStart).into())),
        Get("unloadEventEnd", |cx| Ok(step(cx, Step::UnloadEnd).into())),
        Get("domInteractive", |cx| Ok(step(cx, Step::Interactive).into())),
        Get("domContentLoadedEventStart", |cx| Ok(step(cx, Step::ContentLoadedStart).into())),
        Get("domContentLoadedEventEnd", |cx| Ok(step(cx, Step::ContentLoadedEnd).into())),
        Get("domComplete", |cx| Ok(step(cx, Step::Complete).into())),
        Get("loadEventStart", |cx| Ok(step(cx, Step::LoadStart).into())),
        Get("loadEventEnd", |cx| Ok(step(cx, Step::LoadEnd).into())),
        Get("type", |cx| {
            cx.new_string(match revisit(cx) {
                Revisit::No => "navigate",
                Revisit::Reload => "reload",
                Revisit::History => "back_forward",
            })
        }),
        Get("redirectCount", |cx| Ok(redirects(cx).into())),
        Method("toJSON", 0, |cx| to_json(cx, &[OWN, LOAD, DOCUMENT])),
    ]);

/// <https://w3c.github.io/paint-timing/#sec-PerformancePaintTiming>
pub const PAINT: Interface = interface("PerformancePaintTiming").extends("PerformanceEntry").members(&[
    Get("paintTime", |cx| Ok(cx.state::<Entry>()?.start.into())),
    // Nobody tells when the screen shows it.
    Get("presentationTime", |_| Ok(Value::Null)),
    Method("toJSON", 0, |cx| to_json(cx, &[OWN, &["paintTime", "presentationTime"]])),
]);

/// `performance.timing`, with the time that all others are after.
pub struct Timing(pub f64);
impl State for Timing {}

macro_rules! events {
    ($($name:literal)*) => {
        &[
            $(Get($name, |cx| {
                let start = cx.state::<Timing>()?.0;
                Ok(event(cx, $name).map_or(0.0, |time| (start + time).round()).into())
            }),)*
            Method("toJSON", 0, |cx| to_json(cx, &[&[$($name),*]])),
        ]
    };
}

pub const TIMING: Interface = interface("PerformanceTiming").members(events!(
    "navigationStart" "unloadEventStart" "unloadEventEnd" "redirectStart" "redirectEnd" "fetchStart"
    "domainLookupStart" "domainLookupEnd" "connectStart" "connectEnd" "secureConnectionStart"
    "requestStart" "responseStart" "responseEnd" "domLoading" "domInteractive"
    "domContentLoadedEventStart" "domContentLoadedEventEnd" "domComplete" "loadEventStart"
    "loadEventEnd"
));
