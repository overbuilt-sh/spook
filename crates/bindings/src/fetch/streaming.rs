//! Requests whose answers scripts get while they arrive.

use super::arriving::Arriving;
use crate::embedder::{Request, Response};
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_js::{Tracer, Value, Vm};
use spook_net::{Event, Load, Loading};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

type Start = Box<dyn FnOnce(&mut Cx, &[Value], Result<(Response, Rc<Arriving>), String>)>;

type Sent = Rc<dyn Fn(&mut Cx, &[Value], usize)>;

struct Streaming {
    window: Weak<Window>,
    values: Vec<Value>,
    /// Runs once the answer begins, or instead of that.
    start: Option<Start>,
    /// Hears how much of the body of the request was sent.
    sent: Option<Sent>,
    /// The answer, once it began.
    head: Option<Response>,
    body: Rc<Arriving>,
    size: usize,
    load: Load,
}

/// Those of a page or worker that are not over.
#[derive(Default)]
pub struct Streams(RefCell<HashMap<u64, Streaming>>);

impl Streams {
    pub fn trace(&self, tracer: &mut Tracer) {
        for streaming in self.0.borrow().values() {
            streaming.values.iter().for_each(|value| tracer.value(*value));
            streaming.body.trace(tracer);
        }
    }

    pub fn is_busy(&self) -> bool {
        !self.0.borrow().is_empty()
    }

    /// Calls something later for a request that is still not over.
    pub fn expire(&self, world: &World, id: u64, f: fn(&mut Cx, &[Value], u64)) {
        if let Some(own) = self.0.borrow().get(&id) {
            let window = own.window.upgrade();
            world.queue_for(window.as_ref(), own.values.clone(), move |cx, values| f(cx, values, id));
        }
    }

    /// Forgets those of windows that `is_gone` finds.
    pub fn close(&self, is_gone: impl Fn(&Weak<Window>) -> bool) {
        let mut all = self.0.borrow_mut();
        let gone: Vec<u64> = all.iter().filter(|(_, own)| is_gone(&own.window)).map(|(id, _)| *id).collect();
        let gone: Vec<Streaming> = gone.iter().filter_map(|id| all.remove(id)).collect();
        drop(all);
        gone.iter().for_each(|own| own.body.stop());
    }
}

impl Cx<'_> {
    /// Loads something for the window whose script runs. `start` gets the answer
    /// once it begins, with the body apart, and the values, which are kept until
    /// then.
    pub fn stream(
        &mut self,
        mut request: Request,
        values: Vec<Value>,
        start: impl FnOnce(&mut Cx, &[Value], Result<(Response, Rc<Arriving>), String>) + 'static,
    ) -> u64 {
        if request.url.scheme() == "blob" {
            return self.request(request, values, false, |cx, values, result| {
                let result = result.map(|mut response| {
                    let (body, bytes) = (Rc::<Arriving>::default(), std::mem::take(&mut response.body));
                    body.hear(cx, &bytes);
                    body.finish(cx, Ok(()));
                    (response, body)
                });
                start(cx, values, result);
            });
        }
        let window = self.window();
        if request.policies.is_none() {
            request.policies = Some(self.policies());
        }
        window.sign(&mut request);
        let load = Load::start(&request);
        self.hear_stream(load, values, move |tell| window.view.loader().stream(request, tell), start)
    }

    /// The same for something that `begin` loads, which gets what to tell about it.
    pub fn hear_stream(
        &mut self,
        load: Load,
        values: Vec<Value>,
        begin: impl FnOnce(Box<dyn FnMut(Event) + Send>) -> Option<Loading>,
        start: impl FnOnce(&mut Cx, &[Value], Result<(Response, Rc<Arriving>), String>) + 'static,
    ) -> u64 {
        let (world, window) = (self.world.clone(), self.window());
        let id = world.next_id();
        let body = Rc::<Arriving>::default();
        let streaming = Streaming {
            window: Rc::downgrade(&window),
            values,
            start: Some(Box::new(start)),
            sent: None,
            head: None,
            body: body.clone(),
            size: 0,
            load,
        };
        world.streams.0.borrow_mut().insert(id, streaming);
        let post = world.post.clone();
        let tell = move |event| {
            post.send(move |world, _| {
                let window = world.streams.0.borrow().get(&id).and_then(|own| own.window.upgrade());
                let own = world.clone();
                // Other news that came before is told before.
                world.queue_for(window.as_ref(), Vec::new(), move |cx, _| hear(&own, cx.vm, id, event));
            });
        };
        if let Some(loading) = begin(Box::new(tell)) {
            body.keep(Box::new(loading));
        }
        id
    }
}

fn hear(world: &Rc<World>, vm: &mut Vm, id: u64, event: Event) {
    let mut all = world.streams.0.borrow_mut();
    let Some(own) = all.get_mut(&id) else { return };
    let (window, values) = (own.window.clone(), own.values.clone());
    let body = own.body.clone();
    match event {
        Event::Sent(count) => {
            let sent = own.sent.clone();
            drop(all);
            if let Some(sent) = sent {
                world.run_for(vm, Some(&window), &values, |cx| sent(cx, &values, count));
            }
        }
        Event::Start(response) => {
            world.embedder.clear_as_asked();
            own.head = Some((*response).clone());
            let start = own.start.take();
            drop(all);
            world.run_for(vm, Some(&window), &values, |cx| {
                if let Some(start) = start {
                    start(cx, &values, Ok((*response, body)));
                }
            });
        }
        Event::Data(bytes) => {
            own.size += bytes.len();
            drop(all);
            world.run_for(vm, Some(&window), &values, |cx| body.hear(cx, &bytes));
        }
        Event::End(result) => {
            let Some(Streaming { start, head, size, load, .. }) = all.remove(&id) else { return };
            drop(all);
            let reason = result.as_ref().err().map(ToString::to_string);
            let known = match (head.clone(), result) {
                (Some(head), Ok(())) => Ok(head),
                (_, Err(error)) => Err(error.to_string()),
                (None, Ok(())) => Err("there was no answer".to_owned()),
            };
            if let Some(window) = window.upgrade() {
                let mut load = load.end(&known);
                load.response.iter_mut().for_each(|response| response.size = size);
                window.timeline.heard(load);
            }
            world.run_for(vm, Some(&window), &values, |cx| {
                let end = match reason {
                    None => Ok(()),
                    Some(reason) => {
                        let message = format!("Failed to fetch: {reason}");
                        Err(cx.vm.new_error_named("TypeError", &message).into())
                    }
                };
                body.finish(cx, end);
                // Nobody heard of it so far.
                if let Some(start) = start {
                    let whole = known.map(|mut response| {
                        response.body = body.whole().unwrap_or_default();
                        (response, body)
                    });
                    start(cx, &values, whole);
                }
            });
        }
    }
}

/// What requests fail with whose window stopped.
pub const STOPPED: &str = "the window stopped loading";

/// Ends whatever the window whose script runs still loads, soon:
/// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#abort-a-document>
pub fn stop(cx: &mut Cx) {
    let (window, mut all) = (cx.window(), cx.world.streams.0.borrow_mut());
    let is_own = |own: &Streaming| own.window.upgrade().is_some_and(|own| Rc::ptr_eq(&own, &window));
    let mut ids: Vec<u64> = all.iter().filter(|(_, own)| is_own(own)).map(|(id, _)| *id).collect();
    ids.sort_unstable();
    let gone: Vec<Streaming> = ids.iter().filter_map(|id| all.remove(id)).collect();
    drop(all);
    for Streaming { values, start, body, .. } in gone {
        cx.world.clone().queue_for(Some(&window), values, move |cx, values| {
            let reason = cx.new_exception("AbortError", STOPPED);
            body.give_up(cx, reason);
            if let Some(start) = start {
                start(cx, values, Err(STOPPED.to_owned()));
            }
        });
    }
}

impl World {
    /// Tells `sent` how much of the body of a request of [`Cx::stream`] was sent,
    /// if [`Request::asks_first`] is set there.
    pub fn watch_upload(&self, id: u64, sent: impl Fn(&mut Cx, &[Value], usize) + 'static) {
        if let Some(own) = self.streams.0.borrow_mut().get_mut(&id) {
            own.sent = Some(Rc::new(sent));
        }
    }

    /// Stops a request of [`Cx::stream`]. Whoever reads the body gets the reason.
    pub fn cancel_stream(&self, cx: &mut Cx, id: u64, reason: Value) {
        self.cancel(id);
        let own = self.streams.0.borrow_mut().remove(&id);
        if let Some(own) = own {
            own.body.finish(cx, Err(reason));
        }
    }
}
