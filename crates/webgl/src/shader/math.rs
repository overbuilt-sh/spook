use super::{
    compiler::Compiler,
    machine::{Binary as B, Unary as U},
    *,
};
type Result<T> = std::result::Result<T, String>;

impl Compiler<'_> {
    fn pair(&mut self, op: B, a: Reg, b: Reg) -> Result<Reg> {
        self.emit(Op::Binary(op, a, b))
    }
    fn zip(&mut self, op: B, a: Value, b: Value, ty: Type) -> Result<Value> {
        let mut out = Value::scalar(ty, 0);
        for (i, r) in out.r[..ty.len()].iter_mut().enumerate() {
            *r = self.pair(op, a.lane(i), b.lane(i))?;
        }
        Ok(out)
    }
    fn map(&mut self, op: U, mut a: Value) -> Result<Value> {
        for r in &mut a.r[..a.ty.len()] {
            *r = self.emit(Op::Unary(op, *r))?;
        }
        Ok(a)
    }
    fn product(&mut self, a: Value, b: Value) -> Result<Value> {
        let n = a.ty.1;
        if n != b.ty.1 {
            return self.fail("incompatible matrix dimensions");
        }
        let rows = if a.ty.0 == Kind::Matrix { n } else { 1 };
        let cols = if b.ty.0 == Kind::Matrix { n } else { 1 };
        let ty = if rows == cols { a.ty } else { Type(Kind::Float, n) };
        let mut out = Value::scalar(ty, 0);
        for col in 0..cols {
            for row in 0..rows {
                let mut sum = 0;
                for k in 0..n {
                    let term = self.pair(B::Mul, a.r[k * rows + row], b.r[col * n + k])?;
                    sum = self.pair(B::Add, sum, term)?;
                }
                out.r[col * rows + row] = sum;
            }
        }
        Ok(out)
    }
    pub(super) fn binary(&mut self, op: &str, a: Value, b: Value) -> Result<Value> {
        if matches!(a.ty.0, Kind::Sampler(_)) || matches!(b.ty.0, Kind::Sampler(_)) {
            return self.fail("invalid sampler operation");
        }
        let f = match op {
            "+" => B::Add,
            "-" => B::Sub,
            "*" => B::Mul,
            "/" => B::Div,
            "==" | "!=" if a.ty == b.ty => {
                let mut eq = 1;
                for i in 0..a.ty.len() {
                    let same = self.pair(B::Eq, a.r[i], b.r[i])?;
                    eq = self.pair(B::And, eq, same)?;
                }
                if op == "!=" {
                    eq = self.emit(Op::Unary(U::Not, eq))?;
                }
                return Ok(Value::scalar(BOOL, eq));
            }
            "&&" | "||" | "^^" if a.ty == BOOL && b.ty == BOOL => {
                return self.zip(
                    match op {
                        "&&" => B::And,
                        "||" => B::Or,
                        _ => B::Ne,
                    },
                    a,
                    b,
                    BOOL,
                );
            }
            "<" | ">" | "<=" | ">=" if a.ty == b.ty && matches!(a.ty, INT | FLOAT) => {
                return self.zip(
                    match op {
                        "<" => B::Lt,
                        ">" => B::Gt,
                        "<=" => B::Le,
                        _ => B::Ge,
                    },
                    a,
                    b,
                    BOOL,
                );
            }
            _ => return self.fail("invalid operands"),
        };
        if a.ty.base() != b.ty.base() || a.ty.base() == Kind::Bool {
            return self.fail("incompatible operands");
        }
        if a.ty.len() > 1 && b.ty.len() > 1 {
            if op == "*" && (a.ty.0 == Kind::Matrix || b.ty.0 == Kind::Matrix) {
                return self.product(a, b);
            }
            if a.ty != b.ty {
                return self.fail("incompatible dimensions");
            }
        }
        let ty = if a.ty.len() == 1 { b.ty } else { a.ty };
        let v = self.zip(f, a, b, ty)?;
        if op == "/" && ty.0 == Kind::Int { self.map(U::Int, v) } else { Ok(v) }
    }
    fn construct(&mut self, ty: Type, args: &[Value]) -> Result<Value> {
        let mut v = Value::scalar(ty, 0);
        if let [a] = args
            && ty.0 == Kind::Matrix
            && a.ty.0 == Kind::Matrix
        {
            // Copy the common columns and rows, extending with the identity.
            let common = ty.1.min(a.ty.1);
            for col in 0..common {
                let dst = col * ty.1;
                let src = col * a.ty.1;
                v.r[dst..dst + common].copy_from_slice(&a.r[src..src + common]);
            }
            for i in common..ty.1 {
                v.r[i * (ty.1 + 1)] = 1;
            }
        } else if let [a] = args
            && a.ty.len() == 1
        {
            for (i, r) in v.r[..ty.len()].iter_mut().enumerate() {
                if ty.0 != Kind::Matrix || i % (ty.1 + 1) == 0 {
                    *r = a.r[0];
                }
            }
        } else {
            let mut i = 0;
            for a in args {
                if i == ty.len() || a.ty.0 == Kind::Matrix {
                    return self.fail("invalid constructor argument");
                }
                for &r in a.regs() {
                    if i == ty.len() {
                        break;
                    }
                    v.r[i] = r;
                    i += 1;
                }
            }
            if i != ty.len() {
                return self.fail("wrong constructor size");
            }
        }
        match ty.0 {
            Kind::Bool => self.map(U::Bool, v),
            Kind::Int => self.map(U::Int, v),
            _ => Ok(v),
        }
    }
    fn dot(&mut self, a: Value, b: Value) -> Result<Value> {
        let mut sum = 0;
        for i in 0..a.ty.len() {
            let term = self.pair(B::Mul, a.r[i], b.r[i])?;
            sum = self.pair(B::Add, sum, term)?;
        }
        Ok(Value::scalar(FLOAT, sum))
    }
    pub(super) fn call(&mut self, name: &str, args: &[Value]) -> Result<Value> {
        if let [sampler, coord, rest @ ..] = args
            && let Kind::Sampler(cube) = sampler.ty.0
        {
            let vertex = self.stage == Stage::Vertex;
            let lod = name.ends_with("Lod");
            let proj = name.starts_with("texture2DProj");
            let valid = match name.strip_suffix("Lod").unwrap_or(name) {
                "texture2D" => !cube && coord.ty == Type(Kind::Float, 2),
                "texture2DProj" => !cube && matches!(coord.ty, Type(Kind::Float, 3 | 4)),
                "textureCube" => cube && coord.ty == Type(Kind::Float, 3),
                _ => false,
            };
            let bias = match rest {
                [] if !lod => 0,
                [x] if x.ty == FLOAT && vertex == lod => x.r[0],
                _ => return self.fail("invalid texture level or bias"),
            };
            if !valid {
                return self.fail("invalid texture coordinates");
            }
            let mut p = [coord.r[0], coord.r[1], if cube { coord.r[2] } else { 0 }];
            if proj {
                for r in &mut p[..2] {
                    *r = self.pair(B::Div, *r, coord.r[coord.ty.1 - 1])?;
                }
            }
            let mut out = Value::scalar(VEC4, 0);
            out.r[0] = self.emit(Op::Sample { unit: sampler.r[0], cube, p, bias, explicit: vertex })?;
            for r in &mut out.r[1..4] {
                *r = self.emit(Op::Input)?;
            }
            return Ok(out);
        }
        if args.iter().any(|v| matches!(v.ty.0, Kind::Sampler(_)))
            || matches!(Type::parse(name), Some(Type(Kind::Sampler(_), _)))
        {
            return self.fail("invalid sampler constructor");
        }
        if let Some(ty) = Type::parse(name) {
            return self.construct(ty, args);
        }
        let Some(&a) = args.first() else {
            return self.fail("missing argument");
        };
        let ty = a.ty;
        let float = ty.0 == Kind::Float;
        let compatible = |b: Value| b.ty == ty || b.ty == FLOAT;
        match *args {
            [_] if ty.0 == Kind::Bool && ty.1 > 1 => {
                if name == "not" {
                    return self.map(U::Not, a);
                }
                if matches!(name, "any" | "all") {
                    let mut r = a.r[0];
                    for &x in &a.regs()[1..] {
                        r = self.pair(if name == "all" { B::And } else { B::Or }, r, x)?;
                    }
                    return Ok(Value::scalar(BOOL, r));
                }
            }
            [_] if float => {
                let op = match name {
                    "abs" => U::Abs,
                    "sign" => U::Sign,
                    "floor" => U::Floor,
                    "ceil" => U::Ceil,
                    "fract" => U::Fract,
                    "sin" => U::Sin,
                    "cos" => U::Cos,
                    "tan" => U::Tan,
                    "asin" => U::Asin,
                    "acos" => U::Acos,
                    "atan" => U::Atan,
                    "exp" => U::Exp,
                    "log" => U::Log,
                    "exp2" => U::Exp2,
                    "log2" => U::Log2,
                    "sqrt" => U::Sqrt,
                    "inversesqrt" => U::InvSqrt,
                    "degrees" | "radians" => {
                        let k = if name == "degrees" { 1f32.to_degrees() } else { 1f32.to_radians() };
                        let r = self.emit(Op::Constant(k))?;
                        return self.zip(B::Mul, a, Value::scalar(FLOAT, r), ty);
                    }
                    "length" | "normalize" => {
                        let d = self.dot(a, a)?;
                        let len = self.map(U::Sqrt, d)?;
                        return if name == "length" { Ok(len) } else { self.zip(B::Div, a, len, ty) };
                    }
                    _ => return self.fail(&format!("unknown function or overload {name}")),
                };
                return self.map(op, a);
            }
            [_, b] => {
                if ty == b.ty && ty.0 == Kind::Matrix && name == "matrixCompMult" {
                    return self.zip(B::Mul, a, b, ty);
                }
                if ty == b.ty && ty.1 > 1 && ty.0 != Kind::Matrix {
                    let cmp = match name {
                        "equal" => Some(B::Eq),
                        "notEqual" => Some(B::Ne),
                        "lessThan" if ty.0 != Kind::Bool => Some(B::Lt),
                        "lessThanEqual" if ty.0 != Kind::Bool => Some(B::Le),
                        "greaterThan" if ty.0 != Kind::Bool => Some(B::Gt),
                        "greaterThanEqual" if ty.0 != Kind::Bool => Some(B::Ge),
                        _ => None,
                    };
                    if let Some(op) = cmp {
                        return self.zip(op, a, b, Type(Kind::Bool, ty.1));
                    }
                }
                if name == "step" && float && b.ty.0 == Kind::Float && (ty == FLOAT || ty == b.ty) {
                    return self.zip(B::Ge, b, a, b.ty);
                }
                if float && compatible(b) {
                    match name {
                        "min" => return self.zip(B::Min, a, b, ty),
                        "max" => return self.zip(B::Max, a, b, ty),
                        "mod" => return self.zip(B::Mod, a, b, ty),
                        "pow" if b.ty == ty => return self.zip(B::Pow, a, b, ty),
                        "atan" if b.ty == ty => return self.zip(B::Atan2, a, b, ty),
                        "dot" if b.ty == ty => return self.dot(a, b),
                        "distance" if b.ty == ty => {
                            let d = self.binary("-", a, b)?;
                            return self.call("length", &[d]);
                        }
                        "reflect" if b.ty == ty => {
                            let d = self.dot(a, b)?;
                            let d = self.binary("+", d, d)?;
                            let t = self.binary("*", b, d)?;
                            return self.binary("-", a, t);
                        }
                        "cross" if ty.1 == 3 && b.ty == ty => {
                            let mut v = a;
                            for (i, dst) in v.r[..3].iter_mut().enumerate() {
                                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                                let l = self.pair(B::Mul, a.r[j], b.r[k])?;
                                let r = self.pair(B::Mul, a.r[k], b.r[j])?;
                                *dst = self.pair(B::Sub, l, r)?;
                            }
                            return Ok(v);
                        }
                        _ => {}
                    }
                }
            }
            [_, b, c] if float => match name {
                "faceforward" if b.ty == ty && c.ty == ty => {
                    let d = self.dot(c, b)?;
                    let flip = self.pair(B::Ge, d.r[0], 0)?;
                    let mut out = a;
                    for r in &mut out.r[..ty.len()] {
                        let neg = self.emit(Op::Unary(U::Neg, *r))?;
                        *r = self.emit(Op::Select(flip, neg, *r))?;
                    }
                    return Ok(out);
                }
                "refract" if b.ty == ty && c.ty == FLOAT => {
                    let dot = self.dot(a, b)?.r[0];
                    let eta = c.r[0];
                    let d2 = self.pair(B::Mul, dot, dot)?;
                    let e2 = self.pair(B::Mul, eta, eta)?;
                    let sine2 = self.pair(B::Sub, 1, d2)?;
                    let t = self.pair(B::Mul, e2, sine2)?;
                    let k = self.pair(B::Sub, 1, t)?;
                    let ok = self.pair(B::Ge, k, 0)?;
                    let root = self.emit(Op::Unary(U::Sqrt, k))?;
                    let projection = self.pair(B::Mul, eta, dot)?;
                    let coeff = self.pair(B::Add, projection, root)?;
                    let incident = self.binary("*", a, c)?;
                    let normal = self.binary("*", b, Value::scalar(FLOAT, coeff))?;
                    let mut out = self.binary("-", incident, normal)?;
                    for r in &mut out.r[..ty.len()] {
                        *r = self.emit(Op::Select(ok, *r, 0))?;
                    }
                    return Ok(out);
                }
                "clamp" if compatible(b) && b.ty == c.ty => {
                    let t = self.zip(B::Max, a, b, ty)?;
                    return self.zip(B::Min, t, c, ty);
                }
                "mix" if b.ty == ty && compatible(c) => {
                    let d = self.binary("-", b, a)?;
                    let t = self.binary("*", d, c)?;
                    return self.binary("+", a, t);
                }
                "smoothstep" if ty == b.ty && c.ty.0 == Kind::Float && (ty == FLOAT || ty == c.ty) => {
                    let x = self.binary("-", c, a)?;
                    let range = self.binary("-", b, a)?;
                    let t = self.binary("/", x, range)?;
                    let t = self.call("clamp", &[t, Value::scalar(FLOAT, 0), Value::scalar(FLOAT, 1)])?;
                    let square = self.binary("*", t, t)?;
                    let twice = self.binary("+", t, t)?;
                    let three = Value::scalar(FLOAT, self.emit(Op::Constant(3.))?);
                    let k = self.binary("-", three, twice)?;
                    return self.binary("*", square, k);
                }
                _ => {}
            },
            _ => {}
        }
        self.fail(&format!("unknown function or overload {name}"))
    }
}
