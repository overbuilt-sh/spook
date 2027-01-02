//! One connection to the other side: ICE, DTLS and data channels.
//!
//! It has neither sockets nor a clock. It is given packets and the time, and says what
//! to send and when it wants to be asked again.

#[cfg(test)]
mod tests;

mod flow;

pub use flow::{Flow, Repeats};

use crate::candidate;
use crate::picture;
use crate::sdp::{Codec, Extension, Fingerprint};
use crate::session::Credentials;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;
use str0m::bwe::BweKind;
use str0m::channel::{ChannelConfig, ChannelId, Reliability};
use str0m::config::{CryptoProvider, DtlsCert};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, IceCreds, Input, Output, Rtc, RtcConfig};

/// The only way to make a fingerprint that is trusted. SHA-1 is too weak.
const HASH: &str = "sha-256";

/// The longest message that can be sent, whatever the other side takes. One that is
/// longer would end the whole connection, as `str0m` cannot be told of other limits.
pub const MAX_SENT: usize = 1 << 16;

/// Says that the certificate is not the one that was announced, before there is any
/// encryption: <https://www.rfc-editor.org/rfc/rfc5246#section-7.2>
const REFUSAL: [u8; 15] = [21, 254, 253, 0, 0, 0, 0, 0, 0, 255, 255, 0, 2, 2, 42];

/// Whether the other side ends the handshake.
fn is_refusal(bytes: &[u8]) -> bool {
    matches!(bytes, [21, 254, 253 | 255, 0, 0, _, _, _, _, _, _, 0, 2, 2, _, ..])
}

/// What proves who somebody is. The other side knows its fingerprint.
#[derive(Clone, Debug)]
pub struct Certificate {
    inner: DtlsCert,
    fingerprint: Fingerprint,
}

impl Certificate {
    /// Makes a new one, which takes some time.
    pub fn generate() -> Option<Self> {
        let provider = str0m::crypto::from_feature_flags();
        let inner = provider.dtls_provider.generate_certificate()?;
        let bytes = provider.sha256_provider.sha256(&inner.certificate).to_vec();
        Some(Self { inner, fingerprint: Fingerprint { algorithm: HASH.to_owned(), bytes } })
    }

    /// As DER.
    pub fn bytes(&self) -> &[u8] {
        &self.inner.certificate
    }

    pub const fn fingerprint(&self) -> &Fingerprint {
        &self.fingerprint
    }
}

/// How the ways between both sides are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ways {
    New,
    Checking,
    Connected,
    Completed,
    Disconnected,
}

/// How a data channel treats messages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelKind {
    pub label: String,
    pub protocol: String,
    pub is_unordered: bool,
    /// How long a message is tried, in milliseconds.
    pub lifetime: Option<u16>,
    /// How often a message is sent again. Only one of both counts.
    pub repeats: Option<u16>,
    /// Its number, if both sides agreed on it by themselves.
    pub agreed: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    Ways(Ways),
    /// Both know each other now, and everything is encrypted.
    Secured,
    /// The number that both sides have for a channel of this side.
    Stream {
        channel: u32,
        stream: u16,
    },
    /// A channel can be used. One of the other side says what it is.
    Opened {
        channel: u32,
        stream: Option<u16>,
        kind: Option<ChannelKind>,
    },
    Message {
        channel: u32,
        is_binary: bool,
        bytes: Vec<u8>,
    },
    /// How many bytes of a channel did not arrive yet.
    Left {
        channel: u32,
        bytes: usize,
    },
    Closed {
        channel: u32,
    },
    /// The other side said goodbye.
    Ended,
    /// A packet with sound.
    Sound {
        /// The section that it belongs to.
        mid: String,
        source: u32,
        /// Numbers and times never start again.
        number: u64,
        time: u64,
        level: Option<i8>,
        bytes: Vec<u8>,
    },
    /// A packet with a part of a picture. Empty ones only fill the line.
    Picture {
        mid: String,
        source: u32,
        number: u64,
        time: u64,
        kind: picture::Kind,
        /// Whether the picture ends with it.
        is_last: bool,
        bytes: Vec<u8>,
    },
    /// The other side wants a picture of this section that needs no other.
    WantsKey {
        mid: String,
    },
    /// How many bits a second the connection seems to carry.
    Room(u64),
    /// Nothing comes of this connection anymore.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// The own address that it leaves from.
    pub from: SocketAddr,
    pub to: SocketAddr,
    pub bytes: Vec<u8>,
}

/// What has to happen after something changed.
#[derive(Debug, Default)]
pub struct Turn {
    pub packets: Vec<Packet>,
    pub news: Vec<News>,
    /// When to ask again, if nothing comes before.
    pub next: Option<Instant>,
}

/// What a connection begins with.
pub struct Start<'a> {
    pub certificate: &'a Certificate,
    pub own: &'a Credentials,
    pub other: &'a Credentials,
    pub fingerprints: &'a [Fingerprint],
    /// Whether this side made the first offer, and so decides which way is taken.
    pub decides: bool,
    /// Whether this side begins with DTLS.
    pub begins: bool,
    /// The longest message that is taken.
    pub max_message: u32,
    /// What numbers in packets with sound and pictures mean, as far as it is agreed on.
    pub codecs: &'a [Codec],
    pub extensions: &'a [Extension],
}

struct Channel {
    number: u32,
    id: ChannelId,
    stream: Option<u16>,
    is_open: bool,
    /// Whether it closes once everything arrived.
    is_closing: bool,
    /// What does not fit into the connection yet.
    queue: VecDeque<(bool, Vec<u8>)>,
    queued: usize,
    left: usize,
}

pub struct Link {
    rtc: Rtc,
    channels: Vec<Channel>,
    last: u32,
    has_failed: bool,
    /// Whether the end was told.
    was_told: bool,
    /// Whether both sides have proven who they are.
    is_secured: bool,
    /// From where to where the last encrypted packet went.
    way: Option<(SocketAddr, SocketAddr)>,
    was_refused: bool,
    /// Whether this side does not trust the other one.
    refuses: bool,
    /// Says so again, where the other side still tries.
    refusal: Option<Packet>,
    flows: Vec<flow::Open>,
    /// Which codec each number is, for pictures.
    kinds: Vec<(u8, picture::Kind)>,
    /// The addresses of both sides since the last start.
    addresses: Vec<Candidate>,
    /// Whether no way was found since the last start.
    is_looking: bool,
}

impl Link {
    /// `None` if the other side cannot prove who it is.
    pub fn new(start: &Start<'_>, now: Instant) -> Option<Self> {
        let theirs = start.fingerprints.iter().find(|it| it.algorithm == HASH)?;
        let provider: CryptoProvider = str0m::crypto::from_feature_flags();
        let mut config = RtcConfig::new()
            .set_crypto_provider(Arc::new(provider))
            .set_dtls_cert(start.certificate.inner.clone())
            .set_local_ice_credentials(credentials(start.own))
            .set_sctp_max_message_size(start.max_message)
            .set_rtp_mode(true)
            .clear_codecs()
            .enable_bwe(Some(flow::FIRST_RATE.into()))
            .set_extension_map(flow::meanings(start.extensions));
        flow::register(config.codec_config(), start.codecs);
        let kinds = flow::register_pictures(config.codec_config(), start.codecs);
        let mut rtc = config.build(now);
        let mut api = rtc.direct_api();
        api.set_remote_fingerprint(str0m::config::Fingerprint {
            hash_func: theirs.algorithm.clone(),
            bytes: theirs.bytes.clone(),
        });
        api.set_remote_ice_credentials(credentials(start.other));
        api.set_ice_controlling(start.decides);
        // Sound and pictures may come later than data. Only packets that want an answer
        // get one, and without it the other side sends as little as it can.
        api.enable_twcc_feedback();
        api.start_dtls(start.begins).ok()?;
        Some(Self {
            rtc,
            channels: Vec::new(),
            last: 0,
            has_failed: false,
            was_told: false,
            is_secured: false,
            way: None,
            was_refused: false,
            refuses: false,
            refusal: None,
            flows: Vec::new(),
            kinds,
            addresses: Vec::new(),
            is_looking: true,
        })
    }

    /// Both sides want to send data. `begins` is that of the start.
    pub fn start_data(&mut self, begins: bool) {
        self.guard(|link| link.rtc.direct_api().start_sctp(begins));
    }

    /// Looks for new ways with new names. Both sides have to add their addresses again.
    /// What is sent goes the old way until there is a new one.
    pub fn restart(&mut self, own: &Credentials, other: &Credentials) {
        self.guard(|link| {
            let mut api = link.rtc.direct_api();
            api.set_local_ice_credentials(credentials(own));
            api.set_remote_ice_credentials(credentials(other));
            // The old way would stay the chosen one until it is given up, which takes
            // long, and the other side may have left it already.
            for address in std::mem::take(&mut link.addresses) {
                api.invalidate_candidate(&address);
            }
            link.is_looking = true;
        });
    }

    /// Adds an own address. `base` is that of the socket behind it.
    pub fn add_own(&mut self, kind: candidate::Kind, address: SocketAddr, base: SocketAddr) {
        let candidate = match kind {
            candidate::Kind::Host => Candidate::host(address, Protocol::Udp),
            candidate::Kind::ServerReflexive => Candidate::server_reflexive(address, base, Protocol::Udp),
            candidate::Kind::Relay => Candidate::relayed(address, base, Protocol::Udp),
            candidate::Kind::PeerReflexive => return,
        };
        if let Ok(candidate) = candidate {
            self.guard(|link| {
                link.addresses.push(candidate.clone());
                link.rtc.add_local_candidate(candidate);
            });
        }
    }

    /// Adds an address of the other side. `address` is what its name stands for.
    pub fn add_other(&mut self, candidate: &candidate::Candidate, address: SocketAddr) {
        if candidate.protocol != "udp" || candidate.component != 1 {
            return;
        }
        let plain = candidate::Candidate {
            address: address.ip().to_string(),
            port: address.port(),
            related: None,
            tcp_kind: None,
            ..candidate.clone()
        };
        if let Ok(candidate) = Candidate::from_sdp_string(&plain.to_string()) {
            self.guard(|link| {
                link.addresses.push(candidate.clone());
                link.rtc.add_remote_candidate(candidate);
            });
        }
    }

    /// Takes a packet that came to the own address `to`.
    pub fn receive(&mut self, now: Instant, from: SocketAddr, to: SocketAddr, bytes: &[u8]) {
        // Anybody can send anything, so what cannot be read is no reason to stop.
        let Ok(contents) = bytes.try_into() else { return };
        // Later, this would be encrypted, and others could say it.
        if !self.is_secured && self.way == Some((to, from)) && is_refusal(bytes) {
            self.was_refused = true;
            return;
        }
        // The first time may have been lost, or came another way. One that refuses gets
        // no answer, or this would never end.
        if self.refuses && bytes.first().is_some_and(|it| (20..64).contains(it) && *it != REFUSAL[0]) {
            self.refusal = Some(Packet { from: to, to: from, bytes: REFUSAL.to_vec() });
            return;
        }
        let input =
            Input::Receive(now, Receive { proto: Protocol::Udp, source: from, destination: to, contents });
        self.guard(|link| {
            if link.rtc.accepts(&input) {
                let _ = link.rtc.handle_input(input);
            }
        });
    }

    /// Opens a channel, and gives the number that news have.
    pub fn open(&mut self, kind: &ChannelKind) -> Option<u32> {
        let reliability = match (kind.lifetime, kind.repeats) {
            (Some(lifetime), _) => Reliability::MaxPacketLifetime { lifetime },
            (None, Some(retransmits)) => Reliability::MaxRetransmits { retransmits },
            (None, None) => Reliability::Reliable,
        };
        let config = ChannelConfig {
            label: kind.label.clone(),
            ordered: !kind.is_unordered,
            reliability,
            negotiated: kind.agreed,
            protocol: kind.protocol.clone(),
        };
        let id = self.guard(|link| link.rtc.direct_api().create_data_channel(config))?;
        Some(self.know(id))
    }

    fn know(&mut self, id: ChannelId) -> u32 {
        self.last += 1;
        self.channels.push(Channel {
            number: self.last,
            id,
            stream: None,
            is_open: false,
            is_closing: false,
            queue: VecDeque::new(),
            queued: 0,
            left: 0,
        });
        self.last
    }

    /// Sends a message, after all that wait already. One that is too long is left out,
    /// and scripts have to hear of that before.
    pub fn send(&mut self, channel: u32, is_binary: bool, bytes: Vec<u8>) {
        // `sctp-proto` 0.10 and 0.11 count an empty message and do not send it, and the
        // other side then waits for it forever. Losing only that one is better.
        if bytes.is_empty() || bytes.len() > MAX_SENT {
            return;
        }
        if let Some(channel) = self.channels.iter_mut().find(|it| it.number == channel && !it.is_closing) {
            channel.queued += bytes.len();
            channel.left += bytes.len();
            channel.queue.push_back((is_binary, bytes));
        }
    }

    /// Closes a channel once everything in it arrived.
    pub fn close(&mut self, channel: u32) {
        if let Some(channel) = self.channels.iter_mut().find(|it| it.number == channel) {
            channel.is_closing = true;
        }
    }

    /// Tells the other side that this is over. The last packets are in the next turn.
    pub fn end(&mut self) {
        self.guard(|link| {
            let _ = link.rtc.close();
        });
    }

    /// Goes on, and says what follows. Has to be called after everything else here.
    pub fn turn(&mut self, now: Instant) -> Turn {
        let mut turn = Turn::default();
        if self.was_told {
            turn.packets.extend(self.refusal.take());
            return turn;
        }
        let went_well = self.guard(|link| {
            if link.was_refused {
                return Err("The other side does not trust the certificate".to_owned());
            }
            link.rtc.handle_input(Input::Timeout(now)).map_err(|error| error.to_string())?;
            loop {
                let next = link.poll(&mut turn)?;
                if !link.rtc.is_alive() {
                    link.was_told = true;
                    turn.news.push(News::Ended);
                    return Ok(());
                }
                link.number_streams(&mut turn.news);
                if !link.write(&mut turn)? {
                    turn.next = Some(next);
                    return Ok(());
                }
            }
        });
        let problem = match went_well {
            Some(Ok(())) => return turn,
            Some(Err(problem)) => problem,
            None => "The connection is broken".to_owned(),
        };
        // Otherwise, the other side would wait for a long time.
        self.refuses = !self.is_secured && !self.was_refused;
        if let (true, Some((from, to))) = (self.refuses, self.way) {
            turn.packets.push(Packet { from, to, bytes: REFUSAL.to_vec() });
        }
        (self.has_failed, self.was_told) = (true, true);
        turn.news.push(News::Failed(problem));
        turn.next = None;
        turn
    }

    fn poll(&mut self, turn: &mut Turn) -> Result<Instant, String> {
        loop {
            match self.rtc.poll_output().map_err(|error| error.to_string())? {
                Output::Timeout(next) => return Ok(next),
                Output::Transmit(packet) => {
                    let (from, to, bytes) = (packet.source, packet.destination, packet.contents.to_vec());
                    if bytes.first().is_some_and(|first| (20..64).contains(first)) {
                        self.way = Some((from, to));
                    }
                    turn.packets.push(Packet { from, to, bytes });
                }
                Output::Event(event) => self.hear(event, &mut turn.news),
            }
        }
    }

    fn hear(&mut self, event: Event, news: &mut Vec<News>) {
        match event {
            Event::Connected => {
                self.is_secured = true;
                news.push(News::Secured);
            }
            Event::IceConnectionStateChange(state) => {
                let ways = match state {
                    IceConnectionState::New => Ways::New,
                    IceConnectionState::Connected => Ways::Connected,
                    IceConnectionState::Completed => Ways::Completed,
                    // The addresses of the other side may still come.
                    IceConnectionState::Disconnected if !self.is_looking => Ways::Disconnected,
                    IceConnectionState::Checking | IceConnectionState::Disconnected => Ways::Checking,
                };
                self.is_looking &= !matches!(ways, Ways::Connected | Ways::Completed);
                news.push(News::Ways(ways));
            }
            Event::ChannelOpen(id, label) => {
                let is_own = self.channels.iter().any(|it| it.id == id);
                let number = if is_own { self.number(id) } else { Some(self.know(id)) };
                let Some(number) = number else { return };
                if let Some(channel) = self.channels.iter_mut().find(|it| it.number == number) {
                    channel.is_open = true;
                }
                self.number_streams(news);
                let stream = self.channels.iter().find(|it| it.id == id).and_then(|it| it.stream);
                let kind = (!is_own).then(|| self.kind(id, label));
                news.push(News::Opened { channel: number, stream, kind });
            }
            Event::RtpPacket(packet) => self.heard(&packet, news),
            Event::KeyframeRequest(request) => {
                if let Some(open) = self.flows.iter().find(|it| it.mid() == request.mid) {
                    news.push(News::WantsKey { mid: open.name().to_owned() });
                }
            }
            Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                news.push(News::Room(estimate.as_u64()));
            }
            Event::ChannelData(data) => {
                if let Some(channel) = self.number(data.id) {
                    news.push(News::Message { channel, is_binary: data.binary, bytes: data.data });
                }
            }
            Event::ChannelClose(id) => {
                if let Some(channel) = self.number(id) {
                    self.channels.retain(|it| it.id != id);
                    news.push(News::Closed { channel });
                }
            }
            _ => {}
        }
    }

    fn number_streams(&mut self, news: &mut Vec<News>) {
        for channel in self.channels.iter_mut().filter(|it| it.stream.is_none()) {
            channel.stream = self.rtc.direct_api().sctp_stream_id_by_channel_id(channel.id);
            if let Some(stream) = channel.stream {
                news.push(News::Stream { channel: channel.number, stream });
            }
        }
    }

    fn number(&self, id: ChannelId) -> Option<u32> {
        self.channels.iter().find(|it| it.id == id).map(|it| it.number)
    }

    fn kind(&mut self, id: ChannelId, label: String) -> ChannelKind {
        let Some(channel) = self.rtc.channel(id) else {
            return ChannelKind { label, ..ChannelKind::default() };
        };
        let Some(config) = channel.config() else { return ChannelKind { label, ..ChannelKind::default() } };
        let (lifetime, repeats) = match config.reliability {
            Reliability::Reliable => (None, None),
            Reliability::MaxPacketLifetime { lifetime } => (Some(lifetime), None),
            Reliability::MaxRetransmits { retransmits } => (None, Some(retransmits)),
        };
        ChannelKind {
            label,
            protocol: config.protocol.clone(),
            is_unordered: !config.ordered,
            lifetime,
            repeats,
            agreed: None,
        }
    }

    /// Moves messages into the connection as far as it takes them. Says whether
    /// anything was done.
    fn write(&mut self, turn: &mut Turn) -> Result<bool, String> {
        let mut has_written = false;
        let mut closes = Vec::new();
        for channel in self.channels.iter_mut().filter(|it| it.is_open) {
            let Some(mut inner) = self.rtc.channel(channel.id) else { continue };
            while let Some((is_binary, bytes)) = channel.queue.front() {
                if !inner.write(*is_binary, bytes).map_err(|error| error.to_string())? {
                    break;
                }
                channel.queued -= bytes.len();
                channel.queue.pop_front();
                has_written = true;
            }
            // What the connection took is on its way, for scripts.
            if channel.queued != channel.left {
                channel.left = channel.queued;
                turn.news.push(News::Left { channel: channel.number, bytes: channel.left });
            }
            if channel.is_closing && inner.buffered_amount() == 0 && channel.queue.is_empty() {
                channel.is_open = false;
                closes.push(channel.id);
            }
        }
        for id in closes {
            self.rtc.direct_api().close_data_channel(id);
            has_written = true;
        }
        Ok(has_written)
    }

    /// What is given here should never make the parts below panic. If it does, only
    /// this connection ends.
    fn guard<T>(&mut self, act: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.has_failed {
            return None;
        }
        let done = catch_unwind(AssertUnwindSafe(|| act(self)));
        self.has_failed = done.is_err();
        done.ok()
    }
}

fn credentials(from: &Credentials) -> IceCreds {
    IceCreds { ufrag: from.fragment.clone(), pass: from.password.clone() }
}
