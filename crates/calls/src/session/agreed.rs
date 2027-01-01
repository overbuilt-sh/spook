//! What both sides agreed on, for whoever sends and receives.

use super::{Agreed, Kind, Session, section};
use crate::codecs::parameter;
use crate::link::Flow;
use crate::sdp::{Codec, Extension, Media, Section};

impl Session {
    /// The descriptions of this side and the other that count together.
    fn pair(&self) -> Option<(&Agreed, &Agreed)> {
        // Both are open after a first answer. Otherwise one that is open is an offer.
        match (&self.pending_local, &self.pending_remote) {
            (Some(local), Some(remote)) => Some((local, remote)),
            _ => Some((self.current_local.as_ref()?, self.current_remote.as_ref()?)),
        }
    }

    /// The section of the last answer with this name, which says what is used.
    pub fn agreed(&self, mid: &str) -> Option<&Section> {
        let (local, remote) = self.pair()?;
        let answer = if local.kind == Kind::Offer { remote } else { local };
        section(&answer.description, mid).filter(|it| !it.is_rejected)
    }

    /// What goes through each transceiver for sound, with its key.
    pub fn flows(&self) -> Vec<(u32, Flow)> {
        let Some((_, remote)) = self.pair() else { return Vec::new() };
        let flow = |it: &super::Transceiver| {
            let (mid, current) = (it.mid.as_ref()?, it.current?);
            if it.media != Media::Audio || it.is_stopping || self.agreed(mid).is_none() {
                return None;
            }
            let theirs = section(&remote.description, mid)?;
            let opus = theirs.codecs.iter().find(|it| it.name.eq_ignore_ascii_case("opus"))?;
            let flow = Flow {
                mid: mid.clone(),
                source: it.source,
                sends: current.sends().then_some(opus.payload),
                receives: current.receives(),
                is_stereo: parameter(opus, "stereo") == Some("1"),
                sources: theirs.sources.iter().map(|it| it.0).collect(),
            };
            Some((it.key, flow))
        };
        self.transceivers.iter().filter_map(flow).collect()
    }

    /// What numbers in packets mean, in all sections.
    pub fn numbers(&self) -> (Vec<Codec>, Vec<Extension>) {
        let (mut codecs, mut extensions) = (Vec::<Codec>::new(), Vec::<Extension>::new());
        let Some((local, remote)) = self.pair() else { return (codecs, extensions) };
        for section in [local, remote].into_iter().flat_map(|it| &it.description.sections) {
            if section.is_rejected {
                continue;
            }
            for codec in &section.codecs {
                if codecs.iter().all(|it| it.payload != codec.payload) {
                    codecs.push(codec.clone());
                }
            }
            for extension in &section.extensions {
                if extensions.iter().all(|it| it.id != extension.id && it.uri != extension.uri) {
                    extensions.push(extension.clone());
                }
            }
        }
        (codecs, extensions)
    }

    /// The name that the other side gave the track of a section.
    pub fn track_of_other(&self, mid: &str) -> Option<String> {
        let section = section(&self.remote()?.description, mid)?;
        section.streams.iter().find_map(|it| it.1.clone()).filter(|it| !it.is_empty())
    }
}
