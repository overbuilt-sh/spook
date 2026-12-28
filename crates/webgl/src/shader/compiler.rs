use super::{
    lex::Token,
    machine::{Binary, Unary},
    *,
};

type Result<T> = std::result::Result<T, String>;

mod functions;
use functions::{Function, Return};

pub(super) struct Compiler<'a> {
    tokens: Vec<Token<'a>>,
    pos: usize,
    pub(super) stage: Stage,
    scopes: Vec<BTreeMap<String, Var>>,
    pub(super) code: Vec<Op>,
    depth: usize,
    steps: usize,
    active: Reg,
    discard: Reg,
    precision: [u8; 2],
    functions: Vec<Function<'a>>,
    result: Return,
    loops: Vec<(Reg, Reg)>,
}

pub(super) fn compile(stage: Stage, source: &str) -> Result<Shader> {
    let mut c = Compiler {
        tokens: lex::tokens(source)?,
        pos: 0,
        stage,
        scopes: vec![BTreeMap::new()],
        code: vec![Op::Constant(0.), Op::Constant(1.)],
        depth: 0,
        steps: 0,
        active: 1,
        discard: 0,
        precision: if stage == Stage::Vertex { [3, 3] } else { [0, 2] },
        functions: vec![],
        result: Return::default(),
        loops: vec![],
    };
    let out = if stage == Stage::Vertex { "gl_Position" } else { "gl_FragColor" };
    c.scopes[0]
        .insert(out.into(), Var { value: Value::scalar(VEC4, 0), storage: Storage::Local, precision: 3 });
    if stage == Stage::Fragment {
        for (name, ty) in
            [("gl_FragCoord", VEC4), ("gl_FrontFacing", BOOL), ("gl_PointCoord", Type(Kind::Float, 2))]
        {
            let mut value = Value::scalar(ty, 0);
            for r in &mut value.r[..ty.len()] {
                *r = c.emit(Op::Input)?;
            }
            c.scopes[0].insert(name.into(), Var { value, storage: Storage::Const, precision: 2 });
        }
    } else {
        c.scopes[0].insert(
            "gl_PointSize".into(),
            Var { value: Value::scalar(FLOAT, 1), storage: Storage::Local, precision: 2 },
        );
    }
    let mut main = false;
    while !c.peek().is_empty() {
        if c.eat("precision") {
            let p = c.qualifier();
            if p == 0 {
                return c.fail("expected precision");
            }
            let i = match c.take()? {
                "float" => 0,
                "int" => 1,
                _ => return c.fail("expected float or int"),
            };
            c.precision[i] = p;
            c.expect(";")?;
        } else if c.peek() == "void" && c.tokens[c.pos + 1].text == "main" {
            c.take()?;
            if main {
                return c.fail("duplicate main");
            }
            c.expect("main")?;
            c.expect("(")?;
            c.eat("void");
            c.expect(")")?;
            c.block()?;
            main = true;
        } else if Type::parse(c.peek()).is_some() && c.tokens.get(c.pos + 2).is_some_and(|t| t.text == "(") {
            c.function()?;
        } else {
            let storage = match c.peek() {
                "attribute" if stage == Stage::Vertex => Storage::Attribute,
                "uniform" => Storage::Uniform,
                "varying" => Storage::Varying,
                "const" => Storage::Const,
                _ => Storage::Local,
            };
            if storage != Storage::Local {
                c.take()?;
            }
            c.declare(storage)?;
        }
    }
    if !main {
        return c.fail("missing main");
    }
    let globals = c.scopes.remove(0);
    let result = globals[out].value;
    Ok(Shader {
        stage,
        code: c.code,
        globals,
        output: std::array::from_fn(|i| result.r[i]),
        discard: c.discard,
    })
}

impl<'a> Compiler<'a> {
    fn peek(&self) -> &'a str {
        self.tokens[self.pos].text
    }
    pub(super) fn fail<T>(&self, msg: &str) -> Result<T> {
        let t = self.tokens[self.pos];
        Err(format!("ERROR: 0:{}: {msg} near '{}'", t.line, t.text))
    }
    fn eat(&mut self, text: &str) -> bool {
        if self.peek() == text {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn take(&mut self) -> Result<&'a str> {
        let s = self.peek();
        if s.is_empty() {
            return self.fail("unexpected end of shader");
        }
        self.pos += 1;
        Ok(s)
    }
    fn expect(&mut self, text: &str) -> Result<()> {
        if self.eat(text) { Ok(()) } else { self.fail(&format!("expected {text}")) }
    }
    fn enter(&mut self) -> Result<()> {
        self.steps += 1;
        self.depth += 1;
        if self.depth > 32 || self.steps > 65536 {
            return self.fail("shader too complex");
        }
        Ok(())
    }
    pub(super) fn emit(&mut self, op: Op) -> Result<Reg> {
        if self.code.len() >= 8192 {
            return self.fail("instruction limit");
        }
        self.code.push(op);
        Ok((self.code.len() - 1) as Reg)
    }
    fn qualifier(&mut self) -> u8 {
        if self.eat("highp") {
            3
        } else if self.eat("mediump") {
            2
        } else if self.eat("lowp") {
            1
        } else {
            0
        }
    }
    fn name(&mut self) -> Result<&'a str> {
        let s = self.peek();
        if !s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || s.starts_with("gl_")
            || s.contains("__")
            || Type::parse(s).is_some()
            || matches!(
                s,
                "void"
                    | "main"
                    | "attribute"
                    | "uniform"
                    | "varying"
                    | "const"
                    | "precision"
                    | "lowp"
                    | "mediump"
                    | "highp"
                    | "if"
                    | "else"
                    | "for"
                    | "while"
                    | "do"
                    | "break"
                    | "continue"
                    | "discard"
                    | "return"
                    | "true"
                    | "false"
                    | "struct"
                    | "in"
                    | "out"
                    | "inout"
                    | "invariant"
            )
        {
            return self.fail("invalid identifier");
        }
        self.take()
    }
    fn declare(&mut self, storage: Storage) -> Result<()> {
        let mut precision = self.qualifier();
        let Some(ty) = Type::parse(self.peek()) else {
            return self.fail("expected type");
        };
        self.take()?;
        if matches!(storage, Storage::Attribute | Storage::Varying) && ty.base() != Kind::Float {
            return self.fail("expected floating point interface");
        }
        if matches!(ty.0, Kind::Sampler(_)) {
            if storage != Storage::Uniform {
                return self.fail("expected uniform sampler");
            }
            precision = precision.max(1);
        }
        if precision == 0 && ty.base() != Kind::Bool {
            precision = self.precision[usize::from(ty.base() == Kind::Int)];
            if precision == 0 {
                return self.fail("missing default precision");
            }
        }
        loop {
            let name = self.name()?;
            let mut value = Value::scalar(ty, 0);
            if matches!(storage, Storage::Uniform | Storage::Attribute)
                || storage == Storage::Varying && self.stage == Stage::Fragment
            {
                for r in &mut value.r[..ty.len()] {
                    *r = self.emit(Op::Input)?;
                }
            } else if matches!(storage, Storage::Local | Storage::Const) && self.eat("=") {
                value = self.expr(0)?;
                if value.ty != ty {
                    return self.fail("initializer type mismatch");
                }
            } else if storage == Storage::Const {
                return self.fail("missing initializer");
            }
            let scope = self.scopes.last_mut().unwrap();
            if scope.len() >= 512 || scope.insert(name.into(), Var { value, storage, precision }).is_some() {
                return self.fail("duplicate declaration or scope limit");
            }
            if !self.eat(",") {
                break;
            }
        }
        self.expect(";")
    }
    fn block(&mut self) -> Result<()> {
        self.expect("{")?;
        self.scopes.push(Default::default());
        while !self.eat("}") {
            self.statement()?;
        }
        self.scopes.pop();
        Ok(())
    }
    fn condition(&mut self) -> Result<Reg> {
        self.expect("(")?;
        let cond = self.expr(0)?;
        self.expect(")")?;
        if cond.ty != BOOL {
            return self.fail("expected bool");
        }
        Ok(cond.r[0])
    }
    fn statement(&mut self) -> Result<()> {
        self.enter()?;
        let outer = self.active;
        for mask in [self.result.done, self.loops.last().map_or(0, |p| p.1)] {
            if mask != 0 {
                let not = self.emit(Op::Unary(Unary::Not, mask))?;
                self.active = self.emit(Op::Binary(Binary::And, self.active, not))?;
            }
        }
        match self.peek() {
            "{" => self.block()?,
            ";" => {
                self.take()?;
            }
            "if" => {
                self.take()?;
                let cond = self.condition()?;
                let outer = self.active;
                self.active = self.emit(Op::Binary(Binary::And, outer, cond))?;
                self.statement()?;
                if self.eat("else") {
                    let no = self.emit(Op::Unary(Unary::Not, cond))?;
                    self.active = self.emit(Op::Binary(Binary::And, outer, no))?;
                    self.statement()?;
                }
                self.active = outer;
            }
            "for" => self.for_loop()?,
            "return" => self.return_value()?,
            "break" | "continue" if !self.loops.is_empty() => {
                let exit = self.take()? == "break";
                self.expect(";")?;
                let (mut stop, skip) = self.loops.pop().unwrap();
                if exit {
                    stop = self.emit(Op::Binary(Binary::Or, stop, self.active))?;
                }
                let skip = self.emit(Op::Binary(Binary::Or, skip, self.active))?;
                self.loops.push((stop, skip));
            }
            "discard" if self.stage == Stage::Fragment => {
                self.take()?;
                self.expect(";")?;
                self.discard = self.emit(Op::Binary(Binary::Or, self.discard, self.active))?;
            }
            "const" => {
                self.take()?;
                self.declare(Storage::Const)?;
            }
            ty if Type::parse(ty).is_some() || matches!(ty, "lowp" | "mediump" | "highp") => {
                self.declare(Storage::Local)?
            }
            _ => self.assign()?,
        }
        self.active = outer;
        self.depth -= 1;
        Ok(())
    }
    fn for_loop(&mut self) -> Result<()> {
        let header = self.pos;
        self.expect("for")?;
        self.expect("(")?;
        self.expect("int")?;
        let name = self.name()?;
        self.expect("=")?;
        let Ok(mut i) = self.take()?.parse::<i32>() else {
            return self.fail("constant loop initializer required");
        };
        self.expect(";")?;
        self.expect(name)?;
        let cmp = self.take()?;
        let Ok(end) = self.take()?.parse::<i32>() else {
            return self.fail("constant loop bound required");
        };
        self.expect(";")?;
        let pre = matches!(self.peek(), "++" | "--");
        if !pre {
            self.expect(name)?;
        }
        let delta = match self.take()? {
            "++" => 1,
            "--" => -1,
            _ => return self.fail("expected loop increment"),
        };
        if pre {
            self.expect(name)?;
        }
        self.expect(")")?;
        let start = self.pos;
        let outer = self.active;
        self.loops.push((0, 0));
        for iteration in 0..=256 {
            let run = match cmp {
                "<" => i < end,
                "<=" => i <= end,
                ">" => i > end,
                ">=" => i >= end,
                "!=" => i != end,
                "==" => i == end,
                _ => return self.fail("invalid loop condition"),
            };
            if !run && iteration > 0 {
                break;
            }
            if iteration == 256 {
                self.pos = header;
                return self.fail("loop limit");
            }
            if !run {
                self.active = 0;
            }
            self.pos = start;
            let r = self.emit(Op::Constant(i as f32))?;
            self.scopes.push(BTreeMap::from([(
                name.into(),
                Var { value: Value::scalar(INT, r), storage: Storage::Const, precision: 3 },
            )]));
            self.statement()?;
            self.scopes.pop();
            let masks = self.loops.last_mut().unwrap();
            masks.1 = masks.0;
            if !run {
                break;
            }
            let Some(next) = i.checked_add(delta) else {
                return self.fail("loop overflow");
            };
            i = next;
        }
        self.loops.pop();
        self.active = outer;
        Ok(())
    }
    fn lookup(&self, name: &str) -> Result<(usize, &Var)> {
        for (i, scope) in self.scopes.iter().enumerate().rev() {
            if let Some(v) = scope.get(name) {
                return Ok((i, v));
            }
        }
        self.fail(&format!("unknown variable {name}"))
    }
    // Each candidate is a component offset and the predicate selecting it.
    fn index(&mut self, ty: &mut Type) -> Result<Vec<(usize, Reg)>> {
        let index = self.expr(0)?;
        self.expect("]")?;
        if index.ty != INT || ty.1 == 1 {
            return self.fail("invalid index");
        }
        let n = ty.1;
        let width = if ty.0 == Kind::Matrix { n } else { 1 };
        *ty = Type(ty.base(), width);
        if let Op::Constant(i) = self.code[index.r[0] as usize] {
            if i < 0. || i >= n as f32 {
                return self.fail("index out of bounds");
            }
            return Ok(vec![(i as usize * width, 1)]);
        }
        let mut choices = Vec::with_capacity(n);
        for i in 0..n {
            let r = self.emit(Op::Constant(i as f32))?;
            let yes = self.emit(Op::Binary(Binary::Eq, index.r[0], r))?;
            choices.push((i * width, yes));
        }
        Ok(choices)
    }
    fn assign(&mut self) -> Result<()> {
        let name = self.take()?;
        let (scope, var) = self.lookup(name)?;
        if var.storage != Storage::Local && !(var.storage == Storage::Varying && self.stage == Stage::Vertex)
        {
            return self.fail("read-only variable");
        }
        let mut value = var.value;
        let mut ty = value.ty;
        let mut targets = vec![(0, self.active)];
        while self.eat("[") {
            let choices = self.index(&mut ty)?;
            let mut next = Vec::new();
            for (base, active) in targets {
                for &(offset, yes) in &choices {
                    let mask = match (active, yes) {
                        (1, r) | (r, 1) => r,
                        _ => self.emit(Op::Binary(Binary::And, active, yes))?,
                    };
                    next.push((base + offset, mask));
                }
            }
            targets = next;
        }
        let mut indices = std::array::from_fn::<_, 16, _>(|i| i);
        if self.eat(".") {
            let fields = self.swizzle(ty)?;
            ty.1 = fields.len();
            for (i, &j) in fields.iter().enumerate() {
                if fields[..i].contains(&j) {
                    return self.fail("repeated component");
                }
                indices[i] = j;
            }
        }
        let op = self.take()?;
        let rhs = self.expr(0)?;
        if !matches!(op, "=" | "*=" | "/=" | "+=" | "-=") {
            return self.fail("expected assignment");
        }
        for (base, mask) in targets {
            let mut lhs = Value::scalar(ty, 0);
            for (i, &j) in indices[..ty.len()].iter().enumerate() {
                lhs.r[i] = value.r[base + j];
            }
            let result = if op == "=" { rhs } else { self.binary(&op[..1], lhs, rhs)? };
            if ty != result.ty {
                return self.fail("assignment type mismatch");
            }
            for (i, &x) in result.regs().iter().enumerate() {
                let dst = base + indices[i];
                value.r[dst] = if mask == 1 { x } else { self.emit(Op::Select(mask, x, lhs.r[i]))? };
            }
        }
        self.scopes[scope].get_mut(name).unwrap().value = value;
        self.expect(";")
    }
    fn swizzle(&mut self, ty: Type) -> Result<Vec<usize>> {
        let s = self.take()?;
        if ty.0 != Kind::Matrix && ty.1 > 1 && s.len() <= 4 {
            for letters in ["xyzw", "rgba", "stpq"] {
                if let Some(fields) = s.chars().map(|c| letters[..ty.1].find(c)).collect::<Option<Vec<_>>>() {
                    return Ok(fields);
                }
            }
        }
        self.fail("invalid swizzle")
    }
    fn expr(&mut self, min: u8) -> Result<Value> {
        self.enter()?;
        let token = self.take()?;
        let mut v = match token {
            "(" => {
                let x = self.expr(0)?;
                self.expect(")")?;
                x
            }
            "-" | "+" | "!" => {
                let mut x = self.expr(10)?;
                if (token == "!" && x.ty != BOOL) || (token != "!" && x.ty.base() == Kind::Bool) {
                    return self.fail("invalid unary operand");
                }
                if token != "+" {
                    for r in &mut x.r[..x.ty.len()] {
                        *r = self.emit(Op::Unary(if token == "!" { Unary::Not } else { Unary::Neg }, *r))?;
                    }
                }
                x
            }
            "true" | "false" => Value::scalar(BOOL, Reg::from(token == "true")),
            s if s.starts_with(|c: char| c.is_ascii_digit() || c == '.') => {
                let Ok(n) = s.parse::<f32>() else {
                    return self.fail("invalid number");
                };
                let ty = if s.contains(['.', 'e', 'E']) { FLOAT } else { INT };
                if !n.is_finite() || ty == INT && s.parse::<i32>().is_err() {
                    return self.fail("number out of range");
                }
                Value::scalar(ty, self.emit(Op::Constant(n))?)
            }
            name if self.eat("(") => {
                let mut args = Vec::new();
                if !self.eat(")") {
                    loop {
                        if args.len() >= 16 {
                            return self.fail("too many arguments");
                        }
                        args.push(self.expr(0)?);
                        if self.eat(")") {
                            break;
                        }
                        self.expect(",")?;
                    }
                }
                self.invoke(name, &args)?
            }
            name => self.lookup(name)?.1.value,
        };
        loop {
            if self.eat(".") {
                let fields = self.swizzle(v.ty)?;
                let old = v;
                v.ty.1 = fields.len();
                for (i, j) in fields.into_iter().enumerate() {
                    v.r[i] = old.r[j];
                }
                continue;
            }
            if self.eat("[") {
                let old = v;
                let choices = self.index(&mut v.ty)?;
                v.r.fill(0);
                for (offset, yes) in choices {
                    for k in 0..v.ty.len() {
                        let x = old.r[offset + k];
                        v.r[k] = if yes == 1 { x } else { self.emit(Op::Select(yes, x, v.r[k]))? };
                    }
                }
                continue;
            }
            let op = self.peek();
            let prec = match op {
                "||" => 1,
                "^^" => 2,
                "&&" => 3,
                "==" | "!=" => 4,
                "<" | ">" | "<=" | ">=" => 5,
                "+" | "-" => 6,
                "*" | "/" => 7,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.take()?;
            let rhs = self.expr(prec + 1)?;
            v = self.binary(op, v, rhs)?;
        }
        if min == 0 && self.eat("?") {
            let a = self.expr(0)?;
            self.expect(":")?;
            let b = self.expr(0)?;
            if v.ty != BOOL || a.ty != b.ty {
                return self.fail("invalid conditional");
            }
            let cond = v.r[0];
            v = a;
            for i in 0..v.ty.len() {
                v.r[i] = self.emit(Op::Select(cond, a.r[i], b.r[i]))?;
            }
        }
        self.depth -= 1;
        Ok(v)
    }
}
