//! Text that the user edits in form controls: where the caret and the
//! selection are, and how far the text of one line is scrolled.

use crate::geometry;
use crate::laid::around;
use crate::scroll::{Tree, is_scroller};
use crate::selecting::ends;
use spook_accessibility::{Shown, Way};
use spook_bindings::Row;
use spook_css::{ComputedStyle, LineHeight, TextAlign};
use spook_dom::{Document, NodeId};
use spook_layout::{Fragment, FragmentContent, control_text, end_room, shown_offset, value_offset};
use spook_text::{FontUnit, Fonts, TextShaper};
use std::ops::Range;

/// `[x, y, width, height]` from the corner of the control's border box.
pub type Area = [f32; 4];

/// The focused text control.
pub struct Editing {
    pub node: NodeId,
    pub selection: Vec<Area>,
    pub caret: Option<Area>,
    /// Lines below text that an input method still changes.
    pub composing: Vec<Area>,
    /// How far the text moves so that the caret can be seen.
    pub shift: [f32; 2],
}

/// Text that was put on a line.
struct Run<'a> {
    start: usize,
    end: usize,
    x: f32,
    y: f32,
    height: f32,
    style: &'a ComputedStyle,
    /// The width of text that runs from right to left.
    reversed: Option<f32>,
}

/// A control that is laid out, with the text it shows.
struct Control<'a> {
    fonts: &'a Fonts,
    fragment: &'a Fragment,
    text: String,
    runs: Vec<Run<'a>>,
    /// What something else has of the end.
    room: f32,
    /// Whether its box scrolls like any other.
    is_scroller: bool,
}

/// A line as it is seen.
struct Line {
    start: usize,
    end: usize,
    y: f32,
    height: f32,
    /// Which runs are on it, or none if it is empty.
    runs: Range<usize>,
}

impl<'a> Control<'a> {
    fn new(document: &Document, fonts: &'a Fonts, fragment: &'a Fragment, node: NodeId) -> Option<Self> {
        let shown = control_text(document, node)?;
        let text = if shown.is_placeholder { String::new() } else { shown.text };
        let room = end_room(document, node, &fragment.style);
        let is_scroller = is_scroller(document, fragment);
        let mut control = Self { fonts, fragment, text, runs: Vec::new(), room, is_scroller };
        for child in &fragment.children {
            control.collect(child, 0.0, 0.0);
        }
        if control.text.is_empty() {
            // What was found are the words of the placeholder.
            let start = control.start();
            control.runs.truncate(1);
            for run in &mut control.runs {
                (run.x, run.reversed) = (start, run.style.rtl.then_some(0.0));
            }
        }
        Some(control)
    }

    fn collect(&mut self, fragment: &'a Fragment, x: f32, y: f32) {
        let (x, y) = (x + fragment.rect.x, y + fragment.rect.y);
        if let FragmentContent::Text { text, rtl, .. } = &fragment.content {
            // What is between two pieces are line breaks.
            let from = self.runs.last().map_or(0, |run| run.end);
            let found = self.text.get(from..).and_then(|rest| rest.find(&**text));
            let start = from + found.unwrap_or(0);
            let end = if found.is_some() { start + text.len() } else { start };
            let style = &fragment.style;
            let reversed = rtl.then_some(fragment.rect.width);
            self.runs.push(Run { start, end, x, y, height: fragment.rect.height, style, reversed });
        }
        for child in &fragment.children {
            self.collect(child, x, y);
        }
    }

    fn width(&self, style: &ComputedStyle, text: &str) -> f32 {
        self.fonts.shape(&style.font(), text).width
    }

    /// Where a place in the text of a run is.
    fn place(&self, run: &Run, offset: usize) -> f32 {
        let width = self.width(run.style, &self.text[run.start..offset]);
        run.x + run.reversed.map_or(width, |whole| whole - width)
    }

    fn line_height(&self) -> f32 {
        let style = &self.fragment.style;
        match style.line_height {
            LineHeight::Normal => self.fonts.unit(&style.font(), FontUnit::Line),
            LineHeight::Number(n) => n * style.font_size,
            LineHeight::Px(px) => px,
        }
    }

    /// The area for the content, as `[left, top, right, bottom]`.
    fn inside(&self) -> [f32; 4] {
        let Fragment { rect, border, style, .. } = self.fragment;
        let padding = |length: &spook_css::LengthPercentage| length.resolve(rect.width);
        let (left, right) = if style.rtl { (self.room, 0.0) } else { (0.0, self.room) };
        [
            border.left + padding(&style.padding.left) + left,
            border.top + padding(&style.padding.top),
            rect.width - border.right - padding(&style.padding.right) - right,
            rect.height - border.bottom - padding(&style.padding.bottom),
        ]
    }

    /// Where a text begins that is still empty. This can be in the middle of
    /// the placeholder, but never depends on it.
    fn start(&self) -> f32 {
        let ([left, _, right, _], style) = (self.inside(), &self.fragment.style);
        // The caret has to fit in.
        let last = (right - 1.0).max(left);
        let indent = style.text_indent.resolve(right - left);
        match style.text_align {
            TextAlign::Center | TextAlign::BlocksCenter => {
                (left + right + if style.rtl { -indent } else { indent }) / 2.0
            }
            TextAlign::Left | TextAlign::BlocksLeft if style.rtl => left,
            TextAlign::Right | TextAlign::BlocksRight if !style.rtl => last,
            TextAlign::End => {
                if style.rtl {
                    left
                } else {
                    last
                }
            }
            _ if style.rtl => last - indent,
            _ => left + indent,
        }
    }

    /// The left and top of the caret at a place in the text, and its height.
    fn caret(&self, offset: usize) -> [f32; 3] {
        if let Some(run) = self.runs.iter().rev().find(|run| (run.start..=run.end).contains(&offset)) {
            return [self.place(run, offset), run.y, run.height];
        }
        match self.lines().iter().rfind(|line| line.start <= offset) {
            Some(line) => [self.start(), line.y, line.height],
            None => [self.start(), self.inside()[1], self.line_height()],
        }
    }

    /// All lines, also those without anything on them.
    fn lines(&self) -> Vec<Line> {
        let mut lines: Vec<Line> = Vec::with_capacity(self.runs.len());
        let Some(first) = self.runs.first() else { return lines };
        let step = self.line_height();
        for (index, run) in self.runs.iter().enumerate() {
            if let Some(line) = lines.last_mut().filter(|line| line.y == run.y && !line.runs.is_empty()) {
                (line.start, line.end) = (line.start.min(run.start), line.end.max(run.end));
                line.runs.end = index + 1;
                continue;
            }
            // The break after a line is still a part of that.
            let (from, mut y) = match lines.last() {
                Some(line) => (line.end + 1, line.y + step),
                None => (0, self.inside()[1] + (step - first.height) / 2.0),
            };
            let between = self.text.get(from..run.start).unwrap_or_default();
            for (at, _) in between.match_indices('\n') {
                let start = between[..at].rfind('\n').map_or(from, |before| from + before + 1);
                lines.push(Line { start, end: start, y, height: first.height, runs: 0..0 });
                y += step;
            }
            let (start, end, y, height) = (run.start, run.end, run.y, run.height);
            lines.push(Line { start, end, y, height, runs: index..index + 1 });
        }
        lines
    }

    /// The place on a line that is nearest to one along it.
    fn nearest(&self, line: &Line, x: f32) -> usize {
        let runs = &self.runs[line.runs.clone()];
        let Some(run) = runs.iter().rfind(|run| run.x <= x).or(runs.first()) else { return line.start };
        let text = &self.text[run.start..run.end];
        let distance = |at: usize| (self.place(run, run.start + at) - x).abs();
        let places = text.char_indices().map(|(at, _)| at).chain([text.len()]);
        run.start + places.min_by(|a, b| distance(*a).total_cmp(&distance(*b))).unwrap_or(0)
    }

    /// How far the text moves for the caret to be seen, other than by scrolling
    /// the box.
    fn shift(&self, caret: usize) -> [f32; 2] {
        if self.is_scroller {
            return [0.0; 2];
        }
        let [left, top, right, bottom] = self.inside();
        let [x, y, height] = self.caret(caret);
        let last = self.caret(self.text.trim_end_matches('\u{200b}').len());
        // No further than there is text.
        let across = (x + 1.0 - right).max(0.0).min((last[0] + 1.0 - right).max(0.0));
        let down = (y + height - bottom).max(0.0);
        let is_short = bottom - top < height;
        [if right > left { across } else { 0.0 }, if is_short { 0.0 } else { down }]
    }
}

/// The value of a control and its selection, in bytes.
fn selection(document: &Document, node: NodeId) -> Option<(String, usize, usize)> {
    let element = document.element(node).filter(|element| element.is_text_control())?;
    let value = document.control_value(node);
    let (start, end) = element.extra.as_ref().map_or((0, 0), |extra| extra.selection);
    let (start, end) = (byte(&value, start), byte(&value, end.max(start)));
    Some((value, start, end))
}

/// What a control for a date or time shows, and the field that the user is in.
fn field(document: &Document, node: NodeId) -> Option<(String, usize, usize)> {
    let (text, fields) = document.dated_text(node)?;
    let own = document.element(node)?.extra.as_ref().and_then(|extra| extra.unit);
    let field = fields.iter().find(|(unit, _)| Some(*unit) == own).or(fields.first())?;
    Some((text, field.1.start, field.1.end))
}

/// The byte of a text that a UTF-16 unit is at.
fn byte(value: &str, offset: u32) -> usize {
    let mut left = offset as usize;
    let found = value.char_indices().find(|(_, c)| {
        let is_there = left == 0;
        left = left.saturating_sub(c.len_utf16());
        is_there
    });
    found.map_or(value.len(), |(at, _)| at)
}

pub fn editing(document: &Document, root: &Fragment, fonts: &Fonts) -> Option<Editing> {
    let node = document.interaction().focused?;
    let (value, start, end) = field(document, node).or_else(|| selection(document, node))?;
    let (fragment, ..) = geometry::locate(root, &Tree::default(), &around(document, node), node)?;
    let control = Control::new(document, fonts, fragment, node)?;
    let limit = control.text.len();
    let shown = |at: usize| shown_offset(document, node, &value, at).min(limit);
    let areas = |start: usize, end: usize| -> Vec<Area> {
        let runs = control.runs.iter().filter(|run| run.start < end && run.end > start);
        let area = |run: &Run| {
            let [from, to] = [start, end].map(|at| control.place(run, at.clamp(run.start, run.end)));
            [from.min(to), run.y, (to - from).abs(), run.height]
        };
        runs.map(area).collect()
    };
    let (start, end) = (shown(start), shown(end));
    let selection = areas(start, end);
    let composing = document.element(node).and_then(|element| element.extra.as_ref()?.composing);
    let composing = composing.map(|(from, to)| areas(shown(byte(&value, from)), shown(byte(&value, to))));
    let line = |[x, y, width, height]: Area| [x, y + height - 1.0, width, 1.0];
    let composing = composing.into_iter().flatten().map(line).collect();
    let [x, y, height] = control.caret(end);
    let caret = (start == end).then_some([x, y, 1.0, height]);
    Some(Editing { node, selection, caret, composing, shift: control.shift(end) })
}

/// Where a caret would be in the text of a control, from the corner of its border
/// box and as far as that is not scrolled.
pub fn caret_at(document: &Document, fragment: &Fragment, fonts: &Fonts, at: u32) -> Option<Area> {
    let node = fragment.node?;
    let (value, ..) = selection(document, node)?;
    let control = Control::new(document, fonts, fragment, node)?;
    let at = shown_offset(document, node, &value, byte(&value, at)).min(control.text.len());
    let ([x, y, height], [across, down]) = (control.caret(at), control.shift(at));
    Some([x - across, y - down, 1.0, height])
}

/// The lines of a control, from the corner of its border box and as far as that
/// is not scrolled.
pub fn lines(document: &Document, fragment: &Fragment, fonts: &Fonts) -> Option<Vec<Shown>> {
    let node = fragment.node?;
    let (value, _, end) = selection(document, node)?;
    let control = Control::new(document, fonts, fragment, node)?;
    let is_focused = document.interaction().focused == Some(node);
    let shift = if is_focused { control.shift(shown_offset(document, node, &value, end)) } else { [0.0; 2] };
    let line = |run: &Run| {
        let text = control.text[run.start..run.end].to_owned();
        let ends = ends(fonts, run.style, &text, run.reversed.is_some());
        let width = ends.last().copied().unwrap_or(0.0);
        let area = [run.x - shift[0], run.y - shift[1], width, run.height];
        let way = if run.reversed.is_some() { Way::Left } else { Way::Right };
        Shown { text, area, way, ends }
    };
    Some(control.runs.iter().map(line).collect())
}

/// The place in a control's value, in UTF-16 units, that is nearest to a point
/// given from the corner of its border box, as far as that is not scrolled.
pub fn offset_at(document: &Document, fragment: &Fragment, fonts: &Fonts, [x, y]: [f32; 2]) -> Option<u32> {
    let node = fragment.node?;
    let (value, _, end) = field(document, node).or_else(|| selection(document, node))?;
    let control = Control::new(document, fonts, fragment, node)?;
    let is_focused = document.interaction().focused == Some(node);
    let shift = if is_focused { control.shift(shown_offset(document, node, &value, end)) } else { [0.0; 2] };
    let (x, y) = (x + shift[0], y + shift[1]);
    let lines = control.lines();
    let line = lines.iter().rfind(|line| line.y <= y).or(lines.first())?;
    let at = value_offset(document, node, &value, control.nearest(line, x));
    Some(value.get(..at)?.encode_utf16().count() as u32)
}

/// Where a caret in the text of a control gets to, and how far along its line it
/// wants to be. See `View::control_step`.
pub fn step(
    document: &Document,
    fragment: &Fragment,
    fonts: &Fonts,
    at: u32,
    to: Row,
    along: Option<f32>,
) -> Option<(u32, f32)> {
    let node = fragment.node?;
    let (value, ..) = selection(document, node)?;
    let control = Control::new(document, fonts, fragment, node)?;
    let from = shown_offset(document, node, &value, byte(&value, at));
    let lines = control.lines();
    let index = lines.iter().rposition(|line| line.start <= from)?;
    let along = along.unwrap_or_else(|| control.caret(from)[0]);
    // What is at the end of a line that goes on below would be seen there.
    let within = |index: usize, at: usize| {
        let goes_on = lines.get(index + 1).is_some_and(|next| next.start == lines[index].end);
        if !goes_on || at < lines[index].end {
            return at;
        }
        let line = &control.text[lines[index].start..at];
        at - line.chars().next_back().map_or(0, char::len_utf8)
    };
    let found = match to {
        Row::Start => lines[index].start,
        Row::End => within(index, lines[index].end),
        Row::Above if index == 0 => 0,
        Row::Above => within(index - 1, control.nearest(&lines[index - 1], along)),
        Row::Below if index + 1 == lines.len() => control.text.len(),
        Row::Below => within(index + 1, control.nearest(&lines[index + 1], along)),
    };
    let found = value_offset(document, node, &value, found);
    Some((value.get(..found)?.encode_utf16().count() as u32, along))
}
