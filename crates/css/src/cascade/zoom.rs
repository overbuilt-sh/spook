//! `zoom`: <https://drafts.csswg.org/css-viewport/#zoom-property>
//!
//! Lengths are made larger when they are computed, so layout need not know.
//! What is inherited from an element with another zoom has to follow.

use super::computed::{ComputedStyle, Edges};
use crate::values::background::{BackgroundSize, BackgroundStyle};
use crate::values::decoration::Thickness;
use crate::values::grid::GridStyle;
use crate::values::inline::Shift;
use crate::values::motion::MotionStyle;
use crate::values::scroll::ScrollStyle;
use crate::values::shape::FlowShape;
use crate::values::text::TabSize;
use crate::values::transform::OffsetPosition;
use crate::values::{Color, LengthPercentage, LineHeight, Size};
use std::rc::Rc;

/// Beyond this nothing sensible is left.
const LIMITS: [f32; 2] = [1e-4, 1e4];

impl LengthPercentage {
    /// The same for something this many times as large. Percentages stay.
    pub fn zoomed(&self, by: f32) -> Self {
        match self {
            Self::Px(px) => Self::Px(px * by),
            Self::Percent(percent) => Self::Percent(*percent),
            Self::Calc(calc) => Self::Calc(calc.zoomed(by).into()),
        }
    }
}

impl Size {
    fn zoom(&mut self, by: f32) {
        if let Self::Fixed(length) = self {
            *length = length.zoomed(by);
        }
    }
}

fn all<T>(edges: &mut Edges<T>, change: impl Fn(&mut T)) {
    [&mut edges.top, &mut edges.right, &mut edges.bottom, &mut edges.left].into_iter().for_each(change);
}

fn layers(style: &mut Rc<BackgroundStyle>, by: f32) {
    if **style == BackgroundStyle::default() {
        return;
    }
    let length = |length: &LengthPercentage| length.zoomed(by);
    let style = Rc::make_mut(style);
    style.images.iter_mut().for_each(|image| *image = image.map(Color::BLACK, &length));
    style.x.iter_mut().chain(&mut style.y).for_each(|at| *at = length(at));
    for size in &mut style.sizes {
        if let BackgroundSize::Sizes(sizes) = size {
            sizes.iter_mut().flatten().for_each(|size| *size = length(size));
        }
    }
}

impl ComputedStyle {
    /// How much larger the element is on the screen than its own pixels say.
    pub fn whole_zoom(&self) -> f32 {
        self.scale * self.outer_scale
    }

    /// The style of an element in SVG as its parts see it, which are drawn
    /// larger instead.
    pub(super) fn drawn_larger(&self) -> Self {
        let mut style = self.zoomed(1.0 / self.scale);
        style.outer_scale = self.outer_scale * self.scale;
        style.scale = 1.0;
        style
    }

    /// The same style without zoom, as scripts see it.
    pub fn without_zoom(self: &Rc<Self>) -> Rc<Self> {
        if self.scale == 1.0 {
            return self.clone();
        }
        let mut style = self.zoomed(1.0 / self.scale);
        style.scale = 1.0;
        style.into()
    }

    /// The style with all lengths this many times as long.
    #[inline(never)]
    pub(super) fn zoomed(&self, by: f32) -> Self {
        let scale = (self.scale * by).clamp(LIMITS[0], LIMITS[1]);
        let by = scale / self.scale;
        let length = |length: &LengthPercentage| length.zoomed(by);
        let change = |own: &mut LengthPercentage| *own = own.zoomed(by);
        let size = |own: &mut Size| own.zoom(by);
        let mut style = self.clone();
        style.scale = scale;
        style.font_size *= by;
        if let LineHeight::Px(height) = &mut style.line_height {
            *height *= by;
        }
        change(&mut style.text_indent.length);
        style.table.spacing = style.table.spacing.map(|spacing| spacing * by);
        let text = &mut style.text;
        change(&mut text.letter_spacing);
        change(&mut text.word_spacing);
        text.underline_offset.iter_mut().for_each(change);
        if let TabSize::Px(size) = &mut text.tab_size {
            *size *= by;
        }
        for shadows in [&mut style.text_shadows, &mut style.shadows] {
            *shadows = shadows.as_ref().map(|list| {
                let list = list.iter().map(|shadow| {
                    let mut shadow = *shadow;
                    shadow.offset = shadow.offset.map(|by_side| by_side * by);
                    shadow.blur *= by;
                    shadow.spread *= by;
                    shadow
                });
                list.collect()
            });
        }
        style.svg.zoom(&length);
        style.clip = style.clip.map(|clip| Rc::new(clip.map(|edge| edge.map(|edge| edge * by))));
        if let Shift::By(shift) = &mut style.vertical_align.shift {
            change(shift);
        }
        layers(&mut style.background, by);
        style.mask.iter_mut().for_each(|mask| layers(mask, by));
        if let Some(image) = &mut style.border_image {
            Rc::make_mut(image).map_lengths(&length);
        }
        style.object_position = style.object_position.map(|at| Rc::new(at.each_ref().map(length)));
        if let Some(origins) = &mut style.origins {
            let origins = Rc::make_mut(origins);
            change(&mut origins.distance);
            if let Some(route) = &mut origins.route {
                *route = route.map(&length);
                route.zoom_path(by);
            }
            origins.perspective.iter_mut().for_each(change);
            origins.viewer = origins.viewer.map(|distance| distance * by);
            for position in [&mut origins.anchor, &mut origins.offset] {
                if let OffsetPosition::At(at) = position {
                    at.iter_mut().for_each(change);
                }
            }
        }
        style.clip_margin.by *= by;
        if style.outline.is_some() {
            let outline = style.outline_mut();
            outline.width *= by;
            outline.offset *= by;
        }
        if style.transform.is_some() {
            let transform = style.transform_mut();
            let parts = [&mut transform.translate, &mut transform.rotate, &mut transform.scale];
            let parts = parts.into_iter().flatten().chain(&mut transform.list);
            parts.for_each(|part| *part = part.zoomed(by));
            transform.origin.iter_mut().flatten().for_each(change);
        }
        style.clip_path = style.clip_path.map(|clip| Rc::new(clip.zoomed(by)));
        style.object_view_box = style.object_view_box.map(|shape| Rc::new(shape.zoomed(by)));
        style.shape = style.shape.map(|shape| {
            Rc::new(FlowShape {
                shape: shape.shape.as_ref().map(|shape| shape.zoomed(by)),
                picture: shape.picture.as_ref().map(|picture| picture.map(Color::BLACK, &length)),
                margin: length(&shape.margin),
                threshold: shape.threshold,
            })
        });
        if let Some(decoration) = &mut style.decoration
            && let Thickness::Length(thickness) = &mut Rc::make_mut(decoration).thickness
        {
            change(thickness);
        }
        for filters in [&mut style.filters, &mut style.backdrop_filters] {
            *filters = filters.as_ref().map(|list| list.iter().map(|one| one.map(|own| own * by)).collect());
        }
        if style.columns.is_some() {
            let columns = style.columns_mut();
            columns.width.iter_mut().chain(&mut columns.height).for_each(|own| *own *= by);
            for value in columns.rule.insets.iter_mut().chain(&mut columns.row_rule.insets).flatten() {
                change(value);
            }
            columns.rule.width = columns.rule.width.map(|w| w * by);
            columns.row_rule.width = columns.row_rule.width.map(|w| w * by);
        }
        style.contain_intrinsic.iter_mut().flatten().for_each(|own| *own *= by);
        all(&mut style.margin, size);
        all(&mut style.inset, size);
        all(&mut style.padding, change);
        all(&mut style.border_width, |width| *width *= by);
        all(&mut style.told_border_width, |width| *width *= by);
        style.border_radius.iter_mut().flatten().for_each(change);
        [&mut style.width, &mut style.min_width, &mut style.max_width].into_iter().for_each(size);
        [&mut style.height, &mut style.min_height, &mut style.max_height].into_iter().for_each(size);
        size(&mut style.flex.basis);
        change(&mut style.flex.row_gap);
        change(&mut style.flex.column_gap);
        if *style.grid != GridStyle::default() {
            let grid = style.grid_mut();
            if let crate::grid::FitTolerance::Length(tolerance) = &mut grid.fit_tolerance {
                change(tolerance);
            }
            grid.columns = grid.columns.map(&length);
            grid.rows = grid.rows.map(&length);
            for track in grid.auto_columns.iter_mut().chain(&mut grid.auto_rows) {
                *track = track.map(&length);
            }
        }
        if let Some(motion) = &mut style.motion {
            MotionStyle::zoom(motion, by);
        }
        if *style.scroll != ScrollStyle::default() {
            let scroll = Rc::make_mut(&mut style.scroll);
            all(&mut scroll.margin, change);
            all(&mut scroll.padding, |side| side.iter_mut().for_each(change));
        }
        style
    }
}
