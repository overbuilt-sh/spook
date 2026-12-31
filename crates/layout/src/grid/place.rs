//! Lines and the items between them:
//! <https://drafts.csswg.org/css-grid/#placement>

use spook_css::LengthPercentage;
use spook_css::grid::{Area, Areas, GridLine, Sections, Template};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;

/// The explicit part of a grid in one direction. Lines count from zero.
#[derive(Debug)]
pub struct Explicit {
    pub tracks: Sections<LengthPercentage>,
    /// Tracks from `auto-fit`, which vanish when empty.
    pub collapsing: Range<usize>,
    /// How many tracks there are, some of them only from named areas.
    pub count: i32,
    /// How far away items can be.
    limit: usize,
    /// Whether there are no other tracks, as in subgrids.
    is_closed: bool,
    /// Lines by name, once something asks for them.
    named: RefCell<HashMap<String, Rc<[i32]>>>,
    areas: Vec<(Rc<str>, [usize; 2])>,
}

impl Explicit {
    /// `repetitions` is how often the repeated part of the template fits, and
    /// `limit` how many tracks there can be.
    pub fn new(
        template: &Template<LengthPercentage>,
        repetitions: usize,
        areas: &Areas,
        by_row: bool,
        limit: usize,
    ) -> Self {
        let mut all = Sections::default();
        all.extend(&template.before);
        let start = all.len();
        let mut collapses = false;
        if let Some(repeated) = &template.repeated {
            all.append(&repeated.section, repetitions);
            collapses = repeated.collapses;
        }
        let collapsing = if collapses { start.min(limit)..all.len().min(limit) } else { 0..0 };
        all.extend(&template.after);
        all.keep_first(limit);
        let lines = |area: &Area| if by_row { area.rows } else { area.columns };
        let areas_in = areas.named.iter().map(|area| (area.name.clone(), lines(area))).collect();
        let from_areas = if by_row { areas.rows } else { areas.columns };
        let count = all.len().max(from_areas).min(limit) as i32;
        Self {
            tracks: all,
            collapsing,
            count,
            limit,
            is_closed: false,
            named: RefCell::default(),
            areas: areas_in,
        }
    }

    /// Keeps items in the tracks of the template.
    pub(super) fn close(&mut self) {
        self.is_closed = true;
        self.limit = self.tracks.len();
    }

    fn named(&self, name: &str) -> Rc<[i32]> {
        if let Some(lines) = self.named.borrow().get(name) {
            return lines.clone();
        }
        let mut lines = self.tracks.find(name);
        for (edge, end) in ["-start", "-end"].into_iter().enumerate() {
            let Some(area) = name.strip_suffix(end) else { continue };
            lines.extend(self.areas.iter().filter(|(own, _)| **own == *area).map(|(_, at)| at[edge] as i32));
            lines.sort_unstable();
            lines.dedup();
        }
        let lines: Rc<[i32]> = lines.into();
        self.named.borrow_mut().insert(name.to_owned(), lines.clone());
        lines
    }

    /// The names of the lines from the first to the last of `range`. Areas that
    /// go on outside of it name the line where they are cut.
    pub(super) fn names(&self, range: [usize; 2]) -> Vec<(usize, Rc<str>)> {
        let [first, last] = range;
        let mut names = self.tracks.names(range);
        for (name, [start, end]) in &self.areas {
            let is_inside = *start < last && *end > first;
            for (line, edge) in [(*start, "start"), (*end, "end")] {
                if is_inside || (first..=last).contains(&line) {
                    names.push((line.clamp(first, last), Rc::from(format!("{name}-{edge}"))));
                }
            }
        }
        names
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

    /// Where an item starts, unless that is automatic, and how far it spans.
    pub(super) fn resolve(&self, [start, end]: &[GridLine; 2]) -> (Option<i32>, i32) {
        let limit = self.limit as i32;
        let (first, last) = match (self.position(start, "start"), self.position(end, "end")) {
            (Some(a), Some(b)) if a == b => (a, a + 1),
            (Some(a), Some(b)) => (a.min(b), a.max(b)),
            (Some(a), None) => match end {
                GridLine::Span(n, name) => (a, self.away(a, i32::from(*n), name.as_deref(), true)),
                _ => (a, a + 1),
            },
            (None, Some(b)) => match start {
                GridLine::Span(n, name) => (self.away(b, i32::from(*n), name.as_deref(), false), b),
                _ => (b - 1, b),
            },
            (None, None) => {
                return match (start, end) {
                    (GridLine::Span(n, None), _) | (GridLine::Auto, GridLine::Span(n, None)) => {
                        (None, i32::from(*n).min(limit))
                    }
                    _ => (None, 1),
                };
            }
        };
        let first = first.clamp(if self.is_closed { 0 } else { -limit }, limit - 1);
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

/// Which cells are taken, one row of bits per line of the major axis that has
/// any. Areas that take many of those are kept as they are.
#[derive(Default)]
struct Cells {
    lines: BTreeMap<usize, Vec<u64>>,
    wide: Vec<[Range<usize>; 2]>,
    /// The end of the last line that is taken.
    end: usize,
}

/// An area that needs more words of bits than this is wide.
const MANY_WORDS: usize = 256;

/// The bits of `range` that fall in one word.
fn mask(range: &Range<usize>, word: usize) -> u64 {
    let start = range.start.max(word * 64) - word * 64;
    let end = range.end.min(word * 64 + 64) - word * 64;
    let below = |n: usize| if n == 64 { u64::MAX } else { (1 << n) - 1 };
    below(end) & !below(start)
}

impl Cells {
    /// What is in the way of an area: until where along the major and along the
    /// minor axis. That which goes the furthest along the minor axis counts.
    fn clash(&self, major: Range<usize>, minor: &Range<usize>) -> Option<[usize; 2]> {
        let words = minor.start / 64..minor.end.div_ceil(64);
        let below = major.start + 1;
        let of_bits = self.lines.range(major.clone()).flat_map(|(_, line)| {
            words.clone().filter_map(move |word| {
                let taken = line.get(word)? & mask(minor, word);
                (taken != 0).then(|| [below, word * 64 + 64 - taken.leading_zeros() as usize])
            })
        });
        let overlap = |a: &Range<usize>, b: &Range<usize>| a.start < b.end && b.start < a.end;
        let of_areas = self.wide.iter().filter(|[a, b]| overlap(a, &major) && overlap(b, minor));
        of_bits.chain(of_areas.map(|[a, b]| [a.end, b.end])).max_by_key(|[down, across]| (*across, *down))
    }

    fn take(&mut self, major: Range<usize>, minor: Range<usize>) {
        self.end = self.end.max(major.end);
        let words = minor.start / 64..minor.end.div_ceil(64);
        if major.len() * words.end > MANY_WORDS {
            self.wide.push([major, minor]);
            return;
        }
        for line in major {
            let line = self.lines.entry(line).or_default();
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
/// `lines` has each item's row and column. The major axis is the one that
/// grows: rows, unless items go by column.
pub fn place(
    lines: &[[&[GridLine; 2]; 2]],
    explicit: [&Explicit; 2],
    by_column: bool,
    dense: bool,
) -> Placement {
    let wanted: Vec<[(Option<i32>, i32); 2]> =
        lines.iter().map(|[row, column]| [explicit[0].resolve(row), explicit[1].resolve(column)]).collect();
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
            while let Some([_, next]) = cells.clash(a..a + along, &(b..b + span)) {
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
            while let Some([next, _]) = cells.clash(a..a + along, &(b..b + span)) {
                a = next;
            }
        } else {
            // What fills a line from its start also fills those after it, up to
            // where the first of it ends.
            let mut below = if b == 0 { usize::MAX } else { a + 1 };
            loop {
                if b + span > width {
                    (a, b, below) = (below, 0, usize::MAX);
                }
                match cells.clash(a..a + along, &(b..b + span)) {
                    Some([down, next]) => (b, below) = (next, below.min(down)),
                    None => break,
                }
            }
        }
        cells.take(a..a + along, b..b + span);
        *place = Some([a..a + along, b..b + span]);
    }

    let mut count = [0; 2];
    count[major] = explicit_end(major).max(cells.end);
    count[minor] = if wanted.is_empty() { explicit_end(minor) } else { width };
    let places = places.into_iter().flatten().map(|[along, across]| match by_column {
        true => [across, along],
        false => [along, across],
    });
    Placement { places: places.collect(), before, count }
}
