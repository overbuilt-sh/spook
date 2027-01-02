//! Which codecs and extensions are offered, and what two sides have in common.

use crate::sdp::{Codec, Extension, Media};

/// The codec that repeats packets of others.
const REPEATS: &str = "rtx";

/// What this side can do.
#[derive(Clone, Debug, Default)]
pub struct Abilities {
    pub audio: Vec<Codec>,
    pub video: Vec<Codec>,
}

impl Abilities {
    /// What every computer can do, and H.264 if the system has it.
    pub fn new(has_h264: bool) -> Self {
        let codec =
            |payload, name: &str, clock, channels, parameters: Option<&str>, feedback: &[&str]| Codec {
                payload,
                name: name.to_owned(),
                clock,
                channels,
                parameters: parameters.map(str::to_owned),
                feedback: feedback.iter().map(|&it| it.to_owned()).collect(),
            };
        let picture = ["transport-cc", "ccm fir", "nack", "nack pli"];
        let mut video = vec![
            codec(96, "VP8", 90_000, 1, None, &picture),
            codec(97, REPEATS, 90_000, 1, Some("apt=96"), &[]),
        ];
        if has_h264 {
            let parameters = "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f";
            video.push(codec(98, "H264", 90_000, 1, Some(parameters), &picture));
            video.push(codec(99, REPEATS, 90_000, 1, Some("apt=98"), &[]));
        }
        let audio =
            vec![codec(111, "opus", 48_000, 2, Some("minptime=10;useinbandfec=1"), &["transport-cc"])];
        Self { audio, video }
    }

    pub fn codecs(&self, media: Media) -> &[Codec] {
        match media {
            Media::Audio => &self.audio,
            Media::Video => &self.video,
            Media::Data => &[],
        }
    }
}

/// The header extensions that are offered. Numbers mean the same in all sections.
pub fn extensions(media: Media) -> Vec<Extension> {
    let all: &[(u16, &str)] = match media {
        Media::Audio => &[
            (1, "urn:ietf:params:rtp-hdrext:ssrc-audio-level"),
            (3, "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01"),
            (4, "urn:ietf:params:rtp-hdrext:sdes:mid"),
        ],
        Media::Video => &[
            (2, "http://www.webrtc.org/experiments/rtp-hdrext/abs-send-time"),
            (3, "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01"),
            (4, "urn:ietf:params:rtp-hdrext:sdes:mid"),
        ],
        Media::Data => &[],
    };
    all.iter().map(|&(id, uri)| Extension { id, direction: None, uri: uri.to_owned() }).collect()
}

/// What each number in packets means, for a whole connection: `known` is agreed on, and
/// the others are as usual.
pub fn meanings(known: &[Extension]) -> Vec<Extension> {
    let mut all = known.to_vec();
    for usual in [Media::Audio, Media::Video].into_iter().flat_map(extensions) {
        if all.iter().all(|it| it.id != usual.id && it.uri != usual.uri) {
            all.push(usual);
        }
    }
    all
}

/// The value of one parameter in a text such as `minptime=10;useinbandfec=1`.
pub fn parameter<'a>(codec: &'a Codec, name: &str) -> Option<&'a str> {
    let pairs = codec.parameters.as_deref()?.split(';').filter_map(|it| it.split_once('='));
    pairs
        .map(|(key, value)| (key.trim(), value.trim()))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|it| it.1)
}

/// Which payload this one repeats.
pub fn repeated(codec: &Codec) -> Option<u8> {
    if !codec.name.eq_ignore_ascii_case(REPEATS) {
        return None;
    }
    parameter(codec, "apt")?.parse().ok()
}

fn is_repeats(codec: &Codec) -> bool {
    codec.name.eq_ignore_ascii_case(REPEATS)
}

/// Whether both mean the same way to write sound or pictures.
pub fn is_same(one: &Codec, other: &Codec) -> bool {
    if !one.name.eq_ignore_ascii_case(&other.name)
        || one.clock != other.clock
        || one.channels != other.channels
    {
        return false;
    }
    if !one.name.eq_ignore_ascii_case("H264") {
        return true;
    }
    // The first two digits are the profile. Levels may differ.
    let profile = |it: &Codec| {
        parameter(it, "profile-level-id").and_then(|it| it.get(..2)).unwrap_or("42").to_ascii_lowercase()
    };
    let mode = |it: &Codec| parameter(it, "packetization-mode").unwrap_or("0").to_owned();
    profile(one) == profile(other) && mode(one) == mode(other)
}

/// Answers an offer: what both can do, with the numbers and in the order of the offer.
///
/// If this side has an order of its own, that one counts.
pub fn common(offered: &[Codec], own: &[Codec], is_ordered: bool) -> Vec<Codec> {
    let take = |theirs: &Codec, ours: &Codec| Codec {
        payload: theirs.payload,
        parameters: ours.parameters.clone(),
        feedback: ours.feedback.iter().filter(|it| theirs.feedback.contains(it)).cloned().collect(),
        ..theirs.clone()
    };
    let mut found: Vec<Codec> = Vec::new();
    if is_ordered {
        for ours in own.iter().filter(|it| !is_repeats(it)) {
            found
                .extend(offered.iter().find(|theirs| is_same(theirs, ours)).map(|theirs| take(theirs, ours)));
        }
    } else {
        for theirs in offered.iter().filter(|it| !is_repeats(it)) {
            found.extend(own.iter().find(|ours| is_same(theirs, ours)).map(|ours| take(theirs, ours)));
        }
    }
    if !own.iter().any(is_repeats) {
        return found;
    }
    let mut all = Vec::new();
    for codec in found {
        let repeats = offered.iter().find(|it| repeated(it) == Some(codec.payload)).cloned();
        all.push(codec);
        all.extend(repeats);
    }
    all
}

/// Gives codecs the numbers under which the other side knows them already.
pub fn renumbered(own: &[Codec], known: &[Codec]) -> Vec<Codec> {
    let mut all: Vec<Codec> = Vec::new();
    let mut numbers: Vec<(u8, u8)> = Vec::new();
    for codec in own {
        let old = codec.payload;
        let agreed = match repeated(codec) {
            Some(first) => {
                let first = numbers.iter().find(|it| it.0 == first).map(|it| it.1);
                known.iter().find(|it| first.is_some() && repeated(it) == first)
            }
            None => known.iter().find(|it| is_same(it, codec)),
        };
        let is_free = |number: u8| known.iter().chain(&all).all(|it| it.payload != number);
        let number = match agreed {
            Some(agreed) => agreed.payload,
            None if is_free(old) => old,
            None => (96..128).chain(35..64).find(|it| is_free(*it)).unwrap_or(old),
        };
        numbers.push((old, number));
        let mut codec = Codec { payload: number, ..codec.clone() };
        if let Some(first) = repeated(&codec) {
            let first = numbers.iter().find(|it| it.0 == first).map_or(first, |it| it.1);
            codec.parameters = Some(format!("apt={first}"));
        }
        all.push(codec);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(codecs: &[Codec]) -> Vec<(u8, &str, Option<&str>)> {
        codecs.iter().map(|it| (it.payload, it.name.as_str(), parameter(it, "apt"))).collect()
    }

    /// As another browser may number them.
    fn theirs() -> Vec<Codec> {
        let mut all = renumbered(&Abilities::new(true).video, &[]);
        for codec in &mut all {
            codec.payload += 10;
        }
        all[1].parameters = Some("apt=106".to_owned());
        all[3].parameters = Some("apt=108".to_owned());
        all.rotate_left(2);
        all
    }

    #[test]
    fn answers_take_the_numbers_of_the_offer() {
        let own = Abilities::new(true).video;
        let all = common(&theirs(), &own, false);
        assert_eq!(
            names(&all),
            [(108, "H264", None), (109, "rtx", Some("108")), (106, "VP8", None), (107, "rtx", Some("106"))]
        );
        let ordered = common(&theirs(), &own, true);
        assert_eq!(ordered[0].name, "VP8");
        let without = common(&theirs(), &Abilities::new(false).video[..1], false);
        assert_eq!(names(&without), [(106, "VP8", None)]);
    }

    #[test]
    fn later_offers_keep_agreed_numbers() {
        let own = Abilities::new(true).video;
        let agreed = theirs();
        assert_eq!(
            names(&renumbered(&own, &agreed[2..])),
            [(106, "VP8", None), (107, "rtx", Some("106")), (98, "H264", None), (99, "rtx", Some("98"))]
        );
    }

    #[test]
    fn a_number_that_is_taken_is_not_used_twice() {
        let own = Abilities::new(false).video;
        let other = Codec { payload: 96, name: "AV1".to_owned(), ..own[0].clone() };
        let all = renumbered(&own, &[other]);
        assert_ne!(all[0].payload, 96);
        assert_eq!(parameter(&all[1], "apt"), Some(all[0].payload.to_string().as_str()));
    }
}
