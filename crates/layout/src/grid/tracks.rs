//! Track sizes: <https://drafts.csswg.org/css-grid/#layout-algorithm>

use super::axis::Axis;
use crate::counts::{self, Work};
use spook_css::LengthPercentage;
use spook_css::grid::{Breadth, Track};
use std::ops::Range;

/// What the size of the grid depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Room {
    Exactly(f32),
    /// As narrow as the content allows.
    Min,
    /// As much as the content likes.
    Max,
    /// The same for rows, whose items may ask for less than their content.
    Open,
}

/// How much space an item asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Demand {
    /// The least it has to get, which may be less than its content.
    Least,
    Min,
    Max,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fixed,
    Auto,
    MinContent,
    MaxContent,
}

struct Sizing {
    min: Kind,
    max: Kind,
    /// Share of the space that is left, if the track is flexible.
    fraction: Option<f32>,
    /// What `fit-content()` allows.
    limit: f32,
    base: f32,
    growth: f32,
    /// Whether the last step gave `growth` its first value.
    fresh: bool,
    collapsed: bool,
    /// How many tracks this is the size of.
    times: f32,
}

impl Sizing {
    fn new(track: &Track<LengthPercentage>, room: Room, collapsed: bool, times: usize) -> Self {
        let length = |length: &LengthPercentage| match room {
            Room::Exactly(size) => Some(length.resolve(size).max(0.0)),
            _ if length.has_percentage() => None,
            _ => Some(length.resolve(0.0).max(0.0)),
        };
        let kind = |breadth: &Breadth<LengthPercentage>| match breadth {
            Breadth::Fixed(size) => length(size).map_or((Kind::Auto, 0.0), |size| (Kind::Fixed, size)),
            Breadth::Fraction(_) | Breadth::Auto => (Kind::Auto, 0.0),
            Breadth::MinContent => (Kind::MinContent, 0.0),
            Breadth::MaxContent => (Kind::MaxContent, 0.0),
        };
        let (min, base) = kind(&track.min);
        let (max, most) = kind(&track.max);
        let fraction = match track.max {
            Breadth::Fraction(n) => Some(n),
            _ => None,
        };
        let mut sizing = Self {
            min,
            max,
            fraction,
            limit: track.limit.as_ref().and_then(length).unwrap_or(f32::INFINITY),
            base,
            growth: if max == Kind::Fixed { most.max(base) } else { f32::INFINITY },
            fresh: false,
            collapsed,
            times: times as f32,
        };
        if collapsed {
            (sizing.min, sizing.max, sizing.fraction) = (Kind::Fixed, Kind::Fixed, None);
            (sizing.base, sizing.growth) = (0.0, 0.0);
        }
        sizing
    }
}

/// The space between the tracks in `range`.
fn gaps(tracks: &[Sizing], range: Range<usize>, gap: f32) -> f32 {
    let count: f32 = tracks[range].iter().filter(|t| !t.collapsed).map(|t| t.times).sum();
    gap * (count - 1.0).max(0.0)
}

/// Hands out `space` in equal shares, up to a limit for each track. Those with
/// a room have an index, how many tracks they are for, and that room for each.
fn share(mut space: f32, tracks: &[(usize, f32, f32)], given: &mut [f32]) -> f32 {
    let mut open: Vec<_> = tracks.iter().copied().filter(|(.., room)| *room > 0.0).collect();
    while space > 0.001 && !open.is_empty() {
        let part = space / open.iter().map(|(_, times, _)| times).sum::<f32>();
        // Those with the least room first; each round fills at least one.
        let full = open.iter().any(|(.., room)| *room <= part);
        for (index, times, room) in &mut open {
            let step = if full { part.min(*room) } else { part };
            given[*index] += step;
            space -= step * *times;
            *room -= step;
        }
        if !full {
            return 0.0;
        }
        open.retain(|(.., room)| *room > 0.001);
    }
    space.max(0.0)
}

pub struct Tracks<'a> {
    sizes: Vec<Sizing>,
    room: Room,
    gap: f32,
    items: &'a [Range<usize>],
    /// How many tracks each item spans.
    spans: Vec<usize>,
    demand: &'a dyn Fn(usize, Demand) -> f32,
}

/// The size of each entry. `items` has the entries each item spans, and
/// `demand` how much space it asks for.
pub fn size_tracks(
    axis: &Axis,
    room: Room,
    gap: f32,
    stretch: bool,
    items: &[Range<usize>],
    demand: &dyn Fn(usize, Demand) -> f32,
) -> Vec<f32> {
    counts::count(Work::Tracks);
    let entries = axis.tracks.iter().zip(&axis.hidden).zip(&axis.times);
    let sizes = entries.map(|((track, hidden), times)| Sizing::new(track, room, *hidden, *times)).collect();
    let spans = items.iter().map(|item| axis.count(item)).collect();
    let mut tracks = Tracks { sizes, room, gap, items, spans, demand };
    tracks.fit_content();
    tracks.maximize();
    tracks.flex();
    if stretch {
        tracks.stretch();
    }
    tracks.sizes.into_iter().map(|track| track.base).collect()
}

impl Tracks<'_> {
    fn is_flexible(&self, item: usize) -> bool {
        self.sizes[self.items[item].clone()].iter().any(|track| track.fraction.is_some())
    }

    /// What an item needs in tracks whose least size is `auto`.
    fn least(&self, item: usize) -> f32 {
        let least = (self.demand)(item, Demand::Least);
        if matches!(self.room, Room::Exactly(_) | Room::Open) {
            return least;
        }
        // The whole grid should have room for the content, if tracks allow it.
        let spanned = &self.sizes[self.items[item].clone()];
        let limit = spanned.iter().map(|t| {
            let most = if t.max == Kind::Fixed { t.growth } else { t.limit };
            most * t.times
        });
        (self.demand)(item, Demand::Min).min(limit.sum()).max(least)
    }

    /// Sizes tracks by what is in them:
    /// <https://drafts.csswg.org/css-grid/#algo-content>
    fn fit_content(&mut self) {
        for item in 0..self.items.len() {
            let span = self.items[item].clone();
            if self.spans[item] != 1 {
                continue;
            }
            let track = &self.sizes[span.start];
            if track.min == Kind::Fixed && track.max == Kind::Fixed {
                continue;
            }
            let base = match track.min {
                Kind::Fixed => 0.0,
                Kind::Auto => self.least(item),
                Kind::MinContent => (self.demand)(item, Demand::Min),
                Kind::MaxContent => (self.demand)(item, Demand::Max),
            };
            let growth = match track.max {
                _ if track.fraction.is_some() => None,
                Kind::Fixed => None,
                Kind::MinContent => Some((self.demand)(item, Demand::Min)),
                Kind::Auto | Kind::MaxContent => Some((self.demand)(item, Demand::Max).min(track.limit)),
            };
            let track = &mut self.sizes[span.start];
            track.base = track.base.max(base);
            if let Some(growth) = growth {
                track.growth = if track.growth.is_finite() { track.growth.max(growth) } else { growth };
            }
        }
        for track in &mut self.sizes {
            track.growth = track.growth.max(track.base);
        }
        let mut wide: Vec<usize> = (0..self.items.len()).filter(|item| self.spans[*item] > 1).collect();
        wide.sort_by_key(|item| (self.is_flexible(*item), self.spans[*item]));
        let same = |a: &usize, b: &usize| {
            let flexible = self.is_flexible(*a);
            flexible == self.is_flexible(*b) && (flexible || self.spans[*a] == self.spans[*b])
        };
        let groups: Vec<Vec<usize>> = wide.chunk_by(same).map(<[usize]>::to_vec).collect();
        for group in groups {
            let flexible = self.is_flexible(group[0]);
            let demand = |item, demand| (self.demand)(item, demand);
            let least: Vec<f32> = group.iter().map(|item| self.least(*item)).collect();
            let min: Vec<f32> = group.iter().map(|item| demand(*item, Demand::Min)).collect();
            let max: Vec<f32> = group.iter().map(|item| demand(*item, Demand::Max)).collect();
            let allowed = move |track: &Sizing| track.fraction.is_some() == flexible;
            self.raise_bases(&group, &least, |t| allowed(t) && t.min != Kind::Fixed);
            self.raise_bases(&group, &min, |t| {
                allowed(t) && matches!(t.min, Kind::MinContent | Kind::MaxContent)
            });
            self.raise_bases(&group, &max, |t| allowed(t) && t.min == Kind::MaxContent);
            for track in &mut self.sizes {
                track.growth = track.growth.max(track.base);
            }
            if !flexible {
                self.raise_growth(&group, &min, |t| t.max != Kind::Fixed);
                self.raise_growth(&group, &max, |t| matches!(t.max, Kind::Auto | Kind::MaxContent));
                self.sizes.iter_mut().for_each(|track| track.fresh = false);
            }
        }
        for track in &mut self.sizes {
            if track.growth.is_infinite() {
                track.growth = track.base;
            }
        }
    }

    /// Gives the tracks that `affected` picks what the items of `group` are
    /// missing: <https://drafts.csswg.org/css-grid/#extra-space>
    fn raise_bases(&mut self, group: &[usize], wanted: &[f32], affected: impl Fn(&Sizing) -> bool) {
        let mut planned = vec![0.0f32; self.sizes.len()];
        for (item, wanted) in group.iter().zip(wanted) {
            let span = self.items[*item].clone();
            let taken: f32 = self.sizes[span.clone()].iter().map(|t| t.base * t.times).sum();
            let extra = wanted - taken - gaps(&self.sizes, span.clone(), self.gap);
            let chosen: Vec<usize> = span.filter(|index| affected(&self.sizes[*index])).collect();
            if extra <= 0.0 || chosen.is_empty() {
                continue;
            }
            let mut given = vec![0.0; self.sizes.len()];
            let shares = chosen.iter().map(|i| &self.sizes[*i]);
            let fractions: f32 = shares.filter_map(|t| Some(t.fraction? * t.times)).sum();
            if fractions > 0.0 {
                for index in &chosen {
                    given[*index] = extra * self.sizes[*index].fraction.unwrap_or(0.0) / fractions;
                }
            } else {
                let room = |index: &usize| {
                    let track = &self.sizes[*index];
                    (*index, track.times, track.growth.min(track.limit.max(track.base)) - track.base)
                };
                let rest = share(extra, &chosen.iter().map(room).collect::<Vec<_>>(), &mut given);
                // Beyond the limits, tracks that follow their content go first.
                let mut open: Vec<_> = chosen.iter().filter(|i| self.sizes[**i].max != Kind::Fixed).collect();
                if open.is_empty() {
                    open = chosen.iter().collect();
                }
                let open: Vec<_> = open.iter().map(|i| (**i, self.sizes[**i].times, f32::INFINITY)).collect();
                share(rest, &open, &mut given);
            }
            for index in chosen {
                planned[index] = planned[index].max(given[index]);
            }
        }
        for (track, planned) in self.sizes.iter_mut().zip(planned) {
            track.base += planned;
        }
    }

    fn raise_growth(&mut self, group: &[usize], wanted: &[f32], affected: impl Fn(&Sizing) -> bool) {
        let mut planned: Vec<Option<f32>> = vec![None; self.sizes.len()];
        let size = |track: &Sizing| if track.growth.is_finite() { track.growth } else { track.base };
        for (item, wanted) in group.iter().zip(wanted) {
            let span = self.items[*item].clone();
            let taken: f32 = self.sizes[span.clone()].iter().map(|t| size(t) * t.times).sum();
            let extra = wanted - taken - gaps(&self.sizes, span.clone(), self.gap);
            let chosen: Vec<usize> = span.filter(|index| affected(&self.sizes[*index])).collect();
            for index in &chosen {
                planned[*index].get_or_insert(0.0);
            }
            if extra <= 0.0 {
                continue;
            }
            let mut given = vec![0.0; self.sizes.len()];
            let room = |index: &usize| {
                let track = &self.sizes[*index];
                let open = track.fresh || track.growth.is_infinite();
                (*index, track.times, if open { (track.limit - size(track)).max(0.0) } else { 0.0 })
            };
            let rest = share(extra, &chosen.iter().map(room).collect::<Vec<_>>(), &mut given);
            let beyond = |index: &usize| {
                let track = &self.sizes[*index];
                (*index, track.times, (track.limit - size(track) - given[*index]).max(0.0))
            };
            let beyond: Vec<_> = chosen.iter().map(beyond).collect();
            share(rest, &beyond, &mut given);
            for index in chosen {
                planned[index] = planned[index].map(|p| p.max(given[index]));
            }
        }
        for (track, planned) in self.sizes.iter_mut().zip(planned) {
            let Some(planned) = planned else { continue };
            track.fresh |= track.growth.is_infinite();
            track.growth = size(track) + planned;
        }
    }

    fn free(&self) -> Option<f32> {
        let Room::Exactly(size) = self.room else { return None };
        let taken: f32 = self.sizes.iter().map(|track| track.base * track.times).sum();
        Some(size - taken - gaps(&self.sizes, 0..self.sizes.len(), self.gap))
    }

    /// Grows tracks to their limits as far as there is space.
    fn maximize(&mut self) {
        match self.room {
            Room::Min => {}
            Room::Max | Room::Open => self.sizes.iter_mut().for_each(|track| track.base = track.growth),
            Room::Exactly(_) => {
                let free = self.free().unwrap_or(0.0);
                let mut given = vec![0.0; self.sizes.len()];
                let room = self.sizes.iter().enumerate().map(|(i, t)| (i, t.times, t.growth - t.base));
                let room: Vec<_> = room.collect();
                share(free, &room, &mut given);
                self.sizes.iter_mut().zip(given).for_each(|(track, given)| track.base += given);
            }
        }
    }

    /// Shares the rest between flexible tracks:
    /// <https://drafts.csswg.org/css-grid/#algo-flex-tracks>
    fn flex(&mut self) {
        let all = 0..self.sizes.len();
        if self.sizes.iter().all(|track| track.fraction.is_none()) {
            return;
        }
        let fraction = match self.room {
            Room::Min => 0.0,
            Room::Exactly(_) if self.free().is_none_or(|free| free <= 0.0) => 0.0,
            Room::Exactly(size) => self.fraction(all, size),
            Room::Max | Room::Open => {
                let tracks = self.sizes.iter().filter_map(|t| Some(t.base / t.fraction?.max(1.0)));
                let items = (0..self.items.len())
                    .filter(|item| self.is_flexible(*item))
                    .map(|item| self.fraction(self.items[item].clone(), (self.demand)(item, Demand::Max)));
                tracks.chain(items).fold(0.0, f32::max)
            }
        };
        for track in &mut self.sizes {
            if let Some(share) = track.fraction {
                track.base = track.base.max(share * fraction);
            }
        }
    }

    /// The size of `1fr` if these tracks fill `space`.
    fn fraction(&self, range: Range<usize>, space: f32) -> f32 {
        let space = space - gaps(&self.sizes, range.clone(), self.gap);
        let tracks = &self.sizes[range];
        // Tracks whose content is larger than their share count as fixed.
        let mut fixed: Vec<bool> = tracks.iter().map(|track| track.fraction.is_none()).collect();
        loop {
            let taken: f32 =
                tracks.iter().zip(&fixed).filter(|(_, f)| **f).map(|(t, _)| t.base * t.times).sum();
            let open = tracks.iter().zip(&fixed).filter(|(_, f)| !**f);
            let shares: f32 = open.filter_map(|(track, _)| Some(track.fraction? * track.times)).sum();
            let fraction = ((space - taken) / shares.max(1.0)).max(0.0);
            let mut changed = false;
            for (track, fixed) in tracks.iter().zip(&mut fixed) {
                if !*fixed && track.fraction.unwrap_or(0.0) * fraction < track.base {
                    (*fixed, changed) = (true, true);
                }
            }
            if !changed {
                return fraction;
            }
        }
    }

    /// Spreads what is still left over the `auto` tracks.
    fn stretch(&mut self) {
        let Some(free) = self.free().filter(|free| *free > 0.0) else { return };
        let is_open =
            |t: &Sizing| t.max == Kind::Auto && t.fraction.is_none() && t.limit.is_infinite() && !t.collapsed;
        let count: f32 = self.sizes.iter().filter(|t| is_open(t)).map(|t| t.times).sum();
        for track in self.sizes.iter_mut().filter(|t| is_open(t)) {
            track.base += free / count;
        }
    }
}
