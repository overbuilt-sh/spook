//! What two sides have agreed on, and what is still open: <https://www.rfc-editor.org/rfc/rfc9429>

mod agreed;
mod apply;
mod make;
#[cfg(test)]
mod tests;

use crate::codecs::Abilities;
use crate::sdp::{self, Codec, Description, Direction, Extension, Fingerprint, Media, Section};
use std::cell::OnceCell;
use std::rc::Rc;

/// The name and password of one side for ICE.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub fragment: String,
    pub password: String,
}

/// Where the exchange of offers and answers is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signaling {
    Stable,
    LocalOffer,
    RemoteOffer,
    LocalPranswer,
    RemotePranswer,
    Closed,
}

impl Signaling {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::LocalOffer => "have-local-offer",
            Self::RemoteOffer => "have-remote-offer",
            Self::LocalPranswer => "have-local-pranswer",
            Self::RemotePranswer => "have-remote-pranswer",
            Self::Closed => "closed",
        }
    }
}

/// What a description is meant as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Offer,
    Pranswer,
    Answer,
    Rollback,
}

/// Why something did not work. Scripts get a different error for each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Syntax(sdp::Error),
    /// This cannot be done now.
    State(&'static str),
    /// It can be read, and does not fit.
    Access(&'static str),
    /// A local description that was not made here.
    Modified,
}

/// A description that counts, and what it was meant as.
#[derive(Clone, Debug)]
pub struct Agreed {
    pub kind: Kind,
    /// As it was given.
    pub text: Rc<str>,
    pub description: Rc<Description>,
}

/// Sound or pictures in both directions.
#[derive(Clone, Debug)]
pub struct Transceiver {
    /// Tells it apart. Never used twice.
    pub key: u32,
    pub media: Media,
    /// The name of its section, once there is one.
    pub mid: Option<String>,
    /// What this side wants.
    pub direction: Direction,
    /// What both agreed on.
    pub current: Option<Direction>,
    /// What scripts last heard about receiving.
    fired: Direction,
    /// Streams and the name of the track that are told to the other side.
    pub streams: Vec<String>,
    pub track: String,
    /// The number of its source in packets.
    pub source: u32,
    /// That of packets that are sent again.
    pub repeats: u32,
    /// The streams that the other side puts its track into.
    pub remote_streams: Vec<String>,
    /// What scripts chose, in their order.
    pub preferred: Option<Vec<Codec>>,
    pub is_stopping: bool,
    pub is_stopped: bool,
    /// Whether `addTrack` made it. Only such ones are used for offers of the other side.
    pub is_from_track: bool,
    /// Whether `addTrack` used it since. It then stays when an offer is taken back.
    pub has_track: bool,
}

/// What scripts have to be told after a description was set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The other side made a new transceiver.
    Added(u32),
    /// It is gone again, as the offer was taken back.
    Removed(u32),
    Stopped(u32),
    /// Its track comes now, or is in other streams.
    Receives(u32),
    /// Its track does not come anymore.
    Ends(u32),
}

/// What a transceiver was before an offer.
struct Before {
    key: u32,
    mid: Option<String>,
    fired: Direction,
    remote_streams: Vec<String>,
}

/// What an offer that is open can be taken back to.
struct Undo {
    transceivers: Vec<Before>,
    data_mid: Option<String>,
    credentials: Credentials,
}

/// A description that was made here, and which transceivers its sections are for.
#[derive(Clone)]
struct Made {
    text: String,
    description: Description,
    keys: Vec<Option<u32>>,
}

/// One side of a call.
pub struct Session {
    id: u64,
    version: u64,
    /// The same name for all sources, so that the other side plays them in time.
    source_name: String,
    fingerprint: Fingerprint,
    credentials: Credentials,
    /// Makes random ones.
    fresh: fn() -> Credentials,
    number: fn() -> u32,
    abilities: Abilities,
    max_message: u64,
    state: Signaling,
    transceivers: Vec<Transceiver>,
    last_key: u32,
    next_mid: u32,
    /// Whether a page made a data channel.
    wants_data: bool,
    data_mid: Option<String>,
    wants_restart: bool,
    pub current_local: Option<Agreed>,
    pub pending_local: Option<Agreed>,
    pub current_remote: Option<Agreed>,
    pub pending_remote: Option<Agreed>,
    undo: Option<Undo>,
    last_offer: Option<Made>,
    last_answer: Option<Made>,
    /// What numbers of extensions mean in the connection, once there is one.
    meanings: OnceCell<Vec<Extension>>,
}

/// What a session needs to know about this side.
pub struct Identity {
    /// Random, and below 2⁶³.
    pub id: u64,
    pub source_name: String,
    pub fingerprint: Fingerprint,
    pub fresh: fn() -> Credentials,
    /// Makes random numbers.
    pub number: fn() -> u32,
    pub abilities: Abilities,
    /// The longest message that is taken.
    pub max_message: u64,
}

impl Session {
    pub fn new(identity: Identity) -> Self {
        let Identity { id, source_name, fingerprint, fresh, number, abilities, max_message } = identity;
        Self {
            id,
            version: 0,
            source_name,
            fingerprint,
            credentials: fresh(),
            fresh,
            number,
            abilities,
            max_message,
            state: Signaling::Stable,
            transceivers: Vec::new(),
            last_key: 0,
            next_mid: 0,
            wants_data: false,
            data_mid: None,
            wants_restart: false,
            current_local: None,
            pending_local: None,
            current_remote: None,
            pending_remote: None,
            undo: None,
            last_offer: None,
            last_answer: None,
            meanings: OnceCell::new(),
        }
    }

    pub const fn state(&self) -> Signaling {
        self.state
    }

    pub const fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    pub fn transceivers(&self) -> &[Transceiver] {
        &self.transceivers
    }

    pub fn transceiver(&self, key: u32) -> Option<&Transceiver> {
        self.transceivers.iter().find(|it| it.key == key)
    }

    pub fn transceiver_mut(&mut self, key: u32) -> Option<&mut Transceiver> {
        self.transceivers.iter_mut().find(|it| it.key == key)
    }

    pub fn add(&mut self, media: Media, direction: Direction, streams: Vec<String>, track: String) -> u32 {
        self.last_key += 1;
        let is_free = |number: &u32| {
            *number != 0 && self.transceivers.iter().all(|it| it.source != *number && it.repeats != *number)
        };
        let source = std::iter::repeat_with(self.number).find(is_free).unwrap_or(self.last_key);
        let is_other = |number: &u32| is_free(number) && *number != source;
        let repeats = std::iter::repeat_with(self.number).find(is_other).unwrap_or(self.last_key);
        self.transceivers.push(Transceiver {
            key: self.last_key,
            media,
            mid: None,
            direction,
            current: None,
            fired: Direction::Neither,
            streams,
            track,
            source,
            repeats,
            remote_streams: Vec::new(),
            preferred: None,
            is_stopping: false,
            is_stopped: false,
            is_from_track: false,
            has_track: false,
        });
        self.last_key
    }

    /// Ends one for good, once the other side agrees.
    pub fn stop(&mut self, key: u32) {
        if let Some(transceiver) = self.transceiver_mut(key) {
            transceiver.is_stopping = true;
            transceiver.direction = Direction::Neither;
        }
    }

    pub const fn want_data(&mut self) {
        self.wants_data = true;
    }

    /// The next offer finds new ways between both sides.
    pub const fn restart(&mut self) {
        self.wants_restart = true;
    }

    pub fn close(&mut self) {
        self.state = Signaling::Closed;
        for transceiver in &mut self.transceivers {
            (transceiver.is_stopping, transceiver.is_stopped) = (true, true);
            (transceiver.direction, transceiver.current) = (Direction::Neither, None);
        }
    }

    /// Whether this side has said how a section is sent. An offer of the other side
    /// alone changes nothing.
    pub fn has_transport(&self, mid: &str) -> bool {
        self.local().is_some_and(|it| section(&it.description, mid).is_some_and(|it| !it.is_rejected))
    }

    /// The description of this side that counts, even if it is not agreed on.
    pub const fn local(&self) -> Option<&Agreed> {
        if self.pending_local.is_some() { self.pending_local.as_ref() } else { self.current_local.as_ref() }
    }

    pub const fn remote(&self) -> Option<&Agreed> {
        if self.pending_remote.is_some() {
            self.pending_remote.as_ref()
        } else {
            self.current_remote.as_ref()
        }
    }

    /// Whether something is not agreed on yet:
    /// <https://w3c.github.io/webrtc-pc/#dfn-check-if-negotiation-is-needed>
    pub fn needs_negotiation(&self) -> bool {
        if self.wants_restart || (self.wants_data && self.data_mid.is_none()) {
            return true;
        }
        let find = |agreed: &Option<Agreed>, mid: &str| {
            agreed.as_ref().and_then(|it| section(&it.description, mid)).cloned()
        };
        self.transceivers.iter().filter(|it| !it.is_stopped).any(|transceiver| {
            if transceiver.is_stopping {
                return true;
            }
            let Some(mid) = &transceiver.mid else { return true };
            let (Some(local), Some(remote)) =
                (find(&self.current_local, mid), find(&self.current_remote, mid))
            else {
                return true;
            };
            let direction = transceiver.direction;
            if direction.sends() && {
                let mut known: Vec<&str> = local.streams.iter().map(|it| it.0.as_str()).collect();
                let wanted = told(&transceiver.streams);
                let mut wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
                known.sort_unstable();
                wanted.sort_unstable();
                known != wanted
            } {
                return true;
            }
            let theirs = remote.direction.reversed();
            if self.current_local.as_ref().is_some_and(|it| it.kind == Kind::Offer) {
                local.direction != direction && theirs != direction
            } else {
                local.direction != direction.and(theirs)
            }
        })
    }
}

/// What stands for the streams in a description. One `-` says that there are none.
fn told(streams: &[String]) -> Vec<String> {
    if streams.is_empty() { vec!["-".to_owned()] } else { streams.to_vec() }
}

fn section<'a>(description: &'a Description, mid: &str) -> Option<&'a Section> {
    description.sections.iter().find(|it| it.mid.as_deref() == Some(mid))
}
