//! Values of grid properties: <https://drafts.csswg.org/css-grid/>

use super::property::{self, Value, non_negative_length};
use super::{Length, LengthPercentage};
use crate::syntax::{Cursor, Token};
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

/// Tracks and lines per axis. The spec lets us limit them, but not to less:
/// <https://drafts.csswg.org/css-grid/#overlarge-grids>
pub const MAX_TRACKS: usize = 10_000;

/// Repetitions with more tracks than this stay together.
const FEW_TRACKS: usize = 32;

/// How wide or high a track may get. `L` is a length, as written or computed.
#[derive(Clone, Debug, PartialEq)]
pub enum Breadth<L> {
    Fixed(L),
    /// A share of the space that is left.
    Fraction(f32),
    MinContent,
    MaxContent,
    Auto,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track<L> {
    pub min: Breadth<L>,
    pub max: Breadth<L>,
    /// The argument of `fit-content()`.
    pub limit: Option<L>,
}

impl<L> Track<L> {
    pub const AUTO: Self = Self { min: Breadth::Auto, max: Breadth::Auto, limit: None };

    fn is_fixed(&self) -> bool {
        matches!(self.min, Breadth::Fixed(_)) || matches!(self.max, Breadth::Fixed(_))
    }

    pub fn map<T>(&self, f: &impl Fn(&L) -> T) -> Track<T> {
        let breadth = |breadth: &Breadth<L>| match breadth {
            Breadth::Fixed(length) => Breadth::Fixed(f(length)),
            Breadth::Fraction(n) => Breadth::Fraction(*n),
            Breadth::MinContent => Breadth::MinContent,
            Breadth::MaxContent => Breadth::MaxContent,
            Breadth::Auto => Breadth::Auto,
        };
        Track { min: breadth(&self.min), max: breadth(&self.max), limit: self.limit.as_ref().map(f) }
    }
}

pub type Names = Vec<Rc<str>>;

/// Consecutive tracks, and the names of the lines around them.
#[derive(Clone, Debug, PartialEq)]
pub struct Section<L> {
    pub tracks: Vec<Track<L>>,
    /// One longer than `tracks`.
    pub names: Vec<Names>,
}

impl<L> Default for Section<L> {
    fn default() -> Self {
        Self { tracks: Vec::new(), names: vec![Names::new()] }
    }
}

impl<L> Section<L> {
    fn map<T>(&self, f: &impl Fn(&L) -> T) -> Section<T> {
        Section { tracks: self.tracks.iter().map(|track| track.map(f)).collect(), names: self.names.clone() }
    }
}

impl<L: Clone> Section<L> {
    fn name(&mut self, names: &[Rc<str>]) {
        if let Some(line) = self.names.last_mut() {
            line.extend_from_slice(names);
        }
    }

    fn push(&mut self, track: Track<L>) {
        if self.tracks.len() < MAX_TRACKS {
            self.tracks.push(track);
            self.names.push(Names::new());
        }
    }

    /// Adds tracks at the end. Where the two meet is one line.
    pub fn append(&mut self, other: &Self) {
        if self.tracks.len() >= MAX_TRACKS {
            return;
        }
        self.name(&other.names[0]);
        for (track, names) in other.tracks.iter().zip(&other.names[1..]) {
            self.push(track.clone());
            self.name(names);
        }
    }
}

impl<L: Clone> Section<L> {
    /// This without any `repeat()`.
    pub fn written(&self) -> Vec<Written<L>> {
        let mut parts = Vec::new();
        for (index, names) in self.names.iter().enumerate() {
            if index > 0 {
                parts.push(Written::Track(self.tracks[index - 1].clone()));
            }
            if !names.is_empty() {
                parts.push(Written::Names(names.clone()));
            }
        }
        parts
    }
}

/// Tracks that come several times in a row. The last line of each time is the
/// first of the next.
#[derive(Clone, Debug, PartialEq)]
pub struct Run<L> {
    pub section: Section<L>,
    pub times: usize,
}

impl<L> Run<L> {
    pub fn len(&self) -> usize {
        self.section.tracks.len() * self.times
    }

    pub fn is_empty(&self) -> bool {
        self.section.tracks.is_empty()
    }
}

/// Consecutive tracks of which many may be alike, so that a large grid does
/// not take more than what was written. The last line of a run is the first of
/// the next.
#[derive(Clone, Debug, PartialEq)]
pub struct Sections<L> {
    runs: Vec<Run<L>>,
}

impl<L> Default for Sections<L> {
    fn default() -> Self {
        Self { runs: Vec::new() }
    }
}

impl<L> From<Section<L>> for Sections<L> {
    fn from(section: Section<L>) -> Self {
        Self { runs: vec![Run { section, times: 1 }] }
    }
}

impl<L> Sections<L> {
    pub fn from_runs(runs: Vec<Run<L>>) -> Self {
        Self { runs }
    }

    pub fn runs(&self) -> &[Run<L>] {
        &self.runs
    }

    pub fn len(&self) -> usize {
        self.runs.iter().map(Run::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.runs.iter().all(Run::is_empty)
    }

    /// Each track once, however often it comes, and how often that is.
    pub fn kinds(&self) -> impl Iterator<Item = (&Track<L>, usize)> {
        self.runs.iter().flat_map(|run| run.section.tracks.iter().map(move |track| (track, run.times)))
    }

    /// Every single track.
    pub fn iter(&self) -> impl Iterator<Item = &Track<L>> {
        self.runs.iter().flat_map(|run| (0..run.times).flat_map(move |_| &run.section.tracks))
    }

    /// Whether the same tracks are together as in `other`.
    pub fn is_like(&self, other: &Self) -> bool {
        let shape = |run: &Run<L>| (run.section.tracks.len(), run.times);
        self.runs.iter().map(shape).eq(other.runs.iter().map(shape))
    }

    /// The lines that have a name, in order.
    pub fn find(&self, name: &str) -> Vec<i32> {
        let mut lines = Vec::new();
        let mut start = 0;
        for run in &self.runs {
            let own = run.section.names.iter().enumerate();
            let own: Vec<_> =
                own.filter(|(_, names)| names.iter().any(|n| **n == *name)).map(|(line, _)| line).collect();
            if !own.is_empty() {
                let of = |time: usize| start + time * run.section.tracks.len();
                lines.extend(
                    (0..run.times).flat_map(|time| own.iter().map(move |line| (of(time) + line) as i32)),
                );
            }
            start += run.len();
        }
        lines.dedup();
        lines
    }

    /// The names of the lines in `range`, which includes both ends.
    pub fn names(&self, [first, last]: [usize; 2]) -> Vec<(usize, Rc<str>)> {
        let mut found = Vec::new();
        let mut start = 0;
        for run in &self.runs {
            let (count, end) = (run.section.tracks.len(), start + run.len());
            if start <= last && end >= first && run.section.names.iter().any(|names| !names.is_empty()) {
                // The time before also ends at the first line.
                let from = first.saturating_sub(start).checked_div(count).unwrap_or(0).saturating_sub(1);
                let until = (last - start).checked_div(count).map_or(1, |time| time + 1).min(run.times);
                for time in from..until {
                    for (line, names) in run.section.names.iter().enumerate() {
                        let line = start + time * count + line;
                        if (first..=last).contains(&line) {
                            found.extend(names.iter().map(|name| (line, name.clone())));
                        }
                    }
                }
            }
            start = end;
        }
        found
    }

    fn map<T>(&self, f: &impl Fn(&L) -> T) -> Sections<T> {
        let run = |run: &Run<L>| Run { section: run.section.map(f), times: run.times };
        Sections { runs: self.runs.iter().map(run).collect() }
    }
}

impl<L: Clone> Sections<L> {
    /// The section at the end, for more tracks or names.
    fn open(&mut self) -> &mut Section<L> {
        if self.runs.last().is_none_or(|run| run.times != 1) {
            self.runs.push(Run { section: Section::default(), times: 1 });
        }
        let last = self.runs.len() - 1;
        &mut self.runs[last].section
    }

    fn name(&mut self, names: &[Rc<str>]) {
        if !names.is_empty() {
            self.open().name(names);
        }
    }

    fn push(&mut self, track: Track<L>) {
        if self.len() < MAX_TRACKS {
            self.open().push(track);
        }
    }

    /// Adds tracks at the end, as often as there is room for them.
    pub fn append(&mut self, section: &Section<L>, times: usize) {
        let count = section.tracks.len();
        if count == 0 {
            self.name(&section.names[0]);
            return;
        }
        let times = times.min((MAX_TRACKS - self.len().min(MAX_TRACKS)) / count);
        if times * count > FEW_TRACKS {
            self.runs.push(Run { section: section.clone(), times });
        } else {
            (0..times).for_each(|_| self.open().append(section));
        }
    }

    pub fn extend(&mut self, other: &Self) {
        other.runs.iter().for_each(|run| self.append(&run.section, run.times));
    }

    /// Leaves out all tracks after this many.
    pub fn keep_first(&mut self, count: usize) {
        if self.len() <= count {
            return;
        }
        let mut left = count;
        for mut run in std::mem::take(&mut self.runs) {
            if run.len() <= left {
                left -= run.len();
                self.runs.push(run);
                continue;
            }
            let own = run.section.tracks.len();
            let part = left % own;
            run.times = left / own;
            let section = Section {
                tracks: run.section.tracks[..part].to_vec(),
                names: run.section.names[..=part].to_vec(),
            };
            self.runs.extend((run.times > 0).then_some(run));
            self.runs.extend((part > 0).then_some(Run { section, times: 1 }));
            break;
        }
    }

    /// The same with nothing together.
    pub fn spread(&self) -> Self {
        let mut all = Section::default();
        for run in &self.runs {
            (0..run.times).for_each(|_| all.append(&run.section));
        }
        all.into()
    }

    /// Tracks, how often they come, and names for some of the lines.
    pub fn named(parts: Vec<(Vec<Track<L>>, usize)>, names: &BTreeMap<usize, Names>) -> Self {
        let mut all = Self::default();
        let name = |all: &mut Self, line: usize| {
            if let Some(names) = names.get(&line) {
                all.name(names);
            }
        };
        name(&mut all, 0);
        let mut start = 0;
        for (tracks, times) in parts {
            let count = tracks.len();
            if count == 0 {
                continue;
            }
            let section = Section { names: vec![Names::new(); count + 1], tracks };
            let end = start + count * times;
            while start < end {
                // As many as there are before the next name.
                let next = names.range(start + 1..=end).next().map(|(line, _)| (line - start - 1) / count);
                let free = next.unwrap_or((end - start) / count);
                if free > 0 {
                    all.append(&section, free);
                    start += free * count;
                    continue;
                }
                for track in &section.tracks {
                    all.push(track.clone());
                    start += 1;
                    name(&mut all, start);
                }
            }
        }
        all
    }

    pub fn written(&self) -> Vec<Written<L>> {
        let mut parts = Vec::new();
        for run in &self.runs {
            match run.times {
                1 => parts.extend(run.section.written()),
                times => parts.push(Written::Repeat(Times::Count(times), run.section.written())),
            }
        }
        parts
    }
}

/// How often `repeat()` repeats something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Times {
    Count(usize),
    Fill,
    Fit,
}

/// A part of a template, which computed values keep as it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Written<L> {
    Names(Names),
    Track(Track<L>),
    Repeat(Times, Vec<Written<L>>),
}

impl<L> Written<L> {
    fn map<T>(&self, f: &impl Fn(&L) -> T) -> Written<T> {
        match self {
            Self::Names(names) => Written::Names(names.clone()),
            Self::Track(track) => Written::Track(track.map(f)),
            Self::Repeat(times, parts) => {
                // Repetitions are not inside each other.
                let inner = parts.iter().filter_map(|part| match part {
                    Self::Names(names) => Some(Written::Names(names.clone())),
                    Self::Track(track) => Some(Written::Track(track.map(f))),
                    Self::Repeat(..) => None,
                });
                Written::Repeat(*times, inner.collect())
            }
        }
    }
}

/// Names of the lines that a subgrid shares with the grid around it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subgrid {
    names: Rc<[Names]>,
    /// Those that repeat as often as there are lines for them.
    fill: Range<usize>,
}

impl Subgrid {
    /// The names of those of `count` lines that have any.
    pub fn lines(&self, count: usize) -> BTreeMap<usize, Names> {
        let (start, end) = (self.fill.start, self.fill.end);
        let repeated = &self.names[start..end];
        let fixed = self.names.len() - repeated.len();
        let times = count.saturating_sub(fixed).checked_div(repeated.len()).unwrap_or(0);
        let mut lines = BTreeMap::new();
        let mut add = |at: usize, names: &[Names]| {
            for (index, names) in names.iter().enumerate() {
                if !names.is_empty() && at + index < count {
                    lines.insert(at + index, names.clone());
                }
            }
        };
        add(0, &self.names[..start]);
        if repeated.iter().any(|names| !names.is_empty()) {
            (0..times).for_each(|time| add(start + time * repeated.len(), repeated));
        }
        add(start + times * repeated.len(), &self.names[end..]);
        lines
    }
}

/// A value of `grid-template-columns` or `grid-template-rows`.
#[derive(Clone, Debug, PartialEq)]
pub struct Template<L> {
    /// What scripts see. The rest has all that `repeat()` stands for.
    pub written: Vec<Written<L>>,
    /// Additional line names on tracks inherited from the parent grid.
    pub subgrid: Option<Subgrid>,
    pub before: Sections<L>,
    pub repeated: Option<Repeated<L>>,
    pub after: Sections<L>,
}

/// Tracks repeated as often as they fit.
#[derive(Clone, Debug, PartialEq)]
pub struct Repeated<L> {
    pub section: Section<L>,
    /// Whether repetitions without any items disappear, as for `auto-fit`.
    pub collapses: bool,
}

impl<L> Default for Template<L> {
    fn default() -> Self {
        Self {
            written: Vec::new(),
            subgrid: None,
            before: Sections::default(),
            repeated: None,
            after: Sections::default(),
        }
    }
}

impl<L> Template<L> {
    pub fn repeats_intrinsic(&self) -> bool {
        self.repeated.as_ref().is_some_and(|r| r.section.tracks.iter().any(|t| !t.is_fixed()))
    }

    pub fn map<T>(&self, f: &impl Fn(&L) -> T) -> Template<T> {
        Template {
            written: self.written.iter().map(|part| part.map(f)).collect(),
            subgrid: self.subgrid.clone(),
            before: self.before.map(f),
            repeated: self
                .repeated
                .as_ref()
                .map(|r| Repeated { section: r.section.map(f), collapses: r.collapses }),
            after: self.after.map(f),
        }
    }
}

/// A value of `grid-template-areas`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Areas {
    pub rows: usize,
    pub columns: usize,
    pub named: Vec<Area>,
}

/// Lines around a named area, counted from zero.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    pub name: Rc<str>,
    pub rows: [usize; 2],
    pub columns: [usize; 2],
}

/// One edge of an item's place.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum GridLine {
    #[default]
    Auto,
    /// The edge of a named area, or else a line of that name.
    Name(Rc<str>),
    /// Counted from one, or backwards from minus one, among all lines or those
    /// with a name.
    Line(i32, Option<Rc<str>>),
    Span(u16, Option<Rc<str>>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum FitTolerance {
    #[default]
    Normal,
    Infinite,
    Length(LengthPercentage),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LaneDirection {
    pub rows: Option<bool>,
    pub reverse_fill: bool,
    pub reverse_tracks: bool,
}

impl LaneDirection {
    pub fn parse(cursor: &mut Cursor) -> Option<Self> {
        if word(cursor, "normal") {
            return Some(Self::default());
        }
        let rows = if word(cursor, "row") {
            true
        } else if word(cursor, "column") {
            false
        } else {
            return None;
        };
        cursor.skip_whitespace();
        let first = word(cursor, "track-reverse");
        cursor.skip_whitespace();
        let reverse_fill = word(cursor, "fill-reverse");
        cursor.skip_whitespace();
        let reverse_tracks = first || word(cursor, "track-reverse");
        Some(Self { rows: Some(rows), reverse_fill, reverse_tracks })
    }

    pub fn text(self) -> String {
        let Some(rows) = self.rows else { return "normal".into() };
        let mut text = String::from(if rows { "row" } else { "column" });
        if self.reverse_fill {
            text.push_str(" fill-reverse");
        }
        if self.reverse_tracks {
            text.push_str(" track-reverse");
        }
        text
    }
}

/// Properties of grid containers and their items.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridStyle {
    /// Difference at each internal edge when laying out inherited tracks.
    pub subgrid_inset: [f32; 2],
    /// Axes bound to a finite range of the parent during layout.
    pub inherited_tracks: [bool; 2],
    /// How far baselines are from the edge of a track that they keep to, where
    /// others outside of a subgrid share them, for rows and columns. By that
    /// edge, first or last, and the track.
    pub shared_baselines: [Vec<((usize, usize), f32)>; 2],
    pub lane_direction: LaneDirection,
    pub lane_dense: bool,
    pub fit_tolerance: FitTolerance,
    pub columns: Template<LengthPercentage>,
    pub rows: Template<LengthPercentage>,
    /// Sizes of tracks outside the template, in turn. Empty means `auto`.
    pub auto_columns: Vec<Track<LengthPercentage>>,
    pub auto_rows: Vec<Track<LengthPercentage>>,
    pub areas: Areas,
    /// Whether items fill columns first.
    pub by_column: bool,
    pub dense: bool,
    /// Start and end of an item's place.
    pub row: [GridLine; 2],
    pub column: [GridLine; 2],
}

fn word(cursor: &mut Cursor, expected: &str) -> bool {
    let found = matches!(cursor.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case(expected));
    if found {
        cursor.next();
    }
    found
}

/// A whole number, and whether it was worked out. Those out of range are moved
/// into it instead of being invalid.
fn integer(cursor: &mut Cursor) -> Option<(f32, bool)> {
    let mut ahead = *cursor;
    let is_math = matches!(ahead.peek(), Some(Token::Function(_)));
    let Value::Number(number) = property::integer(&mut ahead)? else { return None };
    *cursor = ahead;
    Some((number, is_math))
}

/// A name the author made up.
fn custom_name(cursor: &mut Cursor) -> Option<Rc<str>> {
    let Some(Token::Ident(name)) = cursor.peek() else { return None };
    let reserved = ["auto", "span", "inherit", "initial", "unset", "default", "revert"];
    if reserved.iter().any(|word| name.eq_ignore_ascii_case(word)) {
        return None;
    }
    cursor.next();
    Some(name.as_str().into())
}

/// `[a b]`, or nothing. `None` if it is broken.
fn line_names(cursor: &mut Cursor) -> Option<Names> {
    cursor.skip_whitespace();
    let mut names = Names::new();
    if cursor.eat(&Token::OpenSquare) {
        let mut inner = cursor.block(&Token::CloseSquare);
        inner.skip_whitespace();
        while !inner.is_empty() {
            names.push(custom_name(&mut inner)?);
            inner.skip_whitespace();
        }
        cursor.skip_whitespace();
    }
    Some(names)
}

/// How often to repeat, and what, once `repeat(` was read.
fn repetition<'a>(cursor: &mut Cursor<'a>) -> Option<(Times, Cursor<'a>)> {
    let mut inner = cursor.block(&Token::CloseParen);
    inner.trim();
    let times = if word(&mut inner, "auto-fill") {
        Times::Fill
    } else if word(&mut inner, "auto-fit") {
        Times::Fit
    } else {
        let (count, is_math) = integer(&mut inner)?;
        if count < 1.0 && !is_math {
            return None;
        }
        Times::Count(count.max(1.0) as usize)
    };
    inner.skip_whitespace();
    inner.eat(&Token::Comma).then_some((times, inner))
}

/// Consecutive `[a b]`, each for one line.
fn lines(cursor: &mut Cursor) -> Option<Vec<Names>> {
    let mut lines = Vec::new();
    cursor.skip_whitespace();
    while cursor.peek() == Some(&Token::OpenSquare) {
        lines.push(line_names(cursor)?);
    }
    Some(lines)
}

/// What follows `subgrid`.
fn subgrid(cursor: &mut Cursor) -> Option<Template<Length>> {
    let mut own: Vec<Names> = Vec::new();
    let mut fill = 0..0;
    let mut written = Vec::new();
    let mut fills = false;
    let texts = |lines: &[Names]| lines.iter().cloned().map(Written::Names).collect::<Vec<_>>();
    loop {
        let found = lines(cursor)?;
        written.extend(texts(&found));
        own.extend(found);
        let mut ahead = *cursor;
        let Some(Token::Function(name)) = ahead.next() else { break };
        if !name.eq_ignore_ascii_case("repeat") {
            break;
        }
        let (times, mut inner) = repetition(&mut ahead)?;
        *cursor = ahead;
        let repeated = lines(&mut inner).filter(|lines| !lines.is_empty() && inner.is_empty())?;
        written.push(Written::Repeat(times, texts(&repeated)));
        match times {
            Times::Count(count) => {
                for _ in 0..count.min(MAX_TRACKS) {
                    if own.len() <= MAX_TRACKS {
                        own.extend_from_slice(&repeated);
                    }
                }
            }
            Times::Fill if !fills => {
                fills = true;
                let start = own.len();
                fill = start..start + repeated.len();
                own.extend(repeated);
            }
            Times::Fill | Times::Fit => return None,
        }
    }
    let subgrid = Subgrid { names: own.into(), fill };
    Some(Template { written, subgrid: Some(subgrid), ..Template::default() })
}

fn breadth(cursor: &mut Cursor) -> Option<Breadth<Length>> {
    if let Some(Token::Dimension(n, unit)) = cursor.peek()
        && unit.eq_ignore_ascii_case("fr")
    {
        cursor.next();
        return (*n >= 0.0).then_some(Breadth::Fraction(*n));
    }
    if let Some(length) = non_negative_length(cursor) {
        return Some(Breadth::Fixed(length));
    }
    if word(cursor, "auto") {
        Some(Breadth::Auto)
    } else if word(cursor, "min-content") {
        Some(Breadth::MinContent)
    } else if word(cursor, "max-content") {
        Some(Breadth::MaxContent)
    } else {
        None
    }
}

fn track(cursor: &mut Cursor) -> Option<Track<Length>> {
    let mut ahead = *cursor;
    if let Some(Token::Function(name)) = ahead.next() {
        if name.eq_ignore_ascii_case("minmax") {
            let parts = ahead.block(&Token::CloseParen).split_commas();
            let [mut min, mut max] = <[Cursor; 2]>::try_from(parts).ok()?;
            min.trim();
            max.trim();
            let (first, last) = (breadth(&mut min)?, breadth(&mut max)?);
            let valid = min.is_empty() && max.is_empty() && !matches!(first, Breadth::Fraction(_));
            *cursor = ahead;
            return valid.then_some(Track { min: first, max: last, limit: None });
        }
        if name.eq_ignore_ascii_case("fit-content") {
            let mut inner = ahead.block(&Token::CloseParen);
            inner.trim();
            let limit = non_negative_length(&mut inner)?;
            *cursor = ahead;
            let track = Track { min: Breadth::Auto, max: Breadth::Auto, limit: Some(limit) };
            return inner.is_empty().then_some(track);
        }
    }
    let size = breadth(cursor)?;
    let min = if matches!(size, Breadth::Fraction(_)) { Breadth::Auto } else { size.clone() };
    Some(Track { min, max: size, limit: None })
}

/// `none`, or tracks with named lines between them.
pub fn template(cursor: &mut Cursor) -> Option<Template<Length>> {
    cursor.skip_whitespace();
    let mut template = Template::default();
    if word(cursor, "subgrid") {
        return subgrid(cursor);
    }
    if word(cursor, "none") {
        cursor.skip_whitespace();
        return Some(template);
    }
    let mut count = 0;
    loop {
        let names = line_names(cursor)?;
        let section = if template.repeated.is_some() { &mut template.after } else { &mut template.before };
        section.name(&names);
        if !names.is_empty() {
            template.written.push(Written::Names(names));
        }
        if cursor.is_empty() || matches!(cursor.peek(), Some(Token::Delim('/'))) {
            break;
        }
        count += 1;
        if let Some(track) = track(cursor) {
            template.written.push(Written::Track(track.clone()));
            section.push(track);
            continue;
        }
        match cursor.next() {
            Some(Token::Function(name)) if name.eq_ignore_ascii_case("repeat") => {}
            _ => return None,
        }
        let (times, mut inner) = repetition(cursor)?;
        let repeated = simple_tracks(&mut inner)?;
        template.written.push(Written::Repeat(times, repeated.written()));
        match times {
            Times::Count(count) => section.append(&repeated, count),
            Times::Fill | Times::Fit if template.repeated.is_some() => return None,
            Times::Fill | Times::Fit => {
                template.repeated = Some(Repeated { section: repeated, collapses: times == Times::Fit });
            }
        }
    }
    if let Some(repeated) = &template.repeated {
        // Grid lanes can measure intrinsic tracks inside the repetition.
        let mut outside = template.before.kinds().chain(template.after.kinds()).map(|(track, _)| track);
        let allowed = |t: &Track<Length>| t.is_fixed() || !matches!(t.max, Breadth::Fraction(_));
        if !outside.all(Track::is_fixed) || !repeated.section.tracks.iter().all(allowed) {
            return None;
        }
    }
    (count > 0).then_some(template)
}

/// Tracks without `repeat()`, up to the end.
fn simple_tracks(cursor: &mut Cursor) -> Option<Section<Length>> {
    let mut section = Section::default();
    loop {
        section.name(&line_names(cursor)?);
        if cursor.is_empty() {
            return (!section.tracks.is_empty()).then_some(section);
        }
        section.push(track(cursor)?);
    }
}

/// `grid-auto-columns` or `grid-auto-rows`.
pub fn auto_tracks(cursor: &mut Cursor) -> Option<Vec<Track<Length>>> {
    let mut tracks = Vec::new();
    loop {
        cursor.skip_whitespace();
        match track(cursor) {
            Some(track) => tracks.push(track),
            None => return (!tracks.is_empty()).then_some(tracks),
        }
    }
}

/// Reads the strings of `grid-template-areas`.
struct AreaReader {
    areas: Areas,
}

impl AreaReader {
    fn row(&mut self, row: &str) -> Option<()> {
        let mut cells: Vec<Option<&str>> = Vec::new();
        for word in row.split_ascii_whitespace() {
            let mut rest = word;
            while !rest.is_empty() {
                if rest.starts_with('.') {
                    rest = rest.trim_start_matches('.');
                    cells.push(None);
                    continue;
                }
                let end = rest.find('.').unwrap_or(rest.len());
                let valid = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii();
                if !rest[..end].chars().all(valid) {
                    return None;
                }
                cells.push(Some(&rest[..end]));
                rest = &rest[end..];
            }
        }
        let areas = &mut self.areas;
        if cells.is_empty() || cells.len() > MAX_TRACKS || (areas.rows > 0 && cells.len() != areas.columns) {
            return None;
        }
        areas.columns = cells.len();
        let row = areas.rows;
        areas.rows += 1;
        let mut start = 0;
        while start < cells.len() {
            let length = cells[start..].iter().take_while(|cell| **cell == cells[start]).count();
            let columns = [start, start + length];
            start += length;
            let Some(name) = cells[columns[0]] else { continue };
            match areas.named.iter_mut().find(|area| *area.name == *name) {
                // Areas are rectangles.
                Some(area) if area.columns != columns || area.rows[1] != row => return None,
                Some(area) => area.rows[1] += 1,
                None => areas.named.push(Area { name: name.into(), rows: [row, row + 1], columns }),
            }
        }
        Some(())
    }
}

pub fn areas(cursor: &mut Cursor) -> Option<Areas> {
    let mut reader = AreaReader { areas: Areas::default() };
    cursor.skip_whitespace();
    if word(cursor, "none") {
        return Some(reader.areas);
    }
    while let Some(Token::String(row)) = cursor.peek() {
        cursor.next();
        reader.row(row)?;
        cursor.skip_whitespace();
    }
    (reader.areas.rows > 0).then_some(reader.areas)
}

/// Rows, columns and areas, as in the `grid-template` shorthand.
pub struct Whole {
    pub rows: Template<Length>,
    pub columns: Template<Length>,
    pub areas: Areas,
}

pub fn whole(mut cursor: Cursor) -> Option<Whole> {
    let mut parts = cursor.take_until(|t| *t == Token::Delim('/'));
    parts.trim();
    let mut ahead = parts;
    if word(&mut ahead, "none") && ahead.is_empty() && cursor.is_empty() {
        return Some(Whole {
            rows: Template::default(),
            columns: Template::default(),
            areas: Areas::default(),
        });
    }
    let slash = cursor.next().is_some();
    // Next to areas there can only be tracks, and none that repeat.
    let is_repeat = |t: &Token| matches!(t, Token::Function(name) if name.eq_ignore_ascii_case("repeat"));
    let mut repeats = false;
    let mut columns = Template::default();
    if slash {
        cursor.trim();
        repeats = cursor.tokens().iter().any(is_repeat);
        columns = template(&mut cursor)?;
        if !cursor.is_empty() {
            return None;
        }
    }
    if !parts.tokens().iter().any(|t| matches!(t, Token::String(_))) {
        let rows = template(&mut parts)?;
        return (slash && parts.is_empty()).then_some(Whole { rows, columns, areas: Areas::default() });
    }
    if slash && (repeats || columns.before.is_empty()) {
        return None;
    }
    let mut reader = AreaReader { areas: Areas::default() };
    let mut section = Section::default();
    while !parts.is_empty() {
        section.name(&line_names(&mut parts)?);
        let Some(Token::String(row)) = parts.next() else { return None };
        reader.row(row)?;
        parts.skip_whitespace();
        section.push(track(&mut parts).unwrap_or(Track::AUTO));
        // Two rows can both name the line between them.
        section.name(&line_names(&mut parts)?);
    }
    let rows = Template { written: section.written(), before: section.into(), ..Template::default() };
    Some(Whole { rows, columns, areas: reader.areas })
}

/// `auto-flow`, `dense`, `row` and `column`. The first is only for `grid`.
pub fn flow(cursor: &mut Cursor) -> Option<(bool, bool)> {
    let (mut by_column, mut dense) = (None, false);
    loop {
        cursor.skip_whitespace();
        if by_column.is_none() && word(cursor, "row") {
            by_column = Some(false);
        } else if by_column.is_none() && word(cursor, "column") {
            by_column = Some(true);
        } else if !dense && word(cursor, "dense") {
            dense = true;
        } else {
            return (by_column.is_some() || dense).then_some((by_column.unwrap_or(false), dense));
        }
    }
}

/// `auto-flow` with or without `dense`, inside the `grid` shorthand. Returns
/// whether it was dense.
pub fn auto_flow(cursor: &mut Cursor) -> Option<bool> {
    cursor.skip_whitespace();
    let mut dense = word(cursor, "dense");
    cursor.skip_whitespace();
    if !word(cursor, "auto-flow") {
        return None;
    }
    cursor.skip_whitespace();
    if !dense {
        dense = word(cursor, "dense");
        cursor.skip_whitespace();
    }
    Some(dense)
}

/// <https://drafts.csswg.org/css-grid/#typedef-grid-row-start-grid-line>
pub fn grid_line(cursor: &mut Cursor) -> Option<GridLine> {
    let (mut span, mut number, mut name, mut ends) = (false, None, None, false);
    let mut empty = true;
    loop {
        cursor.skip_whitespace();
        // `span` is before or after the others, not between them.
        if ends {
            break;
        }
        if empty && word(cursor, "auto") {
            return Some(GridLine::Auto);
        }
        if !span && word(cursor, "span") {
            span = true;
            ends = !empty;
        } else if number.is_none()
            && let Some(found) = integer(cursor)
        {
            number = Some(found);
        } else if name.is_none()
            && let Some(found) = custom_name(cursor)
        {
            name = Some(found);
        } else {
            break;
        }
        empty = false;
    }
    let limit = MAX_TRACKS as f32;
    match (span, number, name) {
        (true, None, None) | (false, None, None) => None,
        (true, Some((n, false)), _) if n < 1.0 => None,
        (true, n, name) => {
            let n = n.map_or(1.0, |(n, _)| n.clamp(1.0, limit));
            Some(GridLine::Span(n as u16, name))
        }
        (false, None, Some(name)) => Some(GridLine::Name(name)),
        (false, Some((0.0, _)), _) => None,
        (false, Some((n, _)), name) => {
            // There is one more line than there are tracks.
            let limit = limit + 1.0;
            Some(GridLine::Line(n.clamp(-limit, limit) as i32, name))
        }
    }
}

/// The lines of `grid-area` and its parts, in the order `/` separates them. A
/// missing one is the same name as the one it belongs to, or `auto`.
pub fn grid_lines(cursor: Cursor, count: usize) -> Option<Vec<GridLine>> {
    let mut lines: Vec<GridLine> = Vec::new();
    let mut rest = cursor;
    loop {
        let mut part = rest.take_until(|t| *t == Token::Delim('/'));
        part.trim();
        lines.push(grid_line(&mut part).filter(|_| part.is_empty())?);
        if rest.next().is_none() {
            break;
        }
    }
    if lines.len() > count {
        return None;
    }
    while lines.len() < count {
        let source = &lines[lines.len().saturating_sub(2)];
        lines.push(if matches!(source, GridLine::Name(_)) { source.clone() } else { GridLine::Auto });
    }
    Some(lines)
}
