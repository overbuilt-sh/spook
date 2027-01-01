//! Numbers about connections: <https://w3c.github.io/webrtc-stats/>
//!
//! Known gaps: what the other side reports, its certificate, and how long packets take.

use super::channel::Ready;
use super::connection::Peer;
use super::description::Given;
use super::line::Traffic;
use super::transceiver::{Pair, face, object, string};
use super::voice::{Tally, lock};
use crate::capture::Track;
use crate::html::encoding::to_base64;
use crate::performance::origin;
use crate::streams::{new_promise, resolve};
use crate::webidl::Member::{Get, Method, OrderedMap};
use crate::webidl::{Cx, Interface, State, interface};
use spook_calls::candidate::{Candidate, Kind};
use spook_calls::sdp::Media;
use spook_calls::session::Kind as SessionKind;
use spook_js::{JsResult, Tracer, Value};
use std::fmt::Write;
use std::rc::Rc;

const CONNECTION: &str = "P";
const TRANSPORT: &str = "T";
const CERTIFICATE: &str = "C";
const WAY: &str = "W";

struct Report(Vec<(String, Value)>);

impl State for Report {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|(_, value)| tracer.value(*value));
    }
}

/// One value in an entry.
enum Word {
    Text(String),
    Number(f64),
    Is(bool),
}

impl From<&str> for Word {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<String> for Word {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<f64> for Word {
    fn from(number: f64) -> Self {
        Self::Number(number)
    }
}

impl From<u32> for Word {
    fn from(number: u32) -> Self {
        Self::Number(number.into())
    }
}

impl From<u64> for Word {
    fn from(number: u64) -> Self {
        Self::Number(number as f64)
    }
}

impl From<bool> for Word {
    fn from(is: bool) -> Self {
        Self::Is(is)
    }
}

/// An entry, before it is an object.
struct Entry {
    id: String,
    kind: &'static str,
    words: Vec<(&'static str, Word)>,
}

impl Entry {
    fn new(id: impl Into<String>, kind: &'static str) -> Self {
        Self { id: id.into(), kind, words: Vec::new() }
    }

    fn with(mut self, name: &'static str, word: impl Into<Word>) -> Self {
        self.words.push((name, word.into()));
        self
    }

    fn with_some(self, name: &'static str, word: Option<impl Into<Word>>) -> Self {
        match word {
            Some(word) => self.with(name, word),
            None => self,
        }
    }
}

/// What to tell about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum About {
    All,
    Sender(u32),
    Receiver(u32),
}

/// `RTCPeerConnection.getStats()`
pub fn of_connection(cx: &mut Cx) -> JsResult {
    let (given, peer) = (cx.arg(0), cx.state::<Peer>()?);
    if given.is_nullish() {
        return later(cx, &peer, cx.this, About::All);
    }
    if cx.state_of::<Track>(given).is_none() {
        return cx.type_error("That is not a MediaStreamTrack");
    }
    let mut found = Vec::new();
    for pair in &*peer.pairs.borrow() {
        if pair.track.get() == given {
            found.push(About::Sender(pair.key));
        }
        if pair.remote == given {
            found.push(About::Receiver(pair.key));
        }
    }
    match found[..] {
        [about] => later(cx, &peer, cx.this, about),
        _ => cx.throw("InvalidAccessError", "The track is not sent or received exactly once"),
    }
}

/// `getStats()` of a sender or receiver.
pub fn of_pair(cx: &mut Cx, sends: bool) -> JsResult {
    let pair = face(cx)?;
    let about = if sends { About::Sender(pair.key) } else { About::Receiver(pair.key) };
    later(cx, &pair.peer, pair.connection, about)
}

fn later(cx: &mut Cx, peer: &Rc<Peer>, connection: Value, about: About) -> JsResult {
    let (promise, window, peer) = (new_promise(cx), cx.window(), peer.clone());
    cx.world.clone().queue_for(Some(&window), vec![promise, connection], move |cx, values| {
        let report = make(cx, &peer, about).unwrap_or_default();
        resolve(cx, values[0], report);
    });
    Ok(promise)
}

fn make(cx: &mut Cx, peer: &Peer, about: About) -> JsResult {
    let mut all = entries(cx, peer, about);
    if about != About::All {
        // Only what has to do with it, which the entries name themselves.
        let mut wanted: Vec<String> = Vec::new();
        let is_rtp = |it: &&Entry| matches!(it.kind, "outbound-rtp" | "inbound-rtp");
        wanted.extend(all.iter().filter(is_rtp).map(|it| it.id.clone()));
        let mut at = 0;
        while let Some(id) = wanted.get(at).cloned() {
            at += 1;
            for (name, word) in all.iter().filter(|it| it.id == id).flat_map(|it| &it.words) {
                if let Word::Text(other) = word
                    && name.ends_with("Id")
                    && !wanted.contains(other)
                {
                    wanted.push(other.clone());
                }
            }
        }
        all.retain(|it| wanted.contains(&it.id));
    }
    let time = origin(cx) + cx.window().now();
    let mut report = Vec::new();
    for Entry { id, kind, words } in all {
        let (name, kind) = (string(cx, &id), string(cx, kind));
        let mut members = vec![("id", Some(name)), ("timestamp", Some(time.into())), ("type", Some(kind))];
        for (name, word) in words {
            let value = match word {
                Word::Text(text) => string(cx, &text),
                Word::Number(number) => number.into(),
                Word::Is(is) => is.into(),
            };
            members.push((name, Some(value)));
        }
        report.push((id, object(cx, &members).into()));
    }
    cx.create("RTCStatsReport", Report(report))
}

fn entries(cx: &mut Cx, peer: &Peer, about: About) -> Vec<Entry> {
    let mut all = Vec::new();
    let [opened, closed] = peer.channel_counts.get();
    all.push(
        Entry::new(CONNECTION, "peer-connection")
            .with("dataChannelsOpened", opened)
            .with("dataChannelsClosed", closed),
    );
    for (_, channel) in peer.all_channels(cx) {
        // One that is not agreed on yet is not known to both.
        if channel.ready.get() == Ready::Connecting {
            continue;
        }
        let [count, size] = channel.heard.get();
        all.push(
            Entry::new(format!("D{}", channel.number), "data-channel")
                .with("label", channel.kind.label.as_str())
                .with("protocol", channel.kind.protocol.as_str())
                .with_some("dataChannelIdentifier", channel.stream.get().map(u32::from))
                .with("state", channel.ready.get().name())
                .with("messagesSent", channel.said.get())
                .with("bytesSent", channel.sent.get())
                .with("messagesReceived", count)
                .with("bytesReceived", size),
        );
    }
    let pairs = peer.pairs.borrow().clone();
    for pair in &pairs {
        add_pair(cx, &mut all, peer, pair, about);
    }
    if peer.parts.get().is_some() {
        add_transport(&mut all, peer);
    }
    all
}

/// Which candidates of both sides are in use.
pub fn find_way(traffic: &Traffic, owns: &[Given], others: &[Given]) -> Option<(usize, usize)> {
    let (own, other) = traffic.way.as_ref()?;
    let is_same = |it: &Given| {
        Candidate::read(&it.text).is_some_and(|it| it.address == other.address && it.port == other.port)
    };
    let other = others.iter().position(is_same)?;
    (*own < owns.len()).then_some((*own, other))
}

fn add_transport(all: &mut Vec<Entry>, peer: &Peer) {
    let traffic = peer.line.borrow().as_ref().map(|it| it.traffic()).unwrap_or_default();
    let (owns, others) = (peer.candidates(true), peer.candidates(false));
    let way = find_way(&traffic, &owns, &others);
    let Traffic { sent, received, .. } = traffic;
    let fingerprint = peer.certificate.fingerprint();
    // Until both know each other, who made the offer decides.
    let offers = || peer.session.borrow().local().map(|it| it.kind == SessionKind::Offer);
    let role = match peer.decides.get().or_else(offers) {
        None => "unknown",
        Some(true) => "controlling",
        Some(false) => "controlled",
    };
    let begins = match peer.begins.get() {
        None => "unknown",
        Some(true) => "client",
        Some(false) => "server",
    };
    all.push(
        Entry::new(TRANSPORT, "transport")
            .with("packetsSent", sent[0])
            .with("packetsReceived", received[0])
            .with("bytesSent", sent[1])
            .with("bytesReceived", received[1])
            .with("dtlsState", peer.dtls.get())
            .with("iceState", peer.ice.get())
            .with("iceRole", role)
            .with("dtlsRole", begins)
            .with_some("iceLocalUsernameFragment", peer.names().map(|it| it.0.fragment))
            .with_some("selectedCandidatePairId", way.map(|_| WAY))
            .with("localCertificateId", CERTIFICATE),
    );
    if let Some((own, other)) = way {
        all.push(
            Entry::new(WAY, "candidate-pair")
                .with("transportId", TRANSPORT)
                .with("localCandidateId", format!("L{own}"))
                .with("remoteCandidateId", format!("R{other}"))
                .with("state", "succeeded")
                .with("nominated", true)
                .with("packetsSent", sent[0])
                .with("packetsReceived", received[0])
                .with("bytesSent", sent[1])
                .with("bytesReceived", received[1]),
        );
    }
    let sides = [("L", "local-candidate", owns), ("R", "remote-candidate", others)];
    for (letter, kind, side) in sides {
        for (index, given) in side.iter().enumerate() {
            let Some(candidate) = Candidate::read(&given.text) else { continue };
            let name = match candidate.kind {
                Kind::Host => "host",
                Kind::ServerReflexive => "srflx",
                Kind::PeerReflexive => "prflx",
                Kind::Relay => "relay",
            };
            all.push(
                Entry::new(format!("{letter}{index}"), kind)
                    .with("transportId", TRANSPORT)
                    // The same as in the candidate, which hides what the page may not know.
                    .with("address", candidate.address)
                    .with("port", u32::from(candidate.port))
                    .with("protocol", candidate.protocol)
                    .with("candidateType", name)
                    .with("priority", candidate.priority)
                    .with("foundation", candidate.foundation)
                    .with_some("usernameFragment", given.fragment.clone())
                    .with_some("relayProtocol", given.relay_protocol)
                    .with_some("url", given.url.clone()),
            );
        }
    }
    let mut text = String::new();
    for (index, byte) in fingerprint.bytes.iter().enumerate() {
        let _ = write!(text, "{}{byte:02X}", if index == 0 { "" } else { ":" });
    }
    all.push(
        Entry::new(CERTIFICATE, "certificate")
            .with("fingerprint", text)
            .with("fingerprintAlgorithm", fingerprint.algorithm.as_str())
            .with("base64Certificate", to_base64(peer.certificate.bytes())),
    );
}

fn add_pair(cx: &mut Cx, all: &mut Vec<Entry>, peer: &Peer, pair: &Pair, about: About) {
    let now = origin(cx) + cx.window().now();
    let (is_sender, is_receiver) = match about {
        About::All => (true, true),
        About::Sender(key) => (key == pair.key, false),
        About::Receiver(key) => (false, key == pair.key),
    };
    let tally: Tally = lock(&pair.tally).clone();
    let kind = pair.media.name();
    let track = cx.state_of::<Track>(pair.track.get());
    let source = format!("S{}", pair.key);
    if let Some(track) = track.as_ref().filter(|_| is_sender) {
        let entry = Entry::new(source.as_str(), "media-source")
            .with("trackIdentifier", track.id())
            .with("kind", kind);
        all.push(if pair.media == Media::Audio {
            entry
                .with("audioLevel", tally.spoken.level)
                .with("totalAudioEnergy", tally.spoken.energy)
                .with("totalSamplesDuration", seconds(tally.spoken.moments))
        } else {
            let source = &tally.seen.source;
            entry
                .with("width", source.size[0])
                .with("height", source.size[1])
                .with("frames", source.all)
                .with("framesPerSecond", source.rate() as f64)
        });
    }
    let session = peer.session.borrow();
    let Some(transceiver) = session.transceiver(pair.key) else { return };
    let (Some(mid), Some(current)) = (transceiver.mid.clone(), transceiver.current) else { return };
    let codec = session.agreed(&mid).and_then(|it| it.codecs.first());
    let codec_id = codec.map(|it| format!("F{}", it.payload));
    if let (Some(codec), Some(id)) = (codec, &codec_id)
        && (is_sender || is_receiver)
        && all.iter().all(|it| it.id != *id)
    {
        all.push(
            Entry::new(id.as_str(), "codec")
                .with("payloadType", u32::from(codec.payload))
                .with("transportId", TRANSPORT)
                .with("mimeType", format!("{kind}/{}", codec.name))
                .with("clockRate", codec.clock)
                .with_some("channels", (pair.media == Media::Audio).then(|| u32::from(codec.channels)))
                .with_some("sdpFmtpLine", codec.parameters.clone()),
        );
    }
    if is_sender && current.sends() {
        let entry = Entry::new(format!("O{}", transceiver.source), "outbound-rtp")
            .with("ssrc", transceiver.source)
            .with("kind", kind)
            .with("transportId", TRANSPORT)
            .with_some("codecId", codec_id.clone())
            .with("mid", mid.as_str())
            .with_some("mediaSourceId", track.map(|_| source))
            .with("active", pair.is_active())
            .with("packetsSent", tally.sent)
            .with("bytesSent", tally.bytes_sent);
        let seen = &tally.seen;
        all.push(if pair.media == Media::Video {
            entry
                .with("rtxSsrc", transceiver.repeats)
                .with("frameWidth", seen.sent.size[0])
                .with("frameHeight", seen.sent.size[1])
                .with("framesPerSecond", seen.sent.rate() as f64)
                .with("framesEncoded", seen.sent.all)
                .with("framesSent", seen.sent.all)
                .with("keyFramesEncoded", seen.sent.keys)
                .with("totalEncodeTime", seen.sent.time)
                .with("targetBitrate", seen.target)
                .with("pliCount", seen.asked[0])
        } else {
            entry
        });
    }
    let Some((other, _, _, at)) = tally.last.filter(|_| is_receiver) else { return };
    let when = now - at.elapsed().as_secs_f64() * 1000.0;
    let remote = cx.state_of::<Track>(pair.remote);
    let clock = if pair.media == Media::Video { 90_000.0 } else { 48_000.0 };
    let entry = Entry::new(format!("I{other}"), "inbound-rtp")
        .with("ssrc", other)
        .with("kind", kind)
        .with("transportId", TRANSPORT)
        .with_some("codecId", codec_id)
        .with("trackIdentifier", remote.map(|it| it.id().to_owned()).unwrap_or_default())
        .with("mid", mid)
        .with("packetsReceived", tally.received)
        .with("bytesReceived", tally.bytes_received)
        .with("packetsLost", tally.lost)
        .with("jitter", tally.jitter / clock)
        .with("lastPacketReceivedTimestamp", when);
    let seen = &tally.seen;
    all.push(if pair.media == Media::Video {
        entry
            .with("frameWidth", seen.came.size[0])
            .with("frameHeight", seen.came.size[1])
            .with("framesPerSecond", seen.came.rate() as f64)
            .with("framesReceived", seen.came.all + seen.dropped)
            .with("framesDecoded", seen.came.all)
            .with("framesDropped", seen.dropped)
            .with("keyFramesDecoded", seen.came.keys)
            .with("totalDecodeTime", seen.came.time)
            .with("pliCount", seen.asked[1])
    } else {
        entry
            .with("jitterBufferDelay", tally.waited)
            .with("jitterBufferEmittedCount", tally.heard.moments)
            .with("totalSamplesReceived", tally.heard.moments)
            .with("concealedSamples", tally.invented)
            .with("concealmentEvents", tally.gaps)
            .with("audioLevel", tally.heard.level)
            .with("totalAudioEnergy", tally.heard.energy)
            .with("totalSamplesDuration", seconds(tally.heard.moments))
    });
}

fn seconds(moments: u64) -> f64 {
    moments as f64 / 48_000.0
}

fn find(cx: &mut Cx) -> JsResult<Option<Value>> {
    let (report, id) = (cx.state::<Report>()?, cx.string(0)?);
    Ok(report.0.iter().find(|it| it.0 == id).map(|it| it.1))
}

pub const REPORT: Interface = interface("RTCStatsReport").members(&[
    Get("size", |cx| Ok((cx.state::<Report>()?.0.len() as f64).into())),
    OrderedMap(|cx, index| {
        let report = cx.state::<Report>()?;
        let Some((id, value)) = report.0.get(*index) else { return Ok(None) };
        *index += 1;
        Ok(Some((cx.vm.new_string(id), *value)))
    }),
    Method("get", 1, |cx| Ok(find(cx)?.unwrap_or_default())),
    Method("has", 1, |cx| Ok(find(cx)?.is_some().into())),
]);
