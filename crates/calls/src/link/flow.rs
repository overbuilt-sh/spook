//! Sound and pictures in both directions, as packets that the connection encrypts.

use super::{Link, News};
use crate::codecs::{self, parameter, repeated};
use crate::picture::{self, Frame};
use crate::sdp::{Codec, Extension, Media};
use crate::sound::Spoken;
use std::time::Instant;
use str0m::bwe::Bitrate;
use str0m::format::{Codec as Kind, CodecConfig, FormatParams};
use str0m::media::{ExtensionValues, Frequency, KeyframeRequestKind, MediaKind, Mid};
use str0m::rtp::{Extension as Meaning, ExtensionMap, RtpPacket, RtpWrite};

/// The numbers that browsers have for Opus. They are known from the start, as more
/// cannot be added once there is a connection.
const USUAL: [u8; 2] = [111, 109];
/// The same for pictures, each with the number of its repeats.
const USUAL_PICTURES: [(picture::Kind, u8, u8); 5] = [
    (picture::Kind::Vp8, 96, 97),
    (picture::Kind::Vp8, 120, 124),
    (picture::Kind::H264, 98, 99),
    (picture::Kind::H264, 109, 114),
    (picture::Kind::H264, 126, 127),
];
/// What the connection is thought to carry before anything is known.
pub(super) const FIRST_RATE: u64 = 500_000;
/// The longest name of a section that packets can carry.
const LONGEST_NAME: usize = 16;
/// How many sources of the other side are known for one section.
const MAX_SOURCES: usize = 4;
/// Quieter than this is nobody speaking.
const SPEECH: i8 = -50;

/// What both sides agreed on for the sound or the pictures of one section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    pub mid: String,
    /// The number of the own source.
    pub source: u32,
    /// What the codec is called, if this side sends.
    pub sends: Option<u8>,
    pub receives: bool,
    /// Whether the other side wants to hear both ears.
    pub is_stereo: bool,
    /// The sources of the other side, if it says them before.
    pub sources: Vec<u32>,
    /// What only pictures have.
    pub repeats: Option<Repeats>,
}

/// The sources that send packets again which were lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Repeats {
    pub own: u32,
    /// Sources of the other side, each with that of its repeats.
    pub others: Vec<(u32, u32)>,
    /// What the pictures of this side are encoded as.
    pub kind: Option<picture::Kind>,
}

/// One section that is known to the connection.
pub(super) struct Open {
    flow: Flow,
    mid: Mid,
    /// The number of the next packet.
    number: u64,
    /// Whether the next packet is the first after silence.
    begins: bool,
    /// The source that was heard last, and the time of its last packet, which goes
    /// on where that in packets starts again.
    heard: Option<(u32, u64)>,
    /// How many pictures were sent.
    pictures: u16,
}

impl Open {
    pub(super) const fn mid(&self) -> Mid {
        self.mid
    }

    pub(super) fn name(&self) -> &str {
        &self.flow.mid
    }
}

/// Registers what the numbers in packets mean.
pub(super) fn register(config: &mut CodecConfig, known: &[Codec]) {
    let is_opus = |it: &&Codec| it.name.eq_ignore_ascii_case("opus");
    let mut numbers: Vec<u8> = known.iter().filter(is_opus).map(|it| it.payload).collect();
    numbers.extend(USUAL.iter().filter(|number| known.iter().all(|it| it.payload != **number)));
    numbers.sort_unstable();
    numbers.dedup();
    for number in numbers {
        let parameters =
            FormatParams { min_p_time: Some(10), use_inband_fec: Some(true), ..FormatParams::default() };
        config.add_config(number.into(), None, Kind::Opus, Frequency::FORTY_EIGHT_KHZ, Some(2), parameters);
    }
}

/// The same for pictures. Returns which codec has which number.
pub(super) fn register_pictures(config: &mut CodecConfig, known: &[Codec]) -> Vec<(u8, picture::Kind)> {
    let mut all: Vec<(picture::Kind, u8, Option<u8>)> = Vec::new();
    for codec in known {
        let Some(kind) = picture::Kind::of(&codec.name) else { continue };
        let repeats = known.iter().find(|it| repeated(it) == Some(codec.payload)).map(|it| it.payload);
        all.push((kind, codec.payload, repeats));
    }
    let is_free = |number: u8| known.iter().all(|it| it.payload != number);
    for (kind, number, repeats) in USUAL_PICTURES {
        if is_free(number) && is_free(repeats) {
            all.push((kind, number, Some(repeats)));
        }
    }
    for (kind, number, repeats) in &all {
        let (codec, parameters) = match kind {
            picture::Kind::Vp8 => (Kind::Vp8, FormatParams::default()),
            picture::Kind::H264 => {
                let it = known.iter().find(|it| it.payload == *number);
                let profile = it.and_then(|it| parameter(it, "profile-level-id"));
                let profile = profile.and_then(|it| u32::from_str_radix(it, 16).ok()).unwrap_or(0x42_E01F);
                let parameters = FormatParams {
                    level_asymmetry_allowed: Some(true),
                    packetization_mode: Some(1),
                    profile_level_id: Some(profile),
                    ..FormatParams::default()
                };
                (Kind::H264, parameters)
            }
        };
        let repeats = repeats.map(Into::into);
        config.add_config((*number).into(), repeats, codec, Frequency::NINETY_KHZ, None, parameters);
    }
    all.into_iter().map(|(kind, number, _)| (number, kind)).collect()
}

/// The same for the extras of packets.
pub(super) fn meanings(known: &[Extension]) -> ExtensionMap {
    let mut map = ExtensionMap::empty();
    let mut usual = codecs::extensions(Media::Audio);
    usual.extend(codecs::extensions(Media::Video));
    // What both agreed on has the last word.
    let is_free = |it: &&Extension| known.iter().all(|known| known.id != it.id && known.uri != it.uri);
    for Extension { id, uri, .. } in usual.iter().filter(is_free).chain(known) {
        let meaning = match uri.rsplit([':', '/']).next() {
            Some("ssrc-audio-level") => Meaning::AudioLevel,
            Some("draft-holmer-rmcat-transport-wide-cc-extensions-01") => Meaning::TransportSequenceNumber,
            Some("abs-send-time") => Meaning::AbsoluteSendTime,
            Some("mid") => Meaning::RtpMid,
            _ => continue,
        };
        if let Ok(id) = u8::try_from(*id) {
            map.set(id, meaning);
        }
    }
    map
}

impl Link {
    /// Sets what goes through each section. Those that are not named end.
    pub fn set_flows(&mut self, flows: &[Flow]) {
        self.guard(|link| {
            link.flows.retain(|open| {
                let stays = flows.iter().any(|it| it.mid == open.flow.mid && it.source == open.flow.source);
                if !stays {
                    link.rtc.direct_api().remove_media(open.mid);
                }
                stays
            });
            for flow in flows {
                link.set_flow(flow);
            }
        });
    }

    fn set_flow(&mut self, flow: &Flow) {
        let is_fine = (1..=LONGEST_NAME).contains(&flow.mid.len()) && flow.mid.is_ascii();
        if !is_fine || flow.source == 0 {
            return;
        }
        let mid = Mid::from(flow.mid.as_str());
        // Sources that both sides or two sections have would be taken for each other.
        let own = |flow: &Flow| [Some(flow.source), flow.repeats.as_ref().map(|it| it.own)];
        let has = |flow: &Flow, source: u32| {
            let others = flow.repeats.iter().flat_map(|it| &it.others);
            flow.sources.contains(&source) || others.into_iter().any(|it| it.0 == source || it.1 == source)
        };
        let is_taken = |source: &u32| {
            *source == 0
                || self.flows.iter().any(|it| {
                    own(&it.flow).contains(&Some(*source)) || (it.mid != mid && has(&it.flow, *source))
                })
                || own(flow).contains(&Some(*source))
        };
        let sources: Vec<u32> =
            flow.sources.iter().filter(|it| !is_taken(it)).take(MAX_SOURCES).copied().collect();
        let repeats = flow.repeats.as_ref().map(|it| {
            let is_fine =
                |it: &&(u32, u32)| sources.contains(&it.0) && !sources.contains(&it.1) && !is_taken(&it.1);
            let mut others: Vec<(u32, u32)> = Vec::new();
            for pair in it.others.iter().filter(is_fine) {
                if others.iter().all(|it| it.0 != pair.0 && it.1 != pair.1) {
                    others.push(*pair);
                }
            }
            Repeats { others, ..it.clone() }
        });
        let flow = Flow { sources, repeats, ..flow.clone() };
        let is_picture = flow.repeats.is_some();
        let place = self.flows.iter().position(|it| it.mid == mid);
        let mut api = self.rtc.direct_api();
        if place.is_none() {
            api.declare_media(mid, if is_picture { MediaKind::Video } else { MediaKind::Audio });
            let repeats = flow.repeats.as_ref().map(|it| it.own).filter(|it| *it != 0 && *it != flow.source);
            api.declare_stream_tx(flow.source.into(), repeats.map(Into::into), mid, None);
        }
        let known = place.map_or(&[][..], |place| &self.flows[place].flow.sources);
        for source in flow.sources.iter().filter(|it| !known.contains(it)) {
            let mut others = flow.repeats.iter().flat_map(|it| &it.others);
            let repeats = others.find(|it| it.0 == *source).map(|it| it.1.into());
            // Sound that comes late is of no use.
            api.expect_stream_rx((*source).into(), repeats, mid, None).suppress_nack(!is_picture);
        }
        match place {
            Some(place) => {
                let open = &mut self.flows[place];
                open.begins |= open.flow.sends.is_none();
                open.flow = flow;
            }
            None => self.flows.push(Open {
                // Nobody should be able to guess it, and it must not start again soon.
                number: u64::from(flow.source & 0x7FFF),
                flow,
                mid,
                begins: true,
                heard: None,
                pictures: 0,
            }),
        }
    }

    /// Sends a packet, if the other side may have it already.
    pub fn say(&mut self, mid: &str, spoken: Spoken, now: Instant) {
        if !self.is_secured {
            return;
        }
        self.guard(|link| {
            let Some(open) = link.flows.iter_mut().find(|it| it.flow.mid == mid) else { return };
            let Some(codec) = open.flow.sends else { return };
            let mut api = link.rtc.direct_api();
            let Some(stream) = api.stream_tx(&open.flow.source.into()) else { return };
            let extras = ExtensionValues {
                audio_level: Some(spoken.level),
                voice_activity: Some(spoken.level > SPEECH),
                ..ExtensionValues::default()
            };
            let packet = RtpWrite::new(codec.into(), open.number.into(), spoken.time, now, spoken.bytes);
            stream.write_rtp(packet.marker(open.begins).ext_vals(extras));
            open.number += 1;
            open.begins = false;
        });
    }

    /// The same for a whole picture. Returns how many packets that took.
    pub fn show(&mut self, mid: &str, frame: &Frame, now: Instant) -> usize {
        if !self.is_secured {
            return 0;
        }
        let count = self.guard(|link| {
            let Some(open) = link.flows.iter_mut().find(|it| it.flow.mid == mid) else { return 0 };
            let Some(codec) = open.flow.sends else { return 0 };
            // It may be one from before they agreed on another codec.
            if !link.kinds.contains(&(codec, frame.kind)) {
                return 0;
            }
            let mut api = link.rtc.direct_api();
            let Some(stream) = api.stream_tx(&open.flow.source.into()) else { return 0 };
            let pieces = frame.split(open.pictures);
            open.pictures = open.pictures.wrapping_add(1);
            let count = pieces.len();
            for (at, bytes) in pieces.into_iter().enumerate() {
                let time = frame.time as u32;
                let packet = RtpWrite::new(codec.into(), open.number.into(), time, now, bytes);
                stream.write_rtp(packet.marker(at + 1 == count).nackable(true));
                open.number += 1;
            }
            count
        });
        count.unwrap_or(0)
    }

    /// Asks the other side for a picture that needs no other.
    pub fn ask_for_key(&mut self, mid: &str) {
        self.guard(|link| {
            let open = link.flows.iter().find(|it| it.flow.mid == mid);
            let Some((source, _)) = open.and_then(|it| it.heard) else { return };
            if let Some(stream) = link.rtc.direct_api().stream_rx(&source.into()) {
                stream.request_keyframe(KeyframeRequestKind::Pli);
            }
        });
    }

    /// How many bits a second this side would like to send, if it can.
    pub fn set_wish(&mut self, rate: u64) {
        self.guard(|link| link.rtc.bwe().set_bitrate(Bitrate::ZERO, Bitrate::from(rate)));
    }

    pub(super) fn heard(&mut self, packet: &RtpPacket, news: &mut Vec<News>) {
        let source = packet.header.ssrc;
        let named = packet.header.ext_vals.mid;
        let mid = self.rtc.direct_api().stream_rx(&source).map(|it| it.mid()).or(named);
        let Some(open) = self.flows.iter_mut().find(|it| Some(it.mid) == mid && it.flow.receives) else {
            return;
        };
        let (source, time) = (*source, packet.header.timestamp);
        let time = match open.heard {
            Some((known, last)) if known == source => {
                // The shorter way around, forwards or back.
                let step = time.wrapping_sub(last as u32).cast_signed();
                last.saturating_add_signed(step.into())
            }
            _ => (1 << 32) + u64::from(time),
        };
        open.heard = Some((source, time));
        if open.flow.repeats.is_some() {
            let Some((_, kind)) = self.kinds.iter().find(|it| it.0 == *packet.header.payload_type) else {
                return;
            };
            news.push(News::Picture {
                mid: open.flow.mid.clone(),
                source,
                number: *packet.seq_no,
                time,
                kind: *kind,
                is_last: packet.header.marker,
                bytes: packet.payload.to_vec(),
            });
            return;
        }
        if packet.payload.is_empty() {
            return;
        }
        news.push(News::Sound {
            mid: open.flow.mid.clone(),
            source,
            number: *packet.seq_no,
            time,
            level: packet.header.ext_vals.audio_level,
            bytes: packet.payload.to_vec(),
        });
    }
}
