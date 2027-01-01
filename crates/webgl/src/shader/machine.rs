use super::{Reg, Shader};

#[derive(Clone, Copy)]
pub(super) enum Op {
    Sample { unit: Reg, cube: bool, p: [Reg; 3], bias: Reg, explicit: bool },
    Input,
    Constant(f32),
    Unary(Unary, Reg),
    Binary(Binary, Reg, Reg),
    Select(Reg, Reg, Reg),
}
#[derive(Clone, Copy)]
pub(super) enum Unary {
    Neg,
    Not,
    Abs,
    Sign,
    Floor,
    Ceil,
    Fract,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Exp,
    Log,
    Exp2,
    Log2,
    Sqrt,
    InvSqrt,
    Int,
    Bool,
}
#[derive(Clone, Copy)]
pub(super) enum Binary {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Pow,
    Atan2,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}
impl Unary {
    fn apply(self, x: f32) -> f32 {
        use Unary::*;
        match self {
            Neg => -x,
            Not => (x == 0.) as u8 as f32,
            Abs => x.abs(),
            Sign => {
                if x == 0. {
                    0.
                } else {
                    x.signum()
                }
            }
            Floor => x.floor(),
            Ceil => x.ceil(),
            Fract => x - x.floor(),
            Sin => x.sin(),
            Cos => x.cos(),
            Tan => x.tan(),
            Asin => x.asin(),
            Acos => x.acos(),
            Atan => x.atan(),
            Exp => x.exp(),
            Log => x.ln(),
            Exp2 => x.exp2(),
            Log2 => x.log2(),
            Sqrt => x.sqrt(),
            InvSqrt => x.sqrt().recip(),
            Int => x.trunc(),
            Bool => (x != 0.) as u8 as f32,
        }
    }
}
impl Binary {
    fn apply(self, a: f32, b: f32) -> f32 {
        use Binary::*;
        match self {
            Add => a + b,
            Sub => a - b,
            Mul => a * b,
            Div => a / b,
            Min => a.min(b),
            Max => a.max(b),
            Pow => a.powf(b),
            Atan2 => a.atan2(b),
            Mod => a - b * (a / b).floor(),
            Eq => f32::from(a == b),
            Ne => f32::from(a != b),
            Lt => f32::from(a < b),
            Le => f32::from(a <= b),
            Gt => f32::from(a > b),
            Ge => f32::from(a >= b),
            And => f32::from(a != 0. && b != 0.),
            Or => f32::from(a != 0. || b != 0.),
        }
    }
}

pub(crate) struct Machine<'a> {
    shader: &'a Shader,
    regs: Vec<[f32; 4]>,
}
impl<'a> Machine<'a> {
    pub(super) fn new(shader: &'a Shader) -> Self {
        Self { shader, regs: vec![[0.; 4]; shader.code.len()] }
    }
    pub(crate) fn set(&mut self, r: Reg, x: [f32; 4]) {
        self.regs[r as usize] = x;
    }
    pub(crate) fn coordinates(&mut self, coords: [[f32; 4]; 4], front: bool) {
        let regs = self.shader.globals["gl_FragCoord"].value;
        for (i, reg) in regs.regs().iter().enumerate() {
            self.set(*reg, coords.map(|p| p[i]));
        }
        self.set(self.shader.globals["gl_FrontFacing"].value.r[0], [f32::from(front); 4]);
    }
    pub(crate) fn point_size(&self) -> f32 {
        self.get(self.shader.globals["gl_PointSize"].value.r[0])[0]
    }
    pub(crate) fn point_coord(&mut self, coord: [f32; 2]) {
        let regs = self.shader.globals["gl_PointCoord"].value;
        for (&reg, v) in regs.regs().iter().zip(coord) {
            self.set(reg, [v; 4]);
        }
    }
    pub(crate) fn get(&self, r: Reg) -> [f32; 4] {
        self.regs[r as usize]
    }
    pub(crate) fn output(&self, lane: usize) -> [f32; 4] {
        self.shader.output.map(|r| self.get(r)[lane])
    }
    pub(crate) fn discarded(&self, lane: usize) -> bool {
        self.get(self.shader.discard)[lane] != 0.
    }
    #[cfg(test)]
    pub(crate) fn run(&mut self, fuel: &mut usize) -> Result<(), crate::Error> {
        self.execute(fuel, &Default::default())
    }
    pub(crate) fn execute(
        &mut self,
        fuel: &mut usize,
        units: &crate::texture::Units,
    ) -> Result<(), crate::Error> {
        *fuel = fuel.checked_sub(self.shader.code.len()).ok_or(crate::Error::OutOfMemory)?;
        for (i, &op) in self.shader.code.iter().enumerate() {
            self.regs[i] = match op {
                Op::Sample { unit, cube, p, bias, explicit } => {
                    *fuel = fuel.checked_sub(32).ok_or(crate::Error::OutOfMemory)?;
                    let unit = self.get(unit)[0] as usize;
                    let pixels =
                        if let Some(texture) = units.get(unit).and_then(|u| u[usize::from(cube)].as_ref()) {
                            let coords = std::array::from_fn(|lane| p.map(|r| self.get(r)[lane]));
                            texture.try_borrow().map_err(|_| crate::Error::InvalidOperation)?.sample_quad(
                                coords,
                                self.get(bias),
                                explicit,
                            )
                        } else {
                            [[0., 0., 0., 1.]; 4]
                        };
                    for k in 0..4 {
                        self.regs[i + k] = pixels.map(|pixel| pixel[k]);
                    }
                    continue;
                }
                Op::Input => continue,
                Op::Constant(x) => [x; 4],
                Op::Unary(f, x) => self.get(x).map(|a| f.apply(a)),
                Op::Binary(f, x, y) => {
                    let (a, b) = (self.get(x), self.get(y));
                    std::array::from_fn(|j| f.apply(a[j], b[j]))
                }
                Op::Select(cond, x, y) => {
                    let (a, b, c) = (self.get(x), self.get(y), self.get(cond));
                    std::array::from_fn(|j| if c[j] != 0. { a[j] } else { b[j] })
                }
            };
        }
        Ok(())
    }
}
