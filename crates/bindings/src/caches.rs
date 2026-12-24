//! `caches`: <https://w3c.github.io/ServiceWorker/#cache-objects>

use crate::dom::abort;
use crate::fetch::request::{self, RequestState};
use crate::fetch::response::{self, ResponseState};
use crate::fetch::{body, to_request};
use crate::indexed_db::names;
use crate::jobs;
use crate::webidl::Member::Async;
use crate::webidl::{Cx, Interface, State, interface};
use spook_databases::{Error as Problem, Name};
use spook_js::{Error, JsResult, ObjectId, Value};
use spook_storage::{Answer, Asked, Cache, Kept, Origin, Query, Refusal, Store};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use url::Url;

struct Opened {
    cache: Arc<Cache>,
    /// Whose it is.
    key: String,
}

impl State for Opened {}

/// The caches of this window's origin, by its storage key.
fn origin(cx: &mut Cx) -> JsResult<(String, Arc<Origin<Store>>)> {
    let window = cx.window();
    match window.storage_key() {
        Some(key) => {
            let origin = window.view.stores().caches.origin(&key);
            Ok((key, origin))
        }
        None => cx.throw("SecurityError", "This document has no origin to store anything for"),
    }
}

/// A promise for what `make` makes of the result of `work`, which happens in the
/// thread of what is stored.
pub fn ask<S: Kept, T: Send + 'static>(
    cx: &mut Cx,
    origin: &Arc<Origin<S>>,
    work: impl FnOnce(&mut S) -> Result<T, Problem> + Send + 'static,
    make: impl FnOnce(&mut Cx, T) -> JsResult + 'static,
) -> JsResult {
    let promise = cx.vm.new_host_promise().into();
    settle_with(cx, promise, origin, work, make);
    Ok(promise)
}

/// The same for a promise that there is already.
pub fn settle_with<S: Kept, T: Send + 'static>(
    cx: &mut Cx,
    promise: Value,
    origin: &Arc<Origin<S>>,
    work: impl FnOnce(&mut S) -> Result<T, Problem> + Send + 'static,
    make: impl FnOnce(&mut Cx, T) -> JsResult + 'static,
) {
    let tell = jobs::expect(cx, vec![promise], |cx, values, result: Result<T, String>| {
        let result = match result {
            Ok(result) => make(cx, result),
            Err(problem) => cx.throw("UnknownError", &problem),
        };
        body::settle(cx, values[0], result);
    });
    origin.run(move |store| {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(store)));
        tell(match result {
            Ok(result) => result.map_err(|problem| problem.to_string()),
            Err(_) => Err("The browser failed at this".to_owned()),
        });
    });
}

/// What to look for, or nothing if no request like this can be in a cache.
fn query(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<Option<Query>> {
    let mut query = Query {
        asked: Asked::default(),
        ignores_method: cx.member_bool(options, "ignoreMethod")?,
        ignores_search: cx.member_bool(options, "ignoreSearch")?,
        ignores_vary: cx.member_bool(options, "ignoreVary")?,
    };
    let input = cx.arg(0);
    query.asked = match cx.state_of::<RequestState>(input) {
        Some(request) => request.asked(cx),
        None => {
            let url = request::address(cx, input)?.to_string();
            Asked { method: "GET".to_owned(), url, ..Asked::default() }
        }
    };
    Ok(Some(query).filter(|query| query.ignores_method || query.asked.method == "GET"))
}

/// What a method of a cache looks for: everything without an argument.
enum Wanted {
    All,
    Nothing,
    Only(Query),
}

fn wanted(cx: &mut Cx) -> JsResult<Wanted> {
    let options = cx.dict(1)?;
    if !cx.has(0) {
        return Ok(Wanted::All);
    }
    Ok(query(cx, options)?.map_or(Wanted::Nothing, Wanted::Only))
}

fn frozen<T>(cx: &mut Cx, items: Vec<T>, make: impl Fn(&mut Cx, T) -> JsResult) -> JsResult {
    let items = items.into_iter().map(|item| make(cx, item)).collect::<JsResult<Vec<_>>>()?;
    let array = cx.vm.new_array(items);
    cx.freeze(array)?;
    Ok(array.into())
}

/// A list of what a cache has.
fn list(cx: &mut Cx, with_bodies: bool, make: fn(&mut Cx, (Asked, Answer)) -> JsResult) -> JsResult {
    let own = cx.state::<Opened>()?;
    let wanted = wanted(cx)?;
    let id = own.cache.id;
    let work = move |store: &mut Store| match wanted {
        Wanted::Nothing => Ok(Vec::new()),
        Wanted::All => store.find(id, None, usize::MAX, with_bodies),
        Wanted::Only(query) => store.find(id, Some(&query), usize::MAX, with_bodies),
    };
    ask(cx, &own.cache.origin, work, move |cx, found| frozen(cx, found, make))
}

fn response_or_nothing(cx: &mut Cx, answer: Option<Answer>) -> JsResult {
    answer.map_or(Ok(Value::Undefined), |answer| to_object(cx, answer))
}

/// A stored response, if it still may be used, as other policies may count now
/// than when it was stored.
fn to_object(cx: &mut Cx, answer: Answer) -> JsResult {
    if let Some(url) = Url::parse(&answer.url).ok().filter(|_| answer.is_hidden()) {
        let policies = cx.world.info(cx.window().document.get()).policies();
        if !spook_net::may_use(&policies, &cx.window().origin, &url, &answer.headers, answer.is_anonymous) {
            return cx.type_error("The response does not allow this page to use it");
        }
    }
    response::object(cx, answer)
}

/// A request that can be stored: <https://w3c.github.io/ServiceWorker/#cache-put>
fn storable(cx: &mut Cx, request: &RequestState) -> JsResult<()> {
    if !matches!(request.url.scheme(), "http" | "https") {
        return cx.type_error("Only requests over HTTP can be stored");
    }
    if request.method != "GET" {
        return cx.type_error("Only requests with the method GET can be stored");
    }
    Ok(())
}

/// Why a response cannot be stored, if so. Of those that scripts may not see
/// this must not tell anything.
fn obstacle(answer: &Answer) -> Option<&'static str> {
    if answer.is_hidden() {
        return None;
    }
    if answer.status == 206 {
        return Some("A part of a response cannot be stored");
    }
    let vary = answer.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("vary"));
    let is_everything = vary.flat_map(|(_, value)| value.split(',')).any(|name| name.trim() == "*");
    is_everything.then_some("The response is different every time, as its header Vary says")
}

/// Stores all of these or none.
fn store(cx: &mut Cx, promise: Value, own: &Opened, items: Vec<(Asked, Answer)>) {
    let (cache, most) = (own.cache.clone(), cx.view().stores().most_for_caches(&own.key));
    let origin = cache.origin.clone();
    settle_with(
        cx,
        promise,
        &origin,
        move |store| store.put(cache.id, &items, most),
        |cx, result| match result {
            Ok(()) => Ok(Value::Undefined),
            Err(Refusal::Quota) => cx.throw("QuotaExceededError", "There is no more room"),
            Err(Refusal::Twice) => cx.throw("InvalidStateError", "Two of the requests are the same"),
            Err(Refusal::Gone) => cx.throw("InvalidStateError", "This cache was cleared"),
        },
    );
}

fn put(cx: &mut Cx) -> JsResult {
    let own = cx.state::<Opened>()?;
    let (input, given) = (cx.arg(0), cx.arg(1));
    let Some(response) = cx.state_of::<ResponseState>(given) else {
        return cx.type_error("The second argument is not a Response");
    };
    let request = match cx.state_of::<RequestState>(input) {
        Some(request) => request,
        None => Rc::new(request::from_input(cx, input, Value::Undefined)?),
    };
    storable(cx, &request)?;
    let (asked, mut answer) = (request.asked(cx), response.answer(cx));
    if let Some(problem) = obstacle(&answer) {
        return cx.type_error(problem);
    }
    response.body.check_usable(cx)?;
    let promise = cx.vm.new_host_promise().into();
    let content = response.content(cx)?;
    if content.is_none() {
        store(cx, promise, &own, vec![(asked, answer)]);
        return Ok(promise);
    }
    content.read(cx, vec![promise, given], move |cx, values, bytes| match bytes {
        Ok(bytes) => {
            answer.body = Some(bytes.into());
            store(cx, values[0], &own, vec![(asked, answer)]);
        }
        Err(reason) => body::settle(cx, values[0], Err(Error::Exception(reason))),
    })?;
    Ok(promise)
}

/// Requests of `addAll` that are on their way.
struct Adding {
    sent: Vec<u64>,
    items: Vec<(Asked, Option<Answer>)>,
    is_over: bool,
}

/// Ends all requests as one failed.
fn give_up(cx: &mut Cx, adding: &RefCell<Adding>, promise: Value, error: Error) {
    let sent = {
        let mut adding = adding.borrow_mut();
        if std::mem::replace(&mut adding.is_over, true) {
            return;
        }
        std::mem::take(&mut adding.sent)
    };
    sent.into_iter().for_each(|id| cx.world.cancel(id));
    body::settle(cx, promise, Err(error));
}

/// <https://w3c.github.io/ServiceWorker/#cache-addAll>
fn add_all(cx: &mut Cx, inputs: Vec<Value>) -> JsResult {
    let own = cx.state::<Opened>()?;
    for input in &inputs {
        if let Some(request) = cx.state_of::<RequestState>(*input) {
            storable(cx, &request)?;
        }
    }
    let mut requests = Vec::new();
    for input in inputs {
        let request = request::from_input(cx, input, Value::Undefined)?;
        // Nothing else keeps these until all of them are sent.
        cx.hold(&[request.headers, request.signal]);
        storable(cx, &request)?;
        requests.push(request);
    }
    let promise: Value = cx.vm.new_host_promise().into();
    if let Some(reason) = requests.iter().find_map(|request| abort::reason(cx, request.signal)) {
        body::settle(cx, promise, Err(Error::Exception(reason)));
        return Ok(promise);
    }
    if requests.is_empty() {
        store(cx, promise, &own, Vec::new());
        return Ok(promise);
    }
    let items = requests.iter().map(|request| (request.asked(cx), None)).collect();
    let adding = Rc::new(RefCell::new(Adding { sent: Vec::new(), items, is_over: false }));
    for (at, request) in requests.iter().enumerate() {
        let (own, adding, state) = (own.clone(), adding.clone(), adding.clone());
        abort::on_abort(cx, request.signal, vec![promise, request.signal], move |cx, values| {
            let reason = abort::reason(cx, values[1]).unwrap_or_default();
            give_up(cx, &state, values[0], Error::Exception(reason));
        });
        let sent = to_request(cx, request);
        let state = adding.clone();
        let id = cx.request(sent, vec![promise, request.signal], false, move |cx, values, result| {
            arrived(
                cx,
                &own,
                &adding,
                values[0],
                at,
                result.map(|response| response::answer(response, "GET")),
            );
        });
        state.borrow_mut().sent.push(id);
    }
    Ok(promise)
}

fn arrived(
    cx: &mut Cx,
    own: &Opened,
    adding: &RefCell<Adding>,
    promise: Value,
    at: usize,
    result: Result<Answer, String>,
) {
    if adding.borrow().is_over {
        return;
    }
    let problem = match &result {
        Err(reason) => Some(format!("Failed to fetch: {reason}")),
        // Whether those worked must stay unknown.
        Ok(answer) if answer.is_hidden() => Some("The response is of another origin".to_owned()),
        Ok(answer) if !(200..300).contains(&answer.status) => {
            Some(format!("The response has the status {}", answer.status))
        }
        Ok(answer) => obstacle(answer).map(str::to_owned),
    };
    if let Some(problem) = problem {
        if let Err(error) = cx.type_error::<()>(&problem) {
            give_up(cx, adding, promise, error);
        }
        return;
    }
    let items = {
        let mut adding = adding.borrow_mut();
        adding.items[at].1 = result.ok();
        if adding.items.iter().any(|(_, answer)| answer.is_none()) {
            return;
        }
        adding.is_over = true;
        std::mem::take(&mut adding.items)
    };
    let items = items.into_iter().filter_map(|(asked, answer)| Some((asked, answer?))).collect();
    store(cx, promise, own, items);
}

pub const CACHE: Interface = interface("Cache").everywhere().secure().members(&[
    Async("match", 1, |cx| {
        let own = cx.state::<Opened>()?;
        let options = cx.dict(1)?;
        let (query, id) = (query(cx, options)?, own.cache.id);
        let work = move |store: &mut Store| match query {
            Some(query) => Ok(store.find(id, Some(&query), 1, true)?.pop().map(|(_, answer)| answer)),
            None => Ok(None),
        };
        ask(cx, &own.cache.origin, work, response_or_nothing)
    }),
    Async("matchAll", 0, |cx| list(cx, true, |cx, (_, answer)| to_object(cx, answer))),
    Async("add", 1, |cx| add_all(cx, vec![cx.arg(0)])),
    Async("addAll", 1, |cx| {
        let inputs = cx.vm.values_of(cx.arg(0))?;
        add_all(cx, inputs)
    }),
    Async("put", 2, put),
    Async("delete", 1, |cx| {
        let own = cx.state::<Opened>()?;
        let options = cx.dict(1)?;
        let (query, id) = (query(cx, options)?, own.cache.id);
        let work = move |store: &mut Store| match query {
            Some(query) => store.remove_matching(id, &query),
            None => Ok(false),
        };
        ask(cx, &own.cache.origin, work, |_, removed| Ok(removed.into()))
    }),
    Async("keys", 0, |cx| list(cx, false, |cx, (asked, _)| request::object(cx, asked))),
]);

/// The name in the first argument.
fn name(cx: &mut Cx) -> JsResult<Name> {
    names::units(cx, cx.arg(0))
}

pub const CACHE_STORAGE: Interface = interface("CacheStorage").everywhere().secure().members(&[
    Async("match", 1, |cx| {
        let options = cx.dict(1)?;
        let name = cx.member(options, "cacheName")?;
        let name = name.map(|name| names::units(cx, name)).transpose()?;
        let (query, (_, origin)) = (query(cx, options)?, origin(cx)?);
        let work = move |store: &mut Store| match query {
            Some(query) => store.find_anywhere(name.as_ref(), &query),
            None => Ok(None),
        };
        ask(cx, &origin, work, response_or_nothing)
    }),
    Async("has", 1, |cx| {
        let (name, (_, origin)) = (name(cx)?, origin(cx)?);
        let work = move |store: &mut Store| Ok(store.names()?.iter().any(|(_, known)| *known == name));
        ask(cx, &origin, work, |_, found| Ok(found.into()))
    }),
    Async("open", 1, |cx| {
        let (name, (key, origin)) = (name(cx)?, origin(cx)?);
        let own = origin.clone();
        // Also gives the cache back if nobody is there any more to get it.
        let work = move |store: &mut Store| Ok(Cache { id: store.open(&name)?, origin: own });
        ask(cx, &origin, work, |cx, cache| cx.create("Cache", Opened { cache: Arc::new(cache), key }))
    }),
    Async("delete", 1, |cx| {
        let (name, (_, origin)) = (name(cx)?, origin(cx)?);
        ask(cx, &origin, move |store| store.delete(&name), |_, removed| Ok(removed.into()))
    }),
    Async("keys", 0, |cx| {
        let origin = origin(cx)?.1;
        ask(cx, &origin, Store::names, |cx, found| {
            let names = found.iter().map(|(_, name)| names::text(cx, name)).collect();
            Ok(cx.vm.new_array(names).into())
        })
    }),
]);

/// `caches`
pub fn storage(cx: &mut Cx) -> JsResult {
    cx.cached("caches", |cx| cx.create("CacheStorage", ()))
}
