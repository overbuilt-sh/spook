//! Values of grid properties: <https://drafts.csswg.org/css-grid/>

use super::property::{non_negative_length, number};
use super::{Length, LengthPercentage};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// Tracks and lines per axis. The spec lets us limit them.
pub const MAX_TRACKS: usize = 1000;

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
    /// Which of them were written with `repeat()`, in order.
    pub repeats: Vec<Repeat>,
}

/// Where tracks that were written once came more than once.
#[derive(Clone, Debug, PartialEq)]
pub struct Repeat {
    pub start: usize,
    pub length: usize,
    pub times: usize,
    /// How many names of the first line stand before it, and how many of the
    /// last one are in it.
    pub before: usize,
    pub after: usize,
}

impl<L> Default for Section<L> {
    fn default() -> Self {
        Self { tracks: Vec::new(), names: vec![Names::new()], repeats: Vec::new() }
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

    /// Adds tracks so many times, and remembers that.
    fn repeat(&mut self, other: &Self, times: usize) {
        let (start, length) = (self.tracks.len(), other.tracks.len());
        let before = self.names.last().map_or(0, Vec::len);
        (0..times.min(MAX_TRACKS)).for_each(|_| self.append(other));
        if self.tracks.len() == start + length * times {
            let after = other.names.last().map_or(0, Vec::len);
            self.repeats.push(Repeat { start, length, times, before, after });
        }
    }

    /// Adds tracks at the end. Where the two meet is one line.
    pub fn append(&mut self, other: &Self) {
        self.name(&other.names[0]);
        for (track, names) in other.tracks.iter().zip(&other.names[1..]) {
            self.push(track.clone());
            self.name(names);
        }
    }
}

/// A value of `grid-template-columns` or `grid-template-rows`.
#[derive(Clone, Debug, PartialEq)]
pub struct Template<L> {
    pub before: Section<L>,
    pub repeated: Option<Repeated<L>>,
    pub after: Section<L>,
    /// Takes the tracks of the grid around this one instead.
    pub subgrid: Option<Rc<LineNames>>,
}

/// Names that a subgrid adds to its lines, as they were written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineNames(pub Vec<NamePart>);

#[derive(Clone, Debug, PartialEq)]
pub enum NamePart {
    Line(Names),
    /// So many times the same lines, or as many as are left.
    Repeat(Option<usize>, Vec<Names>),
}

impl LineNames {
    /// How many lines have names if those that fill up are there `fills` times.
    fn count(&self, fills: usize) -> usize {
        let lines = |part: &NamePart| match part {
            NamePart::Line(_) => 1,
            NamePart::Repeat(times, lines) => times.unwrap_or(fills).saturating_mul(lines.len()),
        };
        self.0.iter().map(lines).fold(0, usize::saturating_add)
    }

    /// How many tracks an item takes that does not say so itself.
    pub fn tracks(&self) -> usize {
        self.count(1).saturating_sub(1).clamp(1, MAX_TRACKS)
    }

    /// The names of this many lines.
    pub fn expand(&self, count: usize) -> Vec<Names> {
        let filling = self.count(1) - self.count(0);
        let fills = count.saturating_sub(self.count(0)).checked_div(filling).unwrap_or(0);
        let mut all = Vec::with_capacity(count);
        for part in &self.0 {
            let (times, lines) = match part {
                NamePart::Line(names) => (1, std::slice::from_ref(names)),
                NamePart::Repeat(times, lines) => (times.unwrap_or(fills), lines.as_slice()),
            };
            let left = count - all.len();
            all.extend(lines.iter().cycle().take(left.min(times.saturating_mul(lines.len()))).cloned());
        }
        all.resize(count, Names::new());
        all
    }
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
        Self { before: Section::default(), repeated: None, after: Section::default(), subgrid: None }
    }
}

impl<L> Template<L> {
    pub fn map<T>(&self, f: &impl Fn(&L) -> T) -> Template<T> {
        let section = |section: &Section<L>| Section {
            tracks: section.tracks.iter().map(|track| track.map(f)).collect(),
            names: section.names.clone(),
            repeats: section.repeats.clone(),
        };
        Template {
            before: section(&self.before),
            repeated: self
                .repeated
                .as_ref()
                .map(|r| Repeated { section: section(&r.section), collapses: r.collapses }),
            after: section(&self.after),
            subgrid: self.subgrid.clone(),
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

/// Properties of grid containers and their items.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridStyle {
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
    let is_there = matches!(cursor.peek(), Some(Token::OpenSquare));
    let names = if is_there { one_line(cursor)? } else { Names::new() };
    cursor.skip_whitespace();
    Some(names)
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

/// `[a b]`, which may be empty but has to be there.
fn one_line(cursor: &mut Cursor) -> Option<Names> {
    let mut inner = *cursor;
    if !inner.eat(&Token::OpenSquare) {
        return None;
    }
    let mut block = inner.block(&Token::CloseSquare);
    *cursor = inner;
    let mut names = Names::new();
    block.skip_whitespace();
    while !block.is_empty() {
        names.push(custom_name(&mut block)?);
        block.skip_whitespace();
    }
    Some(names)
}

/// What comes after `subgrid`:
/// <https://drafts.csswg.org/css-grid-2/#typedef-line-name-list>
fn subgrid_names(cursor: &mut Cursor) -> Option<LineNames> {
    let mut all = LineNames::default();
    loop {
        cursor.skip_whitespace();
        if cursor.is_empty() || matches!(cursor.peek(), Some(Token::Delim('/'))) {
            return Some(all);
        }
        if let Some(names) = one_line(cursor) {
            all.0.push(NamePart::Line(names));
            continue;
        }
        match cursor.next() {
            Some(Token::Function(name)) if name.eq_ignore_ascii_case("repeat") => {}
            _ => return None,
        }
        let mut inner = cursor.block(&Token::CloseParen);
        inner.trim();
        let count =
            if word(&mut inner, "auto-fill") { None } else { Some(times(&mut inner)?.min(MAX_TRACKS)) };
        let fills = |part: &NamePart| matches!(part, NamePart::Repeat(None, _));
        inner.skip_whitespace();
        if !inner.eat(&Token::Comma) || (count.is_none() && all.0.iter().any(fills)) {
            return None;
        }
        let mut lines = Vec::new();
        inner.skip_whitespace();
        while !inner.is_empty() {
            lines.push(one_line(&mut inner)?);
            inner.skip_whitespace();
        }
        if lines.is_empty() {
            return None;
        }
        all.0.push(NamePart::Repeat(count, lines));
    }
}

/// `none`, or tracks with named lines between them.
pub fn template(cursor: &mut Cursor) -> Option<Template<Length>> {
    cursor.skip_whitespace();
    let mut template = Template::default();
    if word(cursor, "none") {
        cursor.skip_whitespace();
        return Some(template);
    }
    if word(cursor, "subgrid") {
        template.subgrid = Some(subgrid_names(cursor)?.into());
        return Some(template);
    }
    let mut count = 0;
    loop {
        let names = line_names(cursor)?;
        let section = if template.repeated.is_some() { &mut template.after } else { &mut template.before };
        section.name(&names);
        if cursor.is_empty() || matches!(cursor.peek(), Some(Token::Delim('/'))) {
            break;
        }
        count += 1;
        if let Some(track) = track(cursor) {
            section.push(track);
            continue;
        }
        match cursor.next() {
            Some(Token::Function(name)) if name.eq_ignore_ascii_case("repeat") => {}
            _ => return None,
        }
        let mut inner = cursor.block(&Token::CloseParen);
        inner.trim();
        let count = if word(&mut inner, "auto-fill") {
            Err(false)
        } else if word(&mut inner, "auto-fit") {
            Err(true)
        } else {
            Ok(times(&mut inner)?)
        };
        inner.skip_whitespace();
        if !inner.eat(&Token::Comma) {
            return None;
        }
        let repeated = simple_tracks(&mut inner)?;
        match count {
            Ok(times) => section.repeat(&repeated, times),
            Err(_) if template.repeated.is_some() => return None,
            Err(collapses) => template.repeated = Some(Repeated { section: repeated, collapses }),
        }
    }
    if let Some(repeated) = &template.repeated {
        // How often it fits must not depend on the content.
        let mut all =
            [&template.before, &repeated.section, &template.after].into_iter().flat_map(|s| &s.tracks);
        if !all.all(Track::is_fixed) {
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
    let mut columns = Template::default();
    if slash {
        cursor.trim();
        columns = template(&mut cursor)?;
        if !cursor.is_empty() {
            return None;
        }
    }
    if !parts.tokens().iter().any(|t| matches!(t, Token::String(_))) {
        let rows = template(&mut parts)?;
        return (slash && parts.is_empty()).then_some(Whole { rows, columns, areas: Areas::default() });
    }
    // Only plain tracks can go with areas.
    let has_tracks = !columns.before.tracks.is_empty() && columns.before.repeats.is_empty();
    if columns.repeated.is_some() || (slash && !has_tracks) {
        return None;
    }
    let mut reader = AreaReader { areas: Areas::default() };
    let mut rows = Template::default();
    while !parts.is_empty() {
        rows.before.name(&line_names(&mut parts)?);
        let Some(Token::String(row)) = parts.next() else { return None };
        reader.row(row)?;
        parts.skip_whitespace();
        rows.before.push(track(&mut parts).unwrap_or(Track::AUTO));
        rows.before.name(&line_names(&mut parts)?);
    }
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

/// An integer, and whether it came out of `calc()` and the like, which are
/// rounded.
fn whole_number(cursor: &mut Cursor) -> Option<(f32, bool)> {
    let mut ahead = *cursor;
    let is_math = !matches!(ahead.peek()?, Token::Number(_));
    let number = number(&mut ahead)?;
    let whole = if is_math { (number + 0.5).floor() } else { number };
    (whole.fract() == 0.0).then(|| *cursor = ahead)?;
    Some((whole, is_math))
}

/// How often something is repeated.
fn times(cursor: &mut Cursor) -> Option<usize> {
    let (times, is_math) = whole_number(cursor)?;
    (times >= 1.0 || is_math).then_some(times.max(1.0) as usize)
}

/// <https://drafts.csswg.org/css-grid/#typedef-grid-row-start-grid-line>
pub fn grid_line(cursor: &mut Cursor) -> Option<GridLine> {
    let (mut span, mut number, mut name) = (false, None, None);
    let mut empty = true;
    let mut is_exact = true;
    // `span` can stand before or after the others, but not between them.
    let mut is_over = false;
    loop {
        cursor.skip_whitespace();
        if empty && word(cursor, "auto") {
            cursor.skip_whitespace();
            return Some(GridLine::Auto);
        }
        if is_over {
            break;
        }
        if !span && word(cursor, "span") {
            span = true;
            is_over = !empty;
        } else if number.is_none()
            && let Some((n, is_math)) = whole_number(cursor)
        {
            number = Some(Some(n).filter(|n| *n != 0.0 || is_math)?);
            is_exact = !is_math;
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
        (true, Some(n), _) if n < 0.0 && is_exact => None,
        (true, n, name) => Some(GridLine::Span(n.unwrap_or(1.0).clamp(1.0, limit) as u16, name)),
        (false, None, Some(name)) => Some(GridLine::Name(name)),
        (false, Some(n), name) => Some(GridLine::Line(n.clamp(-limit, limit) as i32, name)),
    }
}

/// The lines of `grid-area` and its parts, in the order `/` separates them. A
/// missing one is the same name as the one it belongs to, or `auto`.
pub fn grid_lines(cursor: Cursor, count: usize) -> Option<Vec<GridLine>> {
    let mut lines: Vec<GridLine> = Vec::new();
    let mut rest = cursor;
    loop {
        let mut part = rest.take_until(|t| *t == Token::Delim('/'));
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
