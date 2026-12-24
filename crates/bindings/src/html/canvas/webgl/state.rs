use super::*;
use spook_webgl::{Action, Compare, Factor};

pub(super) fn parameter(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let key = cx.ulong(0)?;
    let a = gl.gl.borrow().attributes();
    let st = gl.gl.borrow().state.stencil;
    Ok(match key {
        7936 => cx.new_string("Spook")?,
        7937 => cx.new_string("Spook software renderer")?,
        7938 => cx.new_string("WebGL 1.0 (OpenGL ES 2.0 Spook)")?,
        35724 => cx.new_string("WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.00 Spook)")?,
        3379 | 34076 | 34024 => (spook_webgl::MAX_SIZE as u32).into(),
        34921 | 34930 | 35661 => 8u32.into(),
        36006 => gl.framebuffer.get(),
        36007 => gl.renderbuffer.get(),
        35725 => gl.current.get(),
        34016 => (33984 + gl.active.get() as u32).into(),
        32873 | 34068 => gl.textures.get()[gl.active.get()][usize::from(key == 34068)],
        3317 => (gl.unpack.get().alignment as u32).into(),
        37440 => gl.unpack.get().flip_y.into(),
        37441 => gl.unpack.get().premultiply.into(),
        3410..=3412 => 8u32.into(),
        3413 => (u32::from(a.alpha) * 8).into(),
        3414 => (u32::from(a.depth) * 16).into(),
        3415 => (u32::from(a.stencil) * 8).into(),
        2968 | 36005 => u32::from(st[usize::from(key == 36005)].write_mask).into(),
        2963 | 36004 => u32::from(st[usize::from(key == 36004)].read_mask).into(),
        2967 | 36003 => u32::from(st[usize::from(key == 36003)].reference).into(),
        2961 => u32::from(gl.gl.borrow().state.clear_stencil).into(),
        2884 | 3042 | 2929 | 2960 | 3089 => capability(&gl, key, None).unwrap().into(),
        _ => {
            gl.error(Error::InvalidEnum)?;
            Value::Null
        }
    })
}
fn capability(gl: &Gl, key: u32, enabled: Option<bool>) -> Option<bool> {
    let mut context = gl.gl.borrow_mut();
    let state = &mut context.state;
    let dst = match key {
        2884 => &mut state.cull,
        3042 => &mut state.blend,
        2929 => &mut state.depth_test,
        2960 => &mut state.stencil_test,
        3089 => &mut state.scissor_test,
        _ => return None,
    };
    if let Some(v) = enabled {
        *dst = v;
    }
    Some(*dst)
}
pub(super) fn toggle(cx: &mut Cx, enabled: Option<bool>) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let Some(v) = capability(&gl, cx.ulong(0)?, enabled) else {
        return gl.error(Error::InvalidEnum);
    };
    Ok(if enabled.is_some() { Value::Undefined } else { v.into() })
}
fn compare(v: u32) -> Option<Compare> {
    use Compare::*;
    Some(match v {
        512 => Never,
        513 => Less,
        514 => Equal,
        515 => LessEqual,
        516 => Greater,
        517 => NotEqual,
        518 => GreaterEqual,
        519 => Always,
        _ => return None,
    })
}
fn operation(v: u32) -> Option<Action> {
    use Action::*;
    Some(match v {
        0 => Zero,
        7680 => Keep,
        7681 => Replace,
        7682 => Increment,
        7683 => Decrement,
        5386 => Invert,
        34055 => IncrementWrap,
        34056 => DecrementWrap,
        _ => return None,
    })
}
pub(super) fn depth_func(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let Some(f) = compare(cx.ulong(0)?) else {
        return gl.error(Error::InvalidEnum);
    };
    gl.gl.borrow_mut().state.depth_func = f;
    Ok(Value::Undefined)
}
pub(super) fn depth_mask(cx: &mut Cx) -> JsResult {
    cx.state::<Gl>()?.gl.borrow_mut().state.depth_mask = cx.bool(0);
    Ok(Value::Undefined)
}
pub(super) fn clear_depth(cx: &mut Cx) -> JsResult {
    let v = cx.double(0)?.clamp(0., 1.);
    cx.state::<Gl>()?.gl.borrow_mut().state.clear_depth = v as f32;
    Ok(Value::Undefined)
}
pub(super) fn clear_stencil(cx: &mut Cx) -> JsResult {
    let v = cx.long(0)?;
    cx.state::<Gl>()?.gl.borrow_mut().state.clear_stencil = v as u8;
    Ok(Value::Undefined)
}
pub(super) fn color_mask(cx: &mut Cx) -> JsResult {
    cx.state::<Gl>()?.gl.borrow_mut().state.color_mask = std::array::from_fn(|i| cx.bool(i));
    Ok(Value::Undefined)
}
pub(super) fn stencil(cx: &mut Cx, kind: u8, separate: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let face = if separate { cx.ulong(0)? } else { 1032 };
    let range = match face {
        1028 => 0..1,
        1029 => 1..2,
        1032 => 0..2,
        _ => return gl.error(Error::InvalidEnum),
    };
    let i = usize::from(separate);
    let a = cx.ulong(i)?;
    let (b, c) = if kind == 0 { (0, 0) } else { (cx.ulong(i + 1)?, cx.ulong(i + 2)?) };
    let mut st = gl.gl.borrow().state.stencil;
    for s in &mut st[range] {
        match kind {
            0 => s.write_mask = a as u8,
            1 => {
                let Some(f) = compare(a) else {
                    return gl.error(Error::InvalidEnum);
                };
                s.compare = f;
                s.reference = (b as i32).clamp(0, 255) as u8;
                s.read_mask = c as u8;
            }
            _ => {
                let [Some(fail), Some(depth_fail), Some(pass)] = [a, b, c].map(operation) else {
                    return gl.error(Error::InvalidEnum);
                };
                s.fail = fail;
                s.depth_fail = depth_fail;
                s.pass = pass;
            }
        }
    }
    gl.gl.borrow_mut().state.stencil = st;
    Ok(Value::Undefined)
}
fn factor(v: u32) -> Option<Factor> {
    use Factor::*;
    Some(match v {
        0 => Zero,
        1 => One,
        768 => SrcColor,
        769 => OneMinusSrcColor,
        770 => SrcAlpha,
        771 => OneMinusSrcAlpha,
        772 => DstAlpha,
        773 => OneMinusDstAlpha,
        774 => DstColor,
        775 => OneMinusDstColor,
        776 => SrcAlphaSaturate,
        32769 => ConstantColor,
        32770 => OneMinusConstantColor,
        32771 => ConstantAlpha,
        32772 => OneMinusConstantAlpha,
        _ => return None,
    })
}
pub(super) fn blend_func(cx: &mut Cx, separate: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let (a, b) = (cx.ulong(0)?, cx.ulong(1)?);
    let (c, d) = if separate { (cx.ulong(2)?, cx.ulong(3)?) } else { (a, b) };
    let [Some(a), Some(b), Some(c), Some(d)] = [a, b, c, d].map(factor) else {
        return gl.error(Error::InvalidEnum);
    };
    let mut ctx = gl.gl.borrow_mut();
    ctx.state.blend_rgb.source = a;
    ctx.state.blend_rgb.destination = b;
    ctx.state.blend_alpha.source = c;
    ctx.state.blend_alpha.destination = d;
    Ok(Value::Undefined)
}
