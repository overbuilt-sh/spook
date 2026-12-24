use super::*;
use spook_webgl::{Framebuffer, RenderFormat, Renderbuffer, Status};

struct Frame {
    owner: Value,
    handle: Rc<RefCell<Framebuffer>>,
    color: Cell<Value>,
    aux: Cell<Value>,
}
impl State for Frame {
    fn trace(&self, t: &mut Tracer) {
        t.value(self.owner);
        t.value(self.color.get());
        t.value(self.aux.get());
    }
}
struct Render {
    owner: Value,
    handle: Rc<RefCell<Renderbuffer>>,
}
impl State for Render {
    fn trace(&self, t: &mut Tracer) {
        t.value(self.owner);
    }
}

pub(super) fn create(cx: &mut Cx) -> JsResult {
    let handle = cx.state::<Gl>()?.gl.borrow().create_framebuffer();
    cx.create(
        "WebGLFramebuffer",
        Frame { owner: cx.this, handle, color: Cell::new(Value::Null), aux: Cell::new(Value::Null) },
    )
}
pub(super) fn create_render(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let Ok(handle) = gl.gl.borrow().create_renderbuffer(RenderFormat::Rgba4, 0, 0) else {
        return Ok(Value::Null);
    };
    cx.create("WebGLRenderbuffer", Render { owner: cx.this, handle })
}
pub(super) fn bind(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    if cx.ulong(0)? != 36160 {
        return gl.error(Error::InvalidEnum);
    }
    let v = cx.arg(1);
    let handle = if v.is_nullish() {
        None
    } else {
        let Some(f) = cx.state_of::<Frame>(v) else {
            return cx.type_error("Expected WebGLFramebuffer");
        };
        if f.owner != cx.this {
            return gl.error(Error::InvalidOperation);
        }
        Some(f.handle.clone())
    };
    let result = gl.gl.borrow_mut().bind_framebuffer(handle);
    if let Err(e) = result {
        return gl.error(e);
    }
    gl.framebuffer.set(if v.is_nullish() { Value::Null } else { v });
    Ok(Value::Undefined)
}
pub(super) fn bind_render(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    if cx.ulong(0)? != 36161 {
        return gl.error(Error::InvalidEnum);
    }
    let v = cx.arg(1);
    if !v.is_nullish() {
        let Some(r) = cx.state_of::<Render>(v) else {
            return cx.type_error("Expected WebGLRenderbuffer");
        };
        if r.owner != cx.this {
            return gl.error(Error::InvalidOperation);
        }
    }
    gl.renderbuffer.set(if v.is_nullish() { Value::Null } else { v });
    Ok(Value::Undefined)
}
pub(super) fn status(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    if cx.ulong(0)? != 36160 {
        gl.error(Error::InvalidEnum)?;
        return Ok(0u32.into());
    }
    let status =
        cx.state_of::<Frame>(gl.framebuffer.get()).map_or(Status::Complete, |f| f.handle.borrow().status());
    Ok((status as u32).into())
}
pub(super) fn storage(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    if cx.ulong(0)? != 36161 {
        return gl.error(Error::InvalidEnum);
    }
    let format = match cx.ulong(1)? {
        34041 => RenderFormat::DepthStencil,
        33189 => RenderFormat::Depth16,
        36168 => RenderFormat::Stencil8,
        32854 => RenderFormat::Rgba4,
        32855 => RenderFormat::Rgb5A1,
        36194 => RenderFormat::Rgb565,
        _ => return gl.error(Error::InvalidEnum),
    };
    let size = [cx.long(2)? as usize, cx.long(3)? as usize];
    let Some(render) = cx.state_of::<Render>(gl.renderbuffer.get()) else {
        return gl.error(Error::InvalidOperation);
    };
    let result = gl.gl.borrow().create_renderbuffer(format, size[0], size[1]);
    match result {
        Ok(new) => render.handle.swap(&new),
        Err(e) => return gl.error(e),
    }
    Ok(Value::Undefined)
}
pub(super) fn texture(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    if cx.ulong(0)? != 36160 || cx.ulong(1)? != 36064 {
        return gl.error(Error::InvalidEnum);
    }
    let (cube, face) = match textures::face(cx.ulong(2)?) {
        Ok(t) => t,
        Err(e) => return gl.error(e),
    };
    if cx.long(4)? != 0 {
        return gl.error(Error::InvalidValue);
    }
    let Some(frame) = cx.state_of::<Frame>(gl.framebuffer.get()) else {
        return gl.error(Error::InvalidOperation);
    };
    let v = cx.arg(3);
    let handle = if v.is_nullish() {
        None
    } else {
        match textures::handle(cx, v, cube) {
            Ok(h) => Some(h),
            Err(e) => return gl.error(e),
        }
    };
    if let Err(e) = frame.handle.borrow_mut().texture(handle, face) {
        return gl.error(e);
    }
    frame.color.set(v);
    Ok(Value::Undefined)
}
pub(super) fn render(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    if cx.ulong(0)? != 36160 || cx.ulong(2)? != 36161 {
        return gl.error(Error::InvalidEnum);
    }
    let color = match cx.ulong(1)? {
        36064 => true,
        36096 | 36128 | 33306 => false,
        _ => return gl.error(Error::InvalidEnum),
    };
    let Some(frame) = cx.state_of::<Frame>(gl.framebuffer.get()) else {
        return gl.error(Error::InvalidOperation);
    };
    let v = cx.arg(3);
    let handle = if v.is_nullish() {
        None
    } else {
        let Some(r) = cx.state_of::<Render>(v) else {
            return cx.type_error("Expected WebGLRenderbuffer");
        };
        Some(r.handle.clone())
    };
    if let Err(e) = frame.handle.borrow_mut().renderbuffer(color, handle) {
        return gl.error(e);
    }
    if color {
        frame.color.set(v);
    } else {
        frame.aux.set(v);
    }
    Ok(Value::Undefined)
}
