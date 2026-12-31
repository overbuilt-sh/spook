//! <https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#pixel-manipulation>

use super::context::Context;
use super::{check_word, color_space};
use crate::html::structured_clone::new_buffer;
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::color_space::Space;
use spook_graphics::gamut::recolor;
use spook_graphics::surface::Picture;
use spook_js::{JsResult, Shape, Tracer, Value};

/// The most pixels in one object.
const MAX_PIXELS: u64 = 1 << 26;

struct ImageData {
    width: u32,
    height: u32,
    space: Space,
    data: Value,
}

impl State for ImageData {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.data);
    }
}

fn check_size(cx: &mut Cx, width: u32, height: u32) -> JsResult<()> {
    if width == 0 || height == 0 {
        return cx.throw("IndexSizeError", "The size is zero");
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return cx.vm.throw_range("The size is too large");
    }
    Ok(())
}

/// `[EnforceRange] long`
fn long(cx: &mut Cx, index: usize) -> JsResult<i32> {
    let number = cx.double(index)?.trunc();
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&number) {
        return cx.type_error("The number is out of range");
    }
    Ok(number as i32)
}

/// The size, color space and pixels of an `ImageData`. Colors are not multiplied with their alpha.
#[derive(Clone, Debug)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub space: Space,
    pub bytes: Vec<u8>,
}

impl Pixels {
    fn blank(width: u32, height: u32, space: Space) -> Self {
        Self { width, height, space, bytes: vec![0; width as usize * height as usize * 4] }
    }

    pub fn convert(&mut self, space: Space) {
        recolor(&mut self.bytes, self.space, space);
        self.space = space;
    }

    /// `None` if there are not as many bytes as there should be.
    pub fn picture(&self) -> Option<Picture> {
        let picture = Picture::from_rgba(self.width, self.height, &self.bytes)?;
        Some(picture.meant_in(self.space))
    }
}

/// The color space that is asked for, if any:
/// <https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#imagedatasettings>
fn settings(cx: &mut Cx, index: usize) -> JsResult<Option<Space>> {
    let settings = cx.dict(index)?;
    let space = color_space(cx, settings)?;
    check_word(cx, settings, "pixelFormat", &["rgba-unorm8", "rgba-float16"])?;
    Ok(space)
}

fn with_bytes(cx: &mut Cx, pixels: Pixels) -> JsResult<ImageData> {
    let Pixels { width, height, space, bytes } = pixels;
    let buffer = new_buffer(cx, bytes)?;
    let constructor = cx.vm.builtin("Uint8ClampedArray")?;
    let data = cx.vm.construct_object(constructor, &[buffer])?;
    Ok(ImageData { width, height, space, data })
}

/// What an `ImageData` holds.
pub fn read(cx: &mut Cx, value: Value) -> Option<Pixels> {
    let image = cx.state_of::<ImageData>(value)?;
    let bytes = cx.vm.buffer_source_bytes(image.data).unwrap_or_default();
    Some(Pixels { width: image.width, height: image.height, space: image.space, bytes })
}

pub fn image(cx: &mut Cx, pixels: Pixels) -> JsResult {
    cx.in_own_realm(|cx| {
        let state = with_bytes(cx, pixels)?;
        cx.create("ImageData", state)
    })
}

fn construct(cx: &mut Cx) -> JsResult {
    let data = cx.arg(0);
    let is_array = data
        .as_object()
        .is_some_and(|object| matches!(cx.vm.shape(object), Shape::View("Uint8ClampedArray", ..)));
    if !is_array {
        let (width, height) = (cx.ulong(0)?, cx.ulong(1)?);
        let space = settings(cx, 2)?.unwrap_or(Space::Srgb);
        check_size(cx, width, height)?;
        let state = with_bytes(cx, Pixels::blank(width, height, space))?;
        return cx.construct(state);
    }
    let length = cx.vm.buffer_source_range(data).map_or(0, |(.., length)| length);
    let width = cx.ulong(1)?;
    let given_height = if cx.has(2) { Some(cx.ulong(2)?) } else { None };
    let space = settings(cx, 3)?.unwrap_or(Space::Srgb);
    if length == 0 || !length.is_multiple_of(4) {
        return cx.throw("InvalidStateError", "The data are not whole pixels");
    }
    if width == 0 || !(length / 4).is_multiple_of(width as usize) {
        return cx.throw("IndexSizeError", "The data are not whole rows");
    }
    let height = (length / 4 / width as usize) as u32;
    if given_height.is_some_and(|given| given != height) {
        return cx.throw("IndexSizeError", "The height does not fit the data");
    }
    cx.construct(ImageData { width, height, space, data })
}

pub const IMAGE_DATA: Interface = interface("ImageData").everywhere().constructor(2, construct).members(&[
    Get("width", |cx| Ok(cx.state::<ImageData>()?.width.into())),
    Get("height", |cx| Ok(cx.state::<ImageData>()?.height.into())),
    Get("data", |cx| Ok(cx.state::<ImageData>()?.data)),
    Get("colorSpace", |cx| {
        let space = cx.state::<ImageData>()?.space;
        cx.new_string(space.name())
    }),
]);

pub fn create(cx: &mut Cx) -> JsResult {
    let (width, height, space) = match cx.state_of::<ImageData>(cx.arg(0)) {
        Some(other) => (other.width, other.height, other.space),
        None if cx.arg_count() < 2 => return cx.type_error("The argument is not an ImageData"),
        None => {
            let (width, height) = (long(cx, 0)?.unsigned_abs(), long(cx, 1)?.unsigned_abs());
            let space = settings(cx, 2)?;
            (width, height, space.unwrap_or(cx.state::<Context>()?.attributes.space))
        }
    };
    check_size(cx, width, height)?;
    image(cx, Pixels::blank(width, height, space))
}

/// A start and a length that does not point backwards.
fn forwards(start: i32, length: i32) -> (i32, u32) {
    (if length < 0 { start.saturating_add(length) } else { start }, length.unsigned_abs())
}

pub fn get(cx: &mut Cx) -> JsResult {
    let [x, y, width, height] = [long(cx, 0)?, long(cx, 1)?, long(cx, 2)?, long(cx, 3)?];
    let space = settings(cx, 4)?;
    let ((x, width), (y, height)) = (forwards(x, width), forwards(y, height));
    check_size(cx, width, height)?;
    let context = cx.state::<Context>()?;
    if !context.backing.is_clean() {
        return cx.throw("SecurityError", "The canvas shows data of other origins");
    }
    let own = context.attributes.space;
    let bytes = context.surface().read(x, y, width, height);
    let mut pixels = Pixels { width, height, space: own, bytes };
    pixels.convert(space.unwrap_or(own));
    image(cx, pixels)
}

pub fn put(cx: &mut Cx) -> JsResult {
    let Some(image) = cx.state_of::<ImageData>(cx.arg(0)) else {
        return cx.type_error("The argument is not an ImageData");
    };
    let at = [long(cx, 1)?, long(cx, 2)?];
    let mut part = [0, 0, image.width, image.height];
    if cx.arg_count() > 3 {
        let [x, y, width, height] = [long(cx, 3)?, long(cx, 4)?, long(cx, 5)?, long(cx, 6)?];
        let ((x, width), (y, height)) = (forwards(x, width), forwards(y, height));
        let clamp = |start: i32, length: u32, limit: u32| {
            let end = (i64::from(start) + i64::from(length)).clamp(0, limit.into()) as u32;
            let start = start.max(0) as u32;
            (start, end.saturating_sub(start))
        };
        let ((x, width), (y, height)) = (clamp(x, width, image.width), clamp(y, height, image.height));
        part = [x, y, width, height];
    }
    let context = cx.state::<Context>()?;
    let Some(mut pixels) = read(cx, cx.arg(0)) else { return Ok(Value::Undefined) };
    // Before the colors are multiplied with their alpha, which loses some of them.
    pixels.convert(context.attributes.space);
    if let Some(picture) = pixels.picture() {
        context.surface().write(&picture, at, part);
        context.backing.changed(cx);
    }
    Ok(Value::Undefined)
}
