//! The text of offers and answers: <https://www.rfc-editor.org/rfc/rfc8866> and <https://www.rfc-editor.org/rfc/rfc9429>

mod read;
#[cfg(test)]
mod tests;
mod write;

use crate::candidate::Candidate;

/// The longest text that is read.
pub const MAX_LENGTH: usize = 1 << 20;
/// How many sections a description may have.
pub const MAX_SECTIONS: usize = 512;
/// How many of anything else a section may have, such as codecs or candidates.
pub const MAX_ITEMS: usize = 512;

/// Adds candidates to the end of one section, and leaves all else as it was written.
pub fn with_candidates(text: &str, section: usize, candidates: &[String], has_all: bool) -> String {
    let mut starts = text.match_indices("\nm=").map(|(at, _)| at + 1);
    if starts.nth(section).is_none() {
        return text.to_owned();
    }
    let (before, after) = text.split_at(starts.next().unwrap_or(text.len()));
    let mut whole = before.to_owned();
    if !whole.ends_with('\n') {
        whole.push_str("\r\n");
    }
    for candidate in candidates {
        whole.push_str("a=");
        whole.push_str(candidate);
        whole.push_str("\r\n");
    }
    if has_all {
        whole.push_str("a=end-of-candidates\r\n");
    }
    whole + after
}

/// What is wrong with a description, and in which line, counted from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub line: usize,
    pub message: &'static str,
}

/// A whole offer or answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Description {
    /// Stays the same for all descriptions of a connection.
    pub id: u64,
    /// Goes up with each change.
    pub version: u64,
    /// The groups of sections that share one transport, by their `mid`.
    pub bundles: Vec<Vec<String>>,
    /// Whether the sender leaves out what the other side does not know of streams.
    pub has_stream_semantics: bool,
    pub allows_mixed_extensions: bool,
    pub sections: Vec<Section>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Media {
    Audio,
    Video,
    Data,
}

impl Media {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Data => "application",
        }
    }
}

/// Who sends, as seen by who wrote the description.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Direction {
    #[default]
    Both,
    Send,
    Receive,
    Neither,
}

impl Direction {
    const ALL: [Self; 4] = [Self::Both, Self::Send, Self::Receive, Self::Neither];

    pub const fn new(sends: bool, receives: bool) -> Self {
        match (sends, receives) {
            (true, true) => Self::Both,
            (true, false) => Self::Send,
            (false, true) => Self::Receive,
            (false, false) => Self::Neither,
        }
    }

    pub const fn sends(self) -> bool {
        matches!(self, Self::Both | Self::Send)
    }

    pub const fn receives(self) -> bool {
        matches!(self, Self::Both | Self::Receive)
    }

    /// The same, as seen from the other side.
    #[must_use]
    pub const fn reversed(self) -> Self {
        Self::new(self.receives(), self.sends())
    }

    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        Self::new(self.sends() && other.sends(), self.receives() && other.receives())
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Both => "sendrecv",
            Self::Send => "sendonly",
            Self::Receive => "recvonly",
            Self::Neither => "inactive",
        }
    }
}

/// Who begins with DTLS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    Active,
    Passive,
    /// The other side may choose.
    Either,
}

impl Setup {
    const fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Passive => "passive",
            Self::Either => "actpass",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    /// In lower case, such as `sha-256`.
    pub algorithm: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Codec {
    pub payload: u8,
    /// Such as `opus`, as it was written.
    pub name: String,
    pub clock: u32,
    /// 1 if nothing is said.
    pub channels: u16,
    /// What `a=fmtp` says.
    pub parameters: Option<String>,
    /// What `a=rtcp-fb` says, such as `nack pli`.
    pub feedback: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    pub id: u16,
    /// Who uses it, if that is not the same as for the section.
    pub direction: Option<Direction>,
    pub uri: String,
}

/// One of several qualities of the same picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub id: String,
    pub is_sent: bool,
    pub is_paused: bool,
}

/// What belongs to one `m=` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub media: Media,
    /// Whether the port is 0 and this is not only for those who know bundles.
    pub is_rejected: bool,
    pub is_bundle_only: bool,
    pub protocol: String,
    pub mid: Option<String>,
    pub direction: Direction,
    pub fragment: Option<String>,
    pub password: Option<String>,
    /// Whether candidates may come later.
    pub trickles: bool,
    pub fingerprints: Vec<Fingerprint>,
    pub setup: Option<Setup>,
    pub shares_rtcp: bool,
    pub has_short_rtcp: bool,
    pub codecs: Vec<Codec>,
    pub extensions: Vec<Extension>,
    /// Streams that the track is in, and the name of the track, if there is one.
    pub streams: Vec<(String, Option<String>)>,
    /// Each source, with its `cname`.
    pub sources: Vec<(u32, Option<String>)>,
    /// Sources that belong together, such as `FID` for repeats.
    pub source_groups: Vec<(String, Vec<u32>)>,
    pub layers: Vec<Layer>,
    pub candidates: Vec<Candidate>,
    pub has_all_candidates: bool,
    /// The port within SCTP, for data.
    pub sctp_port: Option<u16>,
    /// The longest message that may be sent to who wrote this. 0 is no limit.
    pub max_message: Option<u64>,
}

impl Section {
    pub fn new(media: Media) -> Self {
        Self {
            media,
            is_rejected: false,
            is_bundle_only: false,
            protocol: if media == Media::Data { "UDP/DTLS/SCTP" } else { "UDP/TLS/RTP/SAVPF" }.to_owned(),
            mid: None,
            direction: Direction::Both,
            fragment: None,
            password: None,
            trickles: false,
            fingerprints: Vec::new(),
            setup: None,
            shares_rtcp: false,
            has_short_rtcp: false,
            codecs: Vec::new(),
            extensions: Vec::new(),
            streams: Vec::new(),
            sources: Vec::new(),
            source_groups: Vec::new(),
            layers: Vec::new(),
            candidates: Vec::new(),
            has_all_candidates: false,
            sctp_port: None,
            max_message: None,
        }
    }
}
