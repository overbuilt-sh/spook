//! Positioned boxes: <https://drafts.csswg.org/css-position/>
//!
//! Layout leaves a placeholder where an absolutely positioned box would go by
//! itself. Once everything else has its place, a walk from the root replaces
//! the placeholders, so that every containing block is known when it is needed.
//!
//! `sticky` boxes stay in their place here. How far they move depends on the
//! scrolling, so that is up to those who draw.

use crate::block::{Intrinsic, Layout, Sizing, Space, content_size, inset};
use crate::boxes::BoxNode;
use crate::fragment::OutOfFlow;
use crate::replaced::Proportion;
use crate::turn::turn;
use crate::{Fragment, FragmentContent, Fragments, Rect};
use spook_css::{ComputedStyle, Edges, Position, Size, WritingMode};
use spook_dom::NodeId;
use std::rc::Rc;

/// How far a relatively positioned box moves. `width` and `height` are those
/// of its containing block, and `rtl` whether its lines start on the right.
pub fn relative_offset(style: &ComputedStyle, width: f32, height: Option<f32>, rtl: bool) -> [f32; 2] {
    if style.position != Position::Relative {
        return [0.0; 2];
    }
    let Edges { top, right, bottom, left } = &style.inset;
    let across = |size: &Size| size.resolve(width);
    // A percentage of an unknown height counts as `auto`.
    let down = |size: &Size| {
        size.resolve(height.unwrap_or(0.0)).filter(|_| height.is_some() || !size.has_percentage())
    };
    let (left, right) = (across(left), across(right).map(|right| -right));
    let x = if rtl { right.or(left) } else { left.or(right) };
    let y = down(top).or(down(bottom).map(|bottom| -bottom));
    [x.unwrap_or(0.0), y.unwrap_or(0.0)]
}

/// Stands in for `node`, which goes inside `area` unless its style says more.
pub fn placeholder(node: &Rc<BoxNode>, area: Rect, align: [f32; 2]) -> Fragment {
    Fragment {
        node: None,
        style: node.style.clone(),
        rect: area,
        border: Edges::default(),
        ends: [true; 2],
        cut: None,
        breaking: None,
        scrolling: None,
        content: FragmentContent::OutOfFlow(OutOfFlow { node: node.clone(), align, area: None }),
        children: Fragments::default(),
    }
}

/// What applies to a fragment because of those around it. Rectangles are in
/// page coordinates.
#[derive(Clone, Copy)]
pub struct Surroundings {
    /// Containing blocks for `position: absolute` and `fixed`.
    absolute: Rect,
    fixed: Rect,
    /// Whether lines in those two start on the right, and blocks at the bottom.
    absolute_ends: [bool; 2],
    fixed_ends: [bool; 2],
    /// Whether the two are known yet.
    is_known: [bool; 2],
    /// How the boxes here see the page.
    writing: WritingMode,
}

impl Surroundings {
    pub fn new(window: Rect, writing: WritingMode) -> Self {
        Self {
            absolute: window,
            fixed: window,
            absolute_ends: [false; 2],
            fixed_ends: [false; 2],
            is_known: [true; 2],
            writing,
        }
    }

    /// For content whose place on the page is not known yet. What is not
    /// positioned in one of its own boxes stays a placeholder.
    pub fn unknown(writing: WritingMode) -> Self {
        Self { is_known: [false; 2], ..Self::new(Rect::default(), writing) }
    }

    /// For content that is yet to be cut into pages, the first of which is
    /// `page`. Fixed boxes stay placeholders, as they are on all pages.
    pub fn first_page(page: Rect, writing: WritingMode) -> Self {
        Self { is_known: [true, false], ..Self::new(page, writing) }
    }

    /// Makes a box the containing block. `is_same` is whether its own writing
    /// mode is the one here.
    fn contain(&mut self, area: Rect, style: &ComputedStyle, is_same: bool) {
        let ends = match is_same {
            true => [style.rtl, false],
            false => turn_ends([style.rtl, false], style.writing, self.writing),
        };
        (self.absolute, self.absolute_ends) = (area, ends);
        self.is_known[0] = true;
        if style.contains_fixed() {
            (self.fixed, self.fixed_ends) = (area, ends);
            self.is_known[1] = true;
        }
    }

    /// The same as another writing mode sees it, from the corner of a box.
    #[inline(never)]
    fn turned(self, corner: Rect, writing: WritingMode) -> Self {
        let from = self.writing;
        let turned = |rect: Rect| {
            let rect = rect.translate(-corner.x, -corner.y);
            rect.turned([corner.width, corner.height], from, writing)
        };
        let ends = |ends: [bool; 2]| turn_ends(ends, from, writing);
        Self {
            absolute: turned(self.absolute),
            fixed: turned(self.fixed),
            absolute_ends: ends(self.absolute_ends),
            fixed_ends: ends(self.fixed_ends),
            is_known: self.is_known,
            writing,
        }
    }
}

/// Whether each axis starts at its end, as another writing mode sees it.
fn turn_ends([right, bottom]: [bool; 2], from: WritingMode, to: WritingMode) -> [bool; 2] {
    let ends = turn(Edges { top: bottom, right: !right, bottom: !bottom, left: right }, from, to);
    [ends.left, ends.top]
}

/// What the end of a page depends on. Rectangles are in page coordinates.
#[derive(Clone, Copy)]
pub struct Reach {
    /// How far down content can show, in the containing block for
    /// `position: absolute` and in the flow.
    absolute: f32,
    flow: f32,
    fixed_to_window: bool,
    /// Whether this stays put when the page scrolls.
    pinned: bool,
}

impl Default for Reach {
    fn default() -> Self {
        Self { absolute: f32::INFINITY, flow: f32::INFINITY, fixed_to_window: true, pinned: false }
    }
}

/// How far down the page anything in a fragment goes, whose parent is at `x`,
/// `y`.
pub fn end(fragment: &Fragment, x: f32, y: f32, mut around: Reach) -> f32 {
    let style = &fragment.style;
    match style.position {
        Position::Fixed => around.pinned |= around.fixed_to_window,
        Position::Absolute => around.flow = around.absolute,
        _ => {}
    }
    let rect = fragment.rect.translate(x, y);
    let mut end = if around.pinned { 0.0 } else { (rect.y + rect.height).min(around.flow) };
    if fragment.children.is_empty() && style.transform.is_none() {
        return end;
    }
    if let Some(clip) = fragment.clip() {
        around.flow = around.flow.min(y + clip.rect.y + clip.rect.height);
    }
    if matches!(fragment.content, FragmentContent::Box | FragmentContent::Track(_)) {
        if style.contains_absolute() {
            around.absolute = around.flow;
        }
        if style.contains_fixed() {
            around.fixed_to_window = false;
        }
    }
    if !fragment.children.summary().is_simple {
        for child in &fragment.children {
            end = end.max(self::end(child, rect.x, rect.y, around));
        }
    } else if !around.pinned {
        end = end.max((rect.y + fragment.children.summary().reach[3]).min(around.flow));
    }
    if let Some([_, b, _, d, _, f]) = fragment.transform()
        && end > 0.0
    {
        // The lowest corner of what was found so far.
        let height = (end - rect.y).max(0.0);
        end = rect.y + f + (b * rect.width).max(0.0) + (d * height).max(0.0);
    }
    end
}

impl Layout<'_> {
    /// Replaces the placeholders in `fragment`, whose parent is at `x`, `y`.
    pub fn settle(&self, fragment: &mut Fragment, x: f32, y: f32, mut around: Surroundings) {
        if let FragmentContent::OutOfFlow(OutOfFlow { node, align, area }) = &fragment.content {
            if !around.is_known[usize::from(node.style.position == Position::Fixed)] {
                return;
            }
            let (mut containing, ends) = if node.style.position == Position::Fixed {
                (around.fixed, around.fixed_ends)
            } else {
                (around.absolute, around.absolute_ends)
            };
            let mut place = fragment.rect.translate(x, y);
            if let Some([across, down]) = area.as_deref() {
                let edges = |origin: f32, [start, end]: [Option<f32>; 2], from: f32, length: f32| {
                    let start = start.map_or(from, |at| origin + at);
                    let end = end.map_or(from + length, |at| origin + at);
                    (start, (end - start).max(0.0))
                };
                (containing.x, containing.width) = edges(place.x, *across, containing.x, containing.width);
                (containing.y, containing.height) = edges(place.y, *down, containing.y, containing.height);
                place = containing;
            }
            let mut laid = self.absolute(node, (containing, ends), place, *align);
            laid.shift([-x, -y]);
            if let Some(breaking) = &mut laid.breaking {
                breaking.is_fresh = true;
            }
            *fragment = laid;
            self.placed.set(self.placed.get() + 1);
        }
        let rect = fragment.rect.translate(x, y);
        if fragment.is_box() && fragment.style.contains_absolute() {
            let area = padding_box(fragment).translate(x, y);
            around.contain(area, &fragment.style, fragment.style.writing == around.writing);
        }
        let mut corner = [rect.x, rect.y];
        if fragment.style.writing != around.writing && !fragment.children.is_empty() {
            around = around.turned(rect, fragment.style.writing);
            corner = [0.0; 2];
        }
        if fragment.children.summary().is_open {
            let split = split_boxes(&fragment.children);
            fragment.children.edit(|children| self.settle_all(children, &split, corner, around));
        }
    }

    #[inline(never)]
    fn settle_all(
        &self,
        children: &mut [Fragment],
        split: &[(NodeId, Rect)],
        [x, y]: [f32; 2],
        around: Surroundings,
    ) {
        for child in children {
            let mut around = around;
            if let Some((_, area)) = split.iter().find(|(node, _)| child.node == Some(*node)) {
                around.contain(area.translate(x, y), &child.style, true);
                let [x, y] = [x + child.rect.x, y + child.rect.y];
                if child.children.summary().is_open {
                    child.children.edit(|inner| {
                        inner.iter_mut().for_each(|inner| self.settle(inner, x, y, around));
                    });
                }
                continue;
            }
            self.settle(child, x, y, around);
        }
    }

    /// Lays out an absolutely positioned box and places its border box, in the
    /// same coordinates as `containing` and `place`:
    /// <https://drafts.csswg.org/css-position/#abspos-layout>
    fn absolute(
        &self,
        node: &BoxNode,
        (containing, ends): (Rect, [bool; 2]),
        place: Rect,
        align: [f32; 2],
    ) -> Fragment {
        let style = &node.style;
        let Rect { width, height, .. } = containing;
        let Edges { top, right, bottom, left } = &style.inset;
        let (left, right) = (left.resolve(width), right.resolve(width));
        let (top, bottom) = (top.resolve(height), bottom.resolve(height));
        let margin = style.margin.map(|m| m.resolve(width).unwrap_or(0.0));
        let inset = inset(style, width);
        let (horizontal, vertical) = (inset.left + inset.right, inset.top + inset.bottom);

        // Without either, the box can reach from its own place to the edge.
        let taken = match (left, right) {
            (None, None) => match align[0] {
                0.0 => place.x - containing.x,
                1.0 => containing.x + width - place.x - place.width,
                _ => 0.0,
            },
            _ => left.unwrap_or(0.0) + right.unwrap_or(0.0),
        };
        let given = width - taken - margin.left - margin.right - horizontal;
        let sizing = if left.is_some() && right.is_some() { Sizing::Stretch } else { Sizing::ShrinkToFit };
        let mut content = self.content_width(node, (width, Some(height)), given.max(0.0), sizing);
        let size = |size: &Size| match size {
            Size::Stretch => Some(height).map(|height| {
                let ends = top.unwrap_or(0.0) + bottom.unwrap_or(0.0);
                (height - ends - margin.top - margin.bottom - vertical).max(0.0)
            }),
            size => content_size(size, Some(height), vertical, style),
        };
        let clamp = |content: f32| {
            let content = content.min(size(&style.max_height).unwrap_or(f32::INFINITY));
            content.max(size(&style.min_height).unwrap_or(0.0))
        };
        let proportion = Proportion::new(style, node.replaced.as_ref(), &inset);
        let mut filled = match (top, bottom, &style.height, node.replaced) {
            (.., Size::Stretch, _) => size(&Size::Stretch).map(clamp),
            (Some(_), Some(_), Size::Auto, None) => size(&Size::Stretch).map(clamp),
            _ => None,
        };
        if let Some(proportion) = proportion
            && let Some(height) = filled
        {
            if style.width == Size::Auto && sizing == Sizing::ShrinkToFit {
                let across = |size: &Size| content_size(size, Some(width), horizontal, style);
                let least = across(&style.min_width).unwrap_or_else(|| match style.overflow_x.scrolls() {
                    true => 0.0,
                    false => self.intrinsic(node, Intrinsic::Min),
                });
                let most = across(&style.max_width).unwrap_or(f32::INFINITY);
                content = proportion.across(height).min(most).max(least);
            } else if style.height == Size::Auto {
                // The width is known, so the ratio decides.
                filled = None;
            }
        }
        let mut space = Space::new(width, Some(height), Sizing::ShrinkToFit, true);
        space.exact_width = Some(content + horizontal);
        space.exact_height = filled.map(|filled| filled + vertical);
        let mut fragment = self.block(node, space).fragment;

        let x = Line {
            start: left,
            end: right,
            containing: [containing.x, width],
            place: [place.x, place.width],
            align: align[0],
            size: fragment.rect.width,
            margins: [&style.margin.left, &style.margin.right],
            basis: width,
            keep_start: true,
            reverse: ends[0],
        };
        let y = Line {
            start: top,
            end: bottom,
            containing: [containing.y, height],
            place: [place.y, place.height],
            align: align[1],
            size: fragment.rect.height,
            margins: [&style.margin.top, &style.margin.bottom],
            basis: width,
            keep_start: false,
            reverse: ends[1],
        };
        (fragment.rect.x, fragment.rect.y) = (x.position(), y.position());
        fragment
    }
}

/// One axis of an absolutely positioned box. Pairs are a start and a length,
/// or a start and an end.
struct Line<'a> {
    start: Option<f32>,
    end: Option<f32>,
    containing: [f32; 2],
    place: [f32; 2],
    align: f32,
    size: f32,
    margins: [&'a Size; 2],
    /// What percentages in margins refer to.
    basis: f32,
    /// Whether a box that is too large for its margins stays at the start.
    keep_start: bool,
    /// Whether the start gives way if there is too much of everything.
    reverse: bool,
}

impl Line<'_> {
    /// Where the border box starts.
    fn position(&self) -> f32 {
        let [before, after] = self.margins.map(|m| m.resolve(self.basis));
        let [origin, length] = self.containing;
        let (first, last) = (before.unwrap_or(0.0), after.unwrap_or(0.0));
        match (self.start, self.end) {
            (Some(start), Some(end)) => {
                let spare = length - start - end - self.size - first - last;
                let before = match (before, after) {
                    (None, None) if spare < 0.0 && self.keep_start => {
                        if self.reverse {
                            spare
                        } else {
                            0.0
                        }
                    }
                    (None, None) => spare / 2.0,
                    (None, Some(_)) => spare,
                    (Some(_), Some(_)) if self.reverse => first + spare,
                    (Some(before), _) => before,
                };
                origin + start + before
            }
            (Some(start), None) => origin + start + first,
            (None, Some(end)) => origin + length - end - last - self.size,
            (None, None) => {
                let [origin, length] = self.place;
                origin + (length - self.size - first - last) * self.align + first
            }
        }
    }
}

fn padding_box(fragment: &Fragment) -> Rect {
    let (rect, border) = (fragment.rect, fragment.border);
    Rect {
        x: rect.x + border.left,
        y: rect.y + border.top,
        width: (rect.width - border.left - border.right).max(0.0),
        height: (rect.height - border.top - border.bottom).max(0.0),
    }
}

/// Inline boxes that contain absolutely positioned ones and take up several
/// lines, each with the area from its start to its end.
fn split_boxes(lines: &[Fragment]) -> Vec<(NodeId, Rect)> {
    let mut found: Vec<(NodeId, Rect)> = Vec::new();
    for fragment in lines {
        let inline = matches!(fragment.content, FragmentContent::Box) && fragment.ends != [true; 2];
        let Some(node) = fragment.node.filter(|_| inline && fragment.style.contains_absolute()) else {
            continue;
        };
        let area = padding_box(fragment);
        match found.iter_mut().find(|(other, _)| *other == node) {
            Some((_, whole)) => {
                whole.width = (area.x + area.width - whole.x).max(0.0);
                whole.height = (area.y + area.height - whole.y).max(0.0);
            }
            None => found.push((node, area)),
        }
    }
    found
}
