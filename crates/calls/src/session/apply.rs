//! Takes descriptions of both sides.

use super::{Agreed, Before, Change, Fault, Kind, Made, Session, Signaling, Undo};
use crate::sdp::{Codec, Description, Direction, Media, Section, Setup};
use std::rc::Rc;

impl Session {
    /// Takes a description that was made here. An empty text means the one that fits.
    pub fn set_local(&mut self, kind: Kind, text: &str) -> Result<Vec<Change>, Fault> {
        let made = match kind {
            Kind::Rollback if self.state == Signaling::LocalOffer => return self.roll_back(),
            Kind::Rollback => return Err(Fault::State("There is no own offer to take back")),
            Kind::Offer => {
                if !matches!(self.state, Signaling::Stable | Signaling::LocalOffer) {
                    return Err(Fault::State("An offer does not fit now"));
                }
                if text.is_empty() {
                    self.create_offer(false)?;
                }
                &mut self.last_offer
            }
            Kind::Pranswer | Kind::Answer => {
                if !matches!(self.state, Signaling::RemoteOffer | Signaling::LocalPranswer) {
                    return Err(Fault::State("There is no offer to answer"));
                }
                if text.is_empty() {
                    self.create_answer()?;
                }
                &mut self.last_answer
            }
        };
        // A first answer may be said again, also as the last one.
        let keeps = kind == Kind::Pranswer;
        let fitting = made.as_ref().and_then(|made| {
            if text.is_empty() || made.text == text { Some(made.clone()) } else { edited(made, text) }
        });
        let Made { description, keys, text } = fitting.ok_or(Fault::Modified)?;
        if !keeps {
            *made = None;
        }
        self.version = description.version;
        let agreed = Agreed { kind, text: text.into(), description: Rc::new(description) };
        let sections = &agreed.description.sections;
        let mut changes = Vec::new();

        if kind == Kind::Offer {
            self.remember();
            self.wants_restart = false;
            for (section, key) in sections.iter().zip(keys) {
                self.saw_mid(section.mid.as_deref());
                match key.and_then(|key| self.transceiver_mut(key)) {
                    Some(transceiver) => transceiver.mid.clone_from(&section.mid),
                    None if section.media == Media::Data && !section.is_rejected => {
                        self.data_mid.clone_from(&section.mid);
                    }
                    None => {}
                }
            }
        } else {
            for (section, key) in sections.iter().zip(keys) {
                if let Some(key) = key {
                    self.agree(key, section, section.direction, kind, &mut changes);
                }
            }
        }
        if let Some(section) = sections.iter().find(|it| !it.is_rejected)
            && let (Some(fragment), Some(password)) = (&section.fragment, &section.password)
        {
            // An answer with new names is as good as an offer with them.
            self.wants_restart &= kind != Kind::Answer || *fragment == self.credentials.fragment;
            self.credentials = super::Credentials { fragment: fragment.clone(), password: password.clone() };
        }
        match kind {
            Kind::Answer => {
                self.current_remote = self.pending_remote.take();
                self.current_local = Some(agreed);
                self.settle();
            }
            _ => {
                self.state =
                    if kind == Kind::Offer { Signaling::LocalOffer } else { Signaling::LocalPranswer };
                self.pending_local = Some(agreed);
            }
        }
        Ok(changes)
    }

    /// Takes a description of the other side.
    pub fn set_remote(&mut self, kind: Kind, text: &str) -> Result<Vec<Change>, Fault> {
        if kind == Kind::Rollback {
            return match self.state {
                Signaling::RemoteOffer => self.roll_back(),
                _ => Err(Fault::State("There is no offer of the other side to take back")),
            };
        }
        let fits = match kind {
            Kind::Offer => {
                matches!(self.state, Signaling::Stable | Signaling::LocalOffer | Signaling::RemoteOffer)
            }
            _ => matches!(self.state, Signaling::LocalOffer | Signaling::RemotePranswer),
        };
        if !fits {
            return Err(Fault::State("This description does not fit now"));
        }
        let mut description = Description::read(text).map_err(|error| {
            if error.is_about_use() { Fault::Access(error.message) } else { Fault::Syntax(error) }
        })?;
        self.name_sections(&mut description);
        // Our own offer is taken back if theirs comes first, and then counts no more.
        let takes_back = kind == Kind::Offer && self.state == Signaling::LocalOffer;
        let before = match kind {
            Kind::Offer => self.current_remote.as_ref(),
            _ => self.pending_local.as_ref(),
        };
        check(&description, before.map(|it| &*it.description), kind)?;
        if let Some(known) = &self.current_remote {
            let is_other = |(new, old): (&Section, &Section)| {
                !new.is_rejected
                    && !old.is_rejected
                    && new.fragment == old.fragment
                    && !new.fingerprints.iter().any(|it| old.fingerprints.contains(it))
            };
            if description.sections.iter().zip(&known.description.sections).any(is_other) {
                return Err(Fault::Access("Somebody else can only answer after new names for ICE"));
            }
        }

        let mut changes = if takes_back { self.roll_back()? } else { Vec::new() };
        if kind == Kind::Offer && self.state == Signaling::Stable {
            self.remember();
        }
        let agreed = Agreed { kind, text: text.into(), description: Rc::new(description) };
        for section in &agreed.description.sections {
            self.saw_mid(section.mid.as_deref());
            if section.media == Media::Data {
                if section.is_rejected {
                    self.data_mid.take_if(|it| section.mid.as_ref() == Some(it));
                } else {
                    self.data_mid.clone_from(&section.mid);
                }
                continue;
            }
            if let Some(key) = self.transceiver_for(section, kind, &mut changes) {
                if let Some(transceiver) = self.transceiver_mut(key) {
                    transceiver.mid.clone_from(&section.mid);
                }
                self.agree(key, section, section.direction.reversed(), kind, &mut changes);
            }
        }
        match kind {
            Kind::Answer => {
                self.current_local = self.pending_local.take();
                self.current_remote = Some(agreed);
                self.settle();
            }
            _ => {
                self.state =
                    if kind == Kind::Offer { Signaling::RemoteOffer } else { Signaling::RemotePranswer };
                self.pending_remote = Some(agreed);
            }
        }
        // An answer that was made for an older offer does not fit anymore.
        self.last_answer = None;
        Ok(changes)
    }

    /// Which transceiver is for a section of the other side. Offers may bring new ones.
    fn transceiver_for(&mut self, section: &Section, kind: Kind, changes: &mut Vec<Change>) -> Option<u32> {
        if let Some(known) = self.transceivers.iter().find(|it| it.mid == section.mid) {
            return Some(known.key);
        }
        if kind != Kind::Offer || section.is_rejected {
            return None;
        }
        let is_waiting = |it: &&super::Transceiver| {
            it.is_from_track && it.mid.is_none() && !it.is_stopping && it.media == section.media
        };
        if section.direction.receives()
            && let Some(waiting) = self.transceivers.iter().find(is_waiting)
        {
            return Some(waiting.key);
        }
        let key = self.add(section.media, Direction::Receive, Vec::new(), String::new());
        changes.push(Change::Added(key));
        Some(key)
    }

    /// Takes what a description says about one transceiver. The direction is that of
    /// this side.
    fn agree(
        &mut self,
        key: u32,
        section: &Section,
        direction: Direction,
        kind: Kind,
        changes: &mut Vec<Change>,
    ) {
        let is_answer = kind != Kind::Offer;
        // Own offers change nothing here, so every offer is one of the other side.
        let is_remote = !is_answer || matches!(self.state, Signaling::LocalOffer | Signaling::RemotePranswer);
        let Some(transceiver) = self.transceiver_mut(key).filter(|it| !it.is_stopped) else { return };
        let direction = if section.is_rejected { Direction::Neither } else { direction };
        let did_receive = transceiver.fired.receives();
        if is_remote {
            // Those who name no streams at all mean that there is one.
            let named = section.streams.iter().map(|it| it.0.clone()).filter(|it| it != "-");
            let streams: Vec<_> =
                if section.streams.is_empty() { vec!["default".to_owned()] } else { named.collect() };
            let streams = if direction.receives() { streams } else { Vec::new() };
            let has_changed = streams != transceiver.remote_streams;
            transceiver.remote_streams = streams;
            if direction.receives() && (!did_receive || has_changed) {
                changes.push(Change::Receives(key));
            }
        }
        if did_receive && !direction.receives() {
            changes.push(Change::Ends(key));
        }
        transceiver.fired = direction;
        if is_answer {
            transceiver.current = Some(direction);
        }
        if section.is_rejected && (kind == Kind::Answer || is_remote) {
            (transceiver.is_stopping, transceiver.is_stopped) = (true, true);
            (transceiver.direction, transceiver.current) = (Direction::Neither, None);
            changes.push(Change::Stopped(key));
        }
    }

    fn settle(&mut self) {
        self.state = Signaling::Stable;
        (self.pending_local, self.pending_remote, self.undo) = (None, None, None);
        (self.last_offer, self.last_answer) = (None, None);
        self.transceivers.retain(|it| !it.is_stopped);
    }

    /// Keeps what an offer may change, unless one is open already.
    fn remember(&mut self) {
        if self.undo.is_some() {
            return;
        }
        let before = self.transceivers.iter().map(|it| Before {
            key: it.key,
            mid: it.mid.clone(),
            fired: it.fired,
            remote_streams: it.remote_streams.clone(),
        });
        self.undo = Some(Undo {
            transceivers: before.collect(),
            data_mid: self.data_mid.clone(),
            credentials: self.credentials.clone(),
        });
    }

    fn roll_back(&mut self) -> Result<Vec<Change>, Fault> {
        if !matches!(self.state, Signaling::LocalOffer | Signaling::RemoteOffer) {
            return Err(Fault::State("There is no offer to take back"));
        }
        let mut changes = Vec::new();
        let Some(undo) = self.undo.take() else { return Ok(changes) };
        for transceiver in &mut self.transceivers {
            let key = transceiver.key;
            let before = undo.transceivers.iter().find(|it| it.key == key);
            let (mid, fired, streams) = match before {
                Some(it) => (it.mid.clone(), it.fired, it.remote_streams.clone()),
                None => (None, Direction::Neither, Vec::new()),
            };
            let has_changed = streams != transceiver.remote_streams;
            match (transceiver.fired.receives(), fired.receives()) {
                (true, false) => changes.push(Change::Ends(key)),
                (false, true) => changes.push(Change::Receives(key)),
                (true, true) if has_changed => changes.push(Change::Receives(key)),
                _ => {}
            }
            // One that this side made after the offer has no section, and just stays.
            let is_of_offer =
                before.is_none() && transceiver.mid.is_some() && self.state == Signaling::RemoteOffer;
            if is_of_offer && !transceiver.is_from_track && !transceiver.has_track {
                (transceiver.is_stopping, transceiver.is_stopped) = (true, true);
                changes.push(Change::Removed(key));
            }
            (transceiver.mid, transceiver.fired, transceiver.remote_streams) = (mid, fired, streams);
        }
        self.transceivers.retain(|it| !changes.contains(&Change::Removed(it.key)));
        (self.data_mid, self.credentials) = (undo.data_mid, undo.credentials);
        (self.pending_local, self.pending_remote) = (None, None);
        // An offer from before fits again.
        self.last_answer = None;
        self.state = Signaling::Stable;
        Ok(changes)
    }

    /// New names must not be ones that were there before.
    fn saw_mid(&mut self, mid: Option<&str>) {
        if let Some(number) = mid.and_then(|it| it.parse::<u32>().ok()).filter(|it| *it < u32::MAX / 2) {
            self.next_mid = self.next_mid.max(number + 1);
        }
    }

    /// Some leave the names of sections out.
    fn name_sections(&self, description: &mut Description) {
        let own = self.local().map(|it| it.description.clone());
        for index in 0..description.sections.len() {
            if description.sections[index].mid.is_some() {
                continue;
            }
            let same_place = own.as_ref().and_then(|it| it.sections.get(index)).and_then(|it| it.mid.clone());
            let is_free = |mid: &String| description.sections.iter().all(|it| it.mid.as_ref() != Some(mid));
            let mid = same_place.filter(is_free);
            let mid = mid.or_else(|| (self.next_mid..=u32::MAX).map(|it| it.to_string()).find(is_free));
            description.sections[index].mid = mid;
        }
    }
}

/// What a script made of an own description. The standard refuses all of that, but other
/// browsers do not, and many pages choose codecs or qualities this way. It must still be
/// the same connection, and nothing that this side did not say it can do.
fn edited(made: &Made, text: &str) -> Option<Made> {
    let new = Description::read(text).ok()?;
    let old = &made.description;
    let is_same = |(new, old): (&Section, &Section)| {
        let knows = |codec: &Codec| {
            let parts = |it: &Codec| (it.payload, it.name.to_ascii_lowercase(), it.clock, it.channels);
            old.codecs.iter().any(|old| parts(old) == parts(codec))
        };
        (new.media, &new.mid, new.is_rejected) == (old.media, &old.mid, old.is_rejected)
            && (&new.fragment, &new.password) == (&old.fragment, &old.password)
            && (&new.fingerprints, new.setup) == (&old.fingerprints, old.setup)
            && (new.shares_rtcp, new.sctp_port) == (old.shares_rtcp, old.sctp_port)
            && new.direction.and(old.direction) == new.direction
            && new.codecs.is_empty() == old.codecs.is_empty()
            && new.codecs.iter().all(knows)
            && new
                .extensions
                .iter()
                .all(|it| old.extensions.iter().any(|old| (old.id, &old.uri) == (it.id, &it.uri)))
    };
    let fits = new.sections.len() == old.sections.len()
        && new.bundles == old.bundles
        && new.sections.iter().zip(&old.sections).all(is_same);
    let description = Description { id: old.id, version: old.version, ..new };
    fits.then(|| Made { text: text.to_owned(), description, keys: made.keys.clone() })
}

/// Whether a description can be used at all, and goes on from the one before.
fn check(new: &Description, before: Option<&Description>, kind: Kind) -> Result<(), Fault> {
    let fail = |message| Err(Fault::Access(message));
    let old = before.map_or(&[][..], |it| &it.sections);
    let is_answer = kind != Kind::Offer;
    if new.sections.len() < old.len() || (is_answer && new.sections.len() != old.len()) {
        return fail("The description does not have as many sections as the one before");
    }
    for (new, old) in new.sections.iter().zip(old) {
        let is_same = new.media == old.media && new.mid == old.mid;
        // The place of a rejected section may be used for something else.
        if !is_same && (is_answer || !old.is_rejected) {
            return fail("The sections are not the same as before");
        }
    }
    let mut mids: Vec<_> = new.sections.iter().filter_map(|it| it.mid.as_ref()).collect();
    mids.sort_unstable();
    if mids.windows(2).any(|it| it[0] == it[1]) {
        return fail("Two sections have the same name");
    }
    let open: Vec<_> = new.sections.iter().filter(|it| !it.is_rejected).collect();
    for section in &open {
        if section.fragment.is_none() || section.password.is_none() {
            return fail("A section has no name and password for ICE");
        }
        if section.fingerprints.is_empty() {
            return fail("A section has no fingerprint");
        }
        if section.media != Media::Data && !section.shares_rtcp {
            return fail("A section needs a port of its own for RTCP");
        }
        if is_answer && section.setup == Some(Setup::Either) {
            return fail("An answer has to say who begins with DTLS");
        }
    }
    if is_answer
        && open.len() > 1
        && !open
            .iter()
            .all(|it| new.bundles.iter().any(|group| it.mid.as_ref().is_some_and(|it| group.contains(it))))
    {
        return fail("The sections do not share one transport");
    }
    Ok(())
}
