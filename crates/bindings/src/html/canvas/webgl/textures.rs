use super::*;
use spook_css::color_space::Space;
pub(super) fn compressed(cx: &mut Cx, at: usize) -> JsResult {
    let gl = cx.state::<Gl>()?;
    for i in 0..at {
        cx.long(i)?;
    }
    if !matches!(cx.arg(at).as_object().map(|o| cx.vm.shape(o)), Some(spook_js::Shape::View(..))) {
        return cx.type_error("Expected an ArrayBufferView");
    }
    // WebGL 1 has no compressed formats until a compression extension is enabled.
    gl.error(Error::InvalidEnum)
}
pub(super) fn copy(cx: &mut Cx, sub: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let (cube, face) = match face(cx.ulong(0)?) {
        Ok(f) => f,
        Err(e) => return gl.error(e),
    };
    let level = cx.long(1)? as usize;
    let offset = if sub { [cx.long(2)? as usize, cx.long(3)? as usize] } else { [0; 2] };
    let internal = if sub { 0 } else { cx.ulong(2)? };
    let i = if sub { 4 } else { 3 };
    let [x, y, w, h] = [cx.long(i)?, cx.long(i + 1)?, cx.long(i + 2)?, cx.long(i + 3)?];
    let size = [w as usize, h as usize];
    if level > 12 || size.iter().any(|&n| n > MAX_SIZE >> level) || !sub && cx.long(7)? != 0 {
        return gl.error(Error::InvalidValue);
    }
    let texture = match bound(cx, &gl, cube) {
        Ok(t) => t,
        Err(e) => return gl.error(e),
    };
    let fmt = if sub {
        let Some(f) = texture.borrow().format(face, level) else {
            return gl.error(Error::InvalidOperation);
        };
        f
    } else {
        match format(internal, 5121) {
            Ok(f) => f,
            Err(e) => return gl.error(e),
        }
    };
    let mut pixels = vec![0; size[0] * size[1] * 4];
    let read = gl.gl.borrow_mut().read_target(x, y, size[0], size[1], &mut pixels);
    if let Err(e) = read {
        return gl.error(e);
    }
    let bytes = if fmt == Format::Rgba { pixels } else { convert(&pixels, fmt, false) };
    let unpack = spook_webgl::Unpack { alignment: 1, ..Default::default() };
    let result = if sub {
        texture.borrow_mut().sub_image(face, level, offset, size, &bytes, unpack)
    } else {
        texture.borrow_mut().image(face, level, size, fmt, Some(&bytes), unpack)
    };
    if let Err(e) = result {
        return gl.error(e);
    }
    Ok(Value::Undefined)
}
use spook_webgl::{Filter, Format, MAX_SIZE, Texture, Wrap};

type Handle = Rc<RefCell<Texture>>;
struct Object {
    owner: Value,
    texture: RefCell<Option<Handle>>,
}
impl State for Object {
    fn trace(&self, t: &mut Tracer) {
        t.value(self.owner);
    }
}
pub(super) fn create(cx: &mut Cx) -> JsResult {
    cx.state::<Gl>()?;
    cx.create("WebGLTexture", Object { owner: cx.this, texture: Default::default() })
}
pub(super) fn active(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let unit = cx.ulong(0)?.wrapping_sub(33984);
    if unit >= 8 {
        return gl.error(Error::InvalidEnum);
    }
    gl.active.set(unit as usize);
    Ok(Value::Undefined)
}
fn target(t: u32) -> Result<bool, Error> {
    match t {
        3553 => Ok(false),
        34067 => Ok(true),
        _ => Err(Error::InvalidEnum),
    }
}
pub(super) fn face(t: u32) -> Result<(bool, usize), Error> {
    match t {
        3553 => Ok((false, 0)),
        34069..=34074 => Ok((true, (t - 34069) as usize)),
        _ => Err(Error::InvalidEnum),
    }
}
pub(super) fn handle(cx: &Cx, value: Value, cube: bool) -> Result<Handle, Error> {
    let object = cx.state_of::<Object>(value).ok_or(Error::InvalidOperation)?;
    if object.owner != cx.this {
        return Err(Error::InvalidOperation);
    }
    object.texture.borrow().clone().filter(|t| t.borrow().is_cube() == cube).ok_or(Error::InvalidOperation)
}
fn bound(cx: &Cx, gl: &Gl, cube: bool) -> Result<Handle, Error> {
    handle(cx, gl.textures.get()[gl.active.get()][usize::from(cube)], cube)
}
pub(super) fn bind(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let cube = match target(cx.ulong(0)?) {
        Ok(c) => c,
        Err(e) => return gl.error(e),
    };
    let value = cx.arg(1);
    let texture = if value.is_nullish() {
        None
    } else {
        let Some(obj) = cx.state_of::<Object>(value) else {
            return cx.type_error("Expected WebGLTexture");
        };
        if obj.owner != cx.this {
            return gl.error(Error::InvalidOperation);
        }
        let t = obj.texture.borrow_mut().get_or_insert_with(|| gl.gl.borrow().create_texture(cube)).clone();
        Some(t)
    };
    let result = gl.gl.borrow_mut().bind_texture(gl.active.get(), cube, texture);
    if let Err(e) = result {
        return gl.error(e);
    }
    let mut slots = gl.textures.get();
    slots[gl.active.get()][usize::from(cube)] = if value.is_nullish() { Value::Null } else { value };
    gl.textures.set(slots);
    Ok(Value::Undefined)
}
pub(super) fn store(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let (name, v) = (cx.ulong(0)?, cx.long(1)?);
    let mut unpack = gl.unpack.get();
    match name {
        3317 if matches!(v, 1 | 2 | 4 | 8) => unpack.alignment = v as usize,
        3317 => return gl.error(Error::InvalidValue),
        37440 => unpack.flip_y = v != 0,
        37441 => unpack.premultiply = v != 0,
        _ => return gl.error(Error::InvalidEnum),
    }
    gl.unpack.set(unpack);
    Ok(Value::Undefined)
}
pub(super) fn parameter(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let (target_id, key, v) = (cx.ulong(0)?, cx.ulong(1)?, cx.ulong(2)?);
    let handle = match target(target_id).and_then(|cube| bound(cx, &gl, cube)) {
        Ok(t) => t,
        Err(e) => return gl.error(e),
    };
    let mut t = handle.borrow_mut();
    let filter = if v % 2 == 0 { Filter::Nearest } else { Filter::Linear };
    match key {
        10240 if matches!(v, 9728 | 9729) => t.mag = filter,
        10241 if matches!(v, 9728 | 9729 | 9984..=9987) => {
            t.min = filter;
            t.mip = match v {
                9984 | 9985 => Some(Filter::Nearest),
                9986 | 9987 => Some(Filter::Linear),
                _ => None,
            };
        }
        10242 | 10243 => {
            t.wrap[(key - 10242) as usize] = match v {
                33071 => Wrap::Clamp,
                10497 => Wrap::Repeat,
                33648 => Wrap::Mirror,
                _ => return gl.error(Error::InvalidEnum),
            }
        }
        _ => return gl.error(Error::InvalidEnum),
    }
    Ok(Value::Undefined)
}
pub(super) fn mipmap(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let result = target(cx.ulong(0)?)
        .and_then(|cube| bound(cx, &gl, cube))
        .and_then(|t| t.borrow_mut().generate_mipmap());
    if let Err(e) = result {
        return gl.error(e);
    }
    Ok(Value::Undefined)
}
fn format(f: u32, ty: u32) -> Result<Format, Error> {
    match (f, ty) {
        (6406, 5121) => Ok(Format::Alpha),
        (6407, 5121) => Ok(Format::Rgb),
        (6408, 5121) => Ok(Format::Rgba),
        (6409, 5121) => Ok(Format::Luminance),
        (6410, 5121) => Ok(Format::LuminanceAlpha),
        (6407, 33635) => Ok(Format::Rgb565),
        (6408, 32819) => Ok(Format::Rgba4444),
        (6408, 32820) => Ok(Format::Rgba5551),
        (6406..=6410, 33635 | 32819 | 32820) => Err(Error::InvalidOperation),
        _ => Err(Error::InvalidEnum),
    }
}
fn convert(bytes: &[u8], format: Format, premultiplied: bool) -> Vec<u8> {
    let mut result = Vec::with_capacity(bytes.len() / 4 * format.size());
    for &[r, g, b, a] in bytes.as_chunks::<4>().0 {
        let straight = |v: u8| {
            if a == 0 { 0 } else { ((u16::from(v) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8 }
        };
        let [r, g, b] = if premultiplied { [r, g, b].map(straight) } else { [r, g, b] };
        let [x, y, z, w] = [r, g, b, a].map(u16::from);
        match format {
            Format::Alpha => result.push(a),
            Format::Luminance => result.push(r),
            Format::LuminanceAlpha => result.extend([r, a]),
            Format::Rgb => result.extend([r, g, b]),
            Format::Rgba => result.extend([r, g, b, a]),
            Format::Rgb565 => result.extend(((x >> 3) << 11 | (y >> 2) << 5 | z >> 3).to_ne_bytes()),
            Format::Rgba4444 => {
                result.extend(((x >> 4) << 12 | (y >> 4) << 8 | (z >> 4) << 4 | w >> 4).to_ne_bytes())
            }
            Format::Rgba5551 => {
                result.extend(((x >> 3) << 11 | (y >> 3) << 6 | (z >> 3) << 1 | w >> 7).to_ne_bytes())
            }
        }
    }
    result
}
pub(super) fn image(cx: &mut Cx, sub: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let target = cx.ulong(0)?;
    let level = cx.long(1)? as usize;
    let internal = if sub { 0 } else { cx.ulong(2)? };
    let offset = if sub { [cx.long(2)? as usize, cx.long(3)? as usize] } else { [0; 2] };
    let array = cx.arg_count() >= 9;
    let mut size = [0; 2];
    if array {
        let i = if sub { 4 } else { 3 };
        size = [cx.long(i)? as usize, cx.long(i + 1)? as usize];
        if !sub && cx.long(5)? != 0 {
            return gl.error(Error::InvalidValue);
        }
    }
    let i = if array {
        6
    } else if sub {
        4
    } else {
        3
    };
    let (f, ty) = (cx.ulong(i)?, cx.ulong(i + 1)?);
    let pixels = cx.arg(i + 2);
    let image_data = if array { None } else { super::super::pixels::read(cx, pixels) };
    let source = if !array && image_data.is_none() {
        let Some(src) = super::super::source(cx, pixels)? else {
            return Ok(Value::Undefined);
        };
        if !src.is_clean {
            return cx.throw("SecurityError", "The texture source is not origin-clean");
        }
        let is_frame = cx.state_of::<crate::webcodecs::FrameHolder>(pixels).is_some();
        Some(if is_frame { src.fitted() } else { src })
    } else {
        None
    };
    let (cube, face) = match face(target) {
        Ok(f) => f,
        Err(e) => return gl.error(e),
    };
    let fmt = match format(f, ty) {
        Ok(fmt) => fmt,
        Err(e) => return gl.error(e),
    };
    if !sub && f != internal {
        return gl.error(Error::InvalidOperation);
    }
    if level > 12 || size.iter().any(|&x| x > MAX_SIZE >> level) {
        return gl.error(Error::InvalidValue);
    }
    let tex = match bound(cx, &gl, cube) {
        Ok(t) => t,
        Err(e) => return gl.error(e),
    };
    if sub && tex.borrow().format(face, level) != Some(fmt) {
        return gl.error(Error::InvalidOperation);
    }
    let mut unpack = gl.unpack.get();
    let data = if let Some(mut pixels) = image_data {
        // <https://registry.khronos.org/webgl/specs/latest/1.0/#PIXEL_STORAGE_PARAMETERS>
        pixels.convert(Space::Srgb);
        let bytes = pixels.bytes;
        size = [pixels.width as usize, pixels.height as usize];
        if size.iter().any(|&x| x > MAX_SIZE >> level) || bytes.len() != size[0] * size[1] * 4 {
            return gl.error(Error::InvalidValue);
        }
        unpack.alignment = 1;
        Some(convert(&bytes, fmt, false))
    } else if let Some(src) = source {
        size = src.picture.size().map(|n| n as usize);
        if size.iter().any(|&x| x > MAX_SIZE >> level) {
            return gl.error(Error::InvalidValue);
        }
        unpack.alignment = 1;
        Some(convert(src.picture.in_space(Space::Srgb).bytes(), fmt, true))
    } else if pixels.is_nullish() {
        None
    } else {
        let Some((mem, start, len)) = cx.vm.buffer_source_range(pixels) else {
            return cx.type_error("Expected an ArrayBufferView");
        };
        let expected = if ty == 5121 { "Uint8Array" } else { "Uint16Array" };
        if !matches!(pixels.as_object().map(|o|cx.vm.shape(o)),Some(spook_js::Shape::View(kind,..)) if kind==expected)
        {
            return gl.error(Error::InvalidOperation);
        }
        let row = size[0] * fmt.size();
        let needed =
            if size[1] == 0 { 0 } else { (size[1] - 1) * row.next_multiple_of(unpack.alignment) + row };
        if len < needed {
            return gl.error(Error::InvalidOperation);
        }
        let bytes = mem.borrow();
        let Some(slice) = bytes.get(start..).and_then(|b| b.get(..needed)) else {
            return gl.error(Error::InvalidOperation);
        };
        Some(slice.to_vec())
    };
    let result = if sub {
        let Some(bytes) = data else {
            return gl.error(Error::InvalidValue);
        };
        tex.borrow_mut().sub_image(face, level, offset, size, &bytes, unpack)
    } else {
        tex.borrow_mut().image(face, level, size, fmt, data.as_deref(), unpack)
    };
    if let Err(e) = result {
        return gl.error(e);
    }
    Ok(Value::Undefined)
}
