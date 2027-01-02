//! What a connection consists of: <https://w3c.github.io/webrtc-pc/#rtcicetransport>,
//! <https://w3c.github.io/webrtc-pc/#rtcdtlstransport-interface>,
//! <https://w3c.github.io/webrtc-pc/#rtcsctptransport-interface>
//!
//! Known gap: the certificates of the other side.

use super::connection::Peer;
use super::description::Given;
use super::stats::find_way;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_calls::session::Credentials;
use spook_js::{JsResult, Tracer, Value};
use std::rc::Rc;

/// What belongs to a connection.
pub struct Part {
    peer: Rc<Peer>,
    /// What is below it.
    below: Value,
}

impl State for Part {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.below);
    }
}

/// The objects of one connection.
#[derive(Clone, Copy, Debug)]
pub struct Parts {
    pub ice: Value,
    pub dtls: Value,
    pub sctp: Value,
}

impl Parts {
    pub fn make(cx: &mut Cx, peer: &Rc<Peer>) -> JsResult<Self> {
        let mut make = |name: &str, below| {
            let object = cx.create(name, Part { peer: peer.clone(), below })?;
            cx.hold(&[object]);
            Ok(object)
        };
        let ice = make("RTCIceTransport", Value::Null)?;
        let dtls = make("RTCDtlsTransport", ice)?;
        Ok(Self { ice, dtls, sctp: make("RTCSctpTransport", dtls)? })
    }
}

fn credentials(cx: &mut Cx, credentials: Option<Credentials>) -> JsResult {
    let Some(Credentials { fragment, password }) = credentials else { return Ok(Value::Null) };
    let object = cx.vm.new_object();
    cx.hold(&[object.into()]);
    for (name, text) in [("usernameFragment", fragment), ("password", password)] {
        let text = cx.new_string(&text)?;
        cx.put(object, name, text);
    }
    Ok(object.into())
}

fn candidates(cx: &mut Cx, all: Vec<Given>) -> JsResult {
    let mut list = Vec::new();
    for given in all {
        list.push(cx.create("RTCIceCandidate", given)?);
        cx.hold(&list[list.len() - 1..]);
    }
    Ok(cx.vm.new_array(list).into())
}

/// Two candidates that are in use, with their texts.
struct Chosen {
    sides: [Value; 2],
    texts: [String; 2],
}

impl State for Chosen {
    fn trace(&self, tracer: &mut Tracer) {
        self.sides.iter().for_each(|it| tracer.value(*it));
    }
}

/// The same object is given as long as the same candidates are used.
fn chosen(cx: &mut Cx) -> JsResult {
    let peer = cx.state::<Part>()?.peer.clone();
    if matches!(peer.ice.get(), "new" | "closed") {
        return Ok(Value::Null);
    }
    let traffic = peer.line.borrow().as_ref().map(|it| it.traffic()).unwrap_or_default();
    let (owns, others) = (peer.candidates(true), peer.candidates(false));
    let Some((own, other)) = find_way(&traffic, &owns, &others) else { return Ok(Value::Null) };
    let sides = [owns[own].clone(), others[other].clone()];
    let texts = sides.clone().map(|it| it.text);
    if let Some(known) = peer.chosen.get()
        && cx.state_of::<Chosen>(known).is_some_and(|it| it.texts == texts)
    {
        return Ok(known);
    }
    let mut objects = [Value::Null; 2];
    for (object, given) in objects.iter_mut().zip(sides) {
        *object = cx.create("RTCIceCandidate", given)?;
        cx.hold(&[*object]);
    }
    let pair = cx.create("RTCIceCandidatePair", Chosen { sides: objects, texts })?;
    cx.world.hold_new(pair);
    peer.chosen.set(Some(pair));
    Ok(pair)
}

pub const ICE_PAIR: Interface = interface("RTCIceCandidatePair").members(&[
    Get("local", |cx| Ok(cx.state::<Chosen>()?.sides[0])),
    Get("remote", |cx| Ok(cx.state::<Chosen>()?.sides[1])),
]);

pub const ICE_TRANSPORT: Interface = interface("RTCIceTransport").extends("EventTarget").members(&[
    Get("role", |cx| {
        let decides = cx.state::<Part>()?.peer.decides.get();
        cx.new_string(match decides {
            None => "unknown",
            Some(true) => "controlling",
            Some(false) => "controlled",
        })
    }),
    Get("component", |cx| cx.new_string("rtp")),
    Get("state", |cx| {
        let state = cx.state::<Part>()?.peer.ice.get();
        cx.new_string(state)
    }),
    Get("gatheringState", |cx| {
        let state = cx.state::<Part>()?.peer.gathering.get();
        cx.new_string(state)
    }),
    Method("getLocalCandidates", 0, |cx| {
        let all = cx.state::<Part>()?.peer.candidates(true);
        candidates(cx, all)
    }),
    Method("getRemoteCandidates", 0, |cx| {
        let all = cx.state::<Part>()?.peer.candidates(false);
        candidates(cx, all)
    }),
    Method("getSelectedCandidatePair", 0, chosen),
    Method("getLocalParameters", 0, |cx| {
        let own = cx.state::<Part>()?.peer.names().map(|it| it.0);
        credentials(cx, own)
    }),
    Method("getRemoteParameters", 0, |cx| {
        let other = cx.state::<Part>()?.peer.names().map(|it| it.1);
        credentials(cx, other)
    }),
    Handler("onstatechange"),
    Handler("ongatheringstatechange"),
    Handler("onselectedcandidatepairchange"),
]);

pub const DTLS_TRANSPORT: Interface = interface("RTCDtlsTransport").extends("EventTarget").members(&[
    Get("iceTransport", |cx| Ok(cx.state::<Part>()?.below)),
    Get("state", |cx| {
        let state = cx.state::<Part>()?.peer.dtls.get();
        cx.new_string(state)
    }),
    Method("getRemoteCertificates", 0, |cx| {
        cx.state::<Part>()?;
        Ok(cx.vm.new_array(Vec::new()).into())
    }),
    Handler("onstatechange"),
    Handler("onerror"),
]);

pub const SCTP_TRANSPORT: Interface = interface("RTCSctpTransport").extends("EventTarget").members(&[
    Get("transport", |cx| Ok(cx.state::<Part>()?.below)),
    Get("state", |cx| {
        let state = cx.state::<Part>()?.peer.sctp.get();
        cx.new_string(state)
    }),
    Get("maxMessageSize", |cx| Ok((cx.state::<Part>()?.peer.max_sent.get() as f64).into())),
    Get("maxChannels", |cx| {
        let is_connected = cx.state::<Part>()?.peer.sctp.get() == "connected";
        Ok(if is_connected { (super::channel::MAX_CHANNELS as f64).into() } else { Value::Null })
    }),
    Handler("onstatechange"),
]);
