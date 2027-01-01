//! Connections while they last, and what happens to them.

use super::channel::{self, Channel};
use super::connection::Peer;
use super::error::{self, CallProblem};
use super::line::Said;
use crate::capture::track;
use crate::dom::events;
use crate::post::Rest;
use crate::webidl::Cx;
use crate::world::World;
use spook_calls::link::Ways;
use spook_js::{ObjectId, Tracer, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How many a page may have.
const MAX_PEERS: usize = 256;

struct Known {
    object: ObjectId,
    realm: u32,
    peer: Rc<Peer>,
    /// When something happened.
    last: Instant,
}

/// The connections of a page that are not closed.
#[derive(Default)]
pub struct Peers(RefCell<HashMap<u64, Known>>);

impl Peers {
    /// Lets the page have one more, unless there are too many.
    pub fn has_room(&self) -> bool {
        self.0.borrow().len() < MAX_PEERS
    }

    pub fn add(&self, object: ObjectId, realm: u32, peer: Rc<Peer>) {
        let known = Known { object, realm, last: Instant::now(), peer };
        self.0.borrow_mut().insert(known.peer.id, known);
    }

    pub fn remove(&self, id: u64) {
        self.0.borrow_mut().remove(&id);
    }

    /// Whether one of them has ports.
    pub fn are_open(&self) -> bool {
        self.0.borrow().values().any(|known| known.peer.is_running())
    }

    /// One that runs may still tell something, until no way is left.
    pub fn trace(&self, tracer: &mut Tracer) {
        for known in self.0.borrow().values() {
            if known.peer.is_running() && known.peer.ice.get() != "failed" {
                tracer.object(known.object);
            }
        }
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.0.borrow_mut().retain(|_, known| is_live(known.object));
    }

    /// Ends those in windows that `is_over` finds.
    pub fn close(&self, is_over: impl Fn(u32) -> bool) {
        let over: Vec<_> = self.0.borrow_mut().extract_if(|_, known| is_over(known.realm)).collect();
        over.iter().for_each(|(_, known)| known.peer.end());
    }

    /// Whether something is on its way, or may come at any time.
    pub fn rest(&self) -> Rest {
        let rest = |known: &Known| {
            let is_settled = known.peer.gathering.get() != "gathering"
                && !matches!(known.peer.ice.get(), "checking" | "disconnected")
                && known.peer.dtls.get() != "connecting";
            let patience = Duration::from_millis(if is_settled { 500 } else { 3000 });
            if known.last.elapsed() > patience {
                Rest::Until(Instant::now() + Duration::from_secs(3600))
            } else {
                Rest::Never
            }
        };
        let all = self.0.borrow();
        all.values().filter(|known| known.peer.is_running()).map(rest).min().unwrap_or(Rest::Forever)
    }
}

/// Takes news from the thread of the connections.
pub fn hear(world: &World, id: u64, said: Said) {
    let found = world.peers.0.borrow_mut().get_mut(&id).map(|known| {
        known.last = Instant::now();
        (known.object, known.realm, known.peer.clone())
    });
    let Some((object, realm, peer)) = found else { return };
    let window = world.window_of(realm);
    world.queue_for(Some(&window), vec![object.into()], move |cx, values| {
        if !peer.is_closed() {
            react(cx, values[0], &peer, said);
        }
    });
}

fn react(cx: &mut Cx, object: Value, peer: &Rc<Peer>, said: Said) {
    match said {
        Said::Own(own) => peer.found(cx, object, &own),
        Said::Problem { url, code, text } => {
            let (url, text) = (cx.vm.new_string(&url), cx.vm.new_string(&text));
            let fields = [("url", url), ("errorCode", u32::from(code).into()), ("errorText", text)];
            let kind = "RTCPeerConnectionIceErrorEvent";
            let event = events::create(cx, kind, "icecandidateerror", [false; 3], &fields);
            events::dispatch(cx, object, event);
        }
        Said::Gathered => peer.has_gathered(cx, object),
        Said::Ways(ways) => {
            let state = match ways {
                Ways::New => return,
                Ways::Checking => "checking",
                Ways::Connected => "connected",
                Ways::Completed => "completed",
                Ways::Disconnected => "disconnected",
            };
            if state == "connected" && peer.dtls.get() == "new" {
                peer.set_dtls(cx, "connecting");
            }
            peer.set_ice(cx, object, state);
        }
        Said::Chosen => {
            if let Some(parts) = peer.parts.get() {
                events::fire(cx, parts.ice, "selectedcandidatepairchange", false, false);
            }
        }
        Said::Lost => peer.set_ice(cx, object, "failed"),
        Said::Secured => {
            peer.set_dtls(cx, "connected");
            peer.update_state(cx, object);
        }
        Said::Stream { channel, stream } => {
            if let Some((_, channel)) = peer.channel(cx, channel) {
                channel.stream.set(Some(stream));
            }
        }
        Said::Opened { channel, stream, kind } => {
            peer.set_sctp(cx, "connected");
            if let Some((target, channel)) = peer.channel(cx, channel) {
                channel.stream.set(stream.or(channel.stream.get()));
                channel::opened(cx, target, &channel);
            } else if let Some(kind) = kind
                && let Ok((target, channel)) = channel::make(cx, peer, object, channel, kind)
            {
                channel.stream.set(stream);
                channel::appeared(cx, object, target, &channel);
            }
        }
        Said::Message { channel, is_binary, bytes, unread } => {
            if let Some((target, channel)) = peer.channel(cx, channel) {
                channel::heard(cx, target, &channel, is_binary, bytes);
            }
            drop(unread);
        }
        Said::Arrived { channel, bytes } => {
            if let Some((target, channel)) = peer.channel(cx, channel) {
                channel::arrived(cx, target, &channel, bytes);
            }
        }
        Said::Closed { channel } => {
            if let Some((target, channel)) = peer.channel(cx, channel) {
                peer.drop_channel(channel.number);
                channel::ended(cx, target, &channel, None);
            }
        }
        Said::Heard { key } => {
            if let Some(pair) = peer.pair(key) {
                pair.heard(cx);
            }
        }
        // Who goes before both know each other does not trust this side.
        Said::Ended if peer.dtls.get() != "connected" => {
            react(cx, object, peer, Said::Failed("The other side ended the connection".to_owned()));
        }
        Said::Ended => {
            peer.set_dtls(cx, "closed");
            peer.set_sctp(cx, "closed");
            for pair in peer.pairs.borrow().clone() {
                track::mute(cx, pair.remote, true);
            }
            end_channels(cx, peer, "sctp-failure", "The other side ended the connection");
            if !peer.is_closed() {
                peer.set_ice(cx, object, "disconnected");
            }
        }
        Said::Failed(why) => {
            let was_connected = peer.dtls.get() == "connected";
            let detail = if was_connected { "sctp-failure" } else { "dtls-failure" };
            if let Some(parts) = peer.parts.get() {
                error::fire(cx, parts.dtls, CallProblem::new(detail), &why);
            }
            peer.set_dtls(cx, "failed");
            peer.set_sctp(cx, "closed");
            peer.update_state(cx, object);
            end_channels(cx, peer, detail, &why);
        }
    }
}

/// Ends all channels of a connection that nothing comes of anymore.
fn end_channels(cx: &mut Cx, peer: &Peer, detail: &'static str, why: &str) {
    let all: Vec<(Value, Rc<Channel>)> = peer.all_channels(cx);
    cx.hold(&all.iter().map(|(object, _)| *object).collect::<Vec<_>>());
    for (object, channel) in all {
        peer.drop_channel(channel.number);
        channel::ended(cx, object, &channel, Some((CallProblem::new(detail), why)));
    }
}
