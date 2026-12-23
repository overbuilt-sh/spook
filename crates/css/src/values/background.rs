//! Backgrounds and shadows: <https://drafts.csswg.org/css-backgrounds/>

use super::image::{Image, image, offset, position};
use super::property::{Longhand, Value, color, keyword, length, non_negative_length};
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

/// Which part of a box something covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxArea {
    Border,
    Padding,
    Content,
    /// The shapes of its letters.
    Text,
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
    /// Whether the picture stays put when the page scrolls.
    Fixed(Vec<bool>),
    Areas(Vec<BoxArea>),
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
    pub fixed: Vec<bool>,
    pub origins: Vec<BoxArea>,
    pub clips: Vec<BoxArea>,
}

impl Default for BackgroundStyle {
    fn default() -> Self {
        Self {
            images: Vec::new(),
            x: vec![LengthPercentage::ZERO],
            y: vec![LengthPercentage::ZERO],
            sizes: vec![BackgroundSize::Sizes([None, None])],
            repeats: vec![[Repeat::Repeat; 2]],
            fixed: vec![false],
            origins: vec![BoxArea::Padding],
            clips: vec![BoxArea::Border],
        }
    }
}

pub struct Layer<'a> {
    pub image: &'a Image<LengthPercentage>,
    pub at: [&'a LengthPercentage; 2],
    pub size: &'a BackgroundSize<LengthPercentage>,
    pub repeat: [Repeat; 2],
    pub fixed: bool,
    pub origin: BoxArea,
    pub clip: BoxArea,
}

impl BackgroundStyle {
    pub fn layer(&self, index: usize) -> Option<Layer<'_>> {
        fn pick<T>(list: &[T], index: usize) -> Option<&T> {
            list.get(index % list.len().max(1))
        }
        Some(Layer {
            image: self.images.get(index)?,
            at: [pick(&self.x, index)?, pick(&self.y, index)?],
            size: pick(&self.sizes, index)?,
            repeat: *pick(&self.repeats, index)?,
            fixed: *pick(&self.fixed, index)?,
            origin: *pick(&self.origins, index)?,
            clip: *pick(&self.clips, index)?,
        })
    }

    /// Whether any layer has a picture.
    pub fn is_visible(&self) -> bool {
        self.images.iter().any(|image| *image != Image::None)
    }

    /// The part that the color covers, which is that of the last layer.
    pub fn color_clip(&self) -> BoxArea {
        let last = self.images.len().max(1) - 1;
        self.clips.get(last % self.clips.len().max(1)).copied().unwrap_or(BoxArea::Border)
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

fn attachment(cursor: &mut Cursor) -> Option<bool> {
    keyword(cursor, &[("scroll", false), ("local", false), ("fixed", true)])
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
    area(cursor).or_else(|| keyword(cursor, &[("text", BoxArea::Text)]))
}

/// The value of a property other than the shorthand.
pub fn longhand(cursor: Cursor, property: Longhand) -> Option<Value> {
    fn list<T>(cursor: Cursor, parse: impl Fn(&mut Cursor) -> Option<T>) -> Option<Vec<T>> {
        let parts = cursor.split_commas().into_iter();
        parts
            .map(|mut part| {
                part.trim();
                parse(&mut part).filter(|_| part.is_empty())
            })
            .collect()
    }
    let values = match property {
        Longhand::BackgroundImage => LayerValues::Images(list(cursor, image)?),
        Longhand::BackgroundX => LayerValues::Offsets(list(cursor, |c| offset(c, "left", "right"))?),
        Longhand::BackgroundY => LayerValues::Offsets(list(cursor, |c| offset(c, "top", "bottom"))?),
        Longhand::BackgroundSize => LayerValues::Sizes(list(cursor, size)?),
        Longhand::BackgroundRepeat => LayerValues::Repeats(list(cursor, repeat)?),
        Longhand::BackgroundAttachment => LayerValues::Fixed(list(cursor, attachment)?),
        Longhand::BackgroundOrigin => LayerValues::Areas(list(cursor, area)?),
        Longhand::BackgroundClip => LayerValues::Areas(list(cursor, clip)?),
        _ => return None,
    };
    Some(Value::Layers(values.into()))
}

type Parsed = Option<Vec<(Longhand, Value)>>;

/// `background-position`, for both axes.
pub fn positions(cursor: Cursor) -> Parsed {
    let (mut x, mut y) = (Vec::new(), Vec::new());
    for mut part in cursor.split_commas() {
        part.trim();
        let [across, down] = position(&mut part).filter(|_| part.is_empty())?;
        x.push(across);
        y.push(down);
    }
    let value = |list| Value::Layers(LayerValues::Offsets(list).into());
    Some(vec![(Longhand::BackgroundX, value(x)), (Longhand::BackgroundY, value(y))])
}

pub fn shorthand(cursor: Cursor) -> Parsed {
    let (mut images, mut x, mut y, mut sizes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut repeats, mut fixed, mut origins, mut clips) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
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
            } else if attached.is_none()
                && let Some(value) = attachment(&mut part)
            {
                attached = Some(value);
            } else if areas.len() < 2
                && let Some(value) = clip(&mut part)
            {
                areas.push(value);
            } else if shade.is_none()
                && index + 1 == count
                && let Some(value) = color(&mut part)
            {
                shade = Some(value);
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
        fixed.push(attached.unwrap_or(false));
        // One box is for both, unless it is only valid for clipping.
        let (origin, clip) = match areas.as_slice() {
            [] => (BoxArea::Padding, BoxArea::Border),
            [BoxArea::Text] => (BoxArea::Padding, BoxArea::Text),
            [one] => (*one, *one),
            [first, second, ..] => (*first, *second),
        };
        origins.push(origin);
        clips.push(clip);
        last_color = shade.unwrap_or(last_color);
    }
    let value = |values: LayerValues| Value::Layers(values.into());
    Some(vec![
        (Longhand::BackgroundColor, last_color),
        (Longhand::BackgroundImage, value(LayerValues::Images(images))),
        (Longhand::BackgroundX, value(LayerValues::Offsets(x))),
        (Longhand::BackgroundY, value(LayerValues::Offsets(y))),
        (Longhand::BackgroundSize, value(LayerValues::Sizes(sizes))),
        (Longhand::BackgroundRepeat, value(LayerValues::Repeats(repeats))),
        (Longhand::BackgroundAttachment, value(LayerValues::Fixed(fixed))),
        (Longhand::BackgroundOrigin, value(LayerValues::Areas(origins))),
        (Longhand::BackgroundClip, value(LayerValues::Areas(clips))),
    ])
}

/// A shadow as written. Without a color it has that of the text.
#[derive(Clone, Debug, PartialEq)]
pub struct ShadowValue {
    pub color: Option<Color>,
    /// Right, down, blur and spread.
    pub lengths: [Length; 4],
    pub inset: bool,
}

/// Lengths are in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    /// `None` is the color of the text.
    pub color: Option<Color>,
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
                && let Some(value) = color(&mut part)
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
        let color = if let Some(Value::Color(color)) = shade { Some(color) } else { None };
        shadows.push(ShadowValue { color, lengths: lengths.try_into().ok()?, inset });
    }
    Some(shadows.into())
}
