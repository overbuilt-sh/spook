//! <https://html.spec.whatwg.org/multipage/server-sent-events.html>

use super::policy;
use crate::dom::events;
use crate::embedder::{Credentials, Mode, Request};
use crate::post::Rest;
use crate::webidl::Member::{Const, Get, Handler, Method};
use crate::webidl::{Cx, Interface, Platform, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_net::{EventStream, StreamNews};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use url::Url;

const CONNECTING: u32 = 0;
const OPEN: u32 = 1;
const CLOSED: u32 = 2;

/// The state of an `EventSource`.
struct Source {
    id: u64,
    url: Url,
    with_credentials: bool,
    ready: Cell<u32>,
}

impl State for Source {}

struct Known {
    object: ObjectId,
    realm: u32,
    platform: Rc<Platform>,
    source: Rc<Source>,
    /// When something came.
    last: Instant,
    /// Dropping it closes the connection.
    _stream: Option<EventStream>,
}

/// The event sources of a world that are not closed.
#[derive(Default)]
pub struct Sources(RefCell<HashMap<u64, Known>>);

impl Sources {
    /// Without listeners, nobody misses one:
    /// <https://html.spec.whatwg.org/multipage/server-sent-events.html#garbage-collection>
    pub fn trace(&self, tracer: &mut Tracer) {
        for known in self.0.borrow().values() {
            if !known.platform.listeners.borrow().is_empty() {
                tracer.object(known.object);
            }
        }
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.0.borrow_mut().retain(|_, known| is_live(known.object));
    }

    pub fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
    }

    /// Closes those in windows that `is_over` finds.
    pub fn close(&self, is_over: impl Fn(u32) -> bool) {
        self.0.borrow_mut().retain(|_, known| {
            let is_over = is_over(known.realm);
            if is_over {
                known.source.ready.set(CLOSED);
            }
            !is_over
        });
    }

    /// Whether an answer is on its way, or messages may come at any time.
    pub fn rest(&self) -> Rest {
        let rest = |known: &Known| {
            if known.source.ready.get() == OPEN && known.last.elapsed() > Duration::from_millis(500) {
                Rest::Until(Instant::now() + Duration::from_secs(3600))
            } else {
                Rest::Never
            }
        };
        self.0.borrow().values().map(rest).min().unwrap_or(Rest::Forever)
    }
}

fn hear(world: &World, id: u64, news: StreamNews) {
    let mut known = world.sources.0.borrow_mut();
    let Some(known) = known.get_mut(&id) else { return };
    known.last = Instant::now();
    let (window, source) = (world.window_of(known.realm), known.source.clone());
    world.queue_for(Some(&window), vec![known.object.into()], move |cx, values| {
        react(cx, values[0], &source, news);
    });
}

fn react(cx: &mut Cx, object: Value, source: &Source, news: StreamNews) {
    if source.ready.get() == CLOSED {
        return;
    }
    match news {
        StreamNews::Open => {
            source.ready.set(OPEN);
            events::fire(cx, object, "open", false, false);
        }
        StreamNews::Message(message) => {
            let kind = if message.kind.is_empty() { "message" } else { &message.kind };
            let texts = [&message.data, &message.origin, &message.id].map(|text| {
                let text = cx.vm.new_string(text);
                cx.hold(&[text]);
                text
            });
            let ports = cx.vm.new_array(Vec::new());
            _ = cx.freeze(ports);
            let [data, origin, id] = texts;
            let fields = [("data", data), ("origin", origin), ("lastEventId", id), ("ports", ports.into())];
            let event = events::create(cx, "MessageEvent", kind, [false; 3], &fields);
            events::dispatch(cx, object, event);
        }
        StreamNews::Interrupted => {
            source.ready.set(CONNECTING);
            events::fire(cx, object, "error", false, false);
        }
        StreamNews::Failed => {
            end(cx, source);
            events::fire(cx, object, "error", false, false);
        }
    }
}

/// Ends those of a window whose user or script stopped it from loading.
pub fn stop(cx: &mut Cx) {
    let realm = cx.window().realm;
    let stopped: Vec<u64> = {
        let known = cx.world.sources.0.borrow();
        known.iter().filter(|(_, known)| known.realm == realm).map(|(id, _)| *id).collect()
    };
    for id in stopped {
        hear(&cx.world, id, StreamNews::Failed);
    }
}

fn end(cx: &Cx, source: &Source) {
    source.ready.set(CLOSED);
    cx.world.sources.0.borrow_mut().remove(&source.id);
}

fn construct(cx: &mut Cx) -> JsResult {
    let address = cx.string(0)?;
    let options = cx.dict(1)?;
    let with_credentials = cx.member_bool(options, "withCredentials")?;
    let window = cx.window();
    let document = window.document.get();
    let Some(url) = cx.world.resolve(document, &address) else {
        return cx.throw("SyntaxError", "This is no address");
    };
    let mut request = Request::get(url.clone(), cx.world.info(document).client());
    request.mode = Mode::Cors;
    request.credentials = if with_credentials { Credentials::Include } else { Credentials::SameOrigin };
    request.cause = policy::cause(cx, None);
    request.policies = Some(cx.policies());
    window.sign(&mut request);
    let id = cx.world.next_id();
    let object = cx.construct(Source { id, url, with_credentials, ready: Cell::new(CONNECTING) })?;
    let known = object.as_object().and_then(|object| cx.world.platform(cx.vm, object.into()));
    if let (Value::Object(object), Some(platform), Some(source)) =
        (object, known, cx.state_of::<Source>(object))
    {
        let post = cx.world.post.clone();
        let tell = move |news| post.send(move |world, _| hear(world, id, news));
        let _stream = window.view.loader().listen(request, Box::new(tell));
        let known = Known { object, realm: window.realm, platform, source, last: Instant::now(), _stream };
        cx.world.sources.0.borrow_mut().insert(id, known);
    }
    Ok(object)
}

pub const EVENT_SOURCE: Interface =
    interface("EventSource").everywhere().extends("EventTarget").constructor(1, construct).members(&[
        Const("CONNECTING", CONNECTING as f64),
        Const("OPEN", OPEN as f64),
        Const("CLOSED", CLOSED as f64),
        Get("url", |cx| {
            let source = cx.state::<Source>()?;
            cx.new_string(source.url.as_str())
        }),
        Get("withCredentials", |cx| Ok(cx.state::<Source>()?.with_credentials.into())),
        Get("readyState", |cx| Ok(cx.state::<Source>()?.ready.get().into())),
        Method("close", 0, |cx| {
            let source = cx.state::<Source>()?;
            end(cx, &source);
            Ok(Value::Undefined)
        }),
        Handler("onopen"),
        Handler("onmessage"),
        Handler("onerror"),
    ]);
