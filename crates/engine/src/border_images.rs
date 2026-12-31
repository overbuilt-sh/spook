//! Pictures instead of borders:
//! <https://drafts.csswg.org/css-backgrounds/#border-image-process>

use crate::backgrounds::{natural_area, resolve};
use crate::images::Image;
use crate::paint::Pictures;
use spook_css::ComputedStyle;
use spook_css::border_image::{BorderImageStyle, EdgeSize, Filling};
use spook_css::image;
use spook_graphics::{Bitmap, DisplayItem, Radii, Tiling};
use spook_layout::{Natural, Picture, Rect};
use std::sync::Arc;

/// A stretch of a picture, and where on the page it goes, on one axis.
#[derive(Clone, Copy)]
struct Span {
    /// Where it starts in the picture, and how long it is there.
    from: [f32; 2],
    to: [f32; 2],
}

/// Draws a picture around a box, whose borders have these widths clockwise from
/// the top. Returns whether there is one to draw.
pub fn draw(
    (style, whole): (&BorderImageStyle, &ComputedStyle),
    border_box: Rect,
    borders: [f32; 4],
    pictures: Pictures,
    items: &mut Vec<DisplayItem>,
) -> bool {
    let (zoom, is_sharp) = (whole.scale, whole.has_sharp_pictures());
    let picture = match style.source.shown() {
        image::Image::None => return false,
        image::Image::Url(address) => match pictures(Picture::of_style(address, whole.turns_pictures())) {
            Some(Image::Awaited(_)) | None => return false,
            picture => picture,
        },
        image::Image::Gradient(_) | image::Image::Set(_) => None,
    };
    let sides = [border_box.height, border_box.width];
    let outset = [0, 1, 2, 3].map(|side| match &style.outset[side] {
        EdgeSize::Number(times) => times * borders[side],
        EdgeSize::Length(length) => length.resolve(sides[side % 2]),
        EdgeSize::Auto => 0.0,
    });
    let [top, right, bottom, left] = outset;
    let area = [border_box.width + left + right, border_box.height + top + bottom];
    let corner = [border_box.x - left, border_box.y - top];
    let natural = picture.as_ref().map(Image::natural_size).unwrap_or_default();
    let size = natural_area(natural, area.map(|side| side / zoom));
    if !size.iter().chain(&area).all(|side| *side > 0.0 && side.is_finite()) {
        return true;
    }

    // Sides at the top and the bottom are parts of heights.
    let slices = [0, 1, 2, 3].map(|side| {
        let whole = size[1 - side % 2];
        let slice = match &style.slice[side] {
            EdgeSize::Number(pixels) => *pixels,
            EdgeSize::Length(length) => length.resolve(whole),
            EdgeSize::Auto => 0.0,
        };
        slice.clamp(0.0, whole)
    });
    let is_measured = |side: usize| match (side % 2, natural) {
        (0, Natural { height, ratio, .. }) => height.is_some() || ratio.is_some(),
        (_, Natural { width, ratio, .. }) => width.is_some() || ratio.is_some(),
    };
    let mut widths = [0, 1, 2, 3].map(|side| match &style.width[side] {
        EdgeSize::Number(times) => times * borders[side],
        EdgeSize::Length(length) => length.resolve(area[1 - side % 2]).max(0.0),
        EdgeSize::Auto if is_measured(side) => slices[side] * zoom,
        EdgeSize::Auto => borders[side],
    });
    let fit = |axis: usize, start: usize, end: usize| area[axis] / (widths[start] + widths[end]);
    // Without any width this is not a number, which is no minimum.
    let shrink = 1.0_f32.min(fit(0, 3, 1)).min(fit(1, 0, 2));
    widths = widths.map(|width| width * shrink);

    let spans = |axis: usize, start: usize, end: usize| {
        let (near, far) = (corner[axis], corner[axis] + area[axis]);
        [
            Span { from: [0.0, slices[start]], to: [near, widths[start]] },
            Span {
                from: [slices[start], size[axis] - slices[start] - slices[end]],
                to: [near + widths[start], area[axis] - widths[start] - widths[end]],
            },
            Span { from: [size[axis] - slices[end], slices[end]], to: [far - widths[end], widths[end]] },
        ]
    };
    let (columns, rows) = (spans(0, 3, 1), spans(1, 0, 2));
    let factor = |span: Span| Some(span.to[1] / span.from[1]).filter(|n| *n > 0.0 && n.is_finite());
    // The middle is as much larger as the parts next to it.
    let across = factor(rows[0]).or_else(|| factor(rows[2]));
    let down = factor(columns[0]).or_else(|| factor(columns[2]));
    for (y, row) in rows.into_iter().enumerate() {
        for (x, column) in columns.into_iter().enumerate() {
            let is_middle = x == 1 && y == 1;
            if is_middle && !style.fills || [column, row].iter().any(|s| s.from[1] <= 0.0 || s.to[1] <= 0.0) {
                continue;
            }
            let scales = match (x, y) {
                (1, 1) => [across.unwrap_or(zoom), down.unwrap_or(zoom)],
                (1, _) => [factor(row).unwrap_or(zoom); 2],
                _ => [factor(column).unwrap_or(zoom); 2],
            };
            let fill = |axis: usize, span: Span| {
                let is_edge = [x, y][axis] != 1;
                let filling = if is_edge { Filling::Stretch } else { style.repeat[axis] };
                filled(filling, span.from[1] * scales[axis], span.to[1])
            };
            let (Some(over), Some(under)) = (fill(0, column), fill(1, row)) else { continue };
            let rect = [column.to[0], row.to[0], column.to[1], row.to[1]];
            let tile = [rect[0] + over[0], rect[1] + under[0], over[1], under[1]];
            let from = [column.from, row.from];
            let tiling = Tiling { tile, gap: [over[2], under[2]], is_sharp };
            if let Some(bitmap) = picture.as_ref().and_then(|picture| piece(picture, size, from)) {
                items.push(DisplayItem::Image { bitmap, rect, tiling });
                continue;
            }
            let is_single = over[1] >= rect[2] - 0.01 && under[1] >= rect[3] - 0.01;
            if is_single {
                items.push(DisplayItem::PushClip { rect, radii: Radii::default() });
                part(style, picture.as_ref().zip(Some(is_sharp)), size, from, tile, items);
                items.push(DisplayItem::Pop);
            } else {
                let own = [0.0, 0.0, tile[2], tile[3]];
                let mut drawing = vec![DisplayItem::PushClip { rect: own, radii: Radii::default() }];
                part(style, picture.as_ref().zip(Some(is_sharp)), size, from, own, &mut drawing);
                drawing.push(DisplayItem::Pop);
                items.push(DisplayItem::Drawing { items: drawing.into(), rect, tiling });
            }
        }
    }
    true
}

/// Where the first copy of a tile starts in its place, how long each one is and
/// how much space there is between two. `None` if not even one fits.
fn filled(filling: Filling, tile: f32, place: f32) -> Option<[f32; 3]> {
    Some(match filling {
        Filling::Stretch => [0.0, place, 0.0],
        Filling::Repeat => [(place - tile) / 2.0, tile, 0.0],
        Filling::Round => [0.0, place / (place / tile).round().max(1.0), 0.0],
        Filling::Space => {
            let count = ((place + 0.01) / tile).floor();
            if count < 1.0 {
                return None;
            }
            let gap = ((place - count * tile) / (count + 1.0)).max(0.0);
            [gap, tile, gap]
        }
    })
}

/// A part of a picture that has pixels, if none of them is cut in half.
fn piece(picture: &Image, size: [f32; 2], [columns, rows]: [[f32; 2]; 2]) -> Option<Arc<Bitmap>> {
    let bitmap = picture.bitmap()?;
    let scale = [bitmap.width() / size[0], bitmap.height() / size[1]];
    let area = [columns[0] * scale[0], rows[0] * scale[1], columns[1] * scale[0], rows[1] * scale[1]];
    let is_whole = |side: &f32| (side - side.round()).abs() < 0.01;
    area.iter().all(is_whole).then(|| bitmap.piece(area.map(|side| side.round() as u32)))?
}

/// Draws the whole picture so that a part of it fills `tile`.
fn part(
    style: &BorderImageStyle,
    picture: Option<(&Image, bool)>,
    size: [f32; 2],
    from: [[f32; 2]; 2],
    tile: [f32; 4],
    items: &mut Vec<DisplayItem>,
) {
    let scale = [tile[2] / from[0][1], tile[3] / from[1][1]];
    let at = [tile[0] - from[0][0] * scale[0], tile[1] - from[1][0] * scale[1]];
    // Angles change along with the rest.
    items.push(DisplayItem::PushTransform([scale[0], 0.0, 0.0, scale[1], at[0], at[1]]));
    let whole = [0.0, 0.0, size[0], size[1]];
    if let Some((picture, is_sharp)) = picture {
        picture.draw(whole, is_sharp, items);
    } else if let image::Image::Gradient(gradient) = style.source.shown()
        && let Some(gradient) = resolve(gradient, size)
    {
        let tiling = Tiling::once(whole);
        items.push(DisplayItem::Gradient { gradient: Arc::new(gradient), rect: whole, tiling });
    }
    items.push(DisplayItem::Pop);
}
