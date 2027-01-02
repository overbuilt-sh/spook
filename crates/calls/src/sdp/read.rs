use super::{
    Codec, Description, Direction, Error, Extension, Fingerprint, Layer, MAX_ITEMS, MAX_LENGTH, MAX_SECTIONS,
    Media, Section, Setup,
};
use crate::candidate::{Candidate, is_ice_char};

/// How much feedback a codec may have. What is said for all codecs is copied to
/// each, so a short text could fill the memory without this.
const MAX_FEEDBACK: usize = 16;

type Read<T> = Result<T, &'static str>;

/// What may be said once for all sections.
#[derive(Default)]
struct Shared {
    direction: Option<Direction>,
    fragment: Option<String>,
    password: Option<String>,
    trickles: bool,
    fingerprints: Vec<Fingerprint>,
    setup: Option<Setup>,
    extensions: Vec<Extension>,
}

/// A section while it is read.
struct Open {
    section: Section,
    line: usize,
    formats: Vec<String>,
    port: u16,
    direction: Option<Direction>,
    /// What is known of a payload, in the order of the text.
    maps: Vec<(u8, String, u32, u16)>,
    parameters: Vec<(u8, String)>,
    /// `None` is for all payloads.
    feedback: Vec<(Option<u8>, String)>,
    layers: Vec<(String, bool)>,
    paused: Vec<String>,
    /// Streams in the old way, which count if there are no others.
    old_streams: Vec<(String, Option<String>)>,
}

impl Description {
    /// Reads a description, or says what is wrong with it.
    pub fn read(text: &str) -> Result<Self, Error> {
        if text.len() > MAX_LENGTH {
            return Err(Error { line: 1, message: "The description is too long" });
        }
        let mut description = Self::default();
        let mut shared = Shared::default();
        let mut open: Option<Open> = None;
        let (mut has_name, mut has_time, mut count) = (false, false, 0);

        for (index, line) in text.split_terminator('\n').enumerate() {
            let number = index + 1;
            count = number;
            let fail = |message| Error { line: number, message };
            let line = line.strip_suffix('\r').unwrap_or(line);
            let (kind, value) = line.split_once('=').ok_or_else(|| fail("A line has no “=”"))?;
            let &[kind] = kind.as_bytes() else {
                return Err(fail("A line does not begin with one letter and “=”"));
            };
            match (number, kind) {
                (1, b'v') if value == "0" => continue,
                (1, _) => return Err(fail("The first line is not “v=0”")),
                (2, b'o') => {
                    (description.id, description.version) =
                        origin(value).ok_or_else(|| fail("The origin is wrong"))?;
                    continue;
                }
                (2, _) => return Err(fail("The second line is not the origin")),
                _ => {}
            }
            match kind {
                b's' if open.is_none() => has_name = true,
                b't' if open.is_none() => has_time = true,
                b'm' => {
                    if !has_name || !has_time {
                        return Err(fail("The name or the time of the session is missing"));
                    }
                    if let Some(open) = open.take() {
                        description.sections.push(open.close(&shared)?);
                    }
                    if description.sections.len() == MAX_SECTIONS {
                        return Err(fail("There are too many sections"));
                    }
                    open = Some(Open::new(value, number).map_err(fail)?);
                }
                b'a' => {
                    let (name, value) = value.split_once(':').unwrap_or((value, ""));
                    match &mut open {
                        Some(open) => open.attribute(name, value),
                        None => description.attribute(&mut shared, name, value),
                    }
                    .map_err(fail)?;
                }
                // Nothing in these is of use here.
                b'c' | b'b' | b'i' | b'k' => {}
                b'u' | b'e' | b'p' | b'r' | b'z' if open.is_none() => {}
                _ => return Err(fail("A line of this kind does not belong here")),
            }
        }
        if !has_name || !has_time {
            return Err(Error {
                line: count.max(1),
                message: "The name or the time of the session is missing",
            });
        }
        if let Some(open) = open {
            description.sections.push(open.close(&shared)?);
        }
        Ok(description)
    }

    fn attribute(&mut self, shared: &mut Shared, name: &str, value: &str) -> Read<()> {
        if let Some(direction) = direction(name) {
            shared.direction = Some(direction);
            return Ok(());
        }
        match name {
            "group" => {
                let mut words = value.split_ascii_whitespace();
                if words.next().is_some_and(|it| it.eq_ignore_ascii_case("BUNDLE")) {
                    push(&mut self.bundles, words.map(str::to_owned).collect())?;
                }
            }
            "msid-semantic" => self.has_stream_semantics = true,
            "extmap-allow-mixed" => self.allows_mixed_extensions = true,
            "ice-ufrag" => shared.fragment = Some(fragment(value)?),
            "ice-pwd" => shared.password = Some(password(value)?),
            "ice-options" => shared.trickles |= trickles(value),
            "fingerprint" => push(&mut shared.fingerprints, fingerprint(value)?)?,
            "setup" => shared.setup = Some(setup(value)?),
            "extmap" => push(&mut shared.extensions, extension(value)?)?,
            _ => {}
        }
        Ok(())
    }
}

impl Open {
    /// Reads what comes after `m=`.
    fn new(value: &str, line: usize) -> Read<Self> {
        const WRONG: &str = "A section does not say what it is for";
        let mut words = value.split_ascii_whitespace();
        let media = match words.next().ok_or(WRONG)? {
            "audio" => Media::Audio,
            "video" => Media::Video,
            "application" => Media::Data,
            _ => return Err("This kind of section is not known"),
        };
        let port = words.next().ok_or(WRONG)?;
        let port =
            port.split('/').next().unwrap_or(port).parse().map_err(|_| "The port of a section is wrong")?;
        let protocol = words.next().ok_or(WRONG)?.to_owned();
        let formats: Vec<_> = words.map(str::to_owned).collect();
        if formats.is_empty() || formats.len() > MAX_ITEMS {
            return Err("A section has no formats, or too many");
        }
        Ok(Self {
            section: Section { protocol, ..Section::new(media) },
            line,
            formats,
            port,
            direction: None,
            maps: Vec::new(),
            parameters: Vec::new(),
            feedback: Vec::new(),
            layers: Vec::new(),
            paused: Vec::new(),
            old_streams: Vec::new(),
        })
    }

    fn attribute(&mut self, name: &str, value: &str) -> Read<()> {
        let section = &mut self.section;
        if let Some(direction) = direction(name) {
            self.direction = Some(direction);
            return Ok(());
        }
        match name {
            "mid" => {
                if value.is_empty() || value.len() > 255 || !value.bytes().all(is_token) {
                    return Err("The name of a section is wrong");
                }
                section.mid = Some(value.to_owned());
            }
            "bundle-only" => section.is_bundle_only = true,
            "ice-ufrag" => section.fragment = Some(fragment(value)?),
            "ice-pwd" => section.password = Some(password(value)?),
            "ice-options" => section.trickles |= trickles(value),
            "fingerprint" => push(&mut section.fingerprints, fingerprint(value)?)?,
            "setup" => section.setup = Some(setup(value)?),
            "rtcp-mux" => section.shares_rtcp = true,
            "rtcp-rsize" => section.has_short_rtcp = true,
            "rtpmap" => push(&mut self.maps, map(value).ok_or("A codec is described wrongly")?)?,
            "fmtp" => {
                let (payload, text) = value.split_once(' ').ok_or("The parameters of a codec are wrong")?;
                // In sections for data this is an old way to say something else.
                if let Ok(payload) = payload.parse() {
                    push(&mut self.parameters, (payload, text.trim().to_owned()))?;
                }
            }
            "rtcp-fb" => {
                let (payload, text) = value.split_once(' ').ok_or("The feedback for a codec is wrong")?;
                let payload = match payload {
                    "*" => None,
                    _ => Some(payload.parse().map_err(|_| "The feedback for a codec is wrong")?),
                };
                push(&mut self.feedback, (payload, text.trim().to_owned()))?;
            }
            "extmap" => push(&mut section.extensions, extension(value)?)?,
            "msid" => {
                let mut words = value.split_ascii_whitespace();
                let stream = words.next().ok_or("A stream has no name")?.to_owned();
                push(&mut section.streams, (stream, words.next().map(str::to_owned)))?;
            }
            "ssrc" => {
                let (id, rest) = value.split_once(' ').unwrap_or((value, ""));
                let id: u32 = id.parse().map_err(|_| "The number of a source is wrong")?;
                let name = rest.strip_prefix("cname:").map(str::to_owned);
                // An old way to name streams.
                if let Some(words) = rest.strip_prefix("msid:") {
                    let mut words = words.split_ascii_whitespace();
                    let stream = (words.next().unwrap_or("-").to_owned(), words.next().map(str::to_owned));
                    if !self.old_streams.contains(&stream) {
                        push(&mut self.old_streams, stream)?;
                    }
                }
                match section.sources.iter_mut().find(|it| it.0 == id) {
                    Some(source) => source.1 = name.or(source.1.take()),
                    None => push(&mut section.sources, (id, name))?,
                }
            }
            "ssrc-group" => {
                let mut words = value.split_ascii_whitespace();
                let kind = words.next().ok_or("A group of sources has no name")?.to_owned();
                let ids = words.map(str::parse).collect::<Result<_, _>>();
                push(
                    &mut section.source_groups,
                    (kind, ids.map_err(|_| "The number of a source is wrong")?),
                )?;
            }
            "rid" => {
                let mut words = value.split_ascii_whitespace();
                let id = words.next().filter(|it| it.len() <= 255 && it.bytes().all(is_layer_char));
                let id = id.ok_or("The name of a layer is wrong")?.to_owned();
                let is_sent = match words.next() {
                    Some("send") => true,
                    Some("recv") => false,
                    _ => return Err("A layer has no direction"),
                };
                // The first one counts.
                if self.layers.iter().all(|it| it.0 != id) {
                    push(&mut self.layers, (id, is_sent))?;
                }
            }
            "simulcast" => {
                let lists = value.split_ascii_whitespace().filter(|it| !matches!(*it, "send" | "recv"));
                let paused = lists.flat_map(|it| it.split([';', ','])).filter_map(|it| it.strip_prefix('~'));
                self.paused.extend(paused.take(MAX_ITEMS).map(str::to_owned));
            }
            // One that cannot be read may be of a kind that is not known here.
            "candidate" => {
                if let Some(candidate) = Candidate::read(&format!("candidate:{value}")) {
                    push(&mut section.candidates, candidate)?;
                }
            }
            "end-of-candidates" => section.has_all_candidates = true,
            "sctp-port" => section.sctp_port = Some(value.parse().map_err(|_| "The port for data is wrong")?),
            "max-message-size" => {
                section.max_message = Some(value.parse().map_err(|_| "The size of messages is wrong")?);
            }
            _ => {}
        }
        Ok(())
    }

    /// Puts together what was in different lines.
    fn close(self, shared: &Shared) -> Result<Section, Error> {
        let Self {
            mut section,
            line,
            formats,
            port,
            direction,
            maps,
            parameters,
            feedback,
            layers,
            paused,
            old_streams,
        } = self;
        let fail = |message| Error { line, message };
        section.is_rejected = port == 0 && !section.is_bundle_only;
        section.direction = direction.or(shared.direction).unwrap_or_default();
        if section.fragment.is_none() && section.password.is_none() {
            section.fragment.clone_from(&shared.fragment);
            section.password.clone_from(&shared.password);
        }
        if section.fragment.is_some() != section.password.is_some() {
            return Err(fail("A section has a name for ICE without a password, or the other way round"));
        }
        section.trickles |= shared.trickles;
        if section.streams.is_empty() {
            section.streams = old_streams;
        }
        if section.fingerprints.is_empty() {
            section.fingerprints.clone_from(&shared.fingerprints);
        }
        section.setup = section.setup.or(shared.setup);
        if section.media == Media::Data {
            // What is only for sound and pictures says nothing here.
            return Ok(Section {
                is_rejected: section.is_rejected,
                is_bundle_only: section.is_bundle_only,
                protocol: section.protocol,
                mid: section.mid,
                fragment: section.fragment,
                password: section.password,
                trickles: section.trickles,
                fingerprints: section.fingerprints,
                setup: section.setup,
                candidates: section.candidates,
                has_all_candidates: section.has_all_candidates,
                sctp_port: section.sctp_port,
                max_message: section.max_message,
                ..Section::new(Media::Data)
            });
        }
        (section.sctp_port, section.max_message) = (None, None);

        if section.extensions.is_empty() {
            section.extensions.clone_from(&shared.extensions);
        }
        for format in formats {
            let payload: u8 =
                format.parse().ok().filter(|it| *it < 128).ok_or_else(|| fail("A format is no number"))?;
            // These look like RTCP: <https://www.rfc-editor.org/rfc/rfc5761#section-4>
            if (64..96).contains(&payload) {
                return Err(fail(TAKEN_FORMAT));
            }
            if section.codecs.iter().any(|it| it.payload == payload) {
                continue;
            }
            let (name, clock, channels) = match maps.iter().find(|it| it.0 == payload) {
                Some((_, name, clock, channels)) => (name.as_str(), *clock, *channels),
                None => match payload {
                    0 => ("PCMU", 8000, 1),
                    8 => ("PCMA", 8000, 1),
                    9 => ("G722", 8000, 1),
                    13 => ("CN", 8000, 1),
                    // Nobody can know what this is.
                    _ => continue,
                },
            };
            section.codecs.push(Codec {
                payload,
                name: name.to_owned(),
                clock,
                channels,
                parameters: parameters.iter().find(|it| it.0 == payload).map(|it| it.1.clone()),
                feedback: feedback
                    .iter()
                    .filter(|it| it.0.is_none_or(|it| it == payload))
                    .map(|it| it.1.clone())
                    .take(MAX_FEEDBACK)
                    .collect(),
            });
        }
        section.layers = layers
            .into_iter()
            .map(|(id, is_sent)| Layer { is_paused: paused.contains(&id), id, is_sent })
            .collect();
        Ok(section)
    }
}

fn push<T>(items: &mut Vec<T>, item: T) -> Read<()> {
    if items.len() == MAX_ITEMS {
        return Err("There are too many lines of one kind");
    }
    items.push(item);
    Ok(())
}

fn origin(value: &str) -> Option<(u64, u64)> {
    let words: Vec<_> = value.split_ascii_whitespace().collect();
    let &[_, id, version, _, _, _] = words.as_slice() else { return None };
    Some((id.parse().ok()?, version.parse().ok()?))
}

fn direction(name: &str) -> Option<Direction> {
    Direction::ALL.into_iter().find(|it| it.name() == name)
}

const WRONG_NAME: &str = "The name for ICE is wrong";
const WRONG_PASSWORD: &str = "The password for ICE is wrong";
const TAKEN_FORMAT: &str = "The number of a format is one of RTCP";

impl Error {
    /// Whether this can be read, but must not be used.
    pub fn is_about_use(&self) -> bool {
        [WRONG_NAME, WRONG_PASSWORD, TAKEN_FORMAT].contains(&self.message)
    }
}

fn fragment(value: &str) -> Read<String> {
    let fits = (4..=256).contains(&value.len()) && value.bytes().all(is_ice_char);
    fits.then(|| value.to_owned()).ok_or(WRONG_NAME)
}

fn password(value: &str) -> Read<String> {
    let fits = (22..=256).contains(&value.len()) && value.bytes().all(is_ice_char);
    fits.then(|| value.to_owned()).ok_or(WRONG_PASSWORD)
}

fn trickles(value: &str) -> bool {
    value.split_ascii_whitespace().any(|it| it == "trickle")
}

fn fingerprint(value: &str) -> Read<Fingerprint> {
    const WRONG: &str = "A fingerprint is wrong";
    let (algorithm, hex) = value.split_once(' ').ok_or(WRONG)?;
    let byte = |it: &str| {
        let is_hex = it.len() == 2 && it.bytes().all(|it| it.is_ascii_hexdigit());
        is_hex.then(|| u8::from_str_radix(it, 16).ok()).flatten()
    };
    let bytes: Vec<u8> = hex.trim().split(':').map(byte).collect::<Option<_>>().ok_or(WRONG)?;
    let algorithm = algorithm.to_ascii_lowercase();
    let length = match algorithm.as_str() {
        "sha-1" => 20,
        "sha-224" => 28,
        "sha-256" => 32,
        "sha-384" => 48,
        "sha-512" => 64,
        _ => bytes.len(),
    };
    if bytes.len() == length { Ok(Fingerprint { algorithm, bytes }) } else { Err(WRONG) }
}

fn setup(value: &str) -> Read<Setup> {
    [Setup::Active, Setup::Passive, Setup::Either]
        .into_iter()
        .find(|it| it.name() == value)
        .ok_or("Who begins with DTLS is not known")
}

fn extension(value: &str) -> Read<Extension> {
    const WRONG: &str = "A header extension is wrong";
    let mut words = value.split_ascii_whitespace();
    let id = words.next().ok_or(WRONG)?;
    let (id, way) = id.split_once('/').map_or((id, None), |(id, way)| (id, Some(way)));
    Ok(Extension {
        id: id.parse().ok().filter(|it| *it != 0).ok_or(WRONG)?,
        direction: way.map(|it| direction(it).ok_or(WRONG)).transpose()?,
        uri: words.next().ok_or(WRONG)?.to_owned(),
    })
}

/// Reads what `a=rtpmap:` says, such as `111 opus/48000/2`.
fn map(value: &str) -> Option<(u8, String, u32, u16)> {
    let (payload, codec) = value.split_once(' ')?;
    let mut parts = codec.trim().split('/');
    let name = parts.next().filter(|it| !it.is_empty() && it.bytes().all(is_token))?;
    let clock = parts.next()?.parse().ok().filter(|it| *it != 0)?;
    let channels = parts.next().map_or(Some(1), |it| it.parse().ok())?;
    Some((payload.parse().ok()?, name.to_owned(), clock, channels))
}

const fn is_layer_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

/// <https://www.rfc-editor.org/rfc/rfc8866#section-9>
const fn is_token(byte: u8) -> bool {
    matches!(byte, 0x21 | 0x23..=0x27 | 0x2A..=0x2B | 0x2D..=0x2E | 0x30..=0x39 | 0x41..=0x5A | 0x5E..=0x7E)
}
