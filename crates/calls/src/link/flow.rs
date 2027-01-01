//! Sound in both directions, as packets that the connection encrypts.

use super::{Link, News};
use crate::codecs;
use crate::sdp::{Codec, Extension, Media};
use crate::sound::Spoken;
use std::time::Instant;
use str0m::format::{Codec as Kind, CodecConfig, FormatParams};
use str0m::media::{ExtensionValues, Frequency, MediaKind, Mid};
use str0m::rtp::{Extension as Meaning, ExtensionMap, RtpPacket, RtpWrite};

/// The numbers that browsers have for Opus. They are known from the start, as more
/// cannot be added once there is a connection.
const USUAL: [u8; 2] = [111, 109];
/// The longest name of a section that packets can carry.
const LONGEST_NAME: usize = 16;
/// How many sources of the other side are known for one section.
const MAX_SOURCES: usize = 4;
/// Quieter than this is nobody speaking.
const SPEECH: i8 = -50;

/// What both sides agreed on for the sound of one section.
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

/// The same for the extras of packets.
pub(super) fn meanings(known: &[Extension]) -> ExtensionMap {
    let mut map = ExtensionMap::empty();
    let usual = codecs::extensions(Media::Audio);
    // What both agreed on has the last word.
    let is_free = |it: &&Extension| known.iter().all(|known| known.id != it.id && known.uri != it.uri);
    for Extension { id, uri, .. } in usual.iter().filter(is_free).chain(known) {
        let meaning = match uri.rsplit([':', '/']).next() {
            Some("ssrc-audio-level") => Meaning::AudioLevel,
            Some("draft-holmer-rmcat-transport-wide-cc-extensions-01") => Meaning::TransportSequenceNumber,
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
        let is_taken = |source: &u32| {
            *source == 0
                || self.flows.iter().any(|it| {
                    it.flow.source == *source || (it.mid != mid && it.flow.sources.contains(source))
                })
                || flow.source == *source
        };
        let sources: Vec<u32> =
            flow.sources.iter().filter(|it| !is_taken(it)).take(MAX_SOURCES).copied().collect();
        let flow = Flow { sources, ..flow.clone() };
        let place = self.flows.iter().position(|it| it.mid == mid);
        let mut api = self.rtc.direct_api();
        if place.is_none() {
            api.declare_media(mid, MediaKind::Audio);
            api.declare_stream_tx(flow.source.into(), None, mid, None);
        }
        let known = place.map_or(&[][..], |place| &self.flows[place].flow.sources);
        for source in flow.sources.iter().filter(|it| !known.contains(it)) {
            api.expect_stream_rx((*source).into(), None, mid, None);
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
