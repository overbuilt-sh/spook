//! What can be played: <https://html.spec.whatwg.org/multipage/media.html#mime-types>

/// What `canPlayType` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    No,
    /// The kind of file is fine, but not told what is in it.
    Maybe,
    Probably,
}

/// Whether a file of some type can be played. The type is what
/// `Content-Type` would say, `codecs` included.
pub fn can_play(kind: &str) -> Answer {
    let mut parts = kind.split(';');
    let name = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let has_pictures = match &*name {
        "video/webm" => true,
        "audio/webm" => false,
        _ => return Answer::No,
    };
    let codecs = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim().eq_ignore_ascii_case("codecs").then(|| value.trim().trim_matches('"'))
    });
    let Some(codecs) = codecs else { return Answer::Maybe };
    let is_known = |codec: &str| is_sound(codec) || has_pictures && is_film(codec);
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
            ("video/mp4; codecs=\"avc1.42E01E\"", Answer::No),
            ("", Answer::No),
        ] {
            assert_eq!(can_play(kind), answer, "{kind}");
        }
    }
}
