//! Background pictures and gradients:
//! <https://drafts.csswg.org/css-backgrounds/#layering>
//!
//! Known gap: percentages in the padding are only right for `content-box`
//! backgrounds if the box is as wide as the one around it.

use crate::images::Image;
use crate::paint::Pictures;
use spook_css::background::{BackgroundSize, BackgroundStyle, BoxArea, Layer, Repeat};
use spook_css::color_space::{HueMethod, Space};
use spook_css::image::{self, Extent, ObjectFit, Shape, StopColor};
use spook_css::{Color, ComputedStyle, Edges, LengthPercentage};
use spook_dom::NodeId;
use spook_graphics::{DisplayItem, DisplayList, Gradient, GradientLine, Radii, Rasterizer, Tiling};
use spook_layout::{FlowPicture, Fragment, Natural, Opacity, Picture, Rect};
use spook_text::Fonts;
use std::rc::Rc;
use std::sync::Arc;

/// The areas of a box on the page.
pub struct Areas<'a> {
    pub fragment: &'a Fragment,
    pub border_box: Rect,
}

impl Areas<'_> {
    /// How far in an area is from the border box.
    fn inset(&self, area: BoxArea) -> Edges<f32> {
        let border = self.fragment.border;
        match area {
            BoxArea::Border
            | BoxArea::Stroke
            | BoxArea::View
            | BoxArea::BorderArea
            | BoxArea::BorderAreaText => Edges::all(0.0),
            // Larger than anything that shows.
            BoxArea::All => Edges::all(-1e5),
            BoxArea::Padding | BoxArea::Text => border,
            BoxArea::Content | BoxArea::Fill => {
                let padding = self.fragment.style.padding.map(|p| p.resolve(self.border_box.width).max(0.0));
                Edges {
                    top: border.top + padding.top,
                    right: border.right + padding.right,
                    bottom: border.bottom + padding.bottom,
                    left: border.left + padding.left,
                }
            }
        }
    }

    pub fn rect(&self, area: BoxArea) -> Rect {
        let Edges { top, right, bottom, left } = self.inset(area);
        let Rect { x, y, width, height } = self.border_box;
        Rect {
            x: x + left,
            y: y + top,
            width: (width - left - right).max(0.0),
            height: (height - top - bottom).max(0.0),
        }
    }

    pub fn radii(&self, area: BoxArea) -> Radii {
        let Edges { top, right, bottom, left } = self.inset(area);
        self.fragment.corner_radii().inset([top, right, bottom, left])
    }
}

/// How opaque the parts of a picture are that text flows around.
pub fn opacity(picture: &FlowPicture, pictures: Pictures, fonts: &Fonts) -> Option<Rc<Opacity>> {
    let FlowPicture { image, size, place, fills } = picture;
    // Those that may not be known are not even drawn.
    let shared = |picture: Picture| match picture {
        Picture::Address(address) => pictures(Picture::Shared(address, true)),
        picture => pictures(picture),
    };
    if let image::Image::Url(address) = image.shown()
        && let Some(bitmap) = shared(Picture::Address(address))?.still()
    {
        return Some(sampled(&bitmap.pixels(), bitmap.natural_size(), picture).into());
    }
    let whole = LengthPercentage::Percent(100.0);
    let style = BackgroundStyle {
        images: vec![(*image).clone()],
        sizes: vec![BackgroundSize::Sizes(if *fills {
            [Some(whole.clone()), Some(whole)]
        } else {
            [None, None]
        })],
        repeats: vec![[Repeat::No; 2]],
        ..BackgroundStyle::default()
    };
    let [width, height] = size.map(|side| side.ceil().max(1.0));
    let mut list = DisplayList::default();
    let area = Rect { x: 0.0, y: 0.0, width, height };
    layer(&style.layer(0)?, &ComputedStyle::default(), [*place, area], None, &shared, &mut list.items);
    let bitmap = Rasterizer::new(fonts.glyphs()).picture(&list, width as u32, height as u32)?;
    let (width, _, pixels) = bitmap.pixels();
    let alphas = pixels.as_chunks::<4>().0.iter().map(|pixel| pixel[3]).collect();
    Some(Opacity { width: width as usize, alphas }.into())
}

/// The same for one with pixels. Its edges do not get blurred if it is drawn
/// larger, as text would stay away from that.
fn sampled(
    (across, down, pixels): &(u32, u32, Vec<u8>),
    natural: [f32; 2],
    picture: &FlowPicture,
) -> Opacity {
    let FlowPicture { size, place, fills, .. } = picture;
    let [width, height] = size.map(|side| side.ceil().max(1.0) as usize);
    let sides = [*across as f32, *down as f32];
    let shown = if *fills { [place.width, place.height] } else { natural };
    // Which pixel of the picture is at a place, on one axis.
    let source = |at: usize, axis: usize, start: f32| {
        let share = (at as f32 + 0.5 - start) / shown[axis];
        (0.0..1.0).contains(&share).then_some((share * sides[axis]) as usize)
    };
    let columns: Vec<Option<usize>> = (0..width).map(|x| source(x, 0, place.x)).collect();
    let mut alphas = Vec::with_capacity(width * height);
    for y in 0..height {
        let row = source(y, 1, place.y);
        alphas.extend(columns.iter().map(|x| {
            let pixel = row.zip(*x).and_then(|(y, x)| pixels.get((y * *across as usize + x) * 4 + 3));
            pixel.copied().unwrap_or(0)
        }));
    }
    Opacity { width, alphas }
}

/// What was drawn, how large and where, and whether it fills that place.
type Drawn = (image::Image<LengthPercentage>, [f32; 6], bool);

/// The last pictures that text flowed around, as they are drawn again whenever
/// the page is laid out.
#[derive(Default)]
pub struct FlowPictures {
    known: Vec<(Drawn, Rc<Opacity>)>,
    /// Which pictures had loaded.
    generation: u64,
    /// Whether text ever flowed around one, even if it was not there yet.
    pub is_used: bool,
}

impl FlowPictures {
    const MAX: usize = 32;

    fn measures(picture: &FlowPicture) -> [f32; 6] {
        let Rect { x, y, width, height } = picture.place;
        [picture.size[0], picture.size[1], x, y, width, height]
    }

    pub fn get(&self, picture: &FlowPicture, generation: u64) -> Option<Rc<Opacity>> {
        let known = self.known.iter().filter(|_| self.generation == generation);
        let measures = Self::measures(picture);
        let mut same = known.filter(|((image, sizes, fills), _)| {
            *sizes == measures && *fills == picture.fills && image == picture.image
        });
        same.next().map(|(_, drawn)| drawn.clone())
    }

    pub fn add(&mut self, picture: &FlowPicture, generation: u64, drawn: Rc<Opacity>) {
        if self.generation != generation || self.known.len() >= Self::MAX {
            self.known.clear();
        }
        self.generation = generation;
        self.known.push(((picture.image.clone(), Self::measures(picture), picture.fills), drawn));
    }
}

/// Draws one layer of a mask. Its picture has to be allowed by the site that it
/// is from: <https://drafts.fxtf.org/css-masking/#priv-sec>
pub fn mask_layer(
    layer: &Layer,
    style: &ComputedStyle,
    [origin, clip]: [Rect; 2],
    pictures: Pictures,
    items: &mut Vec<DisplayItem>,
) {
    let shared = |picture: Picture| match picture {
        Picture::Address(address) => pictures(Picture::Shared(address, true)),
        Picture::Unturned(address) => pictures(Picture::Shared(address, false)),
        picture => pictures(picture),
    };
    self::layer(layer, style, [origin, clip], None, &shared, items);
}

/// Draws one layer of an element with this style. Its pictures get placed in
/// `origin` and fill `clip`. All of it is in the box of `node`, if there is one.
pub fn layer(
    layer: &Layer,
    style: &ComputedStyle,
    [origin, clip]: [Rect; 2],
    node: Option<NodeId>,
    pictures: Pictures,
    items: &mut Vec<DisplayItem>,
) {
    let picture = match layer.image {
        image::Image::None => return,
        image::Image::Url(address) => match pictures(Picture::of_style(address, style.turns_pictures())) {
            Some(picture) => Some(picture),
            None => return,
        },
        image::Image::Gradient(_) | image::Image::Set(_) => None,
    };
    let natural = picture.as_ref().map(Image::natural_size).unwrap_or_default().zoomed(style.scale);
    let area = [origin.width, origin.height];
    let mut size = tile_size(layer.size, natural, area);
    // Fitting a whole number of copies on one axis can change the other.
    let auto = |axis: usize| matches!(layer.size, BackgroundSize::Sizes(sizes) if sizes[axis].is_none());
    for axis in 0..2 {
        if layer.repeat[axis] == Repeat::Round && size[axis] > 0.0 && area[axis] > 0.0 {
            let fitted = area[axis] / (area[axis] / size[axis]).round().max(1.0);
            let other = 1 - axis;
            if auto(other) && layer.repeat[other] != Repeat::Round {
                size[other] *= fitted / size[axis];
            }
            size[axis] = fitted;
        }
    }
    if !size.iter().all(|side| *side > 0.0 && side.is_finite()) {
        return;
    }
    let mut at = [0, 1].map(|axis| layer.at[axis].resolve(area[axis] - size[axis]));
    let mut gap = [0.0; 2];
    let mut fill = [[clip.x, clip.width], [clip.y, clip.height]];
    for axis in 0..2 {
        let start = if axis == 0 { origin.x } else { origin.y };
        let mut repeat = layer.repeat[axis];
        if repeat == Repeat::Space {
            let count = ((area[axis] + 0.01) / size[axis]).floor();
            if count >= 2.0 {
                (at[axis], gap[axis]) = (0.0, (area[axis] - count * size[axis]) / (count - 1.0));
            } else {
                repeat = Repeat::No;
            }
        }
        if repeat == Repeat::No {
            let [from, length] = fill[axis];
            let near = from.max(start + at[axis]);
            let far = (from + length).min(start + at[axis] + size[axis]);
            fill[axis] = [near, far - near];
        }
    }
    let [[x, width], [y, height]] = fill;
    if !(width > 0.0 && height > 0.0) {
        return;
    }
    let rect = [x, y, width, height];
    let tile = [origin.x + at[0], origin.y + at[1], size[0], size[1]];
    let tiling = Tiling { tile, gap, is_sharp: picture.is_some() && style.has_sharp_pictures() };
    if let (Some(picture), Some(node)) = (&picture, node) {
        picture.name_onlooker(node);
    }
    match (picture, layer.image) {
        (Some(Image::Bitmap(bitmap)), _) => items.push(DisplayItem::Image { bitmap, rect, tiling }),
        (Some(Image::Reel(reel)), _) => {
            items.push(DisplayItem::Image { bitmap: reel.draw(), rect, tiling });
        }
        (Some(picture), _) => {
            let mut drawing = Vec::new();
            // One copy is drawn as it is, which keeps it sharp.
            if x >= tile[0]
                && y >= tile[1]
                && x + width <= tile[0] + size[0]
                && y + height <= tile[1] + size[1]
            {
                items.push(DisplayItem::PushClip { rect, radii: Radii::default() });
                picture.draw_zoomed(tile, style, items);
                items.push(DisplayItem::Pop);
            } else {
                picture.draw_zoomed([0.0, 0.0, size[0], size[1]], style, &mut drawing);
                items.push(DisplayItem::Drawing { items: drawing.into(), rect, tiling });
            }
        }
        (None, image::Image::Gradient(gradient)) => {
            if let Some(gradient) = resolve(gradient, size) {
                items.push(DisplayItem::Gradient { gradient: Arc::new(gradient), rect, tiling });
            }
        }
        _ => {}
    }
}

/// Where an element's own picture goes in the content area:
/// <https://drafts.csswg.org/css-images/#the-object-fit>
///
/// If only a part of it counts, the rest is around that.
pub fn object_area(style: &ComputedStyle, natural: Natural, content: Rect) -> Rect {
    let view = natural.view(style);
    let whole = [natural.width, natural.height].map(Option::unwrap_or_default);
    let natural = natural.viewed(style);
    let area = [content.width, content.height];
    let own = || tile_size(&BackgroundSize::Sizes([None, None]), natural, area);
    let [width, height] = match style.object_fit {
        ObjectFit::Fill => area,
        ObjectFit::Contain => tile_size(&BackgroundSize::Contain, natural, area),
        ObjectFit::Cover => tile_size(&BackgroundSize::Cover, natural, area),
        ObjectFit::None => own(),
        ObjectFit::ScaleDown => {
            let (own, fitted) = (own(), tile_size(&BackgroundSize::Contain, natural, area));
            if own[0] < fitted[0] { own } else { fitted }
        }
    };
    let [x, y] = match style.object_position.as_deref() {
        Some([x, y]) => [x.resolve(area[0] - width), y.resolve(area[1] - height)],
        None => [(area[0] - width) / 2.0, (area[1] - height) / 2.0],
    };
    let (x, y) = (content.x + x, content.y + y);
    let Some(view) = view else { return Rect { x, y, width, height } };
    let (across, down) = (width / view.width, height / view.height);
    Rect { x: x - view.x * across, y: y - view.y * down, width: whole[0] * across, height: whole[1] * down }
}

/// <https://drafts.csswg.org/css-images/#default-sizing>
fn tile_size(size: &BackgroundSize<LengthPercentage>, natural: Natural, area: [f32; 2]) -> [f32; 2] {
    let fit = |cover: bool| match natural.ratio {
        Some(ratio) if (area[0] / ratio > area[1]) == cover => [area[0], area[0] / ratio],
        Some(ratio) => [area[1] * ratio, area[1]],
        None => area,
    };
    let sizes = match size {
        BackgroundSize::Cover => return fit(true),
        BackgroundSize::Contain => return fit(false),
        BackgroundSize::Sizes(sizes) => sizes,
    };
    let given = |axis: usize| sizes[axis].as_ref().map(|size| size.resolve(area[axis]).max(0.0));
    match (given(0), given(1), natural.ratio) {
        (Some(width), Some(height), _) => [width, height],
        (Some(width), None, Some(ratio)) => [width, width / ratio],
        (None, Some(height), Some(ratio)) => [height * ratio, height],
        (Some(width), None, None) => [width, natural.height.unwrap_or(area[1])],
        (None, Some(height), None) => [natural.width.unwrap_or(area[0]), height],
        (None, None, ratio) => match (natural.width, natural.height, ratio) {
            (Some(width), Some(height), _) => [width, height],
            (Some(width), None, Some(ratio)) => [width, width / ratio],
            (None, Some(height), Some(ratio)) => [height * ratio, height],
            (None, None, Some(_)) => fit(false),
            (width, height, None) => [width.unwrap_or(area[0]), height.unwrap_or(area[1])],
        },
    }
}

/// How large a picture is that goes into an area of this size.
pub fn natural_area(natural: Natural, area: [f32; 2]) -> [f32; 2] {
    tile_size(&BackgroundSize::Sizes([None, None]), natural, area)
}

/// Works out where a gradient goes in a box of this size.
pub fn resolve(gradient: &image::Gradient<LengthPercentage>, [width, height]: [f32; 2]) -> Option<Gradient> {
    let point = |at: &[LengthPercentage; 2]| [at[0].resolve(width), at[1].resolve(height)];
    // The length that positions are measured along.
    let (line, length) = match &gradient.shape {
        Shape::Linear(_) | Shape::Corner(_) => {
            let (sin, cos) = match gradient.shape {
                Shape::Linear(angle) => angle.sin_cos(),
                Shape::Corner([x, 0.0]) => (x, 0.0),
                Shape::Corner([0.0, y]) => (0.0, -y),
                // The line through the other two corners has an even color.
                Shape::Corner([x, y]) => {
                    let diagonal = width.hypot(height);
                    (x * height / diagonal, -y * width / diagonal)
                }
                _ => return None,
            };
            let length = (width * sin).abs() + (height * cos).abs();
            let (x, y) = (width / 2.0, height / 2.0);
            let (dx, dy) = (sin * length / 2.0, -cos * length / 2.0);
            (GradientLine::Linear([x - dx, y - dy], [x + dx, y + dy]), length)
        }
        Shape::Between(from, to) => {
            let (from, to) = (point(from), point(to));
            let length = (to[0] - from[0]).hypot(to[1] - from[1]);
            // One that goes nowhere shows nothing.
            if length == 0.0 {
                return None;
            }
            (GradientLine::Linear(from, to), length)
        }
        Shape::Radial { circle, size, at } => {
            let center = point(at);
            let radii = radii(size, *circle, center, [width, height]);
            // No size at all is as good as a very small one.
            let radii = radii.map(|radius| radius.max(1e-3));
            (GradientLine::Radial { center, radii }, radii[0])
        }
        Shape::Conic { from, at } => (GradientLine::Conic { center: point(at), from: *from }, 1.0),
    };
    let stops = stops(gradient, length)?;
    Some(Gradient { line, stops, repeating: gradient.repeating })
}

fn radii(size: &Extent<LengthPercentage>, circle: bool, at: [f32; 2], area: [f32; 2]) -> [f32; 2] {
    let near = [0, 1].map(|axis| at[axis].abs().min((area[axis] - at[axis]).abs()));
    let far = [0, 1].map(|axis| at[axis].abs().max((area[axis] - at[axis]).abs()));
    // An ellipse through a corner is shaped like the one that touches the sides.
    let corner = |sides: [f32; 2]| {
        if circle { [sides[0].hypot(sides[1]); 2] } else { sides.map(|side| side * std::f32::consts::SQRT_2) }
    };
    match size {
        Extent::ClosestSide if circle => [near[0].min(near[1]); 2],
        Extent::FarthestSide if circle => [far[0].max(far[1]); 2],
        Extent::ClosestSide => near,
        Extent::FarthestSide => far,
        Extent::ClosestCorner => corner(near),
        Extent::FarthestCorner => corner(far),
        Extent::Radii([x, y]) => [x.resolve(area[0]).max(0.0), y.resolve(area[1]).max(0.0)],
    }
}

/// How many steps stand in for a curve between two colors.
const STEPS: usize = 128;

/// <https://drafts.csswg.org/css-images/#color-stop-fixup>
fn stops(gradient: &image::Gradient<LengthPercentage>, length: f32) -> Option<Vec<(f32, Color)>> {
    let stops = &gradient.stops;
    let place = |at: &LengthPercentage| {
        let share = if length > 0.0 { at.resolve(length) / length } else { at.resolve(1.0) };
        if share.is_finite() { share } else { 0.0 }
    };
    let last = stops.len().checked_sub(1)?;
    let mut places: Vec<Option<f32>> = stops.iter().map(|stop| stop.at.as_ref().map(place)).collect();
    places[0].get_or_insert(0.0);
    places[last].get_or_insert(1.0);
    // Positions never go back.
    let mut most = f32::NEG_INFINITY;
    for place in places.iter_mut().flatten() {
        most = place.max(most);
        *place = most;
    }
    // Stops without one are spread evenly.
    let mut before = 0;
    for index in 1..places.len() {
        let Some(end) = places[index] else { continue };
        let start = places[before].unwrap_or(end);
        let count = (index - before) as f32;
        for (step, place) in places[before..index].iter_mut().enumerate() {
            *place = Some(start + (end - start) * step as f32 / count);
        }
        before = index;
    }
    let color = |index: usize| match stops.get(index)?.color {
        StopColor::Color(color) => Some(color),
        _ => None,
    };
    let color_after = |index: usize| color(index + 1);
    // Plain colors are mixed while drawing.
    let modern = stops.iter().any(|stop| matches!(stop.color, StopColor::Color(color) if !color.legacy));
    let default = modern.then_some((Space::Oklab, HueMethod::Shorter));
    let mixing = gradient.mixing.or(default).filter(|(space, _)| *space != Space::Srgb);
    let mut out = Vec::new();
    for (index, place) in places.iter().enumerate() {
        let place = (*place)?;
        if let Some(color) = color(index) {
            out.push((place, color.to_srgb()));
            let next = color_after(index).zip(places.get(index + 1).copied().flatten());
            if let (Some((next, end)), Some((space, method))) = (next, mixing)
                && end > place
            {
                out.extend((1..STEPS).map(|step| {
                    let at = step as f32 / STEPS as f32;
                    let mixed = color.mix(next, f64::from(at), space, method);
                    (place + (end - place) * at, mixed.to_srgb())
                }));
            }
            continue;
        }
        let (Some(from), Some(to)) = (color(index.wrapping_sub(1)), color(index + 1)) else { continue };
        let (start, end) = (places[index - 1]?, places[index + 1]?);
        let hint = (place - start) / (end - start);
        if hint <= 0.0 || hint >= 1.0 || hint.is_nan() {
            // All of one color, up to a sharp edge.
            out.extend([(place, from.to_srgb()), (place, to.to_srgb())]);
            continue;
        }
        let (space, method) = mixing.unwrap_or((Space::Srgb, HueMethod::Shorter));
        let power = 0.5f32.ln() / hint.ln();
        out.extend((1..STEPS).map(|step| {
            let at = step as f32 / STEPS as f32;
            let mixed = from.mix(to, f64::from(at.powf(power)), space, method);
            (start + (end - start) * at, mixed.to_srgb())
        }));
    }
    Some(out)
}
