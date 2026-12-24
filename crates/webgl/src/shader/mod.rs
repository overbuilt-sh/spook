mod compiler;
mod lex;
mod machine;
mod math;
mod preprocess;
#[cfg(test)]
mod tests;
use machine::Op;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Fragment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Float,
    Int,
    Bool,
    Matrix,
    Sampler(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Type(Kind, usize);
const FLOAT: Type = Type(Kind::Float, 1);
const INT: Type = Type(Kind::Int, 1);
const BOOL: Type = Type(Kind::Bool, 1);
const VEC4: Type = Type(Kind::Float, 4);
impl Type {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "float" => FLOAT,
            "int" => INT,
            "bool" => BOOL,
            "sampler2D" => Self(Kind::Sampler(false), 1),
            "samplerCube" => Self(Kind::Sampler(true), 1),
            _ => {
                let (prefix, n) = s.split_at_checked(s.len().checked_sub(1)?)?;
                let kind = match prefix {
                    "vec" => Kind::Float,
                    "ivec" => Kind::Int,
                    "bvec" => Kind::Bool,
                    "mat" => Kind::Matrix,
                    _ => return None,
                };
                Self(
                    kind,
                    match n {
                        "2" => 2,
                        "3" => 3,
                        "4" => 4,
                        _ => return None,
                    },
                )
            }
        })
    }
    fn len(self) -> usize {
        if self.0 == Kind::Matrix { self.1 * self.1 } else { self.1 }
    }
    fn base(self) -> Kind {
        if self.0 == Kind::Matrix { Kind::Float } else { self.0 }
    }
}

type Reg = u16;
#[derive(Clone, Copy)]
struct Value {
    ty: Type,
    r: [Reg; 16],
}
impl Value {
    fn scalar(ty: Type, r: Reg) -> Self {
        Self { ty, r: [r; 16] }
    }
    fn lane(self, i: usize) -> Reg {
        self.r[if self.ty.len() == 1 { 0 } else { i }]
    }
    fn regs(&self) -> &[Reg] {
        &self.r[..self.ty.len()]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Storage {
    Attribute,
    Uniform,
    Varying,
    Local,
    Const,
}
#[derive(Clone)]
struct Var {
    value: Value,
    storage: Storage,
    precision: u8,
}
#[derive(Clone)]
pub struct Shader {
    stage: Stage,
    code: Vec<Op>,
    globals: BTreeMap<String, Var>,
    output: [Reg; 4],
    discard: Reg,
}
impl Shader {
    pub fn compile(stage: Stage, source: &str) -> Result<Self, String> {
        compiler::compile(stage, source)
    }
    fn vars(&self, storage: Storage) -> impl Iterator<Item = (&String, &Var)> {
        self.globals.iter().filter(move |(_, v)| v.storage == storage)
    }
}

pub struct Program {
    vertex: Shader,
    fragment: Shader,
    pub(super) attributes: Vec<(String, Vec<Reg>)>,
    pub(super) varyings: Vec<(Reg, Reg)>,
    uniforms: BTreeMap<String, Vec<f32>>,
}

impl Program {
    pub fn has_uniform(&self, name: &str) -> bool {
        self.uniforms.contains_key(name)
    }
    pub(super) fn validate_samplers(&self) -> Result<(), crate::Error> {
        let mut units = [None; 8];
        for shader in [&self.vertex, &self.fragment] {
            for (name, v) in shader.vars(Storage::Uniform) {
                if let Kind::Sampler(cube) = v.value.ty.0 {
                    let unit = self.uniforms[name][0];
                    if !(0.0..8.0).contains(&unit)
                        || unit.fract() != 0.
                        || *units[unit as usize].get_or_insert(cube) != cube
                    {
                        return Err(crate::Error::InvalidOperation);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn link(vertex: &str, fragment: &str) -> Result<Self, String> {
        Self::from_shaders(
            Shader::compile(Stage::Vertex, vertex)?,
            Shader::compile(Stage::Fragment, fragment)?,
        )
    }
    pub fn from_shaders(vertex: Shader, fragment: Shader) -> Result<Self, String> {
        if vertex.stage != Stage::Vertex || fragment.stage != Stage::Fragment {
            return Err("wrong shader stage".into());
        }
        let mut varyings = Vec::new();
        for (name, v) in fragment.vars(Storage::Varying) {
            let out = vertex
                .globals
                .get(name)
                .filter(|o| o.storage == Storage::Varying && o.value.ty == v.value.ty)
                .ok_or_else(|| format!("varying {name} does not match"))?;
            varyings.extend(out.value.regs().iter().copied().zip(v.value.regs().iter().copied()));
        }
        if varyings.len() > 32 {
            return Err("too many varying components".into());
        }
        let mut attributes = vec![];
        for (name, v) in vertex.vars(Storage::Attribute) {
            for column in v.value.regs().chunks(v.value.ty.1) {
                attributes.push((name.clone(), column.to_vec()));
            }
        }
        if attributes.len() > super::MAX_ATTRIBUTES {
            return Err("too many attributes".into());
        }
        let mut uniforms = BTreeMap::new();
        for (name, v) in vertex.vars(Storage::Uniform).chain(fragment.vars(Storage::Uniform)) {
            if let Some(other) = vertex.globals.get(name)
                && (other.storage != Storage::Uniform
                    || other.value.ty != v.value.ty
                    || other.precision != v.precision)
            {
                return Err(format!("uniform {name} does not match"));
            }
            uniforms.insert(name.clone(), vec![0.; v.value.ty.len()]);
        }
        Ok(Self { vertex, fragment, attributes, varyings, uniforms })
    }
    pub fn attribute_location(&self, name: &str) -> Option<usize> {
        self.attributes.iter().position(|(n, _)| n == name)
    }
    pub fn set_uniform(&mut self, name: &str, values: &[f32]) -> Result<(), super::Error> {
        let dst = self
            .uniforms
            .get_mut(name)
            .filter(|v| v.len() == values.len())
            .ok_or(super::Error::InvalidOperation)?;
        dst.copy_from_slice(values);
        Ok(())
    }
    pub(super) fn machine(&self, stage: Stage) -> machine::Machine<'_> {
        let shader = if stage == Stage::Vertex { &self.vertex } else { &self.fragment };
        let mut m = machine::Machine::new(shader);
        for (name, v) in shader.vars(Storage::Uniform) {
            for (&r, &x) in v.value.regs().iter().zip(&self.uniforms[name]) {
                m.set(r, [x; 4]);
            }
        }
        m
    }
}
