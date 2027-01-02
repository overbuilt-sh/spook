//! What both sides agreed on, for whoever sends and receives.

use super::{Agreed, Kind, Session, section};
use crate::codecs::{meanings, parameter};
use crate::link::{Flow, Repeats};
use crate::picture;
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

    /// What goes through each transceiver, with its key. `writes` says which pictures
    /// this side can write.
    pub fn flows(&self, writes: &[picture::Kind]) -> Vec<(u32, Flow)> {
        let Some((_, remote)) = self.pair() else { return Vec::new() };
        let flow = |it: &super::Transceiver| {
            let (mid, current) = (it.mid.as_ref()?, it.current?);
            if it.is_stopping || self.agreed(mid).is_none() {
                return None;
            }
            let theirs = section(&remote.description, mid)?;
            let groups = theirs.source_groups.iter().filter(|it| it.0 == "FID");
            let others: Vec<_> = groups.filter_map(|it| Some((*it.1.first()?, *it.1.get(1)?))).collect();
            // Those that repeat are no sources of their own.
            let is_first = |it: &u32| others.iter().all(|pair| pair.1 != *it);
            let sources = theirs.sources.iter().map(|it| it.0).filter(is_first).collect();
            let codec = theirs.codecs.iter().find(|codec| match it.media {
                Media::Video => picture::Kind::of(&codec.name).is_some_and(|it| writes.contains(&it)),
                _ => codec.name.eq_ignore_ascii_case("opus"),
            });
            // Without a codec for it, pictures can still come.
            if codec.is_none() && it.media != Media::Video {
                return None;
            }
            let flow = Flow {
                mid: mid.clone(),
                source: it.source,
                sends: codec.map(|it| it.payload).filter(|_| current.sends()),
                receives: current.receives(),
                is_stereo: codec.is_some_and(|it| parameter(it, "stereo") == Some("1")),
                sources,
                repeats: (it.media == Media::Video).then(|| Repeats {
                    own: it.repeats,
                    others,
                    kind: codec.and_then(|it| picture::Kind::of(&it.name)),
                }),
            };
            Some((it.key, flow))
        };
        self.transceivers.iter().filter_map(flow).collect()
    }

    /// What numbers in packets mean, in all sections. Those of extensions keep what they
    /// mean from now on.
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
        self.meanings.get_or_init(|| meanings(&extensions));
        (codecs, extensions)
    }

    /// Whether the number of an extension means the same as in the connection that there is.
    pub(super) fn is_usable(&self, extension: &Extension) -> bool {
        let Some(known) = self.meanings.get() else { return true };
        known.iter().any(|it| (it.id, &it.uri) == (extension.id, &extension.uri))
    }

    /// Gives extensions the numbers that they have there.
    pub(super) fn renumber(&self, extensions: &mut Vec<Extension>) {
        let Some(known) = self.meanings.get() else { return };
        for extension in extensions.iter_mut() {
            if let Some(known) = known.iter().find(|it| it.uri == extension.uri) {
                extension.id = known.id;
            }
        }
        extensions.retain(|it| self.is_usable(it));
    }

    /// The name that the other side gave the track of a section.
    pub fn track_of_other(&self, mid: &str) -> Option<String> {
        let section = section(&self.remote()?.description, mid)?;
        section.streams.iter().find_map(|it| it.1.clone()).filter(|it| !it.is_empty())
    }
}
