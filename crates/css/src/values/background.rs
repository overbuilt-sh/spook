//! Backgrounds and shadows: <https://drafts.csswg.org/css-backgrounds/>, and
//! masks: <https://drafts.fxtf.org/css-masking/#masks>

use super::color::parse_any;
use super::color_space::AnyColor;
use super::filter::{BlendMode, blend_mode};
use super::image::{Image, background_position, image, offset, position};
use super::property::{Longhand, Value, exact_color, keyword, length, non_negative_length};
use super::{Color, Length, LengthPercentage};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Repeat,
    No,
    Space,
    Round,
}

/// What a background moves along with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attachment {
    /// The box that it is in.
    Scroll,
    /// What is in the box, if that scrolls.
    Local,
    /// The window.
    Fixed,
}

/// Which part of a box something covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxArea {
    Border,
    Padding,
    Content,
    /// The names that SVG has for these. In boxes they are the content box, the
    /// border box and, for lack of another, the border box again.
    Fill,
    Stroke,
    View,
    /// The shapes of its letters.
    Text,
    /// What its border covers, as if that had solid colors.
    BorderArea,
    /// Both of these.
    BorderAreaText,
    /// Everything, in and around the box.
    All,
}

/// What part of a mask's picture says how much shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskMode {
    /// Whichever suits the kind of picture.
    MatchSource,
    Alpha,
    Luminance,
}

/// How a mask goes together with those below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Composite {
    Add,
    Subtract,
    Intersect,
    Exclude,
}

/// The properties that make up the layers of a background or a mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerPart {
    Image,
    X,
    Y,
    Size,
    Repeat,
    Attachment,
    Origin,
    Clip,
    Mode,
    Composite,
    Blend,
}

impl LayerPart {
    pub const BACKGROUND: [Self; 8] =
        [Self::Image, Self::X, Self::Y, Self::Size, Self::Repeat, Self::Attachment, Self::Origin, Self::Clip];
    pub const MASK: [Self; 9] = [
        Self::Image,
        Self::X,
        Self::Y,
        Self::Size,
        Self::Repeat,
        Self::Origin,
        Self::Clip,
        Self::Mode,
        Self::Composite,
    ];
}

#[derive(Clone, Debug, PartialEq)]
pub enum BackgroundSize<L> {
    Cover,
    Contain,
    /// `None` is `auto`.
    Sizes([Option<L>; 2]),
}

/// The value of one background property, with an item for each layer.
#[derive(Clone, Debug, PartialEq)]
pub enum LayerValues {
    Images(Vec<Image<Length>>),
    Offsets(Vec<Length>),
    Sizes(Vec<BackgroundSize<Length>>),
    Repeats(Vec<[Repeat; 2]>),
    Attachments(Vec<Attachment>),
    Areas(Vec<BoxArea>),
    Modes(Vec<MaskMode>),
    Composites(Vec<Composite>),
    Blends(Vec<BlendMode>),
}

/// Layers are front to back. There is one for each picture; other lists repeat
/// until they are long enough.
#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundStyle {
    pub images: Vec<Image<LengthPercentage>>,
    pub x: Vec<LengthPercentage>,
    pub y: Vec<LengthPercentage>,
    pub sizes: Vec<BackgroundSize<LengthPercentage>>,
    pub repeats: Vec<[Repeat; 2]>,
    pub attachments: Vec<Attachment>,
    pub origins: Vec<BoxArea>,
    pub clips: Vec<BoxArea>,
    /// Only for masks, like `composites`.
    pub modes: Vec<MaskMode>,
    pub composites: Vec<Composite>,
    /// Only for backgrounds.
    pub blends: Vec<BlendMode>,
}

impl Default for BackgroundStyle {
    fn default() -> Self {
        Self {
            images: Vec::new(),
            x: vec![LengthPercentage::Percent(0.0)],
            y: vec![LengthPercentage::Percent(0.0)],
            sizes: vec![BackgroundSize::Sizes([None, None])],
            repeats: vec![[Repeat::Repeat; 2]],
            attachments: vec![Attachment::Scroll],
            origins: vec![BoxArea::Padding],
            clips: vec![BoxArea::Border],
            modes: vec![MaskMode::MatchSource],
            composites: vec![Composite::Add],
            blends: vec![BlendMode::Normal],
        }
    }
}

pub struct Layer<'a> {
    pub image: &'a Image<LengthPercentage>,
    pub at: [&'a LengthPercentage; 2],
    pub size: &'a BackgroundSize<LengthPercentage>,
    pub repeat: [Repeat; 2],
    pub attachment: Attachment,
    pub origin: BoxArea,
    pub clip: BoxArea,
    pub mode: MaskMode,
    pub composite: Composite,
    pub blend: BlendMode,
}

impl BoxArea {
    /// Whether it is the shape of something, which only is valid for clipping.
    pub fn is_shape(self) -> bool {
        self.has_letters() || self.has_border()
    }

    pub fn has_letters(self) -> bool {
        matches!(self, Self::Text | Self::BorderAreaText)
    }

    pub fn has_border(self) -> bool {
        matches!(self, Self::BorderArea | Self::BorderAreaText)
    }
}

impl BackgroundStyle {
    /// What masks start out with.
    pub fn mask() -> Self {
        Self { origins: vec![BoxArea::Border], ..Self::default() }
    }

    /// Copies one part of all layers.
    pub fn copy(&mut self, part: LayerPart, from: &Self) {
        match part {
            LayerPart::Image => self.images.clone_from(&from.images),
            LayerPart::X => self.x.clone_from(&from.x),
            LayerPart::Y => self.y.clone_from(&from.y),
            LayerPart::Size => self.sizes.clone_from(&from.sizes),
            LayerPart::Repeat => self.repeats.clone_from(&from.repeats),
            LayerPart::Attachment => self.attachments.clone_from(&from.attachments),
            LayerPart::Origin => self.origins.clone_from(&from.origins),
            LayerPart::Clip => self.clips.clone_from(&from.clips),
            LayerPart::Mode => self.modes.clone_from(&from.modes),
            LayerPart::Composite => self.composites.clone_from(&from.composites),
            LayerPart::Blend => self.blends.clone_from(&from.blends),
        }
    }

    /// Sets one part of all layers.
    pub fn set(
        &mut self,
        part: LayerPart,
        values: &LayerValues,
        color: Color,
        length: &impl Fn(&Length) -> LengthPercentage,
    ) {
        match values {
            LayerValues::Images(list) => {
                self.images = list.iter().map(|image| image.map(color, length)).collect();
            }
            LayerValues::Offsets(list) => {
                *(if part == LayerPart::X { &mut self.x } else { &mut self.y }) =
                    list.iter().map(length).collect();
            }
            LayerValues::Sizes(list) => {
                let size = |size: &BackgroundSize<Length>| match size {
                    BackgroundSize::Cover => BackgroundSize::Cover,
                    BackgroundSize::Contain => BackgroundSize::Contain,
                    BackgroundSize::Sizes(sizes) => {
                        BackgroundSize::Sizes(sizes.each_ref().map(|size| size.as_ref().map(length)))
                    }
                };
                self.sizes = list.iter().map(size).collect();
            }
            LayerValues::Repeats(list) => self.repeats.clone_from(list),
            LayerValues::Attachments(list) => self.attachments.clone_from(list),
            LayerValues::Areas(list) => {
                *(if part == LayerPart::Origin { &mut self.origins } else { &mut self.clips }) = list.clone();
            }
            LayerValues::Modes(list) => self.modes.clone_from(list),
            LayerValues::Composites(list) => self.composites.clone_from(list),
            LayerValues::Blends(list) => self.blends.clone_from(list),
        }
    }

    pub fn layer(&self, index: usize) -> Option<Layer<'_>> {
        fn pick<T>(list: &[T], index: usize) -> Option<&T> {
            list.get(index % list.len().max(1))
        }
        Some(Layer {
            image: self.images.get(index)?.shown(),
            at: [pick(&self.x, index)?, pick(&self.y, index)?],
            size: pick(&self.sizes, index)?,
            repeat: *pick(&self.repeats, index)?,
            attachment: *pick(&self.attachments, index)?,
            origin: *pick(&self.origins, index)?,
            clip: *pick(&self.clips, index)?,
            mode: *pick(&self.modes, index)?,
            composite: *pick(&self.composites, index)?,
            blend: *pick(&self.blends, index)?,
        })
    }

    /// Whether any layer has a picture.
    pub fn is_visible(&self) -> bool {
        self.images.iter().any(|image| *image.shown() != Image::None)
    }

    /// The part that the color covers, which is that of the last layer.
    pub fn color_clip(&self) -> BoxArea {
        let last = self.images.len().max(1) - 1;
        self.clips.get(last % self.clips.len().max(1)).copied().unwrap_or(BoxArea::Border)
    }

    /// What the color moves along with, which also is that of the last layer.
    pub fn color_attachment(&self) -> Attachment {
        let last = self.images.len().max(1) - 1;
        self.attachments.get(last % self.attachments.len().max(1)).copied().unwrap_or(Attachment::Scroll)
    }
}

fn size(cursor: &mut Cursor) -> Option<BackgroundSize<Length>> {
    let words = [("cover", BackgroundSize::Cover), ("contain", BackgroundSize::Contain)];
    if let Some(size) = keyword(cursor, &words) {
        return Some(size);
    }
    let one = |cursor: &mut Cursor| {
        keyword(cursor, &[("auto", None)]).or_else(|| non_negative_length(cursor).map(Some))
    };
    let width = one(cursor)?;
    let mut ahead = *cursor;
    ahead.skip_whitespace();
    let height = one(&mut ahead);
    if height.is_some() {
        *cursor = ahead;
    }
    Some(BackgroundSize::Sizes([width, height.flatten()]))
}

fn repeat(cursor: &mut Cursor) -> Option<[Repeat; 2]> {
    let both = [("repeat-x", [Repeat::Repeat, Repeat::No]), ("repeat-y", [Repeat::No, Repeat::Repeat])];
    if let Some(repeat) = keyword(cursor, &both) {
        return Some(repeat);
    }
    let one = |cursor: &mut Cursor| {
        keyword(
            cursor,
            &[
                ("repeat", Repeat::Repeat),
                ("no-repeat", Repeat::No),
                ("space", Repeat::Space),
                ("round", Repeat::Round),
            ],
        )
    };
    let across = one(cursor)?;
    let mut ahead = *cursor;
    ahead.skip_whitespace();
    let down = one(&mut ahead);
    if down.is_some() {
        *cursor = ahead;
    }
    Some([across, down.unwrap_or(across)])
}

fn attachment(cursor: &mut Cursor) -> Option<Attachment> {
    let words = [("scroll", Attachment::Scroll), ("local", Attachment::Local), ("fixed", Attachment::Fixed)];
    keyword(cursor, &words)
}

fn area(cursor: &mut Cursor) -> Option<BoxArea> {
    keyword(
        cursor,
        &[
            ("border-box", BoxArea::Border),
            ("padding-box", BoxArea::Padding),
            ("content-box", BoxArea::Content),
        ],
    )
}

fn clip(cursor: &mut Cursor) -> Option<BoxArea> {
    let shape = |cursor: &mut Cursor| {
        keyword(cursor, &[("text", BoxArea::Text), ("border-area", BoxArea::BorderArea)])
    };
    if let Some(area) = area(cursor) {
        return Some(area);
    }
    let first = shape(cursor)?;
    let mut ahead = *cursor;
    ahead.skip_whitespace();
    if shape(&mut ahead).is_some_and(|second| second != first) {
        *cursor = ahead;
        return Some(BoxArea::BorderAreaText);
    }
    Some(first)
}

/// The boxes of masks, which also have names from SVG.
fn mask_area(cursor: &mut Cursor) -> Option<BoxArea> {
    let svg = [("fill-box", BoxArea::Fill), ("stroke-box", BoxArea::Stroke), ("view-box", BoxArea::View)];
    area(cursor).or_else(|| keyword(cursor, &svg))
}

fn mask_clip(cursor: &mut Cursor) -> Option<BoxArea> {
    mask_area(cursor).or_else(|| keyword(cursor, &[("no-clip", BoxArea::All), ("text", BoxArea::Text)]))
}

fn mode(cursor: &mut Cursor) -> Option<MaskMode> {
    let words = [
        ("match-source", MaskMode::MatchSource),
        ("alpha", MaskMode::Alpha),
        ("luminance", MaskMode::Luminance),
    ];
    keyword(cursor, &words)
}

fn composite(cursor: &mut Cursor) -> Option<Composite> {
    let words = [
        ("add", Composite::Add),
        ("subtract", Composite::Subtract),
        ("intersect", Composite::Intersect),
        ("exclude", Composite::Exclude),
    ];
    keyword(cursor, &words)
}

/// `-webkit-mask-composite`, which has names of its own.
pub fn old_composite(cursor: Cursor) -> Option<Value> {
    let words = [
        ("source-over", Composite::Add),
        ("source-out", Composite::Subtract),
        ("source-in", Composite::Intersect),
        ("xor", Composite::Exclude),
    ];
    let read = |cursor: &mut Cursor| keyword(cursor, &words).or_else(|| composite(cursor));
    list(cursor, read).map(|all| Value::Layers(LayerValues::Composites(all).into()))
}

fn list<T>(cursor: Cursor, parse: impl Fn(&mut Cursor) -> Option<T>) -> Option<Vec<T>> {
    let parts = cursor.split_commas().into_iter();
    parts
        .map(|mut part| {
            part.trim();
            parse(&mut part).filter(|_| part.is_empty())
        })
        .collect()
}

/// The value of a property other than the shorthand.
pub fn longhand(cursor: Cursor, part: LayerPart, is_mask: bool) -> Option<Value> {
    let values = match part {
        LayerPart::Image => LayerValues::Images(list(cursor, image)?),
        LayerPart::X => LayerValues::Offsets(list(cursor, |c| offset(c, "left", "right"))?),
        LayerPart::Y => LayerValues::Offsets(list(cursor, |c| offset(c, "top", "bottom"))?),
        LayerPart::Size => LayerValues::Sizes(list(cursor, size)?),
        LayerPart::Repeat => LayerValues::Repeats(list(cursor, repeat)?),
        LayerPart::Attachment => LayerValues::Attachments(list(cursor, attachment)?),
        LayerPart::Origin => LayerValues::Areas(list(cursor, if is_mask { mask_area } else { area })?),
        LayerPart::Clip => LayerValues::Areas(list(cursor, if is_mask { mask_clip } else { clip })?),
        LayerPart::Mode => LayerValues::Modes(list(cursor, mode)?),
        LayerPart::Composite => LayerValues::Composites(list(cursor, composite)?),
        LayerPart::Blend => LayerValues::Blends(list(cursor, blend_mode)?),
    };
    Some(Value::Layers(values.into()))
}

type Parsed = Option<Vec<(Longhand, Value)>>;

/// `background-position` or `mask-position`, for both axes. `property` makes
/// either of them.
pub fn positions(cursor: Cursor, property: fn(LayerPart) -> Longhand) -> Parsed {
    // Three parts are only for backgrounds.
    let is_mask = property(LayerPart::X) == Longhand::Mask(LayerPart::X);
    let place = if is_mask { position } else { background_position };
    let (mut x, mut y) = (Vec::new(), Vec::new());
    for mut part in cursor.split_commas() {
        part.trim();
        let [across, down] = place(&mut part).filter(|_| part.is_empty())?;
        x.push(across);
        y.push(down);
    }
    let value = |list| Value::Layers(LayerValues::Offsets(list).into());
    Some(vec![(property(LayerPart::X), value(x)), (property(LayerPart::Y), value(y))])
}

pub fn shorthand(cursor: Cursor) -> Parsed {
    read_shorthand(cursor, |_| {})
}

/// The specified components of one background layer, before the parser
/// resolves an edge offset or supplies defaults. CSSOM needs these when
/// reading or removing a position set through the shorthand.
#[derive(Default)]
pub(crate) struct LayerTokens<'a> {
    pub image: &'a [Token],
    pub position: &'a [Token],
    pub size: &'a [Token],
    pub repeat: &'a [Token],
    pub attachment: &'a [Token],
    pub origin: &'a [Token],
    pub clip: &'a [Token],
    pub color: &'a [Token],
}

pub(crate) fn layer_tokens(tokens: &[Token]) -> Option<Vec<LayerTokens<'_>>> {
    let mut layers = Vec::new();
    read_shorthand(Cursor::new(tokens), |layer| layers.push(layer))?;
    Some(layers)
}

fn read_shorthand<'a>(cursor: Cursor<'a>, mut record: impl FnMut(LayerTokens<'a>)) -> Parsed {
    let (mut images, mut x, mut y, mut sizes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut repeats, mut attachments, mut origins, mut clips) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut last_color = Value::Initial;
    let layers = cursor.split_commas();
    let count = layers.len();
    for (index, mut part) in layers.into_iter().enumerate() {
        part.trim();
        if part.is_empty() {
            return None;
        }
        let (mut picture, mut place, mut extent, mut tiling, mut attached, mut shade) =
            (None, None, None, None, None, None);
        let mut areas = Vec::new();
        let mut layer = LayerTokens::default();
        while !part.is_empty() {
            let before = part.tokens();
            let used = |after: Cursor| &before[..before.len() - after.tokens().len()];
            if picture.is_none()
                && let Some(value) = image(&mut part)
            {
                layer.image = used(part);
                picture = Some(value);
            } else if place.is_none()
                && let Some(value) = background_position(&mut part)
            {
                layer.position = used(part);
                place = Some(value);
                part.skip_whitespace();
                if part.eat(&Token::Delim('/')) {
                    part.skip_whitespace();
                    let start = part.tokens();
                    extent = Some(size(&mut part)?);
                    layer.size = &start[..start.len() - part.tokens().len()];
                }
            } else if tiling.is_none()
                && let Some(value) = repeat(&mut part)
            {
                layer.repeat = used(part);
                tiling = Some(value);
            } else if attached.is_none()
                && let Some(value) = attachment(&mut part)
            {
                layer.attachment = used(part);
                attached = Some(value);
            } else if areas.len() < 2
                && let Some(value) = clip(&mut part)
            {
                let is_clipped = areas.first().is_some_and(|area: &BoxArea| area.is_shape());
                if is_clipped && value.is_shape() {
                    return None;
                }
                if !value.is_shape() && (areas.is_empty() || is_clipped) {
                    layer.origin = used(part);
                }
                if !is_clipped {
                    layer.clip = used(part);
                }
                areas.push(value);
            } else if shade.is_none()
                && index + 1 == count
                && let Some(value) = exact_color(&mut part)
            {
                layer.color = used(part);
                shade = Some(value);
            } else {
                return None;
            }
            part.skip_whitespace();
        }
        record(layer);
        let [across, down] = place.unwrap_or([Length::Percent(0.0), Length::Percent(0.0)]);
        images.push(picture.unwrap_or(Image::None));
        x.push(across);
        y.push(down);
        sizes.push(extent.unwrap_or(BackgroundSize::Sizes([None, None])));
        repeats.push(tiling.unwrap_or([Repeat::Repeat; 2]));
        attachments.push(attached.unwrap_or(Attachment::Scroll));
        // One box is for both, unless it is only valid for clipping.
        let (origin, clip) = match areas.as_slice() {
            [] => (BoxArea::Padding, BoxArea::Border),
            [BoxArea::Text] => (BoxArea::Padding, BoxArea::Text),
            [one] if one.is_shape() => (BoxArea::Border, *one),
            [one] => (*one, *one),
            [first, second, ..] if first.is_shape() => (*second, *first),
            [first, second, ..] => (*first, *second),
        };
        origins.push(origin);
        clips.push(clip);
        last_color = shade.unwrap_or(last_color);
    }
    let value = |values: LayerValues| Value::Layers(values.into());
    Some(vec![
        (Longhand::BackgroundColor, last_color),
        (Longhand::Background(LayerPart::Image), value(LayerValues::Images(images))),
        (Longhand::Background(LayerPart::X), value(LayerValues::Offsets(x))),
        (Longhand::Background(LayerPart::Y), value(LayerValues::Offsets(y))),
        (Longhand::Background(LayerPart::Size), value(LayerValues::Sizes(sizes))),
        (Longhand::Background(LayerPart::Repeat), value(LayerValues::Repeats(repeats))),
        (Longhand::Background(LayerPart::Attachment), value(LayerValues::Attachments(attachments))),
        (Longhand::Background(LayerPart::Origin), value(LayerValues::Areas(origins))),
        (Longhand::Background(LayerPart::Clip), value(LayerValues::Areas(clips))),
    ])
}

/// The `mask` shorthand.
pub fn mask(cursor: Cursor) -> Parsed {
    let (mut images, mut x, mut y, mut sizes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut repeats, mut origins, mut clips) = (Vec::new(), Vec::new(), Vec::new());
    let (mut modes, mut composites) = (Vec::new(), Vec::new());
    for mut part in cursor.split_commas() {
        part.trim();
        if part.is_empty() {
            return None;
        }
        let (mut picture, mut place, mut extent, mut tiling, mut kind, mut mix) =
            (None, None, None, None, None, None);
        let mut areas = Vec::new();
        while !part.is_empty() {
            if picture.is_none()
                && let Some(value) = image(&mut part)
            {
                picture = Some(value);
            } else if place.is_none()
                && let Some(value) = position(&mut part)
            {
                place = Some(value);
                part.skip_whitespace();
                if part.eat(&Token::Delim('/')) {
                    part.skip_whitespace();
                    extent = Some(size(&mut part)?);
                }
            } else if tiling.is_none()
                && let Some(value) = repeat(&mut part)
            {
                tiling = Some(value);
            } else if areas.len() < 2
                && let Some(value) = mask_clip(&mut part)
            {
                areas.push(value);
            } else if kind.is_none()
                && let Some(value) = mode(&mut part)
            {
                kind = Some(value);
            } else if mix.is_none()
                && let Some(value) = composite(&mut part)
            {
                mix = Some(value);
            } else {
                return None;
            }
            part.skip_whitespace();
        }
        let [across, down] = place.unwrap_or([Length::Percent(0.0), Length::Percent(0.0)]);
        images.push(picture.unwrap_or(Image::None));
        x.push(across);
        y.push(down);
        sizes.push(extent.unwrap_or(BackgroundSize::Sizes([None, None])));
        repeats.push(tiling.unwrap_or([Repeat::Repeat; 2]));
        modes.push(kind.unwrap_or(MaskMode::MatchSource));
        composites.push(mix.unwrap_or(Composite::Add));
        let only_clips = |area: &BoxArea| matches!(area, BoxArea::All | BoxArea::Text);
        // One box is for both, unless it is only valid for clipping.
        let (origin, clip) = match areas.as_slice() {
            [] => (BoxArea::Border, BoxArea::Border),
            [one] if only_clips(one) => (BoxArea::Border, *one),
            [one] => (*one, *one),
            [first, second, ..] if only_clips(first) => (*second, *first),
            [first, second, ..] => (*first, *second),
        };
        origins.push(origin);
        clips.push(clip);
    }
    let value = |part, values: LayerValues| (Longhand::Mask(part), Value::Layers(values.into()));
    Some(vec![
        value(LayerPart::Image, LayerValues::Images(images)),
        value(LayerPart::X, LayerValues::Offsets(x)),
        value(LayerPart::Y, LayerValues::Offsets(y)),
        value(LayerPart::Size, LayerValues::Sizes(sizes)),
        value(LayerPart::Repeat, LayerValues::Repeats(repeats)),
        value(LayerPart::Origin, LayerValues::Areas(origins)),
        value(LayerPart::Clip, LayerValues::Areas(clips)),
        value(LayerPart::Mode, LayerValues::Modes(modes)),
        value(LayerPart::Composite, LayerValues::Composites(composites)),
    ])
}

/// A shadow as written. Without a color it has that of the text.
#[derive(Clone, Debug, PartialEq)]
pub struct ShadowValue {
    pub color: Option<Color>,
    /// What the color is made of, if that says more than the color.
    pub made: Option<Rc<[Token]>>,
    /// Right, down, blur and spread.
    pub lengths: [Length; 4],
    pub inset: bool,
}

/// Lengths are in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    /// `None` is the color of the text.
    pub color: Option<Color>,
    /// The same as scripts see it, if it is in a color space of its own.
    pub exact: Option<AnyColor>,
    pub offset: [f32; 2],
    pub blur: f32,
    pub spread: f32,
    pub inset: bool,
}

/// `none` or a list. Text has no spread and no inset shadows.
pub fn shadows(mut cursor: Cursor, text: bool) -> Option<Rc<[ShadowValue]>> {
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        return cursor.is_empty().then(|| Vec::new().into());
    }
    let mut shadows = Vec::new();
    for mut part in cursor.split_commas() {
        let (mut shade, mut inset, mut lengths) = (None, false, Vec::new());
        part.trim();
        while !part.is_empty() {
            if shade.is_none()
                && let Some(value) = exact_color(&mut part)
            {
                shade = Some(value);
            } else if !inset && !text && keyword(&mut part, &[("inset", ())]).is_some() {
                inset = true;
            } else if lengths.is_empty() {
                while lengths.len() < if text { 3 } else { 4 } {
                    // Only the blur has to be positive.
                    let next =
                        if lengths.len() == 2 { non_negative_length(&mut part) } else { length(&mut part) };
                    let Some(next) = next else { break };
                    if matches!(next, Length::Percent(_)) {
                        return None;
                    }
                    lengths.push(next);
                    part.skip_whitespace();
                }
                if lengths.len() < 2 {
                    return None;
                }
            } else {
                return None;
            }
            part.skip_whitespace();
        }
        if lengths.is_empty() {
            return None;
        }
        lengths.resize(4, Length::Px(0.0));
        let (color, made) = match shade {
            Some(Value::Color(color)) => (Some(color), None),
            Some(Value::MixedColor(tokens)) => {
                (parse_any(&mut Cursor::new(&tokens), None, 0).map(AnyColor::to_srgb), Some(tokens))
            }
            _ => (None, None),
        };
        shadows.push(ShadowValue { color, made, lengths: lengths.try_into().ok()?, inset });
    }
    Some(shadows.into())
}
