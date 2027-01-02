//! Makes offers and answers.

use super::{Agreed, Credentials, Fault, Kind, Made, Session, Signaling, Transceiver, section, told};
use crate::codecs::{common, extensions, renumbered, repeated};
use crate::sdp::{Codec, Description, Direction, Media, Section, Setup};

impl Session {
    /// <https://www.rfc-editor.org/rfc/rfc9429#section-5.2>
    pub fn create_offer(&mut self, restarts: bool) -> Result<String, Fault> {
        if !matches!(self.state, Signaling::Stable | Signaling::LocalOffer) {
            return Err(Fault::State("An offer cannot be made now"));
        }
        let credentials =
            if restarts || self.wants_restart { (self.fresh)() } else { self.credentials.clone() };
        let mut next_mid = self.next_mid;
        let mut new_mid = || {
            next_mid += 1;
            (next_mid - 1).to_string()
        };
        let mut waiting = self.transceivers.iter().filter(|it| it.mid.is_none() && !it.is_stopping);
        let (mut sections, mut keys) = (Vec::new(), Vec::new());

        // Sections never go away and never move.
        let before = self.local().map(|it| it.description.clone());
        for old in before.iter().flat_map(|it| &it.sections) {
            let mid = old.mid.clone().unwrap_or_default();
            let own = self.transceivers.iter().find(|it| it.mid.as_ref() == Some(&mid) && !it.is_stopping);
            if let Some(transceiver) = own {
                sections.push(self.offer_section(transceiver, mid, &credentials));
                keys.push(Some(transceiver.key));
            } else if old.media == Media::Data && self.data_mid.as_ref() == Some(&mid) {
                sections.push(self.data_section(mid, Setup::Either, &credentials));
                keys.push(None);
            } else if let Some(transceiver) = self.is_free(&mid).then(|| waiting.next()).flatten() {
                sections.push(self.offer_section(transceiver, new_mid(), &credentials));
                keys.push(Some(transceiver.key));
            } else {
                let stopping = self.transceivers.iter().find(|it| it.mid.as_ref() == Some(&mid));
                keys.push(stopping.map(|it| it.key));
                sections.push(rejected(old));
            }
        }
        for transceiver in waiting {
            sections.push(self.offer_section(transceiver, new_mid(), &credentials));
            keys.push(Some(transceiver.key));
        }
        if self.wants_data && self.data_mid.is_none() {
            sections.push(self.data_section(new_mid(), Setup::Either, &credentials));
            keys.push(None);
        }

        let mids: Vec<_> =
            sections.iter().filter(|it| !it.is_rejected).filter_map(|it| it.mid.clone()).collect();
        let made = self.finish(sections, keys, if mids.is_empty() { Vec::new() } else { vec![mids] });
        let text = made.text.clone();
        self.last_offer = Some(made);
        Ok(text)
    }

    /// <https://www.rfc-editor.org/rfc/rfc9429#section-5.3>
    pub fn create_answer(&mut self) -> Result<String, Fault> {
        let offer = match (self.state, &self.pending_remote) {
            (Signaling::RemoteOffer | Signaling::LocalPranswer, Some(offer)) => offer.description.clone(),
            _ => return Err(Fault::State("There is no offer to answer")),
        };
        // New names of the other side ask for new ones of this side.
        let name = |it: &Description| {
            it.sections.iter().find(|it| !it.is_rejected).and_then(|it| it.fragment.clone())
        };
        let old = self.current_remote.as_ref().and_then(|it| name(&it.description));
        let is_restarted = old.is_some() && name(&offer) != old && self.pending_local.is_none();
        let credentials = if is_restarted { (self.fresh)() } else { self.credentials.clone() };

        let usual = self.settled().unwrap_or(Setup::Active);
        let (mut sections, mut keys) = (Vec::new(), Vec::new());
        for theirs in &offer.sections {
            let mid = theirs.mid.clone().unwrap_or_default();
            let transceiver = self.transceivers.iter().find(|it| it.mid.as_ref() == Some(&mid));
            keys.push(transceiver.map(|it| it.key));
            let setup = match theirs.setup {
                Some(Setup::Active) => Setup::Passive,
                Some(Setup::Passive) => Setup::Active,
                _ => usual,
            };
            let is_shared = offer.bundles.first().is_none_or(|it| it.contains(&mid))
                || offer.sections.iter().filter(|it| !it.is_rejected).count() == 1;
            sections.push(match transceiver {
                _ if theirs.is_rejected || !is_shared => rejected(theirs),
                None if theirs.media == Media::Data => self.data_section(mid, setup, &credentials),
                Some(transceiver) if !transceiver.is_stopped => {
                    self.answer_section(transceiver, theirs, setup, &credentials)
                }
                _ => rejected(theirs),
            });
        }
        let is_open =
            |mid: &String| sections.iter().any(|it| !it.is_rejected && it.mid.as_ref() == Some(mid));
        let shared: Vec<_> = offer.bundles.iter().flatten().filter(|it| is_open(it)).cloned().collect();
        let made = self.finish(sections, keys, if shared.is_empty() { Vec::new() } else { vec![shared] });
        let text = made.text.clone();
        self.last_answer = Some(made);
        Ok(text)
    }

    /// What this side is in the connection that there is. It stays that, whoever makes
    /// the next offer: <https://www.rfc-editor.org/rfc/rfc8842#section-5.3>
    fn settled(&self) -> Option<Setup> {
        let setup = |it: &Agreed| {
            it.description.sections.iter().find(|it| !it.is_rejected).and_then(|section| section.setup)
        };
        let (local, remote) = (self.current_local.as_ref()?, self.current_remote.as_ref()?);
        if local.kind != Kind::Offer {
            return setup(local);
        }
        Some(if setup(remote)? == Setup::Active { Setup::Passive } else { Setup::Active })
    }

    fn finish(&self, sections: Vec<Section>, keys: Vec<Option<u32>>, bundles: Vec<Vec<String>>) -> Made {
        let description = Description {
            id: self.id,
            version: self.version + 1,
            bundles,
            has_stream_semantics: true,
            allows_mixed_extensions: true,
            sections,
        };
        Made { text: description.to_string(), description, keys }
    }

    /// Whether both sides gave up the section with this name, so that another
    /// transceiver can have its place.
    fn is_free(&self, mid: &str) -> bool {
        [&self.current_local, &self.current_remote]
            .into_iter()
            .flatten()
            .any(|it| section(&it.description, mid).is_some_and(|it| it.is_rejected))
    }

    /// What a transceiver can do, in the order that scripts want.
    fn codecs(&self, transceiver: &Transceiver) -> Vec<Codec> {
        let all = self.abilities.codecs(transceiver.media);
        transceiver.preferred.clone().unwrap_or_else(|| all.to_vec())
    }

    fn offer_section(&self, transceiver: &Transceiver, mid: String, credentials: &Credentials) -> Section {
        let agreed = self.current_remote.as_ref().and_then(|it| section(&it.description, &mid));
        let mut codecs = renumbered(&self.codecs(transceiver), agreed.map_or(&[], |it| &it.codecs));
        let mut extensions = extensions(transceiver.media);
        if let Some(agreed) = agreed {
            // A number that means something already goes on to mean that.
            for extension in &mut extensions {
                if let Some(known) = agreed.extensions.iter().find(|it| it.uri == extension.uri) {
                    extension.id = known.id;
                }
            }
            let mut used = Vec::new();
            extensions.retain(|it| {
                let is_new = !used.contains(&it.id);
                used.push(it.id);
                is_new
            });
        } else {
            self.renumber(&mut extensions);
        }
        codecs.dedup_by_key(|it| it.payload);
        let section =
            Section { codecs, extensions, ..self.media_section(transceiver, Setup::Either, credentials) };
        Section { mid: Some(mid), ..self.with_track(section, transceiver, transceiver.direction) }
    }

    fn answer_section(
        &self,
        transceiver: &Transceiver,
        theirs: &Section,
        setup: Setup,
        credentials: &Credentials,
    ) -> Section {
        let codecs = common(&theirs.codecs, &self.codecs(transceiver), transceiver.preferred.is_some());
        if codecs.is_empty() {
            return rejected(theirs);
        }
        let known = extensions(transceiver.media);
        let offered = theirs
            .extensions
            .iter()
            .filter(|it| known.iter().any(|known| known.uri == it.uri) && self.is_usable(it));
        let extensions = offered.cloned().map(|mut it| {
            it.direction = it.direction.map(Direction::reversed);
            it
        });
        let direction = transceiver.direction.and(theirs.direction.reversed());
        let section = Section {
            mid: theirs.mid.clone(),
            protocol: theirs.protocol.clone(),
            codecs,
            extensions: extensions.collect(),
            has_short_rtcp: theirs.has_short_rtcp,
            ..self.media_section(transceiver, setup, credentials)
        };
        self.with_track(section, transceiver, direction)
    }

    fn with_track(&self, section: Section, transceiver: &Transceiver, direction: Direction) -> Section {
        let (mut streams, mut sources, mut source_groups) = (Vec::new(), Vec::new(), Vec::new());
        if direction.sends() {
            streams = told(&transceiver.streams)
                .into_iter()
                .map(|it| (it, Some(transceiver.track.clone())))
                .collect();
            sources.push((transceiver.source, Some(self.source_name.clone())));
            if section.codecs.iter().any(|it| repeated(it).is_some()) {
                sources.push((transceiver.repeats, Some(self.source_name.clone())));
                source_groups.push(("FID".to_owned(), vec![transceiver.source, transceiver.repeats]));
            }
        }
        Section { direction, streams, sources, source_groups, ..section }
    }

    fn media_section(&self, transceiver: &Transceiver, setup: Setup, credentials: &Credentials) -> Section {
        Section {
            shares_rtcp: true,
            has_short_rtcp: true,
            ..self.transport(Section::new(transceiver.media), setup, credentials)
        }
    }

    fn data_section(&self, mid: String, setup: Setup, credentials: &Credentials) -> Section {
        Section {
            mid: Some(mid),
            sctp_port: Some(5000),
            max_message: Some(self.max_message),
            ..self.transport(Section::new(Media::Data), setup, credentials)
        }
    }

    fn transport(&self, section: Section, setup: Setup, credentials: &Credentials) -> Section {
        Section {
            fragment: Some(credentials.fragment.clone()),
            password: Some(credentials.password.clone()),
            trickles: true,
            fingerprints: vec![self.fingerprint.clone()],
            setup: Some(setup),
            ..section
        }
    }

    /// The name that all sources of this side have.
    pub fn source_name(&self) -> &str {
        &self.source_name
    }
}

/// A section that nobody uses. It only keeps its place.
fn rejected(old: &Section) -> Section {
    Section {
        is_rejected: true,
        mid: old.mid.clone(),
        protocol: old.protocol.clone(),
        direction: if old.media == Media::Data { Direction::Both } else { Direction::Neither },
        codecs: old.codecs.iter().take(1).cloned().collect(),
        ..Section::new(old.media)
    }
}
