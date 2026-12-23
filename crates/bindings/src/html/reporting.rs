//! <https://w3c.github.io/reporting/>

use crate::embedder::{Credentials, Destination, Mode, Policies, Redirect, Request};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, Member, State, interface};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// One part of what a report says.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Text(String),
    Number(f64),
    Nothing,
}

type Entries = Vec<(&'static str, Entry)>;

/// Reports that observers can still get which come later.
const MAX_KEPT: usize = 100;

#[derive(Clone)]
struct Report {
    kind: &'static str,
    url: String,
    entries: Rc<Entries>,
}

impl State for Report {}

struct Body(Rc<Entries>);

impl State for Body {}

/// The observers of a window, and what they may have missed.
#[derive(Default)]
pub struct Reports {
    observers: RefCell<Vec<ObjectId>>,
    kept: RefCell<Vec<Report>>,
}

impl Reports {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.observers.borrow().iter().for_each(|observer| tracer.object(*observer));
    }
}

struct Observer {
    callback: Value,
    types: Option<Vec<String>>,
    buffered: Cell<bool>,
    records: RefCell<Vec<Report>>,
}

impl State for Observer {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.callback);
    }
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' || matches!(c, '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn to_json(entries: &[(&'static str, Entry)]) -> String {
    let member = |(name, entry): &(&'static str, Entry)| {
        let value = match entry {
            Entry::Text(text) => quote(text),
            Entry::Number(number) => number.to_string(),
            Entry::Nothing => "null".to_owned(),
        };
        format!("{}:{value}", quote(name))
    };
    format!("{{{}}}", entries.iter().map(member).collect::<Vec<_>>().join(","))
}

/// Sends a report on behalf of a document. Nobody looks at the answer.
pub fn post(cx: &Cx, target: Url, client: &Url, referrer: Option<&Url>, kind: &str, body: String) {
    let request = Request {
        method: "POST".to_owned(),
        headers: vec![("Content-Type".to_owned(), kind.to_owned())],
        body: Some(body.into_bytes()),
        credentials: Credentials::SameOrigin,
        redirect: Redirect::Error,
        destination: Destination::Report,
        mode: if kind == "application/csp-report" { Mode::NoCors } else { Mode::Cors },
        referrer: referrer.cloned(),
        ..Request::get(target, client.clone())
    };
    cx.world.request_for(None, request, Vec::new(), false, |_, _, _| {});
}

/// The address of a document as reports have it.
fn place(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    url.into()
}

/// Lets the server know of something, if it named an endpoint:
/// <https://w3c.github.io/reporting/#queue-report>
pub fn send(
    cx: &mut Cx,
    policies: &Policies,
    url: &Url,
    referrer: Option<&Url>,
    kind: &'static str,
    endpoint: Option<&str>,
    entries: &Entries,
) {
    let endpoint = endpoint.and_then(|name| policies.endpoint(name)).and_then(|path| url.join(&path).ok());
    if let Some(target) = endpoint {
        let body = format!(
            "[{{\"type\":{},\"age\":0,\"url\":{},\"user_agent\":{},\"body\":{}}}]",
            quote(kind),
            quote(&place(url)),
            quote(spook_net::USER_AGENT),
            to_json(entries)
        );
        post(cx, target, url, referrer, "application/reports+json", body);
    }
}

/// Lets observers know of something.
pub fn tell(cx: &mut Cx, url: &Url, kind: &'static str, entries: Entries) {
    let window = cx.window();
    let report = Report { kind, url: place(url), entries: Rc::new(entries) };
    {
        let mut kept = window.reports.kept.borrow_mut();
        if kept.len() == MAX_KEPT {
            kept.remove(0);
        }
        kept.push(report.clone());
    }
    let observers = window.reports.observers.borrow().clone();
    for observer in observers {
        add(cx, observer, &report);
    }
}

fn add(cx: &mut Cx, object: ObjectId, report: &Report) {
    let Some(observer) = cx.state_of::<Observer>(object.into()) else { return };
    if observer.types.as_ref().is_some_and(|types| !types.iter().any(|kind| kind == report.kind)) {
        return;
    }
    observer.records.borrow_mut().push(report.clone());
    if observer.records.borrow().len() > 1 {
        return;
    }
    cx.queue(vec![object.into()], |cx, values| {
        let Some(observer) = cx.state_of::<Observer>(values[0]) else { return };
        let records = observer.records.take();
        if records.is_empty() {
            return;
        }
        if let Ok(list) = objects(cx, records) {
            cx.call_back(observer.callback, values[0], &[list, values[0]]);
        }
    });
}

fn objects(cx: &mut Cx, records: Vec<Report>) -> JsResult {
    let mut objects = Vec::new();
    for report in records {
        objects.push(cx.create("Report", report)?);
    }
    Ok(cx.vm.new_array(objects).into())
}

pub const REPORTING_OBSERVER: Interface = interface("ReportingObserver")
    .everywhere()
    .constructor(1, |cx| {
        let (callback, options) = (cx.function(0)?, cx.dict(1)?);
        let types = match cx.member(options, "types")? {
            Some(list) => {
                let values = cx.vm.values_of(list)?;
                Some(values.into_iter().map(|value| cx.text(value)).collect::<JsResult<Vec<_>>>()?)
            }
            None => None,
        };
        let buffered = Cell::new(cx.member_bool(options, "buffered")?);
        cx.construct(Observer { callback, types, buffered, records: RefCell::default() })
    })
    .members(&[
        Method("observe", 0, |cx| {
            let observer = cx.state::<Observer>()?;
            let (Value::Object(object), window) = (cx.this, cx.window()) else { return Ok(Value::Undefined) };
            if !window.reports.observers.borrow().contains(&object) {
                window.reports.observers.borrow_mut().push(object);
            }
            if observer.buffered.replace(false) {
                let kept = window.reports.kept.borrow().clone();
                kept.iter().for_each(|report| add(cx, object, report));
            }
            Ok(Value::Undefined)
        }),
        Method("disconnect", 0, |cx| {
            cx.state::<Observer>()?;
            let this = cx.this;
            cx.window().reports.observers.borrow_mut().retain(|object| Value::Object(*object) != this);
            Ok(Value::Undefined)
        }),
        Method("takeRecords", 0, |cx| {
            let records = cx.state::<Observer>()?.records.take();
            objects(cx, records)
        }),
    ]);

const TO_JSON: Member = Method("toJSON", 0, |cx| {
    let state = cx.this;
    let text = if let Some(body) = cx.state_of::<Body>(state) {
        to_json(&body.0)
    } else {
        let report = cx.state::<Report>()?;
        let (kind, url) = (quote(report.kind), quote(&report.url));
        format!("{{\"type\":{kind},\"url\":{url},\"body\":{}}}", to_json(&report.entries))
    };
    let (parse, text) = (cx.vm.builtin("JSON.parse")?, cx.vm.new_string(&text));
    cx.vm.call(parse, Value::Undefined, &[text])
});

pub const REPORT: Interface = interface("Report").everywhere().members(&[
    Get("type", |cx| {
        let kind = cx.state::<Report>()?.kind;
        cx.new_string(kind)
    }),
    Get("url", |cx| {
        let report = cx.state::<Report>()?;
        cx.new_string(&report.url)
    }),
    Get("body", |cx| {
        let entries = cx.state::<Report>()?.entries.clone();
        cx.cached("body", |cx| cx.create("CSPViolationReportBody", Body(entries)))
    }),
    TO_JSON,
]);

fn entry(cx: &mut Cx, name: &str) -> JsResult {
    let body = cx.state::<Body>()?;
    match body.0.iter().find(|(known, _)| *known == name).map(|(_, entry)| entry) {
        Some(Entry::Text(text)) => cx.new_string(text),
        Some(Entry::Number(number)) => Ok((*number).into()),
        Some(Entry::Nothing) | None => Ok(Value::Null),
    }
}

pub const REPORT_BODY: Interface = interface("ReportBody").everywhere().members(&[TO_JSON]);

pub const CSP_BODY: Interface =
    interface("CSPViolationReportBody").everywhere().extends("ReportBody").members(&[
        Get("documentURL", |cx| entry(cx, "documentURL")),
        Get("referrer", |cx| entry(cx, "referrer")),
        Get("blockedURL", |cx| entry(cx, "blockedURL")),
        Get("effectiveDirective", |cx| entry(cx, "effectiveDirective")),
        Get("originalPolicy", |cx| entry(cx, "originalPolicy")),
        Get("sourceFile", |cx| entry(cx, "sourceFile")),
        Get("sample", |cx| entry(cx, "sample")),
        Get("disposition", |cx| entry(cx, "disposition")),
        Get("statusCode", |cx| entry(cx, "statusCode")),
        Get("lineNumber", |cx| entry(cx, "lineNumber")),
        Get("columnNumber", |cx| entry(cx, "columnNumber")),
    ]);
