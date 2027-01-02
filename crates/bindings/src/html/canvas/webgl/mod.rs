//! Experimental WebGL 1 bindings. Only compiled with the webgl feature.
use super::{Backing, Picture, Surface};
use crate::webidl::{
    Cx, Interface,
    Member::{Const, Get, Method},
    State, interface,
};
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use spook_webgl::{Attributes, Context, Error, Rect};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
mod draw;
mod programs;
mod state;
mod targets;
mod textures;
pub const TEXTURE: Interface = interface("WebGLTexture");
pub const FRAMEBUFFER: Interface = interface("WebGLFramebuffer");
pub const RENDERBUFFER: Interface = interface("WebGLRenderbuffer");
pub const SHADER: Interface = interface("WebGLShader");
pub const PROGRAM: Interface = interface("WebGLProgram");
pub const LOCATION: Interface = interface("WebGLUniformLocation");
pub const BUFFER: Interface = interface("WebGLBuffer");

pub(super) struct Gl {
    active: Cell<usize>,
    textures: Cell<[[Value; 2]; 8]>,
    framebuffer: Cell<Value>,
    renderbuffer: Cell<Value>,
    unpack: Cell<spook_webgl::Unpack>,
    current: Cell<Value>,
    objects: Rc<Cell<usize>>,
    canvas: Value,
    pub(super) backing: Backing,
    gl: RefCell<Context>,
}
impl State for Gl {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.canvas);
        tracer.value(self.current.get());
        tracer.value(self.framebuffer.get());
        tracer.value(self.renderbuffer.get());
        for t in self.textures.get().into_iter().flatten() {
            tracer.value(t);
        }
    }
}
impl Gl {
    fn error(&self, e: Error) -> JsResult {
        self.gl.borrow_mut().record(e);
        Ok(Value::Undefined)
    }
    fn finish(&self, cx: &Cx, result: Result<(), Error>) -> JsResult {
        if let Err(e) = result {
            return self.error(e);
        }
        if self.gl.borrow().is_default_framebuffer() {
            self.present(cx);
        }
        Ok(Value::Undefined)
    }
    fn present(&self, cx: &Cx) {
        let gl = self.gl.borrow();
        let (w, h) = gl.size();
        if self.backing.size() != [w as u32, h as u32] {
            return;
        }
        let Ok(bytes) = gl.canvas_pixels() else {
            return;
        };
        if let Some(picture) = Picture::from_bytes([w as u32, h as u32], &bytes) {
            *self.backing.surface() = Surface::showing(picture);
            self.backing.changed(cx);
        }
    }
    pub(super) fn resize(&self, cx: &Cx, size: [u32; 2]) {
        self.backing.resize(cx, size);
        let result = self.gl.borrow_mut().resize(size[0] as usize, size[1] as usize);
        if let Err(e) = result {
            self.gl.borrow_mut().record(e);
        } else {
            self.present(cx);
        }
    }
}
pub(super) fn create(cx: &mut Cx, node: NodeId) -> JsResult {
    let options = cx.dict(1)?;
    let mut flag = |key, default| -> JsResult<bool> {
        Ok(cx.member(options, key)?.map_or(default, |v| cx.vm.to_boolean(v)))
    };
    let attributes = Attributes {
        alpha: flag("alpha", true)?,
        antialias: flag("antialias", true)?,
        depth: flag("depth", true)?,
        premultiplied_alpha: flag("premultipliedAlpha", true)?,
        preserve_drawing_buffer: flag("preserveDrawingBuffer", false)?,
        stencil: flag("stencil", false)?,
    };
    super::refuse_placeholder(cx)?;
    if let Some(value) = super::kept(cx, cx.this, "context") {
        return Ok(if cx.state_of::<Gl>(value).is_some() { value } else { Value::Null });
    }
    let size = super::size(cx, node);
    let budget = cx.world.webgl.get_or_init(Default::default);
    let Ok(gl) = Context::new(budget, size[0] as usize, size[1] as usize, attributes) else {
        return Ok(Value::Null);
    };
    let backing = Backing::shown(cx, cx.this, size);
    if !size.contains(&0) && backing.surface().bytes() == 0 {
        return Ok(Value::Null);
    }
    cx.view_of(node).show_surface(node, &backing.surface);
    let state = Gl {
        active: Cell::new(0),
        textures: Cell::new([[Value::Null; 2]; 8]),
        framebuffer: Cell::new(Value::Null),
        renderbuffer: Cell::new(Value::Null),
        unpack: Default::default(),
        current: Cell::new(Value::Null),
        objects: Default::default(),
        canvas: cx.this,
        backing,
        gl: RefCell::new(gl),
    };
    if !attributes.alpha {
        state.present(cx);
    }
    let value = cx.create("WebGLRenderingContext", state)?;
    cx.set_cached("context", value);
    Ok(value)
}
fn attributes(cx: &mut Cx) -> JsResult {
    let a = cx.state::<Gl>()?.gl.borrow().attributes();
    let obj = cx.vm.new_object();
    for (key, v) in [
        ("alpha", a.alpha),
        ("antialias", a.antialias),
        ("depth", a.depth),
        ("stencil", a.stencil),
        ("premultipliedAlpha", a.premultiplied_alpha),
        ("preserveDrawingBuffer", a.preserve_drawing_buffer),
    ] {
        cx.put(obj, key, v.into());
    }
    Ok(obj.into())
}
fn clear(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let mask = cx.ulong(0)?;
    let result = gl.gl.borrow_mut().clear_mask(mask);
    gl.finish(cx, result)
}
fn clear_color(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let color = [cx.double(0)?, cx.double(1)?, cx.double(2)?, cx.double(3)?];
    gl.gl.borrow_mut().state.clear_color = color.map(|v| v.clamp(0., 1.) as f32);
    Ok(Value::Undefined)
}
fn rect(cx: &mut Cx, viewport: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let [x, y, w, h] = [cx.long(0)?, cx.long(1)?, cx.long(2)?, cx.long(3)?];
    if w < 0 || h < 0 {
        return gl.error(Error::InvalidValue);
    }
    let mut r = Rect { x, y, width: w as u32, height: h as u32 };
    if viewport {
        r.width = r.width.min(spook_webgl::MAX_SIZE as u32);
        r.height = r.height.min(spook_webgl::MAX_SIZE as u32);
        gl.gl.borrow_mut().state.viewport = r;
    } else {
        gl.gl.borrow_mut().state.scissor = r;
    }
    Ok(Value::Undefined)
}
fn read_pixels(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let [x, y, w, h] = [cx.long(0)?, cx.long(1)?, cx.long(2)?, cx.long(3)?];
    let (format, ty) = (cx.ulong(4)?, cx.ulong(5)?);
    if w < 0 || h < 0 {
        return gl.error(Error::InvalidValue);
    }
    if format != 0x1908 || ty != 0x1401 {
        return gl.error(Error::InvalidEnum);
    }
    let value = cx.arg(6);
    let Some((memory, start, len)) = cx.vm.buffer_source_range(value) else {
        return gl.error(Error::InvalidValue);
    };
    if !matches!(value.as_object().map(|o| cx.vm.shape(o)), Some(spook_js::Shape::View("Uint8Array", ..))) {
        return gl.error(Error::InvalidOperation);
    }
    let result = memory.write(|bytes| {
        let dst = bytes.get_mut(start..).and_then(|b| b.get_mut(..len)).ok_or(Error::InvalidOperation)?;
        gl.gl.borrow_mut().read_target(x, y, w as usize, h as usize, dst)
    });
    if let Err(e) = result {
        return gl.error(e);
    }
    Ok(Value::Undefined)
}
pub const CONTEXT: Interface = interface("WebGLRenderingContext").members(&[
    Const("POINTS", 0.),
    Const("VERTEX_ATTRIB_ARRAY_ENABLED", 34338.),
    Const("VERTEX_ATTRIB_ARRAY_SIZE", 34339.),
    Const("VERTEX_ATTRIB_ARRAY_STRIDE", 34340.),
    Const("VERTEX_ATTRIB_ARRAY_TYPE", 34341.),
    Const("CURRENT_VERTEX_ATTRIB", 34342.),
    Const("VERTEX_ATTRIB_ARRAY_NORMALIZED", 34922.),
    Method("getVertexAttrib", 2, draw::get_attribute),
    Method("vertexAttrib1f", 2, |cx| draw::constant(cx, 1, false)),
    Method("vertexAttrib2f", 3, |cx| draw::constant(cx, 2, false)),
    Method("vertexAttrib3f", 4, |cx| draw::constant(cx, 3, false)),
    Method("vertexAttrib4f", 5, |cx| draw::constant(cx, 4, false)),
    Method("vertexAttrib1fv", 2, |cx| draw::constant(cx, 1, true)),
    Method("vertexAttrib2fv", 2, |cx| draw::constant(cx, 2, true)),
    Method("vertexAttrib3fv", 2, |cx| draw::constant(cx, 3, true)),
    Method("vertexAttrib4fv", 2, |cx| draw::constant(cx, 4, true)),
    Method("compressedTexImage2D", 7, |cx| textures::compressed(cx, 6)),
    Method("compressedTexSubImage2D", 8, |cx| textures::compressed(cx, 7)),
    Method("copyTexImage2D", 8, |cx| textures::copy(cx, false)),
    Method("copyTexSubImage2D", 8, |cx| textures::copy(cx, true)),
    Method("getParameter", 1, state::parameter),
    Method("enable", 1, |cx| state::toggle(cx, Some(true))),
    Method("disable", 1, |cx| state::toggle(cx, Some(false))),
    Method("isEnabled", 1, |cx| state::toggle(cx, None)),
    Method("depthFunc", 1, state::depth_func),
    Method("depthMask", 1, state::depth_mask),
    Method("colorMask", 4, state::color_mask),
    Method("clearDepth", 1, state::clear_depth),
    Method("clearStencil", 1, state::clear_stencil),
    Method("stencilMask", 1, |cx| state::stencil(cx, 0, false)),
    Method("stencilMaskSeparate", 2, |cx| state::stencil(cx, 0, true)),
    Method("stencilFunc", 3, |cx| state::stencil(cx, 1, false)),
    Method("stencilFuncSeparate", 4, |cx| state::stencil(cx, 1, true)),
    Method("stencilOp", 3, |cx| state::stencil(cx, 2, false)),
    Method("stencilOpSeparate", 4, |cx| state::stencil(cx, 2, true)),
    Method("blendFunc", 2, |cx| state::blend_func(cx, false)),
    Method("blendFuncSeparate", 4, |cx| state::blend_func(cx, true)),
    Const("VENDOR", 7936.),
    Const("RENDERER", 7937.),
    Const("VERSION", 7938.),
    Const("SHADING_LANGUAGE_VERSION", 35724.),
    Const("MAX_TEXTURE_SIZE", 3379.),
    Const("MAX_CUBE_MAP_TEXTURE_SIZE", 34076.),
    Const("MAX_RENDERBUFFER_SIZE", 34024.),
    Const("MAX_VERTEX_ATTRIBS", 34921.),
    Const("MAX_TEXTURE_IMAGE_UNITS", 34930.),
    Const("MAX_COMBINED_TEXTURE_IMAGE_UNITS", 35661.),
    Const("FRAMEBUFFER_BINDING", 36006.),
    Const("RENDERBUFFER_BINDING", 36007.),
    Const("CURRENT_PROGRAM", 35725.),
    Const("ACTIVE_TEXTURE", 34016.),
    Const("STENCIL_BITS", 3415.),
    Const("DEPTH_BITS", 3414.),
    Const("ALPHA_BITS", 3413.),
    Const("RED_BITS", 3410.),
    Const("GREEN_BITS", 3411.),
    Const("BLUE_BITS", 3412.),
    Const("CULL_FACE", 2884.),
    Const("BLEND", 3042.),
    Const("DEPTH_TEST", 2929.),
    Const("STENCIL_TEST", 2960.),
    Const("SCISSOR_TEST", 3089.),
    Const("FRONT", 1028.),
    Const("BACK", 1029.),
    Const("FRONT_AND_BACK", 1032.),
    Const("STENCIL_WRITEMASK", 2968.),
    Const("STENCIL_BACK_WRITEMASK", 36005.),
    Const("STENCIL_VALUE_MASK", 2963.),
    Const("STENCIL_BACK_VALUE_MASK", 36004.),
    Const("STENCIL_REF", 2967.),
    Const("STENCIL_BACK_REF", 36003.),
    Const("STENCIL_CLEAR_VALUE", 2961.),
    Const("NEVER", 512.),
    Const("LESS", 513.),
    Const("EQUAL", 514.),
    Const("LEQUAL", 515.),
    Const("GREATER", 516.),
    Const("NOTEQUAL", 517.),
    Const("GEQUAL", 518.),
    Const("ALWAYS", 519.),
    Const("KEEP", 7680.),
    Const("REPLACE", 7681.),
    Const("INCR", 7682.),
    Const("DECR", 7683.),
    Const("INVERT", 5386.),
    Const("INCR_WRAP", 34055.),
    Const("DECR_WRAP", 34056.),
    Const("ZERO", 0.),
    Const("ONE", 1.),
    Const("SRC_COLOR", 768.),
    Const("ONE_MINUS_SRC_COLOR", 769.),
    Const("SRC_ALPHA", 770.),
    Const("ONE_MINUS_SRC_ALPHA", 771.),
    Const("DST_ALPHA", 772.),
    Const("ONE_MINUS_DST_ALPHA", 773.),
    Const("DST_COLOR", 774.),
    Const("ONE_MINUS_DST_COLOR", 775.),
    Const("SRC_ALPHA_SATURATE", 776.),
    Method("activeTexture", 1, textures::active),
    Method("createTexture", 0, textures::create),
    Method("bindTexture", 2, textures::bind),
    Method("texParameteri", 3, textures::parameter),
    Method("texImage2D", 6, |cx| textures::image(cx, false)),
    Method("texSubImage2D", 7, |cx| textures::image(cx, true)),
    Method("generateMipmap", 1, textures::mipmap),
    Method("pixelStorei", 2, textures::store),
    Const("TEXTURE0", 33984.),
    Const("TEXTURE_2D", 3553.),
    Const("TEXTURE_CUBE_MAP", 34067.),
    Const("TEXTURE_CUBE_MAP_POSITIVE_X", 34069.),
    Const("TEXTURE_CUBE_MAP_NEGATIVE_X", 34070.),
    Const("TEXTURE_CUBE_MAP_POSITIVE_Y", 34071.),
    Const("TEXTURE_CUBE_MAP_NEGATIVE_Y", 34072.),
    Const("TEXTURE_CUBE_MAP_POSITIVE_Z", 34073.),
    Const("TEXTURE_CUBE_MAP_NEGATIVE_Z", 34074.),
    Const("TEXTURE_BINDING_2D", 32873.),
    Const("TEXTURE_BINDING_CUBE_MAP", 34068.),
    Const("TEXTURE_MIN_FILTER", 10241.),
    Const("TEXTURE_MAG_FILTER", 10240.),
    Const("TEXTURE_WRAP_S", 10242.),
    Const("TEXTURE_WRAP_T", 10243.),
    Const("NEAREST", 9728.),
    Const("LINEAR", 9729.),
    Const("NEAREST_MIPMAP_NEAREST", 9984.),
    Const("LINEAR_MIPMAP_NEAREST", 9985.),
    Const("NEAREST_MIPMAP_LINEAR", 9986.),
    Const("LINEAR_MIPMAP_LINEAR", 9987.),
    Const("CLAMP_TO_EDGE", 33071.),
    Const("REPEAT", 10497.),
    Const("MIRRORED_REPEAT", 33648.),
    Const("UNPACK_ALIGNMENT", 3317.),
    Const("UNPACK_FLIP_Y_WEBGL", 37440.),
    Const("UNPACK_PREMULTIPLY_ALPHA_WEBGL", 37441.),
    Const("ALPHA", 6406.),
    Const("RGB", 6407.),
    Const("LUMINANCE", 6409.),
    Const("LUMINANCE_ALPHA", 6410.),
    Const("UNSIGNED_SHORT_5_6_5", 33635.),
    Const("UNSIGNED_SHORT_4_4_4_4", 32819.),
    Const("UNSIGNED_SHORT_5_5_5_1", 32820.),
    Method("createFramebuffer", 0, targets::create),
    Method("bindFramebuffer", 2, targets::bind),
    Method("createRenderbuffer", 0, targets::create_render),
    Method("bindRenderbuffer", 2, targets::bind_render),
    Method("framebufferTexture2D", 5, targets::texture),
    Method("framebufferRenderbuffer", 4, targets::render),
    Method("renderbufferStorage", 4, targets::storage),
    Method("checkFramebufferStatus", 1, targets::status),
    Const("FRAMEBUFFER", 36160.),
    Const("RENDERBUFFER", 36161.),
    Const("FRAMEBUFFER_COMPLETE", 36053.),
    Const("FRAMEBUFFER_INCOMPLETE_ATTACHMENT", 36054.),
    Const("FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT", 36055.),
    Const("FRAMEBUFFER_INCOMPLETE_DIMENSIONS", 36057.),
    Const("FRAMEBUFFER_UNSUPPORTED", 36061.),
    Const("COLOR_ATTACHMENT0", 36064.),
    Const("DEPTH_ATTACHMENT", 36096.),
    Const("STENCIL_ATTACHMENT", 36128.),
    Const("DEPTH_STENCIL_ATTACHMENT", 33306.),
    Const("DEPTH_STENCIL", 34041.),
    Const("DEPTH_COMPONENT16", 33189.),
    Const("STENCIL_INDEX8", 36168.),
    Const("RGBA4", 32854.),
    Const("RGB5_A1", 32855.),
    Const("RGB565", 36194.),
    Const("INVALID_FRAMEBUFFER_OPERATION", 1286.),
    Method("createShader", 1, programs::shader),
    Method("deleteShader", 1, |cx| programs::delete(cx, false)),
    Method("deleteProgram", 1, |cx| programs::delete(cx, true)),
    Method("getAttachedShaders", 1, programs::attached),
    Method("detachShader", 2, programs::detach),
    Const("DELETE_STATUS", 35712.),
    Const("ATTACHED_SHADERS", 35717.),
    Method("uniform1fv", 2, |cx| programs::vector(cx, 1, false)),
    Method("uniform2fv", 2, |cx| programs::vector(cx, 2, false)),
    Method("uniform3fv", 2, |cx| programs::vector(cx, 3, false)),
    Method("uniform4fv", 2, |cx| programs::vector(cx, 4, false)),
    Method("uniformMatrix2fv", 3, |cx| programs::vector(cx, 4, true)),
    Method("uniformMatrix3fv", 3, |cx| programs::vector(cx, 9, true)),
    Method("uniformMatrix4fv", 3, |cx| programs::vector(cx, 16, true)),
    Method("shaderSource", 2, programs::source),
    Method("compileShader", 1, programs::compile),
    Method("getShaderParameter", 2, programs::shader_parameter),
    Method("getShaderInfoLog", 1, programs::shader_log),
    Method("createProgram", 0, programs::program),
    Method("attachShader", 2, programs::attach),
    Method("linkProgram", 1, programs::link),
    Method("getProgramParameter", 2, programs::program_parameter),
    Method("getProgramInfoLog", 1, programs::program_log),
    Method("useProgram", 1, programs::use_program),
    Method("getAttribLocation", 2, programs::attribute),
    Method("getUniformLocation", 2, programs::uniform),
    Method("uniform1f", 2, |cx| programs::set(cx, 1, false)),
    Method("uniform1i", 2, |cx| programs::set(cx, 1, true)),
    Method("uniform2f", 3, |cx| programs::set(cx, 2, false)),
    Method("uniform3f", 4, |cx| programs::set(cx, 3, false)),
    Method("uniform4f", 5, |cx| programs::set(cx, 4, false)),
    Method("createBuffer", 0, draw::create),
    Method("deleteBuffer", 1, draw::delete),
    Method("bindBuffer", 2, draw::bind),
    Method("bufferData", 3, draw::data),
    Method("bufferSubData", 3, draw::sub_data),
    Method("enableVertexAttribArray", 1, |cx| draw::enable(cx, true)),
    Method("disableVertexAttribArray", 1, |cx| draw::enable(cx, false)),
    Method("vertexAttribPointer", 6, draw::pointer),
    Method("drawArrays", 3, |cx| draw::draw(cx, false)),
    Method("drawElements", 4, |cx| draw::draw(cx, true)),
    Const("VERTEX_SHADER", 35633.),
    Const("FRAGMENT_SHADER", 35632.),
    Const("COMPILE_STATUS", 35713.),
    Const("LINK_STATUS", 35714.),
    Const("SHADER_TYPE", 35663.),
    Const("ARRAY_BUFFER", 34962.),
    Const("ELEMENT_ARRAY_BUFFER", 34963.),
    Const("STATIC_DRAW", 35044.),
    Const("DYNAMIC_DRAW", 35048.),
    Const("STREAM_DRAW", 35040.),
    Const("FLOAT", 5126.),
    Const("UNSIGNED_SHORT", 5123.),
    Const("BYTE", 5120.),
    Const("SHORT", 5122.),
    Const("TRIANGLES", 4.),
    Const("TRIANGLE_STRIP", 5.),
    Const("TRIANGLE_FAN", 6.),
    Get("canvas", |cx| Ok(cx.state::<Gl>()?.canvas)),
    Get("drawingBufferWidth", |cx| Ok((cx.state::<Gl>()?.gl.borrow().size().0 as u32).into())),
    Get("drawingBufferHeight", |cx| Ok((cx.state::<Gl>()?.gl.borrow().size().1 as u32).into())),
    Method("getContextAttributes", 0, attributes),
    Method("getError", 0, |cx| Ok(cx.state::<Gl>()?.gl.borrow_mut().get_error().into())),
    Method("clearColor", 4, clear_color),
    Method("clear", 1, clear),
    Method("readPixels", 7, read_pixels),
    Method("viewport", 4, |cx| rect(cx, true)),
    Method("scissor", 4, |cx| rect(cx, false)),
    Const("COLOR_BUFFER_BIT", 16384.),
    Const("DEPTH_BUFFER_BIT", 256.),
    Const("STENCIL_BUFFER_BIT", 1024.),
    Const("RGBA", 6408.),
    Const("UNSIGNED_BYTE", 5121.),
    Const("NO_ERROR", 0.),
    Const("INVALID_ENUM", 1280.),
    Const("INVALID_VALUE", 1281.),
    Const("INVALID_OPERATION", 1282.),
]);
