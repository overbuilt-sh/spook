//! <https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#images-2>

use super::{Backing, Source, pixels, size};
use crate::fetch::blob::Blob;
use crate::jobs;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::Color;
use spook_graphics::Surface;
use spook_graphics::surface::{Blend, Ink, Pen, Picture};
use spook_js::{JsResult, Tracer, Value};
use std::cell::RefCell;

/// A picture that is ready to be drawn.
#[derive(Clone)]
pub struct Bitmap {
    pub picture: Picture,
    pub is_clean: bool,
}

impl std::fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bitmap").field("size", &self.picture.size()).finish_non_exhaustive()
    }
}

/// What an `ImageBitmap` holds: nothing once it is closed.
pub struct Holder(RefCell<Option<Bitmap>>);

impl State for Holder {}

impl Holder {
    pub fn get(&self) -> Option<Bitmap> {
        self.0.borrow().clone()
    }

    pub fn take(&self) -> Option<Bitmap> {
        self.0.take()
    }
}

pub fn object(cx: &mut Cx, bitmap: Bitmap) -> JsResult {
    let [width, height] = bitmap.picture.size().map(|side| side as usize);
    cx.vm.add_external_bytes(width * height * 4);
    cx.create("ImageBitmap", Holder(RefCell::new(Some(bitmap))))
}

fn side(cx: &mut Cx, axis: usize) -> JsResult {
    let bitmap = cx.state::<Holder>()?.get();
    Ok(bitmap.map_or(0, |bitmap| bitmap.picture.size()[axis]).into())
}

pub const IMAGE_BITMAP: Interface = interface("ImageBitmap").everywhere().members(&[
    Get("width", |cx| side(cx, 0)),
    Get("height", |cx| side(cx, 1)),
    Method("close", 0, |cx| {
        cx.state::<Holder>()?.take();
        Ok(Value::Undefined)
    }),
]);

/// How a bitmap is made from a picture.
struct Plan {
    /// Where it starts and how large it is, which may be negative.
    part: Option<[i32; 4]>,
    resize: [Option<u32>; 2],
    is_flipped: bool,
    is_smooth: bool,
}

/// One of the words that a member of a dictionary may have.
fn word(cx: &mut Cx, options: Option<spook_js::ObjectId>, name: &str, known: &[&str]) -> JsResult<String> {
    let word = cx.member_string(options, name)?.unwrap_or_else(|| known[0].to_owned());
    if known.contains(&word.as_str()) { Ok(word) } else { cx.type_error(&format!("'{word}' is no {name}")) }
}

fn plan(cx: &mut Cx) -> JsResult<Plan> {
    let has_part = cx.arg_count() > 2;
    if has_part && cx.arg_count() < 5 {
        return cx.type_error("Wrong number of arguments");
    }
    let mut part = None;
    if has_part {
        let numbers = [cx.long(1)?, cx.long(2)?, cx.long(3)?, cx.long(4)?];
        if numbers[2] == 0 || numbers[3] == 0 {
            return cx.vm.throw_range("The part is empty");
        }
        part = Some(numbers);
    }
    let options = cx.dict(if has_part { 5 } else { 1 })?;
    word(cx, options, "colorSpaceConversion", &["default", "none"])?;
    let orientation = word(cx, options, "imageOrientation", &["from-image", "flipY", "none"])?;
    word(cx, options, "premultiplyAlpha", &["default", "none", "premultiply"])?;
    let mut resize = [None; 2];
    // In the order of the alphabet.
    let height = cx.member(options, "resizeHeight")?;
    resize[1] = height.map(|value| cx.whole(value)).transpose()?;
    let quality = word(cx, options, "resizeQuality", &["low", "pixelated", "medium", "high"])?;
    let width = cx.member(options, "resizeWidth")?;
    resize[0] = width.map(|value| cx.whole(value)).transpose()?;
    if resize.contains(&Some(0)) {
        return cx.throw("InvalidStateError", "The bitmap would be empty");
    }
    Ok(Plan {
        part,
        resize: resize.map(|side| side.map(|side| u32::try_from(side).unwrap_or(u32::MAX))),
        is_flipped: orientation == "flipY",
        is_smooth: quality != "pixelated",
    })
}

impl Plan {
    /// <https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#cropped-to-the-source-rectangle-with-formatting>
    fn apply(&self, picture: Picture) -> Option<Picture> {
        let size = picture.size();
        let mut picture = picture;
        if let Some([x, y, width, height]) = self.part {
            let start = [x.saturating_add(width.min(0)), y.saturating_add(height.min(0))];
            let mut part = Surface::new(width.unsigned_abs(), height.unsigned_abs());
            part.set_space(picture.space());
            part.write(&picture, start.map(i32::saturating_neg), [0, 0, size[0], size[1]]);
            picture = part.picture()?;
        }
        let from = picture.size();
        // A side that is not given keeps the proportions.
        let scaled = |side: usize, by: u32| {
            let side = f64::from(from[side]) * f64::from(by) / f64::from(from[1 - side]);
            side.ceil() as u32
        };
        let to = match self.resize {
            [None, None] => from,
            [Some(width), None] => [width, scaled(1, width)],
            [None, Some(height)] => [scaled(0, height), height],
            [Some(width), Some(height)] => [width, height],
        };
        if to == from && !self.is_flipped {
            return Some(picture);
        }
        resized(&picture, to, self.is_flipped, self.is_smooth)
    }
}

/// A picture with another size, and upside down if that is wanted.
pub fn resized(picture: &Picture, to: [u32; 2], is_flipped: bool, is_smooth: bool) -> Option<Picture> {
    let from = picture.size();
    let mut out = Surface::new(to[0], to[1]);
    out.set_space(picture.space());
    let ink = Ink::Color(Color::BLACK);
    let down = if is_flipped { [-1.0, to[1] as f32] } else { [1.0, 0.0] };
    let pen = Pen {
        ink: &ink,
        transform: [1.0, 0.0, 0.0, down[0], 0.0, down[1]],
        alpha: 1.0,
        blend: Blend::OVER,
        shadow: None,
        clip: None,
        smooth: is_smooth && to != from,
    };
    let whole = |size: [u32; 2]| [0.0, 0.0, size[0] as f32, size[1] as f32];
    out.draw(picture, whole(from), whole(to), &pen);
    out.picture()
}

/// `createImageBitmap(image, options)` and `createImageBitmap(image, x, y, width, height, options)`
pub fn create(cx: &mut Cx) -> JsResult {
    let (plan, value) = (plan(cx)?, cx.arg(0));
    let promise = cx.vm.new_host_promise();
    if let Some(blob) = cx.state_of::<Blob>(value) {
        let finish = move |cx: &mut Cx, values: &[Value], decoded: Option<spook_graphics::Bitmap>| {
            let source = decoded.map(|bitmap| Source::new(Picture::of(&bitmap), true));
            settle(cx, values[0], &plan, source);
        };
        let Some(bytes) = blob.bytes.memory().cloned() else {
            let contents = blob.bytes.clone();
            let work = move || spook_graphics::Bitmap::decode(&contents.read().ok()?);
            jobs::start(cx, vec![promise.into()], work, move |cx, values, decoded| {
                finish(cx, values, decoded.flatten());
            });
            return Ok(promise.into());
        };
        cx.queue(vec![promise.into()], move |cx, values| {
            // A broken picture must not take everything down with it.
            let decode = || spook_graphics::Bitmap::decode(&bytes);
            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(decode)).unwrap_or(None);
            finish(cx, values, decoded);
        });
        return Ok(promise.into());
    }
    let source = if let Some(pixels) = pixels::read(cx, value) {
        if pixels.bytes.is_empty() {
            return cx.throw("InvalidStateError", "The data were sent elsewhere");
        }
        pixels.picture().map(|picture| Source::new(picture, true))
    } else {
        let source = super::source_at(cx, value, false, &|_| 1.0)?;
        let is_frame = cx.state_of::<crate::webcodecs::FrameHolder>(value).is_some();
        source.map(|source| if is_frame { source.fitted() } else { source })
    };
    if source.is_none() {
        return cx.throw("InvalidStateError", "There is no picture yet");
    }
    cx.queue(vec![promise.into()], move |cx, values| settle(cx, values[0], &plan, source));
    Ok(promise.into())
}

fn settle(cx: &mut Cx, promise: Value, plan: &Plan, source: Option<Source>) {
    let Value::Object(promise) = promise else { return };
    let bitmap = source.and_then(|Source { picture, is_clean, .. }| {
        plan.apply(picture).map(|picture| Bitmap { picture, is_clean })
    });
    let result = match bitmap.map(|bitmap| object(cx, bitmap)) {
        Some(Ok(object)) => Ok(object),
        _ => Err(cx.new_exception("InvalidStateError", "The picture cannot be used")),
    };
    cx.vm.settle_promise(promise, result);
}

/// The context that only shows bitmaps.
pub struct BitmapContext {
    pub canvas: Value,
    pub backing: Backing,
}

impl State for BitmapContext {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.canvas);
    }
}

fn show(cx: &mut Cx) -> JsResult {
    let context = cx.state::<BitmapContext>()?;
    let backing = &context.backing;
    if cx.arg(0).is_nullish() {
        let size = match cx.node_of(context.canvas) {
            Some(node) => size(cx, node),
            None => backing.size(),
        };
        backing.resize(cx, size);
        return Ok(Value::Undefined);
    }
    let Some(holder) = cx.state_of::<Holder>(cx.arg(0)) else {
        return cx.type_error("The argument is not an ImageBitmap");
    };
    let Some(Bitmap { picture, is_clean }) = holder.take() else {
        return cx.throw("InvalidStateError", "The bitmap is closed");
    };
    let was = backing.size();
    let surface = Surface::showing(picture);
    let is_resized = was != [surface.width(), surface.height()];
    *backing.surface() = surface;
    backing.set_clean(is_clean);
    if is_resized && backing.is_shown {
        cx.world.embedder.surface_resized();
    }
    backing.changed(cx);
    Ok(Value::Undefined)
}

pub const BITMAP_CONTEXT: Interface = interface("ImageBitmapRenderingContext").everywhere().members(&[
    Get("canvas", |cx| Ok(cx.state::<BitmapContext>()?.canvas)),
    Method("transferFromImageBitmap", 1, show),
]);
