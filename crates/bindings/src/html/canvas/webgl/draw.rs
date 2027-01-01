use super::*;
use spook_webgl::{Buffer, Component, Index, Layout, Primitive, Target};

struct Object(Buffer);
// GLintptr and GLsizeiptr are Web IDL signed long long.
fn offset(cx: &mut Cx, index: usize) -> JsResult<f64> {
    let n = cx.vm.to_number(cx.arg(index))?;
    if !n.is_finite() {
        return Ok(0.);
    }
    let n = n.trunc() % 18446744073709551616.;
    Ok(if n >= 9223372036854775808. {
        n - 18446744073709551616.
    } else if n < -9223372036854775808. {
        n + 18446744073709551616.
    } else {
        n
    })
}
impl State for Object {}
fn done(gl: &Gl, result: Result<(), Error>) -> JsResult {
    if let Err(e) = result {
        return gl.error(e);
    }
    Ok(Value::Undefined)
}
fn target(cx: &mut Cx) -> JsResult<Option<Target>> {
    Ok(match cx.ulong(0)? {
        34962 => Some(Target::Array),
        34963 => Some(Target::Elements),
        _ => None,
    })
}
pub(super) fn create(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let result = gl.gl.borrow_mut().create_buffer();
    match result {
        Ok(b) => cx.create("WebGLBuffer", Object(b)),
        Err(e) => {
            gl.error(e)?;
            Ok(Value::Null)
        }
    }
}
pub(super) fn bind(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let Some(target) = target(cx)? else {
        return gl.error(Error::InvalidEnum);
    };
    let buffer = if cx.arg(1).is_nullish() {
        None
    } else if let Some(b) = cx.state_of::<Object>(cx.arg(1)) {
        Some(b.0)
    } else {
        return cx.type_error("Expected WebGLBuffer");
    };
    let result = gl.gl.borrow_mut().bind_buffer(target, buffer);
    done(&gl, result)
}
pub(super) fn delete(cx: &mut Cx) -> JsResult {
    if let Some(b) = cx.state_of::<Object>(cx.arg(0)) {
        cx.state::<Gl>()?.gl.borrow_mut().delete_buffer(b.0);
    }
    Ok(Value::Undefined)
}
pub(super) fn data(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let Some(target) = target(cx)? else {
        return gl.error(Error::InvalidEnum);
    };
    let usage = cx.ulong(2)?;
    if !matches!(usage, 35040 | 35044 | 35048) {
        return gl.error(Error::InvalidEnum);
    }
    let result = if let Some((memory, start, len)) = cx.vm.buffer_source_range(cx.arg(1)) {
        let bytes = memory.borrow();
        let Some(data) = bytes.get(start..).and_then(|b| b.get(..len)) else {
            return gl.error(Error::InvalidValue);
        };
        gl.gl.borrow_mut().buffer_data(target, len, Some(data))
    } else {
        if cx.arg(1).is_nullish() {
            return gl.error(Error::InvalidValue);
        }
        let len = offset(cx, 1)?;
        if len < 0. {
            return gl.error(Error::InvalidValue);
        }
        gl.gl.borrow_mut().buffer_data(target, len as usize, None)
    };
    done(&gl, result)
}
pub(super) fn sub_data(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let Some(target) = target(cx)? else {
        return gl.error(Error::InvalidEnum);
    };
    let offset = offset(cx, 1)?;
    if offset < 0. {
        return gl.error(Error::InvalidValue);
    }
    let Some((memory, start, len)) = cx.vm.buffer_source_range(cx.arg(2)) else {
        return cx.type_error("Expected buffer data");
    };
    let bytes = memory.borrow();
    let Some(data) = bytes.get(start..).and_then(|b| b.get(..len)) else {
        return gl.error(Error::InvalidValue);
    };
    let result = gl.gl.borrow_mut().buffer_sub_data(target, offset as usize, data);
    done(&gl, result)
}
pub(super) fn enable(cx: &mut Cx, enabled: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let index = cx.ulong(0)? as usize;
    let result = gl.gl.borrow_mut().enable_attribute(index, enabled);
    done(&gl, result)
}
pub(super) fn pointer(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let index = cx.ulong(0)? as usize;
    let size = cx.long(1)? as usize;
    let component = match cx.ulong(2)? {
        5120 => Component::Byte,
        5121 => Component::UnsignedByte,
        5122 => Component::Short,
        5123 => Component::UnsignedShort,
        5126 => Component::Float,
        _ => return gl.error(Error::InvalidEnum),
    };
    let normalized = cx.bool(3);
    let stride = cx.long(4)? as usize;
    let offset = offset(cx, 5)?;
    if offset < 0. {
        return gl.error(Error::InvalidValue);
    }
    let result = gl
        .gl
        .borrow_mut()
        .attribute_pointer(index, Layout { size, component, normalized, stride, offset: offset as usize });
    done(&gl, result)
}
pub(super) fn draw(cx: &mut Cx, indexed: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let mode = match cx.ulong(0)? {
        0 => Primitive::Points,
        4 => Primitive::Triangles,
        5 => Primitive::TriangleStrip,
        6 => Primitive::TriangleFan,
        _ => return gl.error(Error::InvalidEnum),
    };
    let a = cx.long(1)?;
    let b = cx.long(2)?;
    let offset = if indexed { offset(cx, 3)? } else { 0. };
    if a < 0 || !indexed && b < 0 || offset < 0. {
        return gl.error(Error::InvalidValue);
    }
    let Some(p) = cx.state_of::<programs::Pipeline>(gl.current.get()) else {
        return gl.error(Error::InvalidOperation);
    };
    let linked = p.linked.borrow();
    let Some(p) = linked.as_ref() else {
        return gl.error(Error::InvalidOperation);
    };
    let result = if indexed {
        let kind = match b {
            5121 => Index::Byte,
            5123 => Index::Short,
            _ => return gl.error(Error::InvalidEnum),
        };
        gl.gl.borrow_mut().draw_elements(p, mode, kind, offset as usize, a as usize)
    } else {
        gl.gl.borrow_mut().draw_arrays(p, mode, a as usize, b as usize)
    };
    gl.finish(cx, result)
}
pub(super) fn constant(cx: &mut Cx, n: usize, array: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let index = cx.ulong(0)? as usize;
    let mut values = [0., 0., 0., 1.];
    if array {
        let Some(v) = programs::floats(cx, 1, n)? else {
            return gl.error(Error::InvalidValue);
        };
        values[..n].copy_from_slice(&v);
    } else {
        for (i, x) in values[..n].iter_mut().enumerate() {
            *x = cx.double(i + 1)? as f32;
        }
    }
    let result = gl.gl.borrow_mut().attribute_value(index, values);
    done(&gl, result)
}
pub(super) fn get_attribute(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let (index, key) = (cx.ulong(0)? as usize, cx.ulong(1)?);
    let state = gl.gl.borrow().attribute_state(index);
    let Some((layout, enabled, current)) = state else {
        gl.error(Error::InvalidValue)?;
        return Ok(Value::Null);
    };
    Ok(match key {
        34338 => enabled.into(),
        34339 => (layout.size as i32).into(),
        34340 => (layout.stride as i32).into(),
        34341 => match layout.component {
            Component::Byte => 5120u32,
            Component::UnsignedByte => 5121,
            Component::Short => 5122,
            Component::UnsignedShort => 5123,
            Component::Float => 5126,
        }
        .into(),
        34922 => layout.normalized.into(),
        34342 => {
            let buf = cx.vm.new_array_buffer(current.into_iter().flat_map(f32::to_ne_bytes).collect());
            cx.vm.new_view("Float32Array", buf, 0, 4).into()
        }
        _ => {
            gl.error(Error::InvalidEnum)?;
            Value::Null
        }
    })
}
