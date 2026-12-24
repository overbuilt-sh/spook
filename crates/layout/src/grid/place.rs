//! Lines and the items between them:
//! <https://drafts.csswg.org/css-grid/#placement>

use super::subgrid::Given;
use spook_css::LengthPercentage;
use spook_css::grid::{Areas, GridLine, LineNames, MAX_TRACKS, Names, Section, Template, Track};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// Lines around a named area, in one direction.
pub type Edges = (Rc<str>, [i32; 2]);

/// The explicit part of a grid in one direction. Lines count from zero.
pub struct Explicit {
    pub tracks: Vec<Track<LengthPercentage>>,
    /// Tracks from `auto-fit`, which vanish when empty.
    pub collapsing: Range<usize>,
    /// How many tracks there are, some of them only from named areas.
    pub count: i32,
    /// The names that templates give to the lines, and to areas.
    pub lines: Vec<Names>,
    pub areas: Vec<Edges>,
    names: HashMap<String, Vec<i32>>,
}

fn edges(areas: &Areas, by_row: bool) -> impl Iterator<Item = Edges> + '_ {
    areas.named.iter().map(move |area| {
        let lines = if by_row { area.rows } else { area.columns };
        (area.name.clone(), lines.map(|line| line as i32))
    })
}

impl Explicit {
    /// `repetitions` is how often the repeated part of the template fits.
    pub fn new(
        template: &Template<LengthPercentage>,
        repetitions: usize,
        areas: &Areas,
        by_row: bool,
    ) -> Self {
        let mut all = Section::default();
        all.append(&template.before);
        let start = all.tracks.len();
        let mut collapses = false;
        if let Some(repeated) = &template.repeated {
            (0..repetitions).for_each(|_| all.append(&repeated.section));
            collapses = repeated.collapses;
        }
        let collapsing = if collapses { start..all.tracks.len() } else { 0..0 };
        all.append(&template.after);
        let from_areas = if by_row { areas.rows } else { areas.columns };
        let count = all.tracks.len().max(from_areas) as i32;
        Self {
            tracks: all.tracks,
            collapsing,
            count,
            ..Self::named_by(all.names, edges(areas, by_row).collect())
        }
    }

    /// The tracks that a subgrid gets, with its own names added to those that
    /// the lines have in the grid around it.
    pub fn given(given: &Given, own: &LineNames, areas: &Areas, by_row: bool) -> Self {
        let count = given.tracks.len();
        let own = own.expand(count + 1);
        let lines = given.names.iter().zip(own).map(|(names, own)| [names.as_slice(), &own].concat());
        // Nothing is outside of the tracks that are given.
        let inside = |(name, lines): Edges| (name, lines.map(|line| line.min(count as i32)));
        let areas = given.areas.iter().cloned().chain(edges(areas, by_row).map(inside));
        Self { count: count as i32, ..Self::named_by(lines.collect(), areas.collect()) }
    }

    fn named_by(lines: Vec<Names>, areas: Vec<Edges>) -> Self {
        let mut names: HashMap<String, Vec<i32>> = HashMap::new();
        for (line, own) in lines.iter().enumerate() {
            for name in own {
                let lines = names.entry(name.to_string()).or_default();
                if lines.last() != Some(&(line as i32)) {
                    lines.push(line as i32);
                }
            }
        }
        for (name, [start, end]) in &areas {
            for (edge, line) in [("start", start), ("end", end)] {
                let lines = names.entry(format!("{name}-{edge}")).or_default();
                lines.push(*line);
                lines.sort_unstable();
                lines.dedup();
            }
        }
        Self { tracks: Vec::new(), collapsing: 0..0, count: 0, lines, areas, names }
    }

    fn named(&self, name: &str) -> &[i32] {
        self.names.get(name).map_or(&[], Vec::as_slice)
    }

    /// The `n`th line, or the `n`th with a name. Beyond the explicit grid all
    /// lines count as having it.
    fn line(&self, n: i32, name: Option<&str>) -> i32 {
        let Some(name) = name else { return if n > 0 { n - 1 } else { self.count + 1 + n } };
        let lines = self.named(name);
        let (known, n) = (lines.len() as i32, if n > 0 { n } else { known_from_end(lines.len(), n) });
        match n {
            1.. if n <= known => lines[n as usize - 1],
            1.. => self.count + n - known,
            _ => n - 1,
        }
    }

    fn position(&self, line: &GridLine, edge: &str) -> Option<i32> {
        match line {
            GridLine::Line(n, name) => Some(self.line(*n, name.as_deref())),
            GridLine::Name(name) => {
                let of_area = self.named(&format!("{name}-{edge}")).first().copied();
                Some(of_area.unwrap_or_else(|| self.line(1, Some(name))))
            }
            GridLine::Auto | GridLine::Span(..) => None,
        }
    }

    /// The line `n` tracks away, or as many lines of that name away.
    fn away(&self, from: i32, n: i32, name: Option<&str>, forward: bool) -> i32 {
        let Some(name) = name else { return if forward { from + n } else { from - n } };
        let lines = self.named(name);
        if forward {
            let mut beyond = lines.iter().filter(|line| **line > from);
            let known = beyond.clone().count() as i32;
            beyond.nth(n as usize - 1).copied().unwrap_or_else(|| self.count.max(from) + n - known)
        } else {
            let mut beyond = lines.iter().rev().filter(|line| **line < from);
            let known = beyond.clone().count() as i32;
            beyond.nth(n as usize - 1).copied().unwrap_or_else(|| 0.min(from) - n + known)
        }
    }

    /// Where an item starts, unless that is automatic, and how far it spans,
    /// which is `usual` if it does not say so.
    fn resolve(&self, [start, end]: &[GridLine; 2], usual: i32) -> (Option<i32>, i32) {
        let (first, last) = match (self.position(start, "start"), self.position(end, "end")) {
            (Some(a), Some(b)) if a == b => (a, a + 1),
            (Some(a), Some(b)) => (a.min(b), a.max(b)),
            (Some(a), None) => match end {
                GridLine::Span(n, name) => (a, self.away(a, i32::from(*n), name.as_deref(), true)),
                _ => (a, a + usual),
            },
            (None, Some(b)) => match start {
                GridLine::Span(n, name) => (self.away(b, i32::from(*n), name.as_deref(), false), b),
                _ => (b - usual, b),
            },
            (None, None) => {
                return match (start, end) {
                    (GridLine::Span(n, None), _) | (GridLine::Auto, GridLine::Span(n, None)) => {
                        (None, i32::from(*n))
                    }
                    (GridLine::Span(..), _) | (_, GridLine::Span(..)) => (None, 1),
                    _ => (None, usual),
                };
            }
        };
        let limit = MAX_TRACKS as i32;
        let first = first.clamp(-limit, limit - 1);
        (Some(first), last.clamp(first + 1, limit) - first)
    }

    /// The lines around an absolutely positioned item. `None` is the edge of
    /// the container.
    pub fn bounds(&self, [start, end]: &[GridLine; 2]) -> [Option<i32>; 2] {
        let (first, last) = (self.position(start, "start"), self.position(end, "end"));
        match (first, last, start, end) {
            (Some(a), Some(b), ..) => [Some(a.min(b)), Some(if a == b { a + 1 } else { a.max(b) })],
            (Some(a), None, _, GridLine::Span(n, name)) => {
                [Some(a), Some(self.away(a, i32::from(*n), name.as_deref(), true))]
            }
            (None, Some(b), GridLine::Span(n, name), _) => {
                [Some(self.away(b, i32::from(*n), name.as_deref(), false)), Some(b)]
            }
            _ => [first, last],
        }
    }
}

/// Turns a count from the end into one from the start. Zero and below are
/// before the first.
fn known_from_end(known: usize, n: i32) -> i32 {
    known as i32 + 1 + n
}

/// Which cells are taken, one row of bits per line of the major axis.
#[derive(Default)]
struct Cells {
    lines: Vec<Vec<u64>>,
}

/// The bits of `range` that fall in one word.
fn mask(range: &Range<usize>, word: usize) -> u64 {
    let start = range.start.max(word * 64) - word * 64;
    let end = range.end.min(word * 64 + 64) - word * 64;
    let below = |n: usize| if n == 64 { u64::MAX } else { (1 << n) - 1 };
    below(end) & !below(start)
}

impl Cells {
    /// Where to try next along the minor axis if the area is not free.
    fn clash(&self, major: Range<usize>, minor: &Range<usize>) -> Option<usize> {
        let lines = self.lines.get(major.start..major.end.min(self.lines.len()))?;
        let words = minor.start / 64..minor.end.div_ceil(64);
        lines
            .iter()
            .flat_map(|line| {
                words.clone().filter_map(|word| {
                    let taken = line.get(word)? & mask(minor, word);
                    (taken != 0).then(|| word * 64 + 64 - taken.leading_zeros() as usize)
                })
            })
            .max()
    }

    fn take(&mut self, major: Range<usize>, minor: Range<usize>) {
        if self.lines.len() < major.end {
            self.lines.resize_with(major.end, Vec::new);
        }
        let words = minor.start / 64..minor.end.div_ceil(64);
        for line in &mut self.lines[major] {
            if line.len() < words.end {
                line.resize(words.end, 0);
            }
            for word in words.clone() {
                line[word] |= mask(&minor, word);
            }
        }
    }
}

/// The rows and columns an item covers.
pub type Place = [Range<usize>; 2];

pub struct Placement {
    pub places: Vec<Place>,
    /// Tracks of either axis before the explicit grid.
    pub before: [usize; 2],
    pub count: [usize; 2],
}

/// <https://drafts.csswg.org/css-grid/#auto-placement-algo>
///
/// `items` has each item's row and column, and how many tracks it takes if they
/// do not say. The major axis is the one that grows: rows, unless items go by
/// column.
pub fn place(
    items: &[([&[GridLine; 2]; 2], [usize; 2])],
    explicit: [&Explicit; 2],
    by_column: bool,
    dense: bool,
) -> Placement {
    let wanted: Vec<[(Option<i32>, i32); 2]> = items
        .iter()
        .map(|(lines, usual)| [0, 1].map(|axis| explicit[axis].resolve(lines[axis], usual[axis] as i32)))
        .collect();
    let first = |axis: usize| wanted.iter().filter_map(|w| w[axis].0).min().unwrap_or(0).min(0);
    let before = [0, 1].map(|axis| -first(axis) as usize);
    let shifted = |item: usize, axis: usize| {
        let (start, span) = wanted[item][axis];
        (start.map(|start| (start + before[axis] as i32) as usize), span as usize)
    };
    let explicit_end = |axis: usize| explicit[axis].count as usize + before[axis];
    let (major, minor) = (usize::from(by_column), usize::from(!by_column));

    let mut cells = Cells::default();
    let mut places: Vec<Option<[Range<usize>; 2]>> = vec![None; wanted.len()];
    let mut width = explicit_end(minor).max(1);
    for (item, place) in places.iter_mut().enumerate() {
        let (start, span) = shifted(item, minor);
        width = width.max(start.unwrap_or(0) + span);
        if let ((Some(a), along), Some(b)) = (shifted(item, major), start) {
            cells.take(a..a + along, b..b + span);
            *place = Some([a..a + along, b..b + span]);
        }
    }
    // Items that only know their line of the major axis.
    let mut cursors: HashMap<usize, usize> = HashMap::new();
    for (item, place) in places.iter_mut().enumerate() {
        if let ((Some(a), along), (None, span)) = (shifted(item, major), shifted(item, minor)) {
            let cursor = cursors.entry(a).or_default();
            let mut b = if dense { 0 } else { *cursor };
            while let Some(next) = cells.clash(a..a + along, &(b..b + span)) {
                b = next;
            }
            *cursor = b;
            width = width.max(b + span);
            cells.take(a..a + along, b..b + span);
            *place = Some([a..a + along, b..b + span]);
        }
    }
    let (mut a, mut b) = (0, 0);
    for (item, place) in places.iter_mut().enumerate().filter(|(_, place)| place.is_none()) {
        let ((_, along), (start, span)) = (shifted(item, major), shifted(item, minor));
        if dense {
            (a, b) = (0, 0);
        }
        if let Some(start) = start {
            a += usize::from(start < b);
            b = start;
            while cells.clash(a..a + along, &(b..b + span)).is_some() {
                a += 1;
            }
        } else {
            loop {
                if b + span > width {
                    (a, b) = (a + 1, 0);
                }
                match cells.clash(a..a + along, &(b..b + span)) {
                    Some(next) => b = next,
                    None => break,
                }
            }
        }
        cells.take(a..a + along, b..b + span);
        *place = Some([a..a + along, b..b + span]);
    }

    let mut count = [0; 2];
    count[major] = explicit_end(major).max(cells.lines.len());
    count[minor] = if wanted.is_empty() { explicit_end(minor) } else { width };
    let places = places.into_iter().flatten().map(|[along, across]| match by_column {
        true => [across, along],
        false => [along, across],
    });
    Placement { places: places.collect(), before, count }
}
