//! The text of a whole web page, one thing after the other, and places in it.
//! VoiceOver goes through that by letters, words, lines and sentences.

use super::answers::{Marker, Outline};
use crate::accessible::scene::{HOLE, Key, SurfaceId, is_field};
use crate::accessible::text::{Unit, part};
use spook_engine::accessibility::{Role, Spot};
use std::ops::Range;

/// A text in the page, or something that has none.
struct Part {
    start: usize,
    length: usize,
    key: Key,
}

#[derive(Default)]
pub struct Flow {
    /// With a line break between what is not in one line or paragraph.
    pub text: String,
    length: usize,
    parts: Vec<Part>,
    lines: Vec<usize>,
}

/// Whether two areas are on the same line.
fn are_beside(a: [f32; 4], b: [f32; 4]) -> bool {
    let shared = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
    shared > 0.0 && shared >= a[3].min(b[3]) / 2.0
}

impl Flow {
    pub fn of(outline: Outline, surface: SurfaceId) -> Self {
        let mut flow = Self { lines: vec![0], ..Self::default() };
        let mut last: Option<([f32; 4], Key)> = None;
        let mut next: Vec<Key> = outline.0.top(surface).into_iter().collect();
        while let Some(key) = next.pop() {
            let Some(node) = outline.0.node(key) else { continue };
            let text = if node.role == Role::Text {
                node.name.clone()
            } else if is_field(node) {
                outline.text(key)
            } else if node.role.is_leaf() || node.children.is_empty() && outline.0.parts(key).is_empty() {
                HOLE.to_string()
            } else {
                next.extend(outline.0.parts(key).into_iter().rev());
                continue;
            };
            let mut areas = outline.0.line_areas(key);
            if areas.is_empty() {
                areas.extend(outline.0.area(key).map(|area| (0, area)));
            }
            if let (Some((area, before)), Some((_, first))) = (last, areas.first())
                && !are_beside(area, *first)
            {
                // Lines of one paragraph go on where the last one had a space.
                let is_one = outline.0.parent(before) == outline.0.parent(key)
                    && flow.text.ends_with(char::is_whitespace);
                if !is_one {
                    flow.text.push('\n');
                    flow.length += 1;
                }
                flow.lines.push(flow.length);
            }
            flow.lines.extend(areas.iter().skip(1).map(|(at, _)| flow.length + at));
            last = areas.last().map(|(_, area)| (*area, key)).or(last);
            let length = text.chars().count();
            flow.parts.push(Part { start: flow.length, length, key });
            flow.text += &text;
            flow.length += length;
        }
        flow
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn marker(&self, index: usize) -> Option<Marker> {
        let part = self.parts.iter().rev().find(|part| part.start <= index).or(self.parts.first())?;
        let Key::Node(surface, id) = part.key else { return None };
        let at = index.saturating_sub(part.start).min(part.length) as u32;
        Some(Marker { surface, spot: Spot { id, at } })
    }

    pub fn index(&self, outline: Outline, marker: Marker) -> Option<usize> {
        let key = Key::Node(marker.surface, marker.spot.id);
        match self.parts.iter().find(|part| part.key == key) {
            Some(part) => Some(part.start + part.length.min(marker.spot.at as usize)),
            None => Some(self.range(outline, key)?.start),
        }
    }

    /// The text that is in something.
    pub fn range(&self, outline: Outline, key: Key) -> Option<Range<usize>> {
        let mut own = self.parts.iter().filter(|part| outline.is_in(part.key, key));
        let first = own.next()?;
        let last = own.next_back().unwrap_or(first);
        Some(first.start..last.start + last.length)
    }

    /// What is at a character.
    pub fn key_at(&self, index: usize) -> Option<Key> {
        self.parts.iter().rev().find(|part| part.start <= index).map(|part| part.key)
    }

    /// The word, line or sentence at a character.
    pub fn part(&self, index: usize, unit: Unit) -> Range<usize> {
        part(&self.text, index, unit)
    }

    pub fn line(&self, index: usize) -> Range<usize> {
        let start = self.lines.iter().copied().filter(|start| *start <= index).max().unwrap_or(0);
        let end = self.lines.iter().copied().filter(|start| *start > index).min().unwrap_or(self.length);
        start..end
    }

    /// Where some of the text is in the window.
    pub fn area(&self, outline: Outline, range: Range<usize>) -> Option<[f32; 4]> {
        let is_there = |part: &&Part| part.start <= range.end && part.start + part.length >= range.start;
        let areas = self.parts.iter().filter(is_there).filter_map(|part| {
            let from = range.start.saturating_sub(part.start).min(part.length);
            let to = (range.end - part.start).min(part.length);
            if from == to && !range.is_empty() {
                return None;
            }
            outline.0.area_of(part.key, from, to).or_else(|| outline.0.area(part.key))
        });
        areas.reduce(|a, b| {
            let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
            [x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y]
        })
    }

    /// The character at a point in the window.
    pub fn at(&self, outline: Outline, [x, y]: [f32; 2]) -> Option<usize> {
        let holds = |[left, top, width, height]: [f32; 4]| {
            x >= left && y >= top && x < left + width && y < top + height
        };
        let part = self.parts.iter().rev().find(|part| outline.0.area(part.key).is_some_and(holds))?;
        Some(part.start + outline.0.character_at(part.key, x, y).unwrap_or(0).min(part.length))
    }
}
