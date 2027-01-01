use super::{Context, Error, Storage};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Front,
    Back,
    Both,
}
#[derive(Clone, Copy)]
pub enum Compare {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
}
impl Compare {
    fn test<T: PartialOrd>(self, a: T, b: T) -> bool {
        match self {
            Self::Never => false,
            Self::Less => a < b,
            Self::Equal => a == b,
            Self::LessEqual => a <= b,
            Self::Greater => a > b,
            Self::NotEqual => a != b,
            Self::GreaterEqual => a >= b,
            Self::Always => true,
        }
    }
}
#[derive(Clone, Copy)]
pub enum Action {
    Keep,
    Zero,
    Replace,
    Increment,
    Decrement,
    Invert,
    IncrementWrap,
    DecrementWrap,
}
#[derive(Clone, Copy)]
pub struct Stencil {
    pub compare: Compare,
    pub reference: u8,
    pub read_mask: u32,
    pub write_mask: u32,
    pub fail: Action,
    pub depth_fail: Action,
    pub pass: Action,
}
impl Default for Stencil {
    fn default() -> Self {
        Self {
            compare: Compare::Always,
            reference: 0,
            read_mask: u32::MAX,
            write_mask: u32::MAX,
            fail: Action::Keep,
            depth_fail: Action::Keep,
            pass: Action::Keep,
        }
    }
}
impl Stencil {
    fn apply(self, op: Action, old: u8) -> u8 {
        let x = match op {
            Action::Keep => old,
            Action::Zero => 0,
            Action::Replace => self.reference,
            Action::Increment => old.saturating_add(1),
            Action::Decrement => old.saturating_sub(1),
            Action::Invert => !old,
            Action::IncrementWrap => old.wrapping_add(1),
            Action::DecrementWrap => old.wrapping_sub(1),
        };
        let mask = self.write_mask as u8;
        (x & mask) | (old & !mask)
    }
}
#[derive(Clone, Copy)]
pub enum Factor {
    Zero,
    One,
    SrcColor,
    OneMinusSrcColor,
    DstColor,
    OneMinusDstColor,
    SrcAlpha,
    OneMinusSrcAlpha,
    DstAlpha,
    OneMinusDstAlpha,
    ConstantColor,
    OneMinusConstantColor,
    ConstantAlpha,
    OneMinusConstantAlpha,
    SrcAlphaSaturate,
}
impl Factor {
    fn value(self, i: usize, s: [f32; 4], d: [f32; 4], c: [f32; 4]) -> f32 {
        use Factor::*;
        match self {
            Zero => 0.,
            One => 1.,
            SrcColor => s[i],
            OneMinusSrcColor => 1. - s[i],
            DstColor => d[i],
            OneMinusDstColor => 1. - d[i],
            SrcAlpha => s[3],
            OneMinusSrcAlpha => 1. - s[3],
            DstAlpha => d[3],
            OneMinusDstAlpha => 1. - d[3],
            ConstantColor => c[i],
            OneMinusConstantColor => 1. - c[i],
            ConstantAlpha => c[3],
            OneMinusConstantAlpha => 1. - c[3],
            SrcAlphaSaturate => {
                if i == 3 {
                    1.
                } else {
                    s[3].min(1. - d[3])
                }
            }
        }
    }
}
#[derive(Clone, Copy)]
pub enum Equation {
    Add,
    Subtract,
    ReverseSubtract,
}
#[derive(Clone, Copy)]
pub struct Blend {
    pub source: Factor,
    pub destination: Factor,
    pub equation: Equation,
}
impl Default for Blend {
    fn default() -> Self {
        Self { source: Factor::One, destination: Factor::Zero, equation: Equation::Add }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}
impl Rect {
    fn contains(self, x: usize, y: usize) -> bool {
        let x = x as i64 - i64::from(self.x);
        let y = y as i64 - i64::from(self.y);
        (0..i64::from(self.width)).contains(&x) && (0..i64::from(self.height)).contains(&y)
    }
}
pub struct State {
    pub viewport: Rect,
    pub scissor: Rect,
    pub scissor_test: bool,
    pub clockwise: bool,
    pub cull: bool,
    pub cull_face: Face,
    pub color_mask: [bool; 4],
    pub depth_mask: bool,
    pub depth_test: bool,
    pub depth_func: Compare,
    pub depth_range: [f32; 2],
    pub stencil_test: bool,
    pub stencil: [Stencil; 2],
    pub blend: bool,
    pub blend_color: [f32; 4],
    pub blend_rgb: Blend,
    pub blend_alpha: Blend,
    pub clear_depth: f32,
    pub clear_stencil: u8,
    pub clear_color: [f32; 4],
}
impl State {
    pub(super) fn new(width: usize, height: usize) -> Self {
        let viewport = Rect { x: 0, y: 0, width: width as u32, height: height as u32 };
        Self {
            viewport,
            scissor: viewport,
            scissor_test: false,
            clockwise: false,
            cull: false,
            cull_face: Face::Back,
            color_mask: [true; 4],
            depth_mask: true,
            depth_test: false,
            depth_func: Compare::Less,
            depth_range: [0., 1.],
            stencil_test: false,
            stencil: [Stencil::default(); 2],
            blend: false,
            blend_color: [0.; 4],
            blend_rgb: Blend::default(),
            blend_alpha: Blend::default(),
            clear_depth: 1.,
            clear_stencil: 0,
            clear_color: [0.; 4],
        }
    }
    pub(super) fn validate(&self) -> Result<(), Error> {
        let [f, b] = self.stencil;
        if self.stencil_test
            && (f.reference, f.read_mask, f.write_mask) != (b.reference, b.read_mask, b.write_mask)
        {
            return Err(Error::InvalidOperation);
        }
        Ok(())
    }
}

fn depth_bytes(depth: f32) -> [u8; 2] {
    ((depth.clamp(0., 1.) * 65535.).round() as u16).to_ne_bytes()
}
fn unorm(x: f32) -> u8 {
    (x.clamp(0., 1.) * 255.).round() as u8
}

pub(super) struct Auxiliary {
    pub depth: Option<Storage>,
    pub stencil: Option<Storage>,
}
impl Context {
    pub fn clear_buffers(&mut self, color: bool, depth: bool, stencil: bool) {
        let s = &self.state;
        let mut rgba = s.clear_color.map(unorm);
        if !self.attributes.alpha {
            rgba[3] = 255;
        }
        let z = depth_bytes(s.clear_depth);
        let mask = s.stencil[0].write_mask as u8;
        let pixels = self.color.bytes.as_chunks_mut::<4>().0;
        for i in 0..self.width * self.height {
            if s.scissor_test && !s.scissor.contains(i % self.width, i / self.width) {
                continue;
            }
            if color && let Some(pixel) = pixels.get_mut(i) {
                for (k, v) in pixel.iter_mut().enumerate() {
                    if s.color_mask[k] {
                        *v = rgba[k];
                    }
                }
            }
            if depth
                && s.depth_mask
                && let Some(buf) = &mut self.aux.depth
            {
                buf.bytes[2 * i..2 * i + 2].copy_from_slice(&z);
            }
            if stencil && let Some(buf) = &mut self.aux.stencil {
                buf.bytes[i] = (buf.bytes[i] & !mask) | (s.clear_stencil & mask);
            }
        }
    }
    pub(super) fn fragment(&mut self, x: usize, y: usize, front: bool, z: f32, src: [f32; 4]) {
        let s = &self.state;
        if s.scissor_test && !s.scissor.contains(x, y) {
            return;
        }
        let i = y * self.width + x;
        let z = depth_bytes(z);
        let pass = !s.depth_test
            || self.aux.depth.as_ref().is_none_or(|d| {
                let saved = u16::from_ne_bytes([d.bytes[2 * i], d.bytes[2 * i + 1]]);
                s.depth_func.test(u16::from_ne_bytes(z), saved)
            });
        if s.stencil_test
            && let Some(buf) = &mut self.aux.stencil
        {
            let st = s.stencil[usize::from(!front)];
            let old = buf.bytes[i];
            let mask = st.read_mask as u8;
            let accepted = st.compare.test(st.reference & mask, old & mask);
            let op = if !accepted {
                st.fail
            } else if !pass {
                st.depth_fail
            } else {
                st.pass
            };
            buf.bytes[i] = st.apply(op, old);
            if !accepted {
                return;
            }
        }
        if !pass {
            return;
        }
        if s.depth_test
            && s.depth_mask
            && let Some(buf) = &mut self.aux.depth
        {
            buf.bytes[2 * i..2 * i + 2].copy_from_slice(&z);
        }
        let Some(pixel) = self.color.bytes.as_chunks_mut::<4>().0.get_mut(i) else {
            return;
        };
        let d = pixel.map(|v| v as f32 / 255.);
        let src = src.map(|v| v.clamp(0., 1.));
        for (k, v) in pixel.iter_mut().enumerate() {
            if !s.color_mask[k] || k == 3 && !self.attributes.alpha {
                continue;
            }
            *v = if s.blend {
                let b = if k == 3 { s.blend_alpha } else { s.blend_rgb };
                let a = src[k] * b.source.value(k, src, d, s.blend_color);
                let t = d[k] * b.destination.value(k, src, d, s.blend_color);
                unorm(match b.equation {
                    Equation::Add => a + t,
                    Equation::Subtract => a - t,
                    Equation::ReverseSubtract => t - a,
                })
            } else {
                unorm(src[k])
            };
        }
    }
}

#[test]
fn fragment_tests() {
    let mut gl =
        Context::new(&Default::default(), 2, 1, crate::Attributes { stencil: true, ..Default::default() })
            .unwrap();
    gl.state.scissor_test = true;
    gl.state.scissor.width = 1;
    gl.state.clear_color = [0., 0., 1., 1.];
    gl.clear_buffers(true, true, true);
    gl.state.stencil_test = true;
    gl.state.stencil[0].pass = Action::Increment;
    gl.state.stencil[0].depth_fail = Action::Decrement;
    gl.state.depth_test = true;
    gl.state.blend = true;
    gl.state.blend_rgb =
        Blend { source: Factor::SrcAlpha, destination: Factor::OneMinusSrcAlpha, ..Default::default() };
    gl.fragment(0, 0, true, 0.5, [1., 0., 0., 0.5]);
    assert_eq!(gl.aux.stencil.as_ref().unwrap().bytes, [1, 0]);
    gl.fragment(0, 0, true, 0.75, [1.; 4]);
    gl.fragment(1, 0, true, 0.1, [1.; 4]);
    assert_eq!(gl.color.bytes, [128, 0, 128, 128, 0, 0, 0, 0]);
    assert_eq!(gl.aux.stencil.as_ref().unwrap().bytes, [0, 0]);
}
