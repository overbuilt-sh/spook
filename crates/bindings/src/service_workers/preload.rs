//! Asking the server for a page while the worker for it still starts:
//! <https://w3c.github.io/ServiceWorker/#navigation-preload-manager>

use super::container::{self, Registration};
use super::lifecycle::NavigationPreload;
use crate::embedder::{Loader, Request};
use crate::fetch::{body, headers, response};
use crate::post::lock;
use crate::streams::resolved;
use crate::webidl::Member::Async;
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use spook_net::{Control, Event, Files, Load, Loading, Redirect};
use std::sync::{Arc, Mutex};

type Tell = Box<dyn FnMut(Event) + Send>;

enum Arrived {
    /// What nobody took yet.
    Kept(Vec<Event>),
    Told(Tell),
}

/// An answer that was asked for ahead. Dropping this stops it.
pub struct Preload {
    arrived: Arc<Mutex<Arrived>>,
    pub load: Load,
    loading: Option<Loading>,
}

impl Preload {
    /// Asks for the same page that the worker is asked for.
    pub fn start(loader: &dyn Loader, request: &Request, header: &str) -> Self {
        let mut request = request.clone();
        request.headers.push(("Service-Worker-Navigation-Preload".to_owned(), header.to_owned()));
        request.controller = Control::Nobody;
        request.redirect = Redirect::Manual;
        request.files = Files::Never;
        request.initiator = "navigation";
        let arrived = Arc::new(Mutex::new(Arrived::Kept(Vec::new())));
        let (load, own) = (Load::start(&request), arrived.clone());
        let tell = move |event| match &mut *lock(&own) {
            Arrived::Kept(events) => events.push(event),
            Arrived::Told(tell) => tell(event),
        };
        Self { arrived, load, loading: loader.stream(request, Box::new(tell)) }
    }

    /// Passes everything on, also what came until now.
    fn listen(self, mut tell: Tell) -> Option<Loading> {
        let mut arrived = lock(&self.arrived);
        if let Arrived::Kept(events) = &mut *arrived {
            events.drain(..).for_each(&mut tell);
        }
        *arrived = Arrived::Told(tell);
        drop(arrived);
        self.loading
    }
}

/// A promise for the answer, and the number of what loads it.
pub fn promise(cx: &mut Cx, preload: Option<Preload>) -> (Value, Option<u64>) {
    let Some(preload) = preload else { return (resolved(cx, Value::Undefined), None) };
    let promise = cx.vm.new_host_promise();
    // It is no mistake to leave the answer alone.
    cx.vm.set_handled(promise);
    let promise = Value::from(promise);
    let load = preload.load.clone();
    let id = cx.hear_stream(
        load,
        vec![promise],
        |tell| preload.listen(tell),
        |cx, values, result| {
            let made = match result {
                Ok((response, body)) => response::arriving(cx, response, "GET", body),
                Err(reason) => cx.type_error(&format!("The page could not be loaded: {reason}")),
            };
            body::settle(cx, values[0], made);
        },
    );
    (promise, Some(id))
}

struct Manager(Value);

impl State for Manager {
    fn trace(&self, tracer: &mut spook_js::Tracer) {
        tracer.value(self.0);
    }
}

/// `registration.navigationPreload`
pub fn manager(cx: &mut Cx) -> JsResult {
    let own = cx.this;
    cx.create("NavigationPreloadManager", Manager(own))
}

/// Changes the settings, and returns a promise.
fn change(cx: &mut Cx, change: impl FnOnce(&mut NavigationPreload)) -> JsResult {
    let done = with(cx, |own, is_active| {
        if is_active {
            change(own);
        }
        is_active
    })?;
    if done == Some(true) {
        Ok(Value::Undefined)
    } else {
        cx.throw("InvalidStateError", "The registration has no active worker")
    }
}

/// Calls `look` with the settings and whether there is an active worker, unless
/// the registration is gone.
fn with<T>(cx: &mut Cx, look: impl FnOnce(&mut NavigationPreload, bool) -> T) -> JsResult<Option<T>> {
    let own = cx.state::<Manager>()?.0;
    let Some(id) = cx.state_of::<Registration>(own).map(|own| own.id) else { return Ok(None) };
    let (_, all) = container::all(cx)?;
    Ok(all.with_preload(id, look))
}

pub const MANAGER: Interface = interface("NavigationPreloadManager").everywhere().secure().members(&[
    Async("enable", 0, |cx| change(cx, |own| own.is_enabled = true)),
    Async("disable", 0, |cx| change(cx, |own| own.is_enabled = false)),
    Async("setHeaderValue", 1, |cx| {
        let value = cx.string(0)?;
        if !headers::is_value(&value) {
            return cx.type_error("This cannot be the value of a header");
        }
        change(cx, |own| own.header = value)
    }),
    Async("getState", 0, |cx| {
        let NavigationPreload { is_enabled, header } = with(cx, |own, _| own.clone())?.unwrap_or_default();
        let (state, header) = (cx.vm.new_object(), cx.vm.new_string(&header));
        cx.put(state, "enabled", is_enabled.into());
        cx.put(state, "headerValue", header);
        Ok(state.into())
    }),
]);
