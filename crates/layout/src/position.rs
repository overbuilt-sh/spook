//! Positioned boxes: <https://drafts.csswg.org/css-position/>
//!
//! Layout leaves a placeholder where an absolutely positioned box would go by
//! itself. Once everything else has its place, a walk from the root replaces
//! the placeholders, so that every containing block is known when it is needed.
//!
//! Known gap: `sticky` boxes scroll with the page.

use crate::block::{Intrinsic, Layout, Sizing, Space, content_size, inset};
use crate::boxes::BoxNode;
use crate::fragment::OutOfFlow;
use crate::replaced::Proportion;
use crate::{Fragment, FragmentContent, Rect};
use spook_css::{ComputedStyle, Edges, Position, Size, Viewport};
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
        content: FragmentContent::OutOfFlow(OutOfFlow { node: node.clone(), align, area: None }),
        children: Vec::new(),
    }
}

/// What applies to a fragment because of those around it. Rectangles are in
/// page coordinates.
#[derive(Clone, Copy)]
pub struct Surroundings {
    /// Containing blocks for `position: absolute` and `fixed`.
    absolute: Rect,
    fixed: Rect,
    /// Whether lines in those two start on the right.
    absolute_rtl: bool,
    fixed_rtl: bool,
    /// How far down content can show, in each of the two and in the flow.
    absolute_end: f32,
    flow_end: f32,
    fixed_to_window: bool,
    /// Whether the two are known yet.
    is_known: [bool; 2],
    /// Whether this stays put when the page scrolls.
    pinned: bool,
}

impl Surroundings {
    pub fn new(viewport: Viewport) -> Self {
        let window = Rect { x: 0.0, y: 0.0, width: viewport.width, height: viewport.height };
        let far = f32::INFINITY;
        Self {
            absolute: window,
            fixed: window,
            absolute_rtl: false,
            fixed_rtl: false,
            absolute_end: far,
            flow_end: far,
            fixed_to_window: true,
            is_known: [true; 2],
            pinned: false,
        }
    }

    /// For content whose place on the page is not known yet. What is not
    /// positioned in one of its own boxes stays a placeholder.
    pub fn unknown() -> Self {
        Self { is_known: [false; 2], ..Self::new(Viewport { width: 0.0, height: 0.0 }) }
    }
}

impl Layout<'_> {
    /// Replaces the placeholders in `fragment`, whose parent is at `x`, `y`.
    /// Returns how far down the page anything reaches.
    pub fn settle(&self, fragment: &mut Fragment, x: f32, y: f32, mut around: Surroundings) -> f32 {
        if let FragmentContent::OutOfFlow(OutOfFlow { node, align, area }) = &fragment.content {
            if !around.is_known[usize::from(node.style.position == Position::Fixed)] {
                return 0.0;
            }
            let (mut containing, rtl) = if node.style.position == Position::Fixed {
                around.pinned |= around.fixed_to_window;
                (around.fixed, around.fixed_rtl)
            } else {
                around.flow_end = around.absolute_end;
                (around.absolute, around.absolute_rtl)
            };
            let mut place = fragment.rect.translate(x, y);
            if let Some([across, down]) = area {
                let edges = |origin: f32, [start, end]: [Option<f32>; 2], from: f32, length: f32| {
                    let start = start.map_or(from, |at| origin + at);
                    let end = end.map_or(from + length, |at| origin + at);
                    (start, (end - start).max(0.0))
                };
                (containing.x, containing.width) = edges(place.x, *across, containing.x, containing.width);
                (containing.y, containing.height) = edges(place.y, *down, containing.y, containing.height);
                place = containing;
            }
            let mut laid = self.absolute(node, (containing, rtl), place, *align);
            laid.shift([-x, -y]);
            *fragment = laid;
        }
        let rect = fragment.rect.translate(x, y);
        let mut end = if around.pinned { 0.0 } else { (rect.y + rect.height).min(around.flow_end) };
        if let Some(clip) = fragment.clip() {
            around.flow_end = around.flow_end.min(y + clip.rect.y + clip.rect.height);
        }
        if fragment.is_box() && fragment.style.contains_absolute() {
            let area = padding_box(fragment).translate(x, y);
            self.contain(&mut around, area, &fragment.style);
        }
        let split = split_boxes(&fragment.children);
        for child in &mut fragment.children {
            let mut around = around;
            if let Some((_, area)) = split.iter().find(|(node, _)| child.node == Some(*node)) {
                self.contain(&mut around, area.translate(rect.x, rect.y), &child.style);
                let mut child_end = 0.0f32;
                for inner in &mut child.children {
                    let (x, y) = (rect.x + child.rect.x, rect.y + child.rect.y);
                    child_end = child_end.max(self.settle(inner, x, y, around));
                }
                end = end.max(child_end);
                continue;
            }
            end = end.max(self.settle(child, rect.x, rect.y, around));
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

    fn contain(&self, around: &mut Surroundings, area: Rect, style: &ComputedStyle) {
        (around.absolute, around.absolute_rtl) = (area, style.rtl);
        around.absolute_end = around.flow_end;
        around.is_known[0] = true;
        if style.contains_fixed() {
            (around.fixed, around.fixed_rtl) = (area, style.rtl);
            around.fixed_to_window = false;
            around.is_known[1] = true;
        }
    }

    /// Lays out an absolutely positioned box and places its border box, in the
    /// same coordinates as `containing` and `place`:
    /// <https://drafts.csswg.org/css-position/#abspos-layout>
    fn absolute(
        &self,
        node: &BoxNode,
        (containing, rtl): (Rect, bool),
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
            reverse: rtl,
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
            reverse: false,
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
