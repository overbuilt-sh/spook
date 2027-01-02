//! <https://w3c.github.io/webrtc-pc/#rtcpeerconnection-interface>

use super::certificate::{self, Own as OwnCertificate};
use super::channel::{self, Channel, Ready};
use super::config::Config;
use super::description::{self, Given, Shown};
use super::error::CallProblem;
use super::line::{Connect, Line, Order};
use super::live;
use super::stats;
use super::transceiver::{self, Pair};
use super::transports::Parts;
use crate::dom::events;
use crate::html::permission_status::{Permission, Permit, permit};
use crate::html::policy;
use crate::streams::{new_promise, react, reject, resolve, resolved};
use crate::webidl::Member::{Async, Get, Handler, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_calls::candidate::{Candidate, Kind as CandidateKind};
use spook_calls::codecs::Abilities;
use spook_calls::link::{Certificate, MAX_SENT};
use spook_calls::sdp::{Media, Section, Setup, with_candidates};
use spook_calls::session::{Agreed, Credentials, Fault, Identity, Kind, Session, Signaling, Transceiver};
use spook_js::{Error, JsResult, Tracer, Value};
use spook_net::ports::{Own, Protocol, Settings};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

/// The longest message that is taken, which is what other browsers say as well.
const MAX_MESSAGE: u32 = 1 << 18;

type Run = Box<dyn FnOnce(&mut Cx, Value, &Rc<Peer>) -> JsResult>;

/// Something that waits for its turn, and the promise for it.
struct Operation {
    run: Option<Run>,
    promise: Value,
    /// What it needs until then.
    keeps: Value,
}

/// A candidate of one side.
struct Known {
    /// The name for ICE that it belongs to, and the place of its section.
    fragment: String,
    index: usize,
    given: Given,
    /// Whether a description has it already.
    is_written: bool,
}

pub struct Peer {
    pub id: u64,
    pub session: RefCell<Session>,
    config: RefCell<Config>,
    pub certificate: Certificate,
    pub line: RefCell<Option<Line>>,
    /// What to tell the line once there is one.
    early: RefCell<Vec<Order>>,
    operations: RefCell<VecDeque<Operation>>,
    /// Whether to look for changes once no operation is left.
    checks_later: Cell<bool>,
    needs_negotiation: Cell<bool>,
    pub had_channel: Cell<bool>,
    /// How many channels were ever open, and closed again.
    pub channel_counts: Cell<[u32; 2]>,
    /// Whether the line knows that there is data.
    sends_data: Cell<bool>,
    is_blocked: OnceCell<bool>,

    pub gathering: Cell<&'static str>,
    pub ice: Cell<&'static str>,
    pub dtls: Cell<&'static str>,
    pub sctp: Cell<&'static str>,
    state: Cell<&'static str>,
    pub decides: Cell<Option<bool>>,
    /// Whether this side begins with DTLS, once that is agreed.
    pub begins: Cell<Option<bool>>,
    pub max_sent: Cell<usize>,
    /// The state that scripts see, while it is one that is only passed through.
    seen: Cell<Option<Signaling>>,

    /// The name for ICE that candidates were last looked for with.
    gathered_for: RefCell<Option<String>>,
    own: RefCell<Vec<Known>>,
    others: RefCell<Vec<Known>>,
    /// Names for ICE that the other side has no more candidates for.
    complete: RefCell<Vec<String>>,
    connected: RefCell<Option<(Credentials, Credentials)>>,
    pub parts: Cell<Option<Parts>>,
    /// The candidates in use, as scripts saw them last.
    pub chosen: Cell<Option<Value>>,
    channels: RefCell<Vec<(u64, Value)>>,
    pub pairs: RefCell<Vec<Rc<Pair>>>,
    /// The streams of the other side, with their names.
    pub streams: RefCell<Vec<(String, Value)>>,
    /// The objects that scripts saw last for each description.
    shown: RefCell<[Option<Value>; 4]>,
}

impl State for Peer {
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(Parts { ice, dtls, sctp }) = self.parts.get() {
            [ice, dtls, sctp].into_iter().for_each(|part| tracer.value(part));
        }
        self.chosen.get().into_iter().for_each(|it| tracer.value(it));
        self.channels.borrow().iter().for_each(|(_, channel)| tracer.value(*channel));
        for operation in &*self.operations.borrow() {
            tracer.value(operation.promise);
            tracer.value(operation.keeps);
        }
        self.pairs.borrow().iter().for_each(|pair| pair.trace(tracer));
        self.streams.borrow().iter().for_each(|(_, stream)| tracer.value(*stream));
        self.shown.borrow().iter().flatten().for_each(|shown| tracer.value(*shown));
        self.config.borrow().certificates.iter().for_each(|it| tracer.value(*it));
    }
}

/// Random text that may be a name or password for ICE.
fn random(length: usize) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = vec![0; length];
    getrandom::fill(&mut bytes).expect("a system without random numbers has no encryption either");
    bytes.iter().map(|byte| char::from(LETTERS[usize::from(byte % 64)])).collect()
}

fn fresh() -> Credentials {
    Credentials { fragment: random(8), password: random(24) }
}

/// The section that stands for the transport which all share.
fn open_section(agreed: Option<&Agreed>) -> Option<(usize, &Section)> {
    agreed?.description.sections.iter().enumerate().find(|(_, section)| !section.is_rejected)
}

fn names_of(section: &Section) -> Option<Credentials> {
    Some(Credentials { fragment: section.fragment.clone()?, password: section.password.clone()? })
}

impl Peer {
    pub fn is_closed(&self) -> bool {
        self.session.borrow().state() == Signaling::Closed
    }

    /// Whether it has ports.
    pub fn is_running(&self) -> bool {
        self.line.borrow().is_some()
    }

    pub fn follow(&self, order: Order) {
        match &*self.line.borrow() {
            Some(line) => line.follow(order),
            None if self.is_closed() => {}
            None => self.early.borrow_mut().push(order),
        }
    }

    /// Takes back that a channel is wanted, if nobody knows of it yet.
    pub fn forget_early(&self, number: u64) -> bool {
        let is_it = |order: &Order| matches!(order, Order::Open { channel, .. } if *channel == number);
        let mut early = self.early.borrow_mut();
        let before = early.len();
        early.retain(|order| !is_it(order));
        early.len() < before
    }

    /// Ends everything without telling scripts.
    pub fn end(&self) {
        self.session.borrow_mut().close();
        self.line.take();
        self.early.take();
        self.operations.take();
        self.pairs.borrow().iter().for_each(|pair| pair.fall_silent());
        [&self.ice, &self.dtls, &self.sctp, &self.state].iter().for_each(|state| state.set("closed"));
    }

    // Channels.

    pub fn add_channel(&self, cx: &Cx, number: u64, object: Value) {
        cx.world.hold_new(object);
        self.channels.borrow_mut().push((number, object));
    }

    /// Gives channels the numbers that the connection will give them as well, which
    /// scripts want to know at once: <https://www.rfc-editor.org/rfc/rfc8832#section-6>
    pub fn number_channels(&self, cx: &Cx) {
        let Some(begins) = self.begins.get().filter(|_| self.sctp.get() != "new") else { return };
        let all = self.all_channels(cx);
        for (_, channel) in all.iter().filter(|(_, it)| it.stream.get().is_none()) {
            let is_free = |number: &u16| all.iter().all(|(_, it)| it.stream.get() != Some(*number));
            channel.stream.set((u16::from(!begins)..u16::MAX).step_by(2).find(is_free));
        }
    }

    pub fn count_channel(&self, is_open: bool) {
        let [opened, closed] = self.channel_counts.get();
        self.channel_counts.set([opened + u32::from(is_open), closed + u32::from(!is_open)]);
    }

    pub fn drop_channel(&self, number: u64) {
        self.channels.borrow_mut().retain(|it| it.0 != number);
    }

    pub fn channel(&self, cx: &Cx, number: u64) -> Option<(Value, Rc<Channel>)> {
        let object = self.channels.borrow().iter().find(|it| it.0 == number)?.1;
        Some((object, cx.state_of(object)?))
    }

    pub fn all_channels(&self, cx: &Cx) -> Vec<(Value, Rc<Channel>)> {
        let all = self.channels.borrow();
        all.iter().filter_map(|(_, object)| Some((*object, cx.state_of(*object)?))).collect()
    }

    // States.

    /// Changes both states before scripts hear of either:
    /// <https://w3c.github.io/webrtc-pc/#rtcicetransport>
    pub fn set_ice(&self, cx: &mut Cx, object: Value, state: &'static str) {
        if self.is_closed() || self.ice.replace(state) == state {
            return;
        }
        let whole = self.whole_state();
        let has_changed = self.state.replace(whole) != whole;
        if let Some(parts) = self.parts.get() {
            events::fire(cx, parts.ice, "statechange", false, false);
        }
        if !self.is_closed() {
            events::fire(cx, object, "iceconnectionstatechange", false, false);
        }
        if has_changed && !self.is_closed() {
            events::fire(cx, object, "connectionstatechange", false, false);
        }
    }

    pub fn set_dtls(&self, cx: &mut Cx, state: &'static str) {
        if !self.is_closed()
            && self.dtls.replace(state) != state
            && let Some(parts) = self.parts.get()
        {
            events::fire(cx, parts.dtls, "statechange", false, false);
        }
    }

    pub fn set_sctp(&self, cx: &mut Cx, state: &'static str) {
        if !self.is_closed()
            && self.sctp.replace(state) != state
            && let Some(parts) = self.parts.get()
        {
            events::fire(cx, parts.sctp, "statechange", false, false);
        }
    }

    /// <https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnectionstate>
    fn whole_state(&self) -> &'static str {
        match (self.ice.get(), self.dtls.get()) {
            ("failed", _) | (_, "failed") => "failed",
            ("disconnected", _) => "disconnected",
            ("new", "new" | "closed") => "new",
            ("connected" | "completed", "connected" | "closed") => "connected",
            _ => "connecting",
        }
    }

    pub fn update_state(&self, cx: &mut Cx, object: Value) {
        let state = self.whole_state();
        if !self.is_closed() && self.state.replace(state) != state {
            events::fire(cx, object, "connectionstatechange", false, false);
        }
    }

    fn set_gathering(&self, cx: &mut Cx, object: Value, state: &'static str) {
        if self.gathering.replace(state) == state {
            return;
        }
        if let Some(parts) = self.parts.get() {
            events::fire(cx, parts.ice, "gatheringstatechange", false, false);
        }
        events::fire(cx, object, "icegatheringstatechange", false, false);
    }

    /// Tells scripts soon if something is not agreed on yet:
    /// <https://w3c.github.io/webrtc-pc/#dfn-update-the-negotiation-needed-flag>
    pub fn check_negotiation(self: &Rc<Self>, cx: &mut Cx, object: Value) {
        if !self.operations.borrow().is_empty() {
            self.checks_later.set(true);
            return;
        }
        let (window, own) = (cx.window(), self.clone());
        cx.world.clone().queue_for(Some(&window), vec![object], move |cx, values| {
            if !own.operations.borrow().is_empty() {
                own.checks_later.set(true);
                return;
            }
            let (state, needs) = {
                let session = own.session.borrow();
                (session.state(), session.needs_negotiation())
            };
            if state == Signaling::Stable && own.needs_negotiation.replace(needs) != needs && needs {
                events::fire(cx, values[0], "negotiationneeded", false, false);
            }
        });
    }

    // Candidates.

    /// Looks for own addresses once a description of this side counts.
    fn gather(self: &Rc<Self>, cx: &mut Cx, object: Value) {
        let fragment = open_section(self.session.borrow().local()).and_then(|(_, it)| it.fragment.clone());
        if fragment.is_none() || *self.gathered_for.borrow() == fragment {
            return;
        }
        self.gathered_for.replace(fragment);
        let is_blocked = *self.is_blocked.get_or_init(|| !policy::allows_webrtc(cx));
        let (window, own) = (cx.window(), self.clone());
        cx.world.clone().queue_for(Some(&window), vec![object], move |cx, values| {
            if own.is_closed() {
                return;
            }
            own.set_gathering(cx, values[0], "gathering");
            if is_blocked {
                own.has_gathered(cx, values[0]);
            }
        });
        if is_blocked {
            return;
        }
        self.start(cx);
        let may_know = [Permission::Camera, Permission::Microphone];
        let config = self.config.borrow();
        self.follow(Order::Gather(Settings {
            space: cx.policies().space(),
            shows_addresses: may_know.into_iter().any(|it| permit(cx, it) == Permit::Granted),
            is_relayed: config.policy == "relay",
            servers: config.all_servers(),
        }));
    }

    fn start(&self, cx: &Cx) {
        if self.is_running() {
            return;
        }
        let (post, id) = (cx.world.post.clone(), self.id);
        let tell = move |said| post.send(move |world, _| live::hear(world, id, said));
        let line = Line::new(cx.window().view.loader(), tell);
        self.early.take().into_iter().for_each(|order| line.follow(order));
        self.line.replace(Some(line));
    }

    /// There is an own address that others may try.
    pub fn found(&self, cx: &mut Cx, object: Value, own: &Own) {
        let Some(fragment) = self.gathered_for.borrow().clone() else { return };
        let place = open_section(self.session.borrow().local()).map(|(index, it)| (index, it.mid.clone()));
        let Some((index, mid)) = place else { return };
        let number = self.own.borrow().iter().filter(|it| it.fragment == fragment).count();
        // What costs less comes first, and the newer protocol before the older one.
        let (kind, preference, relay_protocol) = match own.relay {
            Some(Protocol::Udp) => (CandidateKind::Relay, 2, Some("udp")),
            Some(Protocol::Tcp) => (CandidateKind::Relay, 1, Some("tcp")),
            Some(Protocol::Tls) => (CandidateKind::Relay, 0, Some("tls")),
            None if own.server.is_some() => (CandidateKind::ServerReflexive, 100, None),
            None => (CandidateKind::Host, 126_u32, None),
        };
        let local = u32::from(u16::MAX) - 2 * number as u32 - u32::from(own.address.is_ipv4());
        let nothing = if own.address.is_ipv4() { "0.0.0.0" } else { "::" };
        let candidate = Candidate {
            foundation: (number + 1).to_string(),
            component: 1,
            protocol: "udp".to_owned(),
            priority: (preference << 24) | (local << 8) | 255,
            address: own.shown.clone(),
            port: own.address.port(),
            kind,
            // This would say what the other one hides.
            related: (kind != CandidateKind::Host).then(|| (nothing.to_owned(), 0)),
            tcp_kind: None,
            fragment: Some(fragment.clone()),
        };
        let given = Given {
            text: candidate.to_string(),
            mid,
            index: u16::try_from(index).ok(),
            fragment: Some(fragment.clone()),
            relay_protocol,
            url: own.server.clone(),
        };
        self.own.borrow_mut().push(Known { fragment, index, given: given.clone(), is_written: false });
        tell_candidate(cx, object, Some(given));
    }

    pub fn has_gathered(&self, cx: &mut Cx, object: Value) {
        if self.gathering.get() != "gathering" {
            return;
        }
        let place = open_section(self.session.borrow().local()).map(|(index, it)| (index, it.mid.clone()));
        if let Some((index, mid)) = place {
            let fragment = self.gathered_for.borrow().clone();
            let index = u16::try_from(index).ok();
            tell_candidate(cx, object, Some(Given { mid, index, fragment, ..Given::default() }));
        }
        if self.is_closed() {
            return;
        }
        self.set_gathering(cx, object, "complete");
        if !self.is_closed() {
            tell_candidate(cx, object, None);
        }
    }

    pub fn candidates(&self, is_own: bool) -> Vec<Given> {
        let names = self.names();
        let names = names.map(|(own, other)| if is_own { own.fragment } else { other.fragment });
        let all = if is_own { self.own.borrow() } else { self.others.borrow() };
        all.iter().filter(|it| Some(&it.fragment) == names.as_ref()).map(|it| it.given.clone()).collect()
    }

    /// The names for ICE of both sides that are in use.
    pub fn names(&self) -> Option<(Credentials, Credentials)> {
        self.connected.borrow().clone()
    }

    fn add_other(&self, index: usize, fragment: &str, given: Given, is_written: bool) {
        let Some(candidate) = Candidate::read(&given.text) else { return };
        let fragment = fragment.to_owned();
        self.follow(Order::Other(Candidate { fragment: Some(fragment.clone()), ..candidate }));
        self.others.borrow_mut().push(Known { fragment, index, given, is_written });
    }

    // Descriptions.

    /// What a description is and says, with candidates that came since.
    fn text(&self, is_own: bool, agreed: &Agreed) -> String {
        let mut text = agreed.text.to_string();
        let all = if is_own { self.own.borrow() } else { self.others.borrow() };
        for (index, section) in agreed.description.sections.iter().enumerate() {
            let Some(fragment) = section.fragment.as_ref().filter(|_| !section.is_rejected) else { continue };
            let new = all.iter().filter(|it| it.index == index && it.fragment == *fragment && !it.is_written);
            let new: Vec<String> = new.map(|it| it.given.text.clone()).collect();
            let has_all = if is_own {
                let is_first = open_section(Some(agreed)).is_some_and(|it| it.0 == index);
                let is_it = self.gathered_for.borrow().as_ref() == Some(fragment);
                is_first && is_it && self.gathering.get() == "complete"
            } else {
                self.complete.borrow().contains(fragment) && !section.has_all_candidates
            };
            if has_all || !new.is_empty() {
                text = with_candidates(&text, index, &new, has_all);
            }
        }
        text
    }

    /// Takes a description of one side: <https://w3c.github.io/webrtc-pc/#set-description>
    fn describe(
        self: &Rc<Self>,
        cx: &mut Cx,
        object: Value,
        is_own: bool,
        kind: Option<Kind>,
        sdp: &str,
    ) -> JsResult {
        let before = self.session.borrow().state();
        let kind = kind.unwrap_or(match before {
            Signaling::Stable | Signaling::LocalOffer | Signaling::RemotePranswer => Kind::Offer,
            _ => Kind::Answer,
        });
        let result = {
            let mut session = self.session.borrow_mut();
            if is_own { session.set_local(kind, sdp) } else { session.set_remote(kind, sdp) }
        };
        let changes = match result {
            Ok(changes) => changes,
            Err(fault) => return Err(Error::Exception(show_fault(cx, fault))),
        };
        let news = self.take_changes(cx, object, changes)?;
        if kind == Kind::Rollback {
            let session = self.session.borrow();
            let fragment = open_section(session.local()).and_then(|(_, it)| it.fragment.clone());
            if self.connected.borrow().is_none() {
                self.sctp.set("new");
            }
            let is_new = fragment.is_none();
            self.gathered_for.replace(fragment);
            if is_new {
                self.set_gathering(cx, object, "new");
            }
        } else {
            self.make_parts(cx)?;
            if is_own {
                self.gather(cx, object);
            } else {
                self.take_candidates();
            }
            if kind != Kind::Offer {
                self.connect(cx, object)?;
            }
        }
        self.update_voices(cx);
        let after = self.session.borrow().state();
        // An own offer that gives way passes through the state before it.
        let takes_back = !is_own && kind == Kind::Offer && before == Signaling::LocalOffer;
        if after == Signaling::Stable {
            self.needs_negotiation.set(false);
            self.checks_later.set(true);
        }
        if takes_back {
            self.seen.set(Some(Signaling::Stable));
            events::fire(cx, object, "signalingstatechange", false, false);
            self.seen.set(None);
        }
        if before != after && !self.is_closed() {
            events::fire(cx, object, "signalingstatechange", false, false);
        }
        transceiver::tell(cx, object, self, news);
        Ok(Value::Undefined)
    }

    /// Makes the objects for the transport once a description wants one.
    fn make_parts(self: &Rc<Self>, cx: &mut Cx) -> JsResult<()> {
        let has_data = {
            let session = self.session.borrow();
            let last = [session.pending_local.as_ref(), session.pending_remote.as_ref()];
            let last = last.into_iter().flatten().chain(session.local()).chain(session.remote()).next();
            let sections = last.iter().flat_map(|it| &it.description.sections);
            sections.filter(|it| !it.is_rejected).any(|it| it.media == Media::Data)
        };
        if self.parts.get().is_none() {
            let parts = Parts::make(cx, self)?;
            [parts.ice, parts.dtls, parts.sctp].into_iter().for_each(|it| cx.world.hold_new(it));
            self.parts.set(Some(parts));
        }
        match self.sctp.get() {
            "new" if has_data => self.sctp.set("connecting"),
            // The other side wants no data.
            "connecting" if !has_data => self.sctp.set("new"),
            _ => {}
        }
        Ok(())
    }

    /// Takes the candidates that are in the description of the other side.
    fn take_candidates(&self) {
        let description = self.session.borrow().remote().map(|it| it.description.clone());
        for (index, section) in description.iter().flat_map(|it| it.sections.iter().enumerate()) {
            let Some(fragment) = section.fragment.as_ref().filter(|_| !section.is_rejected) else { continue };
            for candidate in &section.candidates {
                let given = Given {
                    text: candidate.to_string(),
                    mid: section.mid.clone(),
                    index: u16::try_from(index).ok(),
                    fragment: Some(fragment.clone()),
                    ..Given::default()
                };
                let is_known = |it: &Known| it.given.text == given.text && it.fragment == *fragment;
                if !self.others.borrow().iter().any(is_known) {
                    self.add_other(index, fragment, given, true);
                }
            }
        }
    }

    /// Connects both sides after an answer, or finds new ways between them.
    fn connect(self: &Rc<Self>, cx: &mut Cx, object: Value) -> JsResult<()> {
        let (order, has_data) = {
            let session = self.session.borrow();
            let (Some(local), Some(remote)) = (session.local(), session.remote()) else { return Ok(()) };
            let answers = local.kind != Kind::Offer;
            let answer = if answers { local } else { remote };
            let (Some((_, own)), Some((_, other)), Some((_, last))) =
                (open_section(Some(local)), open_section(Some(remote)), open_section(Some(answer)))
            else {
                return Ok(());
            };
            let (Some(own), Some(names)) = (names_of(own), names_of(other)) else { return Ok(()) };
            let data =
                answer.description.sections.iter().position(|it| it.media == Media::Data && !it.is_rejected);
            if let Some(theirs) = data.and_then(|at| remote.description.sections.get(at)) {
                let most = match theirs.max_message {
                    None => MAX_SENT,
                    Some(0) => usize::MAX,
                    Some(most) => usize::try_from(most).unwrap_or(usize::MAX),
                };
                self.max_sent.set(most.min(MAX_SENT));
            }
            let pair = (own.clone(), names.clone());
            let before = self.connected.replace(Some(pair.clone()));
            let order = match before {
                None => {
                    // Who answers begins, unless it says otherwise.
                    let begins = answers == (last.setup != Some(Setup::Passive));
                    self.decides.set(Some(!answers));
                    self.begins.set(Some(begins));
                    let (codecs, extensions) = session.numbers();
                    Some(Order::Connect(Box::new(Connect {
                        certificate: self.certificate.clone(),
                        own,
                        other: names,
                        fingerprints: other.fingerprints.clone(),
                        decides: !answers,
                        begins,
                        max_message: MAX_MESSAGE,
                        codecs,
                        extensions,
                    })))
                }
                Some(before) if before != pair => Some(Order::Restart { own, other: names }),
                Some(_) => None,
            };
            (order, data.is_some())
        };
        self.number_channels(cx);
        let begins_data = has_data && !self.sends_data.replace(true);
        if *self.is_blocked.get_or_init(|| !policy::allows_webrtc(cx)) {
            let (window, own) = (cx.window(), self.clone());
            cx.world.clone().queue_for(Some(&window), vec![object], move |cx, values| {
                if !own.is_closed() {
                    own.set_ice(cx, values[0], "failed");
                }
            });
            return Ok(());
        }
        self.start(cx);
        if begins_data {
            self.follow(Order::StartData);
        }
        order.into_iter().for_each(|order| self.follow(order));
        Ok(())
    }
}

fn tell_candidate(cx: &mut Cx, object: Value, given: Option<Given>) {
    let url = given.as_ref().and_then(|it| it.url.clone());
    let candidate = match given {
        Some(given) => cx.create("RTCIceCandidate", given).unwrap_or_default(),
        None => Value::Null,
    };
    cx.hold(&[candidate]);
    let url = url.map_or(Value::Null, |url| cx.vm.new_string(&url));
    let fields = [("candidate", candidate), ("url", url)];
    let event = events::create(cx, "RTCPeerConnectionIceEvent", "icecandidate", [false; 3], &fields);
    events::dispatch(cx, object, event);
}

/// The error for a description that does not do.
fn show_fault(cx: &mut Cx, fault: Fault) -> Value {
    match fault {
        Fault::Syntax(error) => {
            let problem =
                CallProblem { sdp_line: Some(error.line as f64), ..CallProblem::new("sdp-syntax-error") };
            problem.make(cx, error.message)
        }
        Fault::State(message) => cx.new_exception("InvalidStateError", message),
        Fault::Access(message) => cx.new_exception("InvalidAccessError", message),
        Fault::Modified => {
            cx.new_exception("InvalidModificationError", "The description is not the one that was made here")
        }
    }
}

// Operations.

/// Does one thing after the other: <https://w3c.github.io/webrtc-pc/#dfn-chain>
fn chain(
    cx: &mut Cx,
    check: impl FnOnce(&Session) -> Result<(), Fault>,
    run: impl FnOnce(&mut Cx, Value, &Rc<Peer>) -> JsResult + 'static,
) -> JsResult {
    let peer = cx.state::<Peer>()?;
    chain_on(cx, (cx.this, Value::Undefined), &peer, check, run)
}

/// The same for the connection of something else, which has to keep a value until then.
pub fn chain_on(
    cx: &mut Cx,
    (object, keeps): (Value, Value),
    peer: &Rc<Peer>,
    check: impl FnOnce(&Session) -> Result<(), Fault>,
    run: impl FnOnce(&mut Cx, Value, &Rc<Peer>) -> JsResult + 'static,
) -> JsResult {
    if peer.is_closed() {
        return cx.throw("InvalidStateError", "The connection is closed");
    }
    // If nothing is before it, what cannot be done is told at once.
    let checked = if peer.operations.borrow().is_empty() { check(&peer.session.borrow()) } else { Ok(()) };
    if let Err(fault) = checked {
        return Err(Error::Exception(show_fault(cx, fault)));
    }
    let promise = new_promise(cx);
    [promise, keeps].into_iter().for_each(|it| cx.world.hold_new(it));
    let is_first = {
        let mut operations = peer.operations.borrow_mut();
        operations.push_back(Operation { run: Some(Box::new(run)), promise, keeps });
        operations.len() == 1
    };
    if is_first {
        go_on(cx, object, peer);
    }
    Ok(promise)
}

/// Does the first thing that waits, in a task of its own.
fn go_on(cx: &mut Cx, object: Value, peer: &Rc<Peer>) {
    let (window, peer) = (cx.window(), peer.clone());
    cx.world.clone().queue_for(Some(&window), vec![object], move |cx, values| {
        let run = peer.operations.borrow_mut().front_mut().and_then(|first| first.run.take());
        let Some(run) = run else { return };
        let result = run(cx, values[0], &peer);
        // Closing forgets all of them.
        let Some(Operation { promise, .. }) = peer.operations.borrow_mut().pop_front() else { return };
        cx.hold(&[promise]);
        match result {
            Ok(value) => resolve(cx, promise, value),
            Err(Error::Exception(error)) => reject(cx, promise, error),
            Err(Error::Terminated) => {}
        }
        let is_last = peer.operations.borrow().is_empty();
        if !is_last {
            go_on(cx, values[0], &peer);
        } else if peer.checks_later.take() {
            peer.check_negotiation(cx, values[0]);
        }
    });
}

/// Calls functions with the result, as scripts wanted before there were promises:
/// <https://w3c.github.io/webrtc-pc/#legacy-interface-extensions>
fn with_callbacks(cx: &mut Cx, promise: JsResult, success: Value, failure: Value) -> JsResult {
    if !cx.vm.is_function(failure) {
        return cx.type_error("The callback is not a function");
    }
    let promise = match promise {
        Ok(promise) => promise,
        Err(Error::Exception(error)) => {
            let promise = new_promise(cx);
            reject(cx, promise, error);
            promise
        }
        Err(Error::Terminated) => return Err(Error::Terminated),
    };
    cx.hold(&[promise]);
    react(cx, promise, &[success, failure], |cx, values, result| {
        let (callback, value) = match result {
            Ok(value) => (values[0], value),
            Err(error) => (values[1], error),
        };
        cx.call_back(callback, Value::Undefined, &[value]);
        Ok(Value::Undefined)
    });
    Ok(resolved(cx, Value::Undefined))
}

/// An offer that is asked for with the older options.
fn create_offer(cx: &mut Cx) -> JsResult {
    let is_old = cx.vm.is_function(cx.arg(0));
    let options = cx.dict(if is_old { 2 } else { 0 })?;
    let restarts = cx.member_bool(options, "iceRestart")?;
    let wants_sound = cx.member_bool(options, "offerToReceiveAudio")?;
    let wants_picture = cx.member_bool(options, "offerToReceiveVideo")?;
    let can_offer = |session: &Session| match session.state() {
        Signaling::Stable | Signaling::LocalOffer => Ok(()),
        _ => Err(Fault::State("An offer cannot be made now")),
    };
    let promise = chain(cx, can_offer, move |cx, object, peer| {
        for (media, is_wanted) in [(Media::Audio, wants_sound), (Media::Video, wants_picture)] {
            let receives = |it: &Transceiver| it.media == media && it.direction.receives();
            let has = peer.session.borrow().transceivers().iter().any(receives);
            if is_wanted && !has {
                transceiver::add_receiving(cx, object, peer, media)?;
            }
        }
        let result = peer.session.borrow_mut().create_offer(restarts);
        answer_with(cx, Kind::Offer, result)
    });
    if is_old { with_callbacks(cx, promise, cx.arg(0), cx.arg(1)) } else { promise }
}

fn create_answer(cx: &mut Cx) -> JsResult {
    let is_old = cx.vm.is_function(cx.arg(0));
    if !is_old {
        cx.dict(0)?;
    }
    let can_answer = |session: &Session| match session.state() {
        Signaling::RemoteOffer | Signaling::LocalPranswer => Ok(()),
        _ => Err(Fault::State("There is no offer to answer")),
    };
    let promise = chain(cx, can_answer, |cx, _, peer| {
        let result = peer.session.borrow_mut().create_answer();
        answer_with(cx, Kind::Answer, result)
    });
    if is_old { with_callbacks(cx, promise, cx.arg(0), cx.arg(1)) } else { promise }
}

fn answer_with(cx: &mut Cx, kind: Kind, made: Result<String, Fault>) -> JsResult {
    match made {
        Ok(text) => description::plain(cx, kind, &text),
        Err(fault) => Err(Error::Exception(show_fault(cx, fault))),
    }
}

fn set_description(cx: &mut Cx, is_own: bool) -> JsResult {
    let (kind, sdp) = description::read(cx, 0)?;
    if kind.is_none() && !is_own {
        return cx.type_error("The description has no type");
    }
    let fits = move |session: &Session| {
        let wanted = if is_own { Signaling::LocalOffer } else { Signaling::RemoteOffer };
        if kind == Some(Kind::Rollback) && session.state() != wanted {
            return Err(Fault::State("There is no offer to take back"));
        }
        Ok(())
    };
    let promise = chain(cx, fits, move |cx, object, peer| peer.describe(cx, object, is_own, kind, &sdp));
    let (success, failure) = (cx.arg(1), cx.arg(2));
    if cx.vm.is_function(success) { with_callbacks(cx, promise, success, failure) } else { promise }
}

/// `addIceCandidate()`
fn add_candidate(cx: &mut Cx) -> JsResult {
    let dict = cx.dict(0)?;
    let given = Given::read(cx, dict)?;
    if !given.text.is_empty() && given.mid.is_none() && given.index.is_none() {
        return cx.type_error("A candidate needs an sdpMid or an sdpMLineIndex");
    }
    let has_other = |session: &Session| match session.remote() {
        Some(_) => Ok(()),
        None => Err(Fault::State("There is no description of the other side yet")),
    };
    let promise = chain(cx, has_other, move |cx, _, peer| {
        let description = peer.session.borrow().remote().map(|it| it.description.clone());
        let Some(description) = description else {
            return cx.throw("InvalidStateError", "There is no description of the other side yet");
        };
        let sections = &description.sections;
        if given.text.is_empty() && given.mid.is_none() && given.index.is_none() {
            // The end counts for all of them, also if none is in use anymore.
            let all = sections.iter().filter_map(|it| it.fragment.clone());
            peer.complete.borrow_mut().extend(all);
            return Ok(Value::Undefined);
        }
        let index = match (&given.mid, given.index) {
            (Some(mid), _) => sections.iter().position(|it| it.mid.as_ref() == Some(mid)),
            (None, Some(index)) => Some(usize::from(index)).filter(|index| *index < sections.len()),
            (None, None) => None,
        };
        let Some((index, section)) = index.and_then(|index| Some((index, sections.get(index)?))) else {
            return cx.throw("OperationError", "There is no such section");
        };
        if section.is_rejected {
            return Ok(Value::Undefined);
        }
        let parts = Candidate::read(&given.text);
        if parts.is_none() && !given.text.is_empty() {
            return cx.throw("OperationError", "The candidate cannot be read");
        }
        let named = given.fragment.clone().or_else(|| parts.and_then(|it| it.fragment));
        let current = section.fragment.clone().unwrap_or_default();
        if named.is_some_and(|named| named != current) {
            return cx.throw("OperationError", "The candidate is for another description");
        }
        if given.text.is_empty() {
            peer.complete.borrow_mut().push(current);
        } else {
            peer.add_other(index, &current, given, false);
        }
        Ok(Value::Undefined)
    });
    let (success, failure) = (cx.arg(1), cx.arg(2));
    if cx.vm.is_function(success) { with_callbacks(cx, promise, success, failure) } else { promise }
}

// Attributes.

/// One of the descriptions, as the same object until it says something else.
fn show(cx: &mut Cx, place: usize) -> JsResult {
    let peer = cx.state::<Peer>()?;
    let found = {
        let session = peer.session.borrow();
        let all = [
            &session.current_local,
            &session.pending_local,
            &session.current_remote,
            &session.pending_remote,
        ];
        all[place].as_ref().map(|it| (it.kind, peer.text(place < 2, it)))
    };
    let Some((kind, sdp)) = found else { return Ok(Value::Null) };
    let known = peer.shown.borrow()[place];
    if let Some(known) = known
        && cx.state_of::<Shown>(known).is_some_and(|it| it.kind == kind && it.sdp == sdp)
    {
        return Ok(cx.vm.keep(known));
    }
    let object = cx.create("RTCSessionDescription", Shown { kind, sdp })?;
    cx.world.hold_new(object);
    peer.shown.borrow_mut()[place] = Some(object);
    Ok(object)
}

fn show_last(cx: &mut Cx, current: usize) -> JsResult {
    match show(cx, current + 1)? {
        Value::Null => show(cx, current),
        pending => Ok(pending),
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let config = Config::read(cx, cx.arg(0), None)?;
    if !cx.world.peers.has_room() {
        return cx.throw("UnknownError", "The page has too many connections");
    }
    let given = config.certificates.first().and_then(|it| cx.state_of::<OwnCertificate>(*it));
    let certificate = given.map(|own| own.certificate.clone()).or_else(Certificate::generate);
    let Some(certificate) = certificate else {
        return cx.throw("OperationError", "No certificate could be made");
    };
    let mut id = [0; 8];
    getrandom::fill(&mut id).expect("a system without random numbers has no encryption either");
    let session = Session::new(Identity {
        id: u64::from_ne_bytes(id) >> 1,
        source_name: random(16),
        fingerprint: certificate.fingerprint().clone(),
        fresh,
        number: || {
            let mut bytes = [0; 4];
            getrandom::fill(&mut bytes).expect("a system without random numbers has no encryption either");
            u32::from_ne_bytes(bytes)
        },
        abilities: Abilities::new(spook_media::has_live_h264()),
        max_message: u64::from(MAX_MESSAGE),
    });
    let object = cx.construct(Peer {
        id: cx.world.next_id(),
        session: RefCell::new(session),
        config: RefCell::new(config),
        certificate,
        line: RefCell::default(),
        early: RefCell::default(),
        operations: RefCell::default(),
        checks_later: Cell::new(false),
        needs_negotiation: Cell::new(false),
        had_channel: Cell::new(false),
        channel_counts: Cell::default(),
        sends_data: Cell::new(false),
        is_blocked: OnceCell::new(),
        gathering: Cell::new("new"),
        ice: Cell::new("new"),
        dtls: Cell::new("new"),
        sctp: Cell::new("new"),
        state: Cell::new("new"),
        decides: Cell::new(None),
        begins: Cell::new(None),
        max_sent: Cell::new(MAX_SENT),
        seen: Cell::new(None),
        gathered_for: RefCell::default(),
        own: RefCell::default(),
        others: RefCell::default(),
        complete: RefCell::default(),
        connected: RefCell::default(),
        parts: Cell::new(None),
        chosen: Cell::new(None),
        channels: RefCell::default(),
        pairs: RefCell::default(),
        streams: RefCell::default(),
        shown: RefCell::default(),
    })?;
    if let (Value::Object(id), Some(peer)) = (object, cx.state_of::<Peer>(object)) {
        cx.world.peers.add(id, cx.window().realm, peer);
    }
    Ok(object)
}

/// <https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-close>
fn close(cx: &mut Cx) -> JsResult {
    let peer = cx.state::<Peer>()?;
    if !peer.is_closed() {
        for (_, channel) in peer.all_channels(cx) {
            channel.ready.set(Ready::Closed);
        }
        peer.channels.take();
        let pairs = peer.pairs.borrow().clone();
        pairs.iter().for_each(|pair| pair.end_quietly(cx));
        peer.end();
        cx.world.peers.remove(peer.id);
    }
    Ok(Value::Undefined)
}

pub const CONNECTION: Interface =
    interface("RTCPeerConnection").extends("EventTarget").constructor(0, construct).members(&[
        Static("generateCertificate", 1, |cx| {
            let result = certificate::generate(cx);
            crate::webidl::promise_for(cx.vm, result)
        }),
        Async("createOffer", 0, create_offer),
        Async("createAnswer", 0, create_answer),
        Async("setLocalDescription", 0, |cx| set_description(cx, true)),
        Async("setRemoteDescription", 1, |cx| set_description(cx, false)),
        Async("addIceCandidate", 0, add_candidate),
        Get("localDescription", |cx| show_last(cx, 0)),
        Get("currentLocalDescription", |cx| show(cx, 0)),
        Get("pendingLocalDescription", |cx| show(cx, 1)),
        Get("remoteDescription", |cx| show_last(cx, 2)),
        Get("currentRemoteDescription", |cx| show(cx, 2)),
        Get("pendingRemoteDescription", |cx| show(cx, 3)),
        Get("signalingState", |cx| {
            let peer = cx.state::<Peer>()?;
            let state = peer.session.borrow().state();
            let seen = peer.seen.get().filter(|_| state != Signaling::Closed);
            cx.new_string(seen.unwrap_or(state).name())
        }),
        Get("iceGatheringState", |cx| {
            let state = cx.state::<Peer>()?.gathering.get();
            cx.new_string(state)
        }),
        Get("iceConnectionState", |cx| {
            let state = cx.state::<Peer>()?.ice.get();
            cx.new_string(state)
        }),
        Get("connectionState", |cx| {
            let state = cx.state::<Peer>()?.state.get();
            cx.new_string(state)
        }),
        Get("canTrickleIceCandidates", |cx| {
            let peer = cx.state::<Peer>()?;
            let session = peer.session.borrow();
            let trickles = |it: &Agreed| it.description.sections.iter().any(|section| section.trickles);
            Ok(session.remote().map_or(Value::Null, |it| trickles(it).into()))
        }),
        Get("sctp", |cx| {
            let peer = cx.state::<Peer>()?;
            let parts = peer.parts.get().filter(|_| peer.sctp.get() != "new");
            Ok(parts.map_or(Value::Null, |parts| parts.sctp))
        }),
        Method("restartIce", 0, |cx| {
            let peer = cx.state::<Peer>()?;
            // Before the first description there is nothing to do again.
            if !peer.is_closed() && peer.session.borrow().local().is_some() {
                peer.session.borrow_mut().restart();
                peer.check_negotiation(cx, cx.this);
            }
            Ok(Value::Undefined)
        }),
        Method("getConfiguration", 0, |cx| {
            let config = cx.state::<Peer>()?.config.borrow().clone();
            config.show(cx)
        }),
        Method("setConfiguration", 0, |cx| {
            let peer = cx.state::<Peer>()?;
            if peer.is_closed() {
                return cx.throw("InvalidStateError", "The connection is closed");
            }
            let before = peer.config.borrow().clone();
            let has_gathered = peer.session.borrow().local().is_some();
            let config = Config::read(cx, cx.arg(0), Some((&before, has_gathered)))?;
            peer.config.replace(config);
            Ok(Value::Undefined)
        }),
        Method("createDataChannel", 1, channel::create),
        Async("getStats", 0, stats::of_connection),
        Method("addTrack", 1, transceiver::add_track),
        Method("removeTrack", 1, transceiver::remove_track),
        Method("addTransceiver", 1, transceiver::add_transceiver),
        Method("getTransceivers", 0, |cx| transceiver::list(cx, 0)),
        Method("getSenders", 0, |cx| transceiver::list(cx, 1)),
        Method("getReceivers", 0, |cx| transceiver::list(cx, 2)),
        Method("close", 0, close),
        Handler("onnegotiationneeded"),
        Handler("onicecandidate"),
        Handler("onicecandidateerror"),
        Handler("onsignalingstatechange"),
        Handler("oniceconnectionstatechange"),
        Handler("onicegatheringstatechange"),
        Handler("onconnectionstatechange"),
        Handler("ondatachannel"),
        Handler("ontrack"),
    ]);
