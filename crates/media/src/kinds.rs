//! What can be played: <https://html.spec.whatwg.org/multipage/media.html#mime-types>

use crate::{Codec, Plain};

/// What `canPlayType` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    No,
    /// The kind of file is fine, but not told what is in it.
    Maybe,
    Probably,
}

/// Whether the system has decoders for H.264 and AAC that we use.
const HAS_SYSTEM: bool = cfg!(target_os = "macos");

/// Whether a file of some type can be played. The type is what
/// `Content-Type` would say, `codecs` included.
pub fn can_play(kind: &str) -> Answer {
    let mut parts = kind.split(';');
    let name = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let codecs = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim().eq_ignore_ascii_case("codecs").then(|| value.trim().trim_matches('"'))
    });
    let (has_pictures, is_mp4) = match &*name {
        "audio/mpeg" | "audio/mp3" | "audio/x-mp3" => {
            return match codecs {
                None => Answer::Maybe,
                Some(codecs) if codecs.eq_ignore_ascii_case("mp3") => Answer::Probably,
                Some(_) => Answer::No,
            };
        }
        "video/webm" => (true, false),
        "audio/webm" => (false, false),
        "video/mp4" => (true, true),
        "audio/mp4" => (false, true),
        "audio/wav" | "audio/wave" | "audio/x-wav" | "audio/x-pn-wav" | "audio/vnd.wave" => {
            // The format tags for PCM, IEEE float, A-law and mu-law.
            return match codecs {
                None => Answer::Maybe,
                Some("1" | "3" | "6" | "7") => Answer::Probably,
                Some(_) => Answer::No,
            };
        }
        "audio/ogg" => {
            // Files with several streams, FLAC, Speex or Theora are not read.
            return match codecs {
                None => Answer::Maybe,
                Some(codec) if is_sound(codec) => Answer::Probably,
                Some(_) => Answer::No,
            };
        }
        _ => return Answer::No,
    };
    // Without a word about it, MP4 has H.264 or AAC in it.
    let Some(codecs) = codecs else { return if is_mp4 && !HAS_SYSTEM { Answer::No } else { Answer::Maybe } };
    let is_known = |codec: &str| match is_mp4 {
        true => {
            matches!(codec, "opus" | "Opus" | "mp3" | "mp4a.69" | "mp4a.6B" | "mp4a.6b")
                || HAS_SYSTEM && is_aac(codec)
                || has_pictures
                    && (is_vp9(codec).unwrap_or(false)
                        || is_av1(codec).unwrap_or(false)
                        || HAS_SYSTEM && is_h264(codec).unwrap_or(false))
        }
        false => is_sound(codec) || has_pictures && is_film(codec),
    };
    match codecs.split(',').map(str::trim).all(is_known) {
        true => Answer::Probably,
        false => Answer::No,
    }
}

/// Whether scripts can load a film of some type piece by piece. They choose
/// between several types, and mostly take AV1 where they can. It needs more
/// work than the others and loses many more pictures, so it is not offered.
pub fn can_append(kind: &str) -> Answer {
    if has_no_times(kind) {
        // It has no codecs to name: <https://w3c.github.io/mse-byte-stream-format-mpeg-audio/>
        return if kind.contains(';') { Answer::No } else { Answer::Probably };
    }
    let lower = kind.to_ascii_lowercase();
    // Only the containers that the specification knows.
    let name = lower.split(';').next().unwrap_or_default().trim();
    let is_known = matches!(name, "video/webm" | "audio/webm" | "video/mp4" | "audio/mp4");
    if is_known && !lower.contains("av01") { can_play(kind) } else { Answer::No }
}

/// Whether what scripts append has no times, so that all of it follows each
/// other: <https://w3c.github.io/mse-byte-stream-format-registry/>
pub fn has_no_times(kind: &str) -> bool {
    kind.split(';').next().is_some_and(|name| name.trim().eq_ignore_ascii_case("audio/mpeg"))
}

fn is_sound(codec: &str) -> bool {
    matches!(codec, "opus" | "vorbis")
}

fn is_film(codec: &str) -> bool {
    matches!(codec, "vp8" | "vp8.0" | "vp9" | "vp9.0")
        || is_vp9(codec).unwrap_or(false)
        || is_av1(codec).unwrap_or(false)
}

/// The simple form, and both that make more of less: <https://www.rfc-editor.org/rfc/rfc6381#section-3.3>
fn is_aac(codec: &str) -> bool {
    matches!(codec, "mp4a.40.2" | "mp4a.40.02" | "mp4a.40.5" | "mp4a.40.05" | "mp4a.40.29" | "mp4a.67")
}

/// The profile, what it is limited to, and the level, as in a file:
/// <https://www.rfc-editor.org/rfc/rfc6381#section-3.3>
fn is_h264(codec: &str) -> Option<bool> {
    let numbers = codec.strip_prefix("avc1.").or(codec.strip_prefix("avc3."))?;
    let is_right = numbers.len() == 6 && numbers.bytes().all(|byte| byte.is_ascii_hexdigit());
    let numbers = u32::from_str_radix(numbers, 16).ok().filter(|_| is_right)?;
    let (profile, level) = (numbers >> 16, numbers & 0xFF);
    // Others have more colors or bits. Level 5.2 is 4K with 60 pictures a second.
    Some(matches!(profile, 66 | 77 | 100) && (9..=52).contains(&level))
}

/// <https://www.webmproject.org/vp9/mp4/#codecs-parameter-string>
fn is_vp9(codec: &str) -> Option<bool> {
    let mut parts = codec.strip_prefix("vp09.")?.split('.').map(|part| match part.len() {
        2 => part.parse::<u8>().ok(),
        _ => None,
    });
    let (profile, level, depth) = (parts.next()??, parts.next()??, parts.next()??);
    let rest: Option<Vec<u8>> = parts.collect();
    // More bits are for brighter pictures than we can show.
    let is_known_level = matches!(level, 10 | 11 | 20 | 21 | 30 | 31 | 40 | 41 | 50 | 51);
    let rest = rest?;
    // The first one says how much color there is. With profile 0, it has half the size.
    let fits = rest.first().is_none_or(|color| *color <= if profile == 0 { 1 } else { 3 });
    Some(profile <= 1 && depth == 8 && is_known_level && fits && rest.len() <= 5)
}

/// <https://aomediacodec.github.io/av1-isobmff/#codecsparam>
fn is_av1(codec: &str) -> Option<bool> {
    let mut parts = codec.strip_prefix("av01.")?.split('.');
    let (profile, level, depth) = (parts.next()?, parts.next()?, parts.next()?);
    let level = level.strip_suffix(['M', 'H']).filter(|level| level.len() == 2)?.parse::<u8>().ok()?;
    // Level 13 is 5.1. More bits are for brighter pictures than we can show.
    Some(profile == "0" && level <= 13 && depth == "08" && parts.count() <= 6)
}

/// What a script names if it decodes itself, without a file. Names are exact here:
/// <https://w3c.github.io/webcodecs/codec_registry.html>
pub fn picture_codec(name: &str) -> Option<Codec> {
    match name {
        "vp8" => Some(Codec::Vp8),
        _ if is_vp9(name) == Some(true) => Some(Codec::Vp9),
        _ if is_av1(name) == Some(true) => Some(Codec::Av1),
        _ if HAS_SYSTEM && is_h264(name) == Some(true) => Some(Codec::H264),
        _ => None,
    }
}

/// Sound that a script can have decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Voice {
    Coded(Codec),
    Plain(Plain),
}

/// The same for sound.
pub fn sound_codec(name: &str) -> Option<Voice> {
    Some(match name {
        "opus" => Voice::Coded(Codec::Opus),
        "vorbis" => Voice::Coded(Codec::Vorbis),
        "mp3" | "mp4a.69" | "mp4a.6B" => Voice::Coded(Codec::Mp3),
        "pcm-u8" => Voice::Plain(Plain::U8),
        "pcm-s16" => Voice::Plain(Plain::S16),
        "pcm-s24" => Voice::Plain(Plain::S24),
        "pcm-s32" => Voice::Plain(Plain::S32),
        "pcm-f32" => Voice::Plain(Plain::F32),
        "alaw" => Voice::Plain(Plain::ALaw),
        "ulaw" => Voice::Plain(Plain::MuLaw),
        _ if HAS_SYSTEM && is_aac(name) => Voice::Coded(Codec::Aac),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_name_codecs_exactly() {
        for (name, codec) in [
            ("vp8", Some(Codec::Vp8)),
            ("vp09.00.10.08", Some(Codec::Vp9)),
            ("vp09.01.10.08.03", Some(Codec::Vp9)),
            ("av01.0.04M.08", Some(Codec::Av1)),
            ("vP8", None),
            (" vp8", None),
            ("vp08.00.10.08", None),
            ("vp9", None),
            ("vp09.00.10.08.02", None),
            ("vp09.02.10.10", None),
            ("vp09.99.99.08", None),
            ("hvc1.1.6.L123.00", None),
        ] {
            assert_eq!(picture_codec(name), codec, "{name}");
        }
        assert_eq!(sound_codec("opus"), Some(Voice::Coded(Codec::Opus)));
        assert_eq!(sound_codec("pcm-s24"), Some(Voice::Plain(Plain::S24)));
        for name in ["Opus", "opus.123", "flac", "", "mp4a.FF.9"] {
            assert_eq!(sound_codec(name), None, "{name}");
        }
    }

    #[test]
    fn scripts_are_not_offered_av1() {
        for kind in ["video/webm; codecs=\"av01.0.08M.08\"", "video/mp4; codecs=\"opus, av01.0.08M.08\""] {
            assert_eq!((can_play(kind), can_append(kind)), (Answer::Probably, Answer::No), "{kind}");
        }
        assert_eq!(can_append("audio/mpeg"), Answer::Probably);
        assert_eq!(can_append("audio/mp3"), Answer::No);
        assert_eq!(can_append("audio/mpeg; codecs=\"mp3\""), Answer::No);
        for kind in ["video/webm; codecs=\"vp9, opus\"", "video/webm", "video/mp4; codecs=\"vp09.00.41.08\""]
        {
            assert_eq!(can_append(kind), can_play(kind), "{kind}");
        }
    }

    #[test]
    fn wav_is_for_files_only() {
        for name in ["audio/wav", "Audio/WAVE", "audio/x-wav", "audio/x-pn-wav", "audio/vnd.wave"] {
            assert_eq!(can_play(name), Answer::Maybe);
            assert_eq!(can_append(name), Answer::No);
            for tag in [1, 3, 6, 7] {
                let kind = format!("{name}; codecs=\"{tag}\"");
                assert_eq!(can_play(&kind), Answer::Probably);
                assert_eq!(can_append(&kind), Answer::No);
            }
        }
        assert_eq!(can_append("audio/wav; codecs=1; other=audio/webm"), Answer::No);
    }

    #[test]
    fn ogg_is_for_files_with_one_known_codec() {
        for (kind, answer) in [
            ("audio/ogg", Answer::Maybe),
            ("Audio/OGG; codecs=vorbis", Answer::Probably),
            ("audio/ogg; codecs=\"opus\"", Answer::Probably),
            ("audio/ogg; codecs=\"\"", Answer::No),
            ("audio/ogg; codecs=\"vorbis, opus\"", Answer::No),
            ("audio/ogg; codecs=flac", Answer::No),
            ("audio/ogg; codecs=speex", Answer::No),
            ("audio/ogg; codecs=\"theora, vorbis\"", Answer::No),
            ("video/ogg", Answer::No),
            ("video/ogg; codecs=\"theora, vorbis\"", Answer::No),
            ("application/ogg", Answer::No),
        ] {
            assert_eq!(can_play(kind), answer, "{kind}");
            assert_eq!(can_append(kind), Answer::No, "{kind}");
        }
    }

    #[test]
    fn only_what_plays_is_promised() {
        for (kind, answer) in [
            ("video/webm", Answer::Maybe),
            ("VIDEO/WebM ; codecs=\"vp9, opus\"", Answer::Probably),
            ("video/webm; codecs=vp8", Answer::Probably),
            ("video/webm; codecs=\"vp09.00.41.08\"", Answer::Probably),
            ("video/webm; codecs=\"vp09.00.41.08.01.01.01.01.00\"", Answer::Probably),
            ("video/webm; codecs=\"vp09.02.41.10\"", Answer::No),
            ("video/webm; codecs=\"vp09.00\"", Answer::No),
            ("video/webm; codecs=\"av01.0.08M.08\"", Answer::Probably),
            ("video/mp4; codecs=\"av01.0.13M.08.0.110.01.01.01.0, opus\"", Answer::Probably),
            ("video/mp4; codecs=\"av01.0.08M.10\"", Answer::No),
            ("video/mp4; codecs=\"av01.0.16M.08\"", Answer::No),
            ("video/mp4; codecs=\"av01.1.08M.08\"", Answer::No),
            ("video/mp4; codecs=\"av01\"", Answer::No),
            ("audio/mp4; codecs=\"av01.0.08M.08\"", Answer::No),
            ("video/webm; codecs=\"\"", Answer::No),
            ("audio/webm; codecs=opus", Answer::Probably),
            ("audio/webm; codecs=vp9", Answer::No),
            ("video/mp4; codecs=\"vp09.00.41.08, opus\"", Answer::Probably),
            ("video/mp4; codecs=\"vp9\"", Answer::No),
            ("audio/mp4; codecs=\"vp09.00.41.08\"", Answer::No),
            ("audio/mpeg", Answer::Maybe),
            ("audio/mpeg; codecs=mp3", Answer::Probably),
            ("audio/mpeg; codecs=\"opus\"", Answer::No),
            ("audio/wav", Answer::Maybe),
            ("audio/wav; codecs=1", Answer::Probably),
            ("audio/wav; codecs=2", Answer::No),
            ("audio/mp4; codecs=\"mp4a.6B\"", Answer::Probably),
            ("audio/webm; codecs=mp3", Answer::No),
            ("", Answer::No),
        ] {
            assert_eq!(can_play(kind), answer, "{kind}");
        }
        let [maybe, probably] =
            if HAS_SYSTEM { [Answer::Maybe, Answer::Probably] } else { [Answer::No, Answer::No] };
        for (kind, answer) in [
            ("video/mp4", maybe),
            ("audio/mp4", maybe),
            ("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"", probably),
            ("video/mp4; codecs=\"avc1.640033\"", probably),
            ("audio/mp4; codecs=\"mp4a.40.2\"", probably),
            ("audio/mp4; codecs=\"mp4a.40.5\"", probably),
            ("audio/mp4; codecs=\"mp4a.40.29\"", probably),
            // More bits, too large, and no such thing.
            ("video/mp4; codecs=\"avc1.6E0033\"", Answer::No),
            ("video/mp4; codecs=\"avc1.64003C\"", Answer::No),
            ("video/mp4; codecs=\"avc1.+4001F\"", Answer::No),
            ("video/mp4; codecs=\"avc1\"", Answer::No),
            ("audio/mp4; codecs=\"avc1.42E01E\"", Answer::No),
            ("video/webm; codecs=\"avc1.42E01E\"", Answer::No),
            ("video/mp4; codecs=\"hvc1.1.6.L93.B0\"", Answer::No),
        ] {
            assert_eq!(can_play(kind), answer, "{kind}");
        }
    }
}
