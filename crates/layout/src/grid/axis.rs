//! The tracks of a grid in one direction, as they are sized. Few of the tracks
//! of a large grid have items. Those next to each other that have the same
//! definition and the same items get the same size, so they are one entry.

use super::place::Explicit;
use spook_css::LengthPercentage;
use spook_css::grid::{Breadth, Track};
use std::ops::Range;
use std::rc::Rc;

/// Up to this many tracks, each has its own entry.
const FEW: usize = 256;

/// Tracks between two lines where nothing starts or ends. `len` entries, from
/// `first`, take turns until all are there.
#[derive(Clone, Debug)]
pub struct Stretch {
    pub line: usize,
    pub count: usize,
    pub first: usize,
    pub len: usize,
}

/// The stretch that a track is in.
pub fn stretch_at(stretches: &[Stretch], track: usize) -> usize {
    stretches.partition_point(|stretch| stretch.line <= track).saturating_sub(1)
}

pub struct Axis {
    pub tracks: Vec<Track<LengthPercentage>>,
    /// How many tracks each entry is for.
    pub times: Vec<usize>,
    /// Which vanish because `auto-fit` made them and nothing uses them.
    pub hidden: Vec<bool>,
    /// Empty if there is an entry for each track.
    pub stretches: Rc<[Stretch]>,
}

impl Axis {
    /// `before` tracks are outside of the template. `places` are the tracks of
    /// each item, and `inside` those of what else takes part. `is_open` is
    /// whether each track needs an entry.
    pub fn new(
        explicit: &Explicit,
        auto: &[Track<LengthPercentage>],
        (before, count): (usize, usize),
        places: &[Range<usize>],
        inside: &[Range<usize>],
        is_open: bool,
    ) -> Self {
        let known = explicit.tracks.len();
        let collapsing = explicit.collapsing.start + before..explicit.collapsing.end + before;
        let usual = [Track::AUTO];
        let auto = if auto.is_empty() { &usual[..] } else { auto };
        // The track of `auto` that many tracks from the start of the template,
        // or from its end.
        let turn = |from: i32| from.rem_euclid(auto.len() as i32) as usize;
        if is_open || count <= FEW {
            let mut tracks: Vec<_> =
                (0..before).map(|index| auto[turn(index as i32 - before as i32)].clone()).collect();
            tracks.extend(explicit.tracks.iter().cloned());
            tracks.truncate(count);
            let left = count - tracks.len();
            tracks.extend((0..left).map(|index| auto[turn(index as i32)].clone()));
            let mut hidden: Vec<bool> = (0..count).map(|index| collapsing.contains(&index)).collect();
            if !collapsing.is_empty() {
                places.iter().for_each(|place| hidden[place.clone()].fill(false));
            }
            return Self { times: vec![1; tracks.len()], tracks, hidden, stretches: Rc::new([]) };
        }
        let mut lines =
            vec![0, 1, count - 1, count, before, before + known, collapsing.start, collapsing.end];
        lines.extend(places.iter().chain(inside).flat_map(|place| [place.start, place.end]));
        let mut runs = Vec::new();
        let mut line = before;
        for run in explicit.tracks.runs().iter().filter(|run| !run.is_empty()) {
            runs.push((line, &run.section.tracks));
            line += run.len();
            lines.push(line);
        }
        lines.retain(|line| *line <= count);
        lines.sort_unstable();
        lines.dedup();
        // How many more items there are after each line than before it.
        let mut change = vec![0i32; lines.len()];
        for place in places {
            for (line, by) in [(place.start, 1), (place.end, -1)] {
                if let Ok(index) = lines.binary_search(&line) {
                    change[index] += by;
                }
            }
        }
        let mut all =
            Self { tracks: Vec::new(), times: Vec::new(), hidden: Vec::new(), stretches: Rc::new([]) };
        let mut stretches = Vec::with_capacity(lines.len());
        let mut items = 0;
        for (pair, change) in lines.windows(2).zip(change) {
            let (line, count) = (pair[0], pair[1] - pair[0]);
            items += change;
            let (own, from) = if line < before {
                (auto, turn(line as i32 - before as i32))
            } else if line < before + known {
                let (start, own) = runs[runs.partition_point(|(start, _)| *start <= line) - 1];
                (&own[..], (line - start) % own.len())
            } else {
                (auto, turn((line - before - known) as i32))
            };
            let len = own.len().min(count);
            stretches.push(Stretch { line, count, first: all.tracks.len(), len });
            for index in 0..len {
                all.tracks.push(own[(from + index) % own.len()].clone());
                all.times.push((count - index).div_ceil(len));
                all.hidden.push(items == 0 && collapsing.contains(&line));
            }
        }
        all.stretches = stretches.into();
        all
    }

    /// The entries for the tracks between two lines, where something starts
    /// and ends.
    pub fn entries(&self, place: &Range<usize>) -> Range<usize> {
        if self.stretches.is_empty() {
            return place.clone();
        }
        let first = |line: usize| {
            let at = self.stretches.partition_point(|stretch| stretch.line < line);
            self.stretches.get(at).map_or(self.tracks.len(), |stretch| stretch.first)
        };
        first(place.start)..first(place.end)
    }

    /// How many tracks some entries are for.
    pub fn count(&self, entries: &Range<usize>) -> usize {
        self.times[entries.clone()].iter().sum()
    }

    /// The size of all tracks and the space between them.
    pub fn total(&self, sizes: &[f32], gap: f32) -> f32 {
        let seen = self.times.iter().zip(&self.hidden).filter(|(_, hidden)| !**hidden);
        let count: usize = seen.map(|(times, _)| times).sum();
        let sizes = sizes.iter().zip(&self.times).map(|(size, times)| size * *times as f32);
        sizes.sum::<f32>() + gap * count.saturating_sub(1) as f32
    }

    /// Whether an item's automatic least size is that of its content:
    /// <https://drafts.csswg.org/css-grid/#min-size-auto>
    pub fn needs_content(&self, entries: &Range<usize>) -> bool {
        let spanned = &self.tracks[entries.clone()];
        let flexible = |track: &Track<_>| matches!(track.max, Breadth::Fraction(_));
        spanned.iter().any(|track| track.min == Breadth::Auto)
            && (self.count(entries) == 1 || !spanned.iter().any(flexible))
    }

    /// Whether these have the same size whatever is in them, once the room for all
    /// is known.
    pub fn is_fixed(&self, entries: &Range<usize>) -> bool {
        let spanned = &self.tracks[entries.clone()];
        spanned.iter().all(|track| {
            matches!(track.min, Breadth::Fixed(_))
                && matches!(track.max, Breadth::Fixed(_) | Breadth::Fraction(_))
        })
    }

    /// The most that tracks of a fixed size have to offer.
    pub fn fixed_limit(&self, entries: &Range<usize>, room: Option<f32>) -> f32 {
        let size = |(track, times): (&Track<LengthPercentage>, &usize)| match &track.max {
            Breadth::Fixed(length) if room.is_some() || !length.has_percentage() => {
                length.resolve(room.unwrap_or(0.0)) * *times as f32
            }
            _ => f32::INFINITY,
        };
        self.tracks[entries.clone()].iter().zip(&self.times[entries.clone()]).map(size).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_css::grid::{Areas, Sections, Template};

    #[test]
    fn large_grids_only_have_entries_for_what_differs() {
        let before = Sections::named(vec![(vec![Track::AUTO], 10_000)], &Default::default());
        let template = Template { before, ..Template::default() };
        assert_eq!(template.before.runs().len(), 1);
        let explicit = Explicit::new(&template, 1, &Areas::default(), true, 10_000);
        let item = 5000..5010;
        let axis = Axis::new(&explicit, &[], (0, 10_000), std::slice::from_ref(&item), &[], false);
        assert_eq!(axis.times, [1, 4999, 10, 4989, 1]);
        assert_eq!(axis.entries(&item), 2..3);
        assert_eq!(axis.total(&[1.0; 5], 2.0), 29_998.0);
        // The same with one track before the template, up to a far line.
        let none = Explicit::new(&Template::default(), 1, &Areas::default(), true, 10_000);
        let far = Axis::new(&none, &[], (1, 9000), &[0..1, 8999..9000], &[], false);
        assert_eq!(far.times, [1, 8998, 1]);
    }
}
