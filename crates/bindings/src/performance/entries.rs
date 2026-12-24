//! The entries of a timeline, and marks that others are measured from.

use super::{Step, all};
use crate::html::structured_clone;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, Op, State, interface};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_net::{Load, ResponseKind, Routed};

/// What there are entries of, in the order of the alphabet.
pub const SUPPORTED: &[&str] = &["mark", "measure", "navigation", "resource"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mark,
    Measure,
    Navigation,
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
}

/// What is known of a load, in the time of the page.
struct Loaded {
    load: Load,
    /// Those that never happened are 0.
    redirected: f64,
    worker: f64,
    /// When the routes of a worker were looked at, and a cache then.
    routed: f64,
    looked_up: f64,
    fetch: f64,
    asked: f64,
    answered: f64,
    end: f64,
}

impl Loaded {
    fn is_open(&self) -> bool {
        self.load.response.as_ref().is_some_and(|response| response.times.is_open)
    }
}

impl State for Entry {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.detail);
    }
}

/// An event of `performance.timing`: none yet has the time 0.
type Event = (&'static str, Option<Step>);

/// <https://w3c.github.io/navigation-timing/#the-performancetiming-interface>
const EVENTS: [Event; 21] = [
    ("navigationStart", None),
    ("unloadEventStart", None),
    ("unloadEventEnd", None),
    ("redirectStart", None),
    ("redirectEnd", None),
    ("fetchStart", None),
    ("domainLookupStart", None),
    ("domainLookupEnd", None),
    ("connectStart", None),
    ("connectEnd", None),
    ("secureConnectionStart", None),
    ("requestStart", None),
    ("responseStart", None),
    ("responseEnd", None),
    ("domLoading", None),
    ("domInteractive", Some(Step::Interactive)),
    ("domContentLoadedEventStart", Some(Step::ContentLoadedStart)),
    ("domContentLoadedEventEnd", Some(Step::ContentLoadedEnd)),
    ("domComplete", Some(Step::Complete)),
    ("loadEventStart", Some(Step::LoadStart)),
    ("loadEventEnd", Some(Step::LoadEnd)),
];

/// Those that never happened, as opposed to those of the start.
const NEVER: [&str; 4] = ["unloadEventStart", "unloadEventEnd", "redirectStart", "redirectEnd"];

fn step(cx: &Cx, step: Step) -> f64 {
    cx.window().timeline.at(step)
}

impl Entry {
    fn new(kind: Kind, name: String, start: f64, duration: f64, detail: Value) -> Self {
        Self { kind, name, start, duration, detail, load: None }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn of_document(name: String) -> Self {
        Self::new(Kind::Navigation, name, 0.0, 0.0, Value::Null)
    }

    /// Whether what it is about came to an end.
    pub fn is_over(&self, cx: &Cx) -> bool {
        self.kind != Kind::Navigation || step(cx, Step::LoadEnd) > 0.0
    }

    pub fn of_load(cx: &Cx, load: Load) -> Self {
        let time = |at| cx.world.time_of(at);
        let (start, end) = (time(load.started), time(load.ended));
        let times = load.response.as_ref().map(|response| response.times.clone()).unwrap_or_default();
        let is_open = times.is_open;
        let known = |at: Option<_>| at.filter(|_| is_open).map_or(0.0, time);
        // It starts once there is a worker.
        let fetch = times.worker.or(times.redirected).filter(|_| is_open).map_or(start, time);
        let loaded = Loaded {
            redirected: known(times.redirected),
            worker: known(times.worker),
            routed: known(times.routed.as_ref().map(|routed| routed.began)),
            looked_up: known(times.routed.as_ref().and_then(|routed| routed.looked_up)),
            fetch,
            asked: known(times.asked),
            answered: known(times.answered),
            end,
            load,
        };
        let name = loaded.load.url.to_string();
        let entry = Self::new(Kind::Resource, name, start, end - start, Value::Null);
        Self { load: Some(Box::new(loaded)), ..entry }
    }

    /// <https://w3c.github.io/user-timing/#dom-performancemark-constructor>
    pub fn mark(cx: &mut Cx) -> JsResult<Self> {
        let (name, options) = (cx.string(0)?, cx.dict(1)?);
        let detail = cx.member(options, "detail")?;
        let start = match cx.member(options, "startTime")? {
            Some(start) => cx.finite(start)?,
            None => cx.world.now(),
        };
        if !cx.world.is_worker() && EVENTS.iter().any(|(event, _)| *event == name) {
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
            _ => cx.world.now(),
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
        let event = EVENTS.iter().find(|(event, _)| event == name).filter(|_| !cx.world.is_worker());
        if let Some((event, known)) = event {
            let time = known.map_or(0.0, |known| step(cx, known));
            if NEVER.contains(event) || known.is_some() && time == 0.0 {
                return cx.throw("InvalidAccessError", "That has not happened");
            }
            return Ok(time);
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
fn to_json(cx: &mut Cx, names: &[&[&str]]) -> JsResult {
    let (object, this) = (cx.vm.new_object(), cx.this);
    for name in names.iter().copied().flatten() {
        let key = cx.vm.key(name);
        let mut value = cx.vm.get_value(this, key)?;
        if *name == "serverTiming" {
            value = cx.vm.new_array(Vec::new()).into();
        }
        cx.put(object, name, value);
    }
    Ok(object.into())
}

const OWN: &[&str] = &["name", "entryType", "startTime", "duration"];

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

/// Something about a load. Documents do not tell any of it yet.
fn of_load(cx: &mut Cx, get: fn(&Loaded) -> f64) -> JsResult {
    Ok(cx.state::<Entry>()?.load.as_ref().map_or(0.0, |loaded| get(loaded)).into())
}

/// The same, if the server lets the page know.
fn if_open(cx: &mut Cx, get: fn(&Loaded) -> f64) -> JsResult {
    let entry = cx.state::<Entry>()?;
    Ok(entry.load.as_ref().filter(|loaded| loaded.is_open()).map_or(0.0, |loaded| get(loaded)).into())
}

/// Who answered, if a service worker has routes and the page may know.
fn source(cx: &mut Cx, get: fn(&Routed) -> &'static str) -> JsResult {
    let entry = cx.state::<Entry>()?;
    let load = entry.load.as_ref().filter(|loaded| loaded.is_open());
    let routed = load.and_then(|loaded| loaded.load.response.as_ref()?.times.routed.as_ref());
    cx.new_string(routed.map_or("", get))
}

fn size(loaded: &Loaded) -> f64 {
    loaded.load.response.as_ref().map_or(0.0, |response| response.size as f64)
}

const FETCH: Op = |cx| of_load(cx, |loaded| loaded.fetch);
/// No connection of its own: these are when the fetch began, as far as known.
const CONNECT: Op = |cx| if_open(cx, |loaded| loaded.fetch);
const NOTHING: Op = |cx| of_load(cx, |_| 0.0);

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
    "responseStart",
    "responseEnd",
    "transferSize",
    "encodedBodySize",
    "decodedBodySize",
    "responseStatus",
    "renderBlockingStatus",
    "contentType",
    "serverTiming",
];

pub const RESOURCE: Interface =
    interface("PerformanceResourceTiming").everywhere().extends("PerformanceEntry").members(&[
        Get("initiatorType", |cx| {
            let entry = cx.state::<Entry>()?;
            cx.new_string(entry.load.as_ref().map_or("navigation", |loaded| loaded.load.initiator))
        }),
        Get("nextHopProtocol", |cx| {
            let entry = cx.state::<Entry>()?;
            let load = entry.load.as_ref().filter(|loaded| loaded.is_open());
            let response = load.and_then(|loaded| loaded.load.response.as_ref());
            cx.new_string(response.map_or("", |response| response.times.protocol))
        }),
        Get("workerStart", |cx| of_load(cx, |l| l.worker)),
        Get("workerRouterEvaluationStart", |cx| of_load(cx, |l| l.routed)),
        Get("workerCacheLookupStart", |cx| of_load(cx, |l| l.looked_up)),
        Get("workerMatchedSourceType", |cx| source(cx, |routed| routed.matched)),
        Get("workerFinalSourceType", |cx| source(cx, |routed| routed.used)),
        Get("redirectStart", |cx| {
            let start = cx.state::<Entry>()?.start;
            let redirected = of_load(cx, |l| l.redirected)?;
            Ok(if redirected.as_number() > Some(0.0) { start } else { 0.0 }.into())
        }),
        Get("redirectEnd", |cx| of_load(cx, |l| l.redirected)),
        Get("fetchStart", FETCH),
        Get("domainLookupStart", CONNECT),
        Get("domainLookupEnd", CONNECT),
        Get("connectStart", CONNECT),
        Get("connectEnd", CONNECT),
        Get("secureConnectionStart", |cx| {
            if_open(cx, |l| if l.load.url.scheme() == "https" { l.fetch } else { 0.0 })
        }),
        Get("requestStart", |cx| of_load(cx, |l| l.asked)),
        Get("responseStart", |cx| of_load(cx, |l| l.answered)),
        Get("responseEnd", |cx| of_load(cx, |l| l.end)),
        // As the specification has it, 300 stands for the headers.
        Get("transferSize", |cx| {
            if_open(cx, |l| {
                let is_cached = l.load.response.as_ref().is_some_and(|response| response.times.is_cached);
                if is_cached { 0.0 } else { size(l) + 300.0 }
            })
        }),
        Get("encodedBodySize", |cx| if_open(cx, size)),
        Get("decodedBodySize", |cx| if_open(cx, size)),
        Get("responseStatus", |cx| {
            of_load(cx, |l| {
                let response = l.load.response.as_ref();
                response.filter(|r| r.kind != ResponseKind::Opaque).map_or(0.0, |r| f64::from(r.status))
            })
        }),
        Get("contentType", |cx| {
            let entry = cx.state::<Entry>()?;
            let response = entry.load.as_ref().and_then(|loaded| loaded.load.response.as_ref());
            let kind = response.filter(|r| r.kind != ResponseKind::Opaque).map(|r| r.content_type.as_str());
            cx.new_string(kind.unwrap_or_default())
        }),
        Get("renderBlockingStatus", |cx| cx.new_string("non-blocking")),
        Get("serverTiming", |cx| {
            cx.cached("serverTiming", |cx| {
                let list = cx.vm.new_array(Vec::new());
                cx.freeze(list)?;
                Ok(list.into())
            })
        }),
        Method("toJSON", 0, |cx| to_json(cx, &[OWN, LOAD])),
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
        Get("unloadEventStart", NOTHING),
        Get("unloadEventEnd", NOTHING),
        Get("domInteractive", |cx| Ok(step(cx, Step::Interactive).into())),
        Get("domContentLoadedEventStart", |cx| Ok(step(cx, Step::ContentLoadedStart).into())),
        Get("domContentLoadedEventEnd", |cx| Ok(step(cx, Step::ContentLoadedEnd).into())),
        Get("domComplete", |cx| Ok(step(cx, Step::Complete).into())),
        Get("loadEventStart", |cx| Ok(step(cx, Step::LoadStart).into())),
        Get("loadEventEnd", |cx| Ok(step(cx, Step::LoadEnd).into())),
        Get("type", |cx| cx.new_string("navigate")),
        Get("redirectCount", NOTHING),
        Method("toJSON", 0, |cx| to_json(cx, &[OWN, LOAD, DOCUMENT])),
    ]);

/// `performance.timing`, with the time that all others are after.
pub struct Timing(pub f64);
impl State for Timing {}

macro_rules! events {
    ($($name:literal)*) => {
        &[
            $(Get($name, |cx| {
                let start = cx.state::<Timing>()?.0;
                let known = EVENTS.iter().find(|(name, _)| *name == $name).and_then(|(_, known)| *known);
                let time = known.map_or(0.0, |known| step(cx, known));
                let is_insecure = $name == "secureConnectionStart" && cx.window().address.scheme() != "https";
                let is_past = !NEVER.contains(&$name) && !is_insecure && (known.is_none() || time > 0.0);
                Ok(if is_past { (start + time).round() } else { 0.0 }.into())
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
