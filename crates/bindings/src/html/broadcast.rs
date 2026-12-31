//! <https://html.spec.whatwg.org/multipage/web-messaging.html#broadcasting-to-other-browsing-contexts>

use super::messaging::deliver;
use super::structured_clone::{self, Stored};
use crate::fetch::blob::Owner;
use crate::post::{Post, lock};
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Value};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

type Name = (Owner, String);

/// The thread of an object, and its number there.
type Address = (Arc<Post>, u64);

/// Who listens to which channel.
#[derive(Default)]
pub struct Air(Mutex<HashMap<Name, Vec<Address>>>);

impl Air {
    fn remove(&self, name: &Name, id: u64, post: &Arc<Post>) {
        let mut all = lock(&self.0);
        if let Some(listeners) = all.get_mut(name) {
            listeners.retain(|(other, known)| *known != id || !Arc::ptr_eq(other, post));
            if listeners.is_empty() {
                all.remove(name);
            }
        }
    }
}

struct Channel {
    name: Name,
    id: u64,
    realm: u32,
    is_closed: Cell<bool>,
}

impl State for Channel {}

/// The objects of this thread. They stay until they are closed, or their window
/// is, as any message may be for them.
#[derive(Clone)]
pub struct Listening {
    name: Name,
    pub object: ObjectId,
    pub realm: u32,
}

impl World {
    /// Lets go of the channels that `is_over` finds.
    pub fn close_channels(&self, is_over: impl Fn(u64, &Listening) -> bool) {
        self.channels.borrow_mut().retain(|id, listening| {
            let is_over = is_over(*id, listening);
            if is_over {
                self.commons.shared.air.remove(&listening.name, *id, &self.post);
            }
            !is_over
        });
    }

    fn hear(&self, id: u64, stored: Arc<Stored>, origin: url::Origin) {
        let Some(listening) = self.channels.borrow().get(&id).cloned() else { return };
        let window = self.window_of(listening.realm);
        self.queue_for(Some(&window), vec![listening.object.into()], move |cx, values| {
            if cx.state_of::<Channel>(values[0]).is_some_and(|channel| !channel.is_closed.get()) {
                let data = structured_clone::load(cx, &stored);
                deliver(cx, values[0], data, Vec::new(), Some(origin), Value::Null);
            }
        });
    }
}

impl Channel {
    /// Whether it is of a worker that goes on or of a page that is there:
    /// <https://html.spec.whatwg.org/multipage/web-messaging.html#eligible-for-messaging>
    fn may_talk(&self, world: &World) -> bool {
        if world.is_worker() {
            return !world.is_closing();
        }
        world.window_in(self.realm).is_some_and(|window| {
            let is_current = window.navigable.window().is_some_and(|now| Rc::ptr_eq(&now, &window));
            is_current && !window.navigable.is_gone()
        })
    }
}

fn post(cx: &mut Cx) -> JsResult {
    let channel = cx.state::<Channel>()?;
    if !channel.may_talk(&cx.world) {
        return Ok(Value::Undefined);
    }
    if channel.is_closed.get() {
        return cx.throw("InvalidStateError", "The channel is closed");
    }
    let stored = Arc::new(structured_clone::store(cx, cx.arg(0), &[])?);
    let listeners = lock(&cx.world.commons.shared.air.0).get(&channel.name).cloned().unwrap_or_default();
    let origin = channel.name.0.0.clone();
    for (post, id) in listeners {
        let (stored, origin) = (stored.clone(), origin.clone());
        if !Arc::ptr_eq(&post, &cx.world.post) {
            post.send(move |world, _| world.hear(id, stored, origin));
        } else if id != channel.id {
            cx.world.hear(id, stored, origin);
        }
    }
    Ok(Value::Undefined)
}

pub const BROADCAST_CHANNEL: Interface = interface("BroadcastChannel")
    .everywhere()
    .extends("EventTarget")
    .constructor(1, |cx| {
        let window = cx.window();
        let name = (window.owner(), cx.string(0)?);
        let id = cx.world.next_id();
        let state =
            Channel { name: name.clone(), id, realm: cx.vm.current_realm(), is_closed: Cell::new(false) };
        let object = cx.construct(state)?;
        if let Value::Object(object) = object {
            let listening = Listening { name: name.clone(), object, realm: window.realm };
            cx.world.channels.borrow_mut().insert(id, listening);
            lock(&cx.world.commons.shared.air.0).entry(name).or_default().push((cx.world.post.clone(), id));
        }
        Ok(object)
    })
    .members(&[
        Get("name", |cx| {
            let channel = cx.state::<Channel>()?;
            cx.new_string(&channel.name.1)
        }),
        Method("postMessage", 1, post),
        Method("close", 0, |cx| {
            let channel = cx.state::<Channel>()?;
            channel.is_closed.set(true);
            cx.world.close_channels(|id, _| id == channel.id);
            Ok(Value::Undefined)
        }),
        Handler("onmessage"),
        Handler("onmessageerror"),
    ]);
