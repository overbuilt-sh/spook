//! Which of the tabs the media keys are for.

use crate::pages::TabId;
use spook_engine::NowPlaying;

/// What tabs play or have paused, those that were started last at the end.
#[derive(Default)]
pub struct Playing(Vec<(TabId, NowPlaying)>);

impl Playing {
    /// Takes in what a tab plays now, if anything.
    pub fn set(&mut self, tab: TabId, now: Option<NowPlaying>) {
        let place = self.0.iter().position(|(known, _)| *known == tab);
        match (place, now) {
            (Some(place), Some(now)) if self.0[place].1.is_playing || !now.is_playing => {
                self.0[place].1 = now;
            }
            (place, now) => {
                place.map(|place| self.0.remove(place));
                self.0.extend(now.map(|now| (tab, now)));
            }
        }
    }

    /// Whatever plays goes before what is paused.
    pub fn now(&self) -> Option<&(TabId, NowPlaying)> {
        self.0.iter().rev().find(|(_, now)| now.is_playing).or(self.0.last())
    }
}

#[cfg(test)]
mod tests {
    use super::Playing;
    use spook_engine::{Can, NowPlaying};
    use std::time::Instant;

    fn song(is_playing: bool) -> Option<NowPlaying> {
        Some(NowPlaying {
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            artwork: Vec::new(),
            is_playing,
            duration: None,
            position: 0.0,
            since: Instant::now(),
            rate: 1.0,
            can: Can::default(),
        })
    }

    #[test]
    fn the_keys_are_for_what_was_started_last() {
        let mut playing = Playing::default();
        let mut set = |tab, now| {
            playing.set(tab, now);
            playing.now().map(|(tab, _)| *tab)
        };
        assert_eq!(set(1, song(true)), Some(1));
        assert_eq!(set(2, song(true)), Some(2));
        // Going on is not starting.
        assert_eq!(set(1, song(true)), Some(2));
        assert_eq!(set(2, song(false)), Some(1));
        assert_eq!(set(1, song(false)), Some(2));
        assert_eq!(set(1, song(true)), Some(1));
        assert_eq!(set(1, None), Some(2));
        assert_eq!(set(2, None), None);
        assert_eq!(set(2, None), None);
    }
}
