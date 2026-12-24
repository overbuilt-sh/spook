//! Answering requests: <https://w3c.github.io/ServiceWorker/#fetchevent>

use super::Asked;
use super::global::{Extended, dispatch, extend, extended, fetching, finish, promise};
use super::preload::{self, Preload};
use crate::dom::{abort, events};
use crate::embedder::Request;
use crate::fetch::body::Body;
use crate::fetch::request;
use crate::fetch::response::{ResponseState, from_answer};
use crate::streams::{react, resolved};
use crate::webidl::Field::{Promise, Required, Str};
use crate::webidl::Member::{Field, Method};
use crate::webidl::{Cx, Interface, interface};
use crate::world::World;
use spook_js::{Error, JsResult, Tracer, Value};
use spook_net::Reply;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// A request that an event is about.
pub struct Fetching {
    url: Url,
    reply: RefCell<Option<Reply>>,
    has_entered: Cell<bool>,
    /// The signal of the request.
    signal: Cell<Value>,
    /// The answer, while it is sent.
    body: RefCell<Option<Rc<Body>>>,
    /// What loads the page ahead.
    ahead: Cell<Option<u64>>,
}

impl Fetching {
    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.signal.get());
        self.body.borrow().iter().for_each(|body| body.trace(tracer));
    }
}

/// Fires the event for a request.
pub fn handle(world: &Rc<World>, asked: Asked, ahead: Option<Preload>, token: u64) {
    let Asked { request: asked, clients, reply } = asked;
    let url = asked.url.clone();
    let (reply, has_entered, signal) = (RefCell::new(Some(reply)), Cell::new(false), Cell::default());
    let fetching = Rc::new(Fetching {
        url,
        reply,
        has_entered,
        signal,
        body: RefCell::default(),
        ahead: Cell::default(),
    });
    let own = fetching.clone();
    let make = move |cx: &mut Cx| make(cx, asked, clients, ahead, &own, token).unwrap_or_default();
    dispatch(world, token, Some(fetching), make, |cx, event, extended| {
        let Some(fetching) = &extended.fetching else { return };
        if fetching.has_entered.get() {
            return;
        }
        let Some(reply) = fetching.reply.take() else { return };
        if cx.state_of::<events::Event>(event).is_some_and(|event| event.canceled.get()) {
            reply.fail("the service worker prevented it");
            settle_handled(cx, event, false);
        } else {
            reply.pass();
            settle_handled(cx, event, true);
        }
    });
}

fn make(
    cx: &mut Cx,
    asked: Request,
    clients: [String; 3],
    ahead: Option<Preload>,
    fetching: &Fetching,
    token: u64,
) -> JsResult {
    let signal = abort::new_signal(cx)?;
    cx.hold(&[signal]);
    // Whoever asked may change their mind.
    let post = cx.world.post.clone();
    fetching.reply.borrow().iter().for_each(|reply| {
        let post = post.clone();
        reply.on_cancel(move || post.send(move |world, vm| world.task(vm, |cx| cancel(cx, token))));
    });
    fetching.signal.set(signal);
    let request = request::seen(cx, asked, signal)?;
    cx.hold(&[request]);
    let (preload, ahead) = preload::promise(cx, ahead);
    fetching.ahead.set(ahead);
    cx.hold(&[preload]);
    let handled = cx.vm.new_host_promise();
    // It is no mistake if nobody listens.
    cx.vm.set_handled(handled);
    cx.hold(&[handled.into()]);
    let [client, resulting, replaces] = clients.map(|id| cx.vm.new_string(&id));
    let fields = [
        ("request", request),
        ("handled", handled.into()),
        ("preloadResponse", preload),
        ("clientId", client),
        ("resultingClientId", resulting),
        ("replacesClientId", replaces),
    ];
    let event = events::create(cx, "FetchEvent", "fetch", [false, true, false], &fields);
    Ok(event)
}

/// Lets the promise `event.handled` know how it went.
fn settle_handled(cx: &mut Cx, event: Value, is_fine: bool) {
    let handled = cx.state_of::<events::Event>(event).map(|event| event.field("handled"));
    let Some(handled) = handled else { return };
    let result = if is_fine { Ok(Value::Undefined) } else { cx.type_error("The request failed") };
    crate::fetch::body::settle(cx, handled, result);
}

/// `event.respondWith(response)`:
/// <https://w3c.github.io/ServiceWorker/#fetch-event-respondwith>
fn respond_with(cx: &mut Cx) -> JsResult {
    let event = cx.this;
    let extended = extended(cx)?;
    let known = extended.as_ref().and_then(|own| own.fetching.as_ref()).filter(|own| !own.has_entered.get());
    let (Some(own), Some(fetching)) = (&extended, known) else {
        return cx.throw("InvalidStateError", "The event has an answer already, or was made by a script");
    };
    if !own.is_dispatching.get() {
        return cx.throw("InvalidStateError", "The event is over");
    }
    let promise = promise(cx);
    cx.hold(&[promise]);
    extend(cx, own, promise);
    if let Some(event) = cx.state_of::<events::Event>(event) {
        event.stop();
    }
    fetching.has_entered.set(true);
    let own = own.clone();
    react(cx, promise, &[event], move |cx, values, result| {
        let is_fine =
            result.map_or(Err("the promise for the answer was rejected"), |answer| respond(cx, &own, answer));
        if let Err(reason) = is_fine
            && let Some(reply) = own.fetching.as_ref().and_then(|own| own.reply.take())
        {
            let message = format!("The service worker did not answer: {reason}");
            cx.world.embedder.console("error", &message);
            reply.fail(reason);
        }
        settle_handled(cx, values[0], is_fine.is_ok());
        Ok(Value::Undefined)
    });
    Ok(Value::Undefined)
}

/// Sends an answer, or says why it is none.
fn respond(cx: &mut Cx, own: &Rc<Extended>, answer: Value) -> Result<(), &'static str> {
    let Some(state) = cx.state_of::<ResponseState>(answer) else { return Err("this is not a Response") };
    if state.is_error() {
        return Err("the response stands for an error");
    }
    if state.body.check_usable(cx).is_err() {
        return Err("the body of the response was read already");
    }
    let fetching = own.fetching.as_ref().ok_or("nobody asked")?;
    let Some(reply) = fetching.reply.take() else { return Ok(()) };
    let Ok(content) = state.content(cx) else { return Err("its body cannot be read") };
    let mut response = from_answer(state.answer(cx), &fetching.url);
    response.space = cx.policies().space();
    let writer = reply.answer(response);
    // The worker stays until everything is on its way.
    own.pending.set(own.pending.get() + 1);
    let own = own.clone();
    *fetching.body.borrow_mut() = Some(content.clone());
    content.write(cx, writer, move |cx| {
        own.fetching.iter().for_each(|own| _ = own.body.take());
        own.pending.set(own.pending.get() - 1);
        finish(cx, &own);
    });
    Ok(())
}

/// Nobody waits for the answer to a request any more.
fn cancel(cx: &mut Cx, token: u64) {
    let world = cx.world.clone();
    let Some(fetching) = fetching(&world, token) else { return };
    let reason = match cx.throw::<Value>("AbortError", "Nobody waits for this any more") {
        Err(Error::Exception(reason)) => reason,
        _ => return,
    };
    abort::abort(cx, fetching.signal.get(), reason);
    if let Some(ahead) = fetching.ahead.take() {
        world.cancel_stream(cx, ahead, reason);
    }
    let body = fetching.body.take();
    if let Some(body) = body {
        body.cancel(cx, reason);
    }
}

/// `new FetchEvent(type, options)`
fn construct(cx: &mut Cx) -> JsResult {
    let options = cx.dict(1)?;
    match cx.member(options, "request")? {
        Some(request) if cx.is(request, "Request") => {}
        _ => return cx.type_error("The option request is not a Request"),
    }
    let given = ["preloadResponse", "handled"].map(|name| cx.member(options, name));
    let event = events::construct(cx)?;
    cx.hold(&[event]);
    for (name, value) in ["preloadResponse", "handled"].into_iter().zip(given) {
        let promise = match (value?, name) {
            (Some(value), _) => resolved(cx, value),
            (None, "handled") => cx.vm.new_host_promise().into(),
            (None, _) => resolved(cx, Value::Undefined),
        };
        if let Some(state) = cx.state_of::<events::Event>(event) {
            state.set_field(name, promise);
        }
    }
    Ok(event)
}

pub const FETCH_EVENT: Interface = interface("FetchEvent")
    .within("ServiceWorkerGlobalScope")
    .extends("ExtendableEvent")
    .constructor(2, construct)
    .members(&[
        Field("request", Required),
        Field("preloadResponse", Promise),
        Field("clientId", Str("")),
        Field("resultingClientId", Str("")),
        Field("replacesClientId", Str("")),
        Field("handled", Promise),
        Method("respondWith", 1, respond_with),
    ]);
