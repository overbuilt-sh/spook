//! Text: <https://svgwg.org/svg2-draft/text.html>

use crate::matrix::{IDENTITY, Matrix, multiply, place, rotation, transform_path, translation};
use crate::measure::{Area, Track, transform_area};
use crate::paint::{MAX_DEPTH, Painter, Paints, Part, order, stroke_shape};
use crate::path::parse_path;
use crate::scene::{Scene, View, href};
use crate::shapes;
use spook_css::inline::{Baseline, Shift};
use spook_css::svg::SvgProperty as P;
use spook_css::{ComputedStyle, Display, StyleMap};
use spook_dom::{Element, NodeId};
use spook_graphics::{Brush, DisplayItem};
use spook_text::{FontMetrics, OutlineCommand, ShapedText, TextShaper};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

/// More are not drawn.
const MAX_LETTERS: usize = 100_000;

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
    /// How far each of them is from the start, and the end after the last.
    pub stops: Vec<f32>,
    /// From the start of the baseline.
    pub matrix: Matrix,
    /// From there to where it would be without `dominant-baseline`.
    pub unshifted: [f32; 2],
}

impl Piece {
    pub fn width(&self) -> f32 {
        self.stops.last().copied().unwrap_or(0.0)
    }

    /// The box around some letters, in the units of the text element.
    pub fn area(&self, letters: Range<usize>) -> Option<Area> {
        let start = letters.start.max(self.letters.start);
        let end = letters.end.min(self.letters.end);
        if start >= end {
            return None;
        }
        let [from, to] = [start, end].map(|n| self.stops[n - self.letters.start]);
        let FontMetrics { ascent, descent, .. } = self.metrics;
        Some(transform_area(self.matrix, [from.min(to), -ascent, (to - from).abs(), ascent + descent]))
    }

    /// The outlines of the letters, in units of the text element.
    pub fn outline(&self, scene: &Scene) -> Vec<OutlineCommand> {
        transform_path(self.matrix, &self.glyphs(scene))
    }

    fn glyphs(&self, scene: &Scene) -> Vec<OutlineCommand> {
        let mut path = Vec::new();
        for run in &self.shaped.runs {
            let size = self.style.font_size * run.scale;
            for glyph in &run.glyphs {
                let outline = scene.fonts.outline(run.face, glyph.id);
                let matrix = [size, 0.0, 0.0, size, glyph.x, glyph.y];
                path.extend(outline.iter().flat_map(|outline| transform_path(matrix, outline)));
            }
        }
        path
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
            x >= 0.0 && x < piece.width() && y >= -piece.metrics.ascent && y < piece.metrics.descent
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
            let Some(line) = self.line(element, style) else { return };
            self.lines.push(line);
            path = Some(self.lines.len() - 1);
        }
        let shift = shift + raised(style);
        let source = self.sources.len();
        self.sources.push(Source { node, style: style.clone(), path, shift });
        for child in scene.document.children(node) {
            if let Some(text) = scene.document.text(child) {
                self.text(child, text, style, source);
            } else if scene.svg(child).is_some_and(|e| matches!(e.name.as_str(), "tspan" | "a" | "textPath"))
                && self.depth < MAX_DEPTH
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
        for (letter, x) in letters.iter_mut().zip(list("x", width)) {
            letter.x.get_or_insert(x);
        }
        for (letter, y) in letters.iter_mut().zip(list("y", height)) {
            letter.y.get_or_insert(y);
        }
        for (letter, dx) in letters.iter_mut().zip(list("dx", width)) {
            letter.dx = if letter.dx == 0.0 { dx } else { letter.dx };
        }
        for (letter, dy) in letters.iter_mut().zip(list("dy", height)) {
            letter.dy = if letter.dy == 0.0 { dy } else { letter.dy };
        }
        let turns = list("rotate", 0.0);
        if let Some(last) = turns.last() {
            for (index, letter) in letters.iter_mut().enumerate() {
                letter.rotate.get_or_insert(*turns.get(index).unwrap_or(last));
            }
        }
    }

    fn line(&self, element: &Element, style: &ComputedStyle) -> Option<Line> {
        let scene = self.scene;
        let (path, stretch) = match element.shown_attr("path").filter(|data| !data.trim().is_empty()) {
            Some(data) => (parse_path(data), 1.0),
            None => {
                let target = scene.target(href(element)?)?;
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
    match line {
        Baseline::Middle => metrics.x_height / 2.0,
        Baseline::Central => (metrics.ascent - metrics.descent) / 2.0,
        Baseline::Hanging => metrics.ascent * 0.8,
        Baseline::Mathematical => metrics.ascent / 2.0,
        Baseline::TextTop => metrics.ascent,
        Baseline::TextBottom | Baseline::Ideographic => -metrics.descent,
        Baseline::Own | Baseline::Alphabetic => 0.0,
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

impl Reader<'_, '_> {
    /// Whether a letter starts a new piece.
    fn breaks(&self, index: usize) -> bool {
        let (letter, last) = (&self.letters[index], &self.letters[index - 1]);
        let spaced = |fitted: &Fitted| fitted.letters.contains(&index) && !fitted.stretches;
        letter.source != last.source
            || letter.x.is_some()
            || letter.y.is_some()
            || letter.dx != 0.0
            || letter.dy != 0.0
            || letter.rotate.unwrap_or(0.0) != 0.0
            || last.rotate.unwrap_or(0.0) != 0.0
            || self.sources[letter.source].path.is_some()
            || self.fitted.iter().any(spaced)
    }

    fn layout(mut self) -> TextLayout {
        let mut pieces = Vec::new();
        let mut start = 0;
        for index in 1..=self.letters.len() {
            if index == self.letters.len() || self.breaks(index) {
                pieces.push(self.piece(start..index));
                start = index;
            }
        }
        self.fit(&mut pieces);
        self.place(&mut pieces);
        let mut units = vec![0];
        for letter in &self.letters {
            units.push(units[units.len() - 1] + letter.letter.len_utf16());
        }
        let origins = self.letters.iter().map(|letter| letter.origin).collect();
        TextLayout { pieces, ranges: std::mem::take(&mut self.ranges), units, origins }
    }

    fn piece(&self, letters: Range<usize>) -> Piece {
        let source = &self.sources[self.letters[letters.start].source];
        let style = source.style.clone();
        let (font, fonts) = (style.font(), self.scene.fonts);
        let mut text = String::new();
        let mut ends = Vec::with_capacity(letters.len());
        for index in letters.clone() {
            let follows = index > 0 && self.letters[index - 1].letter.is_alphanumeric();
            spook_layout::push_transformed(
                &mut text,
                self.letters[index].letter,
                style.text.transform,
                follows,
            );
            ends.push(text.len());
        }
        let shaped = fonts.shape_in(&font, &text, None);
        let mut stops = vec![0.0];
        // Each letter ends where the text would if it was the last one.
        for end in &ends[..ends.len().saturating_sub(1)] {
            stops.push(fonts.shape_in(&font, &text[..*end], None).width);
        }
        stops.push(shaped.width);
        Piece {
            node: source.node,
            metrics: fonts.metrics(&font),
            style,
            shaped,
            letters,
            stops,
            matrix: IDENTITY,
            unshifted: [0.0; 2],
        }
    }

    /// Applies `textLength`.
    fn fit(&mut self, pieces: &mut [Piece]) {
        for Fitted { letters, length, stretches } in std::mem::take(&mut self.fitted) {
            let inside = |piece: &Piece| letters.contains(&piece.letters.start);
            let gaps: f32 = letters.clone().skip(1).map(|index| self.letters[index].dx).sum();
            let width: f32 =
                pieces.iter().filter(|p| inside(p)).map(|p| p.width() * p.matrix[0]).sum::<f32>();
            if letters.len() < 2 && !stretches || width <= 0.0 {
                continue;
            }
            if stretches {
                let scale = ((length - gaps) / width).max(0.0);
                pieces.iter_mut().filter(|p| inside(p)).for_each(|p| p.matrix[0] *= scale);
            } else {
                let each = (length - width - gaps) / (letters.len() - 1) as f32;
                letters.skip(1).for_each(|index| self.letters[index].dx += each);
            }
        }
    }

    fn place(&self, pieces: &mut Vec<Piece>) {
        let mut at = [0.0; 2];
        // Pieces that `text-anchor` moves together.
        let mut chunk = 0;
        let mut path = None;
        // Text on a path only has the shift across it.
        let mut hidden = Vec::new();
        for index in 0..pieces.len() {
            let first = &self.letters[pieces[index].letters.start];
            let source = &self.sources[first.source];
            let changes = source.path != path;
            if index > 0 && (first.x.is_some() || first.y.is_some() || changes) {
                anchor(&mut pieces[chunk..index]);
                chunk = index;
            }
            if changes {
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
            at = [first.x.unwrap_or(at[0]) + first.dx, first.y.unwrap_or(at[1]) + first.dy];
            let piece = &mut pieces[index];
            let width = piece.width() * piece.matrix[0];
            let shift = baseline(&piece.style, &piece.metrics);
            piece.unshifted = [0.0, shift];
            let up = source.shift + shift;
            let turned = multiply(rotation(first.rotate.unwrap_or(0.0).to_radians()), piece.matrix);
            piece.matrix = multiply(translation(at[0], at[1] - up), turned);
            at[0] += width;
        }
        anchor(&mut pieces[chunk..]);
        for (index, piece) in pieces.iter_mut().enumerate() {
            let Some(line) = self.sources[self.letters[piece.letters.start].source].path else { continue };
            let line = &self.lines[line];
            let half = piece.width() * piece.matrix[0].hypot(piece.matrix[1]) / 2.0;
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

/// Moves text that starts together to the place it has around its start.
fn anchor(pieces: &mut [Piece]) {
    let Some(style) = pieces.first().map(|first| first.style.clone()) else { return };
    let share = match (style.svg.word(P::TextAnchor), style.rtl) {
        ("middle", _) => 0.5,
        ("end", false) | ("start", true) => 1.0,
        _ => return,
    };
    let ends = pieces.iter().flat_map(|p| [p.matrix[4], p.matrix[4] + p.width() * p.matrix[0]]);
    let (min, max) = ends.fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), x| (min.min(x), max.max(x)));
    pieces.iter_mut().for_each(|piece| piece.matrix[4] -= (max - min) * share);
}

impl Painter<'_, '_> {
    pub fn text(&mut self, node: NodeId, view: View, paints: Option<&Paints>) {
        let scene = self.scene;
        let Some(layout) = scene.text_layout(node, view) else { return };
        // Paint servers go by the box of all of the text.
        let area = || layout.bounds(node);
        for piece in layout.pieces.iter().filter(|piece| piece.style.visible) {
            let style = &piece.style;
            let fill = self.brush(style, P::Fill, &area, view.viewport, paints);
            let stroke = self.brush(style, P::Stroke, &area, view.viewport, paints);
            let element = scene.svg(piece.node);
            let shape = element.and_then(|e| stroke_shape(scene, e, style, view.viewport, || 1.0));
            let stroke = stroke.zip(shape);
            let decorations = decorations(piece);
            for (_, path) in decorations.iter().filter(|(through, _)| !through) {
                self.fill(path, false, fill.clone(), view.matrix);
            }
            let is_plain = matches!(fill, Some(Brush::Color(_)));
            let needs_path = stroke.is_some() || fill.is_some() && !is_plain;
            let path: Option<Arc<[OutlineCommand]>> = needs_path.then(|| piece.outline(scene).into());
            for part in order(style) {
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
            for (_, path) in decorations.iter().filter(|(through, _)| *through) {
                self.fill(path, false, fill.clone(), view.matrix);
            }
        }
    }
}

/// The lines on a piece of text, and whether they go through it.
fn decorations(piece: &Piece) -> Vec<(bool, Arc<[OutlineCommand]>)> {
    let mut found = Vec::new();
    let [offset, thickness] = piece.metrics.underline;
    let mut line = |through: bool, y: f32| {
        let area = [0.0, y, piece.width(), thickness.max(piece.style.font_size / 20.0)];
        let path = crate::path::rounded(area, [[0.0; 2]; 4]);
        found.push((through, transform_path(piece.matrix, &path).into()));
    };
    for decoration in piece.style.decorations.iter().flat_map(|list| list.iter()) {
        if decoration.lines.under {
            line(false, offset);
        }
        if decoration.lines.over {
            line(false, -piece.metrics.ascent);
        }
        if decoration.lines.through {
            line(true, -piece.metrics.x_height / 2.0);
        }
    }
    found
}

impl Piece {
    /// Where a letter starts and ends, and how far it is turned.
    pub fn letter(&self, index: usize) -> ([f32; 2], [f32; 2], f32) {
        let at = |n: usize| {
            let [x, y] = place(self.matrix, [self.stops[n], 0.0]);
            [x + self.unshifted[0], y + self.unshifted[1]]
        };
        let index = index - self.letters.start;
        (at(index), at(index + 1), self.matrix[1].atan2(self.matrix[0]))
    }

    /// How much wider the letters are than usual.
    pub fn stretch(&self) -> f32 {
        self.matrix[0].hypot(self.matrix[1])
    }
}
