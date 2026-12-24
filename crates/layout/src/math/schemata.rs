//! Fractions, roots and scripts:
//! <https://w3c.github.io/mathml-core/#general-layout-schemata>

use super::{Around as Basis, Operator, Padding, Piece, Sheet, Stretch, Written, core, piece_of_text};
use crate::block::Layout;
use crate::boxes::BoxNode;
use crate::{Fragment, FragmentContent, Rect};
use spook_css::{ComputedStyle, Display, Edges};
use spook_text::{FontMetrics, Growth, Ink, MathConstant as C, Stretched};
use std::rc::Rc;

type Nodes<'a> = &'a [Rc<BoxNode>];

/// A line of the color of the text.
fn rule(style: &ComputedStyle, width: f32, height: f32) -> Fragment {
    let mut own = ComputedStyle::inheriting(style);
    own.display = Display::Block;
    own.background_color = style.color;
    Fragment {
        scrolling: None,
        node: None,
        style: Rc::new(own),
        rect: Rect { x: 0.0, y: 0.0, width, height },
        border: Edges::default(),
        ends: [true; 2],
        content: FragmentContent::Box,
        children: Vec::new().into(),
        cut: None,
        breaking: None,
    }
}

/// Whether an operator is drawn larger than its text.
fn is_large(core: Option<&Rc<Operator>>) -> bool {
    core.is_some_and(|core| core.entry().large)
}

impl Layout<'_> {
    pub(super) fn fraction(
        &self,
        style: &ComputedStyle,
        nodes: Nodes,
        bar: &Written,
        stretch: Stretch,
        basis: Basis,
        width: Option<f32>,
    ) -> Sheet {
        let own = |constant| self.constant(style, constant);
        let by_style = |compact, normal| own(if style.math.compact { compact } else { normal });
        let default = own(C::FractionRuleThickness);
        let bar = self.written(style, bar).map_or(default, |bar| bar.resolve(default)).max(0.0);
        let top = self.piece(&nodes[0], stretch, basis);
        let bottom = self.piece(&nodes[1], Stretch::None, basis);
        let axis = own(C::AxisHeight);
        let (mut up, mut down);
        if bar > 0.0 {
            up = by_style(C::FractionNumeratorShiftUp, C::FractionNumeratorDisplayStyleShiftUp).max(
                axis + bar / 2.0
                    + by_style(C::FractionNumeratorGapMin, C::FractionNumDisplayStyleGapMin)
                    + top.ink[1],
            );
            down = by_style(C::FractionDenominatorShiftDown, C::FractionDenominatorDisplayStyleShiftDown)
                .max(
                    bar / 2.0
                        + by_style(C::FractionDenominatorGapMin, C::FractionDenomDisplayStyleGapMin)
                        + bottom.ink[0]
                        - axis,
                );
        } else {
            up = by_style(C::StackTopShiftUp, C::StackTopDisplayStyleShiftUp);
            down = by_style(C::StackBottomShiftDown, C::StackBottomDisplayStyleShiftDown);
            let gap = (down - bottom.ink[0]) + (up - top.ink[1]);
            let missing = by_style(C::StackGapMin, C::StackDisplayStyleGapMin) - gap;
            if missing > 0.0 {
                (up, down) = (up + missing / 2.0, down + missing / 2.0);
            }
        }
        let own_width = top.width.max(bottom.width);
        let width = width.unwrap_or(own_width);
        let mut sheet = Sheet { width, below: 0.0, above: f32::NEG_INFINITY, ..Sheet::default() };
        for (piece, y) in [(top, -up), (bottom, down)] {
            let x = (width - piece.width) / 2.0;
            sheet.place(piece, x, y);
        }
        if bar > 0.0 {
            sheet.grow(axis + bar / 2.0, bar / 2.0 - axis);
            sheet.draw(rule(style, width, bar), 0.0, -axis - bar / 2.0);
        }
        sheet
    }

    /// Lays out a root. What it is of comes first, then its index, if any.
    pub(super) fn root_of(&self, node: &BoxNode, nodes: Nodes, basis: Basis) -> Sheet {
        let style = &node.style;
        let own = |constant| self.constant(style, constant);
        let base = self.piece(&nodes[0], Stretch::None, basis);
        let gap = own(match style.math.compact {
            true => C::RadicalVerticalGap,
            false => C::RadicalDisplayStyleVerticalGap,
        });
        let (bar, extra) = (own(C::RadicalRuleThickness), own(C::RadicalExtraAscender));
        let font = style.font();
        let target = bar + gap + base.ink[0] + base.ink[1];
        let sign = self.shaper.stretch(&font, ('√', style.rtl), Growth::Down, target);
        let Stretched { shaped, ink: Ink { above, below, .. } } = sign.unwrap_or_else(|| {
            let shaped = self.shaper.shape_in(&font, "√", Some(style.rtl));
            Stretched { ink: self.shaper.ink(&font, &shaped), shaped }
        });

        let top = base.above.max(base.ink[0] + gap + bar + extra);
        let bottom = base.below.max(above + below + extra - top);
        let mut sheet = Sheet { above: top, below: bottom, ..Sheet::default() };
        let mut x = 0.0;
        if let Some(index) = nodes.get(1) {
            let index = self.piece(index, Stretch::None, basis);
            let raise = own(C::RadicalDegreeBottomRaisePercent) * (top + bottom) + index.below - bottom;
            let before = own(C::RadicalKernBeforeDegree).max(0.0);
            x = before + index.width + own(C::RadicalKernAfterDegree).max(-index.width);
            sheet.place(index, before, -raise);
        }
        let metrics = FontMetrics { ascent: above, descent: below, ..self.shaper.metrics(&font) };
        let (sign_width, width) = (shaped.width, base.width);
        let mut sign = piece_of_text(node, "√", shaped, metrics, style.rtl);
        sign.node = None;
        sheet.draw(sign, x, above + extra - top);
        x += sign_width;
        sheet.draw(rule(style, width, bar), x, extra - top);
        sheet.place(base, x, 0.0);
        sheet.width = x + width;
        sheet
    }

    pub(super) fn padded(
        &self,
        style: &ComputedStyle,
        nodes: Nodes,
        padding: &Padding,
        stretch: Stretch,
        basis: Basis,
    ) -> Sheet {
        let read = |value| self.pixels(style, value);
        let inside = self.piece(&nodes[0], stretch, basis);
        let above = read(&padding.above).map_or(inside.above, |size| size.max(0.0));
        let below = read(&padding.below).map_or(inside.below, |size| size.max(0.0));
        let (x, raise) = (read(&padding.before).unwrap_or(0.0).max(0.0), read(&padding.raise).unwrap_or(0.0));
        let mut sheet = Sheet { width: inside.width, ..Sheet::default() };
        sheet.place(inside, x, -raise);
        (sheet.above, sheet.below) = (above, below);
        sheet
    }

    /// Puts pairs of scripts after the first box, and those from `before` on in
    /// front of it.
    pub(super) fn scripts(
        &self,
        style: &ComputedStyle,
        nodes: Nodes,
        (pairs, before, divider): (&[[Option<usize>; 2]], usize, Option<usize>),
        stretch: Stretch,
        basis: Basis,
    ) -> Sheet {
        let own = |constant| self.constant(style, constant);
        let base = self.piece(&nodes[0], stretch, basis);
        // Only one of the scripts keeps clear of what leans.
        let lean = if is_large(core(&nodes[0])) { [-base.lean, 0.0] } else { [0.0, base.lean] };
        let mut laid: Vec<[Option<Piece>; 2]> = pairs
            .iter()
            .map(|pair| pair.map(|index| Some(self.piece(&nodes[index?], Stretch::None, basis))))
            .collect();
        let (mut down, mut up) = (0.0f32, 0.0f32);
        for [sub, sup] in &laid {
            let mut own_down = sub.as_ref().map(|sub| {
                own(C::SubscriptShiftDown)
                    .max(sub.ink[0] - own(C::SubscriptTopMax))
                    .max(own(C::SubscriptBaselineDropMin) + base.ink[1])
            });
            let mut own_up = sup.as_ref().map(|sup| {
                let is_cramped = style.math.cramped;
                own(if is_cramped { C::SuperscriptShiftUpCramped } else { C::SuperscriptShiftUp })
                    .max(own(C::SuperscriptBottomMin) + sup.ink[1])
                    .max(base.ink[0] - own(C::SuperscriptBaselineDropMax))
            });
            if let (Some(sub), Some(sup), Some(down), Some(up)) = (sub, sup, &mut own_down, &mut own_up) {
                let least = own(C::SubSuperscriptGapMin);
                let gap = (*down - sub.ink[0]) + (*up - sup.ink[1]);
                if gap < least {
                    let room = own(C::SuperscriptBottomMaxWithSubscript) - (*up - sup.ink[1]);
                    let raise = room.min(least - gap).max(0.0);
                    *up += raise;
                    *down += least - gap - raise;
                }
            }
            (down, up) = (down.max(own_down.unwrap_or(0.0)), up.max(own_up.unwrap_or(0.0)));
        }
        let space = own(C::SpaceAfterScript);
        let after = laid.split_off(before.min(laid.len()));
        let (after, before) = (laid, after);
        let mut sheet = Sheet { above: f32::NEG_INFINITY, below: f32::NEG_INFINITY, ..Sheet::default() };
        let shifts = [down, -up];
        let mut x = 0.0;
        for pair in before {
            x += space;
            let widest = pair.iter().flatten().map(|piece| piece.width).fold(0.0, f32::max);
            for (piece, y) in pair.into_iter().zip(shifts) {
                if let Some(piece) = piece {
                    let start = x + widest - piece.width;
                    sheet.place(piece, start, y);
                }
            }
            x += widest;
        }
        let (width, middle) = (base.width, (base.below - base.above) / 2.0);
        let first = sheet.fragments.len();
        sheet.place(base, x, 0.0);
        // Painting follows the order of the elements.
        sheet.fragments[..=first].rotate_right(1);
        if let Some(divider) = divider {
            let mut divider = self.piece(&nodes[divider], Stretch::None, basis);
            sheet.put(&mut divider, x, 0.0);
            divider.fragment.rect.y = middle - divider.fragment.rect.height / 2.0;
            sheet.fragments.push(divider.fragment);
        }
        x += width;
        for pair in after {
            let mut widest = 0.0f32;
            for ((piece, y), lean) in pair.into_iter().zip(shifts).zip(lean) {
                if let Some(piece) = piece {
                    widest = widest.max(piece.width + lean);
                    sheet.place(piece, x + lean, y);
                }
            }
            x += widest + space;
        }
        sheet.width = x;
        sheet
    }

    /// Puts boxes under and over the first one.
    pub(super) fn limits(
        &self,
        style: &ComputedStyle,
        nodes: Nodes,
        (scripts, accents): ([Option<usize>; 2], [bool; 2]),
        stretch: Stretch,
        basis: Basis,
    ) -> Sheet {
        let own = |constant| self.constant(style, constant);
        let grows =
            |node: &BoxNode| core(node).is_some_and(|core| core.entry().stretchy && core.is_horizontal());
        let mut pieces: Vec<Option<Piece>> = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| match stretch {
                _ if index == 0 && stretch != Stretch::None => Some(self.piece(node, stretch, basis)),
                _ => (!grows(node)).then(|| self.piece(node, Stretch::None, basis)),
            })
            .collect();
        if pieces.iter().any(Option::is_none) {
            let widest =
                |pieces: &[Option<Piece>]| pieces.iter().flatten().map(|piece| piece.width).reduce(f32::max);
            let target = widest(&pieces).unwrap_or_else(|| {
                let alone = nodes.iter().map(|node| Some(self.piece(node, Stretch::Across(0.0), basis)));
                widest(&alone.collect::<Vec<_>>()).unwrap_or(0.0)
            });
            for (piece, node) in pieces.iter_mut().zip(nodes) {
                if piece.is_none() {
                    *piece = Some(self.piece(node, Stretch::Across(target), basis));
                }
            }
        }
        let mut take = |index: Option<usize>| pieces[index?].take();
        let Some(base) = take(Some(0)) else { return Sheet::default() };
        let [under, over] = scripts.map(&mut take);
        let of_base = core(&nodes[0]);
        let is_large = is_large(of_base);
        let lean = if is_large { base.lean / 2.0 } else { 0.0 };
        let is_wide = grows(&nodes[0]);

        // Everything is around the middle of the base.
        let ends = |piece: &Option<Piece>, lean: f32| {
            piece.as_ref().map_or([0.0; 2], |piece| [lean - piece.width / 2.0, lean + piece.width / 2.0])
        };
        let all = [[-base.width / 2.0, base.width / 2.0], ends(&under, -lean), ends(&over, lean)];
        let start = all.iter().map(|ends| ends[0]).fold(f32::INFINITY, f32::min);
        let end = all.iter().map(|ends| ends[1]).fold(f32::NEG_INFINITY, f32::max);

        let ink = base.ink;
        let mut sheet = Sheet { width: end - start, ..Sheet::default() };
        (sheet.above, sheet.below) = (base.above, base.below);
        sheet.place(base, all[0][0] - start, 0.0);
        if let Some(under) = under {
            let (shift, extra) = if is_large {
                let gap = own(C::LowerLimitGapMin) + under.above;
                (own(C::LowerLimitBaselineDropMin).max(gap), 0.0)
            } else if is_wide {
                let gap = own(C::StretchStackGapBelowMin) + under.above;
                (own(C::StretchStackBottomShiftDown).max(gap), 0.0)
            } else {
                let gap = if accents[0] { 0.0 } else { own(C::UnderbarVerticalGap) };
                (gap + under.above, own(C::UnderbarExtraDescender))
            };
            let below = under.below;
            let y = ink[1] + shift;
            sheet.place(under, all[1][0] - start, y);
            sheet.grow(f32::NEG_INFINITY, y + below + extra);
        }
        if let Some(over) = over {
            let (shift, extra) = if is_large {
                let gap = own(C::UpperLimitGapMin) + over.below;
                (own(C::UpperLimitBaselineRiseMin).max(gap), 0.0)
            } else if is_wide {
                let gap = own(C::StretchStackGapAboveMin) + over.below;
                (own(C::StretchStackTopShiftUp).max(gap), 0.0)
            } else {
                let gap = match accents[1] {
                    true => (own(C::AccentBaseHeight) - ink[0]).max(0.0),
                    false => own(C::OverbarVerticalGap),
                };
                (gap + over.below, own(C::OverbarExtraAscender))
            };
            let above = over.above;
            let y = ink[0] + shift;
            sheet.place(over, all[2][0] - start, -y);
            sheet.grow(y + above + extra, f32::NEG_INFINITY);
        }
        sheet
    }
}
