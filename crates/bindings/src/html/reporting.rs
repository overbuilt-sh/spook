//! <https://w3c.github.io/reporting/>

use crate::embedder::{Credentials, Destination, Mode, Policies, Redirect, Request};
use crate::webidl::Member::Method;
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::DocumentInfo;
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value, Vm};
use spook_net::policies::Entry;
use spook_net::{Response, ResponseKind};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use url::Url;

type Name = Cow<'static, str>;
pub type Entries = Vec<(Name, Entry)>;

/// Reports that observers can still get which come later.
const MAX_KEPT: usize = 100;

/// Problems that a page tells its server of.
const MAX_SENT: usize = 1000;

#[derive(Clone)]
struct Report {
    kind: Name,
    url: String,
    entries: Rc<Entries>,
}

/// The observers of a window, and what they may have missed.
#[derive(Default)]
pub struct Reports {
    observers: RefCell<Vec<ObjectId>>,
    kept: RefCell<Vec<Report>>,
    /// Those sent to servers, which hear of each problem once.
    sent: RefCell<HashSet<String>>,
}

impl Reports {
    /// Whether nothing like this was sent yet.
    pub fn is_new(&self, body: String) -> bool {
        let mut sent = self.sent.borrow_mut();
        sent.len() < MAX_SENT && sent.insert(body)
    }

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

pub fn to_json(entries: &[(Name, Entry)]) -> String {
    let member = |(name, entry): &(Name, Entry)| {
        let value = match entry {
            Entry::Text(text) => quote(text),
            Entry::Number(number) => number.to_string(),
            Entry::Flag(flag) => flag.to_string(),
            Entry::Nothing | Entry::Document => "null".to_owned(),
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
        body: Some(body.into_bytes().into()),
        credentials: Credentials::SameOrigin,
        redirect: Redirect::Error,
        keepalive: true,
        destination: Destination::Report,
        mode: if kind == "application/csp-report" { Mode::NoCors } else { Mode::Cors },
        referrer: referrer.cloned(),
        place: Some(cx.window().view.place()),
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

/// The document, or what almost became one, that reports are about.
#[derive(Clone, Copy)]
pub struct Subject<'a> {
    pub policies: &'a Policies,
    pub url: &'a Url,
    /// The address that its requests come from.
    pub client: &'a Url,
    pub referrer: Option<&'a Url>,
}

/// Lets the server know of something, if it named an endpoint:
/// <https://w3c.github.io/reporting/#queue-report>
pub fn send(cx: &mut Cx, subject: Subject<'_>, kind: &str, endpoint: Option<&str>, entries: &Entries) {
    let Subject { policies, url, client, referrer } = subject;
    let endpoint = endpoint.and_then(|name| policies.endpoint(name)).and_then(|path| client.join(&path).ok());
    if let Some(target) = endpoint {
        let body = format!(
            "[{{\"type\":{},\"age\":0,\"url\":{},\"user_agent\":{},\"body\":{}}}]",
            quote(kind),
            quote(&place(url)),
            quote(spook_net::USER_AGENT),
            to_json(entries)
        );
        post(cx, target, client, referrer, "application/reports+json", body);
    }
}

/// Lets everyone know what a policy other than CSP did not allow.
pub fn publish(cx: &mut Cx, info: &DocumentInfo, report: spook_net::policies::Report) {
    let url = info.url.borrow().clone();
    let (kind, entries) = send_all(cx, info, report);
    tell(cx, &url, kind, entries);
}

/// Lets servers know which script a document got, if its policies ask for that.
/// An answer that says that something is wrong counts as well, but not a failure
/// to get any. Observers do not hear of it:
/// <https://w3c.github.io/webappsec-csp/#report-hash>
pub fn script_came(cx: &mut Cx, info: &DocumentInfo, url: &Url, response: &Response) {
    if cx.world.is_worker() {
        return;
    }
    let is_readable = !matches!(response.kind, ResponseKind::Opaque | ResponseKind::OpaqueRedirect);
    // The address is what was asked for, as redirects are not for pages to see.
    for report in info.policies().script_hashes(url, is_readable.then_some(&response.body[..])) {
        send_all(cx, info, report);
    }
}

/// Sends a report to its endpoints. Returns what observers may get.
fn send_all(cx: &mut Cx, info: &DocumentInfo, report: spook_net::policies::Report) -> (Name, Entries) {
    let (policies, client, url) = (info.policies(), info.client(), info.url.borrow().clone());
    let mut entries = report.entries;
    for (_, entry) in entries.iter_mut().filter(|(_, entry)| *entry == Entry::Document) {
        *entry = Entry::Text(spook_net::policies::reported(&url));
    }
    let subject = Subject { policies: &policies, url: &url, client: &client, referrer: Some(&client) };
    for endpoint in &report.endpoints {
        send(cx, subject, &report.kind, Some(endpoint), &entries);
    }
    (report.kind, entries)
}

/// Makes up a report, for tests of pages:
/// <https://w3c.github.io/reporting/#generate-test-report-command>
pub fn test(world: &Rc<World>, vm: &mut Vm, message: &str) {
    world.clone().task(vm, |cx| {
        let info = cx.world.info(cx.window().document.get());
        let entries = vec![("message", Entry::Text(message.to_owned()))];
        let report = spook_net::policies::Report::new("test", vec!["default".to_owned()], entries);
        publish(cx, &info, report);
    });
}

/// Lets observers know of something.
pub fn tell(cx: &mut Cx, url: &Url, kind: impl Into<Name>, entries: Entries) {
    let window = cx.window();
    let report = Report { kind: kind.into(), url: place(url), entries: Rc::new(entries) };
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
    if observer.types.as_ref().is_some_and(|types| !types.iter().any(|kind| *kind == report.kind)) {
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

/// Scripts get plain objects.
fn objects(cx: &mut Cx, records: Vec<Report>) -> JsResult {
    let mut objects = Vec::new();
    for report in records {
        let body = cx.vm.new_object();
        // Dictionaries have their members in this order.
        let mut entries: Vec<_> = report.entries.iter().collect();
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        for (name, entry) in entries {
            let value = match entry {
                Entry::Text(text) => cx.vm.new_string(text),
                Entry::Number(number) => (*number).into(),
                Entry::Flag(flag) => (*flag).into(),
                Entry::Nothing | Entry::Document => Value::Null,
            };
            cx.put(body, name, value);
        }
        let object = cx.vm.new_object();
        let (kind, url) = (cx.vm.new_string(&report.kind), cx.vm.new_string(&report.url));
        cx.put(object, "body", body.into());
        cx.put(object, "type", kind);
        cx.put(object, "url", url);
        objects.push(object.into());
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
