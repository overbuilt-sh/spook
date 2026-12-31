//! Gap decorations use the positions after alignment, before relative offsets.
//! <https://drafts.csswg.org/css-gaps-1/#gap-decoration>
use crate::block::Contents;
use crate::breaks::Groups;
use crate::columns::anonymous;
use crate::table::Border;
use crate::{Fragment, FragmentContent, Rect, Segment};
use spook_css::columns::{ColumnStyle, Rules};
use spook_css::{BorderStyle, ComputedStyle};

pub struct Decorations<'a> {
    style: &'a ComputedStyle,
    columns: &'a ColumnStyle,
    segments: Vec<Segment>,
}

/// An adjoining gap's extent and the width of its painted decoration.
#[derive(Clone, Copy, Default)]
pub struct Crossing {
    pub gap: f32,
    pub width: f32,
}

impl Crossing {
    pub fn new(gap: f32, rules: &Rules, index: usize, count: usize) -> Self {
        let rule = rules.at(index, count);
        let width =
            if matches!(rule.style, BorderStyle::None | BorderStyle::Hidden) { 0. } else { rule.width };
        Self { gap, width }
    }
}

impl<'a> Decorations<'a> {
    pub fn new(style: &'a ComputedStyle) -> Option<Self> {
        let columns = style.columns.as_deref()?;
        (columns.rule.visible() || columns.row_rule.visible()).then(|| Self {
            style,
            columns,
            segments: Vec::new(),
        })
    }

    pub fn rules(&self, horizontal: bool) -> &'a Rules {
        if horizontal { &self.columns.row_rule } else { &self.columns.rule }
    }

    /// Draw a gap along its centerline, excluding the union of any interruptions.
    pub fn line(
        &mut self,
        horizontal: bool,
        index: usize,
        count: usize,
        center: f32,
        range: [f32; 2],
        cuts: &mut [[f32; 2]],
    ) {
        self.between(horizontal, (index, count), center, range, cuts, [Crossing::default(); 2]);
    }

    pub fn between(
        &mut self,
        horizontal: bool,
        (index, count): (usize, usize),
        center: f32,
        range: [f32; 2],
        cuts: &mut [[f32; 2]],
        ends: [Crossing; 2],
    ) {
        let rule = self.rules(horizontal).at(index, count);
        let width = rule.width;
        if width <= 0. || matches!(rule.style, BorderStyle::None | BorderStyle::Hidden) {
            return;
        }
        let border = Border { width, style: rule.style, color: self.style.gap_rule_color(rule.color) };
        let offset = center - width / 2.;
        let [mut start, end] = range;
        let rules = self.rules(horizontal);
        let crossing = self.rules(!horizontal);
        let inset = |right: bool, Crossing { gap, width }: Crossing| {
            let edge = usize::from(right ^ (horizontal && self.style.rtl));
            let junction = width > 0.;
            match &rules.insets[edge + 2 * usize::from(junction)] {
                Some(value) => value.resolve(gap),
                None if junction => -(gap + width) / 2.,
                None => 0.,
            }
        };
        let mut before = ends[0];
        cuts.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
        // Overlapping gutters on opposite sides of the same line form
        // one junction. Percentage offsets use the width of their union.
        let mut merged = 0;
        for i in 0..cuts.len() {
            let [a, b] = cuts[i];
            if merged > 0 && a <= cuts[merged - 1][1] {
                cuts[merged - 1][1] = cuts[merged - 1][1].max(b);
            } else {
                cuts[merged] = [a, b];
                merged += 1;
            }
        }
        for (i, [stop, resume]) in cuts[..merged].iter().copied().chain([[end, end]]).enumerate() {
            let at = if horizontal && self.style.rtl { merged.saturating_sub(i + 1) } else { i };
            let after = if stop >= end {
                ends[1]
            } else {
                Crossing::new((resume - stop).max(0.), crossing, at, merged)
            };
            let from = start + inset(false, before);
            let length = stop.min(end) - inset(true, after) - from;
            if stop > start && length > 0. {
                let rect = if horizontal {
                    Rect { x: from, y: offset, width: length, height: width }
                } else {
                    Rect { x: offset, y: from, width, height: length }
                };
                self.segments.push(Segment { rect, horizontal, border });
            }
            if resume > start {
                start = resume;
                before = after;
            }
            if start >= end {
                break;
            }
        }
    }

    pub fn fragment(mut self) -> Option<Fragment> {
        if self.segments.is_empty() {
            return None;
        }
        self.segments.sort_by_key(|s| s.horizontal != self.columns.column_over_row);
        let content = FragmentContent::Lines(self.segments.into());
        Some(Fragment { content, ..Fragment::plain(anonymous(self.style).into(), Rect::default()) })
    }

    pub fn paint(self, contents: &mut Contents) {
        let Some(lines) = self.fragment() else {
            return;
        };
        // Decorations paint above the container background and below its items.
        contents.fragments.insert(0, lines);
        let shift = |index: &mut usize| *index += 1;
        match &mut contents.groups {
            Groups::Rows(rows) => rows.iter_mut().flat_map(|r| &mut r.children).for_each(shift),
            Groups::Lanes(lanes) => lanes.iter_mut().flatten().for_each(shift),
            Groups::Spans(spans) => spans.iter_mut().for_each(|(index, _)| shift(index)),
            Groups::Unknown => {}
        }
    }
}
