//! Requests that a worker does not want to be asked for:
//! <https://w3c.github.io/ServiceWorker/#dom-installevent-addroutes>

use super::global::{extended, service};
use super::{Asked, Inside};
use crate::embedder::{Destination, Request};
use crate::fetch::headers::{is_forbidden_method, is_token};
use crate::fetch::request::normal_method;
use crate::fetch::response::from_answer;
use crate::indexed_db::names;
use crate::url_pattern::{self, UrlPattern};
use crate::webidl::Cx;
use spook_databases::Name;
use spook_js::{JsResult, ObjectId, Value};
use spook_net::{Reply, Routed};
use spook_storage::{List, Query};
use std::sync::Arc;
use std::time::Instant;

/// How many conditions all routes of a worker may have.
const MOST: usize = 1023;
/// How many of them may be inside of each other.
const DEEPEST: usize = 10;
/// How long all patterns may take for a request, in the checks of
/// [`UrlPattern::matches`].
const PATIENCE: u32 = 64;

#[derive(Clone, Debug)]
pub struct Route {
    condition: Condition,
    pub source: Source,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Network,
    FetchEvent,
    /// Whichever has something first.
    Race,
    /// The cache with this name, or any.
    Cache(Option<Name>),
}

#[derive(Clone, Debug)]
enum Condition {
    Any(Vec<Condition>),
    Not(Box<Condition>),
    All(Vec<Test>),
}

#[derive(Clone, Debug)]
enum Test {
    Url(Arc<UrlPattern>),
    Method(String),
    Mode(String),
    Destination(String),
    /// Whether the worker has to run.
    Running(bool),
}

const MODES: [&str; 4] = ["cors", "navigate", "no-cors", "same-origin"];
const RUNNING: &str = "running";
const NOT_RUNNING: &str = "not-running";

impl Source {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::FetchEvent => "fetch-event",
            Self::Race => "race-network-and-fetch-handler",
            Self::Cache(_) => "cache",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        [Self::Network, Self::FetchEvent, Self::Race, Self::Cache(None)]
            .into_iter()
            .find(|source| source.name() == name)
    }
}

/// Who answers a request, if any route is for it.
pub fn find(routes: &[Route], request: &Request, is_running: bool) -> Option<Source> {
    let mut patience = PATIENCE;
    let mut fits = |route: &&Route| route.condition.holds(request, is_running, &mut patience);
    routes.iter().find(|route| fits(route)).map(|route| route.source.clone())
}

impl Condition {
    fn holds(&self, request: &Request, is_running: bool, patience: &mut u32) -> bool {
        match self {
            Self::Any(inner) => inner.iter().any(|one| one.holds(request, is_running, patience)),
            Self::Not(inner) => !inner.holds(request, is_running, patience),
            Self::All(tests) => tests.iter().all(|test| match test {
                Test::Url(pattern) => pattern.matches(&request.url, patience),
                Test::Method(method) => request.method == *method,
                Test::Mode(mode) => request.mode.name() == mode,
                Test::Destination(destination) => request.destination.name() == destination,
                Test::Running(running) => is_running == *running,
            }),
        }
    }

    fn count(&self) -> usize {
        1 + match self {
            Self::Any(inner) => inner.iter().map(Self::count).sum(),
            Self::Not(inner) => inner.count(),
            Self::All(_) => 0,
        }
    }
}

// What scripts give.

/// `event.addRoutes(rules)`
pub fn add(cx: &mut Cx) -> JsResult {
    let given = cx.arg(0);
    let Value::Object(object) = given else { return cx.type_error("The routes are no object") };
    let is_list = !cx.vm.iterator_method(given)?.is_undefined();
    let rules = if is_list { cx.vm.values_of(given)? } else { vec![object.into()] };
    cx.hold(&rules);
    let is_over = extended(cx)?.is_none();
    let world = cx.world.clone();
    let Some(own) = service(&world).filter(|_| !is_over) else {
        return cx.throw("InvalidStateError", "The event is over, or was made by a script");
    };
    let (base, listens) = {
        let inside = own.all.inside();
        let worker = inside.life.workers.get(&own.id);
        worker.map(|worker| (worker.script.url.clone(), worker.events.contains("fetch"))).unzip()
    };
    let Some(base) = base else { return cx.throw("InvalidStateError", "The worker is gone") };
    let mut routes = Vec::new();
    for rule in rules {
        let Value::Object(rule) = rule else { return cx.type_error("A route is no object") };
        let Some(Value::Object(condition)) = cx.member(Some(rule), "condition")? else {
            return cx.type_error("A route has no condition");
        };
        let condition = read_condition(cx, condition, &base, DEEPEST)?;
        let source = read_source(cx, rule)?;
        if matches!(source, Source::FetchEvent | Source::Race) && listens != Some(true) {
            return cx.type_error("A route leads to the event fetch, but nothing listens to that");
        }
        routes.push(Route { condition, source });
    }
    let is_fine = own.all.change(|inside| {
        let Some(worker) = inside.life.workers.get_mut(&own.id) else { return true };
        let count: usize = worker.routes.iter().chain(&routes).map(|route| route.condition.count()).sum();
        if count <= MOST {
            worker.routes.append(&mut routes);
        }
        count <= MOST
    });
    if is_fine { Ok(Value::Undefined) } else { cx.type_error("These are too many conditions") }
}

fn read_source(cx: &mut Cx, rule: ObjectId) -> JsResult<Source> {
    match cx.member(Some(rule), "source")? {
        None => cx.type_error("A route has no source"),
        Some(Value::Object(source)) => match cx.member(Some(source), "cacheName")? {
            Some(name) => Ok(Source::Cache(Some(names::units(cx, name)?))),
            None => cx.type_error("The source of a route has no name"),
        },
        Some(name) => {
            let name = cx.text(name)?;
            match Source::from_name(&name) {
                Some(source) => Ok(source),
                None => cx.type_error(&format!("'{name}' is no source of a route")),
            }
        }
    }
}

/// `depth` is how many may be inside of each other from here on.
fn read_condition(cx: &mut Cx, from: ObjectId, base: &url::Url, depth: usize) -> JsResult<Condition> {
    let Some(depth) = depth.checked_sub(1) else {
        return cx.type_error("The conditions are too deep inside of each other");
    };
    let from = Some(from);
    let mut tests = Vec::new();
    if let Some(pattern) = cx.member(from, "urlPattern")? {
        let pattern = url_pattern::compatible(cx, pattern, base)?;
        // Those can take forever.
        if pattern.has_regexp() {
            return cx.type_error("Patterns of routes cannot have regular expressions");
        }
        tests.push(Test::Url(pattern));
    }
    if let Some(method) = cx.member_string(from, "requestMethod")? {
        if !is_token(&method) || is_forbidden_method(&method) {
            return cx.type_error("The method is not valid");
        }
        tests.push(Test::Method(normal_method(method)));
    }
    if let Some(mode) = cx.member_string(from, "requestMode")? {
        if !MODES.contains(&mode.as_str()) {
            return cx.type_error(&format!("'{mode}' is no mode of requests"));
        }
        tests.push(Test::Mode(mode));
    }
    if let Some(destination) = cx.member_string(from, "requestDestination")? {
        if !Destination::ALL.iter().any(|known| known.name() == destination) {
            return cx.type_error(&format!("'{destination}' is no destination of requests"));
        }
        tests.push(Test::Destination(destination));
    }
    if let Some(status) = cx.member_string(from, "runningStatus")? {
        if !matches!(status.as_str(), RUNNING | NOT_RUNNING) {
            return cx.type_error(&format!("'{status}' is no status of workers"));
        }
        tests.push(Test::Running(status == RUNNING));
    }
    let inner = |cx: &mut Cx, value: Value| match value {
        Value::Object(object) => read_condition(cx, object, base, depth),
        _ => cx.type_error("A condition is no object"),
    };
    let any = match cx.member(from, "or")? {
        Some(list) if list.is_object() => {
            let list = cx.vm.values_of(list)?;
            cx.hold(&list);
            Some(list.into_iter().map(|value| inner(cx, value)).collect::<JsResult<Vec<_>>>()?)
        }
        Some(_) => return cx.type_error("The conditions in 'or' are no list"),
        None => None,
    };
    let not = cx.member(from, "not")?.map(|value| inner(cx, value)).transpose()?;
    match (tests.is_empty(), any, not) {
        (false, None, None) => Ok(Condition::All(tests)),
        (true, Some(any), None) => Ok(Condition::Any(any)),
        (true, None, Some(not)) => Ok(Condition::Not(not.into())),
        (true, None, None) => cx.type_error("A condition is empty"),
        _ => cx.type_error("'or' and 'not' cannot be next to other conditions"),
    }
}

// Requests.

/// Answers with what is in a cache, or leaves it to the network. The worker does
/// not have to run for this.
pub fn look_up(inside: &Inside, key: &str, name: Option<Name>, asked: Asked) {
    let Asked { request, reply, .. } = asked;
    let Some(setting) = inside.settings.get(key).filter(|_| request.method == "GET") else {
        return reply.nobody();
    };
    let query = Query {
        asked: spook_storage::Asked {
            method: request.method,
            url: request.url.to_string(),
            headers: request.headers,
            others: List::new(),
        },
        ..Query::default()
    };
    let space = setting.space;
    setting.home.stores.caches.origin(key).run(move |store| {
        let Ok(Some(answer)) = store.find_anywhere(name.as_ref(), &query) else { return reply.nobody() };
        let mut response = from_answer(answer, &request.url);
        response.space = space;
        let body = std::mem::take(&mut response.body);
        let writer = reply.answer(response);
        writer.push(body);
        writer.end();
    });
}

/// Remembers for the page how a request was routed.
pub fn note(reply: Reply, source: Option<&Source>, began: Instant) -> Reply {
    let is_cache = matches!(source, Some(Source::Cache(_)));
    let matched = source.map_or("", Source::name);
    reply.routed(Routed { matched, used: "", began, looked_up: is_cache.then(Instant::now) })
}

// Keeping them. Everything is a list of names and values, in which what belongs
// to something follows it.

pub fn write(routes: &[Route]) -> List {
    let mut out = List::new();
    for Route { condition, source } in routes {
        match source {
            Source::Cache(Some(name)) => {
                let units: Vec<String> = name.iter().map(|unit| format!("{unit:x}")).collect();
                put(&mut out, "cache", units.join(" "));
            }
            source => put(&mut out, "source", source.name()),
        }
        condition.write(&mut out);
    }
    out
}

fn put(out: &mut List, name: &str, value: impl Into<String>) {
    out.push((name.to_owned(), value.into()));
}

/// None if this is not what [`write`] wrote.
pub fn read(list: List) -> Option<Vec<Route>> {
    let mut from = list.into_iter().peekable();
    let mut routes = Vec::new();
    while let Some((name, value)) = from.next() {
        let units = || value.split(' ').filter(|unit| !unit.is_empty());
        let source = match name.as_str() {
            "source" => Source::from_name(&value)?,
            "cache" => {
                let name = units().map(|unit| u16::from_str_radix(unit, 16).ok());
                Source::Cache(Some(name.collect::<Option<_>>()?))
            }
            _ => return None,
        };
        routes.push(Route { condition: Condition::read(&mut from, DEEPEST)?, source });
    }
    Some(routes)
}

impl Condition {
    fn write(&self, out: &mut List) {
        match self {
            Self::Any(inner) => {
                put(out, "or", inner.len().to_string());
                inner.iter().for_each(|one| one.write(out));
            }
            Self::Not(inner) => {
                put(out, "not", "");
                inner.write(out);
            }
            Self::All(tests) => {
                put(out, "all", tests.len().to_string());
                for test in tests {
                    match test {
                        Test::Url(pattern) => pattern.write(out),
                        Test::Method(method) => put(out, "method", method),
                        Test::Mode(mode) => put(out, "mode", mode),
                        Test::Destination(destination) => put(out, "destination", destination),
                        Test::Running(running) => put(out, "running", running.to_string()),
                    }
                }
            }
        }
    }

    fn read(from: &mut impl Iterator<Item = (String, String)>, depth: usize) -> Option<Self> {
        let depth = depth.checked_sub(1)?;
        let (name, value) = from.next()?;
        Some(match name.as_str() {
            "or" => {
                let count: usize = value.parse().ok()?;
                Self::Any((0..count).map(|_| Self::read(from, depth)).collect::<Option<_>>()?)
            }
            "not" => Self::Not(Self::read(from, depth)?.into()),
            "all" => {
                let count: usize = value.parse().ok()?;
                let tests = (0..count).map(|_| {
                    let (name, value) = from.next()?;
                    Some(match name.as_str() {
                        "method" => Test::Method(value),
                        "mode" => Test::Mode(value),
                        "destination" => Test::Destination(value),
                        "running" => Test::Running(value == "true"),
                        _ => Test::Url(UrlPattern::read((name, value), from)?.into()),
                    })
                });
                Self::All(tests.collect::<Option<_>>()?)
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    #[test]
    fn routes_come_back_and_match() {
        let pattern = |text: &str| {
            let pattern = UrlPattern::parse(text, Some("https://a.example/sw.js"), false).unwrap();
            Condition::All(vec![Test::Url(pattern.into()), Test::Method("GET".to_owned())])
        };
        let name = |name: &str| Some(name.encode_utf16().collect());
        let not = Condition::Not(Condition::All(vec![Test::Running(true)]).into());
        let all = vec![
            Route { condition: pattern("/a/*.png?x=:id"), source: Source::Cache(name("é 1")) },
            Route {
                condition: Condition::Any(vec![pattern("/b/:name"), pattern("/c#\\#x")]),
                source: Source::Race,
            },
            Route { condition: not, source: Source::Network },
        ];
        let again = read(write(&all)).unwrap();
        assert_eq!(write(&again), write(&all));
        for routes in [all, again] {
            let find = |url: &str, is_running| {
                let url = Url::parse("https://a.example/").unwrap().join(url).unwrap();
                find(&routes, &Request::get(url.clone(), url), is_running)
            };
            assert_eq!(find("/a/b/c.png?x=2", true), Some(Source::Cache(name("é 1"))));
            assert_eq!(find("/a/b/c.png", true), None);
            assert_eq!(find("/b/c", true), Some(Source::Race));
            assert_eq!(find("/c##x", true), Some(Source::Race));
            assert_eq!(find("https://b.example/b/c", true), None);
            assert_eq!(find("/b/c/d", false), Some(Source::Network));
        }
        // Half of them are none.
        let list = write(&read(write(&[])).unwrap());
        assert!(list.is_empty());
        assert!(read(vec![("source".to_owned(), "network".to_owned())]).is_none());
    }
}
