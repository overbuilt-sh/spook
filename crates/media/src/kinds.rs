//! What can be played: <https://html.spec.whatwg.org/multipage/media.html#mime-types>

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
    let (has_pictures, is_mp4) = match &*name {
        "video/webm" => (true, false),
        "audio/webm" => (false, false),
        "video/mp4" => (true, true),
        "audio/mp4" => (false, true),
        _ => return Answer::No,
    };
    let codecs = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim().eq_ignore_ascii_case("codecs").then(|| value.trim().trim_matches('"'))
    });
    // Without a word about it, MP4 has H.264 or AAC in it.
    let Some(codecs) = codecs else { return if is_mp4 && !HAS_SYSTEM { Answer::No } else { Answer::Maybe } };
    let is_known = |codec: &str| match is_mp4 {
        true => {
            matches!(codec, "opus" | "Opus")
                || HAS_SYSTEM && is_aac(codec)
                || has_pictures
                    && (is_vp9(codec).unwrap_or(false) || HAS_SYSTEM && is_h264(codec).unwrap_or(false))
        }
        false => is_sound(codec) || has_pictures && is_film(codec),
    };
    match codecs.split(',').map(str::trim).all(is_known) {
        true => Answer::Probably,
        false => Answer::No,
    }
}

fn is_sound(codec: &str) -> bool {
    matches!(codec, "opus" | "vorbis")
}

fn is_film(codec: &str) -> bool {
    matches!(codec, "vp8" | "vp8.0" | "vp9" | "vp9.0") || is_vp9(codec).unwrap_or(false)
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
    Some(profile <= 1 && depth == 8 && is_known_level && rest?.len() <= 5)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            ("video/webm; codecs=\"\"", Answer::No),
            ("audio/webm; codecs=opus", Answer::Probably),
            ("audio/webm; codecs=vp9", Answer::No),
            ("video/mp4; codecs=\"vp09.00.41.08, opus\"", Answer::Probably),
            ("video/mp4; codecs=\"vp9\"", Answer::No),
            ("audio/mp4; codecs=\"vp09.00.41.08\"", Answer::No),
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
