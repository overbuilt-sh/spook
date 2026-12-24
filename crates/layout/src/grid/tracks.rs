//! Track sizes: <https://drafts.csswg.org/css-grid/#layout-algorithm>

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
}

impl Sizing {
    fn new(track: &Track<LengthPercentage>, room: Room, collapsed: bool) -> Self {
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
    gap * tracks[range].iter().filter(|t| !t.collapsed).count().saturating_sub(1) as f32
}

/// Hands out `space` in equal shares, up to a limit for each track.
fn share(mut space: f32, tracks: &[(usize, f32)], given: &mut [f32]) -> f32 {
    let mut open: Vec<(usize, f32)> = tracks.iter().copied().filter(|(_, room)| *room > 0.0).collect();
    while space > 0.001 && !open.is_empty() {
        let part = space / open.len() as f32;
        // Those with the least room first; each round fills at least one.
        let full = open.iter().any(|(_, room)| *room <= part);
        for (index, room) in &mut open {
            let step = if full { part.min(*room) } else { part };
            given[*index] += step;
            space -= step;
            *room -= step;
        }
        if !full {
            return 0.0;
        }
        open.retain(|(_, room)| *room > 0.001);
    }
    space.max(0.0)
}

pub struct Tracks<'a> {
    sizes: Vec<Sizing>,
    room: Room,
    gap: f32,
    items: &'a [Range<usize>],
    demand: &'a dyn Fn(usize, Demand) -> f32,
}

/// The size of each track. `items` has the tracks each item spans, and
/// `demand` how much space it asks for.
pub fn size_tracks(
    tracks: &[Track<LengthPercentage>],
    collapsed: &[bool],
    room: Room,
    gap: f32,
    stretch: bool,
    items: &[Range<usize>],
    demand: &dyn Fn(usize, Demand) -> f32,
) -> Vec<f32> {
    let sizes = tracks.iter().zip(collapsed).map(|(track, c)| Sizing::new(track, room, *c)).collect();
    let mut tracks = Tracks { sizes, room, gap, items, demand };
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
        let limit = spanned.iter().map(|t| if t.max == Kind::Fixed { t.growth } else { t.limit });
        (self.demand)(item, Demand::Min).min(limit.sum()).max(least)
    }

    /// Sizes tracks by what is in them:
    /// <https://drafts.csswg.org/css-grid/#algo-content>
    fn fit_content(&mut self) {
        for item in 0..self.items.len() {
            let span = self.items[item].clone();
            if span.len() != 1 {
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
        let mut wide: Vec<usize> = (0..self.items.len()).filter(|item| self.items[*item].len() > 1).collect();
        wide.sort_by_key(|item| (self.is_flexible(*item), self.items[*item].len()));
        let same = |a: &usize, b: &usize| {
            let flexible = self.is_flexible(*a);
            flexible == self.is_flexible(*b) && (flexible || self.items[*a].len() == self.items[*b].len())
        };
        let groups: Vec<Vec<usize>> = wide.chunk_by(same).map(<[usize]>::to_vec).collect();
        for group in groups {
            let flexible = self.is_flexible(group[0]);
            let demand = |item, demand| (self.demand)(item, demand);
            let least: Vec<f32> = group.iter().map(|item| self.least(*item)).collect();
            let min: Vec<f32> = group.iter().map(|item| demand(*item, Demand::Min)).collect();
            let max: Vec<f32> = group.iter().map(|item| demand(*item, Demand::Max)).collect();
            let allowed = move |track: &Sizing| track.fraction.is_some() == flexible;
            // Others only take what is too much for them, and flexible ones nothing.
            let others = !flexible;
            self.raise_bases(&group, &least, others, |t| allowed(t) && t.min != Kind::Fixed);
            self.raise_bases(&group, &min, others, |t| {
                allowed(t) && matches!(t.min, Kind::MinContent | Kind::MaxContent)
            });
            self.raise_bases(&group, &max, others, |t| allowed(t) && t.min == Kind::MaxContent);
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
    fn raise_bases(
        &mut self,
        group: &[usize],
        wanted: &[f32],
        others: bool,
        affected: impl Fn(&Sizing) -> bool,
    ) {
        let mut planned = vec![0.0f32; self.sizes.len()];
        for (item, wanted) in group.iter().zip(wanted) {
            let span = self.items[*item].clone();
            let taken: f32 = self.sizes[span.clone()].iter().map(|t| t.base).sum();
            let extra = wanted - taken - gaps(&self.sizes, span.clone(), self.gap);
            let (chosen, rest): (Vec<usize>, Vec<usize>) =
                span.partition(|index| affected(&self.sizes[*index]));
            if extra <= 0.0 || chosen.is_empty() {
                continue;
            }
            let mut given = vec![0.0; self.sizes.len()];
            let fractions: f32 = chosen.iter().filter_map(|i| self.sizes[*i].fraction).sum();
            if fractions > 0.0 {
                for index in &chosen {
                    given[*index] = extra * self.sizes[*index].fraction.unwrap_or(0.0) / fractions;
                }
            } else {
                let room = |index: &usize| {
                    let track = &self.sizes[*index];
                    (*index, track.growth.min(track.limit.max(track.base)) - track.base)
                };
                let mut extra = share(extra, &chosen.iter().map(room).collect::<Vec<_>>(), &mut given);
                if others {
                    extra = share(extra, &rest.iter().map(room).collect::<Vec<_>>(), &mut given);
                }
                // Beyond the limits, tracks that follow their content go first.
                let mut open: Vec<_> = chosen.iter().filter(|i| self.sizes[**i].max != Kind::Fixed).collect();
                if open.is_empty() {
                    open = chosen.iter().collect();
                }
                share(extra, &open.iter().map(|i| (**i, f32::INFINITY)).collect::<Vec<_>>(), &mut given);
            }
            for (planned, given) in planned.iter_mut().zip(given) {
                *planned = planned.max(given);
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
            let taken: f32 = self.sizes[span.clone()].iter().map(size).sum();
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
                (*index, if open { (track.limit - size(track)).max(0.0) } else { 0.0 })
            };
            let rest = share(extra, &chosen.iter().map(room).collect::<Vec<_>>(), &mut given);
            let beyond = |index: &usize| {
                let track = &self.sizes[*index];
                (*index, (track.limit - size(track) - given[*index]).max(0.0))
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
        let taken: f32 = self.sizes.iter().map(|track| track.base).sum();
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
                let room: Vec<_> = self.sizes.iter().map(|t| t.growth - t.base).enumerate().collect();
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
            let taken: f32 = tracks.iter().zip(&fixed).filter(|(_, f)| **f).map(|(t, _)| t.base).sum();
            let open = tracks.iter().zip(&fixed).filter(|(_, f)| !**f);
            let shares: f32 = open.filter_map(|(track, _)| track.fraction).sum();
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
        let count = self.sizes.iter().filter(|t| is_open(t)).count();
        for track in self.sizes.iter_mut().filter(|t| is_open(t)) {
            track.base += free / count as f32;
        }
    }
}
