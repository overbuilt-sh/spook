//! <https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#pixel-manipulation>

use super::context::Context;
use crate::html::structured_clone::new_buffer;
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, State, interface};
use spook_graphics::surface::Picture;
use spook_js::{JsResult, Shape, Tracer, Value};

/// The most pixels in one object.
const MAX_PIXELS: u64 = 1 << 26;

struct ImageData {
    width: u32,
    height: u32,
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

/// <https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#imagedatasettings>
fn check_settings(cx: &mut Cx, index: usize) -> JsResult<()> {
    let settings = cx.dict(index)?;
    let words: [(&str, &[&str]); 2] = [
        ("colorSpace", &["srgb", "srgb-linear", "display-p3", "display-p3-linear"]),
        ("pixelFormat", &["rgba-unorm8", "rgba-float16"]),
    ];
    for (name, known) in words {
        if cx.member_string(settings, name)?.is_some_and(|word| !known.contains(&word.as_str())) {
            return cx.type_error(&format!("That is no {name}"));
        }
    }
    Ok(())
}

fn with_bytes(cx: &mut Cx, width: u32, height: u32, bytes: Vec<u8>) -> JsResult<ImageData> {
    let buffer = new_buffer(cx, bytes)?;
    let constructor = cx.vm.builtin("Uint8ClampedArray")?;
    let data = cx.vm.construct_object(constructor, &[buffer])?;
    Ok(ImageData { width, height, data })
}

/// The size and pixels of an `ImageData`.
pub fn read(cx: &mut Cx, value: Value) -> Option<(u32, u32, Vec<u8>)> {
    let image = cx.state_of::<ImageData>(value)?;
    Some((image.width, image.height, cx.vm.buffer_source_bytes(image.data).unwrap_or_default()))
}

pub fn image(cx: &mut Cx, width: u32, height: u32, bytes: Vec<u8>) -> JsResult {
    let state = with_bytes(cx, width, height, bytes)?;
    cx.create("ImageData", state)
}

fn construct(cx: &mut Cx) -> JsResult {
    let data = cx.arg(0);
    let is_array = data
        .as_object()
        .is_some_and(|object| matches!(cx.vm.shape(object), Shape::View("Uint8ClampedArray", ..)));
    if !is_array {
        let (width, height) = (cx.ulong(0)?, cx.ulong(1)?);
        check_settings(cx, 2)?;
        check_size(cx, width, height)?;
        let state = with_bytes(cx, width, height, vec![0; width as usize * height as usize * 4])?;
        return cx.construct(state);
    }
    let length = cx.vm.buffer_source_range(data).map_or(0, |(.., length)| length);
    let width = cx.ulong(1)?;
    let given_height = if cx.has(2) { Some(cx.ulong(2)?) } else { None };
    check_settings(cx, 3)?;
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
    cx.construct(ImageData { width, height, data })
}

pub const IMAGE_DATA: Interface = interface("ImageData").everywhere().constructor(2, construct).members(&[
    Get("width", |cx| Ok(cx.state::<ImageData>()?.width.into())),
    Get("height", |cx| Ok(cx.state::<ImageData>()?.height.into())),
    Get("data", |cx| Ok(cx.state::<ImageData>()?.data)),
    Get("colorSpace", |cx| cx.new_string("srgb")),
]);

pub fn create(cx: &mut Cx) -> JsResult {
    let (width, height) = match cx.state_of::<ImageData>(cx.arg(0)) {
        Some(other) => (other.width, other.height),
        None if cx.arg_count() < 2 => return cx.type_error("The argument is not an ImageData"),
        None => {
            let size = (long(cx, 0)?.unsigned_abs(), long(cx, 1)?.unsigned_abs());
            check_settings(cx, 2)?;
            size
        }
    };
    check_size(cx, width, height)?;
    let state = with_bytes(cx, width, height, vec![0; width as usize * height as usize * 4])?;
    cx.create("ImageData", state)
}

/// A start and a length that does not point backwards.
fn forwards(start: i32, length: i32) -> (i32, u32) {
    (if length < 0 { start.saturating_add(length) } else { start }, length.unsigned_abs())
}

pub fn get(cx: &mut Cx) -> JsResult {
    let [x, y, width, height] = [long(cx, 0)?, long(cx, 1)?, long(cx, 2)?, long(cx, 3)?];
    check_settings(cx, 4)?;
    let ((x, width), (y, height)) = (forwards(x, width), forwards(y, height));
    check_size(cx, width, height)?;
    let context = cx.state::<Context>()?;
    if !context.backing.is_clean() {
        return cx.throw("SecurityError", "The canvas shows data of other origins");
    }
    let bytes = context.surface().read(x, y, width, height);
    let state = with_bytes(cx, width, height, bytes)?;
    cx.create("ImageData", state)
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
    let bytes = cx.vm.buffer_source_bytes(image.data).unwrap_or_default();
    let context = cx.state::<Context>()?;
    if let Some(picture) = Picture::from_rgba(image.width, image.height, &bytes) {
        context.surface().write(&picture, at, part);
        context.backing.changed(cx);
    }
    Ok(Value::Undefined)
}
