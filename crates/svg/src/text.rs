//! Text: <https://svgwg.org/svg2-draft/text.html>

use crate::matrix::{IDENTITY, Matrix, multiply, place, rotation, transform_path, translation};
use crate::measure::{Area, Track, transform_area};
use crate::paint::{MAX_DEPTH, Painter, Paints, Part, order, stroke_shape};
use crate::path::parse_path;
use crate::scene::{Highlights, Scene, View, href, is_wanted};
use crate::shapes;
use spook_css::inline::{Baseline, Shift};
use spook_css::svg::{SvgProperty as P, numbers};
use spook_css::writing::WritingMode;
use spook_css::{Color, ComputedStyle, Display, StyleMap, UnicodeBidi};
use spook_dom::{Element, NodeId};
use spook_graphics::{Brush, DisplayItem};
use spook_text::{Cluster, FontMetrics, Fonts, GlyphRun, OutlineCommand, ShapedText, TextShaper};
use std::f32::consts::FRAC_PI_2;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// More are not drawn.
const MAX_LETTERS: usize = 100_000;

/// Origins stay in logical order even for RTL pieces. Seek to the first
/// intersecting range, then search only the remaining suffix for each edge.
/// Collapsed whitespace can make disjoint DOM ranges touch on screen.
fn covered_spans<T>(
    group: &[T],
    ranges: &[Range<u32>],
    unit: impl Fn(&T) -> usize,
    mut emit: impl FnMut(Range<usize>),
) {
    let Some(first) = group.first() else { return };
    let low = unit(first);
    let high = unit(&group[group.len() - 1]);
    let start = ranges.partition_point(|r| r.end as usize <= low);
    let mut span = 0usize..0;
    for range in &ranges[start..] {
        if range.start as usize > high {
            break;
        }
        let from = span.end + group[span.end..].partition_point(|v| unit(v) < range.start as usize);
        let to = from + group[from..].partition_point(|v| unit(v) < range.end as usize);
        if from == to {
            continue;
        }
        if from != span.end {
            if !span.is_empty() {
                emit(span);
            }
            span = from..to;
        } else {
            span.end = to;
        }
    }
    if !span.is_empty() {
        emit(span);
    }
}

#[test]
fn sparse_layers_seek_to_their_ranges_on_a_long_label() {
    let origins: Vec<usize> = (0..65_536).map(|i| i * 2).collect();
    let probes = std::cell::Cell::new(0usize);
    let unit = |at: &usize| {
        probes.set(probes.get() + 1);
        *at
    };
    let ranges: Vec<_> = (0..2048u32).map(|i| 64 * i + 1..64 * i + 7).collect();
    let mut spans = Vec::new();
    covered_spans(&origins, &ranges, unit, |span| spans.push(span));
    assert_eq!(spans.len(), ranges.len());
    for (i, span) in spans.iter().enumerate() {
        assert_eq!(*span, 32 * i + 1..32 * i + 4);
    }
    // The same coverage split across layers must not scan the label per layer.
    probes.set(0);
    let mut separate = Vec::new();
    for range in &ranges {
        covered_spans(&origins, std::slice::from_ref(range), unit, |span| separate.push(span));
    }
    assert_eq!(separate, spans);
    assert!(probes.get() <= 48 * ranges.len(), "{} origin probes", probes.get());
    let mut joined = Vec::new();
    covered_spans(&[3, 4, 10, 11], &[0..1, 3..5, 7..9, 10..11], unit, |span| joined.push(span));
    assert_eq!(joined, vec![0..3]);
}

/// Where the glyphs of a letter are in its piece. Letters that share a glyph
/// have the same place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    /// The first of the letters that share it, and what comes after the last.
    pub first: usize,
    pub end: usize,
    pub left: f32,
    pub right: f32,
    /// Whether it stands upright in a vertical line.
    pub upright: bool,
    /// Offset in the transformed text before cutting it into pieces.
    byte: u32,
}

/// Letters that are drawn together.
#[derive(Clone)]
pub struct Piece {
    /// The element that they are in.
    pub node: NodeId,
    pub style: Rc<ComputedStyle>,
    pub shaped: Arc<ShapedText>,
    pub metrics: FontMetrics,
    /// Which letters these are, counted from the start of the text.
    pub letters: Range<usize>,
    pub cells: Vec<Cell>,
    pub width: f32,
    /// Whether they run from right to left.
    pub rtl: bool,
    /// From the start of the baseline.
    pub matrix: Matrix,
    /// From there to where it would be without `dominant-baseline`.
    pub unshifted: [f32; 2],
    /// How far lines are turned.
    line: f32,
    /// How far it is along its line, and how much is free before it.
    along: f32,
    gap: f32,
}

impl Piece {
    /// The box around some letters, in the units of the text element.
    pub fn area(&self, letters: Range<usize>) -> Option<Area> {
        let start = letters.start.max(self.letters.start);
        let end = letters.end.min(self.letters.end);
        if start >= end {
            return None;
        }
        let cells = &self.cells[start - self.letters.start..end - self.letters.start];
        let edges = (f32::INFINITY, f32::NEG_INFINITY);
        let (from, to) =
            cells.iter().fold(edges, |(from, to), cell| (from.min(cell.left), to.max(cell.right)));
        let FontMetrics { ascent, descent, .. } = self.metrics;
        Some(transform_area(self.matrix, [from, -ascent, to - from, ascent + descent]))
    }

    /// The outlines of the letters, in units of the text element.
    pub fn outline(&self, scene: &Scene) -> Vec<OutlineCommand> {
        transform_path(self.matrix, &outlines(&self.shaped, self.style.font_size, scene.fonts))
    }

    /// How much space it takes along its line.
    fn length(&self) -> f32 {
        self.width * self.stretch()
    }

    /// How much wider the letters are than usual.
    pub fn stretch(&self) -> f32 {
        self.matrix[0].hypot(self.matrix[1])
    }

    /// The corners of the box around a letter.
    pub fn corners(&self, index: usize) -> [[f32; 2]; 4] {
        let Cell { left, right, .. } = self.cells[index - self.letters.start];
        let FontMetrics { ascent, descent, .. } = self.metrics;
        [[left, -ascent], [right, -ascent], [right, descent], [left, descent]].map(|p| place(self.matrix, p))
    }

    /// Where a letter starts and ends, and how far it is turned.
    pub fn letter(&self, index: usize) -> ([f32; 2], [f32; 2], f32) {
        let cell = self.cells[index - self.letters.start];
        let at = |along: f32| {
            let [x, y] = place(self.matrix, [along, 0.0]);
            [x + self.unshifted[0], y + self.unshifted[1]]
        };
        let turned = self.matrix[1].atan2(self.matrix[0]);
        let turned = if cell.upright { turned - FRAC_PI_2 } else { turned };
        let [start, end] = if self.rtl { [cell.right, cell.left] } else { [cell.left, cell.right] };
        (at(start), at(end), turned)
    }
}

/// All letters of a `<text>` element.
#[derive(Clone, Default)]
pub struct TextLayout {
    pub pieces: Vec<Piece>,
    /// The letters of each element.
    pub ranges: Vec<(NodeId, Range<usize>)>,
    /// How many UTF-16 units there are before each letter, and in total.
    pub units: Vec<usize>,
    /// The text node that each letter is from, and where it is there in UTF-16
    /// units.
    pub origins: Vec<(NodeId, usize)>,
}

impl TextLayout {
    pub fn letters(&self, node: NodeId) -> Option<Range<usize>> {
        self.ranges.iter().find(|range| range.0 == node).map(|range| range.1.clone())
    }

    /// The box around the letters of an element.
    pub fn bounds(&self, node: NodeId) -> Option<Area> {
        let letters = self.letters(node)?;
        let areas = self.pieces.iter().filter_map(|piece| piece.area(letters.clone()));
        areas.fold(None, |a, b| crate::union(a, Some(b)))
    }

    /// The element under a point.
    pub fn at(&self, point: [f32; 2]) -> Option<&Piece> {
        self.pieces.iter().rev().find(|piece| {
            let Some([x, y]) = crate::clip::into(piece.matrix, point) else { return false };
            x >= 0.0 && x < piece.width && y >= -piece.metrics.ascent && y < piece.metrics.descent
        })
    }
}

struct Letter {
    letter: char,
    origin: (NodeId, usize),
    /// Which of the sources this is from.
    source: usize,
    x: Option<f32>,
    y: Option<f32>,
    dx: f32,
    dy: f32,
    rotate: Option<f32>,
}

struct Source {
    node: NodeId,
    style: Rc<ComputedStyle>,
    /// Which of the paths this is on.
    path: Option<usize>,
    /// How far this is above the usual baseline.
    shift: f32,
}

/// A path that text is on.
struct Line {
    track: Track,
    start: f32,
    letters: Range<usize>,
}

/// Letters that have to be as long as an attribute says.
struct Fitted {
    letters: Range<usize>,
    length: f32,
    stretches: bool,
}

struct Reader<'a, 's> {
    scene: &'s Scene<'a>,
    styles: &'s StyleMap,
    viewport: [f32; 2],
    letters: Vec<Letter>,
    sources: Vec<Source>,
    lines: Vec<Line>,
    fitted: Vec<Fitted>,
    ranges: Vec<(NodeId, Range<usize>)>,
    /// The levels of the letters, if any run from right to left.
    levels: Vec<u8>,
    /// Whether the last letter was a space that others go into.
    after_space: bool,
    /// How many elements are around the next one.
    depth: usize,
}

impl Reader<'_, '_> {
    fn element(&mut self, node: NodeId, path: Option<usize>, shift: f32) {
        let scene = self.scene;
        let Some(element) = scene.svg(node) else { return };
        let Some(style) = self.styles.get(&node).filter(|style| style.display != Display::None) else {
            return;
        };
        let start = self.letters.len();
        let mut path = path;
        if element.name == "textPath" {
            let Some(line) = self.line(node, element, style) else { return };
            self.lines.push(line);
            path = Some(self.lines.len() - 1);
        }
        // Lines and their direction are those of the whole text.
        let first = self.sources.first().map(|first| first.style.writing);
        let shift = if first.is_some() { shift + raised(style) } else { 0.0 };
        let mut own = style.clone();
        if let Some(writing) = first.filter(|writing| *writing != own.writing) {
            Rc::make_mut(&mut own).writing = writing;
        }
        let source = self.sources.len();
        self.sources.push(Source { node, style: own, path, shift });
        for child in scene.document.children(node) {
            if let Some(text) = scene.document.text(child) {
                self.text(child, text, style, source);
            } else if scene.svg(child).is_some_and(|inner| match inner.name.as_str() {
                "tspan" | "a" => is_wanted(inner),
                "textPath" => path.is_none() && element.name != "tspan" && is_wanted(inner),
                _ => false,
            }) && self.depth < MAX_DEPTH
            {
                self.depth += 1;
                self.element(child, path, shift);
                self.depth -= 1;
            }
        }
        let end = self.letters.len();
        if let Some(line) = path.and_then(|path| self.lines.get_mut(path))
            && element.name == "textPath"
        {
            line.letters = start..end;
        }
        self.ranges.push((node, start..end));
        self.positions(element, style, start);
        if element.name != "a"
            && let Some(length) = scene.length(element, style, "textLength", self.viewport[0])
            && length >= 0.0
        {
            let stretches =
                element.shown_attr("lengthAdjust").is_some_and(|value| value == "spacingAndGlyphs");
            self.fitted.push(Fitted { letters: start..end, length, stretches });
        }
    }

    fn text(&mut self, node: NodeId, text: &str, style: &ComputedStyle, source: usize) {
        let collapses = style.white_space.collapses_spaces();
        let mut next = 0;
        for letter in text.chars() {
            if self.letters.len() >= MAX_LETTERS {
                return;
            }
            let origin = (node, next);
            next += letter.len_utf16();
            let letter = if matches!(letter, '\n' | '\t' | '\r') { ' ' } else { letter };
            if collapses && letter == ' ' && self.after_space {
                continue;
            }
            self.after_space = collapses && letter == ' ';
            self.letters.push(Letter {
                letter,
                origin,
                source,
                x: None,
                y: None,
                dx: 0.0,
                dy: 0.0,
                rotate: None,
            });
        }
    }

    /// Reads the lists of positions of an element. Those of elements inside
    /// of it are there already, and win.
    fn positions(&mut self, element: &Element, style: &ComputedStyle, start: usize) {
        let vertical = self.sources.first().is_some_and(|first| turn(&first.style) != 0.0);
        if element.name == "a" || element.name == "textPath" {
            return;
        }
        let scene = self.scene;
        let [width, height] = self.viewport;
        let list = |name: &str, basis: f32| -> Vec<f32> {
            let list = element.shown_attr(name).unwrap_or("");
            let parts = list.split(|c: char| c.is_ascii_whitespace() || c == ',').filter(|p| !p.is_empty());
            parts.map_while(|part| scene.parse_length(part, style, basis)).collect()
        };
        let letters = &mut self.letters[start..];
        // On a path only the place along the line counts.
        let is_on_path = |letter: &Letter| self.sources[letter.source].path.is_some();
        for (letter, x) in letters.iter_mut().zip(list("x", width)) {
            if !is_on_path(letter) || !vertical {
                letter.x.get_or_insert(x);
            }
        }
        for (letter, y) in letters.iter_mut().zip(list("y", height)) {
            if !is_on_path(letter) || vertical {
                letter.y.get_or_insert(y);
            }
        }
        for (letter, dx) in letters.iter_mut().zip(list("dx", width)) {
            letter.dx = if letter.dx == 0.0 { dx } else { letter.dx };
        }
        for (letter, dy) in letters.iter_mut().zip(list("dy", height)) {
            letter.dy = if letter.dy == 0.0 { dy } else { letter.dy };
        }
        let turns = element.shown_attr("rotate").and_then(numbers).unwrap_or_default();
        if let Some(last) = turns.last() {
            for (index, letter) in letters.iter_mut().enumerate() {
                letter.rotate.get_or_insert(*turns.get(index).unwrap_or(last));
            }
        }
    }

    fn line(&self, node: NodeId, element: &Element, style: &ComputedStyle) -> Option<Line> {
        let scene = self.scene;
        let own = element.shown_attr("path").map(parse_path).filter(|path| !path.is_empty());
        let (path, stretch) = match own {
            Some(path) => (path, 1.0),
            None => {
                let target = scene.target(node, href(element)?)?;
                let (shape, own) = (scene.svg(target)?, scene.styles.get(&target)?);
                let mut path = shapes::outline(scene, shape, own, self.viewport)?;
                let view = View { matrix: IDENTITY, viewport: self.viewport, styles: scene.styles };
                if let Some(matrix) = scene.transform(target, own, view) {
                    path = transform_path(matrix, &path);
                }
                let stretch = scene.stretch_of(shape, || Track::new(&path).length());
                (path, stretch)
            }
        };
        let path = if element.shown_attr("side") == Some("right") { reversed(&path) } else { path };
        let track = Track::new(&path);
        let offset = element.shown_attr("startOffset").unwrap_or("0");
        let factor = if offset.trim_end().ends_with('%') { 1.0 } else { stretch };
        let start = scene.parse_length(offset, style, track.length()).unwrap_or(0.0) * factor;
        Some(Line { track, start, letters: 0..0 })
    }
}

/// How far an element moves its text up from where it would be.
fn raised(style: &ComputedStyle) -> f32 {
    match &style.vertical_align.shift {
        Shift::Sub => -style.font_size * 0.2,
        Shift::Super => style.font_size * 0.4,
        Shift::By(length) => length.resolve(style.font_size),
        _ => 0.0,
    }
}

/// How far the baseline that text is aligned to is above the usual one.
fn baseline(style: &ComputedStyle, metrics: &FontMetrics) -> f32 {
    let line = match style.vertical_align.line {
        Baseline::Own => Baseline::named(style.svg.word(P::DominantBaseline)),
        line => line,
    };
    if style.font().vertical.is_some() {
        // Letters are aligned at their middle here.
        return match line {
            Baseline::Own | Baseline::Central | Baseline::Halfway => 0.0,
            Baseline::Alphabetic => -metrics.sunk,
            Baseline::Middle => metrics.x_height / 2.0 - metrics.sunk,
            Baseline::Hanging => (metrics.ascent + metrics.sunk) * 0.8 - metrics.sunk,
            Baseline::Mathematical => (metrics.ascent + metrics.sunk) / 2.0 - metrics.sunk,
            Baseline::TextTop => metrics.ascent,
            Baseline::TextBottom | Baseline::Ideographic => -metrics.descent,
        };
    }
    match line {
        Baseline::Middle => metrics.x_height / 2.0,
        Baseline::Central => (metrics.ascent - metrics.descent) / 2.0,
        Baseline::Hanging => metrics.ascent * 0.8,
        Baseline::Mathematical => metrics.ascent / 2.0,
        Baseline::TextTop => metrics.ascent,
        Baseline::TextBottom | Baseline::Ideographic => -metrics.descent,
        Baseline::Own | Baseline::Alphabetic | Baseline::Halfway => 0.0,
    }
}

fn reversed(path: &[OutlineCommand]) -> Vec<OutlineCommand> {
    let mut out: Vec<OutlineCommand> = Vec::new();
    let (mut at, mut start) = ([0.0; 2], [0.0; 2]);
    // Built from the end, each step before the one that follows it.
    let mut steps = Vec::new();
    for command in path {
        let from = at;
        match *command {
            OutlineCommand::Move(to) => (at, start) = (to, to),
            OutlineCommand::Line(to) => at = to,
            OutlineCommand::Quad(_, to) | OutlineCommand::Cubic(_, _, to) => at = to,
            OutlineCommand::Close => at = start,
        }
        steps.push((from, *command, at));
    }
    for (from, command, to) in steps.into_iter().rev() {
        if out.is_empty() {
            out.push(OutlineCommand::Move(to));
        }
        out.push(match command {
            OutlineCommand::Move(_) => OutlineCommand::Move(from),
            OutlineCommand::Line(_) | OutlineCommand::Close => OutlineCommand::Line(from),
            OutlineCommand::Quad(a, _) => OutlineCommand::Quad(a, from),
            OutlineCommand::Cubic(a, b, _) => OutlineCommand::Cubic(b, a, from),
        });
    }
    if matches!(out.last(), Some(OutlineCommand::Move(_))) {
        out.pop();
    }
    out
}

impl Scene<'_> {
    /// Where the letters of the `<text>` element are that this one is or that
    /// it is in.
    pub fn text_layout(&self, node: NodeId, view: View) -> Option<TextLayout> {
        let is_root = |node: &NodeId| self.svg(*node).is_some_and(|element| element.name == "text");
        let root = std::iter::once(node).chain(self.document.ancestors(node)).find(is_root)?;
        let mut reader = Reader {
            scene: self,
            styles: view.styles,
            viewport: view.viewport,
            letters: Vec::new(),
            sources: Vec::new(),
            lines: Vec::new(),
            fitted: Vec::new(),
            ranges: Vec::new(),
            levels: Vec::new(),
            after_space: true,
            depth: 0,
        };
        reader.element(root, None, 0.0);
        if reader.after_space && !reader.letters.is_empty() {
            // Neither does one at the end count.
            reader.letters.pop();
            let end = reader.letters.len();
            let ranges = reader.ranges.iter_mut().map(|range| &mut range.1);
            let ranges = ranges.chain(reader.fitted.iter_mut().map(|fitted| &mut fitted.letters));
            for range in ranges.chain(reader.lines.iter_mut().map(|line| &mut line.letters)) {
                *range = range.start.min(end)..range.end.min(end);
            }
        }
        Some(reader.layout())
    }
}

/// How far lines are turned.
fn turn(style: &ComputedStyle) -> f32 {
    match style.writing {
        WritingMode::HorizontalTb => 0.0,
        WritingMode::SidewaysLr => -FRAC_PI_2,
        WritingMode::VerticalRl | WritingMode::VerticalLr | WritingMode::SidewaysRl => FRAC_PI_2,
    }
}

impl Reader<'_, '_> {
    fn source(&self, letter: usize) -> &Source {
        &self.sources[self.letters[letter].source]
    }

    fn level(&self, letter: usize) -> u8 {
        self.levels.get(letter).copied().unwrap_or(0)
    }

    /// The levels of all letters: <https://www.unicode.org/reports/tr9/>
    fn find_levels(&mut self) {
        let Some(first) = self.sources.first().map(|source| source.style.clone()) else { return };
        let forced = |letter: &Letter| {
            let style = &self.sources[letter.source].style;
            matches!(style.unicode_bidi, UnicodeBidi::Override | UnicodeBidi::IsolateOverride)
                .then_some(style.rtl)
        };
        let text = || self.letters.iter().map(|letter| letter.letter);
        let is_mixed = first.rtl
            || self.letters.iter().any(|letter| forced(letter) == Some(true))
            || text().any(|c| c >= '\u{590}') && spook_layout::is_mixed(&text().collect::<String>());
        if is_mixed {
            let letters = self.letters.iter().map(|letter| (letter.letter, forced(letter)));
            self.levels = spook_layout::letter_levels(letters, first.rtl);
            // Without a change of direction, nothing splits words.
            if let Some(first) = self.levels.first().map(|level| level % 2)
                && self.levels.iter().all(|level| level % 2 == first)
            {
                self.levels.fill(first);
            }
        }
    }

    /// Whether a letter has a place of its own.
    fn is_placed(&self, index: usize) -> bool {
        self.letters[index].x.is_some() || self.letters[index].y.is_some()
    }

    fn layout(mut self) -> TextLayout {
        self.find_levels();
        let mut pieces = Vec::new();
        // Places of marks do not count, only that of the letter below them:
        // <https://svgwg.org/svg2-draft/text.html#TextLayoutAlgorithm>
        let text: String = self.letters.iter().map(|letter| letter.letter).collect();
        let mut starts = vec![false; self.letters.len()];
        let mut at = 0;
        for cluster in text.graphemes(true) {
            starts[at] = true;
            at += cluster.chars().count();
        }
        for (letter, _) in self.letters.iter_mut().zip(&starts).filter(|(_, starts)| !**starts) {
            (letter.x, letter.y) = (None, None);
        }
        let mut start = 0;
        for index in 1..=self.letters.len() {
            let breaks = index == self.letters.len()
                || self.letters[index].source != self.letters[index - 1].source
                || self.level(index) != self.level(index - 1)
                || self.is_placed(index);
            if breaks {
                self.shape(start..index, &starts, &mut pieces);
                start = index;
            }
        }
        let chunks = self.chunks(&pieces);
        // The pieces of each chunk from left to right.
        let mut order: Vec<usize> = (0..pieces.len()).collect();
        if !self.levels.is_empty() {
            for chunk in &chunks {
                let levels: Vec<u8> =
                    pieces[chunk.clone()].iter().map(|piece| self.level(piece.letters.start)).collect();
                let visual = spook_layout::visual_order(&levels);
                order.splice(chunk.clone(), visual.into_iter().map(|index| chunk.start + index));
            }
        }
        self.fit(&mut pieces, &order);
        self.place(&mut pieces, &chunks, &order);
        let mut units = vec![0];
        for letter in &self.letters {
            units.push(units[units.len() - 1] + letter.letter.len_utf16());
        }
        let origins = self.letters.iter().map(|letter| letter.origin).collect();
        TextLayout { pieces, ranges: std::mem::take(&mut self.ranges), units, origins }
    }

    /// Pieces that start at the same place, and that `text-anchor` moves
    /// together.
    fn chunks(&self, pieces: &[Piece]) -> Vec<Range<usize>> {
        let mut chunks = Vec::new();
        let mut start = 0;
        for index in 1..=pieces.len() {
            let breaks = pieces.get(index).is_none_or(|piece| {
                let (first, last) = (piece.letters.start, pieces[index - 1].letters.start);
                self.is_placed(first) || self.source(first).path != self.source(last).path
            });
            if breaks && start < index {
                chunks.push(start..index);
                start = index;
            }
        }
        chunks
    }

    /// Whether a letter is not just next to the one before it.
    fn stands_apart(&self, index: usize, last: usize) -> bool {
        let letter = &self.letters[index];
        let moves = |letter: &Letter| letter.dx != 0.0 || letter.dy != 0.0;
        self.letters[last + 1..=index].iter().any(moves)
            || letter.rotate.unwrap_or(0.0) != 0.0
            || self.letters[last].rotate.unwrap_or(0.0) != 0.0
            || self.source(index).path.is_some()
            || self.fitted.iter().any(|fitted| !fitted.stretches && fitted.letters.contains(&index))
    }

    /// Shapes letters of the same element and direction, and cuts them where
    /// some of them are moved. `whole` is whether each letter is not a mark on
    /// the one before it.
    fn shape(&self, letters: Range<usize>, whole: &[bool], pieces: &mut Vec<Piece>) {
        let source = self.source(letters.start);
        let style = source.style.clone();
        let (font, fonts) = (style.font(), self.scene.fonts);
        let mut text = String::new();
        let mut starts = Vec::with_capacity(letters.len() + 1);
        for index in letters.clone() {
            let follows = index > 0 && self.letters[index - 1].letter.is_alphanumeric();
            starts.push(text.len());
            spook_layout::push_transformed(
                &mut text,
                self.letters[index].letter,
                style.text.transform,
                follows,
            );
        }
        let rtl = self.level(letters.start) % 2 == 1;
        let clustered = fonts.clusters(&font, &text, (!self.levels.is_empty()).then_some(rtl));
        let (shaped, origins) = &*clustered;
        // Where each cluster is, in the order of the text.
        let mut clusters: Vec<Cluster> = Vec::new();
        for origin in origins {
            if clusters.last().is_none_or(|last| last.start != origin.start) {
                clusters.push(*origin);
            }
        }
        if rtl {
            clusters.reverse();
        }
        let letter_of = |at: usize| starts.partition_point(|start| *start <= at).max(1) - 1 + letters.start;
        let mut groups: Vec<Cell> = Vec::with_capacity(clusters.len());
        for (index, cluster) in clusters.iter().enumerate() {
            let first = if index == 0 { letters.start } else { letter_of(cluster.start) };
            let end = clusters.get(index + 1).map_or(letters.end, |next| letter_of(next.start));
            let Cluster { left, right, upright, .. } = *cluster;
            match groups.last_mut() {
                // One of several for the same letter, or a mark from another font.
                Some(last) if first == end || last.first == first || !whole[first] => {
                    last.end = last.end.max(end);
                    (last.left, last.right) = (last.left.min(left), last.right.max(right));
                }
                _ => groups.push(Cell { first, end, left, right, upright, byte: 0 }),
            }
        }
        let mut cells: Vec<Cell> = Vec::with_capacity(letters.len());
        groups.iter().for_each(|cell| cells.extend((cell.first..cell.end).map(|_| *cell)));
        let none =
            Cell { first: letters.start, end: letters.end, left: 0.0, right: 0.0, upright: false, byte: 0 };
        cells.resize(letters.len(), none);
        for (cell, &start) in cells.iter_mut().zip(&starts) {
            cell.byte = start as u32;
        }
        let new = |letters: Range<usize>, cells: Vec<Cell>, shaped: Arc<ShapedText>| Piece {
            node: source.node,
            metrics: fonts.exact_metrics(&font),
            style: style.clone(),
            width: shaped.width,
            shaped,
            letters,
            cells,
            rtl,
            matrix: IDENTITY,
            unshifted: [0.0; 2],
            line: if source.path.is_some() { 0.0 } else { turn(&style) },
            along: 0.0,
            gap: 0.0,
        };
        let mut cuts = Vec::new();
        for pair in cells.chunk_by(|a, b| a.first == b.first).collect::<Vec<_>>().windows(2) {
            if self.stands_apart(pair[1][0].first, pair[0][0].first) {
                cuts.push(pair[1][0].first);
            }
        }
        if cuts.is_empty() {
            pieces.push(new(letters, cells, shaped.clone()));
            return;
        }
        cuts.push(letters.end);
        let mut start = letters.start;
        for end in cuts {
            let mut own = cells[start - letters.start..end - letters.start].to_vec();
            let left = own.iter().map(|cell| cell.left).fold(f32::INFINITY, f32::min);
            let right = own.iter().map(|cell| cell.right).fold(f32::NEG_INFINITY, f32::max);
            for cell in &mut own {
                (cell.left, cell.right) = (cell.left - left, cell.right - left);
            }
            let range =
                starts[start - letters.start]..starts.get(end - letters.start).copied().unwrap_or(text.len());
            let part = part(shaped, origins, range, [left, right]);
            pieces.push(new(start..end, own, part.into()));
            start = end;
        }
    }

    /// Applies `textLength`. `order` is that of the pieces from left to right.
    fn fit(&self, pieces: &mut [Piece], order: &[usize]) {
        for (index, Fitted { letters, length, stretches }) in self.fitted.iter().enumerate() {
            let inside: Vec<usize> =
                order.iter().copied().filter(|n| letters.contains(&pieces[*n].letters.start)).collect();
            let gaps: f32 = letters.clone().skip(1).map(|index| self.letters[index].dx).sum::<f32>()
                + inside.iter().skip(1).map(|n| pieces[*n].gap).sum::<f32>();
            let width: f32 = inside.iter().map(|n| pieces[*n].length()).sum();
            // What has a length of its own is moved as a whole.
            let is_within = |other: &Fitted, n: usize| other.letters.contains(&pieces[n].letters.start);
            let inner = &self.fitted[..index];
            let units: Vec<usize> = (0..inside.len())
                .filter(|at| {
                    let is_joined = |other: &Fitted| {
                        is_within(other, inside[*at]) && *at > 0 && is_within(other, inside[at - 1])
                    };
                    !inner.iter().any(|other| other.letters.start >= letters.start && is_joined(other))
                })
                .map(|at| inside[at])
                .collect();
            if units.len() < 2 && !stretches || width <= 0.0 {
                continue;
            }
            if *stretches {
                let scale = ((length - gaps) / width).max(0.0);
                inside.iter().for_each(|n| pieces[*n].matrix[0] *= scale);
            } else {
                let each = (length - width - gaps) / (units.len() - 1) as f32;
                units.iter().skip(1).for_each(|n| pieces[*n].gap += each);
            }
        }
    }

    fn place(&self, pieces: &mut Vec<Piece>, chunks: &[Range<usize>], order: &[usize]) {
        let mut at = [0.0; 2];
        let mut path = None;
        // Text on a path only has the shift across it.
        let mut hidden = Vec::new();
        for chunk in chunks {
            let start = pieces[chunk.start].letters.start;
            let source = self.source(start);
            if source.path != path {
                if let Some((end, _)) = path.map(|p: usize| &self.lines[p]).and_then(|line| {
                    source.path.is_none().then(|| line.track.at(line.track.length())).flatten()
                }) {
                    at = end;
                }
                if source.path.is_some() {
                    at = [0.0; 2];
                }
                path = source.path;
            }
            at = [self.letters[start].x.unwrap_or(at[0]), self.letters[start].y.unwrap_or(at[1])];
            // Where each would be if nothing moved it.
            let line = pieces[chunk.start].line;
            let first = &self.letters[start];
            let is_set = if line == 0.0 { first.x.is_some() } else { first.y.is_some() };
            // What `textLength` adds before it does not move it then.
            let gap = pieces[order[chunk.start]].gap;
            let mut along = if is_set { -gap } else { 0.0 };
            let from = place(rotation(-line), [first.dx, first.dy])[0] + along + gap;
            for index in &order[chunk.clone()] {
                along += pieces[*index].gap;
                pieces[*index].along = along;
                along += pieces[*index].length();
            }
            let mut moved = [0.0; 2];
            let mut next = start;
            for piece in &mut pieces[chunk.clone()] {
                for letter in &self.letters[next..=piece.letters.start] {
                    moved = [moved[0] + letter.dx, moved[1] + letter.dy];
                }
                next = piece.letters.start + 1;
                let first = &self.letters[piece.letters.start];
                let source = &self.sources[first.source];
                let shift = baseline(&piece.style, &piece.metrics);
                let turned = rotation(piece.line);
                piece.unshifted = place(turned, [0.0, -shift]);
                let up = source.shift - shift;
                let [x, y] = place(rotation(line), [piece.along, 0.0]);
                let own = multiply(rotation(first.rotate.unwrap_or(0.0).to_radians()), piece.matrix);
                let own = multiply(turned, multiply(translation(0.0, -up), own));
                piece.matrix = multiply(translation(at[0] + moved[0] + x, at[1] + moved[1] + y), own);
                // What moves it along the line counts for where the line starts.
                piece.along += place(rotation(-line), moved)[0];
            }
            let end = pieces[chunk.end - 1].letters.end;
            for letter in &self.letters[next.min(end)..end] {
                moved = [moved[0] + letter.dx, moved[1] + letter.dy];
            }
            let [x, y] = place(rotation(line), [along, 0.0]);
            at = [at[0] + moved[0] + x, at[1] + moved[1] + y];
            anchor(&mut pieces[chunk.clone()], line, from);
        }
        for (index, piece) in pieces.iter_mut().enumerate() {
            let Some(line) = self.source(piece.letters.start).path else { continue };
            let line = &self.lines[line];
            let half = piece.length() / 2.0;
            let middle = line.start + piece.matrix[4] + half;
            if middle < 0.0 || middle > line.track.length() {
                hidden.push(index);
                continue;
            }
            let Some((point, angle)) = line.track.at(middle) else { continue };
            let [a, b, c, d, _, y] = piece.matrix;
            let along = multiply(translation(point[0], point[1]), rotation(angle));
            piece.matrix = multiply(along, [a, b, c, d, -half, y]);
            piece.unshifted = place(rotation(angle), piece.unshifted);
        }
        hidden.into_iter().rev().for_each(|index| _ = pieces.remove(index));
    }
}

/// The outlines of the letters of some text, which starts at the origin.
pub fn outlines(shaped: &ShapedText, font_size: f32, fonts: &Fonts) -> Vec<OutlineCommand> {
    let mut path = Vec::new();
    for run in &shaped.runs {
        let size = font_size * run.scale;
        for glyph in &run.glyphs {
            let outline = fonts.outline(run.face, glyph.id);
            let matrix = match run.upright {
                // Seen from the line, it lies on its left side.
                true => [0.0, -size, size, 0.0, glyph.x, glyph.y],
                false => [size, 0.0, 0.0, size, glyph.x, glyph.y],
            };
            path.extend(outline.iter().flat_map(|outline| transform_path(matrix, outline)));
        }
    }
    path
}

/// The glyphs for part of a text, which is between two places along the line.
fn part(shaped: &ShapedText, origins: &[Cluster], text: Range<usize>, [left, right]: [f32; 2]) -> ShapedText {
    let mut origins = origins.iter();
    let runs = shaped.runs.iter().filter_map(|run| {
        let mut glyphs = run.glyphs.clone();
        glyphs.retain(|_| origins.next().is_some_and(|origin| text.contains(&origin.start)));
        for glyph in &mut glyphs {
            glyph.x -= left;
            glyph.start -= text.start as u32;
        }
        (!glyphs.is_empty()).then_some(GlyphRun { glyphs, held: run.held.clone(), ..*run })
    });
    let runs = runs.collect();
    let letters = shaped.text.get(text).unwrap_or_default().into();
    ShapedText { text: letters, is_thin: shaped.is_thin, width: right - left, runs, ..ShapedText::default() }
}

/// Moves text that starts together to the place it has around its start, which
/// is this far along the line.
fn anchor(pieces: &mut [Piece], line: f32, from: f32) {
    let Some(style) = pieces.first().map(|first| first.style.clone()) else { return };
    let share = match (style.svg.word(P::TextAnchor), style.rtl) {
        ("middle", _) => 0.5,
        ("end", false) | ("start", true) => 1.0,
        _ => 0.0,
    };
    let ends = pieces.iter().flat_map(|piece| [piece.along, piece.along + piece.length()]);
    let (min, max) = ends.fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), x| (min.min(x), max.max(x)));
    let [x, y] = place(rotation(line), [min + (max - min) * share - from, 0.0]);
    for piece in pieces {
        piece.matrix[4] -= x;
        piece.matrix[5] -= y;
    }
}

impl Painter<'_, '_> {
    pub fn text(&mut self, node: NodeId, view: View, paints: Option<&Paints>) {
        let scene = self.scene;
        let Some(layout) = scene.text_layout(node, view) else { return };
        // Paint servers go by the box of all of the text.
        let area = || layout.bounds(node);
        let highlights = scene.host().highlights();
        // Elements in it that are seen through, from the outside in.
        let mut faded: Vec<NodeId> = Vec::new();
        for piece in layout.pieces.iter().filter(|piece| piece.style.visible) {
            let style = &piece.style;
            let around = std::iter::once(piece.node).chain(scene.document.ancestors(piece.node));
            let around = around.take_while(|around| *around != node);
            let opacity_of = |node: &NodeId| view.styles.get(node).map_or(1.0, |style| style.opacity);
            let mut own: Vec<NodeId> = around.filter(|around| opacity_of(around) < 1.0).collect();
            own.reverse();
            if own != faded {
                let same = own.iter().zip(&faded).take_while(|(a, b)| a == b).count();
                self.out.extend(faded[same..].iter().map(|_| DisplayItem::Pop));
                self.out.extend(own[same..].iter().map(|n| DisplayItem::PushOpacity(opacity_of(n))));
                faded = own;
            }
            let inks = highlights.and_then(|all| self.highlight(piece, &layout, all, view));
            let fill = self.brush(piece.node, style, P::Fill, &area, view, paints);
            let stroke = self.brush(piece.node, style, P::Stroke, &area, view, paints);
            let element = scene.svg(piece.node);
            let shape = element.and_then(|e| stroke_shape(scene, e, style, view.viewport, || 1.0));
            let stroke = stroke.zip(shape);
            let decorations = decorations(scene, piece, view.styles);
            for shadow in style.text_shadows.iter().flat_map(|list| list.iter()).rev() {
                let [x, y] = shadow.offset;
                let matrix = multiply(multiply(view.matrix, translation(x, y)), piece.matrix);
                self.out.push(DisplayItem::PushTransform(matrix));
                self.out.push(DisplayItem::Text {
                    shaped: piece.shaped.clone(),
                    origin: [0.0; 2],
                    size: style.font_size,
                    color: shadow.color.unwrap_or(style.color),
                    blur: Some(shadow.blur),
                });
                self.out.push(DisplayItem::Pop);
            }
            for line in decorations.iter().filter(|line| !line.goes_through) {
                self.decoration(line, &area, view, paints);
            }
            let is_plain = matches!(fill, Some(Brush::Color(_)));
            let needs_path = stroke.is_some() || inks.is_none() && fill.is_some() && !is_plain;
            let path: Option<Arc<[OutlineCommand]>> = needs_path.then(|| piece.outline(scene).into());
            for part in order(style) {
                if part == Part::Fill
                    && let Some(inks) = &inks
                {
                    self.highlighted_fill(piece, view, fill.as_ref(), inks);
                    continue;
                }
                match (part, &fill, &path) {
                    (Part::Fill, Some(Brush::Color(color)), _) => {
                        let matrix = multiply(view.matrix, piece.matrix);
                        self.out.push(DisplayItem::PushTransform(matrix));
                        self.out.push(DisplayItem::Text {
                            shaped: piece.shaped.clone(),
                            origin: [0.0; 2],
                            size: style.font_size,
                            color: *color,
                            blur: None,
                        });
                        self.out.push(DisplayItem::Pop);
                    }
                    (Part::Fill, Some(brush), Some(path)) => {
                        self.fill(path, false, Some(brush.clone()), view.matrix);
                    }
                    (Part::Stroke, _, Some(path)) => {
                        if let Some((brush, shape)) = stroke.clone() {
                            self.stroke(style, path, brush, shape, view.matrix);
                        }
                    }
                    _ => {}
                }
            }
            for line in decorations.iter().filter(|line| line.goes_through) {
                self.decoration(line, &area, view, paints);
            }
        }
        self.out.extend(faded.iter().map(|_| DisplayItem::Pop));
    }

    /// Keep the original positions and cluster membership, even in RTL text.
    /// Draw each glyph just once so transparent ink can replace an opaque fill.
    fn highlighted_fill(&mut self, piece: &Piece, view: View, fill: Option<&Brush>, inks: &[Option<Color>]) {
        let opacity = piece.style.svg.number(P::FillOpacity).unwrap_or(1.0);
        let ink = |byte: u32| {
            let absolute = piece.cells[0].byte + byte;
            let i = piece.cells.partition_point(|cell| cell.byte <= absolute).saturating_sub(1);
            inks[i]
        };
        for run in &piece.shaped.runs {
            for group in run.glyphs.chunk_by(|a, b| ink(a.start) == ink(b.start)) {
                let brush = match ink(group[0].start) {
                    Some(color) => crate::paint::faded(Brush::Color(color), opacity),
                    None => match fill {
                        Some(brush) => brush.clone(),
                        None => continue,
                    },
                };
                let shaped = ShapedText {
                    text: piece.shaped.text.clone(),
                    is_thin: piece.shaped.is_thin,
                    width: piece.shaped.width,
                    runs: vec![GlyphRun { glyphs: group.to_vec(), held: run.held.clone(), ..*run }],
                    ..Default::default()
                };
                let size = piece.style.font_size;
                if let Brush::Color(color) = brush {
                    if color.a != 0 {
                        self.out.push(DisplayItem::PushTransform(multiply(view.matrix, piece.matrix)));
                        self.out.push(DisplayItem::Text {
                            shaped: shaped.into(),
                            origin: [0.0; 2],
                            size,
                            color,
                            blur: None,
                        });
                        self.out.push(DisplayItem::Pop);
                    }
                } else {
                    let path = transform_path(piece.matrix, &outlines(&shaped, size, self.scene.fonts));
                    self.fill(&path.into(), false, Some(brush), view.matrix);
                }
            }
        }
    }

    /// Use the shaped cells and the same local transform as the glyphs.
    fn highlight(
        &mut self,
        piece: &Piece,
        layout: &TextLayout,
        highlights: &Highlights,
        view: View,
    ) -> Option<Vec<Option<Color>>> {
        let origins = &layout.origins[piece.letters.clone()];
        let mut inks = None;
        let mut end = 0;
        for group in origins.chunk_by(|a, b| a.0 == b.0) {
            let start = end;
            end += group.len();
            let Some(layers) = highlights.get(&group[0].0) else { continue };
            for layer in layers {
                // Disjoint ranges can reach different marks on one base.
                // Paint the shared cell once per layer, including its alpha.
                let mut painted_until = piece.letters.start;
                covered_spans(
                    group,
                    &layer.ranges,
                    |origin| origin.1,
                    |span| {
                        let cells = &piece.cells[start + span.start..start + span.end];
                        let skip = cells.partition_point(|cell| cell.end <= painted_until);
                        let cells = &cells[skip..];
                        let Some(last) = cells.last() else { return };
                        painted_until = last.end;
                        if layer.ink.is_some() || layer.selection && inks.is_some() {
                            let colors = inks.get_or_insert_with(|| vec![None; origins.len()]);
                            let from = cells[0].first - piece.letters.start;
                            let to = last.end - piece.letters.start;
                            colors[from..to].fill(layer.ink);
                        }
                        if layer.background.a == 0 {
                            return;
                        }
                        let left = cells.iter().map(|c| c.left).fold(f32::INFINITY, f32::min);
                        let right = cells.iter().map(|c| c.right).fold(f32::NEG_INFINITY, f32::max);
                        let FontMetrics { ascent, descent, .. } = piece.metrics;
                        let area = [left, -ascent, right - left, ascent + descent];
                        let path = transform_path(piece.matrix, &crate::path::rounded(area, [[0.0; 2]; 4]));
                        self.fill(&path.into(), false, Some(Brush::Color(layer.background)), view.matrix);
                    },
                );
            }
        }
        inks
    }

    /// Draws a line at a piece of text with the paints of the element that has
    /// it: <https://svgwg.org/svg2-draft/text.html#TextDecorationProperties>
    fn decoration(
        &mut self,
        line: &Decoration,
        area: &dyn Fn() -> Option<Area>,
        view: View,
        paints: Option<&Paints>,
    ) {
        let Decoration { node, style, path, .. } = line;
        let fill = self.brush(*node, style, P::Fill, area, view, paints);
        let stroke = self.brush(*node, style, P::Stroke, area, view, paints);
        let element = self.scene.svg(*node);
        let shape = element.and_then(|e| stroke_shape(self.scene, e, style, view.viewport, || 1.0));
        for part in order(style) {
            match part {
                Part::Fill => self.fill(path, false, fill.clone(), view.matrix),
                Part::Stroke => {
                    if let Some((brush, shape)) = stroke.clone().zip(shape.clone()) {
                        self.stroke(style, path, brush, shape, view.matrix);
                    }
                }
                Part::Markers => {}
            }
        }
    }
}

/// A line at a piece of text.
struct Decoration {
    /// The element that has it.
    node: NodeId,
    style: Rc<ComputedStyle>,
    goes_through: bool,
    path: Arc<[OutlineCommand]>,
}

fn decorations(scene: &Scene, piece: &Piece, styles: &StyleMap) -> Vec<Decoration> {
    let mut found = Vec::new();
    if piece.width <= 0.0 {
        return found;
    }
    let [offset, thickness] = piece.metrics.underline;
    let own = piece.style.decorations.iter().flat_map(|list| list.iter());
    for (index, decoration) in own.enumerate() {
        // The outermost element that already has this many.
        let around = std::iter::once(piece.node).chain(scene.document.ancestors(piece.node));
        let around = around.map_while(|node| {
            let style = scene.svg(node).and_then(|_| styles.get(&node))?;
            style.decorations.as_ref().is_some_and(|list| list.len() > index).then_some((node, style))
        });
        let (node, style) = around.last().unwrap_or((piece.node, &piece.style));
        let mut line = |goes_through: bool, y: f32| {
            let area = [0.0, y, piece.width, thickness.max(piece.style.font_size / 20.0)];
            let path = crate::path::rounded(area, [[0.0; 2]; 4]);
            let path = transform_path(piece.matrix, &path).into();
            found.push(Decoration { node, style: style.clone(), goes_through, path });
        };
        if decoration.lines.under {
            line(false, offset);
        }
        if decoration.lines.over {
            line(false, -piece.metrics.ascent);
        }
        if decoration.lines.through {
            line(true, (-piece.metrics.x_height - thickness) / 2.0);
        }
    }
    found
}
