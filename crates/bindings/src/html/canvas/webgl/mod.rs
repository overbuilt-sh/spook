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
pub const SHADER: Interface = interface("WebGLShader");
pub const PROGRAM: Interface = interface("WebGLProgram");
pub const LOCATION: Interface = interface("WebGLUniformLocation");
pub const BUFFER: Interface = interface("WebGLBuffer");

pub(super) struct Gl {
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
    let backing = Backing::new(cx, size, true);
    if !size.contains(&0) && backing.surface().bytes() == 0 {
        return Ok(Value::Null);
    }
    cx.view_of(node).show_surface(node, &backing.surface);
    let state = Gl {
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
    Method("createShader", 1, programs::shader),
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
