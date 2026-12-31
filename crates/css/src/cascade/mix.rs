//! What is between the styles of two moments:
//! <https://drafts.csswg.org/css-values/#combining-values>

use super::computed::{ComputedStyle, grid_edge};
use crate::values::background::{BackgroundStyle, LayerPart};
use crate::values::border_image::{self, BorderImagePart, EdgeSize};
use crate::values::columns::ColumnStyle;
use crate::values::contain::ContentVisibility;
use crate::values::decoration::{Inset, Thickness};
use crate::values::filter::Filter;
use crate::values::font::{self, Setting};
use crate::values::grid::{Breadth, Run, Section, Sections, Template, Track};
use crate::values::inline::Shift;
use crate::values::mix::{How, positive};
use crate::values::route::Facing;
use crate::values::scroll::ScrollPart;
use crate::values::svg::{SvgColor, SvgProperty, SvgValue};
use crate::values::text::{TabSize, TextIndent};
use crate::values::transform::{self, OffsetPosition, TransformStyle};
use crate::values::{
    AspectRatio, ClipMargin, Color, Display, FontStyle, LengthPercentage, LineHeight, Longhand, Size,
};
use std::rc::Rc;

/// What came of mixing a property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mixed {
    /// Both values are the same.
    Same,
    Smooth,
    /// There is nothing between the two, so it is one of them.
    Discrete,
}

/// Mixes one value, unless that would be for nothing.
fn put<T: Clone + PartialEq>(
    slot: &mut T,
    a: &T,
    b: &T,
    how: How,
    mix: impl FnOnce(&T, &T) -> Option<T>,
) -> Mixed {
    if a == b && matches!(how, How::Between(_)) {
        slot.clone_from(a);
        return Mixed::Same;
    }
    match mix(a, b) {
        Some(value) => {
            *slot = value;
            Mixed::Smooth
        }
        None => {
            slot.clone_from(how.either(a, b));
            Mixed::Discrete
        }
    }
}

/// Mixes colors that are `currentcolor` if there is none. On both sides, that
/// follows the color of the text by itself.
fn put_color(slot: &mut Option<Color>, [a, b]: [Option<Color>; 2], currents: [Color; 2], how: How) -> Mixed {
    let ends = [a.unwrap_or(currents[0]), b.unwrap_or(currents[1])];
    if matches!(how, How::Between(_)) && (a.or(b).is_none() || ends[0] == ends[1]) {
        *slot = a;
        return Mixed::Same;
    }
    *slot = Some(how.color(ends[0], ends[1]));
    Mixed::Smooth
}

/// Mixes values that have to be there on both sides, or on none.
fn both<T>(a: Option<T>, b: Option<T>, mix: impl FnOnce(T, T) -> T) -> Option<Option<T>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(Some(mix(a, b))),
        (None, None) => Some(None),
        _ => None,
    }
}

fn whole(how: How, a: u32, b: u32, least: f32) -> u32 {
    how.number(a as f32, b as f32).round().max(least) as u32
}

/// Halves go up, also below zero:
/// <https://drafts.csswg.org/css-values-4/#combine-integers>
fn integer(how: How, a: i32, b: i32) -> i32 {
    (how.number(a as f32, b as f32) + 0.5).floor() as i32
}

const MIDDLE: [LengthPercentage; 2] = [const { LengthPercentage::Percent(50.0) }; 2];

impl Longhand {
    /// Whether animations leave this alone.
    pub fn is_fixed(self) -> bool {
        matches!(
            self,
            Self::Motion(_)
                | Self::Direction
                | Self::InterpolateSize
                | Self::WritingMode
                | Self::TextOrientation
                | Self::TextCombine
                | Self::UnicodeBidi
                | Self::Contain
                | Self::ContainerType
                | Self::ContainerName
                | Self::WillChange
                | Self::Custom
                | Self::All
        )
    }
}

impl ComputedStyle {
    /// Whether two styles have the same value for a property.
    pub fn agrees(&self, other: &Self, property: Longhand) -> bool {
        if let Longhand::Named(id) = property {
            return id.name().is_none_or(|name| self.custom.get(&name) == other.custom.get(&name));
        }
        let with = |from: &Self| {
            let mut copy = self.clone();
            copy.copy(property, from);
            copy
        };
        let copy = with(other);
        // Taking a value can leave something empty where nothing was.
        copy == *self || copy == with(self)
    }

    /// Sets a property to what is between two styles, or to what they come to
    /// together.
    pub fn mix(&mut self, property: Longhand, a: &Self, b: &Self, how: How) -> Mixed {
        use Longhand as L;
        let number = |a: &f32, b: &f32| Some(how.number(*a, *b));
        let at_least_0 = |a: &f32, b: &f32| Some(how.number(*a, *b).max(0.0));
        let length = |a: &LengthPercentage, b: &LengthPercentage| Some(how.length(a, b));
        let size = |a: &Size, b: &Size| how.size(a, b);
        let keywords = b.interpolate_size && matches!(property, L::Width | L::Height);
        let extent = |a: &Size, b: &Size| {
            if keywords && let How::Between(at) = how {
                let keyword = |s: &Size| {
                    matches!(s, Size::Auto | Size::MinContent | Size::MaxContent | Size::FitContent)
                };
                let pair = match (a, b) {
                    (Size::Fixed(_), other) if keyword(other) => Some((b, a, 1.0 - at)),
                    (other, Size::Fixed(_)) if keyword(other) => Some((a, b, at)),
                    _ => None,
                };
                if let Some((basis, fixed, share)) = pair {
                    return Some(match share {
                        0.0 => basis.clone(),
                        1.0 => fixed.clone(),
                        _ => Size::Interpolated(Rc::new((basis.clone(), fixed.clone(), share))),
                    });
                }
            }
            Some(match how.size(a, b)? {
                Size::Fixed(length) => Size::Fixed(positive(length)),
                other => other,
            })
        };
        let color = |a: &_, b: &_| Some(how.color(*a, *b));
        let currents = [a.color, b.color];
        // These mix in another space than others.
        let modern = |property| {
            let [first, second] = [a, b].map(|style| style.exact_color(property));
            (first.is_modern() || second.is_modern()).then(|| match how {
                How::Between(_) if first == second => (first, Mixed::Same),
                _ => (how.any_color(first, second), Mixed::Smooth),
            })
        };
        match property {
            L::Color => {
                if let Some((color, mixed)) = modern(property) {
                    self.set_exact_color(property, color);
                    return mixed;
                }
                let same = a.written_color == b.written_color;
                self.written_color = a.written_color.clone().filter(|_| same && a.color == b.color);
                put(&mut self.color, &a.color, &b.color, how, color)
            }
            // They follow the color of the text by themselves.
            L::BackgroundColor | L::BorderColor(_)
                if a.made(property).is_some() && a.made(property) == b.made(property) =>
            {
                self.copy(property, a);
                Mixed::Same
            }
            L::BackgroundColor if a.background_follows && b.background_follows => {
                (self.background_color, self.background_follows) = (self.color, true);
                self.set_made(property, None);
                Mixed::Same
            }
            L::BorderColor(side) if *a.borders_follow.get(side) && *b.borders_follow.get(side) => {
                *self.border_color.side(side) = self.color;
                *self.borders_follow.side(side) = true;
                self.set_made(property, None);
                Mixed::Same
            }
            L::BackgroundColor => {
                if let Some((color, mixed)) = modern(property) {
                    self.set_exact_color(property, color);
                    return mixed;
                }
                self.background_follows = false;
                self.set_made(property, None);
                put(&mut self.background_color, &a.background_color, &b.background_color, how, color)
            }
            L::BorderColor(side) => {
                if let Some((color, mixed)) = modern(property) {
                    self.set_exact_color(property, color);
                    return mixed;
                }
                *self.borders_follow.side(side) = false;
                self.set_made(property, None);
                let ends = [a.border_color.get(side), b.border_color.get(side)];
                put(self.border_color.side(side), ends[0], ends[1], how, color)
            }
            L::Opacity => put(&mut self.opacity, &a.opacity, &b.opacity, how, |a, b| {
                Some(how.number(*a, *b).clamp(0.0, 1.0))
            }),
            L::Width => put(&mut self.width, &a.width, &b.width, how, extent),
            L::Height => put(&mut self.height, &a.height, &b.height, how, extent),
            L::MinWidth => put(&mut self.min_width, &a.min_width, &b.min_width, how, extent),
            L::MinHeight => put(&mut self.min_height, &a.min_height, &b.min_height, how, extent),
            L::MaxWidth => put(&mut self.max_width, &a.max_width, &b.max_width, how, extent),
            L::MaxHeight => put(&mut self.max_height, &a.max_height, &b.max_height, how, extent),
            L::FlexBasis => put(&mut self.flex.basis, &a.flex.basis, &b.flex.basis, how, extent),
            L::Margin(side) => put(self.margin.side(side), a.margin.get(side), b.margin.get(side), how, size),
            L::Inset(side) => put(self.inset.side(side), a.inset.get(side), b.inset.get(side), how, size),
            L::Padding(side) => {
                put(self.padding.side(side), a.padding.get(side), b.padding.get(side), how, |a, b| {
                    Some(positive(how.length(a, b)))
                })
            }
            L::BorderWidth(side) => {
                let ends = [a, b].map(|style| style.told_border_width.get(side));
                let mut width = 0.0;
                let mixed = put(&mut width, ends[0], ends[1], how, at_least_0);
                self.set_border_width(side, width);
                mixed
            }
            L::BorderRadius(corner) => {
                let at = usize::from(corner);
                put(&mut self.border_radius[at], &a.border_radius[at], &b.border_radius[at], how, |a, b| {
                    Some(how.lengths(a, b).map(positive))
                })
            }
            L::CornerShape(corner) => {
                let i = usize::from(corner);
                put(
                    &mut self.corner_shape[i],
                    &a.corner_shape[i],
                    &b.corner_shape[i],
                    how,
                    |a, b| match how {
                        How::Between(at) => Some(crate::corners::interpolate(*a, *b, at)),
                        How::Add | How::Accumulate => None,
                    },
                )
            }
            L::Transform | L::Translate | L::Rotate | L::Scale | L::TransformOrigin => {
                self.mix_transform(property, a, b, how)
            }
            L::Filter => put(&mut self.filters, &a.filters, &b.filters, how, |a, b| {
                let mixed =
                    how.filters(a.as_deref().unwrap_or(&[]), b.as_deref().unwrap_or(&[]), currents)?;
                Some((!mixed.is_empty()).then(|| mixed.into()))
            }),
            L::BackdropFilter => {
                put(&mut self.backdrop_filters, &a.backdrop_filters, &b.backdrop_filters, how, |a, b| {
                    let mixed =
                        how.filters(a.as_deref().unwrap_or(&[]), b.as_deref().unwrap_or(&[]), currents)?;
                    Some((!mixed.is_empty()).then(|| mixed.into()))
                })
            }
            L::BoxShadow | L::TextShadow => {
                let list = |style: &Self| match property {
                    L::BoxShadow => style.shadows.clone(),
                    _ => style.text_shadows.clone(),
                };
                let colors = [a.color, b.color];
                let slot = if property == L::BoxShadow { &mut self.shadows } else { &mut self.text_shadows };
                put(slot, &list(a), &list(b), how, |a, b| {
                    let mixed =
                        how.shadows(a.as_deref().unwrap_or(&[]), b.as_deref().unwrap_or(&[]), colors)?;
                    Some((!mixed.is_empty()).then(|| mixed.into()))
                })
            }
            L::Visibility => {
                let state = |style: &Self| (style.visible, style.table.collapsed);
                let mut slot = state(self);
                let mixed = put(&mut slot, &state(a), &state(b), how, |a, b| match how {
                    // Anything that is on its way can be seen.
                    How::Between(at) if a.0 || b.0 => Some(match at {
                        at if at <= 0.0 => *a,
                        at if at >= 1.0 => *b,
                        _ => (true, false),
                    }),
                    How::Between(_) => None,
                    _ => Some(*b),
                });
                (self.visible, self.table.collapsed) = slot;
                mixed
            }
            L::FontSize => {
                let mixed = put(&mut self.font_size, &a.font_size, &b.font_size, how, at_least_0);
                self.keyword_size = a.keyword_size && b.keyword_size;
                mixed
            }
            L::FontWeight => put(&mut self.font_weight, &a.font_weight, &b.font_weight, how, |a, b| {
                Some(how.number(*a, *b).clamp(1.0, 1000.0))
            }),
            L::FontStyle => put(&mut self.font_style, &a.font_style, &b.font_style, how, |a, b| {
                let is_italic = [a, b].contains(&&FontStyle::Italic);
                (!is_italic).then(|| FontStyle::leaning(how.number(a.angle(), b.angle())))
            }),
            L::FontStretch => put(&mut self.font_stretch, &a.font_stretch, &b.font_stretch, how, |a, b| {
                Some(how.number(*a, *b).max(0.0))
            }),
            L::LineHeight => put(&mut self.line_height, &a.line_height, &b.line_height, how, |a, b| {
                Some(match (a, b) {
                    (LineHeight::Px(a), LineHeight::Px(b)) => LineHeight::Px(how.number(*a, *b).max(0.0)),
                    (LineHeight::Number(a), LineHeight::Number(b)) => {
                        LineHeight::Number(how.number(*a, *b).max(0.0))
                    }
                    _ => return None,
                })
            }),
            L::LetterSpacing => put(
                &mut self.text.letter_spacing,
                &a.text.letter_spacing,
                &b.text.letter_spacing,
                how,
                length,
            ),
            L::WordSpacing => {
                put(&mut self.text.word_spacing, &a.text.word_spacing, &b.text.word_spacing, how, length)
            }
            L::OverflowClipMargin => {
                put(&mut self.clip_margin, &a.clip_margin, &b.clip_margin, how, |a, b| {
                    (a.area == b.area).then(|| ClipMargin { by: how.number(a.by, b.by), ..*b })
                })
            }
            L::TextIndent => put(&mut self.text_indent, &a.text_indent, &b.text_indent, how, |a, b| {
                let is_same = (a.hanging, a.each_line) == (b.hanging, b.each_line);
                is_same.then(|| TextIndent { length: how.length(&a.length, &b.length), ..b.clone() })
            }),
            L::TabSize => put(&mut self.text.tab_size, &a.text.tab_size, &b.text.tab_size, how, |a, b| {
                Some(match (a, b) {
                    (TabSize::Px(a), TabSize::Px(b)) => TabSize::Px(how.number(*a, *b).max(0.0)),
                    (TabSize::Spaces(a), TabSize::Spaces(b)) => TabSize::Spaces(how.number(*a, *b).max(0.0)),
                    _ => return None,
                })
            }),
            L::BorderSpacing => {
                put(&mut self.table.spacing, &a.table.spacing, &b.table.spacing, how, |a, b| {
                    Some(how.pair(*a, *b).map(|n| n.max(0.0)))
                })
            }
            L::UnderlineOffset => put(
                &mut self.text.underline_offset,
                &a.text.underline_offset,
                &b.text.underline_offset,
                how,
                |a, b| Some(Some(how.length(a.as_ref()?, b.as_ref()?))),
            ),
            L::DecorationColor | L::DecorationThickness | L::DecorationInset => {
                self.mix_decoration(property, a, b, how)
            }
            L::EmphasisColor => {
                let ends = [a.text.emphasis_color, b.text.emphasis_color];
                put_color(&mut self.text.emphasis_color, ends, currents, how)
            }
            L::BaselineShift => put(
                &mut self.vertical_align.shift,
                &a.vertical_align.shift,
                &b.vertical_align.shift,
                how,
                |a, b| match (a, b) {
                    (Shift::By(a), Shift::By(b)) => Some(Shift::By(how.length(a, b))),
                    _ => None,
                },
            ),
            L::Zoom => put(&mut self.zoom, &a.zoom, &b.zoom, how, |a, b| {
                let zoom = how.number(*a, *b);
                // Zero is as good as nothing.
                Some(if zoom > 1e-4 { zoom } else { 1.0 })
            }),
            L::ZIndex => put(&mut self.z_index, &a.z_index, &b.z_index, how, |a, b| {
                both(*a, *b, |a, b| integer(how, a, b))
            }),
            L::ReadingOrder => put(
                &mut self.flex.reading_order,
                &a.flex.reading_order,
                &b.flex.reading_order,
                how,
                |a, b| Some(integer(how, *a, *b)),
            ),
            L::Order => put(&mut self.flex.order, &a.flex.order, &b.flex.order, how, |a, b| {
                Some(integer(how, *a, *b))
            }),
            L::FlexLineCount => {
                put(&mut self.flex.line_count, &a.flex.line_count, &b.flex.line_count, how, |a, b| {
                    Some(whole(how, *a, *b, 1.0))
                })
            }
            L::FlexGrow => put(&mut self.flex.grow, &a.flex.grow, &b.flex.grow, how, at_least_0),
            L::FlexShrink => put(&mut self.flex.shrink, &a.flex.shrink, &b.flex.shrink, how, at_least_0),
            L::RowGap | L::ColumnGap => {
                let at = usize::from(property == L::ColumnGap);
                let gap = |style: &Self| {
                    let gap = if at == 0 { &style.flex.row_gap } else { &style.flex.column_gap };
                    (!style.flex.normal_gap[at]).then(|| gap.clone())
                };
                let mut slot = None;
                let mixed = put(&mut slot, &gap(a), &gap(b), how, |a, b| {
                    Some(Some(positive(how.length(a.as_ref()?, b.as_ref()?))))
                });
                self.flex.normal_gap[at] = slot.is_none();
                let gap = if at == 0 { &mut self.flex.row_gap } else { &mut self.flex.column_gap };
                *gap = slot.unwrap_or(LengthPercentage::ZERO);
                mixed
            }
            L::AspectRatio => put(&mut self.aspect_ratio, &a.aspect_ratio, &b.aspect_ratio, how, |a, b| {
                let (Some(first), Some(second)) = (a.ratio, b.ratio) else { return None };
                let ratio = how.number(first.ln(), second.ln()).exp();
                (a.auto == b.auto && ratio.is_finite() && ratio > 0.0).then_some(AspectRatio {
                    auto: a.auto,
                    ratio: Some(ratio),
                    written: Some([ratio, 1.0]),
                })
            }),
            L::Clip => put(&mut self.clip, &a.clip, &b.clip, how, |a, b| {
                let (a, b) = (a.as_ref()?, b.as_ref()?);
                let mut edges = [None; 4];
                for (at, edge) in edges.iter_mut().enumerate() {
                    *edge = both(a[at], b[at], |a, b| how.number(a, b))?;
                }
                Some(Some(edges.into()))
            }),
            L::ClipPath => put(&mut self.clip_path, &a.clip_path, &b.clip_path, how, |a, b| {
                Some(Some(how.clip_path(a.as_ref()?, b.as_ref()?)?.into()))
            }),
            L::ShapeOutside | L::ShapeMargin | L::ShapeImageThreshold => self.mix_shape(property, a, b, how),
            L::Anchor(_) => {
                self.copy(property, how.either(a, b));
                Mixed::Discrete
            }
            L::BorderImage(part) => mix_border_image(self, a, b, part, how),
            L::ObjectViewBox => {
                put(&mut self.object_view_box, &a.object_view_box, &b.object_view_box, how, |a, b| {
                    Some(Some(how.clip_path(a.as_ref()?, b.as_ref()?)?.into()))
                })
            }
            L::ObjectPosition => {
                put(&mut self.object_position, &a.object_position, &b.object_position, how, |a, b| {
                    let middle = MIDDLE;
                    let (a, b) = (a.as_deref().unwrap_or(&middle), b.as_deref().unwrap_or(&middle));
                    Some(Some(how.lengths(a, b).into()))
                })
            }
            L::OffsetAnchor
            | L::OffsetPosition
            | L::OffsetDistance
            | L::OffsetPath
            | L::OffsetRotate
            | L::PerspectiveOrigin
            | L::Perspective => {
                if a.origins.is_none() && b.origins.is_none() && matches!(how, How::Between(_)) {
                    self.copy(property, a);
                    return Mixed::Same;
                }
                let (a, b) = (a.origins(), b.origins());
                let point = |a: &OffsetPosition, b: &OffsetPosition| match (a, b) {
                    (OffsetPosition::At(a), OffsetPosition::At(b)) => {
                        Some(OffsetPosition::At(how.lengths(a, b)))
                    }
                    _ => None,
                };
                self.edit_origins(|own| match property {
                    L::OffsetAnchor => put(&mut own.anchor, &a.anchor, &b.anchor, how, point),
                    L::OffsetPosition => put(&mut own.offset, &a.offset, &b.offset, how, point),
                    L::OffsetDistance => put(&mut own.distance, &a.distance, &b.distance, how, length),
                    L::Perspective => put(&mut own.viewer, &a.viewer, &b.viewer, how, |a, b| {
                        both(*a, *b, |a, b| how.number(a, b).max(0.0))
                    }),
                    L::OffsetPath => put(&mut own.route, &a.route, &b.route, how, |a, b| {
                        Some(Some(a.as_ref()?.mix(b.as_ref()?, how)?))
                    }),
                    L::OffsetRotate => put(&mut own.facing, &a.facing, &b.facing, how, |a, b| {
                        let angle = how.number(a.angle, b.angle);
                        (a.follows == b.follows).then_some(Facing { angle, ..*a })
                    }),
                    _ => put(&mut own.perspective, &a.perspective, &b.perspective, how, |a, b| {
                        Some(how.lengths(a, b))
                    }),
                })
            }
            L::Background(part @ (LayerPart::X | LayerPart::Y | LayerPart::Size)) => {
                mix_layers(Rc::make_mut(&mut self.background), &a.background, &b.background, part, how)
            }
            L::Mask(part @ (LayerPart::X | LayerPart::Y | LayerPart::Size)) => {
                if a.mask.is_none() && b.mask.is_none() {
                    self.copy(property, a);
                    return Mixed::Same;
                }
                let none = Rc::new(BackgroundStyle::mask());
                let [a, b] = [a, b].map(|style| style.mask.as_ref().unwrap_or(&none));
                mix_layers(self.mask_mut(), a, b, part, how)
            }
            L::RuleInset(i) => put(
                self.columns_mut().inset_mut(i),
                a.columns().inset(i),
                b.columns().inset(i),
                how,
                |x, y| Some(Some(how.length(x.as_ref()?, y.as_ref()?))),
            ),
            L::ColumnCount
            | L::ColumnWidth
            | L::ColumnHeight
            | L::ColumnRuleWidth
            | L::ColumnRuleColor
            | L::RowRuleWidth
            | L::RowRuleColor => {
                if a.columns.is_none() && b.columns.is_none() && a.color == b.color {
                    self.copy(property, a);
                    return Mixed::Same;
                }
                let currents = [a.color, b.color];
                mix_columns(self.columns_mut(), [&a.columns(), &b.columns()], currents, property, how)
            }
            L::OutlineWidth | L::OutlineOffset | L::OutlineColor => {
                if a.outline.is_none() && b.outline.is_none() && a.color == b.color {
                    self.copy(property, a);
                    return Mixed::Same;
                }
                let currents = [a.color, b.color];
                let (a, b, own) = (a.outline(), b.outline(), self.outline_mut());
                match property {
                    L::OutlineWidth => put(&mut own.width, &a.width, &b.width, how, |a, b| {
                        Some(crate::values::columns::gaps::animated_width(how.number(*a, *b)))
                    }),
                    L::OutlineOffset => put(&mut own.offset, &a.offset, &b.offset, how, number),
                    _ => put_color(&mut own.color, [a.color, b.color], currents, how),
                }
            }
            L::Orphans => {
                put(&mut self.together.orphans, &a.together.orphans, &b.together.orphans, how, |a, b| {
                    Some(whole(how, *a, *b, 1.0))
                })
            }
            L::Widows => {
                put(&mut self.together.widows, &a.together.widows, &b.together.widows, how, |a, b| {
                    Some(whole(how, *a, *b, 1.0))
                })
            }
            L::ContainIntrinsicWidth | L::ContainIntrinsicHeight => {
                let at = usize::from(property == L::ContainIntrinsicHeight);
                if a.remembers[at] != b.remembers[at] {
                    self.copy(property, how.either(a, b));
                    return Mixed::Discrete;
                }
                self.remembers[at] = a.remembers[at];
                let sizes = [a, b].map(|style| &style.contain_intrinsic[at]);
                put(&mut self.contain_intrinsic[at], sizes[0], sizes[1], how, |a, b| {
                    both(*a, *b, |a, b| how.number(a, b).max(0.0))
                })
            }
            L::GridTemplateColumns => {
                if Rc::ptr_eq(&a.grid, &b.grid) {
                    self.copy(property, a);
                    return Mixed::Same;
                }
                put(&mut self.grid_mut().columns, &a.grid.columns, &b.grid.columns, how, |a, b| {
                    tracks(a, b, how)
                })
            }
            L::GridTemplateRows => {
                if Rc::ptr_eq(&a.grid, &b.grid) {
                    self.copy(property, a);
                    return Mixed::Same;
                }
                put(&mut self.grid_mut().rows, &a.grid.rows, &b.grid.rows, how, |a, b| tracks(a, b, how))
            }
            L::GridLine(edge) => {
                if Rc::ptr_eq(&a.grid, &b.grid) {
                    self.copy(property, a);
                    return Mixed::Same;
                }
                let [a, b] = [a, b].map(|style| grid_edge(&mut (*style.grid).clone(), edge).clone());
                put(grid_edge(self.grid_mut(), edge), &a, &b, how, |_, _| None)
            }
            L::FontVariations => self.mix_variations(a, b, how),
            L::FontSizeAdjust => {
                let adjust = |style: &Self| style.font_options.as_ref().and_then(|options| options.adjust);
                let mut slot = None;
                let mixed = put(&mut slot, &adjust(a), &adjust(b), how, |a, b| match (a, b) {
                    (Some((basis, a)), Some((other, b))) if basis == other => {
                        let size = how.number(f32::from_bits(*a), f32::from_bits(*b)).max(0.0);
                        Some(Some((*basis, size.to_bits())))
                    }
                    _ => None,
                });
                font::change(&mut self.font_options, |own| own.adjust = slot);
                mixed
            }
            L::Named(id) => {
                let Some(name) = id.name() else { return Mixed::Same };
                let (from, to) = (a.custom.get(&name), b.custom.get(&name));
                if from == to && matches!(how, How::Between(_)) {
                    self.copy(property, a);
                    return Mixed::Same;
                }
                let syntax = b.custom.registered(&name).map(|registered| &registered.syntax);
                let ends = from.zip(to).zip(syntax);
                let mixed = ends.and_then(|((a, b), syntax)| syntax.mix(a, b, currents, how));
                let is_smooth = mixed.is_some();
                let value = mixed.map(Into::into).or_else(|| how.either(from, to).cloned());
                self.custom = self.custom.with([(name, value)].into_iter().collect());
                if is_smooth { Mixed::Smooth } else { Mixed::Discrete }
            }
            L::Svg(property) => self.mix_svg(property, a, b, how),
            L::Scroll(ScrollPart::BarColor) => {
                put(&mut self.scrollbar_color, &a.scrollbar_color, &b.scrollbar_color, how, |a, b| {
                    let (a, b) = (a.as_ref()?, b.as_ref()?);
                    Some(Some([how.color(a[0], b[0]), how.color(a[1], b[1])].into()))
                })
            }
            L::Scroll(part)
                if let Some(side) = part.margin()
                    && !Rc::ptr_eq(&a.scroll, &b.scroll) =>
            {
                let own = Rc::make_mut(&mut self.scroll).margin.side(side);
                put(own, a.scroll.margin.get(side), b.scroll.margin.get(side), how, length)
            }
            L::Scroll(part)
                if let Some(side) = part.padding()
                    && !Rc::ptr_eq(&a.scroll, &b.scroll) =>
            {
                let own = Rc::make_mut(&mut self.scroll).padding.side(side);
                put(own, a.scroll.padding.get(side), b.scroll.padding.get(side), how, |a, b| {
                    Some(Some(positive(how.length(a.as_ref()?, b.as_ref()?))))
                })
            }
            L::ReadingFlow => Mixed::Same,
            L::Display | L::ContentVisibility => {
                let is_none = |style: &Self| match property {
                    L::Display => style.display == Display::None,
                    _ => style.content_visibility == ContentVisibility::Hidden,
                };
                // What appears or disappears is there all the way.
                let from = match how {
                    How::Between(at) if is_none(a) != is_none(b) && at > 0.0 && at < 1.0 => is_none(b),
                    How::Between(at) => at < 0.5,
                    _ => false,
                };
                let is_same = a.agrees(b, property);
                self.copy(property, if from { a } else { b });
                if is_same { Mixed::Same } else { Mixed::Discrete }
            }
            _ => {
                self.copy(property, how.either(a, b));
                Mixed::Discrete
            }
        }
    }

    /// Brings what was added up back to what makes sense.
    pub(super) fn settle(&mut self, property: Longhand) {
        let filters = match property {
            Longhand::Filter => &mut self.filters,
            Longhand::BackdropFilter => &mut self.backdrop_filters,
            _ => return,
        };
        if let Some(own) = filters {
            let one = |filter: &Filter<f32>| match filter {
                Filter::Color(_, effect) => Filter::color(effect.name, effect.amount),
                other => other.clone(),
            };
            *own = own.iter().map(one).collect();
        }
    }

    fn mix_transform(&mut self, property: Longhand, a: &Self, b: &Self, how: How) -> Mixed {
        if a.transform.is_none() && b.transform.is_none() {
            self.copy(property, a);
            return Mixed::Same;
        }
        let none = Rc::new(TransformStyle::default());
        let [a, b] = [a, b].map(|style| style.transform.as_ref().unwrap_or(&none));
        let own = self.transform_mut();
        let single = |a: &Option<_>, b: &Option<_>| transform::mix_single(a.as_ref(), b.as_ref(), how);
        match property {
            Longhand::Transform => {
                put(&mut own.list, &a.list, &b.list, how, |a, b| transform::mix(a, b, how))
            }
            Longhand::Translate => put(&mut own.translate, &a.translate, &b.translate, how, single),
            Longhand::Rotate => put(&mut own.rotate, &a.rotate, &b.rotate, how, single),
            Longhand::Scale => put(&mut own.scale, &a.scale, &b.scale, how, single),
            _ => put(&mut own.origin, &a.origin, &b.origin, how, |a, b| {
                let [x, y] = MIDDLE;
                let middle = [x, y, LengthPercentage::ZERO];
                Some(Some(how.lengths(a.as_ref().unwrap_or(&middle), b.as_ref().unwrap_or(&middle))))
            }),
        }
    }

    fn mix_decoration(&mut self, property: Longhand, a: &Self, b: &Self, how: How) -> Mixed {
        if a.decoration.is_none() && b.decoration.is_none() && matches!(how, How::Between(_)) {
            self.copy(property, a);
            return Mixed::Same;
        }
        let [first, second] = [a, b].map(|style| style.decoration.as_deref().cloned().unwrap_or_default());
        let own = self.decoration_mut();
        if property == Longhand::DecorationThickness {
            return put(&mut own.thickness, &first.thickness, &second.thickness, how, |a, b| match (a, b) {
                (Thickness::Length(a), Thickness::Length(b)) => Some(Thickness::Length(how.length(a, b))),
                _ => None,
            });
        }
        if property == Longhand::DecorationInset {
            return put(&mut own.inset, &first.inset, &second.inset, how, |a, b| match (a, b) {
                (Inset::By([a, b]), Inset::By([c, d])) => {
                    Some(Inset::By([how.length(a, c), how.length(b, d)]))
                }
                _ => None,
            });
        }
        put_color(&mut own.color, [first.color, second.color], [a.color, b.color], how)
    }

    fn mix_shape(&mut self, property: Longhand, a: &Self, b: &Self, how: How) -> Mixed {
        if a.shape.is_none() && b.shape.is_none() {
            self.copy(property, a);
            return Mixed::Same;
        }
        let [a, b] = [a, b].map(|style| style.shape.as_deref().cloned().unwrap_or_default());
        let own = self.shape_mut();
        match property {
            Longhand::ShapeMargin => {
                put(&mut own.margin, &a.margin, &b.margin, how, |a, b| Some(positive(how.length(a, b))))
            }
            Longhand::ShapeImageThreshold => {
                put(&mut own.threshold, &a.threshold, &b.threshold, how, |a, b| {
                    Some(how.number(*a, *b).clamp(0.0, 1.0))
                })
            }
            _ => {
                let mut slot = (None, None);
                let mixed = put(&mut slot, &(a.shape, a.picture), &(b.shape, b.picture), how, |a, b| {
                    Some((Some(how.clip_path(a.0.as_ref()?, b.0.as_ref()?)?), None))
                });
                (own.shape, own.picture) = slot;
                mixed
            }
        }
    }

    fn mix_variations(&mut self, a: &Self, b: &Self, how: How) -> Mixed {
        let axes = |style: &Self| {
            style.font_options.as_ref().map(|options| options.variations.clone()).unwrap_or_default()
        };
        let mut slot = Vec::new();
        let mixed = put(&mut slot, &axes(a), &axes(b), how, |a, b| {
            let one = |((axis, a), (other, b)): (&Setting<u32>, &Setting<u32>)| {
                let sum = how.number(f32::from_bits(*a), f32::from_bits(*b));
                (axis == other).then_some((*axis, sum.to_bits()))
            };
            (!a.is_empty() && a.len() == b.len()).then(|| a.iter().zip(b).map(one).collect())?
        });
        font::change(&mut self.font_options, |own| own.variations = slot);
        mixed
    }

    fn mix_svg(&mut self, property: SvgProperty, a: &Self, b: &Self, how: How) -> Mixed {
        let (first, second) = (a.svg.get(property), b.svg.get(property));
        if first.is_none() && second.is_none() {
            self.svg.set(property, None);
            return Mixed::Same;
        }
        let known = |value: Option<&SvgValue<_>>| value.cloned().or_else(|| property.initial_value());
        let (Some(first), Some(second)) = (known(first), known(second)) else {
            self.svg.set(property, how.either(a, b).svg.get(property).cloned());
            return Mixed::Discrete;
        };
        let mut slot = first.clone();
        let mixed = put(&mut slot, &first, &second, how, |first, second| {
            Some(match (first, second) {
                (SvgValue::Number(a), SvgValue::Number(b)) => {
                    let sum = how.number(*a, *b).max(0.0);
                    SvgValue::Number(if property.is_share() { sum.min(1.0) } else { sum })
                }
                (SvgValue::Length(a), SvgValue::Length(b)) => {
                    let sum = how.length(a, b);
                    SvgValue::Length(if property.can_be_negative() { sum } else { positive(sum) })
                }
                (SvgValue::Lengths(a), SvgValue::Lengths(b)) if matches!(how, How::Between(_)) => {
                    let mixed = how.repeated(a, b, |a, b| Some(positive(how.length(a, b))))?;
                    SvgValue::Lengths(mixed.into())
                }
                (SvgValue::Color(first), SvgValue::Color(second)) => {
                    let first = first.exact(a.exact_color(Longhand::Color))?;
                    let color = how.any_color(first, second.exact(b.exact_color(Longhand::Color))?);
                    SvgValue::Color(match color.is_modern() {
                        true => SvgColor::Exact(color),
                        false => SvgColor::Color(color.to_srgb()),
                    })
                }
                (SvgValue::Path { even_odd, data }, SvgValue::Path { even_odd: other, data: others })
                    if even_odd == other =>
                {
                    SvgValue::Path { even_odd: *even_odd, data: how.path(data, others)? }
                }
                _ => return None,
            })
        });
        self.svg.set(property, Some(slot));
        mixed
    }
}

fn mix_border_image(
    own: &mut ComputedStyle,
    a: &ComputedStyle,
    b: &ComputedStyle,
    part: BorderImagePart,
    how: How,
) -> Mixed {
    let (slot, a, b) = (&mut own.border_image, &a.border_image, &b.border_image);
    if a.is_none() && b.is_none() {
        *slot = None;
        return Mixed::Same;
    }
    let slot = Rc::make_mut(slot.get_or_insert_default());
    let usual = Rc::default();
    let (a, b) = (a.as_ref().unwrap_or(&usual), b.as_ref().unwrap_or(&usual));
    let edges = |a: &[EdgeSize<LengthPercentage>; 4], b: &[EdgeSize<LengthPercentage>; 4]| {
        let mut mixed = a.clone();
        for (own, other) in mixed.iter_mut().zip(b) {
            *own = match (&*own, other) {
                (EdgeSize::Auto, EdgeSize::Auto) => EdgeSize::Auto,
                (EdgeSize::Number(a), EdgeSize::Number(b)) => EdgeSize::Number(how.number(*a, *b).max(0.0)),
                (EdgeSize::Length(a), EdgeSize::Length(b)) => {
                    EdgeSize::Length(border_image::positive(how.length(a, b)))
                }
                _ => return None,
            };
        }
        Some(mixed)
    };
    match part {
        BorderImagePart::Slice if a.fills == b.fills => {
            slot.fills = a.fills;
            put(&mut slot.slice, &a.slice, &b.slice, how, edges)
        }
        BorderImagePart::Width => put(&mut slot.width, &a.width, &b.width, how, edges),
        BorderImagePart::Outset => put(&mut slot.outset, &a.outset, &b.outset, how, edges),
        part => {
            slot.copy(part, how.either(a, b));
            Mixed::Discrete
        }
    }
}

fn mix_layers(
    own: &mut BackgroundStyle,
    a: &Rc<BackgroundStyle>,
    b: &Rc<BackgroundStyle>,
    part: LayerPart,
    how: How,
) -> Mixed {
    if Rc::ptr_eq(a, b) && matches!(how, How::Between(_)) {
        own.copy(part, a);
        return Mixed::Same;
    }
    let offsets = |a: &Vec<_>, b: &Vec<_>| how.repeated(a, b, |a, b| Some(how.length(a, b)));
    match part {
        LayerPart::X => put(&mut own.x, &a.x, &b.x, how, offsets),
        LayerPart::Y => put(&mut own.y, &a.y, &b.y, how, offsets),
        _ => put(&mut own.sizes, &a.sizes, &b.sizes, how, |a, b| {
            how.repeated(a, b, |a, b| how.background_size(a, b))
        }),
    }
}

fn mix_columns(
    own: &mut ColumnStyle,
    [a, b]: [&ColumnStyle; 2],
    currents: [Color; 2],
    property: Longhand,
    how: How,
) -> Mixed {
    let extent = |a: &Option<f32>, b: &Option<f32>| Some(Some(how.number((*a)?, (*b)?).max(0.0)));
    match property {
        Longhand::ColumnCount => {
            put(&mut own.count, &a.count, &b.count, how, |a, b| Some(Some(whole(how, (*a)?, (*b)?, 1.0))))
        }
        Longhand::ColumnWidth => put(&mut own.width, &a.width, &b.width, how, extent),
        Longhand::ColumnHeight => put(&mut own.height, &a.height, &b.height, how, extent),
        _ => {
            let (own, a, b) = if matches!(property, Longhand::RowRuleWidth | Longhand::RowRuleColor) {
                (&mut own.row_rule, &a.row_rule, &b.row_rule)
            } else {
                (&mut own.rule, &a.rule, &b.rule)
            };
            if matches!(property, Longhand::RowRuleWidth | Longhand::ColumnRuleWidth) {
                put(&mut own.width, &a.width, &b.width, how, |a, b| {
                    a.interpolate(b, how, |x, y| {
                        crate::values::columns::gaps::animated_width(how.number(*x, *y))
                    })
                })
            } else {
                put(&mut own.color, &a.color, &b.color, how, |a, b| {
                    a.interpolate(b, how, |x, y| {
                        let mut color = None;
                        put_color(&mut color, [*x, *y].map(|v| v.map(|c| c.to_srgb())), currents, how);
                        color.map(Into::into)
                    })
                })
            }
        }
    }
}

/// <https://drafts.csswg.org/css-grid-2/#track-sizing>, "Animation type"
fn tracks(
    a: &Template<LengthPercentage>,
    b: &Template<LengthPercentage>,
    how: How,
) -> Option<Template<LengthPercentage>> {
    let is_plain = |template: &Template<_>| template.repeated.is_none() && template.after.is_empty();
    let is_same = a.before.len() == b.before.len() && !a.before.is_empty();
    if !is_plain(a) || !is_plain(b) || !is_same || how == How::Add {
        return None;
    }
    let pair = match a.before.is_like(&b.before) {
        true => [a.before.clone(), b.before.clone()],
        false => [a.before.spread(), b.before.spread()],
    };
    let breadth = |a: &Breadth<LengthPercentage>, b: &Breadth<_>| {
        Some(match (a, b) {
            (Breadth::Fixed(a), Breadth::Fixed(b)) => Breadth::Fixed(positive(how.length(a, b))),
            (Breadth::Fraction(a), Breadth::Fraction(b)) => Breadth::Fraction(how.number(*a, *b).max(0.0)),
            (a, b) => how.either(a, b).clone(),
        })
    };
    let track = |(a, b): (&Track<_>, &Track<_>)| {
        let limit = match (&a.limit, &b.limit) {
            (Some(a), Some(b)) => Some(positive(how.length(a, b))),
            (None, None) => None,
            _ => return Some(how.either(a, b).clone()),
        };
        Some(Track { min: breadth(&a.min, &b.min)?, max: breadth(&a.max, &b.max)?, limit })
    };
    let run = |(a, b): (&Run<_>, &Run<_>)| {
        let pairs = a.section.tracks.iter().zip(&b.section.tracks);
        let tracks = pairs.map(track).collect::<Option<Vec<_>>>()?;
        let names = how.either(&a.section.names, &b.section.names).clone();
        Some(Run { section: Section { tracks, names }, times: a.times })
    };
    let runs = pair[0].runs().iter().zip(pair[1].runs()).map(run).collect::<Option<Vec<_>>>()?;
    let before = Sections::from_runs(runs);
    Some(Template { written: before.written(), before, ..a.clone() })
}
